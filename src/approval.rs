//! AI Approval Queue (v1.0, block 3): an AI client must never write
//! a document straight to the database. Instead it PROPOSES the
//! document here; the proposal is validated exactly like a create
//! (see `propose_document`) but nothing is inserted. A human then
//! approves (the document is created through the same shared insert
//! path the API uses) or rejects it (nothing is ever written).
//!
//! Storage: `_approval_queue`, created lazily with
//! `CREATE TABLE IF NOT EXISTS` on first use — deliberately NOT in
//! `db::init_from_schema` (same pattern as `_report_variants` in
//! report_designer.rs). Columns: id, document (the document type),
//! payload_json (the document JSON the AI proposed), proposed_by
//! (username from auth, NULL in open mode), status
//! (pending / approved / rejected), reason (rejection reason),
//! created_at, decided_at.
//!
//! Routes (wired by the coordinator in main.rs — this module only
//! provides the handlers):
//!   POST /api/documents/{doc}/propose   -> propose_document
//!   GET  /api/approval/queue            -> list_queue
//!   POST /api/approval/{id}/approve     -> approve_queue
//!   POST /api/approval/{id}/reject      -> reject_queue
//!   GET  /ui/approval                   -> ui::approval_fragment
//!
//! Auth mapping for the coordinator (auth.rs `required_permission`,
//! placed with the other document arms, before the generic
//! `["api", entity, _]` arms):
//!   ["api", "documents", doc, "propose"] if POST
//!       => Some((doc, "create"))        // proposing is a create intent
//!   ["api", "approval", "queue"] if GET
//!       => Some(("approval", "read"))
//!   ["api", "approval", _, "approve"] if POST
//!       => Some(("approval", "decide"))
//!   ["api", "approval", _, "reject"] if POST
//!       => Some(("approval", "decide"))
//!   ["ui", "approval"] if GET
//!       => Some(("approval", "read"))
//! ("approval" is a synthetic entity: only roles granted it — admin
//! `*`/`*` — may review or decide; in open mode everything is allowed
//! anyway. The UI link is gated on the same ("approval", "read").)

use axum::{
    extract::{Extension, Path, State},
    http::StatusCode,
    Json,
};
use serde_json::{json, Value as JsonValue};
use sqlx::Row;

use crate::api::ApiState;
use crate::db::AnyPool;
use crate::error::ApiError;
use crate::metadata::EntityKind;

/// One queue row.
struct QueueRow {
    id: String,
    document: String,
    payload: JsonValue,
    proposed_by: Option<String>,
    status: String,
    reason: Option<String>,
    created_at: String,
    decided_at: Option<String>,
}

fn queue_row_json(row: &QueueRow) -> JsonValue {
    json!({
        "id": row.id,
        "document": row.document,
        "payload": row.payload,
        "proposed_by": row.proposed_by,
        "status": row.status,
        "reason": row.reason,
        "created_at": row.created_at,
        "decided_at": row.decided_at,
    })
}

async fn ensure_queue_table(pool: &AnyPool) -> Result<(), ApiError> {
    // No `seq` column: nothing orders this table by insertion order
    // (created_at DESC is the list order), so the same DDL serves
    // SQLite and PostgreSQL — see _report_variants.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _approval_queue (\
         id TEXT PRIMARY KEY, document TEXT NOT NULL, \
         payload_json TEXT NOT NULL, proposed_by TEXT, \
         status TEXT NOT NULL DEFAULT 'pending', reason TEXT, \
         created_at TEXT NOT NULL, decided_at TEXT)",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn get_queue_row(pool: &AnyPool, id: &str) -> Result<Option<QueueRow>, ApiError> {
    ensure_queue_table(pool).await?;
    let row = sqlx::query(
        "SELECT id, document, payload_json, proposed_by, status, \
         reason, created_at, decided_at FROM _approval_queue WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let payload_text: String = row.try_get("payload_json").unwrap_or_default();
    let payload: JsonValue = serde_json::from_str(&payload_text)
        .map_err(|e| ApiError::internal(format!("stored proposal is not valid JSON: {}", e)))?;
    Ok(Some(QueueRow {
        id: row.try_get("id").unwrap_or_default(),
        document: row.try_get("document").unwrap_or_default(),
        payload,
        proposed_by: row.try_get("proposed_by").ok().flatten(),
        status: row.try_get("status").unwrap_or_default(),
        reason: row.try_get("reason").ok().flatten(),
        created_at: row.try_get("created_at").unwrap_or_default(),
        decided_at: row.try_get("decided_at").ok().flatten(),
    }))
}

