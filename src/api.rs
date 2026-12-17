use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use serde_json::{json, Value as JsonValue};
use rust_decimal::Decimal;
use crate::db::AnyPool;

use crate::db;
use crate::error::ApiError;
use crate::metadata::{EntityKind, RegisterType, Schema};
use crate::values::{coerce_fields, coerce_json, validate_enum_fields, DynValue};

#[derive(Clone)]
pub struct ApiState {
    /// Live schema, hot-swappable: the Visual Configurator (v1.0)
    /// rewrites schema.yaml and swaps this without restarting the
    /// server. Handlers snapshot it with `schema_snapshot()` (a cheap
    /// Arc clone) and never hold the lock across an `.await`.
    pub schema: Arc<std::sync::RwLock<Arc<Schema>>>,
    pub pool: AnyPool,
    /// Path of the schema.yaml file (v1.0): the Visual Configurator
    /// saves edits back here before hot-reloading.
    pub schema_path: String,
    /// Directory holding the posting scripts ({doc}.rhai) — next to schema.yaml.
    pub scripts_dir: std::path::PathBuf,
    /// Server-side sessions (step 7.3): token -> user.
    pub sessions: crate::auth::Sessions,
    /// SQLite file path (from DATABASE_URL), for the backup job.
    pub database_path: String,
    /// HTTP client for the outbox worker (step 8.4): POSTs webhook
    /// events. 10 s timeout per delivery attempt.
    pub http: reqwest::Client,
    /// WASM plugins (step 9.5): loaded from plugins/ next to schema.yaml.
    pub plugins: std::sync::Arc<crate::plugins::PluginSet>,
}

impl ApiState {
    /// Snapshot the current schema (cheap Arc clone under a read lock).
    /// Hot-reload swaps the Arc; in-flight requests keep the old one.
    pub fn schema_snapshot(&self) -> Arc<Schema> {
        self.schema.read().unwrap().clone()
    }

    /// Hot-swap the live schema (Visual Configurator, v1.0). The
    /// caller must have validated the new schema and re-run
    /// `db::init_from_schema` first, so new tables/columns exist.
    pub fn reload_schema(&self, new_schema: Schema) {
        *self.schema.write().unwrap() = Arc::new(new_schema);
    }
}

// ---------------------------------------------------------------------------
// Step 2 — dynamic CRUD: GET /api/{entity}, GET /api/{entity}/{id},
// POST /api/{entity}. No per-entity handlers: everything comes from schema.
// ---------------------------------------------------------------------------

pub async fn list_entities(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path(entity_name): Path<String>,
) -> Result<Json<JsonValue>, ApiError> {
    let schema = state.schema_snapshot();
    let entity = crate::metadata::resolve_entity(&schema, &entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    // v1.0, block 2 (security): row-level security — a role with a
    // row filter on this entity only lists its own rows (an extra
    // WHERE condition, not a post-filter); field-level security —
    // hidden fields are stripped from every row before it leaves.
    let mut rows = match crate::security::apply_row_filter(
        &schema,
        auth.role().unwrap_or(""),
        &entity.name,
        auth.organization(),
    ) {
        Some((column, value)) => list_rows_filtered(&state.pool, &entity, &column, &value).await?,
        None => db::list_rows(&state.pool, &entity).await?,
    };
    for row in &mut rows {
        crate::security::strip_hidden_fields(&schema, auth.role(), &entity.name, row);
    }
    Ok(Json(JsonValue::Array(rows)))
}

/// List rows with one extra WHERE condition (`"column" = value`).
/// The column comes from a schema-validated row filter (see
/// metadata::validate_schema), so it is a trusted identifier and
/// quoting it is safe; the value is always a bound parameter.
async fn list_rows_filtered(
    pool: &AnyPool,
    entity: &crate::metadata::EntityDef,
    column: &str,
    value: &str,
) -> Result<Vec<JsonValue>, ApiError> {
    let sql = format!(
        "SELECT {} FROM {} WHERE \"{}\" = $1",
        db::select_list(&db::entity_columns(entity)),
        entity.table(),
        column
    );
    let rows = sqlx::query(&sql).bind(value).fetch_all(pool).await?;
    Ok(rows.iter().map(db::row_to_json).collect())
}

pub async fn get_entity(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path((entity_name, id)): Path<(String, String)>,
) -> Result<Json<JsonValue>, ApiError> {
    let schema = state.schema_snapshot();
    let entity = crate::metadata::resolve_entity(&schema, &entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    let mut row = db::get_row(&state.pool, &entity, &id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("{} '{}' not found", entity.name, id)))?;
    // v1.0, block 2 (security): the row filter applies to get-by-id
    // too — a user who guesses an id outside their organization gets
    // the same 404 as a missing row (no existence leak). The filter
    // value is the user's organization; NULL never matches.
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
                "{} '{}' not found",
                entity.name, id
            )));
        }
    }
    // Hidden fields are stripped from the row.
    crate::security::strip_hidden_fields(&schema, auth.role(), &entity.name, &mut row);
    if entity.kind == EntityKind::Document {
        let lines = db::get_lines(&state.pool, &entity, &id).await?;
        if let JsonValue::Object(map) = &mut row {
            map.insert("lines".to_string(), JsonValue::Array(lines));
        }
    }
    Ok(Json(row))
}

