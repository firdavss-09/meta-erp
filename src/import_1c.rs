//! 1C exchange import (v1.0, block 2): `POST /api/import/1c`.
//!
//! Accepts a documented subset of 1C exchange data in **two** payload
//! formats. The format is picked by the `?format=xml|csv` query
//! parameter, else by the request `Content-Type` (`*xml*` → XML,
//! `*csv*` / `text/plain` → CSV); with neither, the body is sniffed
//! (a leading `<` means XML, anything else CSV). Any other format is
//! a 400. `?section=products|clients|balances` restricts a CSV import
//! to one section (see below).
//!
//! ## XML format
//!
//! ```xml
//! <exchange>
//!   <supplier name="ACME Corp"/>
//!   <products>
//!     <product code="P-001" name="Laptop" price="1200" unit="pcs"/>
//!     <product><code>P-002</code><name>Mouse</name><price>25</price><unit>pcs</unit></product>
//!   </products>
//!   <clients>
//!     <client name="ACME Corp" phone="+998901234567"/>
//!   </clients>
//!   <balances>
//!     <balance product="P-001" warehouse="Main" quantity="10" price="100"/>
//!   </balances>
//! </exchange>
//! ```
//!
//! Every field may be given as an **attribute or a child element**
//! (a child element wins when both are present). `price` defaults to
//! 0 when absent. The `<supplier>` element is optional: it names the
//! supplier of the balances receipt (see below).
//!
//! ## CSV format
//!
//! One file with three sections, each introduced by a bare section
//! line and followed by its header row:
//!
//! ```csv
//! products
//! code,name,price,unit
//! P-001,Laptop,1200,pcs
//! P-002,Mouse,25,pcs
//! clients
//! name,phone
//! ACME Corp,+998901234567
//! balances
//! product,warehouse,quantity,price
//! P-001,Main,10,100
//! ```
//!
//! The section line may also be written `[products]` / `[clients]` /
//! `[balances]`. A file holding a single section may omit its section
//! line — the header row alone identifies the section. With
//! `?section=products` (etc.) the whole file is read as that one
//! section, header row optional. Fields are positional; `price` may
//! be empty (= 0). `quantity` must be a positive number.
//!
//! ## Behaviour
//!
//! * Products are deduplicated by `code`, clients by `name`, against
//!   the rows already in the database (loaded once into a `HashSet`);
//!   duplicates — including repeats inside one payload — are skipped
//!   and counted in `skipped`.
//! * Balances reference products by `code` and warehouses by `name`.
//!   An unknown product or warehouse is an entry in `errors` and
//!   that balance is skipped; the rest of the import still succeeds.
//! * Balances are imported as **one posted `goods_receipt` document
//!   per (warehouse, supplier)**. The supplier is the `?supplier=`
//!   query parameter, else the XML `<supplier>` element, else the
//!   first client row of the payload. A balance whose supplier cannot
//!   be resolved is an error entry.
//! * Everything the import itself writes — catalog rows and the
//!   receipt drafts — runs in **one transaction**: any fatal error
//!   rolls it all back. Per-row problems are collected into `errors`
//!   and do **not** abort the import. Receipts are then posted through
//!   the normal posting path (`posting::post_document`, which owns
//!   its own transaction per receipt, as it does everywhere else),
//!   so stock, FIFO batches, price history and the ledger are written
//!   exactly as for a hand-entered receipt. If a posting fails, the
//!   draft receipt is deleted and the request fails with a 400 —
//!   receipts posted earlier in the same request stay posted.
//! * Bulk inserts use multi-row `VALUES` batches (500 rows per
//!   `INSERT`) inside the one transaction, so a 1M-row import is one
//!   transaction, not one transaction per row.
//! * All new SQL uses `$1, $2, ...` numbered placeholders (SQLite
//!   accepts `$N`, Postgres requires it). No pool/row concrete types
//!   are named here — the pool is used through `&state.pool` with
//!   type inference and the `db::` helpers — so this file merges
//!   cleanly into the parallel `sqlx::Any` conversion.
//!
//! ## Response
//!
//! ```json
//! {"imported": {"products": N, "clients": N, "balances": N},
//!  "skipped": {"products": N, "clients": N},
//!  "errors": [{"row": "products:3", "error": "..."}]}
//! ```
//!
//! Malformed XML/CSV or an unknown format is a 400. `row` is
//! `<section>:<1-based data-row number>` (headers excluded).
//!
//! Auth: the route falls through to "any logged-in user" in
//! `auth_middleware` (like the custom reports) — `auth.rs` needed no
//! change; the coordinator wires RBAC at integration.

