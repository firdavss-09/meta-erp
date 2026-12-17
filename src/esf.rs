//! Electronic invoices — ESF (elektron hisob-faktura, EHF) for Uzbekistan
//! (v1.0, block 3).
//!
//! Builds the two exchange forms of a posted `sales_invoice`:
//!
//! * the structured **JSON** the EDI operators (Didox, Faktura.uz, …)
//!   accept — seller, buyer, contract, lines with MXIK + QQS, totals;
//! * the **XML** export for soliq.uz (my.soliq.uz) with the same data.
//!
//! Everything here is pure: the functions take a *resolved* document
//! (seller/buyer/lines already looked up from the catalogs) as JSON and
//! return a `String`. The expected input shape is:
//!
//! ```json
//! {
//!   "id": "…", "number": "SI-0001", "date": "2026-12-07",
//!   "seller": {"name": "…", "tin": "123456789", "address": "…",
//!              "bank_account": "20208000…", "bank_mfo": "00444",
//!              "vat_reg": "…"},
//!   "buyer":  {"name": "…", "tin": "987654321", "address": "…",
//!              "bank_account": "20208000…", "bank_mfo": "00444"},
//!   "contract_no": "12", "contract_date": "2026-12-01",
//!   "lines": [
//!     {"name": "Laptop", "mxik": "01701001001021001",
//!      "measure_id": "796", "measure": "dona",
//!      "quantity": 2, "price": 1500.00, "marking_code": "01…21…"},
//!     {"name": "Mouse", "mxik": "01701001001021001",
//!      "quantity": 5, "price": 60.00}
//!   ]
//! }
//! ```
//!
//! Prices are VAT-exclusive (net): the line total is `quantity * price`,
//! QQS is 12% of it (`crate::uz_tax::qqs_for_line`), and the line gross
//! is net + QQS. This matches the sales-invoice posting in
//! `examples/uz-enterprise/scripts/sales_invoice.rhai`.
//!
//! HONEST LIMITS (read before submitting anything):
//! * Field names follow the public EHF shape used by the operators
//!   (Factura / FacturaNo / FacturaDate / SellerTin / BuyerTin /
//!   ProductList / Product / CatalogCode / VatRate / VatSum /
//!   DeliverySum). The operators' schemas change — validate the output
//!   against the current Didox/Faktura.uz documentation and the
//!   soliq.uz XSD before sending a real invoice. A well-formed
//!   document is not the same as an accepted one.
//! * The invoice is only legally final after the State Tax Committee
//!   clears it and the buyer accepts it (10 days; 1 day for marked
//!   goods). This module generates the document — it does not send it
//!   and does not talk to any operator.
//! * The E-imzo signature block (see `eimzo_signature_block`) is a
//!   detached PKCS#7 *structure* with a placeholder: real signing
//!   needs the signer's ERI key through the E-imzo browser plugin /
//!   DSS. It cannot be completed server-side without that key —
//!   see the function's own documentation.

use rust_decimal::Decimal;
use serde_json::{json, Map, Value as JsonValue};

use crate::api::ApiState;
use crate::auth::Auth;
use crate::db::{self, decimal_json};
use crate::error::ApiError;
use crate::metadata::{EntityDef, EntityKind, Schema};
use crate::uz_tax;

// ---------------------------------------------------------------------------
// Resolve a stored sales_invoice into the flat document this module expects.
// The pure generators below intentionally know nothing about the database.
// ---------------------------------------------------------------------------

