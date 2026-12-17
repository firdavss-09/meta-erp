//! Step 9.1 — FIFO costing engine.
//!
//! A receipt creates one priced batch per line (item + warehouse +
//! quantity + the unit cost it came in at). A sale consumes the
//! oldest batches first and the engine computes the cost of goods
//! sold (COGS) and the profit from the sale price. Everything is
//! Decimal — quantities and costs are stored as exact decimal TEXT,
//! so no float ever touches a cost.
//!
//! Unposting is the mirror image: unposting a sale puts the consumed
//! quantities back into the exact batches they came from (the
//! consumption rows record that), and unposting a receipt deletes
//! its batches — unless a later sale already consumed them, in which
//! case the unpost is refused (the same spirit as the negative-stock
//! protection in posting.rs).

use std::str::FromStr;

use rust_decimal::Decimal;
use serde_json::{json, Value as JsonValue};
use sqlx::Row;

use crate::db::{decimal_json, json_to_decimal};
use crate::error::ApiError;

/// One batch row.
#[derive(Debug)]
struct Batch {
    id: String,
    quantity: Decimal,
    unit_cost: Decimal,
}

fn parse_dec(text: &str) -> Decimal {
    Decimal::from_str(text).unwrap_or(Decimal::ZERO)
}

/// Create one batch from a receipt movement: the goods came in at
/// `unit_cost` each. Runs inside the posting transaction.
/// WMS (v1.0, block 1): `batch_no` / `expiry_date` come from the
/// movement map (the receipt line's `batch_no` / `expiry_date`
/// fields); absent = NULL — a batch with no expiry sorts last under
/// FEFO, never first.
pub async fn create_batch<'e, E>(
    executor: E,
    register: &str,
    item: &str,
    warehouse: &str,
    quantity: Decimal,
    unit_cost: Decimal,
    document: (&str, &str),
    date: &str,
    batch_no: Option<&str>,
    expiry_date: Option<&str>,
) -> Result<(), ApiError>
where
    E: sqlx::Executor<'e, Database = sqlx::any::Any>,
{
    sqlx::query(
        "INSERT INTO _batches (id, register, item, warehouse, quantity, unit_cost, \
         document_type, document_id, date, batch_no, expiry_date) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(register)
    .bind(item)
    .bind(warehouse)
    .bind(quantity.to_string())
    .bind(unit_cost.to_string())
    .bind(document.0)
    .bind(document.1)
    .bind(date)
    .bind(batch_no)
    .bind(expiry_date)
    .execute(executor)
    .await?;
    Ok(())
}

/// Consume `quantity` of an item from the oldest batches first
/// (FIFO) and return the total cost of what was consumed. Every
/// consumption is recorded, so an unpost can put the goods back
/// into the exact batches they came from. Runs inside the posting
/// transaction. The caller has already checked that enough stock
/// exists, so running out of batches here is an internal error.
///
/// WMS (v1.0, block 1): FEFO — when expiry dates exist, the batch
/// expiring soonest goes first; batches with no expiry date sort
/// last (`expiry_date IS NULL` first in the ORDER BY puts NULLs
/// last under ASC), then the receipt date breaks ties.
pub async fn consume_fifo(
    tx: &mut crate::db::Tx<'_>,
    register: &str,
    item: &str,
    warehouse: &str,
    quantity: Decimal,
    document: (&str, &str),
) -> Result<Decimal, ApiError> {
    let rows = sqlx::query(&format!(
        "SELECT id, quantity, unit_cost FROM _batches \
         WHERE register = $1 AND item = $2 AND warehouse = $3 \
         AND CAST(quantity AS REAL) > 0 \
         ORDER BY expiry_date IS NULL, expiry_date ASC, date ASC, {}",
        crate::db::rowid_expr("ASC")
    ))
    .bind(register)
    .bind(item)
    .bind(warehouse)
    .fetch_all(&mut **tx)
    .await?;
    let mut remaining = quantity;
    let mut cogs = Decimal::ZERO;
    for row in rows {
        if remaining.is_zero() {
            break;
        }
        let batch = Batch {
            id: row.try_get::<String, _>("id").unwrap_or_default(),
            quantity: row
                .try_get::<String, _>("quantity")
                .map(|s| parse_dec(&s))
                .unwrap_or(Decimal::ZERO),
            unit_cost: row
                .try_get::<String, _>("unit_cost")
                .map(|s| parse_dec(&s))
                .unwrap_or(Decimal::ZERO),
        };
        if batch.quantity.is_zero() {
            continue;
        }
        let take = remaining.min(batch.quantity);
        cogs += take * batch.unit_cost;
        let left = batch.quantity - take;
        sqlx::query("UPDATE _batches SET quantity = $1 WHERE id = $2")
            .bind(left.to_string())
            .bind(&batch.id)
            .execute(&mut **tx)
            .await?;
        sqlx::query(
            "INSERT INTO _batch_consumptions (id, batch_id, document_type, document_id, quantity) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(&batch.id)
        .bind(document.0)
        .bind(document.1)
        .bind(take.to_string())
        .execute(&mut **tx)
        .await?;
        remaining -= take;
    }
    if !remaining.is_zero() {
        return Err(ApiError::internal(format!(
            "FIFO: ran out of batches for {} (missing {})",
            item, remaining
        )));
    }
    Ok(cogs)
}

/// Record one sale's costing: what it sold for, what it cost (FIFO)
/// and the profit. Runs inside the posting transaction.
#[allow(clippy::too_many_arguments)]
pub async fn record_cogs<'e, E>(
    executor: E,
    document: (&str, &str),
    item: &str,
    warehouse: &str,
    quantity: Decimal,
    revenue: Decimal,
    cogs: Decimal,
    date: &str,
) -> Result<(), ApiError>
where
    E: sqlx::Executor<'e, Database = sqlx::any::Any>,
{
    sqlx::query(
        "INSERT INTO _cogs (id, document_type, document_id, item, warehouse, \
         quantity, revenue, cogs, profit, date) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(document.0)
    .bind(document.1)
    .bind(item)
    .bind(warehouse)
    .bind(quantity.to_string())
    .bind(revenue.to_string())
    .bind(cogs.to_string())
    .bind((revenue - cogs).to_string())
    .bind(date)
    .execute(executor)
    .await?;
    Ok(())
}

/// The COGS report: every recorded sale with its revenue, FIFO cost
/// and profit, plus totals. Newest first.
pub async fn cogs_report(pool: &crate::db::AnyPool) -> Result<JsonValue, ApiError> {
    let rows = sqlx::query(&format!(
        "SELECT * FROM _cogs ORDER BY {} DESC, {}",
        crate::db::datetime_expr("date"),
        crate::db::rowid_expr("DESC")
    ))
        .fetch_all(pool)
        .await?;
    let mut out = vec![];
    let mut total_revenue = Decimal::ZERO;
    let mut total_cogs = Decimal::ZERO;
    let mut total_profit = Decimal::ZERO;
    for row in rows {
        let j = crate::db::row_to_json(&row);
        let revenue = j
            .get("revenue")
            .and_then(|v| v.as_str())
            .map(parse_dec)
            .unwrap_or(Decimal::ZERO);
        let cogs = j
            .get("cogs")
            .and_then(|v| v.as_str())
            .map(parse_dec)
            .unwrap_or(Decimal::ZERO);
        let profit = j
            .get("profit")
            .and_then(|v| v.as_str())
            .map(parse_dec)
            .unwrap_or(Decimal::ZERO);
        total_revenue += revenue;
        total_cogs += cogs;
        total_profit += profit;
        if let JsonValue::Object(mut map) = j {
            for key in ["quantity", "revenue", "cogs", "profit"] {
                if let Some(JsonValue::String(text)) = map.get(key).cloned() {
                    map.insert(key.to_string(), decimal_json(parse_dec(&text)));
                }
            }
            out.push(JsonValue::Object(map));
        }
    }
    Ok(json!({
        "rows": out,
        "total_revenue": decimal_json(total_revenue),
        "total_cogs": decimal_json(total_cogs),
        "total_profit": decimal_json(total_profit),
    }))
}

/// Has a later sale already consumed any batch this document created?
/// (Used by the unpost guard: a receipt whose goods are already sold
/// cannot be unposted — the sale's COGS would point at thin air.)
pub async fn batches_consumed(
    tx: &mut crate::db::Tx<'_>,
    document: (&str, &str),
) -> Result<bool, ApiError> {
    let n: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM _batch_consumptions c \
         WHERE c.batch_id IN (SELECT id FROM _batches \
         WHERE document_type = $1 AND document_id = $2)",
    )
    .bind(document.0)
    .bind(document.1)
    .fetch_one(&mut **tx)
    .await?;
    Ok(n > 0)
}

/// Undo a document's FIFO traces on unpost (runs inside the unpost
/// transaction):
/// - a SALE: put every consumed quantity back into its batch and
///   delete the consumption rows and the document's _cogs rows.
/// - a RECEIPT: delete the batches it created (the caller refuses
///   first when they were already consumed).
/// Returns (batches restored, batches deleted, cogs rows deleted).
pub async fn undo_fifo(
    tx: &mut crate::db::Tx<'_>,
    document: (&str, &str),
) -> Result<(u64, u64, u64), ApiError> {
    // 1. Put consumed quantities back into their batches.
    let consumptions = sqlx::query(
        "SELECT batch_id, quantity FROM _batch_consumptions \
         WHERE document_type = $1 AND document_id = $2",
    )
    .bind(document.0)
    .bind(document.1)
    .fetch_all(&mut **tx)
    .await?;
    let mut restored = 0u64;
    for row in &consumptions {
        let batch_id: String = row.try_get("batch_id").unwrap_or_default();
        let qty: String = row.try_get("quantity").unwrap_or_default();
        let add = parse_dec(&qty);
        let current: Option<String> =
            sqlx::query_scalar("SELECT quantity FROM _batches WHERE id = $1")
                .bind(&batch_id)
                .fetch_optional(&mut **tx)
                .await?;
        if let Some(current) = current {
            let new_qty = parse_dec(&current) + add;
            sqlx::query("UPDATE _batches SET quantity = $1 WHERE id = $2")
                .bind(new_qty.to_string())
                .bind(&batch_id)
                .execute(&mut **tx)
                .await?;
            restored += 1;
        }
    }
    let deleted_consumptions = sqlx::query(
        "DELETE FROM _batch_consumptions WHERE document_type = $1 AND document_id = $2",
    )
    .bind(document.0)
    .bind(document.1)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    let _ = deleted_consumptions;
    // 2. Delete the document's COGS rows.
    let deleted_cogs = sqlx::query(
        "DELETE FROM _cogs WHERE document_type = $1 AND document_id = $2",
    )
    .bind(document.0)
    .bind(document.1)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    // 3. Delete the batches this document created (a receipt's).
    let deleted_batches = sqlx::query(
        "DELETE FROM _batches WHERE document_type = $1 AND document_id = $2",
    )
    .bind(document.0)
    .bind(document.1)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    Ok((restored, deleted_batches, deleted_cogs))
}

/// Read a JSON number field as Decimal (0 when missing).
pub fn json_dec(row: &JsonValue, key: &str) -> Decimal {
    row.get(key).and_then(json_to_decimal).unwrap_or(Decimal::ZERO)
}
