//! Visual Configurator (v1.0, block 1): edit the business model
//! (catalogs, documents, enums, print templates) from the UI or the
//! API, without restarting the server.
//!
//! Every mutation goes through `apply_mutation`: clone the live
//! schema, apply the change, validate the result by re-serializing
//! it and running `metadata::parse_schema` (the same checks as
//! startup), save it to schema.yaml (atomic write + `.bak`),
//! re-run `db::init_from_schema` (creates new tables / adds new
//! columns to the live database) and hot-swap the live schema.
//! Deleting an entity removes it from the schema only — its table
//! and rows stay in the database.
//!
//! The structured add endpoints accept a JSON body (the API) and a
//! form-encoded body (the HTMX add-forms in the UI fragment).
//! HTMX requests (HX-Request header) get the refreshed configurator
//! fragment back; plain API calls get JSON.

use std::collections::HashMap;

use axum::{
    body::Bytes,
    extract::{Form, Path, State},
    http::HeaderMap,
    response::{Html, IntoResponse, Response},
    Json,
};
use serde_json::{json, Value as JsonValue};

use crate::api::ApiState;
use crate::db;
use crate::error::ApiError;
use crate::metadata::{
    self, BasedOnRule, CatalogDef, DocumentDef, EnumDef, FieldDef, PrintTemplateDef, Schema,
};
use crate::ui::{esc, icon};

// ---------------------------------------------------------------------------
// Shared plumbing
// ---------------------------------------------------------------------------

/// Save + migrate + hot-reload a validated schema.
async fn persist_schema(state: &ApiState, schema: Schema) -> Result<(), ApiError> {
    metadata::save_schema(&state.schema_path, &schema)
        .map_err(|e| ApiError::internal(format!("could not save schema.yaml: {}", e)))?;
    db::init_from_schema(&state.pool, &schema)
        .await
        .map_err(|e| ApiError::internal(format!("could not migrate database: {}", e)))?;
    state.reload_schema(schema);
    Ok(())
}

/// The single mutation path: clone the live schema, run the change,
/// validate the result by re-serializing it and parsing it back
/// (the same checks as startup), then persist it.
async fn apply_mutation<F>(state: &ApiState, mutate: F) -> Result<(), ApiError>
where
    F: FnOnce(&mut Schema) -> anyhow::Result<()>,
{
    let mut schema = (*state.schema_snapshot()).clone();
    mutate(&mut schema).map_err(|e| ApiError::bad_request(e.to_string()))?;
    // Validate by round-trip: serialize, then parse with the same
    // checks `load_schema` runs at startup.
    let yaml = serde_yaml::to_string(&schema)
        .map_err(|e| ApiError::bad_request(format!("could not serialize schema: {}", e)))?;
    let validated =
        metadata::parse_schema(&yaml).map_err(|e| ApiError::bad_request(e.to_string()))?;
    persist_schema(state, validated).await
}