/// All queue rows, newest first (pending and decided). Shared with
/// the UI page (`ui::approval_fragment`).
pub(crate) async fn list_queue_rows(pool: &AnyPool) -> Result<Vec<JsonValue>, ApiError> {
    ensure_queue_table(pool).await?;
    let rows = sqlx::query(
        "SELECT id, document, payload_json, proposed_by, status, \
         reason, created_at, decided_at FROM _approval_queue \
         ORDER BY created_at DESC, id DESC",
    )
    .fetch_all(pool)
    .await?;
    let mut out = vec![];
    for row in rows {
        let payload_text: String = row.try_get("payload_json").unwrap_or_default();
        let payload: JsonValue =
            serde_json::from_str(&payload_text).unwrap_or(JsonValue::Null);
        out.push(queue_row_json(&QueueRow {
            id: row.try_get("id").unwrap_or_default(),
            document: row.try_get("document").unwrap_or_default(),
            payload,
            proposed_by: row.try_get("proposed_by").ok().flatten(),
            status: row.try_get("status").unwrap_or_default(),
            reason: row.try_get("reason").ok().flatten(),
            created_at: row.try_get("created_at").unwrap_or_default(),
            decided_at: row.try_get("decided_at").ok().flatten(),
        }));
    }
    Ok(out)
}

/// Reference-existence check (v1.0, block 3): every reference-typed
/// header/line value must resolve to an existing catalog row. The
/// engine's create path does NOT check this (reference columns carry
/// no FOREIGN KEY — only the lines table's parent_id does), so the
/// queue enforces it itself, at propose time and again at approve
/// time: a product deleted after the proposal makes approval fail
/// and the row stays pending. NULL (missing) references are allowed.
/// Runs inside the caller's transaction (`tx`), so the approve-time
/// check sees the same snapshot the insert will use.
async fn validate_references(
    tx: &mut crate::db::Tx<'_>,
    schema: &crate::metadata::Schema,
    entity: &crate::metadata::EntityDef,
    obj: &serde_json::Map<String, JsonValue>,
) -> Result<(), ApiError> {
    for field in &entity.fields {
        check_one_reference(tx, schema, field, obj.get(&field.name)).await?;
    }
    if let Some(JsonValue::Array(lines)) = obj.get("lines") {
        for (i, line) in lines.iter().enumerate() {
            let Some(line_obj) = line.as_object() else {
                continue;
            };
            for field in &entity.lines {
                check_one_reference(tx, schema, field, line_obj.get(&field.name))
                    .await
                    .map_err(|e| ApiError::bad_request(format!("lines[{}]: {}", i, e.message)))?;
            }
        }
    }
    Ok(())
}

async fn check_one_reference(
    tx: &mut crate::db::Tx<'_>,
    schema: &crate::metadata::Schema,
    field: &crate::metadata::FieldDef,
    value: Option<&JsonValue>,
) -> Result<(), ApiError> {
    if field.field_type != crate::metadata::FieldType::Reference {
        return Ok(());
    }
    let Some(id) = value.and_then(|v| v.as_str()) else {
        return Ok(()); // NULL / missing reference: allowed.
    };
    let Some(catalog) = field.reference.as_deref() else {
        return Ok(());
    };
    let Some(catalog_entity) = crate::metadata::resolve_entity(schema, catalog) else {
        return Err(ApiError::internal(format!(
            "schema is broken: field '{}' references unknown catalog '{}'",
            field.name, catalog
        )));
    };
    let exists = crate::db::get_row(&mut **tx, &catalog_entity, id).await?.is_some();
    if !exists {
        return Err(ApiError::bad_request(format!(
            "field '{}': no {} with id '{}'",
            field.name, catalog, id
        )));
    }
    Ok(())
}

