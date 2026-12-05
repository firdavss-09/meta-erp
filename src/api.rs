use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use serde_json::{json, Value as JsonValue};
use sqlx::SqlitePool;

use crate::db;
use crate::error::ApiError;
use crate::metadata::{EntityKind, RegisterType, Schema};
use crate::values::{coerce_fields, validate_enum_fields, DynValue};

#[derive(Clone)]
pub struct ApiState {
    pub schema: Arc<Schema>,
    pub pool: SqlitePool,
    /// Directory holding the posting scripts ({doc}.rhai) — next to schema.yaml.
    pub scripts_dir: std::path::PathBuf,
    /// Server-side sessions (step 7.3): token -> user.
    pub sessions: crate::auth::Sessions,
    /// SQLite file path (from DATABASE_URL), for the backup job.
    pub database_path: String,
}

// ---------------------------------------------------------------------------
// Step 2 — dynamic CRUD: GET /api/{entity}, GET /api/{entity}/{id},
// POST /api/{entity}. No per-entity handlers: everything comes from schema.
// ---------------------------------------------------------------------------

pub async fn list_entities(
    State(state): State<ApiState>,
    Path(entity_name): Path<String>,
) -> Result<Json<JsonValue>, ApiError> {
    let entity = crate::metadata::resolve_entity(&state.schema, &entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    let rows = db::list_rows(&state.pool, &entity).await?;
    Ok(Json(JsonValue::Array(rows)))
}

pub async fn get_entity(
    State(state): State<ApiState>,
    Path((entity_name, id)): Path<(String, String)>,
) -> Result<Json<JsonValue>, ApiError> {
    let entity = crate::metadata::resolve_entity(&state.schema, &entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    let mut row = db::get_row(&state.pool, &entity, &id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("{} '{}' not found", entity.name, id)))?;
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
pub async fn create_entity(
    State(state): State<ApiState>,
    Path(entity_name): Path<String>,
    Json(body): Json<JsonValue>,
) -> Result<(StatusCode, Json<JsonValue>), ApiError> {
    let entity = crate::metadata::resolve_entity(&state.schema, &entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    let obj = body
        .as_object()
        .ok_or_else(|| ApiError::bad_request("body must be a JSON object"))?;

    if entity.kind == EntityKind::Register {
        if entity.register_type != RegisterType::Information {
            return Err(ApiError::bad_request(
                "registers are written by document posting, not by hand",
            ));
        }
        let fields = coerce_fields(&entity.fields, obj, &["id", "date"])
            .map_err(ApiError::bad_request)?;
        validate_enum_fields(&state.schema, &entity.fields, &fields)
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
            &state.pool,
            &entity,
            &id,
            &fields,
            None,
            date.as_deref(),
        )
        .await?;
        let created = db::get_row(&state.pool, &entity, &id)
            .await?
            .ok_or_else(|| ApiError::internal("created row vanished"))?;
        return Ok((StatusCode::CREATED, Json(created)));
    }

    // Coerce header fields by schema type; reject unknown keys.
    let fields = coerce_fields(&entity.fields, obj, &["id", "lines", "date"])
        .map_err(ApiError::bad_request)?;
    validate_enum_fields(&state.schema, &entity.fields, &fields)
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
            validate_enum_fields(&state.schema, &entity.lines, &line_fields)
                .map_err(|e| ApiError::bad_request(format!("lines[{}]: {}", i, e)))?;
            lines.push(line_fields);
        }
    }

    db::insert_row(&state.pool, &entity, &id, &fields, date.as_deref()).await?;
    for (i, line_fields) in lines.iter().enumerate() {
        db::insert_line(&state.pool, &entity, &id, i as i64, line_fields).await?;
    }
    let created = get_entity(State(state.clone()), Path((entity_name, id))).await?;
    Ok((StatusCode::CREATED, created))
}

// ---------------------------------------------------------------------------
// Step 3 — posting + reports.
// ---------------------------------------------------------------------------

/// POST /api/documents/{doc_name}/{id}/post
pub async fn post_document(
    State(state): State<ApiState>,
    Path((doc_name, id)): Path<(String, String)>,
) -> Result<Json<JsonValue>, ApiError> {
    let summary = crate::posting::post_document(
        &state.pool,
        &state.schema,
        &state.scripts_dir,
        &doc_name,
        &id,
    )
    .await?;
    Ok(Json(summary))
}

/// POST /api/documents/{doc_name}/{id}/unpost
pub async fn unpost_document(
    State(state): State<ApiState>,
    Path((doc_name, id)): Path<(String, String)>,
) -> Result<Json<JsonValue>, ApiError> {
    let summary =
        crate::posting::unpost_document(&state.pool, &state.schema, &doc_name, &id).await?;
    Ok(Json(summary))
}

/// GET /api/reports/stock — current balances: SUM(quantity) by product+warehouse.
pub async fn stock_report(State(state): State<ApiState>) -> Result<Json<JsonValue>, ApiError> {
    let rows = db::stock_report(&state.pool, &state.schema).await?;
    Ok(Json(json!(rows)))
}

/// GET /api/registers/{name}/latest?{dimension}={value}... — the newest
/// record of an information register for the given dimension values
/// (step 7.2). Newest `date` wins; 404 when nothing matches.
pub async fn latest_register_row(
    State(state): State<ApiState>,
    Path(name): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<JsonValue>, ApiError> {
    let register = crate::metadata::resolve_register(&state.schema, &name)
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
        .schema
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