/// Entity / field / enum names become SQL identifiers (table and
/// column names are interpolated unquoted in `db::init_from_schema`),
/// so they must be plain identifiers.
fn check_identifier(name: &str, what: &str) -> anyhow::Result<()> {
    if name.is_empty() {
        anyhow::bail!("{} name must not be empty", what);
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap();
    if !(first.is_ascii_alphabetic() || first == '_') {
        anyhow::bail!(
            "{} name '{}' must start with a letter or underscore",
            what,
            name
        );
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        anyhow::bail!(
            "{} name '{}' may only contain letters, digits and underscores",
            what,
            name
        );
    }
    Ok(())
}

/// The name must be free among catalogs, documents and registers
/// (case-insensitive — entity resolution is case-insensitive too).
fn ensure_entity_name_free(schema: &Schema, name: &str) -> anyhow::Result<()> {
    check_identifier(name, "entity")?;
    let taken = schema
        .catalogs
        .iter()
        .any(|c| c.name.eq_ignore_ascii_case(name))
        || schema
            .documents
            .iter()
            .any(|d| d.name.eq_ignore_ascii_case(name))
        || schema
            .registers
            .iter()
            .any(|r| r.name.eq_ignore_ascii_case(name));
    if taken {
        anyhow::bail!("an entity named '{}' already exists", name);
    }
    Ok(())
}

/// Parse the request body: JSON for API calls, urlencoded form data
/// for the HTMX add-forms. A form value that looks like a JSON array
/// or object (the fields/lines textareas hold JSON) is decoded as
/// JSON; everything else stays a string.
async fn parse_body(body: Bytes, headers: &HeaderMap) -> Result<JsonValue, ApiError> {
    let content_type = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if content_type.contains("application/json") {
        return serde_json::from_slice(&body)
            .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {}", e)));
    }
    let text = String::from_utf8(body.to_vec())
        .map_err(|_| ApiError::bad_request("body is not valid UTF-8"))?;
    let mut obj = serde_json::Map::new();
    for pair in text.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (raw_key, raw_val) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        let key = percent_decode(raw_key);
        let val = percent_decode(raw_val);
        let trimmed = val.trim_start();
        let value = if trimmed.starts_with('[') || trimmed.starts_with('{') {
            serde_json::from_str(&val).unwrap_or(JsonValue::String(val))
        } else {
            JsonValue::String(val)
        };
        obj.insert(key, value);
    }
    Ok(JsonValue::Object(obj))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                // Decode on BYTES, never by slicing the &str: a
                // multi-byte character right after "%X" (e.g. "%1é")
                // made `&s[i + 1..i + 3]` panic on a char boundary.
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push(hi * 16 + lo);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One ASCII hex digit as its value, or None.
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn is_htmx(headers: &HeaderMap) -> bool {
    headers
        .get("hx-request")
        .map(|v| v.as_bytes() == b"true")
        .unwrap_or(false)
}

/// One response shape for all mutations: plain API calls get the
/// JSON body (and the real status on error); HTMX requests get the
/// refreshed configurator fragment with a success/error banner on
/// top (HTMX only swaps 2xx responses, so the error banner is
/// returned with 200).
async fn mutation_response(
    state: &ApiState,
    headers: &HeaderMap,
    result: Result<JsonValue, ApiError>,
) -> Result<Response, ApiError> {
    let lang = crate::i18n::lang_from_headers(headers);
    match result {
        Ok(body) => {
            if is_htmx(headers) {
                let message = body
                    .get("message")
                    .and_then(|v| v.as_str())
                    .map(|m| m.to_string())
                    .unwrap_or_else(|| crate::i18n::t(lang, "common.saved"));
                Ok(Html(configurator_fragment(state, Some((true, message)), None, lang)).into_response())
            } else {
                Ok(Json(body).into_response())
            }
        }
        Err(e) => {
            if is_htmx(headers) {
                Ok(Html(configurator_fragment(
                    state,
                    Some((false, e.message.clone())),
                    None,
                    lang,
                ))
                .into_response())
            } else {
                Err(e)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Body helpers
// ---------------------------------------------------------------------------

/// Examples used in 400 responses. They double as the "what do I send?"
/// answer for clients that only read the error text (BUG-16).
fn body_example(key: &str) -> &'static str {
    match key {
        "kind" => "one of \"catalog\", \"document\" or \"lines\"",
        "entity" => "an existing catalog/document name, e.g. \"products\"",
        "field" => "an object like {\"name\":\"warranty_months\",\"type\":\"number\"}",
        "name" => "a unique identifier such as \"warranty_months\"",
        "document" => "an existing document name, e.g. \"sales_invoice\"",
        _ => "a non-empty string",
    }
}

fn req_string(body: &JsonValue, key: &str) -> Result<String, ApiError> {
    match body.get(key) {
        None => Err(ApiError::bad_request(format!(
            "missing required field '{}'; expected {}",
            key,
            body_example(key)
        ))),
        Some(v) => {
            let s = v
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(format!(
                        "field '{}' must be a non-empty string; got {}. Expected {}",
                        key, v, body_example(key)
                    ))
                })?;
            Ok(s.to_string())
        }
    }
}

fn opt_string(body: &JsonValue, key: &str) -> String {
    body.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

/// A list of strings: a JSON array, or a comma/newline-separated
/// string (the form inputs).
fn parse_string_list(body: &JsonValue, key: &str) -> Result<Vec<String>, ApiError> {
    match body.get(key) {
        None => Ok(vec![]),
        Some(JsonValue::Array(arr)) => {
            let mut out = vec![];
            for v in arr {
                let s = v
                    .as_str()
                    .ok_or_else(|| ApiError::bad_request(format!("'{}' must hold strings", key)))?;
                let s = s.trim();
                if !s.is_empty() {
                    out.push(s.to_string());
                }
            }
            Ok(out)
        }
        Some(JsonValue::String(s)) => Ok(s
            .split(|c| c == ',' || c == '\n')
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
            .collect()),
        Some(_) => Err(ApiError::bad_request(format!(
            "'{}' must be an array of strings or a comma-separated list",
            key
        ))),
    }
}

/// A list of fields: a JSON array of field objects, each
/// deserialized into `metadata::FieldDef` (so `type`, `ref` and
/// `enum` are validated the same way as in schema.yaml).
fn parse_fields(body: &JsonValue, key: &str) -> Result<Vec<FieldDef>, ApiError> {
    let arr = body
        .get(key)
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            ApiError::bad_request(format!(
                "'{}' must be a JSON array of fields, e.g. [{{\"name\":\"name\",\"type\":\"string\"}}]",
                key
            ))
        })?;
    let mut out = vec![];
    for (i, item) in arr.iter().enumerate() {
        let field: FieldDef = serde_json::from_value(item.clone()).map_err(|e| {
            ApiError::bad_request(format!("{}[{}]: {}", key, i, e))
        })?;
        check_identifier(&field.name, "field")
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        if field.field_type == metadata::FieldType::Reference
            && field.reference.as_deref().unwrap_or("").is_empty()
        {
            return Err(ApiError::bad_request(format!(
                "{}[{}]: a reference field needs `ref: <catalog>`",
                key, i
            )));
        }
        if field.field_type == metadata::FieldType::Enum
            && field.enum_name.as_deref().unwrap_or("").is_empty()
        {
            return Err(ApiError::bad_request(format!(
                "{}[{}]: an enum field needs `enum: <name>`",
                key, i
            )));
        }
        out.push(field);
    }
    // Field names must be unique inside one entity.
    let mut seen: Vec<String> = vec![];
    for f in &out {
        if seen.iter().any(|n| n.eq_ignore_ascii_case(&f.name)) {
            return Err(ApiError::bad_request(format!(
                "duplicate field '{}' in '{}'",
                f.name, key
            )));
        }
        seen.push(f.name.clone());
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 1–2. Whole-schema YAML endpoints
// ---------------------------------------------------------------------------

/// GET /api/configurator/schema — the current schema.yaml text plus
/// the parsed schema as JSON.
pub async fn get_schema(State(state): State<ApiState>) -> Result<Json<JsonValue>, ApiError> {
    let text = std::fs::read_to_string(&state.schema_path)
        .map_err(|e| ApiError::internal(format!("could not read schema.yaml: {}", e)))?;
    let schema = metadata::parse_schema(&text)
        .map_err(|e| ApiError::bad_request(format!("schema.yaml does not parse: {}", e)))?;
    Ok(Json(json!({ "yaml": text, "schema": schema })))
}

/// POST /api/configurator/schema {"yaml": String} — replace the whole
/// schema: parse + validate, save, migrate the database, hot-reload.
pub async fn set_schema(
    State(state): State<ApiState>,
    Json(body): Json<JsonValue>,
) -> Result<Json<JsonValue>, ApiError> {
    let yaml = body
        .get("yaml")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::bad_request("body must contain a \"yaml\" string"))?;
    let new_schema =
        metadata::parse_schema(yaml).map_err(|e| ApiError::bad_request(e.to_string()))?;
    persist_schema(&state, new_schema).await?;
    let schema = state.schema_snapshot();
    Ok(Json(json!({
        "ok": true,
        "catalogs": schema.catalogs.len(),
        "documents": schema.documents.len(),
        "registers": schema.registers.len(),
    })))
}

// ---------------------------------------------------------------------------
// 3. Structured add endpoints
// ---------------------------------------------------------------------------

/// POST /api/configurator/catalog
/// {"name","label","fields":[{"name","type","ref"?,"enum"?}]}
pub async fn add_catalog(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let result = add_catalog_inner(&state, &body, &headers).await;
    mutation_response(&state, &headers, result).await
}

async fn add_catalog_inner(
    state: &ApiState,
    body: &Bytes,
    headers: &HeaderMap,
) -> Result<JsonValue, ApiError> {
    let body = parse_body(body.clone(), headers).await?;
    let name = req_string(&body, "name")?;
    let label = opt_string(&body, "label");
    let fields = parse_fields(&body, "fields")?;
    let message = crate::i18n::t(crate::i18n::lang_from_headers(headers), "config.catalog_added")
        .replace("{name}", &name);
    apply_mutation(state, move |schema| {
        ensure_entity_name_free(schema, &name)?;
        schema.catalogs.push(CatalogDef {
            name: name.clone(),
            label: label.clone(),
            fields: fields.clone(),
        });
        Ok(())
    })
    .await?;
    Ok(json!({ "ok": true, "message": message }))
}

/// POST /api/configurator/document
/// {"name","label","fields","lines","based_on"?}
pub async fn add_document(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let result = add_document_inner(&state, &body, &headers).await;
    mutation_response(&state, &headers, result).await
}

async fn add_document_inner(
    state: &ApiState,
    body: &Bytes,
    headers: &HeaderMap,
) -> Result<JsonValue, ApiError> {
    let body = parse_body(body.clone(), headers).await?;
    let name = req_string(&body, "name")?;
    let label = opt_string(&body, "label");
    let fields = parse_fields(&body, "fields")?;
    let lines = parse_fields(&body, "lines")?;
    let based_on: Vec<BasedOnRule> = match body.get("based_on") {
        None => vec![],
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|e| ApiError::bad_request(format!("'based_on': {}", e)))?,
    };
    let message = crate::i18n::t(crate::i18n::lang_from_headers(headers), "config.document_added")
        .replace("{name}", &name);
    apply_mutation(state, move |schema| {
        ensure_entity_name_free(schema, &name)?;
        schema.documents.push(DocumentDef {
            name: name.clone(),
            label: label.clone(),
            fields: fields.clone(),
            lines: lines.clone(),
            based_on: based_on.clone(),
        });
        Ok(())
    })
    .await?;
    Ok(json!({ "ok": true, "message": message }))
}

/// POST /api/configurator/enum {"name","values":[String,...]}
pub async fn add_enum(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let result = add_enum_inner(&state, &body, &headers).await;
    mutation_response(&state, &headers, result).await
}

async fn add_enum_inner(
    state: &ApiState,
    body: &Bytes,
    headers: &HeaderMap,
) -> Result<JsonValue, ApiError> {
    let body = parse_body(body.clone(), headers).await?;
    let name = req_string(&body, "name")?;
    let values = parse_string_list(&body, "values")?;
    if values.is_empty() {
        return Err(ApiError::bad_request("an enum needs at least one value"));
    }
    let message = crate::i18n::t(crate::i18n::lang_from_headers(headers), "config.enum_added")
        .replace("{name}", &name);
    apply_mutation(state, move |schema| {
        check_identifier(&name, "enum")?;
        if schema
            .enums
            .iter()
            .any(|e| e.name.eq_ignore_ascii_case(&name))
        {
            anyhow::bail!("an enum named '{}' already exists", name);
        }
        schema.enums.push(EnumDef {
            name: name.clone(),
            values: values.clone(),
        });
        Ok(())
    })
    .await?;
    Ok(json!({ "ok": true, "message": message }))
}

/// POST /api/configurator/field (also /api/configurator/entity)
/// {"entity","kind":"catalog"|"document"|"lines","field":{...}}
///
/// The alias exists because both names are used by API clients: the
/// payload always targets an entity (catalog/document/lines) and adds
/// one field to it. Both paths share this handler and the same 400s.
pub async fn add_field(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let result = add_field_inner(&state, &body, &headers).await;
    mutation_response(&state, &headers, result).await
}

const FIELD_PAYLOAD_EXAMPLE: &str = "{\"kind\":\"catalog\",\"entity\":\"products\",\"field\":{\"name\":\"warranty_months\",\"type\":\"number\"}}";

async fn add_field_inner(
    state: &ApiState,
    body: &Bytes,
    headers: &HeaderMap,
) -> Result<JsonValue, ApiError> {
    let body = parse_body(body.clone(), headers).await?;
    let entity = req_string(&body, "entity").map_err(|e| {
        ApiError::bad_request(format!(
            "{} Example body: {}",
            e.message, FIELD_PAYLOAD_EXAMPLE
        ))
    })?;
    let kind = req_string(&body, "kind").map_err(|e| {
        ApiError::bad_request(format!(
            "{} Example body: {}",
            e.message, FIELD_PAYLOAD_EXAMPLE
        ))
    })?;
    if !["catalog", "document", "lines"].contains(&kind.as_str()) {
        return Err(ApiError::bad_request(format!(
            "field 'kind' must be one of \"catalog\", \"document\" or \"lines\"; got \"{}\". Use \"catalog\" for a catalog field, \"document\" for a document header field, or \"lines\" for a document line field. Example body: {}",
            kind, FIELD_PAYLOAD_EXAMPLE
        )));
    }
    let field_value = body
        .get("field")
        .filter(|v| !v.is_null())
        .cloned()
        .ok_or_else(|| {
            ApiError::bad_request(format!(
                "missing required field 'field'; expected an object with \"name\" and \"type\", e.g. {{\"name\":\"warranty_months\",\"type\":\"number\"}}. Use \"ref\": \"<catalog>\" for reference fields and \"enum\": \"<name>\" for enum fields. Example body: {}",
                FIELD_PAYLOAD_EXAMPLE
            ))
        })?;
    if !field_value.is_object() {
        return Err(ApiError::bad_request(format!(
            "field 'field' must be a JSON object; got {}. Example body: {}",
            field_value, FIELD_PAYLOAD_EXAMPLE
        )));
    }
    let field: FieldDef = serde_json::from_value(field_value).map_err(|e| {
        ApiError::bad_request(format!(
            "invalid 'field': {}. Expected {{\"name\":\"<identifier>\",\"type\":\"string|number|integer|boolean|date|reference|uuid|enum\"}}. Example body: {}",
            e, FIELD_PAYLOAD_EXAMPLE
        ))
    })?;
    check_identifier(&field.name, "field")
        .map_err(|e| ApiError::bad_request(format!("{} Example body: {}", e, FIELD_PAYLOAD_EXAMPLE)))?;
    let message = crate::i18n::t(crate::i18n::lang_from_headers(headers), "config.field_added")
        .replace("{name}", &entity);
    apply_mutation(state, move |schema| {
        let fields: &mut Vec<FieldDef> = match kind.as_str() {
            "catalog" => {
                let cat = schema
                    .catalogs
                    .iter_mut()
                    .find(|c| c.name.eq_ignore_ascii_case(&entity))
                    .ok_or_else(|| anyhow::anyhow!("catalog '{}' not found", entity))?;
                &mut cat.fields
            }
            "document" => {
                let doc = schema
                    .documents
                    .iter_mut()
                    .find(|d| d.name.eq_ignore_ascii_case(&entity))
                    .ok_or_else(|| anyhow::anyhow!("document '{}' not found", entity))?;
                &mut doc.fields
            }
            _ => {
                let doc = schema
                    .documents
                    .iter_mut()
                    .find(|d| d.name.eq_ignore_ascii_case(&entity))
                    .ok_or_else(|| anyhow::anyhow!("document '{}' not found", entity))?;
                &mut doc.lines
            }
        };
        if fields.iter().any(|f| f.name.eq_ignore_ascii_case(&field.name)) {
            anyhow::bail!("field '{}' already exists on '{}'", field.name, entity);
        }
        fields.push(field.clone());
        Ok(())
    })
    .await?;
    Ok(json!({ "ok": true, "message": message }))
}

/// POST /api/configurator/template
/// {"name","label","document","title","header_fields","line_fields","footer"}
pub async fn add_template(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let result = add_template_inner(&state, &body, &headers).await;
    mutation_response(&state, &headers, result).await
}

async fn add_template_inner(
    state: &ApiState,
    body: &Bytes,
    headers: &HeaderMap,
) -> Result<JsonValue, ApiError> {
    let body = parse_body(body.clone(), headers).await?;
    let name = req_string(&body, "name")?;
    let template = PrintTemplateDef {
        name: name.clone(),
        label: opt_string(&body, "label"),
        document: req_string(&body, "document")?,
        title: opt_string(&body, "title"),
        header_fields: parse_string_list(&body, "header_fields")?,
        line_fields: parse_string_list(&body, "line_fields")?,
        footer: opt_string(&body, "footer"),
    };
    apply_mutation(state, move |schema| {
        check_identifier(&template.name, "template")?;
        if schema
            .print_templates
            .iter()
            .any(|t| t.name.eq_ignore_ascii_case(&template.name))
        {
            anyhow::bail!("a print template named '{}' already exists", template.name);
        }
        schema.print_templates.push(template.clone());
        Ok(())
    })
    .await?;
    let message = crate::i18n::t(crate::i18n::lang_from_headers(headers), "config.template_added")
        .replace("{name}", &name);
    Ok(json!({ "ok": true, "message": message }))
}

/// DELETE /api/configurator/{kind}/{name}
/// kind = catalog | document | enum | template. The schema entry is
/// removed; the table and its rows stay in the database.
pub async fn delete_item(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path((kind, name)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let lang = crate::i18n::lang_from_headers(&headers);
    let result = delete_item_inner(&state, &kind, &name, lang).await;
    mutation_response(&state, &headers, result).await
}

async fn delete_item_inner(
    state: &ApiState,
    kind: &str,
    name: &str,
    lang: &str,
) -> Result<JsonValue, ApiError> {
    if !["catalog", "document", "enum", "template"].contains(&kind) {
        return Err(ApiError::bad_request(
            "kind must be \"catalog\", \"document\", \"enum\" or \"template\"",
        ));
    }
    let kind_owned = kind.to_string();
    let name_owned = name.to_string();
    apply_mutation(state, move |schema| {
        let removed = match kind_owned.as_str() {
            "catalog" => {
                let before = schema.catalogs.len();
                schema
                    .catalogs
                    .retain(|c| !c.name.eq_ignore_ascii_case(&name_owned));
                schema.catalogs.len() != before
            }
            "document" => {
                let before = schema.documents.len();
                schema
                    .documents
                    .retain(|d| !d.name.eq_ignore_ascii_case(&name_owned));
                schema.documents.len() != before
            }
            "enum" => {
                let before = schema.enums.len();
                schema
                    .enums
                    .retain(|e| !e.name.eq_ignore_ascii_case(&name_owned));
                schema.enums.len() != before
            }
            _ => {
                let before = schema.print_templates.len();
                schema
                    .print_templates
                    .retain(|t| !t.name.eq_ignore_ascii_case(&name_owned));
                schema.print_templates.len() != before
            }
        };
        if !removed {
            anyhow::bail!("no {} named '{}'", kind_owned, name_owned);
        }
        Ok(())
    })
    .await
    .map_err(|e| {
        // A failed removal means "not found" (the only failure the
        // mutation itself can produce); anything else stays as-is.
        if e.message.starts_with("no ") {
            ApiError::not_found(e.message)
        } else {
            e
        }
    })?;
    let kind_label = crate::i18n::t(lang, &format!("config.kind.{}", kind));
    let note = crate::i18n::t(lang, "config.item_removed")
        .replace("{kind}", &kind_label)
        .replace("{name}", name);
    Ok(json!({ "ok": true, "message": note.clone(), "note": note }))
}

// ---------------------------------------------------------------------------
// 4. UI fragment
// ---------------------------------------------------------------------------

/// GET /ui/configurator — the configurator page fragment.
pub async fn configurator_page(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    Html(configurator_fragment(&state, None, None, lang))
}

/// POST /ui/configurator/apply-yaml — apply the YAML editor content
/// (form field "yaml"), then show the fragment with a banner.
pub async fn apply_yaml_form(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    let yaml = form.get("yaml").cloned().unwrap_or_default();
    match metadata::parse_schema(&yaml) {
        Ok(new_schema) => match persist_schema(&state, new_schema).await {
            Ok(()) => Html(configurator_fragment(
                &state,
                Some((true, crate::i18n::t(lang, "config.saved").to_string())),
                None,
                lang,
            )),
            Err(e) => Html(configurator_fragment(
                &state,
                Some((false, e.message.clone())),
                Some(&yaml),
                lang,
            )),
        },
        Err(e) => Html(configurator_fragment(
            &state,
            Some((false, e.to_string())),
            Some(&yaml),
            lang,
        )),
    }
}

/// The whole configurator fragment, wrapped in #configurator-root so
/// every form and delete button can swap it in place.
/// `banner`: (success?, text). `yaml_override`: YAML text to show in
/// the editor instead of the file (keeps a failed edit on screen).
pub(crate) fn configurator_fragment(
    state: &ApiState,
    banner: Option<(bool, String)>,
    yaml_override: Option<&str>,
    lang: &str,
) -> String {
    let schema = state.schema_snapshot();
    let t = |key: &str| crate::i18n::t(lang, key);
    let mut s = String::from("<div id=\"configurator-root\">");
    if let Some((ok, text)) = banner {
        s.push_str(&format!(
            "<div class=\"alert {}\">{}</div>",
            if ok { "alert-success" } else { "alert-error" },
            esc(&text)
        ));
    }
    s.push_str(&format!(
        "<h1 class=\"page-title\">{}</h1>",
        esc(&t("nav.configurator"))
    ));
    s.push_str(&format!("<p class=\"page-sub\">{}</p>", esc(&t("config.sub"))));

    // Catalogs.
    s.push_str(&format!("<h3>{}</h3>", esc(&t("nav.catalogs"))));
    s.push_str(&format!(
        "<div class=\"search-scope\"><div class=\"table-wrap\"><table class=\"tbl\"><thead><tr><th>{}</th><th>{}</th><th>{}</th><th></th></tr></thead><tbody>",
        esc(&t("col.name")),
        esc(&t("config.col.label")),
        esc(&t("config.col.fields"))
    ));
    if schema.catalogs.is_empty() {
        s.push_str(&format!(
            "<tr class=\"empty-row\"><td colspan=\"4\">{}</td></tr>",
            esc(&t("config.empty.catalogs"))
        ));
    }
    for c in &schema.catalogs {
        s.push_str(&format!(
            "<tr><td class=\"num\">{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            esc(&c.name),
            esc(&c.label),
            esc(&field_names(&c.fields)),
            delete_button("catalog", &c.name, lang)
        ));
    }
    s.push_str("</tbody></table></div></div>");
    s.push_str(&add_catalog_form(lang));

    // Documents.
    s.push_str(&format!("<h3>{}</h3>", esc(&t("nav.documents"))));
    s.push_str(&format!(
        "<div class=\"search-scope\"><div class=\"table-wrap\"><table class=\"tbl\"><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th></th></tr></thead><tbody>",
        esc(&t("col.name")),
        esc(&t("config.col.label")),
        esc(&t("config.col.fields")),
        esc(&t("config.col.lines"))
    ));
    if schema.documents.is_empty() {
        s.push_str(&format!(
            "<tr class=\"empty-row\"><td colspan=\"5\">{}</td></tr>",
            esc(&t("config.empty.documents"))
        ));
    }
    for d in &schema.documents {
        s.push_str(&format!(
            "<tr><td class=\"num\">{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            esc(&d.name),
            esc(&d.label),
            esc(&field_names(&d.fields)),
            esc(&field_names(&d.lines)),
            delete_button("document", &d.name, lang)
        ));
    }
    s.push_str("</tbody></table></div></div>");
    s.push_str(&add_document_form(lang));

    // Enums.
    s.push_str(&format!("<h3>{}</h3>", esc(&t("config.enums"))));
    s.push_str(&format!(
        "<div class=\"search-scope\"><div class=\"table-wrap\"><table class=\"tbl\"><thead><tr><th>{}</th><th>{}</th><th></th></tr></thead><tbody>",
        esc(&t("col.name")),
        esc(&t("config.col.values"))
    ));
    if schema.enums.is_empty() {
        s.push_str(&format!(
            "<tr class=\"empty-row\"><td colspan=\"3\">{}</td></tr>",
            esc(&t("config.empty.enums"))
        ));
    }
    for e in &schema.enums {
        s.push_str(&format!(
            "<tr><td class=\"num\">{}</td><td>{}</td><td>{}</td></tr>",
            esc(&e.name),
            esc(&e.values.join(", ")),
            delete_button("enum", &e.name, lang)
        ));
    }
    s.push_str("</tbody></table></div></div>");
    s.push_str(&add_enum_form(lang));

    // Print templates.
    s.push_str(&format!("<h3>{}</h3>", esc(&t("config.print_templates"))));
    s.push_str(&format!(
        "<div class=\"search-scope\"><div class=\"table-wrap\"><table class=\"tbl\"><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th></th></tr></thead><tbody>",
        esc(&t("col.name")),
        esc(&t("config.col.label")),
        esc(&t("config.col.document")),
        esc(&t("config.col.title"))
    ));
    if schema.print_templates.is_empty() {
        s.push_str(&format!(
            "<tr class=\"empty-row\"><td colspan=\"5\">{}</td></tr>",
            esc(&t("config.empty.templates"))
        ));
    }
    for tp in &schema.print_templates {
        s.push_str(&format!(
            "<tr><td class=\"num\">{}</td><td>{}</td><td class=\"num\">{}</td><td>{}</td><td>{}</td></tr>",
            esc(&tp.name),
            esc(&tp.label),
            esc(&tp.document),
            esc(&tp.title),
            delete_button("template", &tp.name, lang)
        ));
    }
    s.push_str("</tbody></table></div></div>");
    s.push_str(&add_template_form(lang));

    // Add field to an existing entity.
    s.push_str(&format!("<h3>{}</h3>", esc(&t("config.add_field_title"))));
    s.push_str(&add_field_form(lang));

    // YAML editor.
    let yaml_text = match yaml_override {
        Some(text) => text.to_string(),
        None => std::fs::read_to_string(&state.schema_path)
            .unwrap_or_else(|_| t("config.read_error").to_string()),
    };
    s.push_str(&format!("<h3>{}</h3>", esc(&t("config.schema_yaml"))));
    s.push_str(
        "<form hx-post=\"/ui/configurator/apply-yaml\" hx-target=\"#configurator-root\" hx-swap=\"outerHTML\" class=\"form-card\">",
    );
    s.push_str(&format!(
        "<label class=\"field\"><span>{}</span>",
        esc(&t("config.yaml_label"))
    ));
    s.push_str(&format!(
        "<textarea name=\"yaml\" rows=\"24\" style=\"width: 100%; font-family: monospace; font-size: 12.5px;\" spellcheck=\"false\">{}</textarea>",
        esc(&yaml_text)
    ));
    s.push_str("</label>");
    s.push_str(&format!(
        "<div class=\"form-actions\"><button class=\"btn btn-primary\">{}</button></div>",
        esc(&t("config.apply_yaml"))
    ));
    s.push_str("</form>");

    s.push_str("</div>");
    s
}

fn field_names(fields: &[FieldDef]) -> String {
    fields
        .iter()
        .map(|f| f.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn delete_button(kind: &str, name: &str, lang: &str) -> String {
    let t = |key: &str| crate::i18n::t(lang, key);
    let kind_label = t(&format!("config.kind.{}", kind));
    let confirm = t("config.confirm_delete")
        .replace("{kind}", &kind_label)
        .replace("{name}", name);
    format!(
        "<button class=\"btn btn-sm btn-danger\" type=\"button\" hx-delete=\"/api/configurator/{}/{}\" hx-target=\"#configurator-root\" hx-swap=\"outerHTML\" hx-confirm=\"{}\">{} {}</button>",
        esc(kind),
        esc(name),
        esc(&confirm),
        icon("x"),
        esc(&t("common.delete"))
    )
}

fn add_catalog_form(lang: &str) -> String {
    let t = |key: &str| crate::i18n::t(lang, key);
    format!(
        "<form hx-post=\"/api/configurator/catalog\" hx-target=\"#configurator-root\" hx-swap=\"outerHTML\" class=\"form-card\">\
         <h3>{add_catalog}</h3><div class=\"form-grid\">\
         <label class=\"field\"><span>{name}</span><input type=\"text\" name=\"name\" required></label>\
         <label class=\"field\"><span>{label}</span><input type=\"text\" name=\"label\"></label>\
         </div>\
         <label class=\"field\"><span>{fields}</span><textarea name=\"fields\" rows=\"3\" style=\"width: 100%; font-family: monospace;\" placeholder='[{{\"name\":\"name\",\"type\":\"string\"}}]'>[{{\"name\":\"name\",\"type\":\"string\"}}]</textarea></label>\
         <div class=\"form-actions\"><button class=\"btn btn-primary\">{icon} {add_catalog}</button></div>\
         </form>",
        add_catalog = esc(&t("config.add_catalog")),
        name = esc(&t("col.name")),
        label = esc(&t("config.col.label")),
        fields = esc(&t("config.fields_json")),
        icon = icon("plus"),
    )
}

fn add_document_form(lang: &str) -> String {
    let t = |key: &str| crate::i18n::t(lang, key);
    format!(
        "<form hx-post=\"/api/configurator/document\" hx-target=\"#configurator-root\" hx-swap=\"outerHTML\" class=\"form-card\">\
         <h3>{add_document}</h3><div class=\"form-grid\">\
         <label class=\"field\"><span>{name}</span><input type=\"text\" name=\"name\" required></label>\
         <label class=\"field\"><span>{label}</span><input type=\"text\" name=\"label\"></label>\
         </div>\
         <label class=\"field\"><span>{fields}</span><textarea name=\"fields\" rows=\"3\" style=\"width: 100%; font-family: monospace;\" placeholder='[{{\"name\":\"client\",\"type\":\"reference\",\"ref\":\"clients\"}}]'>[]</textarea></label>\
         <label class=\"field\"><span>{lines}</span><textarea name=\"lines\" rows=\"3\" style=\"width: 100%; font-family: monospace;\" placeholder='[{{\"name\":\"product\",\"type\":\"reference\",\"ref\":\"products\"}},{{\"name\":\"quantity\",\"type\":\"number\"}}]'>[]</textarea></label>\
         <div class=\"form-actions\"><button class=\"btn btn-primary\">{icon} {add_document}</button></div>\
         </form>",
        add_document = esc(&t("config.add_document")),
        name = esc(&t("col.name")),
        label = esc(&t("config.col.label")),
        fields = esc(&t("config.header_fields_json")),
        lines = esc(&t("config.lines_json")),
        icon = icon("plus"),
    )
}

fn add_enum_form(lang: &str) -> String {
    let t = |key: &str| crate::i18n::t(lang, key);
    format!(
        "<form hx-post=\"/api/configurator/enum\" hx-target=\"#configurator-root\" hx-swap=\"outerHTML\" class=\"form-card\">\
         <h3>{add_enum}</h3><div class=\"form-grid\">\
         <label class=\"field\"><span>{name}</span><input type=\"text\" name=\"name\" required></label>\
         <label class=\"field\"><span>{values}</span><input type=\"text\" name=\"values\" placeholder=\"cash, card, transfer\" required></label>\
         </div>\
         <div class=\"form-actions\"><button class=\"btn btn-primary\">{icon} {add_enum}</button></div>\
         </form>",
        add_enum = esc(&t("config.add_enum")),
        name = esc(&t("col.name")),
        values = esc(&t("config.values_csv")),
        icon = icon("plus"),
    )
}

fn add_template_form(lang: &str) -> String {
    let t = |key: &str| crate::i18n::t(lang, key);
    format!(
        "<form hx-post=\"/api/configurator/template\" hx-target=\"#configurator-root\" hx-swap=\"outerHTML\" class=\"form-card\">\
         <h3>{add_template}</h3><div class=\"form-grid\">\
         <label class=\"field\"><span>{name}</span><input type=\"text\" name=\"name\" required></label>\
         <label class=\"field\"><span>{label}</span><input type=\"text\" name=\"label\"></label>\
         <label class=\"field\"><span>{document}</span><input type=\"text\" name=\"document\" required></label>\
         <label class=\"field\"><span>{title}</span><input type=\"text\" name=\"title\"></label>\
         <label class=\"field\"><span>{header_fields}</span><input type=\"text\" name=\"header_fields\" placeholder=\"id, date\"></label>\
         <label class=\"field\"><span>{line_fields}</span><input type=\"text\" name=\"line_fields\" placeholder=\"product, quantity, price\"></label>\
         </div>\
         <label class=\"field\"><span>{footer}</span><input type=\"text\" name=\"footer\"></label>\
         <div class=\"form-actions\"><button class=\"btn btn-primary\">{icon} {add_template}</button></div>\
         </form>",
        add_template = esc(&t("config.add_template")),
        name = esc(&t("col.name")),
        label = esc(&t("config.col.label")),
        document = esc(&t("config.col.document")),
        title = esc(&t("config.col.title")),
        header_fields = esc(&t("config.header_fields_csv")),
        line_fields = esc(&t("config.line_fields_csv")),
        footer = esc(&t("config.col.footer")),
        icon = icon("plus"),
    )
}

fn add_field_form(lang: &str) -> String {
    let t = |key: &str| crate::i18n::t(lang, key);
    format!(
        "<form hx-post=\"/api/configurator/field\" hx-target=\"#configurator-root\" hx-swap=\"outerHTML\" class=\"form-card\">\
         <div class=\"form-grid\">\
         <label class=\"field\"><span>{entity}</span><input type=\"text\" name=\"entity\" required></label>\
         <label class=\"field\"><span>{kind}</span><select name=\"kind\"><option value=\"catalog\">{catalog_fields}</option><option value=\"document\">{document_fields}</option><option value=\"lines\">{lines}</option></select></label>\
         </div>\
         <label class=\"field\"><span>{field_json}</span><textarea name=\"field\" rows=\"2\" style=\"width: 100%; font-family: monospace;\" placeholder='{{\"name\":\"code\",\"type\":\"string\"}}'>{{\"name\":\"code\",\"type\":\"string\"}}</textarea></label>\
         <div class=\"form-actions\"><button class=\"btn btn-primary\">{icon} {add_field}</button></div>\
         </form>",
        entity = esc(&t("config.entity_name")),
        kind = esc(&t("config.kind")),
        catalog_fields = esc(&t("config.kind.catalog_fields")),
        document_fields = esc(&t("config.kind.document_fields")),
        lines = esc(&t("config.kind.lines")),
        field_json = esc(&t("config.field_json")),
        add_field = esc(&t("config.add_field")),
        icon = icon("plus"),
    )
}
