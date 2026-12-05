mod api;
mod db;
mod error;
mod mcp;
mod metadata;
mod posting;
mod seed;
mod ui;
mod values;

use std::path::PathBuf;
use std::sync::Arc;

use axum::{extract::State, response::Html, routing::{get, post}, Json, Router};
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
    //   meta-erp --help
    // Env: DATABASE_URL (default: sqlite:data.db), PORT (default: 3000)
    let mut mcp_mode = false;
    let mut seed_flag = false;
    let mut schema_path = "schema.yaml".to_string();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--mcp" => mcp_mode = true,
            "--seed" => seed_flag = true,
            "--help" | "-h" => {
                println!("meta-erp — metadata-driven ERP, single binary");
                println!("  meta-erp [schema.yaml]        web server on http://0.0.0.0:3000");
                println!("  meta-erp --mcp [schema.yaml]  MCP server over stdio (JSON-RPC 2.0)");
                println!("  meta-erp --seed [schema.yaml] create demo data if the database is empty");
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

    let database_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite:data.db".to_string());
    let pool = db::create_pool(&database_url).await?;
    db::init_from_schema(&pool, &schema).await?;
    tracing::info!("SQLite tables created from schema ({})", database_url);

    // Posting scripts live next to the schema file, so examples/ configs
    // (examples/retail-shop/schema.yaml + scripts/) work as-is.
    let scripts_dir = std::path::Path::new(&schema_path)
        .parent()
        .map(|p| p.join("scripts"))
        .unwrap_or_else(|| PathBuf::from("scripts"));

    let schema = Arc::new(schema);

    // Step 6.1: demo data for an empty database (safe to repeat).
    if seed_flag {
        seed::seed_if_empty(&pool, &schema, &scripts_dir).await?;
    }

    // Step 5.1: MCP mode — stdio JSON-RPC, no web server.
    if mcp_mode {
        tracing::info!("Meta-ERP MCP server on stdio");
        mcp::run_mcp(schema, pool, scripts_dir).await?;
        return Ok(());
    }

    let state = api::ApiState {
        schema,
        pool,
        scripts_dir,
    };

    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        // Step 1: schema as JSON.
        .route("/api/schema", get(schema_handler))
        // Step 3: posting + stock report. Step 4.1: unposting.
        .route("/api/reports/stock", get(api::stock_report))
        // Step 7.2: latest record of an information register.
        .route("/api/registers/{name}/latest", get(api::latest_register_row))
        .route(
            "/api/documents/{doc}/{id}/post",
            post(api::post_document),
        )
        .route(
            "/api/documents/{doc}/{id}/unpost",
            post(api::unpost_document),
        )
        // Step 2: dynamic CRUD — one handler for every entity in schema.yaml.
        .route("/api/{entity}", get(api::list_entities).post(api::create_entity))
        .route("/api/{entity}/{id}", get(api::get_entity))
        // Step 2: auto-generated HTMX UI fragments. Step 4.2: line rows.
        // Step 5.2: dashboard.
        .route("/ui/menu", get(ui::menu))
        .route("/ui/dashboard", get(ui::dashboard_fragment))
        .route("/ui/reports/stock", get(ui::stock_report_fragment))
        .route("/ui/{entity}/line-row", get(ui::line_row))
        .route(
            "/ui/{entity}",
            get(ui::entity_fragment).post(ui::create_entity_form),
        )
        .route("/ui/{entity}/{id}", get(ui::entity_detail))
        .route("/ui/{entity}/{id}/lines", post(ui::add_line_form))
        .route("/ui/{entity}/{id}/post", post(ui::post_document_form))
        .route("/ui/{entity}/{id}/unpost", post(ui::unpost_document_form))
        .route("/", get(index_handler))
        .with_state(state);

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
        "catalogs": state.schema.catalogs,
        "documents": state.schema.documents,
        "registers": state.schema.registers,
        "enums": state.schema.enums,
    }))
}

async fn index_handler() -> Html<&'static str> {
    Html(include_str!("../static/index.html"))
}
