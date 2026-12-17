//! Automatic accounting-error detector (v1.0, block 3).
//!
//! `GET /api/system/anomalies` scans the books and flags candidates
//! for a human to review — it never changes anything. The checks are
//! generic over the schema (no hard-coded document names):
//!
//!   (a) `unbalanced_ledger` (high) — the trial balance does not sum
//!       to zero (total debit != total credit). Only when the schema
//!       has an accounting register.
//!   (b) `zero_total` (medium) — a POSTED document whose lines sum to
//!       quantity x price == 0 (a sale that moved stock for no money,
//!       or a price that was never entered).
//!   (c) `duplicate_document` (high) — two or more posted documents
//!       of the same type, same client, same calendar day and same
//!       (non-zero) total: a possible double-billing.
//!   (d) `price_outlier` (low / medium / high) — a document line whose
//!       price deviates more than 3x from the MEDIAN of that product's
//!       `price_history` entries (in either direction). >5x is medium,
//!       >10x is high. Only when the schema has a `price_history`
//!       information register. Zero/negative line prices are skipped
//!       here — the negative/zero-total checks own them.
//!   (e) `negative_total` (high) — a posted document whose line total
//!       is below zero (a sale with a negative amount).
//!   (f) `negative_quantity` (high) — a line with quantity < 0 (the
//!       sign flips stock movements and silently consumes FIFO batches).
//!   (g) stock-negative attempts — SKIPPED: the engine records no
//!       refused postings anywhere (the audit log only records
//!       successful writes; a failed post leaves no row), so there
//!       is nothing to count. The detector reports this honestly
//!       instead of inventing a number. If a refused-posting log is
//!       ever added, count it here.
//!
//! BUG-17: only POSTED documents are scanned. Drafts are not books
//! yet; flagging them produced noise (a draft was reported in BUG-09).
//!
//! Honest limits (see docs/approval-anomalies.md): every hit is a
//! heuristic candidate, not a verdict. A sale price legitimately
//! exceeds the historical median (markup), so (d) flags real
//! business too; and fraud that is internally consistent — a
//! balanced, correctly priced, non-duplicated document — is
//! invisible to all checks.
//!
//! Route (wired by the coordinator in main.rs):
//!   GET /api/system/anomalies -> anomalies
//! Auth mapping for the coordinator (auth.rs `required_permission`,
//! next to the other system arms):
//!   ["api", "system", ..] => Some(("system", "admin")),
//! (BUG-03: every system route is admin-only, whatever the method).

use std::collections::HashMap;

use axum::{extract::State, Json};
use rust_decimal::Decimal;
use serde_json::{json, Value as JsonValue};

use crate::api::ApiState;
use crate::db::AnyPool;
use crate::error::ApiError;
use crate::metadata::{EntityDef, FieldDef, Schema};

/// One document, reduced to what the checks need. Pure data — the
/// grouping/total helpers below are unit-tested on fixtures.
#[derive(Debug, Clone)]
struct DocSummary {
    doc_type: String,
    id: String,
    /// The document date, calendar day only (YYYY-MM-DD).
    date_day: String,
    posted: bool,
    /// The client/supplier reference value, when the document has
    /// one (see `client_field`).
    client: Option<String>,
    lines: Vec<JsonValue>,
    /// Sum of quantity x price over the lines (0 when the document
    /// has no quantity/price lines).
    total: Decimal,
}

/// The header field that identifies "who this document is for":
/// `client` first, then `supplier`, then the first reference to the
/// `clients` catalog, then any reference field at all.
fn client_field(doc: &EntityDef) -> Option<&FieldDef> {
    doc.fields
        .iter()
        .find(|f| f.name == "client")
        .or_else(|| doc.fields.iter().find(|f| f.name == "supplier"))
        .or_else(|| {
            doc.fields.iter().find(|f| {
                f.field_type == crate::metadata::FieldType::Reference
                    && f.reference.as_deref() == Some("clients")
            })
        })
        .or_else(|| {
            doc.fields
                .iter()
                .find(|f| f.field_type == crate::metadata::FieldType::Reference)
        })
}