fn text_value(value: Option<&JsonValue>) -> Option<String> {
    match value {
        Some(JsonValue::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(JsonValue::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

/// First non-empty text among several schema field aliases (e.g. `tin`
/// or `stir`, `mxik` or `ikpu`).
fn pick_text(obj: &JsonValue, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| text_value(obj.get(*key)))
}

fn env_pick(keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| std::env::var(key).ok().filter(|s| !s.trim().is_empty()))
}

fn reference_of(schema: &Schema, entity: &EntityDef, field: &str) -> Option<String> {
    entity
        .fields
        .iter()
        .find(|f| f.name == field)
        .and_then(|f| f.reference.clone())
}

async fn find_row(
    state: &ApiState,
    schema: &Schema,
    entity_name: &str,
    key: &str,
    value: &str,
) -> Result<Option<JsonValue>, ApiError> {
    let Some(entity) = crate::metadata::resolve_entity(schema, entity_name) else {
        return Ok(None);
    };
    if key == "id" {
        return db::get_row(&state.pool, &entity, value).await;
    }
    let rows = db::list_rows(&state.pool, &entity).await?;
    Ok(rows
        .into_iter()
        .find(|row| pick_text(row, &[key]).as_deref() == Some(value)))
}

/// Turn a party row (client / organization) into the flat party object
/// the ESF generators expect. Environment variables fill in fields a
/// minimal schema does not carry — in particular the seller's STIR.
fn party_object(row: &JsonValue, fallback_name: &str, env_prefix: &str) -> JsonValue {
    let mut party = Map::new();
    let name_key = format!("{}_NAME", env_prefix);
    let tin_key = format!("{}_TIN", env_prefix);
    let name = pick_text(row, &["name", "title", "label"])
        .or_else(|| env_pick(&[name_key.as_str()]))
        .unwrap_or_else(|| fallback_name.to_string());
    party.insert("name".to_string(), json!(name));
    if let Some(v) = pick_text(row, &["tin", "stir", "inn"])
        .or_else(|| env_pick(&[tin_key.as_str()]))
    {
        party.insert("tin".to_string(), json!(v));
    }
    for (out, keys, env) in [
        ("address", &["address", "address_full"][..], "ADDRESS"),
        (
            "bank_account",
            &["bank_account", "account", "settlement_account"][..],
            "BANK_ACCOUNT",
        ),
        ("bank_mfo", &["bank_mfo", "mfo"][..], "BANK_MFO"),
        ("vat_reg", &["vat_reg", "vat_registration_code"][..], "VAT_REG"),
    ] {
        let env_key = format!("{}_{}", env_prefix, env);
        if let Some(v) = pick_text(row, keys).or_else(|| env_pick(&[env_key.as_str()])) {
            party.insert(out.to_string(), json!(v));
        }
    }
    JsonValue::Object(party)
}

/// Resolve `GET /api/sales_invoice/{id}/esf.{json,xml}` input from the
/// database. Row-level security is applied to the document itself, so
/// a restricted role cannot generate an invoice outside its branch.
pub async fn resolve_sales_invoice(
    state: &ApiState,
    auth: &Auth,
    id: &str,
) -> Result<JsonValue, ApiError> {
    let schema = state.schema_snapshot();
    let entity = crate::metadata::resolve_entity(&schema, "sales_invoice")
        .ok_or_else(|| ApiError::not_found("sales_invoice entity not found in schema"))?;
    if entity.kind != EntityKind::Document {
        return Err(ApiError::bad_request("'sales_invoice' is not a document"));
    }
    let row = db::get_row(&state.pool, &entity, id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("sales_invoice '{}' not found", id)))?;
    if let Some((column, expected)) = crate::security::apply_row_filter(
        &schema,
        auth.role().unwrap_or(""),
        &entity.name,
        auth.organization(),
    ) {
        let visible = row
            .get(&column)
            .and_then(|v| v.as_str())
            .map(|s| s == expected)
            .unwrap_or(false);
        if !visible {
            return Err(ApiError::not_found(format!(
                "sales_invoice '{}' not found",
                id
            )));
        }
    }
    let stored_lines = db::get_lines(&state.pool, &entity, id).await?;
    if stored_lines.is_empty() {
        return Err(ApiError::bad_request(
            "sales_invoice has no lines — nothing to invoice",
        ));
    }

    // Buyer: the referenced client row carries STIR / bank requisites.
    let client_entity_name = reference_of(&schema, &entity, "client")
        .unwrap_or_else(|| "clients".to_string());
    let client_id = pick_text(&row, &["client", "buyer"]);
    let buyer_row = match client_id.as_deref() {
        Some(cid) => find_row(state, &schema, &client_entity_name, "id", cid).await?,
        None => None,
    }
    .unwrap_or_else(|| row.get("buyer").cloned().unwrap_or(json!({})));
    let buyer = party_object(&buyer_row, "Buyer", "ESF_BUYER");

    // Seller: an organization reference when the schema has one;
    // otherwise `ESF_SELLER_*` variables supply the company requisites.
    let org_entity_name = reference_of(&schema, &entity, "organization")
        .or_else(|| {
            crate::metadata::resolve_entity(&schema, "organizations")
                .map(|_| "organizations".to_string())
        })
        .unwrap_or_else(|| "organizations".to_string());
    let org_value = pick_text(&row, &["organization", "seller"]);
    let mut seller_row = match org_value.as_deref() {
        Some(org) => find_row(state, &schema, &org_entity_name, "id", org)
            .await?
            .or(find_row(state, &schema, &org_entity_name, "name", org).await?),
        None => None,
    }
    .unwrap_or_else(|| row.get("seller").cloned().unwrap_or(json!({})));
    // A schema may keep seller requisites on the document header itself.
    for key in [
        "tin",
        "stir",
        "name",
        "address",
        "bank_account",
        "bank_mfo",
        "vat_reg",
    ] {
        if seller_row.get(key).is_none() {
            if let Some(v) = row.get(key).cloned() {
                if let JsonValue::Object(map) = &mut seller_row {
                    map.insert(key.to_string(), v);
                }
            }
        }
    }
    let seller = party_object(
        &seller_row,
        org_value.as_deref().unwrap_or("Seller"),
        "ESF_SELLER",
    );

    let mut lines = Vec::with_capacity(stored_lines.len());
    for line in &stored_lines {
        let product_id = pick_text(line, &["product", "item", "goods"]);
        let product = match product_id.as_deref() {
            Some(pid) => {
                let product_entity = reference_of(&schema, &entity, "product")
                    .or_else(|| {
                        line.get("product")
                            .and_then(|_| Some("products".to_string()))
                    })
                    .unwrap_or_else(|| "products".to_string());
                find_row(state, &schema, &product_entity, "id", pid).await?
            }
            None => None,
        }
        .unwrap_or(json!({}));
        // Line values win over catalog defaults; MXIK may also be
        // stored under the Russian alias `ikpu`.
        let mut out = line.clone();
        if let JsonValue::Object(map) = &mut out {
            if map.get("name").is_none() {
                if let Some(name) = pick_text(&product, &["name", "description", "code"]) {
                    map.insert("name".to_string(), json!(name));
                }
            }
            for (target, aliases) in [
                ("mxik", &["mxik", "ikpu"][..]),
                (
                    "marking_code",
                    &["marking_code", "datamatrix", "data_matrix"][..],
                ),
                ("measure_id", &["measure_id"][..]),
                ("measure", &["unit", "measure"][..]),
            ] {
                if map.get(target).is_none() {
                    if let Some(v) = pick_text(&product, aliases) {
                        map.insert(target.to_string(), json!(v));
                    }
                }
            }
        }
        lines.push(out);
    }

    let mut doc = Map::new();
    doc.insert("id".to_string(), json!(id));
    doc.insert(
        "number".to_string(),
        json!(pick_text(&row, &["number", "code", "id"]).unwrap_or_else(|| id.to_string())),
    );
    doc.insert(
        "date".to_string(),
        json!(
            pick_text(&row, &["date"])
                .map(|d| d.split('T').next().unwrap_or(&d).to_string())
                .unwrap_or_default()
        ),
    );
    for (target, aliases) in [
        ("contract_no", &["contract_no", "contract"][..]),
        ("contract_date", &["contract_date"][..]),
    ] {
        if let Some(v) = pick_text(&row, aliases) {
            doc.insert(target.to_string(), json!(v));
        }
    }
    doc.insert("seller".to_string(), seller);
    doc.insert("buyer".to_string(), buyer);
    doc.insert("lines".to_string(), JsonValue::Array(lines));
    Ok(JsonValue::Object(doc))
}

/// A resolved sales invoice line (see the module docs for the input shape).
#[derive(Debug, Clone)]
pub struct EsfLine {
    pub name: String,
    pub mxik: Option<String>,
    pub measure_id: Option<String>,
    pub measure: Option<String>,
    pub marking_code: Option<String>,
    pub quantity: Decimal,
    pub price: Decimal,
}

impl EsfLine {
    /// Net line total: quantity * price (VAT-exclusive).
    pub fn net(&self) -> Decimal {
        (self.quantity * self.price).round_dp(2)
    }
    /// QQS on this line: 12% of the net total, rounded to 2 places.
    pub fn qqs(&self) -> Decimal {
        uz_tax::qqs_for_line(self.quantity, self.price)
    }
    /// Gross line total: net + QQS.
    pub fn gross(&self) -> Decimal {
        (self.net() + self.qqs()).round_dp(2)
    }
}

fn get_str<'a>(obj: &'a JsonValue, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(|v| v.as_str())
}

