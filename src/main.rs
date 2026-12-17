mod anomaly;
mod api;
mod approval;
mod auth;
mod based_on;
mod bank_client;
mod configurator;
mod db;
mod error;
mod esf;
mod fifo;
mod i18n;
mod import_1c;
mod jobs;
mod mcp;
mod metadata;
mod metrics;
mod openapi;
mod outbox;
mod payroll;
mod plugins;
mod posting;
mod report_designer;
mod receipt;
mod seed;
mod security;
mod system;
mod ui;
mod uz_payments;
mod uz_tax;
mod values;

use std::path::PathBuf;
use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse},
    routing::{delete, get, post},
    Json, Router,
};
use rust_embed::RustEmbed;

/// Static UI assets embedded into the binary (v0.5.0): app.css, the
/// vendored htmx + uPlot builds — the whole UI works 100% offline.
#[derive(RustEmbed)]
#[folder = "static/"]
struct StaticAssets;

async fn static_handler(Path(path): Path<String>) -> impl IntoResponse {
    match StaticAssets::get(&path) {
        Some(file) => {
            let mime = match path.rsplit('.').next() {
                Some("css") => "text/css",
                Some("js") => "application/javascript",
                Some("png") => "image/png",
                Some("html") => "text/html",
                Some("svg") => "image/svg+xml",
                _ => "application/octet-stream",
            };
            // Block 2: vendored assets never change per binary, so
            // browsers and proxies may cache them forever.
            (
                [
                    (axum::http::header::CONTENT_TYPE, mime),
                    (
                        axum::http::header::CACHE_CONTROL,
                        "public, max-age=31536000, immutable",
                    ),
                ],
                file.data,
            )
                .into_response()
        }
        None => (StatusCode::NOT_FOUND, "static file not found").into_response(),
    }
}
use serde_json::json;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Logs go to stderr: in --mcp mode stdout carries pure JSON-RPC,
    // and a single log line there would break the client's parser.
    tracing_subscriber::fmt().with_writer(std::io::stderr).init();

    // Usage:
    //   meta-erp [schema.yaml]              web server (default schema.yaml)
    //   meta-erp --mcp [schema.yaml]        MCP server over stdio (step 5.1)
    //   meta-erp --seed [schema.yaml]       create demo data if the DB is empty (step 6.1)
    //   meta-erp --db <url> [schema.yaml]   use this database instead of DATABASE_URL (block 2)
    //   meta-erp --mcp-token <tok> --mcp-readonly   MCP auth + read-only mode (block 2)
    //   meta-erp plugin install <source> [--name <n> --version <v>] [--force] [schema.yaml]
    //   meta-erp plugin list [schema.yaml]           WASM plugin management (block 4)
    //   meta-erp plugin uninstall <name> [schema.yaml]
    //   meta-erp --help
    // Env: DATABASE_URL (default: sqlite:data.db), PORT (default: 3000)
    // Step 7.3: when schema.yaml declares roles:, the web UI and the API
    // require a login (/login, or POST /api/login for a Bearer token);
    // without roles: the system runs open, like v0.1.0.
    // Block 4 (v1.0): the `plugin` subcommand manages WASM plugins
    // (install / list / uninstall) and needs no schema, database or
    // server — it only needs the schema path to find `plugins/`.
    // Dispatch it before the server argument parsing below.
    if std::env::args().nth(1).as_deref() == Some("plugin") {
        return plugins::run_plugin_cli(std::env::args().skip(2).collect()).await;
    }

    let mut mcp_mode = false;
    let mut seed_flag = false;
    let mut db_url: Option<String> = None;
    let mut mcp_token: Option<String> = None;
    let mut mcp_readonly = false;
    let mut schema_path = "schema.yaml".to_string();
    let mut args = std::env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mcp" => mcp_mode = true,
            "--seed" => seed_flag = true,
            // Block 2: --db overrides DATABASE_URL (a Postgres URL
            // needs the flag or the env var; there is no fallback —
            // an unreachable server fails startup, see create_pool).
            "--db" => {
                db_url = Some(args.next().ok_or_else(|| {
                    anyhow::anyhow!(
                        "--db needs a database URL, e.g. --db postgres://user:pass@localhost:5432/meta_erp"
                    )
                })?);
            }
            // Block 2: MCP token auth + read-only mode. Both also
            // readable from env (MCP_TOKEN, MCP_READONLY=1); the CLI
            // flag wins when both are given.
            "--mcp-token" => {
                mcp_token = Some(args.next().ok_or_else(|| {
                    anyhow::anyhow!("--mcp-token needs a token value")
                })?);
            }
            "--mcp-readonly" => mcp_readonly = true,
            "--help" | "-h" => {
                println!("meta-erp — metadata-driven ERP, single binary");
                println!("  meta-erp [schema.yaml]        web server on http://0.0.0.0:3000");
                println!("  meta-erp --mcp [schema.yaml]  MCP server over stdio (JSON-RPC 2.0)");
                println!("  meta-erp --seed [schema.yaml] create demo data if the database is empty");
                println!("  meta-erp --db <url> [schema.yaml]  use this database (overrides DATABASE_URL)");
                println!("  meta-erp --mcp-token <tok>         MCP: require params._token on every request");
                println!("  meta-erp --mcp-readonly            MCP: reject mutating tools");
                println!("  meta-erp plugin install <source> [--name <n> --version <v>] [--force] [schema.yaml]");
                println!("  meta-erp plugin list [schema.yaml]");
                println!("  meta-erp plugin uninstall <name> [schema.yaml]");
                println!("  (plugin sources: a directory with plugin.toml, a .wasm file, or an http(s) URL to a .wasm)");
                println!("  DATABASE_URL=sqlite:data.db   (default)");
                println!("  PORT=3000                     (default)");
                return Ok(());
            }
            other if !other.starts_with('-') => schema_path = other.to_string(),
            other => {
                eprintln!("unknown argument: {}", other);
                return Ok(());
            }
        }
    }
    let schema = metadata::load_schema(&schema_path)?;
    tracing::info!(
        "Schema loaded from {}: {} catalogs, {} documents, {} registers",
        schema_path,
        schema.catalogs.len(),
        schema.documents.len(),
        schema.registers.len()
    );

    // Block 2: --db wins over DATABASE_URL; DATABASE_URL wins over
    // the sqlite:data.db default.
    let database_url = db_url
        .or_else(|| std::env::var("DATABASE_URL").ok())
        .unwrap_or_else(|| "sqlite:data.db".to_string());
    let pool = db::create_pool(&database_url).await?;
    // Never log the raw URL: a Postgres URL carries the password.
    // The backend kind is what matters here; the SQLite path is
    // safe to show (it is a local file, no credentials).
    if db::backend() == db::DbKind::Sqlite {
        tracing::info!("Database backend: SQLite ({})", database_url);
    } else {
        tracing::info!("Database backend: PostgreSQL");
    }
    db::init_from_schema(&pool, &schema).await?;
    tracing::info!(
        "Database tables created from schema (backend: {:?})",
        db::backend()
    );

    // Step 7.3: default users (admin/admin, cashier/cashier) for the
    // roles the schema defines — created at startup, so a fresh DB
    // started without --seed still has someone who can log in.
    if schema.auth_enabled() {
        auth::ensure_default_users(&pool, &schema).await?;
        tracing::info!("RBAC on: {} role(s) — login at /login", schema.roles.len());
    }

    // Posting scripts live next to the schema file, so examples/ configs
    // (examples/retail-shop/schema.yaml + scripts/) work as-is.
    let scripts_dir = std::path::Path::new(&schema_path)
        .parent()
        .map(|p| p.join("scripts"))
        .unwrap_or_else(|| PathBuf::from("scripts"));

    // Step 9.5: WASM plugins live in plugins/ next to schema.yaml.
    // A bad plugin fails startup loudly (see plugins::PluginSet::load).
    // The directory resolution lives in plugins::plugins_dir_for_schema
    // (shared with the `plugin` install command — one definition).
    let plugins_dir = crate::plugins::plugins_dir_for_schema(&schema_path);
    let plugins = crate::plugins::PluginSet::load(&plugins_dir)?;
    if !plugins.is_empty() {
        tracing::info!("WASM plugins: {} loaded", plugins.count());
    }

    let schema = Arc::new(schema);

    // Step 6.1: demo data for an empty database (safe to repeat).
    if seed_flag {
        seed::seed_if_empty(&pool, &schema, &scripts_dir, &plugins).await?;
    }

    // Step 5.1: MCP mode — stdio JSON-RPC, no web server.
    // Block 2: --mcp-token / --mcp-readonly (CLI wins over env).
    if mcp_mode {
        tracing::info!("Meta-ERP MCP server on stdio");
        let token = mcp_token.or_else(|| {
            std::env::var("MCP_TOKEN")
                .ok()
                .filter(|t| !t.trim().is_empty())
        });
        let readonly = mcp_readonly
            || std::env::var("MCP_READONLY").map(|v| v == "1").unwrap_or(false);
        mcp::run_mcp_with_flags(schema, pool, scripts_dir, plugins, token, readonly).await?;
        return Ok(());
    }

    // The backup job needs the SQLite file path (DATABASE_URL without
    // the sqlite: prefix).
    let database_path = database_url
        .strip_prefix("sqlite:")
        .unwrap_or(&database_url)
        .to_string();

    let state = api::ApiState {
        // Hot-reloadable schema store (v1.0): the configurator swaps
        // the Arc inside; handlers snapshot it per request.
        schema: Arc::new(std::sync::RwLock::new(schema)),
        pool,
        schema_path: schema_path.clone(),
        scripts_dir,
        sessions: auth::new_sessions(),
        database_path,
        // Step 8.4: the webhook worker's HTTP client (10 s per attempt).
        http: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new()),
        // Step 9.5: the WASM plugins.
        plugins,
    };

    let app = Router::new()
        // Block 2: observability — /health + Prometheus /metrics.
        .route("/health", get(metrics::health_handler))
        .route("/metrics", get(metrics::metrics_handler))
        // Step 10.0: static UI assets embedded in the binary (offline).
        .route("/static/{*path}", get(static_handler))
        // Step 7.3: login / logout.
        .route("/login", get(auth::login_page).post(auth::login_form))
        .route("/api/login", post(auth::login_api))
        .route("/logout", post(auth::logout))
        // Block 2: forced password change + 2FA TOTP.
        .route("/ui/change-password", get(auth::change_password_page))
        .route("/api/change-password", post(auth::change_password_api))
        .route("/api/users/{username}/reset-password", post(auth::reset_password_api))
        .route("/api/2fa/setup", post(auth::twofa_setup))
        .route("/api/2fa/verify", post(auth::twofa_verify))
        .route("/api/2fa/disable", post(auth::twofa_disable))
        // Step 1: schema as JSON.
        .route("/api/schema", get(schema_handler))
        // v1.0, block 4: OpenAPI spec (generated from the live schema)
        // + the interactive docs page.
        .route("/api/openapi.json", get(openapi::openapi_json))
        .route("/api/docs", get(openapi::docs_page))
        // Visual Configurator (v1.0, block 1): schema editing API.
        .route("/api/configurator/schema", get(configurator::get_schema).post(configurator::set_schema))
        .route("/api/configurator/catalog", post(configurator::add_catalog))
        .route("/api/configurator/document", post(configurator::add_document))
        .route("/api/configurator/enum", post(configurator::add_enum))
        .route("/api/configurator/field", post(configurator::add_field))
        // BUG-16: documented alias clients use for the same
        // {kind, entity, field} payload.
        .route("/api/configurator/entity", post(configurator::add_field))
        .route("/api/configurator/template", post(configurator::add_template))
        .route("/api/configurator/{kind}/{name}", delete(configurator::delete_item))
        // v1.0, block 2: 1C exchange import (XML/CSV).
        .route("/api/import/1c", post(import_1c::import_1c))
        // Step 3: posting + stock report. Step 4.1: unposting.
        .route("/api/reports/stock", get(api::stock_report))
        // Step 10.3: CSV exports.
        .route("/api/reports/stock/export.csv", get(api::export_stock_csv))
        .route(
            "/api/reports/trial-balance/export.csv",
            get(api::export_trial_balance_csv),
        )
        .route("/api/reports/cogs/export.csv", get(api::export_cogs_csv))
        .route(
            "/api/reports/custom/{name}/export.csv",
            get(api::export_custom_report_csv),
        )
        .route("/api/{entity}/export.csv", get(api::export_entity_csv))
        // Step 8.2: trial balance (double-entry ledger).
        .route("/api/reports/trial-balance", get(api::trial_balance))
        // Step 9.1: FIFO costing report.
        .route("/api/reports/cogs", get(api::cogs_report))
        // v1.0, block 1: WMS batches report (FEFO order, ?days= filter).
        .route("/api/reports/batches", get(based_on::batches_report))
        // Step 9.4: declarative reports (1C SKD analog).
        .route("/api/reports/custom/{name}", get(api::custom_report))
        // v1.0, block 1: report designer — filters, pivot, chart,
        // drill-down (report_designer.rs) + saved filter variants.
        .route(
            "/api/reports/designer/{name}",
            get(report_designer::designer_report),
        )
        .route(
            "/api/reports/designer/{name}/variants",
            get(report_designer::list_variants).post(report_designer::create_variant),
        )
        .route(
            "/api/reports/designer/{name}/variants/{id}",
            delete(report_designer::delete_variant),
        )
        // Step 9.2: chronological re-posting. Step 9.3: integrity check.
        .route("/api/system/repost-from", post(api::repost_from))
        .route("/api/system/verify-integrity", get(api::verify_integrity))
        // v1.0, block 3: AI approval queue + anomaly detector.
        .route("/api/documents/{doc}/propose", post(approval::propose_document))
        .route("/api/approval/queue", get(approval::list_queue))
        .route("/api/approval/{id}/approve", post(approval::approve_queue))
        .route("/api/approval/{id}/reject", post(approval::reject_queue))
        .route("/api/system/anomalies", get(anomaly::anomalies))
        // Uzbekistan payment webhooks are public (the provider
        // signature is the auth). The Bank-Client export below is
        // admin-only — it is a financial report, not a webhook.
        .route("/api/payments/click", post(uz_payments::click_webhook))
        .route("/api/payments/payme", post(uz_payments::payme_webhook))
        .route("/api/payments/uzum", post(uz_payments::uzum_webhook))
        .route("/api/payments/bank-client", get(uz_payments::bank_client_export))
        // Step 8.4: the transactional outbox.
        .route("/api/outbox", get(api::list_outbox))
        .route("/api/outbox/deliver", post(api::deliver_outbox_now))
        // Step 7.2: latest record of an information register.
        .route("/api/registers/{name}/latest", get(api::latest_register_row))
        // Step 7.4: scheduled jobs.
        .route("/api/jobs", get(api::list_jobs))
        .route("/api/jobs/{name}/run", post(api::run_job_now))
        .route(
            "/api/documents/{doc}/{id}/post",
            post(api::post_document),
        )
        .route(
            "/api/documents/{doc}/{id}/unpost",
            post(api::unpost_document),
        )
        // v1.0, block 1: create a document based on another one.
        .route(
            "/api/documents/{doc}/{id}/create-based-on/{target}",
            post(based_on::create_based_on),
        )
        // Step 2: dynamic CRUD — one handler for every entity in schema.yaml.
        .route("/api/{entity}", get(api::list_entities).post(api::create_entity))
        .route(
            "/api/{entity}/{id}",
            get(api::get_entity)
                .put(api::update_entity)
                .delete(api::delete_entity),
        )
        // Step 8.3: the audit trail of one row.
        .route("/api/audit/{entity}/{id}", get(api::get_audit))
        // BUG-05: ESF / e-invoice export for sales invoices.
        .route(
            "/api/sales_invoice/{id}/esf.json",
            get(api::esf_json_document),
        )
        .route(
            "/api/sales_invoice/{id}/esf.xml",
            get(api::esf_xml_document),
        )
        // Step 2: auto-generated HTMX UI fragments. Step 4.2: line rows.
        // Step 5.2: dashboard. Step 7.4: jobs page.
        // Step 10.2: COGS report, integrity page, outbox.
        // Step 10.3: print invoice.
        .route("/ui/menu", get(ui::menu))
        .route("/ui/dashboard", get(ui::dashboard_fragment))
        .route("/ui/reports/stock", get(ui::stock_report_fragment))
        .route("/ui/reports/trial-balance", get(ui::trial_balance_fragment))
        .route("/ui/reports/cogs", get(ui::cogs_fragment))
        .route("/ui/reports/custom/{name}", get(ui::custom_report_fragment))
        // v1.0, block 1: report designer page.
        .route(
            "/ui/reports/designer/{name}",
            get(report_designer::designer_page),
        )
        .route("/ui/system/verify", get(ui::verify_fragment))
        .route("/ui/outbox", get(ui::outbox_fragment))
        // v1.0, block 3: AI approval queue page.
        .route("/ui/approval", get(ui::approval_fragment))
        .route(
            "/ui/documents/{doc}/{id}/print",
            get(ui::print_invoice),
        )
        .route("/ui/jobs", get(ui::jobs_fragment))
        .route("/ui/jobs/{name}/run", post(ui::run_job_form))
        // Visual Configurator (v1.0, block 1).
        .route("/ui/configurator", get(configurator::configurator_page))
        .route("/ui/configurator/apply-yaml", post(configurator::apply_yaml_form))
        .route("/ui/{entity}/line-row", get(ui::line_row))
        .route(
            "/ui/{entity}",
            get(ui::entity_fragment).post(ui::create_entity_form),
        )
        .route("/ui/{entity}/{id}", get(ui::entity_detail))
        .route("/ui/{entity}/{id}/lines", post(ui::add_line_form))
        .route("/ui/{entity}/{id}/post", post(ui::post_document_form))
        .route("/ui/{entity}/{id}/unpost", post(ui::unpost_document_form))
        // v1.0, block 1: create-based-on from the document detail page.
        .route(
            "/ui/documents/{doc}/{id}/create-based-on/{target}",
            post(based_on::create_based_on_form),
        )
        .route("/", get(index_handler))
        // Step 7.3: auth middleware — every /api/* and /ui/* request is
        // authenticated + authorized here (open mode when the schema
        // has no roles:). Public paths (/health, /login, /api/login,
        // /logout) and the `/` redirect are handled inside it.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::auth_middleware,
        ))
        .with_state(state.clone());

    // Step 8.4: the webhook worker (web mode only). Always spawned: the
    // schema can gain webhooks at runtime (Visual Configurator), and a
    // worker that only started when the boot-time schema had webhooks
    // would leave those events queued until a restart. With no pending
    // rows each pass is one cheap SELECT.
    tracing::info!(
        "Webhooks: {} subscription(s) — outbox worker polling every 5 s",
        state.schema_snapshot().webhooks.len()
    );
    outbox::spawn_outbox_worker(state.clone());

    // Step 7.4: background jobs (web mode only). One scheduler task
    // reconciles against the live schema on every tick, so jobs added,
    // edited or removed at runtime take effect without a restart.
    tracing::info!(
        "Scheduled jobs: {}",
        state
            .schema_snapshot()
            .jobs
            .iter()
            .map(|j| j.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    jobs::spawn_jobs(state);

    let addr = format!(
        "0.0.0.0:{}",
        std::env::var("PORT").unwrap_or_else(|_| "3000".to_string())
    );
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("Meta-ERP listening on http://{}", addr);
    axum::serve(listener, app).await?;
    Ok(())
}

async fn schema_handler(State(state): State<api::ApiState>) -> Json<serde_json::Value> {
    Json(json!({
        "catalogs": state.schema_snapshot().catalogs,
        "documents": state.schema_snapshot().documents,
        "registers": state.schema_snapshot().registers,
        "enums": state.schema_snapshot().enums,
        "chart_of_accounts": state.schema_snapshot().chart_of_accounts,
        "reports": state.schema_snapshot().reports,
        "base_currency": state.schema_snapshot().base_currency,
        "print_templates": state.schema_snapshot().print_templates,
    }))
}

async fn index_handler(headers: HeaderMap) -> Html<String> {
    let lang = i18n::lang_from_headers(&headers);
    Html(i18n::render_shell(
        include_str!("../static/index.html"),
        lang,
    ))
}
