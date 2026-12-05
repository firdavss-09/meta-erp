use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::{json, Value as JsonValue};
use sqlx::SqlitePool;

use crate::db;
use crate::error::ApiError;
use crate::metadata::{EntityDef, EntityKind, RegisterType, Schema, StockRegister};

/// One register movement returned by a Rhai posting script.
#[derive(Debug, Deserialize, Clone)]
struct Movement {
    product: String,
    warehouse: String,
    quantity: f64,
}

/// Post a document: run its Rhai script, write register movements and
/// mark the document posted — all inside ONE SQLite transaction.
/// Any error (script throw, insufficient stock, missing script) rolls
/// the whole transaction back.
pub async fn post_document(
    pool: &SqlitePool,
    schema: &Schema,
    scripts_dir: &std::path::Path,
    doc_name: &str,
    id: &str,
) -> Result<JsonValue, ApiError> {
    let entity = crate::metadata::resolve_entity(schema, doc_name)
        .filter(|e| e.kind == EntityKind::Document)
        .ok_or_else(|| ApiError::not_found(format!("document '{}' not found", doc_name)))?;

    let mut tx = pool.begin().await?;
    let result = post_inner(&mut tx, schema, scripts_dir, &entity, id).await;
    match result {
        Ok(summary) => {
            tx.commit().await?;
            Ok(summary)
        }
        Err(e) => {
            // Explicit rollback: dropping the transaction would also roll
            // back, but saying it out loud is cheaper than debugging it.
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

async fn post_inner(
    tx: &mut db::Tx<'_>,
    schema: &Schema,
    scripts_dir: &std::path::Path,
    entity: &EntityDef,
    id: &str,
) -> Result<JsonValue, ApiError> {
    // 1. Load the document header + lines (inside the transaction).
    let header = load_header(tx, entity, id).await?;
    let posted = header
        .get("posted")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if posted != 0 {
        return Err(ApiError::bad_request("document is already posted"));
    }
    let date = header
        .get("date")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let lines = load_lines(tx, entity, id).await?;

    // 2. Load the posting script: {scripts_dir}/{doc_name}.rhai — the
    //    scripts live next to the schema file, so examples/ configs work.
    let script_path = scripts_dir.join(format!("{}.rhai", entity.name));
    let script = std::fs::read_to_string(&script_path).map_err(|_| {
        ApiError::bad_request(format!(
            "posting script not found: {}",
            script_path.display()
        ))
    })?;

    // 3. Current stock balances (inside the same transaction, so the check
    //    and the writes see one consistent snapshot).
    let register = crate::metadata::stock_register(schema)
        .ok_or_else(|| ApiError::internal("no stock register in schema"))?;
    let balances = load_balances(tx, &register).await?;

    // 3b. Information registers (step 7.2): pre-load every row, newest
    //    first, so scripts can call get_latest(register, filter). This
    //    is a pre-posting snapshot — a script does NOT see its own
    //    write_info calls through get_latest.
    let mut info_data: HashMap<String, Vec<JsonValue>> = HashMap::new();
    for reg in &schema.registers {
        if reg.register_type == RegisterType::Information {
            info_data.insert(reg.name.clone(), db::load_info_rows(&mut **tx, reg).await?);
        }
    }
    let info_data = Arc::new(info_data);

    // 4. Prepare script inputs. `stock` holds balances only for the
    //    (item, warehouse) pairs used by this document (0.0 default),
    //    so the script can read stock[key] without nil checks.
    let mut stock_obj = serde_json::Map::new();
    for line in &lines {
        let product = line
            .get(&register.item_dim)
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let warehouse = header
            .get(&register.warehouse_dim)
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let key = format!("{}|{}", product, warehouse);
        let balance = balances
            .get(&(product.to_string(), warehouse.to_string()))
            .copied()
            .unwrap_or(0.0);
        stock_obj.insert(key, json!(balance));
    }
    let mut doc_obj = header.clone();
    if let JsonValue::Object(map) = &mut doc_obj {
        // Tabular section, exposed under both names: `doc.lines` (schema
        // name) and `doc.items` (the name posting scripts use, step 4.2).
        map.insert("lines".to_string(), JsonValue::Array(lines.clone()));
        map.insert("items".to_string(), JsonValue::Array(lines));
    }

    // 5. Run the Rhai script. It returns movements:
    //    [ #{ product, warehouse, quantity }, ... ]
    //    Two extra functions are available (step 7.2):
    //      get_latest("price_history", #{ product: "..." })
    //        -> the newest matching row as a Map, or () when there is none.
    //      write_info("price_history", #{ product: ..., price: ... })
    //        -> queues an information-register row, written in step 7b.
    //    And one more (step 8.2):
    //      post_entry("2910", "1010", amount, "memo")
    //        -> queues a double entry in the accounting register,
    //        written in step 7c (debit row + credit row, same memo).
    //    And one more (step 8.4):
    //      emit_event("sales_invoice.posted", #{...})
    //        -> queues an outbox row for every webhook subscribed to
    //        the topic, written in step 7d (same transaction).
    // NOTE: rhai::Engine, rhai::Scope and rhai::Map are !Send (Rc
    // inside), so the whole evaluation — including the write_info
    // queue, which holds rhai::Maps — lives in its own block and is
    // dropped before the awaits below. Only Send data leaves the
    // block: the movements and the queued rows as plain JSON.
    let (movements, pending_info_json, pending_entries_json, pending_events_json): (
        Vec<Movement>,
        Vec<(String, serde_json::Map<String, JsonValue>)>,
        Vec<(String, String, JsonValue, String)>,
        Vec<(String, JsonValue)>,
    ) = {
        // write_info() calls from the script land here.
        let pending_info: Arc<Mutex<Vec<(String, rhai::Map)>>> =
            Arc::new(Mutex::new(Vec::new()));
        // post_entry() calls from the script land here:
        // (debit account, credit account, amount as Dynamic, memo).
        let pending_entries: Arc<Mutex<Vec<(String, String, rhai::Dynamic, String)>>> =
            Arc::new(Mutex::new(Vec::new()));
        // emit_event() calls from the script land here:
        // (topic, payload as a Map).
        let pending_events: Arc<Mutex<Vec<(String, rhai::Map)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let mut engine = rhai::Engine::new();
        {
            register_get_latest(&mut engine, info_data.clone());
        }
        {
            let pending_info = pending_info.clone();
            engine.register_fn(
                "write_info",
                move |register: String, record: rhai::Map| {
                    if let Ok(mut guard) = pending_info.lock() {
                        guard.push((register, record));
                    }
                },
            );
        }
        {
            let pending_entries = pending_entries.clone();
            engine.register_fn(
                "post_entry",
                move |debit: String, credit: String, amount: rhai::Dynamic, memo: String| {
                    if let Ok(mut guard) = pending_entries.lock() {
                        guard.push((debit, credit, amount, memo));
                    }
                },
            );
        }
        {
            let pending_events = pending_events.clone();
            engine.register_fn(
                "emit_event",
                move |topic: String, payload: rhai::Map| {
                    if let Ok(mut guard) = pending_events.lock() {
                        guard.push((topic, payload));
                    }
                },
            );
        }
        let mut scope = rhai::Scope::new();
        scope.push(
            "doc",
            rhai::serde::to_dynamic(&doc_obj)
                .map_err(|e| ApiError::internal(e.to_string()))?,
        );
        scope.push(
            "stock",
            rhai::serde::to_dynamic(&JsonValue::Object(stock_obj))
                .map_err(|e| ApiError::internal(e.to_string()))?,
        );
        let result: rhai::Array = engine
            .eval_with_scope(&mut scope, &script)
            .map_err(|e| ApiError::bad_request(format!("Rhai script error: {}", e)))?;
        let movements: Vec<Movement> = result
            .iter()
            .map(|item| {
                rhai::serde::from_dynamic::<Movement>(item).map_err(|e| {
                    ApiError::bad_request(format!("bad movement from script: {}", e))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        // Convert the queued write_info records to plain JSON here,
        // inside the block — rhai::Map must not cross an await.
        let pending_info_json: Vec<(String, serde_json::Map<String, JsonValue>)> = {
            let guard = pending_info
                .lock()
                .map_err(|_| ApiError::internal("write_info queue is poisoned"))?;
            let mut out = Vec::with_capacity(guard.len());
            for (name, record) in guard.iter() {
                let mut obj = serde_json::Map::new();
                for (key, value) in record.iter() {
                    let json_value =
                        rhai::serde::from_dynamic::<JsonValue>(value).map_err(|e| {
                            ApiError::bad_request(format!(
                                "write_info: value for '{}' cannot be stored: {}",
                                key, e
                            ))
                        })?;
                    obj.insert(key.to_string(), json_value);
                }
                out.push((name.clone(), obj));
            }
            out
        };
        // Same for the queued post_entry calls: the amount (a Rhai
        // Dynamic — an integer total stays an integer) becomes JSON,
        // so it can be read as f64 after the block.
        let pending_entries_json: Vec<(String, String, JsonValue, String)> = {
            let guard = pending_entries
                .lock()
                .map_err(|_| ApiError::internal("post_entry queue is poisoned"))?;
            let mut out = Vec::with_capacity(guard.len());
            for (debit, credit, amount, memo) in guard.iter() {
                let amount_json = rhai::serde::from_dynamic::<JsonValue>(amount)
                    .map_err(|e| {
                        ApiError::bad_request(format!(
                            "post_entry: amount cannot be stored: {}",
                            e
                        ))
                    })?;
                out.push((
                    debit.clone(),
                    credit.clone(),
                    amount_json,
                    memo.clone(),
                ));
            }
            out
        };
        // Same for the queued emit_event calls: each payload Map
        // becomes a JSON object.
        let pending_events_json: Vec<(String, JsonValue)> = {
            let guard = pending_events
                .lock()
                .map_err(|_| ApiError::internal("emit_event queue is poisoned"))?;
            let mut out = Vec::with_capacity(guard.len());
            for (topic, payload) in guard.iter() {
                let mut obj = serde_json::Map::new();
                for (key, value) in payload.iter() {
                    let json_value =
                        rhai::serde::from_dynamic::<JsonValue>(value).map_err(|e| {
                            ApiError::bad_request(format!(
                                "emit_event: value for '{}' cannot be stored: {}",
                                key, e
                            ))
                        })?;
                    obj.insert(key.to_string(), json_value);
                }
                out.push((topic.clone(), JsonValue::Object(obj)));
            }
            out
        };
        (movements, pending_info_json, pending_entries_json, pending_events_json)
    };
    for m in &movements {
        if !m.quantity.is_finite() {
            return Err(ApiError::bad_request("movement quantity must be finite"));
        }
    }

    // 6. Safety net in Rust (the script already checks): a negative
    //    movement must never drive stock below zero.
    for m in &movements {
        if m.quantity < 0.0 {
            let have = balances
                .get(&(m.product.clone(), m.warehouse.clone()))
                .copied()
                .unwrap_or(0.0);
            if have + m.quantity < -1e-9 {
                return Err(ApiError::bad_request(format!(
                    "Omborda tovar yetarli emas: {} (mavjud: {}, kerak: {})",
                    m.product,
                    have,
                    -m.quantity
                )));
            }
        }
    }

    // 7. Write the movements into the stock register (inside the transaction).
    //    document_type + document_id identify the source document, so an
    //    unpost can delete exactly this document's movements (step 4.1).
    //    The script's `product` key is the register's item-dimension value.
    for m in &movements {
        let movement_id = uuid::Uuid::new_v4().to_string();
        let sql = format!(
            "INSERT INTO {} (id, document_id, document_type, date, {}, {}, {}) VALUES (?, ?, ?, ?, ?, ?, ?)",
            register.table(),
            register.item_dim,
            register.warehouse_dim,
            register.resource
        );
        sqlx::query(&sql)
            .bind(movement_id)
            .bind(id)
            .bind(&entity.name)
            .bind(&date)
            .bind(&m.product)
            .bind(&m.warehouse)
            .bind(m.quantity)
            .execute(&mut **tx)
            .await?;
    }

    // 7b. Information-register rows queued by write_info() (step 7.2).
    //    Same transaction: a bad register name or field rolls the whole
    //    posting back. Rows carry this document as their source, so an
    //    unpost removes them again.
    let mut info_count = 0usize;
    for (reg_name, record) in &pending_info_json {
        let Some(reg) = schema.registers.iter().find(|r| &r.name == reg_name) else {
            return Err(ApiError::bad_request(format!(
                "write_info: unknown register '{}'",
                reg_name
            )));
        };
        if reg.register_type != RegisterType::Information {
            return Err(ApiError::bad_request(format!(
                "write_info: register '{}' is not an information register",
                reg_name
            )));
        }
        let mut fields_def = reg.dimensions.clone();
        fields_def.extend(reg.resources.clone());
        let fields = crate::values::coerce_fields(&fields_def, record, &["id", "date"])
            .map_err(ApiError::bad_request)?;
        crate::values::validate_enum_fields(schema, &fields_def, &fields)
            .map_err(ApiError::bad_request)?;
        let info_entity = crate::metadata::resolve_entity(schema, reg_name)
            .ok_or_else(|| ApiError::internal(format!("register '{}' vanished", reg_name)))?;
        let info_id = uuid::Uuid::new_v4().to_string();
        db::insert_register_row(
            &mut **tx,
            &info_entity,
            &info_id,
            &fields,
            Some((&entity.name, id)),
            Some(&date),
        )
        .await?;
        info_count += 1;
    }

    // 7c. Double entries queued by post_entry() (step 8.2). Same
    //    transaction: an unknown account or a non-positive amount rolls
    //    the whole posting back. Each entry writes two ledger rows
    //    (debit + credit) tagged with this document, so an unpost
    //    removes them again.
    let mut entries_count = 0usize;
    if !pending_entries_json.is_empty() {
        let Some(ledger) = crate::metadata::accounting_register(schema) else {
            return Err(ApiError::bad_request(
                "post_entry: no accounting register in schema",
            ));
        };
        for (debit_account, credit_account, amount_json, memo) in &pending_entries_json {
            let Some(_) = schema.find_account(debit_account) else {
                return Err(ApiError::bad_request(format!(
                    "post_entry: unknown debit account '{}'",
                    debit_account
                )));
            };
            let Some(_) = schema.find_account(credit_account) else {
                return Err(ApiError::bad_request(format!(
                    "post_entry: unknown credit account '{}'",
                    credit_account
                )));
            };
            let Some(amount) = amount_json.as_f64() else {
                return Err(ApiError::bad_request(
                    "post_entry: amount must be a number",
                ));
            };
            if !amount.is_finite() || amount <= 0.0 {
                return Err(ApiError::bad_request(format!(
                    "post_entry: amount must be a positive number, got {}",
                    amount
                )));
            }
            for (account, debit, credit) in [
                (debit_account.as_str(), amount, 0.0),
                (credit_account.as_str(), 0.0, amount),
            ] {
                db::insert_ledger_row(
                    &mut **tx,
                    ledger,
                    account,
                    debit,
                    credit,
                    memo,
                    (&entity.name, id),
                    &date,
                )
                .await?;
            }
            entries_count += 1;
        }
    }

    // 7d. Outbox rows queued by emit_event() (step 8.4). Same
    //    transaction: a rolled-back posting emits nothing, and a
    //    committed posting never loses its event. One row per
    //    subscribed webhook (a topic with no subscribers writes
    //    nothing — emit_event is a no-op there).
    let mut events_count = 0usize;
    for (topic, payload) in &pending_events_json {
        for url in crate::outbox::matching_webhooks(schema, topic) {
            crate::outbox::enqueue_outbox_row(&mut **tx, topic, payload, url).await?;
            events_count += 1;
        }
    }

    // 8. Mark the document posted (guarded: only if still a draft).
    let sql = format!(
        "UPDATE {} SET posted = 1 WHERE id = ? AND posted = 0",
        entity.table()
    );
    let affected = sqlx::query(&sql)
        .bind(id)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    if affected != 1 {
        return Err(ApiError::bad_request(
            "document was already posted or no longer exists",
        ));
    }

    Ok(json!({
        "document": entity.name,
        "id": id,
        "posted": true,
        "movements": movements.len(),
        "info_records": info_count,
        "entries": entries_count,
        "events": events_count,
    }))
}

// ---------------------------------------------------------------------------
// Step 4.1 — unposting: delete this document's register movements and
// mark it a draft again, in one transaction. Refuses when removing the
// movements would drive any stock balance below zero.
// ---------------------------------------------------------------------------

pub async fn unpost_document(
    pool: &SqlitePool,
    schema: &Schema,
    doc_name: &str,
    id: &str,
) -> Result<JsonValue, ApiError> {
    let entity = crate::metadata::resolve_entity(schema, doc_name)
        .filter(|e| e.kind == EntityKind::Document)
        .ok_or_else(|| ApiError::not_found(format!("document '{}' not found", doc_name)))?;

    let mut tx = pool.begin().await?;
    let result = unpost_inner(&mut tx, schema, &entity, id).await;
    match result {
        Ok(summary) => {
            tx.commit().await?;
            Ok(summary)
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

async fn unpost_inner(
    tx: &mut db::Tx<'_>,
    schema: &Schema,
    entity: &EntityDef,
    id: &str,
) -> Result<JsonValue, ApiError> {
    let header = load_header(tx, entity, id).await?;
    let posted = header
        .get("posted")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if posted == 0 {
        return Err(ApiError::bad_request("document is not posted"));
    }

    let register = crate::metadata::stock_register(schema)
        .ok_or_else(|| ApiError::internal("no stock register in schema"))?;

    // This document's movements, grouped by (item, warehouse).
    let rows = sqlx::query(&format!(
        "SELECT {}, {} , SUM({}) AS qty FROM {} \
         WHERE document_type = ? AND document_id = ? GROUP BY {}, {}",
        register.item_dim,
        register.warehouse_dim,
        register.resource,
        register.table(),
        register.item_dim,
        register.warehouse_dim
    ))
    .bind(&entity.name)
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;
    let balances = load_balances(tx, &register).await?;

    // Protection: removing these movements must not drive stock negative.
    // (current balance already includes this document's movements.)
    for row in &rows {
        let json = db::row_to_json(row);
        let product = json
            .get(&register.item_dim)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let warehouse = json
            .get(&register.warehouse_dim)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let qty = json.get("qty").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let have = balances
            .get(&(product.clone(), warehouse.clone()))
            .copied()
            .unwrap_or(0.0);
        if have - qty < -1e-9 {
            return Err(ApiError::bad_request(format!(
                "Unposting would drive stock negative: {} (would be {})",
                product,
                have - qty
            )));
        }
    }

    // Delete exactly this document's movements.
    let removed = sqlx::query(&format!(
        "DELETE FROM {} WHERE document_type = ? AND document_id = ?",
        register.table()
    ))
    .bind(&entity.name)
    .bind(id)
    .execute(&mut **tx)
    .await?
    .rows_affected();

    // Delete this document's rows from every other register too —
    // including information-register rows its posting wrote with
    // write_info (step 7.2) and ledger rows its posting wrote with
    // post_entry (step 8.2). The stock register was handled above.
    let mut removed_info = 0u64;
    let mut removed_ledger = 0u64;
    for reg in &schema.registers {
        if reg.name == register.name {
            continue;
        }
        let n = sqlx::query(&format!(
            "DELETE FROM register_{} WHERE document_type = ? AND document_id = ?",
            reg.name
        ))
        .bind(&entity.name)
        .bind(id)
        .execute(&mut **tx)
        .await?
        .rows_affected();
        if reg.register_type == RegisterType::Information {
            removed_info += n;
        }
        if reg.register_type == RegisterType::Accounting {
            removed_ledger += n;
        }
    }

    // Mark the document a draft again (guarded: only if still posted).
    let affected = sqlx::query(&format!(
        "UPDATE {} SET posted = 0 WHERE id = ? AND posted = 1",
        entity.table()
    ))
    .bind(id)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if affected != 1 {
        return Err(ApiError::bad_request(
            "document was already unposted or no longer exists",
        ));
    }

    Ok(json!({
        "document": entity.name,
        "id": id,
        "posted": false,
        "removed_movements": removed,
        "removed_info": removed_info,
        "removed_ledger": removed_ledger,
    }))
}

async fn load_header(
    tx: &mut db::Tx<'_>,
    entity: &EntityDef,
    id: &str,
) -> Result<JsonValue, ApiError> {
    let sql = format!("SELECT * FROM {} WHERE id = ?", entity.table());
    let row = sqlx::query(&sql)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("document '{}' not found", id)))?;
    Ok(db::row_to_json(&row))
}

async fn load_lines(
    tx: &mut db::Tx<'_>,
    entity: &EntityDef,
    id: &str,
) -> Result<Vec<JsonValue>, ApiError> {
    let sql = format!(
        "SELECT * FROM {} WHERE parent_id = ? ORDER BY line_no",
        entity.lines_table()
    );
    let rows = sqlx::query(&sql)
        .bind(id)
        .fetch_all(&mut **tx)
        .await?;
    Ok(rows.iter().map(db::row_to_json).collect())
}

/// Current stock balances: (item, warehouse) -> SUM(resource).
async fn load_balances(
    tx: &mut db::Tx<'_>,
    reg: &StockRegister,
) -> Result<HashMap<(String, String), f64>, ApiError> {
    let rows = sqlx::query(&format!(
        "SELECT {}, {}, COALESCE(SUM({}), 0) AS balance \
         FROM {} GROUP BY {}, {}",
        reg.item_dim, reg.warehouse_dim, reg.resource, reg.table(), reg.item_dim,
        reg.warehouse_dim
    ))
    .fetch_all(&mut **tx)
    .await?;
    let mut map = HashMap::new();
    for row in rows {
        let json = db::row_to_json(&row);
        let product = json
            .get(&reg.item_dim)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let warehouse = json
            .get(&reg.warehouse_dim)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let balance = json.get("balance").and_then(|v| v.as_f64()).unwrap_or(0.0);
        map.insert((product, warehouse), balance);
    }
    Ok(map)
}

/// Register the Rhai `get_latest(register, filter)` function on an
/// engine: the newest matching row of an information register as a
/// Map, or `()` when there is none. `info_data` is the pre-loaded
/// snapshot (newest first). Shared by posting scripts and job scripts.
pub(crate) fn register_get_latest(
    engine: &mut rhai::Engine,
    info_data: Arc<HashMap<String, Vec<JsonValue>>>,
) {
    engine.register_fn(
        "get_latest",
        move |register: String, filter: rhai::Map| -> rhai::Dynamic {
            let Some(rows) = info_data.get(&register) else {
                return rhai::Dynamic::UNIT;
            };
            for row in rows {
                if row_matches_filter(row, &filter) {
                    return rhai::serde::to_dynamic(row).unwrap_or(rhai::Dynamic::UNIT);
                }
            }
            rhai::Dynamic::UNIT
        },
    );
}

/// Does one information-register row match every entry of a Rhai
/// `get_latest` filter map? A missing column never matches.
pub(crate) fn row_matches_filter(row: &JsonValue, filter: &rhai::Map) -> bool {
    for (key, want) in filter.iter() {
        let Some(have) = row.get(key.as_str()) else {
            return false;
        };
        if !dynamic_matches(have, want) {
            return false;
        }
    }
    true
}

/// Compare a JSON row value with a Rhai filter value. Numbers compare
/// numerically (an integer filter matches a REAL column); everything
/// else compares exactly.
fn dynamic_matches(have: &JsonValue, want: &rhai::Dynamic) -> bool {
    let Ok(want_json) = rhai::serde::from_dynamic::<JsonValue>(want) else {
        return false;
    };
    match (have, &want_json) {
        (JsonValue::Number(a), JsonValue::Number(b)) => a
            .as_f64()
            .zip(b.as_f64())
            .map(|(x, y)| (x - y).abs() < 1e-9)
            .unwrap_or(false),
        (a, b) => a == b,
    }
}