/// True when the document type carries quantity + price lines, so a
/// line total is meaningful at all.
fn has_price_lines(doc: &EntityDef) -> bool {
    doc.lines.iter().any(|f| f.name == "quantity")
        && doc.lines.iter().any(|f| f.name == "price")
}

/// Exact total of a document's lines: SUM(quantity x price).
/// A line missing either value contributes 0.
fn doc_total(lines: &[JsonValue]) -> Decimal {
    let mut total = Decimal::ZERO;
    for line in lines {
        let qty = line
            .get("quantity")
            .and_then(crate::db::json_to_decimal)
            .unwrap_or(Decimal::ZERO);
        let price = line
            .get("price")
            .and_then(crate::db::json_to_decimal)
            .unwrap_or(Decimal::ZERO);
        total += qty * price;
    }
    total
}

/// Median of historical prices. Unlike the newest single row, a
/// median is not dragged around by one bad price entry. Even counts
/// average the two middle values; the result is rounded to 6 dp to
/// keep Decimal division stable. `None` for an empty sample.
fn price_median(mut values: Vec<Decimal>) -> Option<Decimal> {
    if values.is_empty() {
        return None;
    }
    values.sort();
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        Some(values[mid])
    } else {
        Some(((values[mid - 1] + values[mid]) / Decimal::from(2)).round_dp(6))
    }
}

/// Severity of a price deviation from the historical median:
/// >10x high, >5x medium, >3x low, otherwise not an outlier.
/// The boundary itself (exactly 3x/5x/10x) stays in the lower band.
fn price_outlier_severity(price: Decimal, median: Decimal) -> Option<&'static str> {
    if median <= Decimal::ZERO || price <= Decimal::ZERO {
        return None;
    }
    let three = Decimal::from(3);
    let five = Decimal::from(5);
    let ten = Decimal::from(10);
    let above = price > median * three;
    let below = price * three < median;
    if !above && !below {
        return None;
    }
    let severe_ten = price > median * ten || price * ten < median;
    if severe_ten {
        return Some("high");
    }
    let severe_five = price > median * five || price * five < median;
    if severe_five {
        return Some("medium");
    }
    Some("low")
}

/// Groups of posted documents that look like the same business event
/// recorded twice: same type + same client + same day + same
/// (non-zero) total. Returns (key fields, the matching documents).
/// Zero-total documents are excluded — the zero-total check owns
/// them, and identical zeroes would otherwise group spuriously.
fn find_duplicate_groups(docs: &[DocSummary]) -> Vec<(String, String, String, Decimal, Vec<&DocSummary>)> {
    let mut groups: HashMap<(String, String, String, String), Vec<&DocSummary>> = HashMap::new();
    for doc in docs {
        if !doc.posted || doc.total == Decimal::ZERO {
            continue;
        }
        let Some(client) = &doc.client else {
            continue;
        };
        let key = (
            doc.doc_type.clone(),
            client.clone(),
            doc.date_day.clone(),
            doc.total.to_string(),
        );
        groups.entry(key).or_default().push(doc);
    }
    let mut out = vec![];
    for ((doc_type, client, date_day, total_text), members) in groups {
        if members.len() < 2 {
            continue;
        }
        let total = members[0].total;
        let _ = total_text;
        out.push((doc_type, client, date_day, total, members));
    }
    // Deterministic order: document type, then day, then client.
    out.sort_by(|a, b| (a.0.clone(), a.2.clone(), a.1.clone()).cmp(&(b.0.clone(), b.2.clone(), b.1.clone())));
    out
}

