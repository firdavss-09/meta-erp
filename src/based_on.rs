//! "Create based on" (v1.0, block 1) + the WMS batches report.
//!
//! A document can be created from another document when the target
//! document declares a `based_on` rule for the source (see
//! `metadata::BasedOnRule`): header fields copy by name (or via the
//! rule's `field_map` for differently-named fields) and, when
//! `copy_lines` is set, the whole tabular section copies by
//! same-named line fields. The new document is always a fresh draft:
//! a new uuid id, the current date, `posted = 0`, `_version = 1` —
//! exactly like a plain `POST /api/{entity}` create — and the create
//! is audited the same way (one `_audit_log` row, same transaction).

use std::collections::HashMap;

use axum::{
    extract::{Extension, Path, Query, State},
    http::{header::HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
    Json,
};
use serde_json::{json, Value as JsonValue};

use crate::api::ApiState;
use crate::db;
use crate::error::ApiError;
use crate::metadata::{EntityKind, Schema};
use crate::values::{coerce_json, validate_enum_fields, DynValue};

/// Names of the documents that can be created based on `doc`: every
/// document D whose `based_on` rules have a rule with `from == doc`,
/// in schema order. (Used by the Visual Configurator / UI; the
/// endpoint itself resolves the rule directly.)
#[allow(dead_code)]
pub fn based_on_targets(schema: &Schema, doc: &str) -> Vec<String> {
    schema
        .documents
        .iter()
        .filter(|d| {
            d.based_on
                .iter()
                .any(|rule| rule.from.eq_ignore_ascii_case(doc))
        })
        .map(|d| d.name.clone())
        .collect()
}

/// Resolve a based_on rule: both documents must exist and the target
/// must declare a rule with `from == doc`. Shared by the JSON API and
/// the HTMX form handler below.
fn resolve_based_on_rule(
    schema: &Schema,
    doc_name: &str,
    target_name: &str,
) -> Result<
    (
        crate::metadata::EntityDef,
        crate::metadata::EntityDef,
        crate::metadata::BasedOnRule,
    ),
    ApiError,
> {
    let source_entity = crate::metadata::resolve_entity(schema, doc_name)
        .filter(|e| e.kind == EntityKind::Document)
        .ok_or_else(|| ApiError::not_found(format!("document '{}' not found", doc_name)))?;
    let target_entity = crate::metadata::resolve_entity(schema, target_name)
        .filter(|e| e.kind == EntityKind::Document)
        .ok_or_else(|| ApiError::not_found(format!("document '{}' not found", target_name)))?;
    let target_def = schema
        .documents
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(target_name))
        .ok_or_else(|| ApiError::not_found(format!("document '{}' not found", target_name)))?;
    let rule = target_def
        .based_on
        .iter()
        .find(|r| r.from.eq_ignore_ascii_case(doc_name))
        .ok_or_else(|| {
            ApiError::not_found(format!(
                "document '{}' cannot be created based on '{}'",
                target_name, doc_name
            ))
        })?
        .clone();
    Ok((source_entity, target_entity, rule))
}