use std::collections::HashMap;
use std::str::FromStr;

use axum::{
    body::Bytes,
    extract::{Query, Request, State},
    http::{header::CONTENT_TYPE, HeaderMap},
    Json,
};
use rust_decimal::Decimal;
use serde_json::{json, Value as JsonValue};

use crate::api::ApiState;
use crate::db;
use crate::error::ApiError;

// ---------------------------------------------------------------------------
// Parsed payload (format-independent)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct ProductIn {
    code: String,
    name: String,
    price: Decimal,
    unit: Option<String>,
}

#[derive(Debug, Default)]
struct ClientIn {
    name: String,
    phone: Option<String>,
}

#[derive(Debug)]
struct BalanceIn {
    product: String,
    warehouse: String,
    quantity: Decimal,
    price: Decimal,
}

#[derive(Debug, Default)]
struct ParsedImport {
    products: Vec<(usize, ProductIn)>,
    clients: Vec<(usize, ClientIn)>,
    balances: Vec<(usize, BalanceIn)>,
    supplier: Option<String>,
}

#[derive(Debug)]
struct RowError {
    row: String,
    error: String,
}

fn parse_decimal(s: &str) -> Option<Decimal> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    Decimal::from_str(t).ok()
}

/// An empty value means 0; a non-empty unparsable value is an error.
fn decimal_or_zero(
    s: &str,
    row: &str,
    field: &str,
    errors: &mut Vec<RowError>,
) -> Option<Decimal> {
    if s.trim().is_empty() {
        return Some(Decimal::ZERO);
    }
    match parse_decimal(s) {
        Some(d) => Some(d),
        None => {
            errors.push(RowError {
                row: row.to_string(),
                error: format!("invalid {}: '{}'", field, s.trim()),
            });
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Handler
// ---------------------------------------------------------------------------

pub async fn import_1c(
    State(state): State<ApiState>,
    Query(params): Query<HashMap<String, String>>,
    req: Request,
) -> Result<Json<JsonValue>, ApiError> {
    // NOTE: the body is read from the raw `Request` with
    // `axum::body::to_bytes` and an explicit 512 MB cap — NOT via the
    // `Bytes` extractor. Axum's extractors enforce the default body
    // limit (2 MB); a 1M-row CSV is ~36 MB and would be rejected with
    // a 413 while the client is still uploading (seen in the bench:
    // the client dies with a broken pipe and the server logs nothing).
    let headers = req.headers().clone();
    let body = axum::body::to_bytes(req.into_body(), 512 * 1024 * 1024)
        .await
        .map_err(|e| ApiError::bad_request(format!("cannot read import body: {}", e)))?;
    let format = match params.get("format").map(|s| s.to_ascii_lowercase()) {
        Some(f) if f == "xml" || f == "csv" => f,
        Some(f) => {
            return Err(ApiError::bad_request(format!(
                "unknown format '{}' (want xml or csv)",
                f
            )))
        }
        None => detect_format(&headers, &body)?,
    };
    let section = match params.get("section").map(|s| s.to_ascii_lowercase()) {
        Some(s) if s == "products" || s == "clients" || s == "balances" => Some(s),
        Some(s) => {
            return Err(ApiError::bad_request(format!(
                "unknown section '{}' (want products, clients or balances)",
                s
            )))
        }
        None => None,
    };

    let (mut parsed, mut errors) = match format.as_str() {
        "xml" => parse_xml(&body)?,
        "csv" => parse_csv(&body, section.as_deref())?,
        _ => unreachable!(),
    };
    // The ?supplier= parameter wins over the payload's supplier.
    if let Some(supplier) = params.get("supplier") {
        if !supplier.trim().is_empty() {
            parsed.supplier = Some(supplier.trim().to_string());
        }
    }

    let schema = state.schema_snapshot();
    // The entities this import needs must exist in the schema; a
    // config without them cannot take a 1C import at all.
    for name in ["products", "clients", "warehouses", "goods_receipt"] {
        if crate::metadata::resolve_entity(&schema, name).is_none() {
            return Err(ApiError::internal(format!(
                "schema has no '{}' entity — 1C import needs it",
                name
            )));
        }
    }

    let mut imported = Imported::default();
    let mut skipped = Skipped::default();

    // --- One transaction for everything the import itself writes. ---
    let mut tx = state.pool.begin().await?;
    let result = import_in_tx(
        &mut tx,
        &parsed,
        &mut imported,
        &mut skipped,
        &mut errors,
    )
    .await;
    match result {
        Ok((receipts, balance_lines)) => {
            tx.commit().await?;
            imported.balances = balance_lines;
            // --- Post the receipts through the normal posting path. ---
            // post_document owns its own transaction per receipt (as
            // everywhere else); a posting failure deletes the draft
            // and fails the request — see the module docs.
            for receipt_id in &receipts {
                if let Err(e) = crate::posting::post_document(
                    &state.pool,
                    &schema,
                    &state.scripts_dir,
                    &state.plugins,
                    "goods_receipt",
                    receipt_id,
                )
                .await
                {
                    let _ = delete_receipt(&state, receipt_id).await;
                    return Err(ApiError::bad_request(format!(
                        "posting goods_receipt {} failed: {}",
                        receipt_id, e.message
                    )));
                }
            }
            Ok(Json(json!({
                "imported": {
                    "products": imported.products,
                    "clients": imported.clients,
                    "balances": imported.balances,
                },
                "skipped": {
                    "products": skipped.products,
                    "clients": skipped.clients,
                },
                "errors": errors.iter().map(|e| json!({"row": e.row, "error": e.error})).collect::<Vec<_>>(),
            })))
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

#[derive(Default)]
struct Imported {
    products: usize,
    clients: usize,
    balances: usize,
}

#[derive(Default)]
struct Skipped {
    products: usize,
    clients: usize,
}

/// The import's own writes, inside the caller's transaction. Returns
/// the ids of the goods_receipt drafts it created (to be posted by
/// the caller after the commit) plus the number of balance lines
/// written to those receipts.
async fn import_in_tx(
    tx: &mut db::Tx<'_>,
    parsed: &ParsedImport,
    imported: &mut Imported,
    skipped: &mut Skipped,
    errors: &mut Vec<RowError>,
) -> Result<(Vec<String>, usize), ApiError> {
    // Existing rows, loaded once: dedup + reference resolution both
    // read from these maps, never from one query per row.
    let mut product_ids: HashMap<String, String> = HashMap::new();
    {
        let rows =
            sqlx::query("SELECT id, code FROM catalog_products").fetch_all(&mut **tx).await?;
        for row in &rows {
            let j = db::row_to_json(row);
            if let (Some(id), Some(code)) = (
                j.get("id").and_then(|v| v.as_str()),
                j.get("code").and_then(|v| v.as_str()),
            ) {
                product_ids.insert(code.to_string(), id.to_string());
            }
        }
    }
    let mut client_ids: HashMap<String, String> = HashMap::new();
    {
        let rows =
            sqlx::query("SELECT id, name FROM catalog_clients").fetch_all(&mut **tx).await?;
        for row in &rows {
            let j = db::row_to_json(row);
            if let (Some(id), Some(name)) = (
                j.get("id").and_then(|v| v.as_str()),
                j.get("name").and_then(|v| v.as_str()),
            ) {
                client_ids.insert(name.to_string(), id.to_string());
            }
        }
    }
    let mut warehouse_ids: HashMap<String, String> = HashMap::new();
    {
        let rows = sqlx::query("SELECT id, name FROM catalog_warehouses")
            .fetch_all(&mut **tx)
            .await?;
        for row in &rows {
            let j = db::row_to_json(row);
            if let (Some(id), Some(name)) = (
                j.get("id").and_then(|v| v.as_str()),
                j.get("name").and_then(|v| v.as_str()),
            ) {
                warehouse_ids.insert(name.to_string(), id.to_string());
            }
        }
    }

    // --- Products: dedup by code, batch insert (500 rows/INSERT). ---
    let mut new_products: Vec<(String, &ProductIn)> = Vec::new();
    for (row_no, p) in &parsed.products {
        let row = format!("products:{}", row_no);
        if p.code.trim().is_empty() {
            errors.push(RowError {
                row,
                error: "product code is empty".to_string(),
            });
            continue;
        }
        if product_ids.contains_key(&p.code) {
            skipped.products += 1;
            continue;
        }
        let id = uuid::Uuid::new_v4().to_string();
        product_ids.insert(p.code.clone(), id.clone());
        new_products.push((id, p));
    }
    for chunk in new_products.chunks(500) {
        insert_products_batch(tx, chunk).await?;
        imported.products += chunk.len();
    }

    // --- Clients: dedup by name, batch insert. ---
    let mut new_clients: Vec<(String, &ClientIn)> = Vec::new();
    for (row_no, c) in &parsed.clients {
        let row = format!("clients:{}", row_no);
        if c.name.trim().is_empty() {
            errors.push(RowError {
                row,
                error: "client name is empty".to_string(),
            });
            continue;
        }
        if client_ids.contains_key(&c.name) {
            skipped.clients += 1;
            continue;
        }
        let id = uuid::Uuid::new_v4().to_string();
        client_ids.insert(c.name.clone(), id.clone());
        new_clients.push((id, c));
    }
    for chunk in new_clients.chunks(500) {
        insert_clients_batch(tx, chunk).await?;
        imported.clients += chunk.len();
    }

    // --- Balances: resolve references, group by (warehouse, supplier). ---
    // (warehouse_id, supplier_id) -> Vec<(product_id, quantity, price)>
    let mut groups: HashMap<(String, String), Vec<(String, Decimal, Decimal)>> = HashMap::new();
    // Insertion order of the groups, so receipts are created in a
    // stable, deterministic order.
    let mut group_order: Vec<(String, String)> = Vec::new();
    if !parsed.balances.is_empty() {
        let supplier_name = parsed
            .supplier
            .clone()
            .or_else(|| parsed.clients.first().map(|(_, c)| c.name.clone()));
        let supplier_id = supplier_name.as_ref().and_then(|n| client_ids.get(n));
        for (row_no, b) in &parsed.balances {
            let row = format!("balances:{}", row_no);
            let Some(product_id) = product_ids.get(&b.product) else {
                errors.push(RowError {
                    row,
                    error: format!("unknown product '{}'", b.product),
                });
                continue;
            };
            let Some(warehouse_id) = warehouse_ids.get(&b.warehouse) else {
                errors.push(RowError {
                    row,
                    error: format!("unknown warehouse '{}'", b.warehouse),
                });
                continue;
            };
            let Some(supplier_id) = supplier_id else {
                errors.push(RowError {
                    row,
                    error: format!(
                        "no supplier for balances (unknown supplier '{}')",
                        supplier_name.clone().unwrap_or_default()
                    ),
                });
                continue;
            };
            if b.quantity <= Decimal::ZERO {
                errors.push(RowError {
                    row,
                    error: format!("quantity must be positive, got {}", b.quantity),
                });
                continue;
            }
            let key = (warehouse_id.clone(), supplier_id.clone());
            if !groups.contains_key(&key) {
                group_order.push(key.clone());
            }
            groups.entry(key).or_default().push((
                product_id.clone(),
                b.quantity,
                b.price,
            ));
        }
    }

    // --- One goods_receipt draft per (warehouse, supplier) group. ---
    let mut receipts: Vec<String> = Vec::new();
    let mut balance_lines = 0usize;
    let now = chrono::Utc::now().to_rfc3339();
    for key in &group_order {
        let lines = &groups[key];
        let receipt_id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO document_goods_receipt (id, date, posted, warehouse, supplier) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(receipt_id.clone())
        .bind(now.clone())
        .bind(0_i64)
        .bind(key.0.clone())
        .bind(key.1.clone())
        .execute(&mut **tx)
        .await?;
        for chunk in lines.chunks(500) {
            insert_receipt_lines_batch(tx, &receipt_id, chunk).await?;
        }
        balance_lines += lines.len();
        receipts.push(receipt_id);
    }
    Ok((receipts, balance_lines))
}

async fn insert_products_batch(
    tx: &mut db::Tx<'_>,
    chunk: &[(String, &ProductIn)],
) -> Result<(), ApiError> {
    let mut sql = String::from(
        "INSERT INTO catalog_products (id, code, name, price, unit) VALUES ",
    );
    let mut placeholders: Vec<String> = Vec::with_capacity(chunk.len());
    for (i, _) in chunk.iter().enumerate() {
        let base = i * 5 + 1;
        placeholders.push(format!(
            "(${}, ${}, ${}, ${}, ${})",
            base,
            base + 1,
            base + 2,
            base + 3,
            base + 4
        ));
    }
    sql.push_str(&placeholders.join(", "));
    let mut q = sqlx::query(&sql);
    for (id, p) in chunk {
        q = q
            .bind(id.clone())
            .bind(p.code.clone())
            .bind(if p.name.trim().is_empty() {
                p.code.clone()
            } else {
                p.name.clone()
            })
            .bind(p.price.to_string())
            .bind(p.unit.clone());
    }
    q.execute(&mut **tx).await?;
    Ok(())
}

async fn insert_clients_batch(
    tx: &mut db::Tx<'_>,
    chunk: &[(String, &ClientIn)],
) -> Result<(), ApiError> {
    let mut sql =
        String::from("INSERT INTO catalog_clients (id, name, phone) VALUES ");
    let mut placeholders: Vec<String> = Vec::with_capacity(chunk.len());
    for (i, _) in chunk.iter().enumerate() {
        let base = i * 3 + 1;
        placeholders.push(format!("(${}, ${}, ${})", base, base + 1, base + 2));
    }
    sql.push_str(&placeholders.join(", "));
    let mut q = sqlx::query(&sql);
    for (id, c) in chunk {
        q = q.bind(id.clone()).bind(c.name.clone()).bind(c.phone.clone());
    }
    q.execute(&mut **tx).await?;
    Ok(())
}

async fn insert_receipt_lines_batch(
    tx: &mut db::Tx<'_>,
    receipt_id: &str,
    chunk: &[(String, Decimal, Decimal)],
) -> Result<(), ApiError> {
    let mut sql = String::from(
        "INSERT INTO document_goods_receipt_lines \
         (id, parent_id, line_no, product, quantity, price) VALUES ",
    );
    let mut placeholders: Vec<String> = Vec::with_capacity(chunk.len());
    for (i, _) in chunk.iter().enumerate() {
        let base = i * 6 + 1;
        placeholders.push(format!(
            "(${}, ${}, ${}, ${}, ${}, ${})",
            base,
            base + 1,
            base + 2,
            base + 3,
            base + 4,
            base + 5
        ));
    }
    sql.push_str(&placeholders.join(", "));
    let mut q = sqlx::query(&sql);
    for (i, (product_id, quantity, price)) in chunk.iter().enumerate() {
        q = q
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(receipt_id.to_string())
            .bind(i as i64)
            .bind(product_id.clone())
            .bind(quantity.to_string())
            .bind(price.to_string());
    }
    q.execute(&mut **tx).await?;
    Ok(())
}

/// Delete a draft receipt (header + lines) — the cleanup path when
/// posting it failed, so a failed import leaves nothing behind.
async fn delete_receipt(state: &ApiState, receipt_id: &str) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    sqlx::query("DELETE FROM document_goods_receipt_lines WHERE parent_id = $1")
        .bind(receipt_id.to_string())
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM document_goods_receipt WHERE id = $1 AND posted = 0")
        .bind(receipt_id.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Format detection
// ---------------------------------------------------------------------------

fn detect_format(headers: &HeaderMap, body: &Bytes) -> Result<String, ApiError> {
    if let Some(ct) = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()) {
        let ct = ct.to_ascii_lowercase();
        if ct.contains("xml") {
            return Ok("xml".to_string());
        }
        if ct.contains("csv") || ct.contains("text/plain") {
            return Ok("csv".to_string());
        }
        return Err(ApiError::bad_request(format!(
            "unknown Content-Type '{}' (want XML or CSV)",
            ct
        )));
    }
    // No Content-Type: sniff the first non-whitespace byte.
    let first = body.iter().find(|b| !b.is_ascii_whitespace());
    match first {
        Some(b'<') => Ok("xml".to_string()),
        Some(_) => Ok("csv".to_string()),
        None => Err(ApiError::bad_request("empty import body")),
    }
}

// ---------------------------------------------------------------------------
// XML parsing (quick-xml)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemKind {
    Product,
    Client,
    Balance,
    Supplier,
}

impl ItemKind {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "product" => Some(ItemKind::Product),
            "client" => Some(ItemKind::Client),
            "balance" => Some(ItemKind::Balance),
            "supplier" => Some(ItemKind::Supplier),
            _ => None,
        }
    }
}

struct CurItem {
    kind: ItemKind,
    fields: HashMap<String, String>,
    row_no: usize,
}

fn unescape(s: &str) -> String {
    quick_xml::escape::unescape(s)
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| s.to_string())
}

fn parse_xml(body: &Bytes) -> Result<(ParsedImport, Vec<RowError>), ApiError> {
    use quick_xml::events::Event;
    use quick_xml::Reader;

    let mut reader = Reader::from_reader(&body[..]);
    reader.config_mut().trim_text(true);
    let mut parsed = ParsedImport::default();
    let mut errors: Vec<RowError> = Vec::new();
    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    let mut stack: Vec<String> = Vec::new();
    let mut item: Option<CurItem> = None;
    let mut child: Option<String> = None;

    // Finish one <product>/<client>/<balance>/<supplier> element.
    let finish = |parsed: &mut ParsedImport,
                  errors: &mut Vec<RowError>,
                  item: CurItem| {
        let row = item.row_no;
        let f = &item.fields;
        match item.kind {
            ItemKind::Product => {
                let code = f.get("code").cloned().unwrap_or_default();
                let name = f.get("name").cloned().unwrap_or_default();
                let price = match f.get("price").map(|s| s.as_str()).unwrap_or("") {
                    "" => Decimal::ZERO,
                    s => match parse_decimal(s) {
                        Some(d) => d,
                        None => {
                            errors.push(RowError {
                                row: format!("products:{}", row),
                                error: format!("invalid price: '{}'", s),
                            });
                            return;
                        }
                    },
                };
                parsed.products.push((
                    row,
                    ProductIn {
                        code,
                        name,
                        price,
                        unit: f.get("unit").cloned(),
                    },
                ));
            }
            ItemKind::Client => {
                parsed.clients.push((
                    row,
                    ClientIn {
                        name: f.get("name").cloned().unwrap_or_default(),
                        phone: f.get("phone").cloned(),
                    },
                ));
            }
            ItemKind::Balance => {
                let product = f.get("product").cloned().unwrap_or_default();
                let warehouse = f.get("warehouse").cloned().unwrap_or_default();
                let quantity = match f.get("quantity").map(|s| s.as_str()).unwrap_or("") {
                    "" => {
                        errors.push(RowError {
                            row: format!("balances:{}", row),
                            error: "missing quantity".to_string(),
                        });
                        return;
                    }
                    s => match parse_decimal(s) {
                        Some(d) => d,
                        None => {
                            errors.push(RowError {
                                row: format!("balances:{}", row),
                                error: format!("invalid quantity: '{}'", s),
                            });
                            return;
                        }
                    },
                };
                let price = match f.get("price").map(|s| s.as_str()).unwrap_or("") {
                    "" => Decimal::ZERO,
                    s => match parse_decimal(s) {
                        Some(d) => d,
                        None => {
                            errors.push(RowError {
                                row: format!("balances:{}", row),
                                error: format!("invalid price: '{}'", s),
                            });
                            return;
                        }
                    },
                };
                parsed.balances.push((
                    row,
                    BalanceIn {
                        product,
                        warehouse,
                        quantity,
                        price,
                    },
                ));
            }
            ItemKind::Supplier => {
                if let Some(name) = f.get("name") {
                    if !name.trim().is_empty() {
                        parsed.supplier = Some(name.clone());
                    }
                }
            }
        }
    };

    loop {
        let event = reader
            .read_event()
            .map_err(|e| ApiError::bad_request(format!("malformed XML: {}", e)))?;
        let is_empty = matches!(event, Event::Empty(_));
        match event {
            Event::Eof => break,
            Event::Start(e) | Event::Empty(e) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref())
                    .to_ascii_lowercase();
                if item.is_none() {
                    if let Some(kind) = ItemKind::from_name(&name) {
                        let key: &'static str = match kind {
                            ItemKind::Product => "products",
                            ItemKind::Client => "clients",
                            ItemKind::Balance => "balances",
                            ItemKind::Supplier => "supplier",
                        };
                        let row_no = {
                            let n = counts.entry(key).or_insert(0);
                            *n += 1;
                            *n
                        };
                        let mut fields: HashMap<String, String> = HashMap::new();
                        for attr in e.attributes().flatten() {
                            let k = String::from_utf8_lossy(attr.key.as_ref())
                                .to_ascii_lowercase();
                            let v = unescape(&String::from_utf8_lossy(&attr.value));
                            fields.insert(k, v);
                        }
                        let cur = CurItem {
                            kind,
                            fields,
                            row_no,
                        };
                        if is_empty {
                            finish(&mut parsed, &mut errors, cur);
                        } else {
                            stack.push(name);
                            item = Some(cur);
                        }
                        continue;
                    }
                } else if child.is_none() {
                    // A child element of the current item: its text
                    // becomes the field value (attributes OR elements).
                    child = Some(name.clone());
                }
                if !is_empty {
                    stack.push(name);
                }
            }
            Event::Text(t) => {
                if let (Some(cur), Some(child_name)) = (item.as_mut(), child.as_ref()) {
                    let decoded = t.decode().unwrap_or_default();
                    let text = unescape(&decoded).trim().to_string();
                    if !text.is_empty() {
                        cur.fields.insert(child_name.clone(), text);
                    }
                }
            }
            Event::End(e) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref())
                    .to_ascii_lowercase();
                if let Some(cur) = &item {
                    if ItemKind::from_name(&name) == Some(cur.kind) {
                        let cur = item.take().unwrap();
                        stack.pop();
                        finish(&mut parsed, &mut errors, cur);
                        continue;
                    }
                }
                if child.as_deref() == Some(name.as_str()) {
                    child = None;
                }
                stack.pop();
            }
            _ => {}
        }
    }
    if !stack.is_empty() || item.is_some() {
        return Err(ApiError::bad_request(
            "malformed XML: unclosed element".to_string(),
        ));
    }
    if parsed.products.is_empty()
        && parsed.clients.is_empty()
        && parsed.balances.is_empty()
        && parsed.supplier.is_none()
    {
        return Err(ApiError::bad_request(
            "XML import has no products, clients or balances".to_string(),
        ));
    }
    Ok((parsed, errors))
}