/// POST /api/{entity} — create a row from a JSON object.
/// Body: { field: value, ... } plus optional "id" and, for documents,
/// optional "date" and "lines": [ { line-field: value, ... } ].
/// Information registers also accept direct writes (optional "date"
/// is the record's period; default now). Accumulation registers are
/// still written only by document posting.
/// The row, its lines and the audit entry (step 8.3) are written in
/// ONE transaction: a failed line never leaves a bare header behind.
pub async fn create_entity(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path(entity_name): Path<String>,
    Json(body): Json<JsonValue>,
) -> Result<(StatusCode, Json<JsonValue>), ApiError> {
    let entity = crate::metadata::resolve_entity(&state.schema_snapshot(), &entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    let obj = body
        .as_object()
        .ok_or_else(|| ApiError::bad_request("body must be a JSON object"))?;
    // BUG-07: a filtered role may only create rows in its own org.
    if let Some((field, expected)) = write_row_filter(&state.schema_snapshot(), &auth, &entity) {
        check_write_scope(&entity, &field, &expected, obj.get(&field).and_then(|v| v.as_str()))?;
    }
    let username = auth.username().map(|s| s.to_string());
    let mut tx = state.pool.begin().await?;
    let result = create_in_tx(&state, &mut tx, &entity, obj, username.as_deref()).await;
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

/// BUG-07: the row filter that applies to a WRITE by this user, if any.
/// The schema's `row_filters` were read-only until now; a restricted
/// role must not be able to create or edit a row in another branch.
pub(crate) fn write_row_filter(
    schema: &Schema,
    auth: &crate::auth::Auth,
    entity: &crate::metadata::EntityDef,
) -> Option<(String, String)> {
    write_row_filter_for(schema, auth.role(), auth.organization(), entity)
}

/// Same check as [`write_row_filter`] for callers that already hold the
/// role and organization (the HTML form handlers).
pub(crate) fn write_row_filter_for(
    schema: &Schema,
    role: Option<&str>,
    org: Option<&str>,
    entity: &crate::metadata::EntityDef,
) -> Option<(String, String)> {
    let role = role?;
    crate::security::apply_row_filter(schema, role, &entity.name, org)
}

/// Compare a value being written against the role's row filter.
/// `None` (field missing) is rejected too — fail closed on writes.
pub(crate) fn check_write_scope(
    entity: &crate::metadata::EntityDef,
    field: &str,
    expected: &str,
    value: Option<&str>,
) -> Result<(), ApiError> {
    if value == Some(expected) {
        Ok(())
    } else {
        Err(ApiError::forbidden(format!(
            "{}: you may only write rows in your own organization ({})",
            entity.name, expected
        )))
    }
}

/// BUG-07: check a write against an EXISTING row (post/unpost/add-line
/// paths have no org field in their body, so the stored header value
/// is the one that matters).
pub(crate) async fn check_write_scope_for_id(
    state: &ApiState,
    auth: &crate::auth::Auth,
    entity: &crate::metadata::EntityDef,
    id: &str,
) -> Result<(), ApiError> {
    if let Some((field, expected)) = write_row_filter(state, auth, entity) {
        let value = db::get_row(&state.pool, entity, id).await?.and_then(|row| {
            row.get(&field)
                .and_then(|v| v.as_str())
                .map(str::to_string)
        });
        check_write_scope(entity, &field, &expected, value.as_deref())?;
    }
    Ok(())
}

/// BUG-10: validate Uzbekistan requisites (MXIK/IKPU 17 digits,
/// TIN/STIR 9 or PINFL 14, bank MFO 5) on every create/update body.
/// Unknown fields and empty values are left to the schema's own rules.
pub(crate) fn validate_uz_requisites(obj: &serde_json::Map<String, JsonValue>) -> Result<(), ApiError> {
    for (field, value) in obj {
        let text = match value {
            JsonValue::String(s) => s.as_str(),
            JsonValue::Number(n) => {
                // A JSON number is still checked as digits, e.g. 123456789.
                let s = n.to_string();
                crate::uz_tax::validate_requisite(field, &s).map_err(ApiError::bad_request)?;
                continue;
            }
            _ => continue,
        };
        crate::uz_tax::validate_requisite(field, text).map_err(ApiError::bad_request)?;
    }
    Ok(())
}

/// BUG-01 / BUG-02 / BUG-14: validate a document's tabular section
/// before it is stored (create, propose, approve) or edited: a
/// document whose schema declares lines must carry at least one, and
/// every line must have a positive `quantity` (when the line schema
/// has a `quantity` field) and a non-negative `price` (when it has a
/// `price` field). Returns 400 Bad Request — never stores a document
/// that cannot be posted.
pub(crate) fn validate_document_lines(
    entity: &crate::metadata::EntityDef,
    lines: &[Vec<(String, DynValue)>],
) -> Result<(), ApiError> {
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
            let qty = line
                .iter()
                .find(|(name, _)| name == "quantity")
                .map(|(_, value)| value);
            let positive = match qty {
                Some(DynValue::Dec(d)) => *d > Decimal::ZERO,
                Some(DynValue::Int(n)) => *n > 0,
                _ => false,
            };
            if !positive {
                return Err(ApiError::bad_request(format!(
                    "lines[{}]: quantity must be greater than 0",
                    i
                )));
            }
        }
        if has_price {
            if let Some((_, value)) = line.iter().find(|(name, _)| name == "price") {
                let negative = match value {
                    DynValue::Dec(d) => *d < Decimal::ZERO,
                    DynValue::Int(n) => *n < 0,
                    _ => false,
                };
                if negative {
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

/// The shared insert path for a create (v1.0, block 3): the AI
/// Approval Queue's approve step calls this directly, so an approved
/// proposal is inserted by exactly the same code as an API create
/// (same coerce + enum validation, same lines, same audit row).
pub(crate) async fn create_in_tx(
    state: &ApiState,
    tx: &mut db::Tx<'_>,
    entity: &crate::metadata::EntityDef,
    obj: &serde_json::Map<String, JsonValue>,
    username: Option<&str>,
) -> Result<JsonValue, ApiError> {
    validate_uz_requisites(obj)?;
    if entity.kind == EntityKind::Register {
        if entity.register_type != RegisterType::Information {
            return Err(ApiError::bad_request(
                "registers are written by document posting, not by hand",
            ));
        }
        let fields = coerce_fields(&entity.fields, obj, &["id", "date"])
            .map_err(ApiError::bad_request)?;
        validate_enum_fields(&state.schema_snapshot(), &entity.fields, &fields)
            .map_err(ApiError::bad_request)?;
        let id = obj
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let date = obj
            .get("date")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        db::insert_register_row(
            &mut **tx,
            entity,
            &id,
            &fields,
            None,
            date.as_deref(),
        )
        .await?;
        let created = db::get_row(&mut **tx, entity, &id)
            .await?
            .ok_or_else(|| ApiError::internal("created row vanished"))?;
        db::audit_log(tx, &entity.name, &id, "create", username, None, Some(&created))
            .await?;
        return Ok(created);
    }

    // Coerce header fields by schema type; reject unknown keys.
    let fields = coerce_fields(&entity.fields, obj, &["id", "lines", "date"])
        .map_err(ApiError::bad_request)?;
    validate_enum_fields(&state.schema_snapshot(), &entity.fields, &fields)
        .map_err(ApiError::bad_request)?;
    let mut date: Option<String> = None;
    if entity.kind == EntityKind::Document {
        date = obj
            .get("date")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
    }
    let id = obj
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

    // Coerce document lines (if any).
    let mut lines: Vec<Vec<(String, DynValue)>> = vec![];
    if let Some(JsonValue::Array(arr)) = obj.get("lines") {
        if entity.kind != EntityKind::Document {
            return Err(ApiError::bad_request("only documents have lines"));
        }
        for (i, item) in arr.iter().enumerate() {
            let line_obj = item
                .as_object()
                .ok_or_else(|| ApiError::bad_request(format!("lines[{}] must be an object", i)))?;
            let line_fields = coerce_fields(&entity.lines, line_obj, &[])
                .map_err(|e| ApiError::bad_request(format!("lines[{}]: {}", i, e)))?;
            validate_enum_fields(&state.schema_snapshot(), &entity.lines, &line_fields)
                .map_err(|e| ApiError::bad_request(format!("lines[{}]: {}", i, e)))?;
            lines.push(line_fields);
        }
    }
    // BUG-01 / BUG-02 / BUG-14: reject an empty or non-positive
    // document before anything is inserted. Propose and approve run
    // through this same function, so they inherit the check.
    validate_document_lines(entity, &lines)?;

    db::insert_row(&mut **tx, entity, &id, &fields, date.as_deref()).await?;
    for (i, line_fields) in lines.iter().enumerate() {
        db::insert_line(&mut **tx, entity, &id, i as i64, line_fields).await?;
    }
    let created = read_full_row(tx, entity, &id)
        .await?
        .ok_or_else(|| ApiError::internal("created row vanished"))?;
    db::audit_log(tx, &entity.name, &id, "create", username, None, Some(&created)).await?;
    Ok(created)
}

/// Read a row the way GET /api/{entity}/{id} returns it: the header
/// plus its lines for documents. Used inside transactions, so the
/// audit trail sees exactly what was written. None when the row does
/// not exist. Shared with the UI form handlers (same audit trail).
pub(crate) async fn read_full_row(
    tx: &mut db::Tx<'_>,
    entity: &crate::metadata::EntityDef,
    id: &str,
) -> Result<Option<JsonValue>, ApiError> {
    let Some(mut row) = db::get_row(&mut **tx, entity, id).await? else {
        return Ok(None);
    };
    if entity.kind == EntityKind::Document {
        let lines = db::get_lines(&mut **tx, entity, id).await?;
        if let JsonValue::Object(map) = &mut row {
            map.insert("lines".to_string(), JsonValue::Array(lines));
        }
    }
    Ok(Some(row))
}

// ---------------------------------------------------------------------------
// Step 8.3 — optimistic concurrency (PUT) + delete + the audit trail.
// ---------------------------------------------------------------------------

/// PUT /api/{entity}/{id} — update a catalog row or a document header.
/// Only the fields present in the body change; `_version` is required
/// and must match the row's current version, or the request fails with
/// 409 Conflict (someone else changed the row first). A successful
/// update bumps `_version` by 1. Posted documents cannot be edited
/// (unpost them first). A `lines` array replaces the whole tabular
/// section. Registers are not updated by hand.
pub async fn update_entity(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path((entity_name, id)): Path<(String, String)>,
    Json(body): Json<JsonValue>,
) -> Result<Json<JsonValue>, ApiError> {
    let entity = crate::metadata::resolve_entity(&state.schema_snapshot(), &entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    if entity.kind == EntityKind::Register {
        return Err(ApiError::bad_request(
            "registers are written by document posting, not by hand",
        ));
    }
    let obj = body
        .as_object()
        .ok_or_else(|| ApiError::bad_request("body must be a JSON object"))?;
    validate_uz_requisites(obj)?;
    // BUG-07: for an update with no explicit org in the body, the
    // existing row's org is checked — otherwise a cashier could edit a
    // Branch-2 document by sending only the fields they want to change.
    if let Some((field, expected)) = write_row_filter(&state.schema_snapshot(), &auth, &entity) {
        let value = match obj.get(&field).and_then(|v| v.as_str()) {
            Some(v) => Some(v.to_string()),
            None => db::get_row(&state.pool, &entity, &id)
                .await?
                .and_then(|row| {
                    row.get(&field)
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                }),
        };
        check_write_scope(&entity, &field, &expected, value.as_deref())?;
    }
    if obj.contains_key("posted") {
        return Err(ApiError::bad_request(
            "use /post or /unpost to change the posted state",
        ));
    }
    let expected_version = obj
        .get("_version")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| {
            ApiError::bad_request("missing _version: read the row first (optimistic concurrency)")
        })?;
    if entity.kind == EntityKind::Catalog && obj.contains_key("date") {
        return Err(ApiError::bad_request("only documents have a date"));
    }
    // Partial update: only the fields present in the body change.
    // (A full-replacement PUT would wipe every field the client did
    // not send — a partial body must never do that.)
    let mut fields: Vec<(String, DynValue)> = vec![];
    for field in &entity.fields {
        if let Some(v) = obj.get(&field.name) {
            let value = coerce_json(field.field_type, v)
                .map_err(|e| ApiError::bad_request(format!("field '{}': {}", field.name, e)))?;
            fields.push((field.name.clone(), value));
        }
    }
    for key in obj.keys() {
        if ["id", "_version", "lines", "date"].contains(&key.as_str()) {
            continue;
        }
        if !entity.fields.iter().any(|f| &f.name == key) {
            return Err(ApiError::bad_request(format!("unknown field '{}'", key)));
        }
    }
    validate_enum_fields(&state.schema_snapshot(), &entity.fields, &fields)
        .map_err(ApiError::bad_request)?;
    // A `lines` array replaces the whole tabular section.
    let mut new_lines: Option<Vec<Vec<(String, DynValue)>>> = None;
    if let Some(JsonValue::Array(arr)) = obj.get("lines") {
        if entity.kind != EntityKind::Document {
            return Err(ApiError::bad_request("only documents have lines"));
        }
        let mut lines: Vec<Vec<(String, DynValue)>> = vec![];
        for (i, item) in arr.iter().enumerate() {
            let line_obj = item
                .as_object()
                .ok_or_else(|| ApiError::bad_request(format!("lines[{}] must be an object", i)))?;
            let line_fields = coerce_fields(&entity.lines, line_obj, &[])
                .map_err(|e| ApiError::bad_request(format!("lines[{}]: {}", i, e)))?;
            validate_enum_fields(&state.schema_snapshot(), &entity.lines, &line_fields)
                .map_err(|e| ApiError::bad_request(format!("lines[{}]: {}", i, e)))?;
            lines.push(line_fields);
        }
        new_lines = Some(lines);
    }
    let date_update: Option<String> = if entity.kind == EntityKind::Document {
        obj.get("date").and_then(|v| v.as_str()).map(|s| s.to_string())
    } else {
        None
    };

    let username = auth.username().map(|s| s.to_string());
    let mut tx = state.pool.begin().await?;
    let result = update_in_tx(
        &mut tx,
        &entity,
        &id,
        fields,
        date_update,
        new_lines,
        expected_version,
        username.as_deref(),
    )
    .await;
    match result {
        Ok(updated) => {
            tx.commit().await?;
            Ok(Json(updated))
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

async fn update_in_tx(
    tx: &mut db::Tx<'_>,
    entity: &crate::metadata::EntityDef,
    id: &str,
    mut fields: Vec<(String, DynValue)>,
    date_update: Option<String>,
    new_lines: Option<Vec<Vec<(String, DynValue)>>>,
    expected_version: i64,
    username: Option<&str>,
) -> Result<JsonValue, ApiError> {
    let old = read_full_row(tx, entity, id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("{} '{}' not found", entity.name, id)))?;
    if entity.kind == EntityKind::Document
        && old.get("posted").and_then(|v| v.as_i64()).unwrap_or(0) != 0
    {
        return Err(ApiError::bad_request(
            "cannot edit a posted document — unpost it first",
        ));
    }
    if let Some(d) = date_update {
        fields.push(("date".to_string(), DynValue::Text(d)));
    }
    // BUG-01: an edit that replaces the lines with an empty or
    // non-positive set is rejected before anything changes.
    if let Some(lines) = &new_lines {
        validate_document_lines(entity, lines)?;
    }
    let updated = db::update_row(&mut **tx, entity, id, &fields, expected_version).await?;
    if !updated {
        return Err(ApiError::conflict(format!(
            "{} '{}' was changed by someone else (expected _version {}, read it again)",
            entity.name, id, expected_version
        )));
    }
    if let Some(lines) = new_lines {
        sqlx::query(&format!(
            "DELETE FROM {} WHERE parent_id = $1",
            entity.lines_table()
        ))
        .bind(id)
        .execute(&mut **tx)
        .await?;
        for (i, line_fields) in lines.iter().enumerate() {
            db::insert_line(&mut **tx, entity, id, i as i64, line_fields).await?;
        }
    }
    let new = read_full_row(tx, entity, id)
        .await?
        .ok_or_else(|| ApiError::internal("updated row vanished"))?;
    db::audit_log(tx, &entity.name, id, "update", username, Some(&old), Some(&new)).await?;
    Ok(new)
}

/// DELETE /api/{entity}/{id} — delete a catalog row or a draft
/// document (posted documents cannot be deleted — unpost them first).
/// A document's lines go with it. Registers are not deleted by hand.
pub async fn delete_entity(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path((entity_name, id)): Path<(String, String)>,
) -> Result<Json<JsonValue>, ApiError> {
    let entity = crate::metadata::resolve_entity(&state.schema_snapshot(), &entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    if entity.kind == EntityKind::Register {
        return Err(ApiError::bad_request(
            "registers are written by document posting, not by hand",
        ));
    }
    let username = auth.username().map(|s| s.to_string());
    let mut tx = state.pool.begin().await?;
    let result = delete_in_tx(&state, &mut tx, &entity, &id, username.as_deref()).await;
    match result {
        Ok(()) => {
            tx.commit().await?;
            Ok(Json(json!({ "deleted": true, "id": id })))
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

async fn delete_in_tx(
    _state: &ApiState,
    tx: &mut db::Tx<'_>,
    entity: &crate::metadata::EntityDef,
    id: &str,
    username: Option<&str>,
) -> Result<(), ApiError> {
    let old = read_full_row(tx, entity, id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("{} '{}' not found", entity.name, id)))?;
    if entity.kind == EntityKind::Document
        && old.get("posted").and_then(|v| v.as_i64()).unwrap_or(0) != 0
    {
        return Err(ApiError::bad_request(
            "cannot delete a posted document — unpost it first",
        ));
    }
    if entity.kind == EntityKind::Document {
        sqlx::query(&format!(
            "DELETE FROM {} WHERE parent_id = $1",
            entity.lines_table()
        ))
        .bind(id)
        .execute(&mut **tx)
        .await?;
    }
    sqlx::query(&format!("DELETE FROM {} WHERE id = $1", entity.table()))
        .bind(id)
        .execute(&mut **tx)
        .await?;
    db::audit_log(tx, &entity.name, id, "delete", username, Some(&old), None).await?;
    Ok(())
}

/// GET /api/audit/{entity}/{id} — the audit trail of one row, newest
/// first (step 8.3). Each entry has action, username, time and the
/// JSON diff (old_value vs new_value).
pub async fn get_audit(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path((entity_name, id)): Path<(String, String)>,
) -> Result<Json<JsonValue>, ApiError> {
    let schema = state.schema_snapshot();
    let entity = crate::metadata::resolve_entity(&schema, &entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    let mut entries = db::audit_entries(&state.pool, &entity.name, &id).await?;
    // BUG-04: the audit trail used to be reachable with only `read`
    // on the target entity and leaked the full old/new payload. The
    // route now needs `audit:read` (auth.rs), and the same row/field
    // filters as a normal read are applied to every diff inside it.
    if let Some((field, expected)) = crate::security::apply_row_filter(
        &schema,
        auth.role().unwrap_or(""),
        &entity.name,
        auth.organization(),
    ) {
        entries.retain(|entry| {
            ["old_value", "new_value"].iter().any(|key| {
                entry
                    .get(*key)
                    .and_then(|value| value.get(&field))
                    .and_then(|v| v.as_str())
                    == Some(expected.as_str())
            })
        });
    }
    for entry in &mut entries {
        for key in ["old_value", "new_value"] {
            if let Some(value) = entry.get_mut(key) {
                crate::security::strip_hidden_fields(&schema, auth.role(), &entity.name, value);
            }
        }
    }
    Ok(Json(json!(entries)))
}

// ---------------------------------------------------------------------------
// BUG-05 — ESF (e-invoice) export.
// ---------------------------------------------------------------------------

/// GET /api/sales_invoice/{id}/esf.json — Faktura.uz-style JSON.
pub async fn esf_json_document(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path(id): Path<String>,
) -> Result<Json<JsonValue>, ApiError> {
    let doc = crate::esf::resolve_sales_invoice(&state, &auth, &id).await?;
    let value = crate::esf::esf_json_value(&doc).map_err(ApiError::bad_request)?;
    Ok(Json(value))
}

/// GET /api/sales_invoice/{id}/esf.xml — soliq.uz-style XML.
pub async fn esf_xml_document(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let doc = crate::esf::resolve_sales_invoice(&state, &auth, &id).await?;
    let xml = crate::esf::soliq_xml(&doc).map_err(ApiError::bad_request)?;
    Ok((
        [(
            axum::http::header::CONTENT_TYPE,
            "application/xml; charset=utf-8",
        )],
        xml,
    ))
}

// ---------------------------------------------------------------------------
// Step 3 — posting + reports.
// ---------------------------------------------------------------------------

/// POST /api/documents/{doc_name}/{id}/post
pub async fn post_document(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path((doc_name, id)): Path<(String, String)>,
) -> Result<Json<JsonValue>, ApiError> {
    let schema = state.schema_snapshot();
    let entity = crate::metadata::resolve_entity(&schema, &doc_name)
        .ok_or_else(|| ApiError::not_found(format!("document '{}' not found", doc_name)))?;
    check_write_scope_for_id(&state, &auth, &entity, &id).await?;
    let summary = crate::posting::post_document(
        &state.pool,
        &state.schema_snapshot(),
        &state.scripts_dir,
        &state.plugins,
        &doc_name,
        &id,
    )
    .await?;
    Ok(Json(summary))
}

/// POST /api/documents/{doc_name}/{id}/unpost
pub async fn unpost_document(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path((doc_name, id)): Path<(String, String)>,
) -> Result<Json<JsonValue>, ApiError> {
    let schema = state.schema_snapshot();
    let entity = crate::metadata::resolve_entity(&schema, &doc_name)
        .ok_or_else(|| ApiError::not_found(format!("document '{}' not found", doc_name)))?;
    check_write_scope_for_id(&state, &auth, &entity, &id).await?;
    let summary =
        crate::posting::unpost_document(&state.pool, &state.schema_snapshot(), &doc_name, &id).await?;
    Ok(Json(summary))
}

/// GET /api/reports/stock — current balances: SUM(quantity) by product+warehouse.
/// Step 9.2: `?as_of=<ISO8601>` shows the balance as of that moment.
pub async fn stock_report(
    State(state): State<ApiState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<JsonValue>, ApiError> {
    let as_of = crate::system::parse_as_of(params.get("as_of").map(|s| s.as_str()))?;
    let rows = db::stock_report(&state.pool, &state.schema_snapshot(), as_of.as_deref()).await?;
    Ok(Json(json!(rows)))
}

/// GET /api/reports/trial-balance — per-account debit, credit and
/// balance from the general ledger (step 8.2). The balances sum to
/// zero. 400 when the schema has no accounting register.
/// Step 9.2: `?as_of=<ISO8601>` shows the trial balance as of then.
pub async fn trial_balance(
    State(state): State<ApiState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<JsonValue>, ApiError> {
    let as_of = crate::system::parse_as_of(params.get("as_of").map(|s| s.as_str()))?;
    let rows = db::trial_balance(&state.pool, &state.schema_snapshot(), as_of.as_deref()).await?;
    Ok(Json(rows))
}

/// GET /api/reports/cogs — FIFO costing (step 9.1): every recorded
/// sale with its revenue, cost of goods sold and profit, plus totals.
pub async fn cogs_report(State(state): State<ApiState>) -> Result<Json<JsonValue>, ApiError> {
    let report = crate::fifo::cogs_report(&state.pool).await?;
    Ok(Json(report))
}

/// GET /api/reports/custom/{name} — a declarative report (step 9.4).
/// The SQL is generated from the report definition in schema.yaml;
/// 404 when the schema declares no report with this name.
pub async fn custom_report(
    State(state): State<ApiState>,
    Path(name): Path<String>,
) -> Result<Json<JsonValue>, ApiError> {
    let schema = state.schema_snapshot();
    let report = crate::metadata::find_report(&schema, &name)
        .ok_or_else(|| ApiError::not_found(format!("report '{}' not found", name)))?;
    let result = db::custom_report(&state.pool, &schema, report).await?;
    Ok(Json(result))
}

// ---------------------------------------------------------------------------
// Step 9.2 — chronological re-posting (time travel).
// ---------------------------------------------------------------------------

/// POST /api/system/repost-from?date=<timestamp> — recompute every
/// posted document dated at or after `date`, oldest first (each one
/// unposted and posted again). `date` is required.
pub async fn repost_from(
    State(state): State<ApiState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<JsonValue>, ApiError> {
    let from = params
        .get("date")
        .ok_or_else(|| ApiError::bad_request("missing ?date= (an ISO8601 timestamp)"))?;
    let from = crate::system::parse_as_of(Some(from))?.unwrap_or_default();
    let summary = crate::system::repost_from(
        &state.pool,
        &state.schema_snapshot(),
        &state.scripts_dir,
        &state.plugins,
        &from,
    )
    .await?;
    Ok(Json(summary))
}

/// GET /api/system/verify-integrity — check the hash-chained ledger
/// (step 9.3): every audit and ledger row, recomputed and compared.
pub async fn verify_integrity(
    State(state): State<ApiState>,
) -> Result<Json<JsonValue>, ApiError> {
    let report = crate::system::verify_integrity(&state.pool, &state.schema_snapshot()).await?;
    Ok(Json(report))
}

// ---------------------------------------------------------------------------
// Step 8.4 — the transactional outbox.
// ---------------------------------------------------------------------------

/// GET /api/outbox — the outbox rows, newest first (step 8.4).
pub async fn list_outbox(State(state): State<ApiState>) -> Result<Json<JsonValue>, ApiError> {
    let rows = crate::outbox::list_outbox(&state, 50).await?;
    Ok(Json(crate::outbox::outbox_json(rows)))
}

/// POST /api/outbox/deliver — run one delivery pass right now and
/// report what happened (step 8.4).
pub async fn deliver_outbox_now(
    State(state): State<ApiState>,
) -> Result<Json<JsonValue>, ApiError> {
    let (delivered, failed, pending) = crate::outbox::deliver_pending(&state).await;
    Ok(Json(json!({
        "delivered": delivered,
        "failed": failed,
        "pending": pending,
    })))
}

/// GET /api/registers/{name}/latest?{dimension}={value}... — the newest
/// record of an information register for the given dimension values
/// (step 7.2). Newest `date` wins; 404 when nothing matches.
pub async fn latest_register_row(
    State(state): State<ApiState>,
    Path(name): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<JsonValue>, ApiError> {
    let schema = state.schema_snapshot();
    let register = crate::metadata::resolve_register(&schema, &name)
        .ok_or_else(|| ApiError::not_found(format!("register '{}' not found", name)))?;
    if register.register_type != RegisterType::Information {
        return Err(ApiError::bad_request(format!(
            "register '{}' is not an information register",
            name
        )));
    }
    let row = db::latest_info_row(&state.pool, register, &params)
        .await?
        .ok_or_else(|| {
            ApiError::not_found(format!(
                "no records in register '{}' for this filter",
                name
            ))
        })?;
    Ok(Json(row))
}

// ---------------------------------------------------------------------------
// Step 7.4 — scheduled jobs.
// ---------------------------------------------------------------------------

/// GET /api/jobs — every job in the schema with its latest run (or null).
pub async fn list_jobs(State(state): State<ApiState>) -> Result<Json<JsonValue>, ApiError> {
    let jobs = crate::jobs::list_jobs(&state).await?;
    Ok(Json(json!(jobs)))
}

/// POST /api/jobs/{name}/run — run one job right now and return its
/// run record. The job's own outcome is in `status` (ok/error);
/// the HTTP status is 200 whenever the run was recorded.
pub async fn run_job_now(
    State(state): State<ApiState>,
    Path(name): Path<String>,
) -> Result<Json<JsonValue>, ApiError> {
    let job = state
        .schema_snapshot()
        .jobs
        .iter()
        .find(|j| j.name.eq_ignore_ascii_case(&name))
        .ok_or_else(|| ApiError::not_found(format!("job '{}' not found", name)))?
        .clone();
    let (status, output) = crate::jobs::run_job(&state, &job).await;
    let last = crate::jobs::recent_runs(&state, 1)
        .await?
        .into_iter()
        .next();
    Ok(Json(json!({
        "job": job.name,
        "status": status,
        "output": output,
        "run": last,
    })))
}

// ---------------------------------------------------------------------------
// Step 10.3 — CSV exports. Every table and report has an Export CSV
// button in the UI; these endpoints serve the files. Values are
// CSV-escaped (quote when the field holds , " or a newline).
// ---------------------------------------------------------------------------

fn csv_escape(value: &str) -> String {
    // CSV formula injection guard: a cell that starts with = + - @ (or a
    // tab / carriage return) is executed as a formula by Excel / Calc
    // when the export is opened. Prefix it with a single quote so the
    // cell is text. Numbers are not strings here (csv_cell only calls
    // this for JsonValue::String), so negative numbers stay intact.
    let needs_guard = value
        .chars()
        .next()
        .map(|c| matches!(c, '=' | '+' | '-' | '@' | '\t' | '\r'))
        .unwrap_or(false);
    let guarded = if needs_guard {
        format!("'{}", value)
    } else {
        value.to_string()
    };
    if guarded.contains(',') || guarded.contains('"') || guarded.contains('\n') || guarded.contains('\r') {
        format!("\"{}\"", guarded.replace('"', "\"\""))
    } else {
        guarded
    }
}

fn csv_cell(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => String::new(),
        JsonValue::String(s) => csv_escape(s),
        other => other.to_string(),
    }
}

fn csv_response(
    filename: String,
    header: &[String],
    rows: &[Vec<String>],
) -> axum::response::Response {
    let mut body = String::new();
    body.push_str(
        &header
            .iter()
            .map(|h| csv_escape(h))
            .collect::<Vec<_>>()
            .join(","),
    );
    body.push('\n');
    for row in rows {
        body.push_str(
            &row.iter()
                .map(|c| csv_escape(c))
                .collect::<Vec<_>>()
                .join(","),
        );
        body.push('\n');
    }
    (
        StatusCode::OK,
        [
            (axum::http::header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                axum::http::header::CONTENT_DISPOSITION,
                &*format!("attachment; filename=\"{}\"", filename),
            ),
        ],
        body,
    )
        .into_response()
}

/// GET /api/{entity}/export.csv — all rows of one entity. Documents are
/// flattened: one CSV row per line, header fields repeated.
/// v1.0, block 2 (security, coordinator integration): the same row
/// filter and field strip as the JSON list apply here — hidden columns
/// are dropped from the header, not just emptied.
pub async fn export_entity_csv(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path(entity_name): Path<String>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    let schema = state.schema_snapshot();
    let entity = crate::metadata::resolve_entity(&schema, &entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    let mut rows = match crate::security::apply_row_filter(
        &schema,
        auth.role().unwrap_or(""),
        &entity.name,
        auth.organization(),
    ) {
        Some((column, value)) => list_rows_filtered(&state.pool, &entity, &column, &value).await?,
        None => db::list_rows(&state.pool, &entity).await?,
    };
    for row in &mut rows {
        crate::security::strip_hidden_fields(&schema, auth.role(), &entity.name, row);
    }
    let hidden = crate::security::hidden_fields_for(&schema, auth.role(), &entity.name);
    let mut header: Vec<String> = vec!["id".to_string()];
    if entity.kind == EntityKind::Document {
        header.push("date".to_string());
        header.push("posted".to_string());
    }
    if entity.kind == EntityKind::Register {
        header.push("document_id".to_string());
        header.push("date".to_string());
    }
    for f in &entity.fields {
        if !hidden.contains(&f.name) {
            header.push(f.name.clone());
        }
    }
    let mut line_header: Vec<String> = vec![];
    if entity.kind == EntityKind::Document {
        line_header.push("line_no".to_string());
        for f in &entity.lines {
            line_header.push(f.name.clone());
        }
    }
    let full_header: Vec<String> = header
        .iter()
        .chain(line_header.iter())
        .cloned()
        .collect();
    let mut out: Vec<Vec<String>> = vec![];
    for row in &rows {
        let base: Vec<String> = header
            .iter()
            .map(|c| csv_cell(row.get(c).unwrap_or(&JsonValue::Null)))
            .collect();
        if entity.kind == EntityKind::Document {
            let id = row.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let lines = db::get_lines(&state.pool, &entity, id).await?;
            if lines.is_empty() {
                let mut r = base.clone();
                r.extend(std::iter::repeat_n(String::new(), line_header.len()));
                out.push(r);
            } else {
                for line in &lines {
                    let mut r = base.clone();
                    for c in &line_header {
                        r.push(csv_cell(line.get(c).unwrap_or(&JsonValue::Null)));
                    }
                    out.push(r);
                }
            }
        } else {
            out.push(base);
        }
    }
    Ok(csv_response(
        format!("{}.csv", entity.name),
        &full_header,
        &out,
    )
    .into_response())
}

/// GET /api/reports/stock/export.csv
pub async fn export_stock_csv(
    State(state): State<ApiState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    let rows = db::stock_report(&state.pool, &state.schema_snapshot(), params.get("as_of").map(|s| s.as_str())).await?;
    let header = vec![
        "product".to_string(),
        "warehouse".to_string(),
        "balance".to_string(),
    ];
    let out: Vec<Vec<String>> = rows
        .iter()
        .map(|r| {
            vec![
                r.get("product_name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                r.get("warehouse_name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                r.get("balance").map(|v| v.to_string()).unwrap_or_default(),
            ]
        })
        .collect();
    Ok(csv_response("stock.csv".to_string(), &header, &out).into_response())
}

/// GET /api/reports/trial-balance/export.csv
pub async fn export_trial_balance_csv(
    State(state): State<ApiState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    let report = db::trial_balance(&state.pool, &state.schema_snapshot(), params.get("as_of").map(|s| s.as_str())).await?;
    let accounts = report
        .get("accounts")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let header = vec![
        "account".to_string(),
        "name".to_string(),
        "debit".to_string(),
        "credit".to_string(),
        "balance".to_string(),
    ];
    let mut out: Vec<Vec<String>> = accounts
        .iter()
        .map(|r| {
            vec![
                r.get("account").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                r.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                r.get("debit").map(|v| v.to_string()).unwrap_or_default(),
                r.get("credit").map(|v| v.to_string()).unwrap_or_default(),
                r.get("balance").map(|v| v.to_string()).unwrap_or_default(),
            ]
        })
        .collect();
    out.push(vec![
        "Total".to_string(),
        String::new(),
        report.get("total_debit").map(|v| v.to_string()).unwrap_or_default(),
        report.get("total_credit").map(|v| v.to_string()).unwrap_or_default(),
        report.get("total_balance").map(|v| v.to_string()).unwrap_or_default(),
    ]);
    Ok(csv_response("trial-balance.csv".to_string(), &header, &out).into_response())
}

/// GET /api/reports/cogs/export.csv
pub async fn export_cogs_csv(
    State(state): State<ApiState>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    let report = crate::fifo::cogs_report(&state.pool).await?;
    let rows = report
        .get("rows")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let header = vec![
        "document_type".to_string(),
        "document_id".to_string(),
        "item".to_string(),
        "warehouse".to_string(),
        "quantity".to_string(),
        "revenue".to_string(),
        "cogs".to_string(),
        "profit".to_string(),
    ];
    let mut out: Vec<Vec<String>> = rows
        .iter()
        .map(|r| {
            header
                .iter()
                .map(|c| r.get(c).map(|v| v.to_string()).unwrap_or_default())
                .collect()
        })
        .collect();
    out.push(vec![
        "Total".to_string(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        report.get("total_revenue").map(|v| v.to_string()).unwrap_or_default(),
        report.get("total_cogs").map(|v| v.to_string()).unwrap_or_default(),
        report.get("total_profit").map(|v| v.to_string()).unwrap_or_default(),
    ]);
    Ok(csv_response("cogs.csv".to_string(), &header, &out).into_response())
}

/// GET /api/reports/custom/{name}/export.csv
pub async fn export_custom_report_csv(
    State(state): State<ApiState>,
    Path(name): Path<String>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    let schema = state.schema_snapshot();
    let report_def = crate::metadata::find_report(&schema, &name)
        .ok_or_else(|| ApiError::not_found(format!("report '{}' not found", name)))?;
    let report = db::custom_report(&state.pool, &schema, report_def).await?;
    let columns = report
        .get("columns")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let rows = report
        .get("rows")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let header: Vec<String> = columns
        .iter()
        .map(|c| c.as_str().unwrap_or("").to_string())
        .collect();
    let out: Vec<Vec<String>> = rows
        .iter()
        .map(|r| {
            header
                .iter()
                .map(|c| csv_cell(r.get(c).unwrap_or(&JsonValue::Null)))
                .collect()
        })
        .collect();
    Ok(csv_response(format!("{}.csv", name), &header, &out).into_response())
}