/// POST /api/documents/{doc}/propose — validate a document exactly
/// like a create, but do NOT insert it. Body = the document JSON an
/// AI would create (header fields + optional "date" + "lines").
/// Returns 201 {queue_id, status: "pending"}.
///
/// Validation reuses the create path itself, not a copy of it: the
/// payload is run through `api::create_in_tx` inside a transaction
/// that is always rolled back. Coerce, enum checks, unknown-field
/// rejection and insert errors are therefore identical to a real
/// create — a proposal that passes here will pass at approval time
/// unless the data changed in between (e.g. a referenced product
/// was deleted, which approval then reports and the row stays
/// pending). On top of the create path, reference values must
/// resolve to existing catalog rows (the create path itself does not
/// check that — see `validate_references`). The audit row the trial
/// insert writes is rolled back with it, so proposing leaves no
/// trace in the books — only the queue row is stored.
pub async fn propose_document(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path(doc_name): Path<String>,
    Json(body): Json<JsonValue>,
) -> Result<(StatusCode, Json<JsonValue>), ApiError> {
    let schema = state.schema_snapshot();
    let entity = crate::metadata::resolve_entity(&schema, &doc_name)
        .ok_or_else(|| ApiError::not_found(format!("document '{}' not found", doc_name)))?;
    if entity.kind != EntityKind::Document {
        return Err(ApiError::bad_request(format!(
            "only documents can be proposed, '{}' is not a document",
            entity.name
        )));
    }
    let mut obj = body
        .as_object()
        .cloned()
        .ok_or_else(|| ApiError::bad_request("body must be a JSON object"))?;
    // BUG-07: proposing is a create intent — a restricted role may
    // not queue a document for another organization either.
    if let Some((field, expected)) = crate::api::write_row_filter(&schema, &auth, &entity) {
        crate::api::check_write_scope(
            &entity,
            &field,
            &expected,
            obj.get(&field).and_then(|v| v.as_str()),
        )?;
    }
    // Pin the id now, so the row the approval later creates is the
    // same row the proposal was validated as. A client-supplied id
    // is kept as-is.
    if obj.get("id").and_then(|v| v.as_str()).is_none() {
        obj.insert(
            "id".to_string(),
            JsonValue::String(uuid::Uuid::new_v4().to_string()),
        );
    }
    ensure_queue_table(&state.pool).await?;

    // Validate exactly like a create: trial-insert in a transaction,
    // then roll it back. Nothing reaches the database.
    let username = auth.username().map(|s| s.to_string());
    let mut tx = state.pool.begin().await?;
    let trial = crate::api::create_in_tx(&state, &mut tx, &entity, &obj, username.as_deref()).await;
    // References must resolve (the create path does not check this).
    // Checked in the same transaction, before the rollback.
    let refs = match trial {
        Ok(_) => validate_references(&mut tx, &schema, &entity, &obj).await,
        Err(e) => Err(e),
    };
    let _ = tx.rollback().await;
    refs?;

    let queue_id = uuid::Uuid::new_v4().to_string();
    let created_at = chrono::Utc::now().to_rfc3339();
    let payload_text =
        serde_json::to_string(&JsonValue::Object(obj)).unwrap_or_else(|_| "{}".to_string());
    sqlx::query(
        "INSERT INTO _approval_queue (id, document, payload_json, proposed_by, status, created_at) \
         VALUES ($1, $2, $3, $4, 'pending', $5)",
    )
    .bind(&queue_id)
    .bind(&entity.name)
    .bind(&payload_text)
    .bind(username.as_deref())
    .bind(&created_at)
    .execute(&state.pool)
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "queue_id": queue_id, "status": "pending" })),
    ))
}

/// GET /api/approval/queue — the whole queue, pending and decided,
/// newest first.
pub async fn list_queue(State(state): State<ApiState>) -> Result<Json<JsonValue>, ApiError> {
    Ok(Json(json!(list_queue_rows(&state.pool).await?)))
}