fn get_dec(obj: &JsonValue, key: &str) -> Result<Decimal, String> {
    match obj.get(key) {
        Some(v) => crate::db::json_to_decimal(v)
            .ok_or_else(|| format!("field '{}' is not a number", key)),
        None => Err(format!("missing field '{}'", key)),
    }
}

/// Parse the resolved document JSON into lines, validating MXIK codes
/// and quantities. A line with an invalid MXIK fails the whole
/// document — a wrong MXIK on a real invoice costs a 1% fine
/// (Tax Code art. 223), so this fails loudly instead of guessing.
fn parse_lines(doc: &JsonValue) -> Result<Vec<EsfLine>, String> {
    let lines = doc
        .get("lines")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "document needs a 'lines' array".to_string())?;
    if lines.is_empty() {
        return Err("document has no lines".to_string());
    }
    let mut out = Vec::with_capacity(lines.len());
    for (i, line) in lines.iter().enumerate() {
        let name = get_str(line, "name")
            .ok_or_else(|| format!("line {}: missing 'name'", i + 1))?
            .to_string();
        let mxik = get_str(line, "mxik").map(|s| s.to_string());
        if let Some(code) = &mxik {
            uz_tax::validate_mxik(code)
                .map_err(|e| format!("line {}: MXIK '{}': {}", i + 1, code, e))?;
        }
        let marking_code = get_str(line, "marking_code").map(|s| s.to_string());
        if let Some(code) = &marking_code {
            uz_tax::validate_marking_code(code)
                .map_err(|e| format!("line {}: marking code: {}", i + 1, e))?;
        }
        let quantity = get_dec(line, "quantity")
            .map_err(|e| format!("line {}: {}", i + 1, e))?;
        let price =
            get_dec(line, "price").map_err(|e| format!("line {}: {}", i + 1, e))?;
        if quantity <= Decimal::ZERO {
            return Err(format!("line {}: quantity must be positive", i + 1));
        }
        if price < Decimal::ZERO {
            return Err(format!("line {}: price must not be negative", i + 1));
        }
        out.push(EsfLine {
            name,
            mxik,
            measure_id: get_str(line, "measure_id").map(|s| s.to_string()),
            measure: get_str(line, "measure").map(|s| s.to_string()),
            marking_code,
            quantity,
            price,
        });
    }
    Ok(out)
}

