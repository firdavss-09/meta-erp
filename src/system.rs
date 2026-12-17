//! Step 9.2 + 9.3 — system endpoints: time-travel re-posting and
//! the hash-chain integrity check. Both live under /api/system/*.

use serde_json::{json, Value as JsonValue};

use crate::error::ApiError;
use crate::metadata::Schema;

// The ledger chain hashes decimal columns in their canonical text form
// ("1.0" -> "1", "0.30" -> "0.3"). The same helper is used by the
// insert-time hash and the unpost-time re-chain (db.rs), so verify
// always agrees with both.
use crate::db::canonical_number;

/// Validate an `as_of` / `date` query parameter: a full RFC3339
/// timestamp ("2026-12-05T10:00:00Z") or a plain date ("2026-12-05",
/// the start of that day). Returns the value unchanged when it
/// parses — the canonicalization happens at query time
/// (`db::datetime_expr` / `db::datetime_param`: SQLite's datetime(),
/// PostgreSQL's `::timestamptz` cast), so no normalization is needed
/// here.
pub fn parse_as_of(value: Option<&str>) -> Result<Option<String>, ApiError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.trim();
    if chrono::DateTime::parse_from_rfc3339(value).is_ok()
        || chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
    {
        return Ok(Some(value.to_string()));
    }
    Err(ApiError::bad_request(format!(
        "expected an ISO8601 timestamp (e.g. 2026-12-05T10:00:00Z), got '{}'",
        value
    )))
}

/// POST /api/system/repost-from?date=<timestamp> (step 9.2):
/// recompute every POSTED document dated at or after `date`, in
/// chronological order. Each document is unposted and posted again,
/// so a changed posting script (or a corrected past document) flows
/// through to every later document — including FIFO batches and the
/// ledger.
///
/// The unposting runs newest-first (a sale is unposted before the
/// receipt whose batches it consumed, or the FIFO guard would refuse
/// it); the posting runs oldest-first. Drafts in the same period are
/// deliberately skipped and returned in `skipped_drafts`. If a step
/// fails, the function
/// stops and reports exactly how far it got and which document
/// failed — the documents already re-posted stay posted, the ones
/// not reached yet stay as they were.
pub async fn repost_from(
    pool: &crate::db::AnyPool,
    schema: &Schema,
    scripts_dir: &std::path::Path,
    plugins: &crate::plugins::PluginSet,
    from: &str,
) -> Result<JsonValue, ApiError> {
    // 1. Every posted document dated at or after `from`, oldest first.
    // BUG-08: also collect the drafts in the same period. They are
    // deliberately NOT re-posted — the caller now sees exactly which
    // ones were skipped instead of silently getting `reposted: 0`.
    let mut docs: Vec<(String, String, String)> = vec![]; // (doc, id, date)
    let mut skipped_drafts: Vec<JsonValue> = vec![];
    for doc in &schema.documents {
        let rows = sqlx::query(&format!(
            "SELECT id, date, posted FROM document_{} \
             WHERE {} >= {} \
             ORDER BY {} ASC, id ASC",
            doc.name,
            crate::db::datetime_expr("date"),
            crate::db::datetime_param(1),
            crate::db::datetime_expr("date")
        ))
        .bind(from)
        .fetch_all(pool)
        .await?;
        for row in rows {
            use sqlx::Row;
            let id: String = row.try_get("id").unwrap_or_default();
            let date: String = row.try_get("date").unwrap_or_default();
            let posted: i64 = row.try_get("posted").unwrap_or(0);
            if posted == 0 {
                skipped_drafts.push(json!({"document": doc.name, "id": id, "date": date}));
            } else {
                docs.push((doc.name.clone(), id, date));
            }
        }
    }
    docs.sort_by(|a, b| (a.2.clone(), a.0.clone(), a.1.clone()).cmp(&(b.2.clone(), b.0.clone(), b.1.clone())));
    skipped_drafts.sort_by(|a, b| {
        let key = |v: &JsonValue| {
            (
                v.get("date").and_then(|s| s.as_str()).unwrap_or("").to_string(),
                v.get("document").and_then(|s| s.as_str()).unwrap_or("").to_string(),
                v.get("id").and_then(|s| s.as_str()).unwrap_or("").to_string(),
            )
        };
        key(a).cmp(&key(b))
    });
    let total = docs.len();

    // 2. Unpost newest-first.
    let mut unposted = 0usize;
    for (doc, id, _) in docs.iter().rev() {
        crate::posting::unpost_document(pool, schema, doc, id)
            .await
            .map_err(|e| {
                ApiError::bad_request(format!(
                    "repost-from stopped while unposting: {} '{}' failed: {} ({} of {} documents were already unposted and stay drafts — run repost-from again after fixing the cause)",
                    doc, id, e.message, unposted, total
                ))
            })?;
        unposted += 1;
    }

    // 3. Post oldest-first.
    let mut reposted: Vec<JsonValue> = vec![];
    for (doc, id, date) in &docs {
        crate::posting::post_document(pool, schema, scripts_dir, plugins, doc, id)
            .await
            .map_err(|e| {
                ApiError::bad_request(format!(
                    "repost-from stopped after {} of {} documents: {} '{}' (dated {}) failed to post: {} — it stays a draft, run repost-from again after fixing the cause",
                    reposted.len(),
                    total,
                    doc,
                    id,
                    date,
                    e.message
                ))
            })?;
        reposted.push(json!({"document": doc, "id": id, "date": date}));
    }

    Ok(json!({
        "from": from,
        "reposted": reposted.len(),
        "documents": reposted,
        // BUG-08: explicit list of drafts in the same period that were
        // intentionally NOT re-posted (with their type and id).
        "skipped_drafts": skipped_drafts,
        "skipped_drafts_count": skipped_drafts.len(),
    }))
}