/// POST /api/approval/{id}/approve — create the proposed document
/// for real, through the SAME shared insert path the API create uses
/// (`api::create_in_tx`), and mark the queue row approved — in one
/// transaction. The document is a draft (posted = 0), never
/// auto-posted: posting stays a separate, human step. If the insert
/// fails (e.g. a referenced product was deleted after the proposal),
/// the transaction rolls back, the queue row stays pending, and the
/// error is returned — the proposal can be approved again after the
/// cause is fixed, or rejected.
pub async fn approve_queue(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path(queue_id): Path<String>,
) -> Result<(StatusCode, Json<JsonValue>), ApiError> {
    let row = get_queue_row(&state.pool, &queue_id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("approval queue entry '{}' not found", queue_id)))?;
    if row.status != "pending" {
        return Err(ApiError::conflict(format!(
            "approval queue entry '{}' was already decided ({})",
            queue_id, row.status
        )));
    }
    let schema = state.schema_snapshot();
    let entity = crate::metadata::resolve_entity(&schema, &row.document)
        .ok_or_else(|| {
            ApiError::not_found(format!(
                "document type '{}' no longer exists in the schema",
                row.document
            ))
        })?;
    let obj = row
        .payload
        .as_object()
        .ok_or_else(|| ApiError::internal("stored proposal is not a JSON object"))?
        .clone();
    let username = auth.username().map(|s| s.to_string());
    let mut tx = state.pool.begin().await?;
    // References are re-checked first: a product deleted after the
    // proposal fails here, the transaction rolls back, and the queue
    // row stays pending.
    if let Err(e) = validate_references(&mut tx, &schema, &entity, &obj).await {
        let _ = tx.rollback().await;
        return Err(e);
    }
    let result = crate::api::create_in_tx(&state, &mut tx, &entity, &obj, username.as_deref()).await;
    let created = match result {
        Ok(created) => created,
        Err(e) => {
            let _ = tx.rollback().await;
            return Err(e);
        }
    };
    let decided_at = chrono::Utc::now().to_rfc3339();
    let marked = sqlx::query(
        "UPDATE _approval_queue SET status = 'approved', decided_at = $1 \
         WHERE id = $2 AND status = 'pending'",
    )
    .bind(&decided_at)
    .bind(&queue_id)
    .execute(&mut *tx)
    .await?;
    if marked.rows_affected() == 0 {
        let _ = tx.rollback().await;
        return Err(ApiError::conflict(format!(
            "approval queue entry '{}' was decided by someone else",
            queue_id
        )));
    }
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// POST /api/approval/{id}/reject — mark a proposal rejected.
/// Body: {"reason": "..."} (reason optional). Nothing is written to
/// the database; the proposal simply never becomes a document.
pub async fn reject_queue(
    State(state): State<ApiState>,
    Path(queue_id): Path<String>,
    Json(body): Json<JsonValue>,
) -> Result<Json<JsonValue>, ApiError> {
    let row = get_queue_row(&state.pool, &queue_id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("approval queue entry '{}' not found", queue_id)))?;
    if row.status != "pending" {
        return Err(ApiError::conflict(format!(
            "approval queue entry '{}' was already decided ({})",
            queue_id, row.status
        )));
    }
    let reason = body
        .get("reason")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let decided_at = chrono::Utc::now().to_rfc3339();
    let marked = sqlx::query(
        "UPDATE _approval_queue SET status = 'rejected', reason = $1, decided_at = $2 \
         WHERE id = $3 AND status = 'pending'",
    )
    .bind(reason.as_deref())
    .bind(&decided_at)
    .bind(&queue_id)
    .execute(&state.pool)
    .await?;
    if marked.rows_affected() == 0 {
        return Err(ApiError::conflict(format!(
            "approval queue entry '{}' was decided by someone else",
            queue_id
        )));
    }
    Ok(Json(json!({ "queue_id": queue_id, "status": "rejected" })))
}
