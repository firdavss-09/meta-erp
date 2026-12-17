//! Step 8.4 — transactional outbox + reliable webhook worker.
//!
//! A posting script calls `emit_event("sales_invoice.posted", #{...})`.
//! The event is NOT sent immediately: it is written into the `_outbox`
//! table inside the SAME SQLite transaction as the posting, so a
//! rolled-back posting emits nothing, and a committed posting never
//! loses its event (the outbox is the source of truth, not memory).
//!
//! A background tokio worker (web mode only) polls the outbox every 5 s
//! and POSTs each pending event as JSON to the webhook URLs subscribed
//! to its topic (`webhooks:` in schema.yaml; event `"*"` matches all).
//! A 2xx marks the row `sent`; any other outcome increments
//! `attempts`, records `last_error` and schedules the next attempt
//! with backoff (30 s x attempts, capped at 1 h). The worker never
//! crashes on a bad URL — it logs and retries.
//!
//! `GET /api/outbox` lists the rows (newest first, limit 50);
//! `POST /api/outbox/deliver` runs one delivery pass right now
//! (useful after adding a webhook, or in tests).

use serde_json::{json, Value as JsonValue};
use crate::db::AnyPool;

use crate::api::ApiState;
use crate::db;
use crate::error::ApiError;
use crate::metadata::Schema;

/// The webhook URLs subscribed to a topic: an exact event match, or
/// `"*"` (every event). Pure function — no database access.
pub fn matching_webhooks<'s>(schema: &'s Schema, topic: &str) -> Vec<&'s str> {
    schema
        .webhooks
        .iter()
        .filter(|h| h.event == topic || h.event == "*")
        .map(|h| h.url.as_str())
        .collect()
}

/// Queue one outbox row for one webhook (step 8.4). The caller loops
/// over `matching_webhooks` and calls this once per URL, inside the
/// posting transaction. The row is `pending` with 0 attempts.
pub async fn enqueue_outbox_row<'e, E>(
    executor: E,
    topic: &str,
    payload: &JsonValue,
    webhook_url: &str,
) -> Result<(), ApiError>
where
    E: sqlx::Executor<'e, Database = sqlx::any::Any>,
{
    let payload_text = serde_json::to_string(payload)
        .map_err(|e| ApiError::internal(format!("event payload: {}", e)))?;
    sqlx::query(
        "INSERT INTO _outbox (id, topic, payload, webhook_url, status, attempts, created_at) \
         VALUES ($1, $2, $3, $4, 'pending', 0, $5)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(topic)
    .bind(payload_text)
    .bind(webhook_url)
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(executor)
    .await?;
    Ok(())
}

/// Spawn the background worker (web mode only). One task, polling
/// every 5 s; each pass delivers the due rows (at most 10).
pub fn spawn_outbox_worker(state: ApiState) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let (delivered, failed, pending) = deliver_pending(&state).await;
            if delivered + failed > 0 {
                tracing::info!(
                    "outbox worker: delivered {}, failed {}, {} still pending",
                    delivered,
                    failed,
                    pending
                );
            }
        }
    });
}

/// How long a claimed row stays leased to one delivery pass (seconds).
/// A row left in `sending` longer than this (the worker crashed
/// mid-POST) becomes due again.
const OUTBOX_LEASE_SECONDS: i64 = 300;