fn require_party<'a>(doc: &'a JsonValue, key: &str) -> Result<&'a JsonValue, String> {
    doc.get(key)
        .ok_or_else(|| format!("document needs a '{}' object", key))
}

fn party_tin(party: &JsonValue, who: &str) -> Result<String, String> {
    let tin = get_str(party, "tin")
        .ok_or_else(|| format!("{} needs a 'tin' (STIR, 9 digits)", who))?;
    uz_tax::validate_stir(tin)
        .map_err(|e| format!("{} tin '{}': {}", who, tin, e))?;
    Ok(tin.to_string())
}

/// Build the EHF JSON value for a resolved sales invoice. The shape
/// follows the operators' public Factura JSON: `FacturaNo`,
/// `FacturaDate`, `ContractNo`/`ContractDate`, `SellerTin`/`BuyerTin`,
/// `ProductList.Product[]` with `CatalogCode` (MXIK), `Count`,
/// `Summa` (net), `VatRate` (12), `VatSum` (QQS), `DeliverySum`
/// (net + QQS), and document totals.
pub fn esf_json_value(doc: &JsonValue) -> Result<JsonValue, String> {
    let lines = parse_lines(doc)?;
    let seller = require_party(doc, "seller")?;
    let buyer = require_party(doc, "buyer")?;
    let seller_tin = party_tin(seller, "seller")?;
    let buyer_tin = party_tin(buyer, "buyer")?;
    let date = get_str(doc, "date").unwrap_or("").to_string();
    if date.is_empty() {
        return Err("document needs a 'date' (YYYY-MM-DD)".to_string());
    }
    let number = get_str(doc, "number")
        .or_else(|| get_str(doc, "id"))
        .unwrap_or("")
        .to_string();
    if number.is_empty() {
        return Err("document needs a 'number' (or 'id')".to_string());
    }

    let mut products = Vec::with_capacity(lines.len());
    let mut total_net = Decimal::ZERO;
    let mut total_qqs = Decimal::ZERO;
    let mut total_gross = Decimal::ZERO;
    for (i, line) in lines.iter().enumerate() {
        total_net += line.net();
        total_qqs += line.qqs();
        total_gross += line.gross();
        let mut product = serde_json::Map::new();
        product.insert("OrdNo".to_string(), json!(i + 1));
        product.insert("Name".to_string(), json!(line.name));
        if let Some(mxik) = &line.mxik {
            product.insert("CatalogCode".to_string(), json!(mxik));
        }
        if let Some(measure_id) = &line.measure_id {
            product.insert("MeasureId".to_string(), json!(measure_id));
        }
        if let Some(measure) = &line.measure {
            product.insert("Measure".to_string(), json!(measure));
        }
        if let Some(code) = &line.marking_code {
            product.insert("MarkingCode".to_string(), json!(code));
        }
        product.insert("Count".to_string(), decimal_json(line.quantity));
        product.insert("Summa".to_string(), decimal_json(line.net()));
        product.insert("VatRate".to_string(), json!(12));
        product.insert("VatSum".to_string(), decimal_json(line.qqs()));
        product.insert("DeliverySum".to_string(), decimal_json(line.gross()));
        products.push(JsonValue::Object(product));
    }

    let mut factura = serde_json::Map::new();
    factura.insert("FacturaId".to_string(), json!(get_str(doc, "id").unwrap_or(&number)));
    factura.insert("FacturaNo".to_string(), json!(number));
    factura.insert("FacturaDate".to_string(), json!(date));
    if let Some(c) = get_str(doc, "contract_no") {
        factura.insert("ContractNo".to_string(), json!(c));
    }
    if let Some(c) = get_str(doc, "contract_date") {
        factura.insert("ContractDate".to_string(), json!(c));
    }
    factura.insert("SellerTin".to_string(), json!(seller_tin));
    factura.insert(
        "SellerName".to_string(),
        json!(get_str(seller, "name").unwrap_or("")),
    );
    if let Some(v) = get_str(seller, "address") {
        factura.insert("SellerAddress".to_string(), json!(v));
    }
    if let Some(v) = get_str(seller, "bank_account") {
        factura.insert("SellerBankAccount".to_string(), json!(v));
    }
    if let Some(v) = get_str(seller, "bank_mfo") {
        factura.insert("SellerBankMfo".to_string(), json!(v));
    }
    if let Some(v) = get_str(seller, "vat_reg") {
        factura.insert("SellerVatRegCode".to_string(), json!(v));
    }
    factura.insert("BuyerTin".to_string(), json!(buyer_tin));
    factura.insert(
        "BuyerName".to_string(),
        json!(get_str(buyer, "name").unwrap_or("")),
    );
    if let Some(v) = get_str(buyer, "address") {
        factura.insert("BuyerAddress".to_string(), json!(v));
    }
    if let Some(v) = get_str(buyer, "bank_account") {
        factura.insert("BuyerBankAccount".to_string(), json!(v));
    }
    if let Some(v) = get_str(buyer, "bank_mfo") {
        factura.insert("BuyerBankMfo".to_string(), json!(v));
    }
    if let Some(v) = get_str(buyer, "vat_reg") {
        factura.insert("BuyerVatRegCode".to_string(), json!(v));
    }
    factura.insert(
        "ProductList".to_string(),
        json!({ "Product": products }),
    );
    factura.insert("TotalSum".to_string(), decimal_json(total_net));
    factura.insert("TotalVatSum".to_string(), decimal_json(total_qqs));
    factura.insert("TotalDeliverySum".to_string(), decimal_json(total_gross));
    Ok(json!({ "Factura": factura }))
}