/// POST /api/documents/{doc}/{id}/create-based-on/{target} — create
/// a fresh draft of `target` from the source document `{doc}/{id}`.
/// 404 when either document is unknown or the target declares no
/// based_on rule for the source. Returns
/// `{"id", "document": target, "based_on": source_id}`.
pub async fn create_based_on(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path((doc_name, id, target_name)): Path<(String, String, String)>,
) -> Result<(StatusCode, Json<JsonValue>), ApiError> {
    let schema = state.schema_snapshot();
    let (source_entity, target_entity, rule) =
        resolve_based_on_rule(&schema, &doc_name, &target_name)?;
    // BUG-07: the target document inherits the source organization,
    // so a restricted role must own the source row before copying it.
    crate::api::check_write_scope_for_id(&state, &auth, &source_entity, &id).await?;
    let username = auth.username().map(|s| s.to_string());

    let mut tx = state.pool.begin().await?;
    let result = create_based_on_in_tx(
        &mut tx,
        &schema,
        &source_entity,
        &target_entity,
        &rule,
        &id,
        username.as_deref(),
    )
    .await;
    match result {
        Ok(created) => {
            tx.commit().await?;
            Ok((StatusCode::CREATED, Json(created)))
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

/// POST /ui/documents/{doc}/{id}/create-based-on/{target} — the HTMX
/// form version of the endpoint above: creates the draft, then
/// answers with an `HX-Redirect` to the new document's detail page,
/// so the browser navigates there instead of showing JSON.
pub async fn create_based_on_form(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path((doc_name, id, target_name)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    let schema = state.schema_snapshot();
    let (source_entity, target_entity, rule) =
        resolve_based_on_rule(&schema, &doc_name, &target_name)?;
    // BUG-07: the target document inherits the source organization,
    // so a restricted role must own the source row before copying it.
    crate::api::check_write_scope_for_id(&state, &auth, &source_entity, &id).await?;
    let username = auth.username().map(|s| s.to_string());

    let mut tx = state.pool.begin().await?;
    let result = create_based_on_in_tx(
        &mut tx,
        &schema,
        &source_entity,
        &target_entity,
        &rule,
        &id,
        username.as_deref(),
    )
    .await;
    match result {
        Ok(created) => {
            tx.commit().await?;
            let new_id = created
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let url = format!("/ui/{}/{}", target_entity.name, new_id);
            let mut resp = Html(String::new()).into_response();
            resp.headers_mut().insert(
                "HX-Redirect",
                HeaderValue::from_str(&url)
                    .map_err(|_| ApiError::internal("redirect URL is invalid"))?,
            );
            Ok(resp)
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn create_based_on_in_tx(
    tx: &mut db::Tx<'_>,
    schema: &Schema,
    source_entity: &crate::metadata::EntityDef,
    target_entity: &crate::metadata::EntityDef,
    rule: &crate::metadata::BasedOnRule,
    source_id: &str,
    username: Option<&str>,
) -> Result<JsonValue, ApiError> {
    // Source header + lines (404 when the source document is missing).
    let source_header = db::get_row(&mut **tx, source_entity, source_id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found(format!("{} '{}' not found", source_entity.name, source_id))
        })?;
    let source_lines = db::get_lines(&mut **tx, source_entity, source_id).await?;

    // New draft header: for each target field, the mapped source
    // field when field_map has an entry, else the same-named source
    // field; anything else stays unset (NULL). id / date / posted /
    // _version are never copied — insert_row gives the new row a
    // fresh uuid, the current date, posted = 0 and _version = 1.
    let mut header_fields: Vec<(String, DynValue)> = vec![];
    for field in &target_entity.fields {
        let source_field = rule
            .field_map
            .get(&field.name)
            .cloned()
            .unwrap_or_else(|| field.name.clone());
        if let Some(value) = source_header.get(&source_field) {
            if *value != JsonValue::Null {
                let coerced = coerce_json(field.field_type, value).map_err(|e| {
                    ApiError::bad_request(format!(
                        "based_on: field '{}': {}",
                        field.name, e
                    ))
                })?;
                header_fields.push((field.name.clone(), coerced));
            }
        }
    }
    validate_enum_fields(schema, &target_entity.fields, &header_fields)
        .map_err(ApiError::bad_request)?;

    // Lines: same-named fields only, when the rule copies lines.
    let mut lines: Vec<Vec<(String, DynValue)>> = vec![];
    if rule.copy_lines {
        for (i, source_line) in source_lines.iter().enumerate() {
            let mut line_fields: Vec<(String, DynValue)> = vec![];
            for field in &target_entity.lines {
                if let Some(value) = source_line.get(&field.name) {
                    if *value != JsonValue::Null {
                        let coerced = coerce_json(field.field_type, value).map_err(|e| {
                            ApiError::bad_request(format!(
                                "based_on: lines[{}] field '{}': {}",
                                i, field.name, e
                            ))
                        })?;
                        line_fields.push((field.name.clone(), coerced));
                    }
                }
            }
            validate_enum_fields(schema, &target_entity.lines, &line_fields)
                .map_err(|e| ApiError::bad_request(format!("based_on: lines[{}]: {}", i, e)))?;
            lines.push(line_fields);
        }
    }

    let new_id = uuid::Uuid::new_v4().to_string();
    db::insert_row(&mut **tx, target_entity, &new_id, &header_fields, None).await?;
    for (i, line_fields) in lines.iter().enumerate() {
        db::insert_line(&mut **tx, target_entity, &new_id, i as i64, line_fields).await?;
    }
    let created = crate::api::read_full_row(tx, target_entity, &new_id)
        .await?
        .ok_or_else(|| ApiError::internal("created row vanished"))?;
    db::audit_log(
        tx,
        &target_entity.name,
        &new_id,
        "create",
        username,
        None,
        Some(&created),
    )
    .await?;
    Ok(json!({
        "id": new_id,
        "document": target_entity.name,
        "based_on": source_id,
    }))
}

/// GET /api/reports/batches?product=&warehouse=&days= — the WMS
/// batch list: every `_batches` row (id, item, warehouse, quantity,
/// unit_cost, batch_no, expiry_date, document info), optionally
/// filtered by product / warehouse. With `?days=N`, only batches
/// whose expiry_date falls within N days from today (NULL expiries
/// excluded). Values are bound parameters only, never interpolated.
pub async fn batches_report(
    State(state): State<ApiState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<JsonValue>, ApiError> {
    let mut sql = "SELECT * FROM _batches".to_string();
    let mut clauses: Vec<String> = vec![];
    let mut values: Vec<String> = vec![];
    if let Some(product) = params.get("product") {
        clauses.push(format!("item = ${}", values.len() + 1));
        values.push(product.clone());
    }
    if let Some(warehouse) = params.get("warehouse") {
        clauses.push(format!("warehouse = ${}", values.len() + 1));
        values.push(warehouse.clone());
    }
    if let Some(days) = params.get("days") {
        let days: i64 = days
            .parse()
            .map_err(|_| ApiError::bad_request("?days= must be a number of days"))?;
        if days < 0 {
            return Err(ApiError::bad_request("?days= must not be negative"));
        }
        let cutoff = chrono::Utc::now().date_naive() + chrono::Duration::days(days);
        // Compare the calendar-day prefix: an expiry stored with a time
        // part ("2026-12-31T00:00:00Z") must not fall outside the cutoff
        // day ("2026-12-31" < "2026-12-31T00:00:00Z").
        clauses.push(format!(
            "expiry_date IS NOT NULL AND substr(expiry_date, 1, 10) <= ${}",
            values.len() + 1
        ));
        values.push(cutoff.format("%Y-%m-%d").to_string());
    }
    if !clauses.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&clauses.join(" AND "));
    }
    // FEFO order: soonest expiry first, batches without an expiry last.
    sql.push_str(&format!(
        " ORDER BY expiry_date IS NULL, expiry_date ASC, date ASC, {}",
        crate::db::rowid_expr("ASC")
    ));
    let mut query = sqlx::query(&sql);
    for v in &values {
        query = query.bind(v);
    }
    let rows = query.fetch_all(&state.pool).await?;
    let mut out: Vec<JsonValue> = vec![];
    for row in rows {
        let mut j = db::row_to_json(&row);
        // quantity / unit_cost are stored as exact decimal TEXT —
        // return them as JSON numbers, like the COGS report does.
        if let JsonValue::Object(map) = &mut j {
            for key in ["quantity", "unit_cost"] {
                if let Some(JsonValue::String(text)) = map.get(key).cloned() {
                    if let Ok(dec) = text.parse::<rust_decimal::Decimal>() {
                        map.insert(key.to_string(), db::decimal_json(dec));
                    }
                }
            }
        }
        out.push(j);
    }
    Ok(Json(JsonValue::Array(out)))
}
