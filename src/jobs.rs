//! Step 7.4 — scheduled jobs (background tasks).
//!
//! Jobs live in `schema.yaml` (`jobs:`):
//!   - `type: backup` — copies the SQLite file to
//!     `backups/<db-stem>-YYYYMMDD-HHMMSS.db` with `VACUUM INTO`
//!     (a consistent snapshot, safe while the server is running).
//!   - `type: script` — runs a Rhai script in the background, e.g. a
//!     low-stock check. The script gets `stock` (all "item|warehouse"
//!     balances), `totals` (per-item totals), `items` ([{id, name}] of
//!     the stock register's item catalog), `get_latest` (same as in
//!     posting scripts) and `log(msg)` to write into the run's output.
//!     Job scripts are read-only observers: they cannot write to
//!     registers (use a document posting for that).
//!
//! Every run is recorded in the `_job_runs` system table (job, start,
//! finish, status ok/error, output) and shown in the UI's Jobs page.
//! Jobs run in web-server mode only (not `--mcp`). A job can also be
//! triggered manually: `POST /api/jobs/{name}/run`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value as JsonValue};

use crate::api::ApiState;
use crate::db;
use crate::error::ApiError;
use crate::metadata::{JobDef, JobType, RegisterType, Schema};

/// Run one job now (used by the background loop and by the manual
/// `POST /api/jobs/{name}/run`). The run is recorded in `_job_runs`
/// either way. Returns (status, output); a failing job is recorded
/// as `error` instead of crashing the scheduler.
pub async fn run_job(state: &ApiState, job: &JobDef) -> (String, String) {
    let started_at = chrono::Utc::now().to_rfc3339();
    let result = match job.job_type {
        JobType::Backup => run_backup(state).await,
        JobType::Script => run_script(state, job).await,
    };
    let finished_at = chrono::Utc::now().to_rfc3339();
    let (status, output) = match result {
        Ok(out) => ("ok".to_string(), out),
        Err(e) => ("error".to_string(), e.message),
    };
    let _ = record_run(
        &state.pool,
        &job.name,
        &started_at,
        &finished_at,
        &status,
        &output,
    )
    .await;
    (status, output)
}

async fn record_run(
    pool: &crate::db::AnyPool,
    job_name: &str,
    started_at: &str,
    finished_at: &str,
    status: &str,
    output: &str,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO _job_runs (id, job_name, started_at, finished_at, status, output) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(job_name)
    .bind(started_at)
    .bind(finished_at)
    .bind(status)
    .bind(output)
    .execute(pool)
    .await?;
    Ok(())
}

/// Spawn the job scheduler (one task, web mode only). Every second it
/// reconciles against the CURRENT schema snapshot, so jobs added,
/// edited or removed by the Visual Configurator (or a hot-reloaded
/// schema.yaml) take effect without a restart:
///   - a new job starts its timer on first sighting (first run after
///     one interval, not at startup);
///   - a job whose interval / type / script changed is treated as a
///     new job and starts its timer over;
///   - a removed job simply stops being scheduled.
/// Jobs run one at a time in this task; a long run delays the next
/// tick, not the run itself.
pub fn spawn_jobs(state: ApiState) {
    tokio::spawn(async move {
        // job name -> (signature of the definition, last run / first sighting)
        let mut seen: HashMap<String, (String, std::time::Instant)> = HashMap::new();
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let jobs = state.schema_snapshot().jobs.clone();
            // Forget jobs that no longer exist in the schema.
            seen.retain(|name, _| jobs.iter().any(|j| &j.name == name));
            for job in jobs {
                let sig = format!(
                    "{:?}|{}|{}",
                    job.job_type,
                    job.interval_seconds,
                    job.script.clone().unwrap_or_default()
                );
                let prev = seen.get(&job.name).cloned();
                let now = std::time::Instant::now();
                let due = match &prev {
                    Some((old_sig, at)) => {
                        old_sig == &sig
                            && at.elapsed()
                                >= std::time::Duration::from_secs(job.interval_seconds)
                    }
                    None => false,
                };
                if due {
                    let (status, output) = run_job(&state, &job).await;
                    let first_line = output.lines().next().unwrap_or("");
                    tracing::info!("job '{}' finished: {} — {}", job.name, status, first_line);
                    seen.insert(job.name.clone(), (sig, std::time::Instant::now()));
                } else if prev.map(|(old_sig, _)| old_sig != sig).unwrap_or(true) {
                    // First sighting, or the definition changed: start the
                    // timer now (the first run happens after one interval).
                    seen.insert(job.name.clone(), (sig, now));
                }
            }
        }
    });
}