fn anomaly(
    kind: &str,
    severity: &str,
    document: Option<String>,
    detail: String,
) -> JsonValue {
    let mut obj = serde_json::Map::new();
    obj.insert("kind".to_string(), json!(kind));
    obj.insert("severity".to_string(), json!(severity));
    if let Some(document) = document {
        obj.insert("document".to_string(), json!(document));
    }
    obj.insert("detail".to_string(), json!(detail));
    JsonValue::Object(obj)
}

/// Median `price_history` price per product. All history rows are
/// read in one query; the median is computed in Rust with exact
/// Decimal arithmetic. None when the schema has no `price_history`
/// register.
async fn median_prices(pool: &AnyPool, schema: &Schema) -> Result<Option<HashMap<String, Decimal>>, ApiError> {
    let Some(_reg) = crate::metadata::resolve_register(schema, "price_history") else {
        return Ok(None);
    };
    let rows = sqlx::query(&format!(
        "SELECT product, price FROM register_price_history \
         ORDER BY date ASC, {}",
        crate::db::rowid_expr("ASC")
    ))
    .fetch_all(pool)
    .await?;
    let mut samples: HashMap<String, Vec<Decimal>> = HashMap::new();
    for row in rows {
        let j = crate::db::row_to_json(&row);
        let Some(product) = j.get("product").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(price) = j.get("price").and_then(crate::db::json_to_decimal) else {
            continue;
        };
        samples.entry(product.to_string()).or_default().push(price);
    }
    Ok(Some(
        samples
            .into_iter()
            .filter_map(|(product, values)| price_median(values).map(|m| (product, m)))
            .collect(),
    ))
}