/// Build the EHF JSON document as a pretty-printed string.
//
// Public entry point of this module (the coordinator's ESF routes
// will call it); allow(dead_code) until then — a binary crate flags
// a public function with no in-tree caller yet.
#[allow(dead_code)]
pub fn esf_json(doc: &JsonValue) -> Result<String, String> {
    let value = esf_json_value(doc)?;
    serde_json::to_string_pretty(&value)
        .map_err(|e| format!("cannot serialize ESF JSON: {}", e))
}

/// Minimal XML escaping for element text content.
fn xml_esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn xml_tag(out: &mut String, name: &str, value: &str) {
    out.push_str(&format!("    <{0}>{1}</{0}>\n", name, xml_esc(value)));
}

fn xml_tag_opt(out: &mut String, name: &str, value: Option<&str>) {
    if let Some(v) = value {
        xml_tag(out, name, v);
    }
}

/// Build the soliq.uz XML export for a resolved sales invoice — the
/// same data as `esf_json`, as a `<Factura>` document. This mirrors
/// the JSON field set in XML form; the tax committee's current XSD is
/// the authority on the exact root element and namespaces, so validate
/// against it before submitting a real invoice.
//
// Public entry point — see the note on `esf_json`.
#[allow(dead_code)]
pub fn soliq_xml(doc: &JsonValue) -> Result<String, String> {
    let lines = parse_lines(doc)?;
    let seller = require_party(doc, "seller")?;
    let buyer = require_party(doc, "buyer")?;
    let seller_tin = party_tin(seller, "seller")?;
    let buyer_tin = party_tin(buyer, "buyer")?;
    let date = get_str(doc, "date").unwrap_or("");
    if date.is_empty() {
        return Err("document needs a 'date' (YYYY-MM-DD)".to_string());
    }
    let number = get_str(doc, "number")
        .or_else(|| get_str(doc, "id"))
        .unwrap_or("");
    if number.is_empty() {
        return Err("document needs a 'number' (or 'id')".to_string());
    }

    let mut total_net = Decimal::ZERO;
    let mut total_qqs = Decimal::ZERO;
    let mut total_gross = Decimal::ZERO;
    let mut products = String::new();
    for (i, line) in lines.iter().enumerate() {
        total_net += line.net();
        total_qqs += line.qqs();
        total_gross += line.gross();
        products.push_str("      <Product>\n");
        products.push_str(&format!("        <OrdNo>{}</OrdNo>\n", i + 1));
        products.push_str(&format!(
            "        <Name>{}</Name>\n",
            xml_esc(&line.name)
        ));
        if let Some(mxik) = &line.mxik {
            products.push_str(&format!(
                "        <CatalogCode>{}</CatalogCode>\n",
                xml_esc(mxik)
            ));
        }
        if let Some(m) = &line.measure_id {
            products.push_str(&format!(
                "        <MeasureId>{}</MeasureId>\n",
                xml_esc(m)
            ));
        }
        if let Some(m) = &line.measure {
            products.push_str(&format!(
                "        <Measure>{}</Measure>\n",
                xml_esc(m)
            ));
        }
        if let Some(code) = &line.marking_code {
            products.push_str(&format!(
                "        <MarkingCode>{}</MarkingCode>\n",
                xml_esc(code)
            ));
        }
        products.push_str(&format!(
            "        <Count>{}</Count>\n        <Summa>{}</Summa>\n        <VatRate>12</VatRate>\n        <VatSum>{}</VatSum>\n        <DeliverySum>{}</DeliverySum>\n",
            line.quantity, line.net(), line.qqs(), line.gross()
        ));
        products.push_str("      </Product>\n");
    }
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Factura>\n");
    xml_tag(&mut out, "FacturaId", get_str(doc, "id").unwrap_or(number));
    xml_tag(&mut out, "FacturaNo", number);
    xml_tag(&mut out, "FacturaDate", date);
    xml_tag_opt(&mut out, "ContractNo", get_str(doc, "contract_no"));
    xml_tag_opt(&mut out, "ContractDate", get_str(doc, "contract_date"));
    xml_tag(&mut out, "SellerTin", &seller_tin);
    xml_tag(&mut out, "SellerName", get_str(seller, "name").unwrap_or(""));
    xml_tag_opt(&mut out, "SellerAddress", get_str(seller, "address"));
    xml_tag_opt(
        &mut out,
        "SellerBankAccount",
        get_str(seller, "bank_account"),
    );
    xml_tag_opt(&mut out, "SellerBankMfo", get_str(seller, "bank_mfo"));
    xml_tag_opt(&mut out, "SellerVatRegCode", get_str(seller, "vat_reg"));
    xml_tag(&mut out, "BuyerTin", &buyer_tin);
    xml_tag(&mut out, "BuyerName", get_str(buyer, "name").unwrap_or(""));
    xml_tag_opt(&mut out, "BuyerAddress", get_str(buyer, "address"));
    xml_tag_opt(
        &mut out,
        "BuyerBankAccount",
        get_str(buyer, "bank_account"),
    );
    xml_tag_opt(&mut out, "BuyerBankMfo", get_str(buyer, "bank_mfo"));
    xml_tag_opt(&mut out, "BuyerVatRegCode", get_str(buyer, "vat_reg"));
    out.push_str("    <ProductList>\n");
    out.push_str(&products);
    out.push_str("    </ProductList>\n");
    out.push_str(&format!(
        "    <TotalSum>{}</TotalSum>\n    <TotalVatSum>{}</TotalVatSum>\n    <TotalDeliverySum>{}</TotalDeliverySum>\n</Factura>\n",
        total_net, total_qqs, total_gross
    ));
    Ok(out)
}

