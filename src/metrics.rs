//! v1.0, block 2 — observability: `/health` + `/metrics`.
//!
//! Wired in main.rs (next to the other top-level routes):
//!   .route("/health", get(metrics::health_handler))
//!   .route("/metrics", get(metrics::metrics_handler))
//! `/metrics` is in the auth middleware's public path list, so
//! Prometheus can scrape it without credentials.
//!
//! Honest limits, stated here rather than papered over:
//! - There is NO per-request counter: that needs a middleware in
//!   main.rs, which this workstream may not touch. The metrics below
//!   are process-level facts (uptime, build info, backend) only.
//! - Uptime is read from `/proc/self/stat` (process start time vs
//!   boot time) on Linux; on any other platform — or if /proc is
//!   unreadable — it falls back to seconds since the first
//!   `/metrics` call (the clock starts on first use).

use std::sync::OnceLock;
use std::time::Instant;

use axum::{http::header, response::IntoResponse, Json};
use serde_json::{json, Value as JsonValue};

/// The database backend string: "postgres" when DATABASE_URL points
/// at Postgres, "sqlite" otherwise (the `--db` value is the same
/// variable — main.rs reads DATABASE_URL too).
/// The backend the pool actually talks to (set once by
/// `db::create_pool` at startup). NOTE: this must NOT read the
/// DATABASE_URL env var — a `--db` flag overrides it, so the env var
/// can say "sqlite" while the server runs on Postgres (that exact
/// mismatch made the PG smoke check fail: /health reported sqlite
/// on a Postgres server).
pub fn db_backend() -> &'static str {
    match crate::db::backend() {
        crate::db::DbKind::Postgres => "postgres",
        crate::db::DbKind::Sqlite => "sqlite",
    }
}

/// GET /health (public, no auth) — liveness for load balancers and
/// for the smoke test: {"status":"ok","db":"sqlite|postgres",
/// "version":"0.5.0"}.
pub async fn health_handler() -> Json<JsonValue> {
    Json(json!({
        "status": "ok",
        "db": db_backend(),
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

/// Process start, best effort (see the module docs). The OnceLock is
/// the non-Linux fallback clock: first /metrics call starts it.
static FALLBACK_START: OnceLock<Instant> = OnceLock::new();

fn uptime_seconds() -> u64 {
    if let Some(secs) = proc_uptime_seconds() {
        return secs;
    }
    FALLBACK_START.get_or_init(Instant::now).elapsed().as_secs()
}

/// Seconds since this process started, from /proc (Linux only).
/// /proc/self/stat field 22 is the start time in clock ticks since
/// boot; /proc/stat `btime` is the boot time as a Unix timestamp.
/// Any parse failure -> None (the caller falls back).
fn proc_uptime_seconds() -> Option<u64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // The comm field (2) is parenthesised and may contain spaces,
    // so take everything after the LAST ')' — field 22 is then the
    // 20th whitespace-separated field of the remainder.
    let after_comm = stat.rsplit(')').next()?;
    let fields: Vec<&str> = after_comm.split_whitespace().collect();
    let start_ticks: u64 = fields.get(19)?.parse().ok()?;
    let proc_stat = std::fs::read_to_string("/proc/stat").ok()?;
    let btime_line = proc_stat.lines().find(|l| l.starts_with("btime "))?;
    let btime: u64 = btime_line.split_whitespace().nth(1)?.parse().ok()?;
    // Clock ticks per second — sysconf(_SC_CLK_TCK), 100 on Linux.
    let start_unix = btime + start_ticks / 100;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(now.saturating_sub(start_unix))
}

/// GET /metrics (public, no auth) — Prometheus text exposition.
/// Three series only (no request counter — see the module docs).
pub async fn metrics_handler() -> impl IntoResponse {
    let version = env!("CARGO_PKG_VERSION");
    let backend = db_backend();
    let body = format!(
        "# HELP meta_erp_uptime_seconds Seconds since the meta-erp process started.\n\
         # TYPE meta_erp_uptime_seconds gauge\n\
         meta_erp_uptime_seconds {}\n\
         # HELP meta_erp_info Meta-ERP build info.\n\
         # TYPE meta_erp_info gauge\n\
         meta_erp_info{{version=\"{}\"}} 1\n\
         # HELP meta_erp_db_backend Database backend in use (1 = active).\n\
         # TYPE meta_erp_db_backend gauge\n\
         meta_erp_db_backend{{backend=\"{}\"}} 1\n",
        uptime_seconds(),
        version,
        backend,
    );
    (
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")],
        body,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn health_shape() {
        let body = health_handler().await.0;
        assert_eq!(body["status"], "ok");
        assert_eq!(body["db"], "sqlite"); // no DATABASE_URL in tests
        assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
    }

    #[tokio::test]
    async fn metrics_shape() {
        let response = metrics_handler().await.into_response();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(
            text.contains("meta_erp_uptime_seconds "),
            "uptime series missing: {text}"
        );
        assert!(
            text.contains(&format!(
                "meta_erp_info{{version=\"{}\"}} 1",
                env!("CARGO_PKG_VERSION")
            )),
            "info series missing: {text}"
        );
        assert!(
            text.contains("meta_erp_db_backend{backend=\"sqlite\"} 1"),
            "backend series missing: {text}"
        );
    }

    #[test]
    fn uptime_is_sane() {
        // On this Linux VM the /proc path is used; either way the
        // value is a small non-negative number of seconds.
        assert!(uptime_seconds() < 3600 * 24 * 365);
    }
}
