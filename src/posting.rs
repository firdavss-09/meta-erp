use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use rust_decimal::Decimal;
use rust_decimal::prelude::FromPrimitive;
use serde_json::{json, Value as JsonValue};
use sqlx::Row;
use crate::db::AnyPool;

use crate::db::{self, decimal_json, json_to_decimal};
use crate::error::ApiError;
use crate::fifo;
use crate::metadata::{EntityDef, EntityKind, RegisterType, Schema, StockRegister};
use crate::values::dec_from_f64;

/// One register movement returned by a Rhai posting script.
/// Step 9.1: quantities are Decimal — exact, never float.
/// WMS (v1.0, block 1): `batch_no` / `expiry_date` come from the
/// movement map when the script put them there (the receipt line's
/// batch fields); None = the line had none.
#[derive(Debug, Clone)]
struct Movement {
    product: String,
    warehouse: String,
    quantity: Decimal,
    batch_no: Option<String>,
    expiry_date: Option<String>,
}

/// Post a document: run its Rhai script, write register movements and
/// mark the document posted — all inside ONE SQLite transaction.
/// Any error (script throw, insufficient stock, missing script) rolls
/// the whole transaction back.
pub async fn post_document(
    pool: &AnyPool,
    schema: &Schema,
    scripts_dir: &std::path::Path,
    plugins: &crate::plugins::PluginSet,
    doc_name: &str,
    id: &str,
) -> Result<JsonValue, ApiError> {
    let entity = crate::metadata::resolve_entity(schema, doc_name)
        .filter(|e| e.kind == EntityKind::Document)
        .ok_or_else(|| ApiError::not_found(format!("document '{}' not found", doc_name)))?;

    let mut tx = pool.begin().await?;
    let result = post_inner(&mut tx, schema, scripts_dir, plugins, &entity, id).await;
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

/// Post a document inside the caller's transaction (BUG-12): the MCP
/// `create_and_post_document` tool inserts the header, its lines and
/// the audit row and posts in ONE transaction — a failed posting rolls
/// the whole create back, so no orphan `posted = 0` draft is left.
pub(crate) async fn post_in_tx(
    tx: &mut db::Tx<'_>,
    schema: &Schema,
    scripts_dir: &std::path::Path,
    plugins: &crate::plugins::PluginSet,
    entity: &EntityDef,
    id: &str,
) -> Result<JsonValue, ApiError> {
    post_inner(tx, schema, scripts_dir, plugins, entity, id).await
}

/// BUG-01 / BUG-14: a document cannot be posted without lines, and no
/// line may carry a non-positive `quantity` or a negative `price`
/// (checked when the line schema declares those fields). The posting
/// scripts check the same rules, but the engine refuses the bad
/// document BEFORE the script runs — a replaced script can never post
/// a negative-quantity or empty document.
fn validate_postable_lines(entity: &EntityDef, lines: &[JsonValue]) -> Result<(), ApiError> {
    if entity.kind != EntityKind::Document || entity.lines.is_empty() {
        return Ok(());
    }
    if lines.is_empty() {
        return Err(ApiError::bad_request(format!(
            "{}: a document needs at least one line (lines is empty)",
            entity.name
        )));
    }
    let has_qty = entity.lines.iter().any(|f| f.name == "quantity");
    let has_price = entity.lines.iter().any(|f| f.name == "price");
    for (i, line) in lines.iter().enumerate() {
        if has_qty {
            let qty = line.get("quantity").and_then(json_to_decimal);
            if !matches!(qty, Some(q) if q > Decimal::ZERO) {
                return Err(ApiError::bad_request(format!(
                    "lines[{}]: quantity must be greater than 0",
                    i
                )));
            }
        }
        if has_price {
            if let Some(price) = line.get("price").and_then(json_to_decimal) {
                if price < Decimal::ZERO {
                    return Err(ApiError::bad_request(format!(
                        "lines[{}]: price must not be negative",
                        i
                    )));
                }
            }
        }
    }
    Ok(())
}

async fn post_inner(
    tx: &mut db::Tx<'_>,
    schema: &Schema,
    scripts_dir: &std::path::Path,
    plugins: &crate::plugins::PluginSet,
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

    // BUG-01 / BUG-14: an empty document or a line with quantity <= 0
    // or price < 0 is refused here, before the script runs and before
    // anything is written (the scripts check the same rules again).
    validate_postable_lines(entity, &lines)?;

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
    // Block 3 (config packs): a schema may have no stock register at
    // all (pure accounting / CRM / payroll packs) — then there are no
    // balances and the stock map stays empty; a script that returns
    // movements in such a schema fails below with a clear error.
    let register = crate::metadata::stock_register(schema);
    let balances = match &register {
        Some(reg) => load_balances(tx, reg).await?,
        None => HashMap::new(),
    };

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

    // 3c. Multi-currency (v1.0, block 1): the latest exchange rate
    // per currency from the `exchange_rates` information register
    // (dimension `currency`, resource `rate`; newest row wins — the
    // snapshot is newest-first, so the first row per currency is
    // the latest). Absent register = empty map (single-currency
    // mode). Computed here as plain (currency, Decimal) pairs; the
    // Rhai Map itself is built inside the eval block below.
    let mut rates_vec: Vec<(String, Decimal)> = vec![];
    if let Some(reg) = schema
        .registers
        .iter()
        .find(|r| r.name.eq_ignore_ascii_case("exchange_rates"))
    {
        let currency_dim = reg
            .dimensions
            .first()
            .map(|f| f.name.as_str())
            .unwrap_or("currency");
        let rate_res = reg
            .resources
            .first()
            .map(|f| f.name.as_str())
            .unwrap_or("rate");
        if let Some(rows) = info_data.get(&reg.name) {
            let mut seen: HashSet<String> = HashSet::new();
            for row in rows {
                let Some(currency) = row
                    .get(currency_dim)
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                else {
                    continue;
                };
                if !seen.insert(currency.clone()) {
                    continue;
                }
                let rate = row
                    .get(rate_res)
                    .and_then(json_to_decimal)
                    .unwrap_or(Decimal::ONE);
                rates_vec.push((currency, rate));
            }
        }
    }

    // 3d. WMS package factor (v1.0, block 1): product id -> units
    // in one package, from the stock register's item catalog when
    // it has a `units_in_package` field; a missing field (or a
    // missing/NULL value) means 1 — scripts treat a missing key as
    // dec(1) anyway. Plain pairs here; the Rhai Map is built inside
    // the eval block.
    let mut pkg_vec: Vec<(String, Decimal)> = vec![];
    if let Some(cat_name) = register.as_ref().and_then(|r| r.item_ref.as_ref()) {
        let has_pkg_field = schema
            .catalogs
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(cat_name))
            .map(|c| c.fields.iter().any(|f| f.name == "units_in_package"))
            .unwrap_or(false);
        if has_pkg_field {
            let rows = sqlx::query(&format!(
                "SELECT id, units_in_package FROM catalog_{}",
                cat_name
            ))
            .fetch_all(&mut **tx)
            .await?;
            for row in rows {
                let j = db::row_to_json(&row);
                let Some(id) = j.get("id").and_then(|v| v.as_str()).map(|s| s.to_string())
                else {
                    continue;
                };
                let factor = j
                    .get("units_in_package")
                    .and_then(json_to_decimal)
                    .unwrap_or(Decimal::ONE);
                pkg_vec.push((id, factor));
            }
        }
    }
    // Base currency for the scripts ("" = single-currency mode).
    let base_currency = schema.base_currency.clone().unwrap_or_default();

    // 3e. FIFO snapshot for the script's `fifo_cost(item, warehouse,
    //     qty)` helper (BUG-11): the batches a sale would consume right
    //     now, in the exact FEFO/FIFO order `fifo::consume_fifo` uses.
    //     The script uses it to know the COGS before posting the cost
    //     entry (Dr 9110 / Cr 2910). It sees the PRE-posting state only
    //     (batches created by this very document are not in it — a
    //     receipt has no cost entry to post).
    let fifo_snapshot: Vec<(String, String, Decimal, Decimal)> =
        match crate::metadata::fifo_register(schema) {
            Some(fifo_reg) => {
                let rows = sqlx::query(&format!(
                    "SELECT item, warehouse, quantity, unit_cost FROM _batches \
                     WHERE register = $1 AND CAST(quantity AS REAL) > 0 \
                     ORDER BY expiry_date IS NULL, expiry_date ASC, date ASC, {}",
                    db::rowid_expr("ASC")
                ))
                .bind(&fifo_reg.name)
                .fetch_all(&mut **tx)
                .await?;
                rows.iter()
                    .map(|row| {
                        let item = row.try_get::<String, _>("item").unwrap_or_default();
                        let warehouse =
                            row.try_get::<String, _>("warehouse").unwrap_or_default();
                        let qty = row
                            .try_get::<String, _>("quantity")
                            .ok()
                            .and_then(|s| Decimal::from_str(&s).ok())
                            .unwrap_or(Decimal::ZERO);
                        let unit_cost = row
                            .try_get::<String, _>("unit_cost")
                            .ok()
                            .and_then(|s| Decimal::from_str(&s).ok())
                            .unwrap_or(Decimal::ZERO);
                        (item, warehouse, qty, unit_cost)
                    })
                    .collect()
            }
            None => vec![],
        };

    // 4. Prepare script inputs. `stock` holds balances only for the
    //    (item, warehouse) pairs used by this document (0 default),
    //    so the script can read stock[key] without nil checks.
    //    Step 9.1: balances are Decimals, serialized as JSON numbers.
    let mut stock_obj = serde_json::Map::new();
    if let Some(reg) = &register {
        for line in &lines {
            let product = line
                .get(&reg.item_dim)
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let warehouse = header
                .get(&reg.warehouse_dim)
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let key = format!("{}|{}", product, warehouse);
            let balance = balances
                .get(&(product.to_string(), warehouse.to_string()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            stock_obj.insert(key, decimal_json(balance));
        }
    }
    let mut doc_obj = header.clone();
    if let JsonValue::Object(map) = &mut doc_obj {
        // Tabular section, exposed under both names: `doc.lines` (schema
        // name) and `doc.items` (the name posting scripts use, step 4.2).
        map.insert("lines".to_string(), JsonValue::Array(lines.clone()));
        map.insert("items".to_string(), JsonValue::Array(lines.clone()));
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
    //    And one more (v1.0, BUG-11):
    //      fifo_cost(item, warehouse, qty)
    //        -> the FIFO/FEFO cost of consuming `qty` of `item` from
    //        `warehouse`, quoted against the pre-posting batches. The
    //        calls of one script share a virtual batch state, so two
    //        lines of the same product get the same total cost the
    //        real consumption (step 7e) produces. Scripts post the
    //        cost entry with it: post_entry("9110", "2910", cogs).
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
        // Step 9.1: exact decimal arithmetic inside scripts.
        // `dec(0.1) * dec(3)` is exactly 0.3 — Rhai's native f64
        // would give 0.30000000000000004. Scripts use dec() for money
        // totals; plain numbers still work (they cross into Rust
        // through dec_from_f64, which is exact for short decimals).
        register_decimal(&mut engine);
        {
            // fifo_cost(item, warehouse, qty) (BUG-11): quote the FIFO
            // cost of consuming `qty` against a virtual copy of the
            // pre-posting batches. The virtual state is shared by every
            // call of this script run, so two sale lines of the same
            // product deduct from the same batches in order — exactly
            // what step 7e will do for real.
            let mut by_key: HashMap<(String, String), Vec<(Decimal, Decimal)>> =
                HashMap::new();
            for (item, warehouse, qty, unit_cost) in &fifo_snapshot {
                by_key
                    .entry((item.clone(), warehouse.clone()))
                    .or_default()
                    .push((*qty, *unit_cost));
            }
            let virtual_batches = Arc::new(Mutex::new(by_key));
            engine.register_fn(
                "fifo_cost",
                move |item: String, warehouse: String, quantity: Decimal| -> Decimal {
                    fifo_cost_quote(&virtual_batches, &item, &warehouse, quantity)
                },
            );
        }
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
        // Multi-currency + WMS (v1.0, block 1): `rates` is
        // currency code -> latest rate (Decimal, base units per 1
        // foreign unit); `pkg_factor` is product id -> units in one
        // package (Decimal); `base_currency` is the schema's base
        // currency ("" when the schema declares none). Built here —
        // rhai::Map is !Send, so it must not cross an await.
        let mut rates_map = rhai::Map::new();
        for (currency, rate) in &rates_vec {
            rates_map.insert(currency.clone().into(), rhai::Dynamic::from(*rate));
        }
        scope.push("rates", rates_map);
        let mut pkg_map = rhai::Map::new();
        for (product, factor) in &pkg_vec {
            pkg_map.insert(product.clone().into(), rhai::Dynamic::from(*factor));
        }
        scope.push("pkg_factor", pkg_map);
        scope.push("base_currency", base_currency.clone());
        let result: rhai::Array = engine
            .eval_with_scope(&mut scope, &script)
            .map_err(|e| ApiError::bad_request(format!("Rhai script error: {}", e)))?;
        // Movements are extracted by hand (not via serde): a quantity
        // may be a plain Rhai number or a Decimal from dec() — both
        // become the same exact Decimal in Rust.
        let movements: Vec<Movement> = result
            .iter()
            .map(|item| -> Result<Movement, ApiError> {
                let map = item.clone().try_cast::<rhai::Map>().ok_or_else(|| {
                    ApiError::bad_request("bad movement from script: not a map".to_string())
                })?;
                let product = map
                    .get("product")
                    .and_then(|v| v.clone().try_cast::<String>())
                    .ok_or_else(|| {
                        ApiError::bad_request(
                            "bad movement from script: missing product".to_string(),
                        )
                    })?;
                let warehouse = map
                    .get("warehouse")
                    .and_then(|v| v.clone().try_cast::<String>())
                    .ok_or_else(|| {
                        ApiError::bad_request(
                            "bad movement from script: missing warehouse".to_string(),
                        )
                    })?;
                let quantity = map
                    .get("quantity")
                    .and_then(dynamic_to_decimal)
                    .ok_or_else(|| {
                        ApiError::bad_request(
                            "bad movement from script: missing quantity".to_string(),
                        )
                    })?;
                // WMS (v1.0, block 1): a missing key — or a key the
                // script never set — is None (NULL in _batches).
                // try_cast returns Option, so a () value is None too.
                let batch_no = map
                    .get("batch_no")
                    .and_then(|v| v.clone().try_cast::<String>());
                let expiry_date = map
                    .get("expiry_date")
                    .and_then(|v| v.clone().try_cast::<String>());
                Ok(Movement {
                    product,
                    warehouse,
                    quantity,
                    batch_no,
                    expiry_date,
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
                    let json_value = dynamic_to_json(value).map_err(|e| {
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
        // Dynamic — an integer total stays an integer, a dec() total
        // is a Decimal) becomes JSON, so it can be read as Decimal
        // after the block.
        let pending_entries_json: Vec<(String, String, JsonValue, String)> = {
            let guard = pending_entries
                .lock()
                .map_err(|_| ApiError::internal("post_entry queue is poisoned"))?;
            let mut out = Vec::with_capacity(guard.len());
            for (debit, credit, amount, memo) in guard.iter() {
                let amount_json = dynamic_to_json(amount).map_err(|e| {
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
                    let json_value = dynamic_to_json(value).map_err(|e| {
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
    // Block 3: movements need a stock register to land in. A
    // stock-less schema may still post ledger-only / record-only
    // documents (empty movement list); a script that returns
    // movements there is a schema mistake — fail it plainly.
    if !movements.is_empty() && register.is_none() {
        return Err(ApiError::bad_request(
            "document returns stock movements but the schema has no stock register".to_string(),
        ));
    }

    // (No finiteness check here: a Decimal is always finite — NaN and
    // infinity cannot exist in the decimal world, unlike f64.)

    // 6. Safety net in Rust (the script already checks): a negative
    //    movement must never drive stock below zero. Step 9.1: the
    //    comparison is exact Decimal arithmetic — no epsilon is needed
    //    (the old -1e-9 fudge existed only because floats lie).
    //    The check is CUMULATIVE per (product, warehouse): the movements
    //    of one document are replayed in order against the pre-posting
    //    balance, so two lines of the same product cannot both pass
    //    against the same balance (6 + 6 against stock 10 would leave -2).
    let mut planned: HashMap<(String, String), Decimal> = HashMap::new();
    for m in &movements {
        let key = (m.product.clone(), m.warehouse.clone());
        let have = balances.get(&key).copied().unwrap_or(Decimal::ZERO);
        let already = planned.get(&key).copied().unwrap_or(Decimal::ZERO);
        let after = have - already + m.quantity;
        if after < Decimal::ZERO {
            return Err(ApiError::bad_request(format!(
                "Omborda tovar yetarli emas: {} (mavjud: {}, kerak: {})",
                m.product,
                have - already,
                -m.quantity
            )));
        }
        planned.insert(key, already - m.quantity);
    }

    // 6b. WASM plugins (step 9.5): after the Rhai script and the
    //    stock check, before anything is written. A rejecting plugin
    //    fails the posting (400) and the transaction rolls back.
    //    The input is the document + the movements + the exact
    //    Decimal total of the lines.
    let plugin_notes = if plugins.is_empty() {
        vec![]
    } else {
        let mut total = Decimal::ZERO;
        for line in &lines {
            let qty = line
                .get("quantity")
                .and_then(json_to_decimal)
                .unwrap_or(Decimal::ZERO);
            let price = line
                .get("price")
                .and_then(json_to_decimal)
                .unwrap_or(Decimal::ZERO);
            total += qty * price;
        }
        let plugin_input = json!({
            "document": doc_obj,
            "movements": movements.iter().map(|m| json!({
                "product": m.product,
                "warehouse": m.warehouse,
                "quantity": decimal_json(m.quantity),
            })).collect::<Vec<_>>(),
            "total": decimal_json(total),
        });
        plugins.run_all(&plugin_input)?
    };

    // 7. Write the movements into the stock register (inside the transaction).
    //    document_type + document_id identify the source document, so an
    //    unpost can delete exactly this document's movements (step 4.1).
    //    The script's `product` key is the register's item-dimension value.
    //    (Block 3: skipped when the schema has no stock register — the
    //    check above already rejected a non-empty list in that case.)
    if let Some(register) = &register {
        for m in &movements {
            let movement_id = uuid::Uuid::new_v4().to_string();
            let sql = format!(
                "INSERT INTO {} (id, document_id, document_type, date, {}, {}, {}) VALUES ($1, $2, $3, $4, $5, $6, $7)",
                register.table(),
                register.item_dim,
                register.warehouse_dim,
                register.resource
            );
            let mut query = sqlx::query(&sql)
                .bind(movement_id)
                .bind(id)
                .bind(&entity.name)
                .bind(&date)
                .bind(&m.product)
                .bind(&m.warehouse);
            // Block 2: the movement quantity lands in the register's
            // REAL / DOUBLE PRECISION resource column — bind it through
            // db::bind_decimal (text is rejected on PostgreSQL).
            query = crate::db::bind_decimal(query, m.quantity);
            query.execute(&mut **tx).await?;
        }
    }

    // 7e. FIFO costing (step 9.1): when the stock register has
    // `costing: fifo`, every positive movement opens a priced batch
    // (the receipt line's price) and every negative movement
    // consumes the oldest batches first, computing COGS and profit.
    // Same transaction as everything else.
    let mut total_cogs = Decimal::ZERO;
    let mut total_profit = Decimal::ZERO;
    if let Some(fifo_reg) = crate::metadata::fifo_register(schema) {
        // Block 3: a FIFO register is an accumulation register with
        // two dimensions, so stock_register found it too — `register`
        // is Some whenever this branch runs.
        if let Some(register) = &register {
            if fifo_reg.name == register.name {
                let mut used_lines: HashSet<usize> = HashSet::new();
                // Package factors (v1.0, block 1) for the line-price
                // match below: product id -> units in one package.
                let pkg_map: HashMap<String, Decimal> =
                    pkg_vec.iter().cloned().collect();
                for m in &movements {
                    if m.quantity > Decimal::ZERO {
                        let unit_cost = match_line_price(
                            &lines,
                            &register.item_dim,
                            &m.product,
                            &m.quantity,
                            &mut used_lines,
                            &pkg_map,
                        );
                        fifo::create_batch(
                            &mut **tx,
                            &fifo_reg.name,
                            &m.product,
                            &m.warehouse,
                            m.quantity,
                            unit_cost,
                            (&entity.name, id),
                            &date,
                            m.batch_no.as_deref(),
                            m.expiry_date.as_deref(),
                        )
                        .await?;
                    } else if m.quantity < Decimal::ZERO {
                        let qty = -m.quantity;
                        let cogs = fifo::consume_fifo(
                            tx,
                            &fifo_reg.name,
                            &m.product,
                            &m.warehouse,
                            qty,
                            (&entity.name, id),
                        )
                        .await?;
                        let unit_price = match_line_price(
                            &lines,
                            &register.item_dim,
                            &m.product,
                            &qty,
                            &mut used_lines,
                            &pkg_map,
                        );
                        let revenue = qty * unit_price;
                        fifo::record_cogs(
                            &mut **tx,
                            (&entity.name, id),
                            &m.product,
                            &m.warehouse,
                            qty,
                            revenue,
                            cogs,
                            &date,
                        )
                        .await?;
                        total_cogs += cogs;
                        total_profit += revenue - cogs;
                    }
                }
            }
        }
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
            // Step 9.1: the amount is a Decimal. Money is rounded to
            // 2 places here — the standard accounting rule — so a
            // script total of 0.30000000000000004 (f64 arithmetic)
            // lands as exactly 0.30, and a dec() total is already exact.
            let Some(amount) = amount_json
                .as_number()
                .and_then(|n| Decimal::from_str(&n.to_string()).ok())
                .or_else(|| {
                    amount_json
                        .as_str()
                        .and_then(|s| Decimal::from_str(s).ok())
                })
            else {
                return Err(ApiError::bad_request(
                    "post_entry: amount must be a number",
                ));
            };
            let amount = amount.round_dp(2);
            if amount <= Decimal::ZERO {
                return Err(ApiError::bad_request(format!(
                    "post_entry: amount must be a positive number, got {}",
                    amount
                )));
            }
            for (account, debit, credit) in [
                (debit_account.as_str(), amount, Decimal::ZERO),
                (credit_account.as_str(), Decimal::ZERO, amount),
            ] {
                db::insert_ledger_row(
                    tx,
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
        "UPDATE {} SET posted = 1 WHERE id = $1 AND posted = 0",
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
        // Step 9.1: FIFO costing of this posting (0 when the schema
        // has no FIFO register or the document sold nothing).
        "cogs": decimal_json(total_cogs),
        "profit": decimal_json(total_profit),
        // Step 9.5: the plugins that ran, and their notes.
        "plugins": plugins.count(),
        "plugin_notes": plugin_notes,
    }))
}

// ---------------------------------------------------------------------------
// Step 4.1 — unposting: delete this document's register movements and
// mark it a draft again, in one transaction. Refuses when removing the
// movements would drive any stock balance below zero.
// ---------------------------------------------------------------------------

pub async fn unpost_document(
    pool: &AnyPool,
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

    // Block 3: a schema may have no stock register (pure accounting /
    // CRM / payroll packs) — then the document has no movements to
    // check or delete; only its info/ledger rows are removed below.
    let register = crate::metadata::stock_register(schema);
    let mut removed = 0u64;
    if let Some(register) = &register {
        // This document's movements, summed per (item, warehouse) in
        // Rust with Decimal — SQL SUM over a REAL column is float
        // arithmetic (0.1 + 0.2 = 0.30000000000000004), and the guard
        // below compares the total with the exact Decimal balance.
        let rows = sqlx::query(&format!(
            "SELECT {}, {}, {} FROM {} WHERE document_type = $1 AND document_id = $2",
            register.item_dim,
            register.warehouse_dim,
            register.resource,
            register.table(),
        ))
        .bind(&entity.name)
        .bind(id)
        .fetch_all(&mut **tx)
        .await?;
        let balances = load_balances(tx, &register).await?;
        let mut by_key: HashMap<(String, String), Decimal> = HashMap::new();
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
            let qty = json
                .get(&register.resource)
                .and_then(json_to_decimal)
                .unwrap_or(Decimal::ZERO);
            *by_key.entry((product, warehouse)).or_insert(Decimal::ZERO) += qty;
        }

        // Protection: removing these movements must not drive stock negative.
        // (current balance already includes this document's movements.)
        for ((product, warehouse), qty) in &by_key {
            let have = balances
                .get(&(product.clone(), warehouse.clone()))
                .copied()
                .unwrap_or(Decimal::ZERO);
            if have - *qty < Decimal::ZERO {
                let remaining = have - *qty;
                return Err(ApiError::bad_request(format!(
                    "Cannot unpost {}: the FIFO batch(es) for {} in {} were already consumed by a later sale. Removing this document's receipt of {} would leave {} on hand ({} - {} = {}), i.e. negative stock. Unpost the later sales first, or correct them before retrying.",
                    entity.name, product, warehouse, qty, remaining, have, qty, remaining
                )));
            }
        }

        // Step 9.1 — FIFO guard: a receipt whose batches were already
        // consumed by a later sale cannot be unposted — the sale's COGS
        // would point at batches that no longer exist.
        if fifo::batches_consumed(tx, (&entity.name, id)).await? {
            return Err(ApiError::bad_request(format!(
                "Cannot unpost {}: its FIFO batch(es) were already consumed by a later sale, so the remaining stock would go negative and the later sale's COGS would point at deleted batches. Unpost the later sales first (newest first), then retry.",
                entity.name
            )));
        }

        // Delete exactly this document's movements.
        removed = sqlx::query(&format!(
            "DELETE FROM {} WHERE document_type = $1 AND document_id = $2",
            register.table()
        ))
        .bind(&entity.name)
        .bind(id)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    }

    // Delete this document's rows from every other register too —
    // including information-register rows its posting wrote with
    // write_info (step 7.2) and ledger rows its posting wrote with
    // post_entry (step 8.2). The stock register was handled above.
    let mut removed_info = 0u64;
    let mut removed_ledger = 0u64;
    for reg in &schema.registers {
        if register.as_ref().is_some_and(|r| r.name == reg.name) {
            continue;
        }
        let n = sqlx::query(&format!(
            "DELETE FROM register_{} WHERE document_type = $1 AND document_id = $2",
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

    // Step 9.3: the ledger is a hash chain over insertion order — removing
    // a document's rows from the middle would leave the next row pointing
    // at a hash that no longer exists, and `verify-integrity` would report
    // a false tamper alarm. Re-chain the remaining rows in the same
    // transaction: rows before the removed block keep their hashes, only
    // the tail is rewritten (an unpost of the newest rows writes nothing).
    if removed_ledger > 0 {
        for reg in &schema.registers {
            if reg.register_type == RegisterType::Accounting {
                db::rechain_ledger(tx, &format!("register_{}", reg.name)).await?;
            }
        }
    }

    // Step 9.1 — undo the FIFO traces: put consumed quantities back
    // into their batches (a sale), delete the batches this document
    // created (a receipt) and its COGS rows.
    let (restored_batches, removed_batches, removed_cogs) =
        fifo::undo_fifo(tx, (&entity.name, id)).await?;

    // Mark the document a draft again (guarded: only if still posted).
    let affected = sqlx::query(&format!(
        "UPDATE {} SET posted = 0 WHERE id = $1 AND posted = 1",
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
        "restored_batches": restored_batches,
        "removed_batches": removed_batches,
        "removed_cogs": removed_cogs,
    }))
}

async fn load_header(
    tx: &mut db::Tx<'_>,
    entity: &EntityDef,
    id: &str,
) -> Result<JsonValue, ApiError> {
    let sql = format!(
        "SELECT {} FROM {} WHERE id = $1",
        db::select_list(&db::entity_columns(entity)),
        entity.table()
    );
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
        "SELECT {} FROM {} WHERE parent_id = $1 ORDER BY line_no",
        db::select_list(&db::line_columns(entity)),
        entity.lines_table()
    );
    let rows = sqlx::query(&sql)
        .bind(id)
        .fetch_all(&mut **tx)
        .await?;
    Ok(rows.iter().map(db::row_to_json).collect())
}

/// Current stock balances: (item, warehouse) -> SUM(resource).
/// Step 9.1: the sum is computed in Rust with Decimal — the SQL
/// SUM would be float arithmetic (0.1 + 0.2 = 0.30000000000000004).
async fn load_balances(
    tx: &mut db::Tx<'_>,
    reg: &StockRegister,
) -> Result<HashMap<(String, String), Decimal>, ApiError> {
    let rows = sqlx::query(&format!(
        "SELECT {}, {}, {} FROM {}",
        reg.item_dim, reg.warehouse_dim, reg.resource, reg.table()
    ))
    .fetch_all(&mut **tx)
    .await?;
    let mut map: HashMap<(String, String), Decimal> = HashMap::new();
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
        let qty = json
            .get(&reg.resource)
            .and_then(json_to_decimal)
            .unwrap_or(Decimal::ZERO);
        *map.entry((product, warehouse)).or_default() += qty;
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

/// Quote the FIFO/FEFO cost of consuming `quantity` of `item` from
/// `warehouse` against the virtual batch state of the running script
/// (`fifo_cost` — see BUG-11). The batches are in the same order
/// `fifo::consume_fifo` reads them, and the consumed quantity is
/// deducted from the virtual state, so several calls for the same
/// product in one document add up to what the real consumption costs.
/// Running out of batches returns the cost of what was available — the
/// real step 7e then fails and rolls the posting back.
fn fifo_cost_quote(
    virtual_batches: &Arc<Mutex<HashMap<(String, String), Vec<(Decimal, Decimal)>>>>,
    item: &str,
    warehouse: &str,
    quantity: Decimal,
) -> Decimal {
    if quantity <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    let Ok(mut guard) = virtual_batches.lock() else {
        return Decimal::ZERO;
    };
    let Some(batches) = guard.get_mut(&(item.to_string(), warehouse.to_string())) else {
        return Decimal::ZERO;
    };
    let mut remaining = quantity;
    let mut cogs = Decimal::ZERO;
    for (qty, unit_cost) in batches.iter_mut() {
        if remaining <= Decimal::ZERO {
            break;
        }
        if *qty <= Decimal::ZERO {
            continue;
        }
        let take = remaining.min(*qty);
        cogs += take * *unit_cost;
        *qty -= take;
        remaining -= take;
    }
    cogs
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
    let Ok(want_json) = dynamic_to_json(want) else {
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

/// A Rhai value -> Decimal: a dec() value stays exact; a plain Rhai
/// number (i64 / f64) converts through its shortest string form, so
/// 0.1 stays 0.1 and 0.30000000000000004 becomes 0.3. A string holding
/// a decimal parses directly.
pub(crate) fn dynamic_to_decimal(value: &rhai::Dynamic) -> Option<Decimal> {
    if let Some(dec) = value.clone().try_cast::<Decimal>() {
        return Some(dec);
    }
    if let Some(n) = value.clone().try_cast::<i64>() {
        return Some(Decimal::from(n));
    }
    if let Some(f) = value.clone().try_cast::<f64>() {
        return dec_from_f64(f);
    }
    if let Some(s) = value.clone().try_cast::<String>() {
        return Decimal::from_str(&s).ok();
    }
    None
}

/// A Rhai value -> JSON. A Decimal becomes a JSON *number* (via
/// decimal_json — rust_decimal's own Serialize would make it a
/// string). Everything else goes through rhai::serde.
pub(crate) fn dynamic_to_json(value: &rhai::Dynamic) -> Result<JsonValue, String> {
    if let Some(dec) = value.clone().try_cast::<Decimal>() {
        return Ok(decimal_json(dec));
    }
    rhai::serde::from_dynamic::<JsonValue>(value).map_err(|e| e.to_string())
}

/// Register the Decimal type on a Rhai engine (step 9.1): `dec(x)`
/// builds an exact decimal from an integer, a float or a string, and
/// the usual arithmetic and comparison operators work on it. Scripts
/// use it for money totals: `dec(item.quantity) * dec(item.price)`.
fn register_decimal(engine: &mut rhai::Engine) {
    engine.register_type_with_name::<Decimal>("Decimal");
    engine.register_fn("dec", |x: i64| Decimal::from(x));
    engine.register_fn("dec", |x: f64| Decimal::from_f64(x).unwrap_or_default());
    engine.register_fn("dec", |x: String| Decimal::from_str(&x).unwrap_or_default());
    engine.register_fn("dec", |x: Decimal| x);
    engine.register_fn("to_string", |d: Decimal| d.to_string());
    // Unary minus (v1.0, block 1): scripts negate a Decimal base
    // quantity (`quantity: -base_qty` in sales_invoice.rhai) — Rhai
    // has no built-in unary minus for a custom type.
    engine.register_fn("-", |d: Decimal| -d);
    // Decimal op Decimal
    engine.register_fn("+", |a: Decimal, b: Decimal| a + b);
    engine.register_fn("-", |a: Decimal, b: Decimal| a - b);
    engine.register_fn("*", |a: Decimal, b: Decimal| a * b);
    engine.register_fn("/", |a: Decimal, b: Decimal| a / b);
    engine.register_fn("==", |a: Decimal, b: Decimal| a == b);
    engine.register_fn("!=", |a: Decimal, b: Decimal| a != b);
    engine.register_fn(">", |a: Decimal, b: Decimal| a > b);
    engine.register_fn("<", |a: Decimal, b: Decimal| a < b);
    engine.register_fn(">=", |a: Decimal, b: Decimal| a >= b);
    engine.register_fn("<=", |a: Decimal, b: Decimal| a <= b);
    // Decimal op integer (Rhai literals like 0 are i64)
    engine.register_fn("+", |a: Decimal, b: i64| a + Decimal::from(b));
    engine.register_fn("+", |a: i64, b: Decimal| Decimal::from(a) + b);
    engine.register_fn("-", |a: Decimal, b: i64| a - Decimal::from(b));
    engine.register_fn("-", |a: i64, b: Decimal| Decimal::from(a) - b);
    engine.register_fn("*", |a: Decimal, b: i64| a * Decimal::from(b));
    engine.register_fn("*", |a: i64, b: Decimal| Decimal::from(a) * b);
    engine.register_fn("/", |a: Decimal, b: i64| a / Decimal::from(b));
    engine.register_fn("==", |a: Decimal, b: i64| a == Decimal::from(b));
    engine.register_fn("!=", |a: Decimal, b: i64| a != Decimal::from(b));
    engine.register_fn(">", |a: Decimal, b: i64| a > Decimal::from(b));
    engine.register_fn("<", |a: Decimal, b: i64| a < Decimal::from(b));
    engine.register_fn(">=", |a: Decimal, b: i64| a >= Decimal::from(b));
    engine.register_fn("<=", |a: Decimal, b: i64| a <= Decimal::from(b));
    // Decimal op float (a price read from a document is an f64)
    engine.register_fn(
        "*",
        |a: Decimal, b: f64| a * Decimal::from_f64(b).unwrap_or_default(),
    );
    engine.register_fn(
        "*",
        |a: f64, b: Decimal| Decimal::from_f64(a).unwrap_or_default() * b,
    );
    engine.register_fn(
        "+",
        |a: Decimal, b: f64| a + Decimal::from_f64(b).unwrap_or_default(),
    );
    engine.register_fn(
        "+",
        |a: f64, b: Decimal| Decimal::from_f64(a).unwrap_or_default() + b,
    );
    engine.register_fn(
        "==",
        |a: Decimal, b: f64| a == Decimal::from_f64(b).unwrap_or_default(),
    );
    engine.register_fn(
        ">",
        |a: Decimal, b: f64| a > Decimal::from_f64(b).unwrap_or_default(),
    );
    engine.register_fn(
        "<",
        |a: Decimal, b: f64| a < Decimal::from_f64(b).unwrap_or_default(),
    );
}

/// Find the price of the document line a movement came from (step
/// 9.1, FIFO): the first not-yet-used line with the same item and
/// quantity. `used` tracks the lines already matched, so two lines
/// for the same product at different prices match one-to-one.
/// 0 when no line matches (a script that posts without prices).
///
/// v1.0, block 1: a movement quantity is in BASE units while a line
/// quantity may be in packages — pass 2 matches a line whose
/// quantity * pkg_factor equals the movement quantity and returns
/// the price per base unit (price / pkg_factor), so FIFO costing
/// stays exact when products are received/sold by the package.
fn match_line_price(
    lines: &[JsonValue],
    item_dim: &str,
    product: &str,
    quantity: &Decimal,
    used: &mut HashSet<usize>,
    pkg: &HashMap<String, Decimal>,
) -> Decimal {
    // Pass 1: exact match — the v0.4.0 behavior (and the case when
    // pkg_factor is 1, i.e. every old schema).
    for (i, line) in lines.iter().enumerate() {
        if used.contains(&i) {
            continue;
        }
        let item = line
            .get(item_dim)
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if item != product {
            continue;
        }
        let qty = line.get("quantity").and_then(json_to_decimal);
        if qty != Some(*quantity) {
            continue;
        }
        used.insert(i);
        return line.get("price").and_then(json_to_decimal).unwrap_or(Decimal::ZERO);
    }
    // Pass 2: line in packages, movement in base units.
    if let Some(factor) = pkg.get(product) {
        if !factor.is_zero() {
            for (i, line) in lines.iter().enumerate() {
                if used.contains(&i) {
                    continue;
                }
                let item = line
                    .get(item_dim)
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if item != product {
                    continue;
                }
                let qty = line.get("quantity").and_then(json_to_decimal);
                if qty.map(|q| q * *factor) != Some(*quantity) {
                    continue;
                }
                used.insert(i);
                let price = line.get("price").and_then(json_to_decimal).unwrap_or(Decimal::ZERO);
                return price / *factor;
            }
        }
    }
    Decimal::ZERO
}