// ---------------------------------------------------------------------------
// E-imzo (ERI) signature block — the honest placeholder
// ---------------------------------------------------------------------------

/// Base64 (standard alphabet, with padding) — hand-rolled so this
/// module adds no dependency.
pub fn base64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Build the detached PKCS#7 signature block for an ESF document.
///
/// HONESTY NOTE — read this before relying on the output: this
/// returns the REAL structure (base64 content + signature field +
/// signer certificate placeholder), but the `signature_base64` is
/// `null` and `status` is `"unsigned"`, because a real E-imzo
/// signature can only be produced with the signer's ERI private key.
/// In Uzbekistan that key lives on the signer's computer / token and
/// is used through the E-imzo browser plugin or the DSS service — the
/// server never sees the private key, and this engine must never ask
/// for it. The workflow is: generate the ESF here, send it to the
/// browser, sign it there with E-imzo (which returns a detached
/// PKCS#7 signature, usually GOST R 34.10-2012), then attach the
/// returned base64 to this block's `signature_base64` field and flip
/// `status` to `"signed"`. Claiming a server-side signature here
/// would be a forgery, not a feature.
pub fn eimzo_signature_block(content: &[u8], signer: &str) -> JsonValue {
    json!({
        "format": "PKCS#7 detached",
        "algorithm": "GOST R 34.10-2012",
        "content_base64": base64_encode(content),
        "signature_base64": null,
        "signer": signer,
        "signer_certificate_base64": null,
        "status": "unsigned",
        "note": "Real E-imzo signing needs the signer's ERI key via the E-imzo browser plugin / DSS and cannot be completed server-side without it. Sign the base64 content in the browser, then attach the returned PKCS#7 signature here."
    })
}