// ---------------------------------------------------------------------------
// CSV parsing (csv crate)
// ---------------------------------------------------------------------------

fn header_section(fields: &[String]) -> Option<&'static str> {
    let lower: Vec<String> = fields.iter().map(|f| f.trim().to_ascii_lowercase()).collect();
    match lower.as_slice() {
        [first, ..] if first == "code" => Some("products"),
        [first, second, ..] if first == "name" && second == "phone" => Some("clients"),
        [first, ..] if first == "product" => Some("balances"),
        _ => None,
    }
}

fn parse_csv(
    body: &Bytes,
    only_section: Option<&str>,
) -> Result<(ParsedImport, Vec<RowError>), ApiError> {
    let mut rdr = csv::ReaderBuilder::new()
        .flexible(true)
        .has_headers(false)
        .trim(csv::Trim::All)
        .from_reader(&body[..]);
    let mut parsed = ParsedImport::default();
    let mut errors: Vec<RowError> = Vec::new();
    let mut section: Option<&'static str> = only_section.and_then(|s| match s {
        "products" => Some("products"),
        "clients" => Some("clients"),
        "balances" => Some("balances"),
        _ => None,
    });
    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    let mut saw_structure = only_section.is_some();
    let mut line_no = 0usize;

    for result in rdr.records() {
        line_no += 1;
        let record = result
            .map_err(|e| ApiError::bad_request(format!("malformed CSV (line {}): {}", line_no, e)))?;
        let fields: Vec<String> = record.iter().map(|s| s.to_string()).collect();
        if fields.iter().all(|f| f.trim().is_empty()) {
            continue;
        }
        // Bare section line: `products` / `[products]` / ...
        if fields.len() == 1 {
            let name = fields[0]
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_ascii_lowercase();
            if let Some(s) = match name.as_str() {
                "products" => Some("products"),
                "clients" => Some("clients"),
                "balances" => Some("balances"),
                _ => None,
            } {
                section = Some(s);
                saw_structure = true;
                continue;
            }
        }
        // Header row: identifies the section on its own.
        if let Some(s) = header_section(&fields) {
            section = Some(s);
            saw_structure = true;
            continue;
        }
        let Some(sec) = section else {
            errors.push(RowError {
                row: format!("csv:{}", line_no),
                error: "row is outside any section (add a section line, a header row, or ?section=)".to_string(),
            });
            continue;
        };
        let row_no = {
            let n = counts.entry(sec).or_insert(0);
            *n += 1;
            *n
        };
        let row = format!("{}:{}", sec, row_no);
        let get = |i: usize| fields.get(i).map(|s| s.as_str()).unwrap_or("");
        match sec {
            "products" => {
                let code = get(0).trim().to_string();
                let name = get(1).trim().to_string();
                let price = match decimal_or_zero(get(2), &row, "price", &mut errors) {
                    Some(d) => d,
                    None => continue,
                };
                let unit = {
                    let u = get(3).trim();
                    if u.is_empty() {
                        None
                    } else {
                        Some(u.to_string())
                    }
                };
                parsed.products.push((
                    row_no,
                    ProductIn {
                        code,
                        name,
                        price,
                        unit,
                    },
                ));
            }
            "clients" => {
                let name = get(0).trim().to_string();
                let phone = {
                    let p = get(1).trim();
                    if p.is_empty() {
                        None
                    } else {
                        Some(p.to_string())
                    }
                };
                parsed.clients.push((row_no, ClientIn { name, phone }));
            }
            "balances" => {
                let product = get(0).trim().to_string();
                let warehouse = get(1).trim().to_string();
                let quantity = match parse_decimal(get(2)) {
                    Some(d) => d,
                    None => {
                        errors.push(RowError {
                            row,
                            error: format!("invalid quantity: '{}'", get(2).trim()),
                        });
                        continue;
                    }
                };
                let price = match decimal_or_zero(get(3), &row, "price", &mut errors) {
                    Some(d) => d,
                    None => continue,
                };
                parsed.balances.push((
                    row_no,
                    BalanceIn {
                        product,
                        warehouse,
                        quantity,
                        price,
                    },
                ));
            }
            _ => unreachable!(),
        }
    }
    if !saw_structure
        && parsed.products.is_empty()
        && parsed.clients.is_empty()
        && parsed.balances.is_empty()
    {
        return Err(ApiError::bad_request(
            "unrecognized CSV format: expected a section line (products/clients/balances), a header row, or ?section=".to_string(),
        ));
    }
    Ok((parsed, errors))
}
