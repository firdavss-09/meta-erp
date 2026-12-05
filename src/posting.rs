use std::collections::HashMap;

use serde::Deserialize;
use serde_json::{json, Value as JsonValue};
use sqlx::SqlitePool;

use crate::db;
use crate::error::ApiError;
use crate::metadata::{EntityDef, EntityKind, Schema, StockRegister};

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
    // NOTE: rhai::Engine and rhai::Scope are !Send (Rc inside), so the
    // whole evaluation lives in its own block and is dropped before the
    // awaits below — otherwise the handler future would not be Send.
    let movements: Vec<Movement> = {
        let engine = rhai::Engine::new();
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
        result
            .iter()
            .map(|item| {
                rhai::serde::from_dynamic::<Movement>(item).map_err(|e| {
                    ApiError::bad_request(format!("bad movement from script: {}", e))
                })
            })
            .collect::<Result<Vec<_>, _>>()?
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