/// One delivery pass: POST every due pending row (at most 10) to its
/// webhook URL. Returns (delivered, failed, still pending afterwards).
///
/// A row is CLAIMED (`status = 'sending'` + a lease in
/// `next_attempt_at`) before the POST, so the manual
/// `POST /api/outbox/deliver` and the 5 s worker cannot both deliver
/// the same event. On success the row becomes `sent`; on failure it
/// goes back to `pending` with the backoff schedule.
pub async fn deliver_pending(state: &ApiState) -> (usize, usize, usize) {
    let now = chrono::Utc::now().to_rfc3339();
    // Recover rows whose lease expired (crash mid-POST). A row being
    // delivered right now has a future lease and is left alone.
    let _ = sqlx::query(
        "UPDATE _outbox SET status = 'pending' \
         WHERE status = 'sending' AND next_attempt_at IS NOT NULL AND next_attempt_at <= $1",
    )
    .bind(&now)
    .execute(&state.pool)
    .await;
    let rows = sqlx::query(&format!(
        "SELECT * FROM _outbox WHERE status = 'pending' \
         AND (next_attempt_at IS NULL OR next_attempt_at <= $1) \
         ORDER BY created_at, {} LIMIT 10",
        crate::db::rowid_expr("ASC")
    ))
    .bind(&now)
    .fetch_all(&state.pool)
    .await;
    let Ok(rows) = rows else {
        return (0, 0, 0);
    };
    let schema = state.schema_snapshot();
    let mut delivered = 0usize;
    let mut failed = 0usize;
    for row in rows {
        let j = db::row_to_json(&row);
        let id = j.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let url = j
            .get("webhook_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let payload_text = j
            .get("payload")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let attempts = j.get("attempts").and_then(|v| v.as_i64()).unwrap_or(0);
        // Claim the row: only the pass that flips pending -> sending
        // sends it.
        let lease_until =
            (chrono::Utc::now() + chrono::Duration::seconds(OUTBOX_LEASE_SECONDS)).to_rfc3339();
        let claimed = sqlx::query(
            "UPDATE _outbox SET status = 'sending', next_attempt_at = $1 \
             WHERE id = $2 AND status = 'pending'",
        )
        .bind(&lease_until)
        .bind(&id)
        .execute(&state.pool)
        .await
        .map(|r| r.rows_affected())
        .unwrap_or(0);
        if claimed == 0 {
            // Another pass claimed it first.
            continue;
        }
        // Sign the request when the webhook entry has a `secret`:
        // `X-Meta-ERP-Signature: sha256=<hex HMAC-SHA256 of the body>`.
        let secret = schema
            .webhooks
            .iter()
            .find(|h| h.url == url)
            .and_then(|h| h.secret.clone());
        let mut request = state
            .http
            .post(&url)
            .header("Content-Type", "application/json")
            .body(payload_text.clone());
        if let Some(secret) = &secret {
            let sig =
                crate::uz_payments::hmac_sha256_hex(secret.as_bytes(), payload_text.as_bytes());
            request = request.header("X-Meta-ERP-Signature", format!("sha256={}", sig));
        }
        let result = request.send().await;
        match result {
            Ok(resp) if resp.status().is_success() => {
                let _ = sqlx::query("UPDATE _outbox SET status = 'sent' WHERE id = $1")
                    .bind(&id)
                    .execute(&state.pool)
                    .await;
                delivered += 1;
            }
            Ok(resp) => {
                mark_failed(&state.pool, &id, attempts, &format!("HTTP {}", resp.status())).await;
                failed += 1;
            }
            Err(e) => {
                mark_failed(&state.pool, &id, attempts, &e.to_string()).await;
                failed += 1;
            }
        }
    }
    let pending = count_pending(&state.pool).await;
    (delivered, failed, pending)
}

/// A failed delivery: one more attempt, the error recorded, the row
/// back to `pending`, the next attempt scheduled with backoff
/// (30 s x attempts, capped at 1 h). The worker keeps retrying.
async fn mark_failed(pool: &AnyPool, id: &str, attempts: i64, error: &str) {
    let next = attempts + 1;
    let delay = std::cmp::min(30 * next, 3600);
    let next_at = (chrono::Utc::now() + chrono::Duration::seconds(delay)).to_rfc3339();
    let _ = sqlx::query(
        "UPDATE _outbox SET status = 'pending', attempts = $1, last_error = $2, next_attempt_at = $3 WHERE id = $4",
    )
    .bind(next)
    .bind(error)
    .bind(next_at)
    .bind(id)
    .execute(pool)
    .await;
}

async fn count_pending(pool: &AnyPool) -> usize {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM _outbox WHERE status = 'pending'")
        .fetch_one(pool)
        .await
        .unwrap_or(0) as usize
}

/// Outbox rows, newest first (for `GET /api/outbox`).
pub async fn list_outbox(state: &ApiState, limit: i64) -> Result<Vec<JsonValue>, ApiError> {
    let rows = sqlx::query(&format!(
        "SELECT * FROM _outbox ORDER BY created_at DESC, {} LIMIT $1",
        crate::db::rowid_expr("DESC")
    ))
    .bind(limit)
    .fetch_all(&state.pool)
    .await?;
    let mut out = vec![];
    for row in rows {
        let mut j = db::row_to_json(&row);
        if let JsonValue::Object(map) = &mut j {
            if let Some(JsonValue::String(text)) = map.get("payload").cloned() {
                let parsed: JsonValue =
                    serde_json::from_str(&text).unwrap_or(JsonValue::String(text));
                map.insert("payload".to_string(), parsed);
            }
        }
        out.push(j);
    }
    Ok(out)
}

/// `GET /api/outbox` response shape.
pub fn outbox_json(rows: Vec<JsonValue>) -> JsonValue {
    json!(rows)
}