/// GET /api/system/verify-integrity (step 9.3): recompute every
/// hash-chained row and compare it with the stored hash.
///
/// - `_audit_log`: every create/update/delete, in insertion order.
/// - every accounting register (`register_general_ledger`): every
///   debit/credit row, in insertion order.
///
/// A row is broken when its stored `prev_hash` is not the previous
/// row's stored `row_hash`, or its stored `row_hash` is not SHA-256
/// over its fields + prev_hash. The response names every broken row
/// (table + id + what mismatched + the expected hash), so a tampered
/// row is pinpointed, not just detected. Rows written before v0.4.0
/// have no hashes — they are counted as `legacy` and skipped (their
/// contents cannot be verified, only their successors' links).
///
/// Note the limit, honestly stated: a hash chain detects tampering,
/// it does not prevent it — someone who rewrites the whole chain
/// from the tampered row on, with the same algorithm, produces a
/// chain that verifies. The chain proves the data was not changed
/// *without* recomputing it; it is not a signature.
pub async fn verify_integrity(
    pool: &crate::db::AnyPool,
    schema: &Schema,
) -> Result<JsonValue, ApiError> {
    let mut checked = 0usize;
    let mut legacy = 0usize;
    let mut broken: Vec<JsonValue> = vec![];

    // 1. The audit chain.
    let rows = sqlx::query(&format!(
        "SELECT id, entity, entity_id, action, username, created_at, \
         old_value, new_value, prev_hash, row_hash \
         FROM _audit_log ORDER BY {}",
        crate::db::rowid_expr("ASC")
    ))
    .fetch_all(pool)
    .await?;
    let mut expected_prev = "GENESIS".to_string();
    for row in rows {
        let j = crate::db::row_to_json(&row);
        let Some(stored_hash) = j.get("row_hash").and_then(|v| v.as_str()) else {
            legacy += 1;
            continue;
        };
        let stored_prev = j.get("prev_hash").and_then(|v| v.as_str()).unwrap_or("");
        let parts = [
            j.get("entity").and_then(|v| v.as_str()).unwrap_or(""),
            j.get("entity_id").and_then(|v| v.as_str()).unwrap_or(""),
            j.get("action").and_then(|v| v.as_str()).unwrap_or(""),
            j.get("username").and_then(|v| v.as_str()).unwrap_or(""),
            j.get("created_at").and_then(|v| v.as_str()).unwrap_or(""),
            j.get("old_value").and_then(|v| v.as_str()).unwrap_or(""),
            j.get("new_value").and_then(|v| v.as_str()).unwrap_or(""),
        ];
        let expected = crate::db::chain_hash(&expected_prev, &parts);
        let id = j.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if stored_prev != expected_prev {
            broken.push(json!({
                "table": "_audit_log",
                "id": id,
                "reason": "prev_hash mismatch",
                "expected_prev": expected_prev,
                "stored_prev": stored_prev,
            }));
        }
        if stored_hash != expected {
            broken.push(json!({
                "table": "_audit_log",
                "id": id,
                "reason": "row_hash mismatch",
                "expected": expected,
                "stored": stored_hash,
            }));
        }
        expected_prev = stored_hash.to_string();
        checked += 1;
    }

    // 2. The ledger chain(s).
    for reg in &schema.registers {
        if reg.register_type != crate::metadata::RegisterType::Accounting {
            continue;
        }
        let table = format!("register_{}", reg.name);
        let rows = sqlx::query(&format!(
            "SELECT id, document_id, document_type, date, memo, account, \
             debit, credit, prev_hash, row_hash FROM {} ORDER BY {}",
            table,
            crate::db::rowid_expr("ASC")
        ))
        .fetch_all(pool)
        .await?;
        let mut expected_prev = "GENESIS".to_string();
        for row in rows {
            let j = crate::db::row_to_json(&row);
            let Some(stored_hash) = j.get("row_hash").and_then(|v| v.as_str()) else {
                legacy += 1;
                continue;
            };
            let stored_prev = j.get("prev_hash").and_then(|v| v.as_str()).unwrap_or("");
            // The hash was computed over the normalized decimal text
            // ("1.0" -> "1") — normalize here too, so the comparison
            // is scale-free on both sides.
            let debit = j.get("debit").map(canonical_number).unwrap_or_default();
            let credit = j.get("credit").map(canonical_number).unwrap_or_default();
            let parts = [
                j.get("document_id").and_then(|v| v.as_str()).unwrap_or(""),
                j.get("document_type").and_then(|v| v.as_str()).unwrap_or(""),
                j.get("date").and_then(|v| v.as_str()).unwrap_or(""),
                j.get("memo").and_then(|v| v.as_str()).unwrap_or(""),
                j.get("account").and_then(|v| v.as_str()).unwrap_or(""),
                debit.as_str(),
                credit.as_str(),
            ];
            let expected = crate::db::chain_hash(&expected_prev, &parts);
            let id = j.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if stored_prev != expected_prev {
                broken.push(json!({
                    "table": table,
                    "id": id,
                    "reason": "prev_hash mismatch",
                    "expected_prev": expected_prev,
                    "stored_prev": stored_prev,
                }));
            }
            if stored_hash != expected {
                broken.push(json!({
                    "table": table,
                    "id": id,
                    "reason": "row_hash mismatch",
                    "expected": expected,
                    "stored": stored_hash,
                }));
            }
            expected_prev = stored_hash.to_string();
            checked += 1;
        }
    }

    Ok(json!({
        "ok": broken.is_empty(),
        "checked": checked,
        "legacy": legacy,
        "broken": broken,
    }))
}