/// All jobs in the schema, each with its latest run (or null).
pub async fn list_jobs(state: &ApiState) -> Result<Vec<JsonValue>, ApiError> {
    let mut out = vec![];
    for job in &state.schema_snapshot().jobs {
        let last = sqlx::query(&format!(
            "SELECT * FROM _job_runs WHERE job_name = $1 ORDER BY {} DESC, {} LIMIT 1",
            crate::db::datetime_expr("started_at"),
            crate::db::rowid_expr("DESC")
        ))
        .bind(&job.name)
        .fetch_optional(&state.pool)
        .await?
        .map(|r| db::row_to_json(&r));
        out.push(json!({
            "name": job.name,
            "type": job.job_type,
            "interval_seconds": job.interval_seconds,
            "script": job.script,
            "last_run": last,
        }));
    }
    Ok(out)
}

/// Recent runs across all jobs, newest first (for the UI Jobs page).
pub async fn recent_runs(state: &ApiState, limit: i64) -> Result<Vec<JsonValue>, ApiError> {
    let rows = sqlx::query(&format!(
        "SELECT * FROM _job_runs ORDER BY {} DESC, {} LIMIT $1",
        crate::db::datetime_expr("started_at"),
        crate::db::rowid_expr("DESC")
    ))
    .bind(limit)
    .fetch_all(&state.pool)
    .await?;
    Ok(rows.iter().map(db::row_to_json).collect())
}

// ---------------------------------------------------------------------------
// Backup job.
// ---------------------------------------------------------------------------