/// Run every check over the current pool data. Returns
/// (documents examined, anomalies found).
pub async fn detect_anomalies(
    pool: &AnyPool,
    schema: &Schema,
) -> Result<(usize, Vec<JsonValue>), ApiError> {
    let mut anomalies: Vec<JsonValue> = vec![];

    // (a) Unbalanced ledger: the trial balance must sum to zero.
    if crate::metadata::accounting_register(schema).is_some() {
        let tb = crate::db::trial_balance(pool, schema, None).await?;
        let total = tb
            .get("total_balance")
            .and_then(crate::db::json_to_decimal)
            .unwrap_or(Decimal::ZERO);
        if total != Decimal::ZERO {
            let debit = tb
                .get("total_debit")
                .and_then(crate::db::json_to_decimal)
                .unwrap_or(Decimal::ZERO);
            let credit = tb
                .get("total_credit")
                .and_then(crate::db::json_to_decimal)
                .unwrap_or(Decimal::ZERO);
            anomalies.push(anomaly(
                "unbalanced_ledger",
                "high",
                None,
                format!(
                    "Trial balance does not balance: total debit {} vs total credit {} (difference {})",
                    debit, credit, total
                ),
            ));
        }
    }

    // Load every document with its lines (the shared readers, so the
    // numbers here are the same numbers the API returns).
    let mut docs: Vec<DocSummary> = vec![];
    for doc in &schema.documents {
        let entity = crate::metadata::resolve_entity(schema, &doc.name)
            .ok_or_else(|| ApiError::internal(format!("document '{}' vanished", doc.name)))?;
        let client_col = client_field(&entity).map(|f| f.name.clone());
        let priced = has_price_lines(&entity);
        let headers = crate::db::list_rows(pool, &entity).await?;
        for header in headers {
            let id = header
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let date_day = header
                .get("date")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .chars()
                .take(10)
                .collect::<String>();
            let posted = header.get("posted").and_then(|v| v.as_i64()).unwrap_or(0) != 0;
            // BUG-17: a draft is not part of the books yet. Skipping it
            // avoids the old false `price_outlier` hits on drafts.
            if !posted {
                continue;
            }
            let client = client_col
                .as_deref()
                .and_then(|c| header.get(c))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let lines = crate::db::get_lines(pool, &entity, &id).await?;
            let total = if priced { doc_total(&lines) } else { Decimal::ZERO };
            docs.push(DocSummary {
                doc_type: entity.name.clone(),
                id,
                date_day,
                posted,
                client,
                lines,
                total,
            });
        }
    }
    let checked = docs.len();

    // (b) Posted documents with a zero total.
    for doc in &docs {
        if !doc.posted || doc.total != Decimal::ZERO || doc.lines.is_empty() {
            continue;
        }
        // Only documents that actually carry prices can have a
        // meaningful zero total (a price-less document type is not
        // an error, it is a different kind of document).
        if !doc.lines.iter().any(|l| l.get("price").is_some()) {
            continue;
        }
        anomalies.push(anomaly(
            "zero_total",
            "medium",
            Some(format!("{}:{}", doc.doc_type, doc.id)),
            format!(
                "Posted {} {} has a zero total over {} line(s) — prices missing or all zero",
                doc.doc_type,
                doc.id,
                doc.lines.len()
            ),
        ));
    }

    // BUG-09: negative totals and negative line quantities are
    // always high severity — the old detector only looked for zero.
    for doc in &docs {
        if doc.total < Decimal::ZERO {
            anomalies.push(anomaly(
                "negative_total",
                "high",
                Some(format!("{}:{}", doc.doc_type, doc.id)),
                format!(
                    "Posted {} {} has a negative total {} over {} line(s) — check the signs on quantity/price",
                    doc.doc_type,
                    doc.id,
                    doc.total,
                    doc.lines.len()
                ),
            ));
        }
        let negative_lines: Vec<String> = doc
            .lines
            .iter()
            .enumerate()
            .filter_map(|(i, line)| {
                let qty = line
                    .get("quantity")
                    .and_then(crate::db::json_to_decimal)
                    .unwrap_or(Decimal::ZERO);
                if qty < Decimal::ZERO {
                    Some(format!("lines[{}]: {}", i, qty))
                } else {
                    None
                }
            })
            .collect();
        if !negative_lines.is_empty() {
            anomalies.push(anomaly(
                "negative_quantity",
                "high",
                Some(format!("{}:{}", doc.doc_type, doc.id)),
                format!(
                    "Posted {} {} has negative quantity ({}) — stock movements would reverse sign and consume the wrong FIFO batch",
                    doc.doc_type,
                    doc.id,
                    negative_lines.join(", ")
                ),
            ));
        }
    }

    // (c) Duplicate documents: same type + client + day + total.
    for (doc_type, client, date_day, total, members) in find_duplicate_groups(&docs) {
        let ids: Vec<&str> = members.iter().map(|d| d.id.as_str()).collect();
        anomalies.push(anomaly(
            "duplicate_document",
            "high",
            Some(format!("{}:{}", doc_type, ids[0])),
            format!(
                "Possible duplicate: {} posted {} documents for client {} on {} with total {} (ids: {})",
                members.len(),
                doc_type,
                client,
                date_day,
                total,
                ids.join(", ")
            ),
        ));
    }

    // (d) Price outliers vs the MEDIAN of price_history entries.
    if let Some(medians) = median_prices(pool, schema).await? {
        for doc in &docs {
            for line in &doc.lines {
                let Some(product) = line.get("product").and_then(|v| v.as_str()) else {
                    continue;
                };
                let Some(price) = line.get("price").and_then(crate::db::json_to_decimal) else {
                    continue;
                };
                let Some(median) = medians.get(product) else {
                    continue;
                };
                if let Some(severity) = price_outlier_severity(price, *median) {
                    anomalies.push(anomaly(
                        "price_outlier",
                        severity,
                        Some(format!("{}:{}", doc.doc_type, doc.id)),
                        format!(
                            "Line price {} for product {} deviates more than 3x from the historical median price {} (posted document {})",
                            price, product, median, doc.id
                        ),
                    ));
                }
            }
        }
    }

    // (e) Stock-negative attempts: skipped — no refused-posting log
    // exists to count (see the module docs). Nothing is invented here.
    Ok((checked, anomalies))
}