/// The full signable envelope for an ESF document: the Factura JSON
/// plus the (unsigned) E-imzo block, as one pretty JSON string.
//
// Public entry point — see the note on `esf_json`.
#[allow(dead_code)]
pub fn esf_signed_envelope(doc: &JsonValue, signer: &str) -> Result<String, String> {
    let factura_json = esf_json(doc)?;
    let block = eimzo_signature_block(factura_json.as_bytes(), signer);
    let envelope = json!({
        "factura": serde_json::from_str::<JsonValue>(&factura_json)
            .map_err(|e| format!("cannot re-parse ESF JSON: {}", e))?,
        "signature": block,
    });
    serde_json::to_string_pretty(&envelope)
        .map_err(|e| format!("cannot serialize ESF envelope: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::str::FromStr;

    /// A resolved sales invoice: the seed sale (2 laptops @1500,
    /// 3 monitors @420, 5 keyboards @60) — net 4560, QQS 547.20,
    /// gross 5107.20.
    pub fn fixture_doc() -> JsonValue {
        json!({
            "id": "11111111-2222-3333-4444-555555555555",
            "number": "SI-0001",
            "date": "2026-12-07",
            "seller": {"name": "ACME Corp", "tin": "123456789",
                       "address": "Toshkent, Amir Temur 1",
                       "bank_account": "20208000123456789012", "bank_mfo": "00444"},
            "buyer": {"name": "Globex Ltd", "tin": "987654321",
                      "address": "Toshkent, Navoiy 5",
                      "bank_account": "20208000987654321098", "bank_mfo": "00444"},
            "contract_no": "12",
            "contract_date": "2026-12-01",
            "lines": [
                {"name": "Laptop", "mxik": "01701001001021001",
                 "measure_id": "796", "measure": "dona",
                 "quantity": 2, "price": 1500},
                {"name": "Monitor 27\"", "mxik": "01701001001021001",
                 "measure_id": "796", "measure": "dona",
                 "quantity": 3, "price": 420},
                {"name": "Keyboard", "mxik": "01701001001021001",
                 "measure_id": "796", "measure": "dona",
                 "quantity": 5, "price": 60}
            ]
        })
    }

    #[test]
    fn esf_json_totals_are_exact() {
        // Compare money as Decimals: decimal_json emits the shortest
        // string form, so 360.00 serializes as the JSON number 360.0
        // while json!(360) is the integer 360 — serde_json Numbers
        // with different representations are not ==, even for the
        // same value.
        fn dec_eq(v: &JsonValue, expected: &str) {
            assert_eq!(
                crate::db::json_to_decimal(v),
                Some(Decimal::from_str(expected).unwrap()),
                "expected {} for {:?}",
                expected,
                v
            );
        }
        let value = esf_json_value(&fixture_doc()).unwrap();
        let f = &value["Factura"];
        assert_eq!(f["FacturaNo"], json!("SI-0001"));
        assert_eq!(f["SellerTin"], json!("123456789"));
        assert_eq!(f["BuyerTin"], json!("987654321"));
        dec_eq(&f["TotalSum"], "4560");
        dec_eq(&f["TotalVatSum"], "547.20");
        dec_eq(&f["TotalDeliverySum"], "5107.20");
        let products = f["ProductList"]["Product"].as_array().unwrap();
        assert_eq!(products.len(), 3);
        assert_eq!(products[0]["CatalogCode"], json!("01701001001021001"));
        dec_eq(&products[0]["Summa"], "3000");
        dec_eq(&products[0]["VatSum"], "360");
        dec_eq(&products[0]["DeliverySum"], "3360");
        dec_eq(&products[1]["VatSum"], "151.20");
        dec_eq(&products[2]["VatSum"], "36");
        // The JSON is valid and pretty-prints.
        let text = esf_json(&fixture_doc()).unwrap();
        let reparsed: JsonValue = serde_json::from_str(&text).unwrap();
        assert_eq!(reparsed, value);
    }

    #[test]
    fn esf_rejects_bad_mxik_and_bad_tin() {
        let mut bad = fixture_doc();
        bad["lines"][0]["mxik"] = json!("123");
        assert!(esf_json_value(&bad).is_err());
        let mut bad2 = fixture_doc();
        bad2["seller"]["tin"] = json!("12345");
        assert!(esf_json_value(&bad2).is_err());
        let mut bad3 = fixture_doc();
        bad3["lines"] = json!([]);
        assert!(esf_json_value(&bad3).is_err());
    }

    #[test]
    fn soliq_xml_is_well_formed() {
        let xml = soliq_xml(&fixture_doc()).unwrap();
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
        assert!(xml.contains("<Factura>"));
        assert!(xml.contains("</Factura>"));
        assert!(xml.contains("<SellerTin>123456789</SellerTin>"));
        assert!(xml.contains("<CatalogCode>01701001001021001</CatalogCode>"));
        assert!(xml.contains("<TotalSum>4560</TotalSum>"));
        assert!(xml.contains("<TotalVatSum>547.20</TotalVatSum>"));
        assert!(xml.contains("<TotalDeliverySum>5107.20</TotalDeliverySum>"));
        // Balanced tags for the elements we emit.
        for tag in ["Factura", "ProductList", "Product"] {
            let open = xml.matches(&format!("<{}>", tag)).count();
            let close = xml.matches(&format!("</{}>", tag)).count();
            assert_eq!(open, close, "tag {} unbalanced", tag);
        }
        // XML escaping: the quote in Monitor 27" is escaped.
        assert!(xml.contains("Monitor 27&quot;"));
        assert!(!xml.contains("Monitor 27\""));
    }

    #[test]
    fn eimzo_block_is_honestly_unsigned() {
        let content = b"{\"Factura\":{}}";
        let block = eimzo_signature_block(content, "ACME Corp director");
        assert_eq!(block["format"], json!("PKCS#7 detached"));
        assert_eq!(block["status"], json!("unsigned"));
        assert!(block["signature_base64"].is_null());
        assert!(block["signer_certificate_base64"].is_null());
        assert_eq!(
            block["content_base64"],
            json!("eyJGYWN0dXJhIjp7fX0=")
        );
        assert!(block["note"].as_str().unwrap().contains("E-imzo"));
        // The envelope carries the factura + the unsigned block.
        let env = esf_signed_envelope(&fixture_doc(), "ACME Corp director").unwrap();
        let parsed: JsonValue = serde_json::from_str(&env).unwrap();
        assert_eq!(parsed["factura"]["Factura"]["TotalVatSum"], json!(547.2));
        assert_eq!(parsed["signature"]["status"], json!("unsigned"));
    }

    #[test]
    fn base64_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }
}