async fn run_backup(state: &ApiState) -> Result<String, ApiError> {
    // Block 2: VACUUM INTO is SQLite-only — on PostgreSQL the job
    // records this as an error instead of crashing or writing garbage.
    if crate::db::backend() == crate::db::DbKind::Postgres {
        return Err(ApiError::internal(
            "VACUUM INTO is SQLite-only; use pg_dump",
        ));
    }
    let stem = std::path::Path::new(&state.database_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("data")
        .to_string();
    let dir = std::path::Path::new("backups");
    std::fs::create_dir_all(dir)
        .map_err(|e| ApiError::internal(format!("cannot create backups/: {}", e)))?;
    let ts = chrono::Utc::now().format("%Y%m%d-%H%M%S").to_string();
    let mut path = dir.join(format!("{}-{}.db", stem, ts));
    let mut n = 1;
    while path.exists() {
        n += 1;
        path = dir.join(format!("{}-{}-{}.db", stem, ts, n));
    }
    // VACUUM INTO writes a consistent snapshot while the server runs.
    // The path is a SQL string literal: escape single quotes.
    let path_str = path.to_string_lossy().replace('\'', "''");
    sqlx::query(&format!("VACUUM INTO '{}'", path_str))
        .execute(&state.pool)
        .await?;
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    Ok(format!(
        "backup written to {} ({:.1} KB)",
        path.display(),
        size as f64 / 1024.0
    ))
}

// ---------------------------------------------------------------------------
// Script job.
// ---------------------------------------------------------------------------

fn resolve_script_path(state: &ApiState, script: &str) -> std::path::PathBuf {
    let p = std::path::Path::new(script);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    // Scripts are relative to the schema directory (= scripts_dir's parent).
    let schema_dir = state
        .scripts_dir
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    schema_dir.join(p)
}

async fn run_script(state: &ApiState, job: &JobDef) -> Result<String, ApiError> {
    let script_name = job.script.clone().unwrap_or_default();
    let script_path = resolve_script_path(state, &script_name);
    let script = std::fs::read_to_string(&script_path).map_err(|_| {
        ApiError::bad_request(format!("job script not found: {}", script_path.display()))
    })?;

    // Load the script's inputs (async, before the sync Rhai block).
    let (stock_map, totals_map, items) = load_job_data(&state.pool, &state.schema_snapshot()).await?;
    let mut info_data: HashMap<String, Vec<JsonValue>> = HashMap::new();
    for reg in &state.schema_snapshot().registers {
        if reg.register_type == RegisterType::Information {
            info_data.insert(reg.name.clone(), db::load_info_rows(&state.pool, reg).await?);
        }
    }
    let info_data = Arc::new(info_data);

    // The whole evaluation is a sync block: Rhai Engine/Scope/Map are
    // !Send, so nothing from it may cross an await. Only the collected
    // log lines (plain Strings) leave the block.
    let output_lines: Vec<String> = {
        let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let mut engine = rhai::Engine::new();
        {
            let logs = logs.clone();
            engine.register_fn("log", move |msg: String| {
                if let Ok(mut guard) = logs.lock() {
                    guard.push(msg);
                }
            });
        }
        crate::posting::register_get_latest(&mut engine, info_data);
        let mut scope = rhai::Scope::new();
        scope.push(
            "stock",
            rhai::serde::to_dynamic(&stock_map)
                .map_err(|e| ApiError::internal(e.to_string()))?,
        );
        scope.push(
            "totals",
            rhai::serde::to_dynamic(&totals_map)
                .map_err(|e| ApiError::internal(e.to_string()))?,
        );
        scope.push(
            "items",
            rhai::serde::to_dynamic(&items)
                .map_err(|e| ApiError::internal(e.to_string()))?,
        );
        // The script's last expression is ignored: `eval_with_scope::<Dynamic>`
        // accepts any return value, so a job script ending in e.g.
        // `items.len()` must not fail with "Output type incorrect".
        let _: rhai::Dynamic = engine
            .eval_with_scope(&mut scope, &script)
            .map_err(|e| ApiError::bad_request(format!("job script error: {}", e)))?;
        let guard = logs
            .lock()
            .map_err(|_| ApiError::internal("job log is poisoned"))?;
        guard.clone()
    };
    Ok(output_lines.join("\n"))
}

/// Stock data for a job script: per-pair balances, per-item totals,
/// and the item catalog rows ([{id, name}]).
async fn load_job_data(
    pool: &crate::db::AnyPool,
    schema: &Schema,
) -> Result<(JsonValue, JsonValue, JsonValue), ApiError> {
    let mut stock_map = serde_json::Map::new();
    let mut totals_map = serde_json::Map::new();
    let mut items = vec![];
    let Some(reg) = crate::metadata::stock_register(schema) else {
        return Ok((JsonValue::Object(stock_map), JsonValue::Object(totals_map), JsonValue::Array(items)));
    };
    let rows = sqlx::query(&format!(
        "SELECT {}, {}, COALESCE(SUM({}), 0) AS balance FROM {} GROUP BY {}, {}",
        reg.item_dim, reg.warehouse_dim, reg.resource, reg.table(), reg.item_dim, reg.warehouse_dim
    ))
    .fetch_all(pool)
    .await?;
    for row in rows {
        let j = db::row_to_json(&row);
        let item = j.get(&reg.item_dim).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let wh = j.get(&reg.warehouse_dim).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let balance = j.get("balance").and_then(|v| v.as_f64()).unwrap_or(0.0);
        stock_map.insert(format!("{}|{}", item, wh), json!(balance));
        let entry = totals_map.entry(item).or_insert(json!(0.0));
        if let Some(n) = entry.as_f64() {
            *entry = json!(n + balance);
        }
    }
    if let Some(cat) = &reg.item_ref {
        if let Some(entity) = crate::metadata::resolve_entity(schema, cat) {
            for row in db::list_rows(pool, &entity).await? {
                let id = row.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let name = row
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| id.clone());
                totals_map.entry(id.clone()).or_insert(json!(0.0));
                items.push(json!({ "id": id, "name": name }));
            }
        }
    }
    Ok((
        JsonValue::Object(stock_map),
        JsonValue::Object(totals_map),
        JsonValue::Array(items),
    ))
}