/// GET /api/system/anomalies — the detector's report:
/// `{checked, anomalies: [{kind, severity, document?, detail}]}`.
/// `checked` is the number of POSTED documents examined (drafts are skipped).
pub async fn anomalies(State(state): State<ApiState>) -> Result<Json<JsonValue>, ApiError> {
    let (checked, found) = detect_anomalies(&state.pool, &state.schema_snapshot()).await?;
    Ok(Json(json!({
        "checked": checked,
        "anomalies": found,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;
    use serde_json::json;

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    #[test]
    fn line_total_sums_quantity_times_price() {
        let lines = vec![
            json!({"product": "p1", "quantity": 2, "price": 100}),
            json!({"product": "p2", "quantity": 3, "price": 50.5}),
        ];
        assert_eq!(doc_total(&lines), dec("351.5"));
    }

    #[test]
    fn line_total_ignores_lines_without_price_or_quantity() {
        let lines = vec![
            json!({"product": "p1", "quantity": 2}),
            json!({"product": "p2", "price": 10}),
            json!({"product": "p3", "quantity": 1, "price": 7}),
        ];
        assert_eq!(doc_total(&lines), dec("7"));
    }

    #[test]
    fn line_total_of_empty_lines_is_zero() {
        assert_eq!(doc_total(&[]), Decimal::ZERO);
    }

    #[test]
    fn median_of_historical_prices() {
        assert_eq!(price_median(vec![dec("100"), dec("120"), dec("110")]), Some(dec("110")));
        assert_eq!(price_median(vec![dec("100"), dec("200")]), Some(dec("150")));
        assert_eq!(price_median(vec![]), None);
    }

    #[test]
    fn price_outlier_severity_follows_deviation_size() {
        assert_eq!(price_outlier_severity(dec("301"), dec("100")), Some("low"));
        assert_eq!(price_outlier_severity(dec("30"), dec("100")), Some("low"));
        assert_eq!(price_outlier_severity(dec("600"), dec("100")), Some("medium"));
        assert_eq!(price_outlier_severity(dec("1500"), dec("100")), Some("high"));
        assert_eq!(price_outlier_severity(dec("5"), dec("100")), Some("high"));
        // Exact boundaries stay in the lower band; no anchor = no flag.
        assert_eq!(price_outlier_severity(dec("300"), dec("100")), None);
        assert_eq!(price_outlier_severity(dec("500"), dec("100")), Some("low"));
        assert_eq!(price_outlier_severity(dec("1000"), dec("100")), Some("medium"));
        assert_eq!(price_outlier_severity(dec("250"), dec("100")), None);
        assert_eq!(price_outlier_severity(dec("100"), dec("0")), None);
        assert_eq!(price_outlier_severity(dec("0"), dec("100")), None);
    }

    fn summary(doc_type: &str, id: &str, day: &str, client: &str, total: &str, posted: bool) -> DocSummary {
        DocSummary {
            doc_type: doc_type.to_string(),
            id: id.to_string(),
            date_day: day.to_string(),
            posted,
            client: Some(client.to_string()),
            lines: vec![],
            total: dec(total),
        }
    }

    #[test]
    fn duplicate_groups_need_same_type_client_day_and_total() {
        let docs = vec![
            summary("sales_invoice", "a", "2026-12-07", "c1", "200", true),
            summary("sales_invoice", "b", "2026-12-07", "c1", "200", true),
            // Same client + day but a different total: not a duplicate.
            summary("sales_invoice", "c", "2026-12-07", "c1", "150", true),
            // Same everything but a draft: not a duplicate.
            summary("sales_invoice", "d", "2026-12-07", "c1", "200", false),
            // Same everything but zero total: owned by the zero-total check.
            summary("sales_invoice", "e", "2026-12-07", "c1", "0", true),
            summary("sales_invoice", "f", "2026-12-07", "c1", "0", true),
        ];
        let groups = find_duplicate_groups(&docs);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].4.len(), 2);
        assert_eq!(groups[0].4[0].id, "a");
    }

    // -- Integration: the real detector over a real (in-memory) DB. --

    async fn seeded_pool() -> AnyPool {
        sqlx::any::install_default_drivers();
        let pool = sqlx::any::AnyPoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let schema = crate::metadata::load_schema("schema.yaml").unwrap();
        crate::db::init_from_schema(&pool, &schema).await.unwrap();
        pool
    }

    async fn seed_catalogs(pool: &AnyPool) -> (String, String, String) {
        let schema = crate::metadata::load_schema("schema.yaml").unwrap();
        let products = crate::metadata::resolve_entity(&schema, "products").unwrap();
        let clients = crate::metadata::resolve_entity(&schema, "clients").unwrap();
        let warehouses = crate::metadata::resolve_entity(&schema, "warehouses").unwrap();
        let p = uuid::Uuid::new_v4().to_string();
        let c = uuid::Uuid::new_v4().to_string();
        let w = uuid::Uuid::new_v4().to_string();
        crate::db::insert_row(
            pool,
            &products,
            &p,
            &[
                ("code".to_string(), crate::values::DynValue::Text("P1".into())),
                ("name".to_string(), crate::values::DynValue::Text("Widget".into())),
                ("price".to_string(), crate::values::DynValue::Dec(dec("100"))),
            ],
            None,
        )
        .await
        .unwrap();
        crate::db::insert_row(
            pool,
            &clients,
            &c,
            &[("name".to_string(), crate::values::DynValue::Text("Acme".into()))],
            None,
        )
        .await
        .unwrap();
        crate::db::insert_row(
            pool,
            &warehouses,
            &w,
            &[("name".to_string(), crate::values::DynValue::Text("Main".into()))],
            None,
        )
        .await
        .unwrap();
        (p, c, w)
    }

    async fn seed_invoice(
        pool: &AnyPool,
        product: &str,
        client: &str,
        warehouse: &str,
        date: &str,
        lines: &[(Decimal, Decimal)],
        posted: bool,
    ) -> String {
        let schema = crate::metadata::load_schema("schema.yaml").unwrap();
        let entity = crate::metadata::resolve_entity(&schema, "sales_invoice").unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        crate::db::insert_row(
            pool,
            &entity,
            &id,
            &[
                ("warehouse".to_string(), crate::values::DynValue::Text(warehouse.into())),
                ("client".to_string(), crate::values::DynValue::Text(client.into())),
            ],
            Some(date),
        )
        .await
        .unwrap();
        for (i, (qty, price)) in lines.iter().enumerate() {
            crate::db::insert_line(
                pool,
                &entity,
                &id,
                i as i64,
                &[
                    ("product".to_string(), crate::values::DynValue::Text(product.into())),
                    ("quantity".to_string(), crate::values::DynValue::Dec(*qty)),
                    ("price".to_string(), crate::values::DynValue::Dec(*price)),
                ],
            )
            .await
            .unwrap();
        }
        if posted {
            sqlx::query("UPDATE document_sales_invoice SET posted = 1 WHERE id = $1")
                .bind(&id)
                .execute(pool)
                .await
                .unwrap();
        }
        id
    }

    #[tokio::test]
    async fn detector_flags_seeded_problems_and_nothing_else() {
        let pool = seeded_pool().await;
        let schema = crate::metadata::load_schema("schema.yaml").unwrap();
        let (product, client, warehouse) = seed_catalogs(&pool).await;

        // Latest known price for the product: 100.
        let ph = crate::metadata::resolve_entity(&schema, "price_history").unwrap();
        crate::db::insert_register_row(
            &pool,
            &ph,
            &uuid::Uuid::new_v4().to_string(),
            &[
                ("product".to_string(), crate::values::DynValue::Text(product.clone())),
                ("price".to_string(), crate::values::DynValue::Dec(dec("100"))),
            ],
            None,
            Some("2026-12-01T00:00:00Z"),
        )
        .await
        .unwrap();

        // Two identical posted invoices: same client, day, total 200.
        seed_invoice(&pool, &product, &client, &warehouse, "2026-12-07T10:00:00Z", &[(dec("2"), dec("100"))], true).await;
        seed_invoice(&pool, &product, &client, &warehouse, "2026-12-07T11:00:00Z", &[(dec("2"), dec("100"))], true).await;
        // A posted invoice with a zero total.
        seed_invoice(&pool, &product, &client, &warehouse, "2026-12-06T10:00:00Z", &[(dec("1"), dec("0"))], true).await;
        // A POSTED line at 15x the historical price -> high outlier.
        seed_invoice(&pool, &product, &client, &warehouse, "2026-12-05T10:00:00Z", &[(dec("1"), dec("1500"))], true).await;
        // A draft at 10x must be ignored (BUG-17).
        seed_invoice(&pool, &product, &client, &warehouse, "2026-12-04T10:00:00Z", &[(dec("1"), dec("1000"))], false).await;
        // Negative quantity: reversed stock movement.
        seed_invoice(&pool, &product, &client, &warehouse, "2026-12-03T10:00:00Z", &[(dec("-2"), dec("100"))], true).await;
        // An unbalanced ledger: 100 debit, no credit.
        sqlx::query(
            "INSERT INTO register_general_ledger (id, document_id, document_type, account, debit, credit, date) \
             VALUES ($1, 'test', 'test', '1010', $2, $3, '2026-12-07T00:00:00Z')",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(100.0f64)
        .bind(0.0f64)
        .execute(&pool)
        .await
        .unwrap();

        let (checked, found) = detect_anomalies(&pool, &schema).await.unwrap();
        // Five posted documents were examined; the draft was skipped.
        assert_eq!(checked, 5);
        let kinds: Vec<&str> = found
            .iter()
            .filter_map(|a| a.get("kind").and_then(|v| v.as_str()))
            .collect();
        assert!(kinds.contains(&"unbalanced_ledger"), "kinds: {:?}", kinds);
        assert!(kinds.contains(&"zero_total"), "kinds: {:?}", kinds);
        assert!(kinds.contains(&"duplicate_document"), "kinds: {:?}", kinds);
        assert!(kinds.contains(&"price_outlier"), "kinds: {:?}", kinds);
        assert!(kinds.contains(&"negative_total"), "kinds: {:?}", kinds);
        assert!(kinds.contains(&"negative_quantity"), "kinds: {:?}", kinds);
        assert_eq!(found.len(), 6, "anomalies: {:?}", found);
        let outlier = found
            .iter()
            .find(|a| {
                a.get("kind").and_then(|v| v.as_str()) == Some("price_outlier")
            })
            .unwrap();
        assert_eq!(outlier["severity"], "high");
    }

    #[tokio::test]
    async fn detector_is_quiet_on_clean_data() {
        let pool = seeded_pool().await;
        let schema = crate::metadata::load_schema("schema.yaml").unwrap();
        let (product, client, warehouse) = seed_catalogs(&pool).await;
        // One balanced ledger pair, one normal posted invoice.
        for (account, debit, credit) in [("1010", 200.0f64, 0.0f64), ("4010", 0.0f64, 200.0f64)] {
            sqlx::query(
                "INSERT INTO register_general_ledger (id, document_id, document_type, account, debit, credit, date) \
                 VALUES ($1, 'test', 'test', $2, $3, $4, '2026-12-07T00:00:00Z')",
            )
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(account)
            .bind(debit)
            .bind(credit)
            .execute(&pool)
            .await
            .unwrap();
        }
        seed_invoice(&pool, &product, &client, &warehouse, "2026-12-07T10:00:00Z", &[(dec("2"), dec("100"))], true).await;
        let (checked, found) = detect_anomalies(&pool, &schema).await.unwrap();
        assert_eq!(checked, 1);
        assert!(found.is_empty(), "anomalies: {:?}", found);
    }
}
