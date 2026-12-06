//! Step 5.1 — built-in MCP server (Model Context Protocol) over stdio.
//!
//! Pure Rust, no extra crates: newline-delimited JSON-RPC 2.0 on stdin/stdout.
//! Run: `./meta-erp --mcp [schema.yaml]`
//! AI clients (Cursor, Claude Desktop, Windsurf, Muse) connect via stdio.
//!
//! Protocol (MCP 2024-11-05):
//!   client -> initialize { protocolVersion, capabilities, clientInfo }
//!   server -> { protocolVersion, capabilities: { tools: {} },
//!               serverInfo: { name: "meta-erp", version } }
//!   client -> notifications/initialized (no reply)
//!   client -> tools/list   -> the 5 tools below
//!   client -> tools/call { name, arguments } -> { content: [{type: "text", text}], isError? }
//!   client -> ping -> {}
//!
//! IMPORTANT: nothing is ever written to stdout except JSON-RPC replies —
//! logs go to stderr (see main.rs), or the client's parser breaks.
//!
//! v1.0, block 2 (security) — token auth + read-only mode:
//!   - When a token is set, EVERY JSON-RPC request must carry
//!     `params._token` equal to it, else JSON-RPC error -32001
//!     "unauthorized" (notifications have no id, so they get no
//!     reply and are simply ignored when the token is wrong).
//!   - When read-only mode is on, the mutating tool
//!     (`create_and_post_document` — the only tool that writes) is
//!     rejected with JSON-RPC error -32002 "read-only mode".
//!   - The flags come from env vars here (`MCP_TOKEN`,
//!     `MCP_READONLY=1`) because main.rs is owned by the
//!     coordinator; the canonical entry point for CLI wiring is
//!     `run_mcp_with_flags` (see below).

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{json, Value as JsonValue};
use sqlx::SqlitePool;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::db;
use crate::error::ApiError;
use crate::metadata::{EntityKind, Schema};
use crate::values::{coerce_fields, DynValue};

const PROTOCOL_VERSION: &str = "2024-11-05";

/// Run the MCP server until stdin closes. Reads the block-2 flags
/// from the environment — `MCP_TOKEN` (empty/unset = no auth) and
/// `MCP_READONLY=1` — and delegates to `run_mcp_with_flags`.
pub async fn run_mcp(
    schema: Arc<Schema>,
    pool: SqlitePool,
    scripts_dir: PathBuf,
    plugins: Arc<crate::plugins::PluginSet>,
) -> anyhow::Result<()> {
    let token = std::env::var("MCP_TOKEN")
        .ok()
        .filter(|t| !t.trim().is_empty());
    let readonly = std::env::var("MCP_READONLY")
        .map(|v| v == "1")
        .unwrap_or(false);
    run_mcp_with_flags(schema, pool, scripts_dir, plugins, token, readonly).await
}

/// Run the MCP server until stdin closes, with explicit security
/// flags. This is the signature the coordinator wires the CLI flags
/// to (main.rs):
///   mcp::run_mcp_with_flags(schema, pool, scripts_dir, plugins,
///                             mcp_token, mcp_readonly).await?;
/// where `mcp_token: Option<String>` comes from `--mcp-token <tok>`
/// and `mcp_readonly: bool` from `--mcp-readonly`. Until that wiring
/// lands, `run_mcp` (above) supplies the same values from env vars.
pub async fn run_mcp_with_flags(
    schema: Arc<Schema>,
    pool: SqlitePool,
    scripts_dir: PathBuf,
    plugins: Arc<crate::plugins::PluginSet>,
    token: Option<String>,
    readonly: bool,
) -> anyhow::Result<()> {
    if token.is_some() {
        eprintln!("MCP: token auth on (params._token required)");
    }
    if readonly {
        eprintln!("MCP: read-only mode on (mutating tools rejected)");
    }
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(response) =
            handle_message(&schema, &pool, &scripts_dir, &plugins, token.as_deref(), readonly, line).await
        {
            out.write_all(response.as_bytes()).await?;
            out.write_all(b"\n").await?;
            out.flush().await?;
        }
    }
    Ok(())
}

/// Handle one JSON-RPC message. Returns None for notifications (no reply).
async fn handle_message(
    schema: &Arc<Schema>,
    pool: &SqlitePool,
    scripts_dir: &PathBuf,
    plugins: &Arc<crate::plugins::PluginSet>,
    token: Option<&str>,
    readonly: bool,
    line: &str,
) -> Option<String> {
    let msg: JsonValue = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(_) => return Some(error_response(JsonValue::Null, -32700, "Parse error")),
    };
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    // A message without "id" is a notification: never reply to it.
    let Some(id) = msg.get("id").cloned() else {
        return None;
    };
    if method.is_empty() {
        return Some(error_response(id, -32600, "Invalid Request: no method"));
    }
    // v1.0, block 2: when a token is set, every request must carry
    // params._token equal to it — otherwise -32001 "unauthorized".
    if let Some(expected) = token {
        let supplied = msg
            .get("params")
            .and_then(|p| p.get("_token"))
            .and_then(|t| t.as_str())
            .unwrap_or("");
        if supplied != expected {
            return Some(error_response(id, -32001, "unauthorized"));
        }
    }
    // v1.0, block 2: read-only mode rejects the mutating tool with
    // -32002 "read-only mode". (create_and_post_document is the only
    // tool that writes; the rest are reads.)
    if readonly
        && method == "tools/call"
        && msg
            .get("params")
            .and_then(|p| p.get("name"))
            .and_then(|n| n.as_str())
            == Some("create_and_post_document")
    {
        return Some(error_response(id, -32002, "read-only mode"));
    }
    match method {
        "initialize" => {
            let client_version = msg
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .and_then(|v| v.as_str())
                .unwrap_or(PROTOCOL_VERSION);
            Some(result_response(
                id,
                json!({
                    "protocolVersion": client_version,
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "meta-erp",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                }),
            ))
        }
        "ping" => Some(result_response(id, json!({}))),
        "tools/list" => Some(result_response(id, json!({ "tools": tool_defs() }))),
        "tools/call" => {
            let params = msg.get("params").cloned().unwrap_or(JsonValue::Null);
            let name = params
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("")
                .to_string();
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            Some(result_response(
                id,
                call_tool(schema, pool, scripts_dir, plugins, &name, &args).await,
            ))
        }
        _ => Some(error_response(id, -32601, "Method not found")),
    }
}

fn result_response(id: JsonValue, result: JsonValue) -> String {
    serde_json::to_string(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
        .unwrap_or_else(|_| "{\"jsonrpc\":\"2.0\",\"error\":{\"code\":-32603,\"message\":\"Internal error\"}}".to_string())
}

fn error_response(id: JsonValue, code: i64, message: &str) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    }))
    .unwrap_or_else(|_| "{\"jsonrpc\":\"2.0\",\"error\":{\"code\":-32603,\"message\":\"Internal error\"}}".to_string())
}

/// The five tools exposed to AI clients.
fn tool_defs() -> JsonValue {
    json!([
        {
            "name": "get_schema",
            "description": "Return the current schema.yaml: all catalogs, documents (with lines), registers with their fields and types, and enums with their allowed values. Call this first to learn what exists.",
            "inputSchema": { "type": "object", "properties": {} },
        },
        {
            "name": "list_records",
            "description": "List rows of a catalog or document (documents include their lines). Use get_schema first to see entity names and fields.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity": { "type": "string", "description": "Catalog or document name, e.g. products, clients, sales_invoice" },
                    "limit": { "type": "integer", "description": "Max rows to return (default 100, max 1000)" },
                },
                "required": ["entity"],
            },
        },
        {
            "name": "create_and_post_document",
            "description": "Create a document AND post it immediately (one transaction). Use this for a natural-language business command once you parsed it: resolve names to IDs with list_records first, then pass header fields and lines. Reference fields take IDs, not names. Returns the posting summary {document, id, posted: true, movements}. If stock is insufficient the whole operation rolls back and an error is returned.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "doc": { "type": "string", "description": "Document name, e.g. goods_receipt, sales_invoice" },
                    "fields": { "type": "object", "description": "Header fields, e.g. {\"warehouse\": \"<id>\", \"client\": \"<id>\"}" },
                    "lines": { "type": "array", "items": { "type": "object" }, "description": "Tabular lines, e.g. [{\"product\": \"<id>\", \"quantity\": 5, \"price\": 1200}]" },
                },
                "required": ["doc", "fields"],
            },
        },
        {
            "name": "get_stock_balance",
            "description": "Current warehouse balances: [{product, product_name, warehouse, warehouse_name, balance}]. Use it to check stock before a sale, or to answer 'how much do we have'.",
            "inputSchema": { "type": "object", "properties": {} },
        },
        {
            "name": "get_latest_record",
            "description": "Latest (most recent) record of an information register for the given dimension values — e.g. the current price of a product: {\"register\": \"price_history\", \"filter\": {\"product\": \"<id>\"}}. Returns the record, or null when there is none.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "register": { "type": "string", "description": "Information register name, e.g. price_history" },
                    "filter": { "type": "object", "description": "Dimension values to match, e.g. {\"product\": \"<id>\"}" },
                },
                "required": ["register"],
            },
        },
    ])
}

fn text_result(text: String) -> JsonValue {
    json!({ "content": [{ "type": "text", "text": text }] })
}

fn error_result(message: String) -> JsonValue {
    json!({ "content": [{ "type": "text", "text": format!("Error: {}", message) }], "isError": true })
}

async fn call_tool(
    schema: &Arc<Schema>,
    pool: &SqlitePool,
    scripts_dir: &PathBuf,
    plugins: &Arc<crate::plugins::PluginSet>,
    name: &str,
    args: &JsonValue,
) -> JsonValue {
    match name {
        "get_schema" => text_result(
            serde_json::to_string_pretty(&json!({
                "catalogs": schema.catalogs,
                "documents": schema.documents,
                "registers": schema.registers,
                "enums": schema.enums,
            }))
            .unwrap_or_else(|_| "{}".to_string()),
        ),
        "get_latest_record" => match get_latest_record(schema, pool, args).await {
            Ok(text) => text_result(text),
            Err(e) => error_result(e.message),
        },
        "list_records" => match list_records(schema, pool, args).await {
            Ok(text) => text_result(text),
            Err(e) => error_result(e.message),
        },
        "create_and_post_document" => {
            match create_and_post(schema, pool, scripts_dir, plugins, args).await {
                Ok(text) => text_result(text),
                Err(e) => error_result(e.message),
            }
        }
        "get_stock_balance" => match db::stock_report(pool, schema, None).await {
            Ok(rows) => text_result(
                serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".to_string()),
            ),
            Err(e) => error_result(e.message),
        },
        _ => error_result(format!("unknown tool '{}'", name)),
    }
}

async fn list_records(
    schema: &Arc<Schema>,
    pool: &SqlitePool,
    args: &JsonValue,
) -> Result<String, ApiError> {
    let entity_name = args
        .get("entity")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::bad_request("list_records needs an 'entity' argument"))?;
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(100)
        .clamp(1, 1000) as usize;
    let entity = crate::metadata::resolve_entity(schema, entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    let mut rows = db::list_rows(pool, &entity).await?;
    rows.truncate(limit);
    if entity.kind == EntityKind::Document {
        for row in &mut rows {
            let id = row
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let lines = db::get_lines(pool, &entity, &id).await?;
            if let JsonValue::Object(map) = row {
                map.insert("lines".to_string(), JsonValue::Array(lines));
            }
        }
    }
    Ok(serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".to_string()))
}

/// Latest record of an information register (step 7.2).
async fn get_latest_record(
    schema: &Arc<Schema>,
    pool: &SqlitePool,
    args: &JsonValue,
) -> Result<String, ApiError> {
    use crate::metadata::RegisterType;
    let register_name = args
        .get("register")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::bad_request("get_latest_record needs a 'register' argument"))?;
    let register = crate::metadata::resolve_register(schema, register_name)
        .ok_or_else(|| ApiError::not_found(format!("register '{}' not found", register_name)))?;
    if register.register_type != RegisterType::Information {
        return Err(ApiError::bad_request(format!(
            "register '{}' is not an information register",
            register_name
        )));
    }
    let mut filters = std::collections::HashMap::new();
    if let Some(JsonValue::Object(obj)) = args.get("filter") {
        for (k, v) in obj {
            let s = match v {
                JsonValue::String(s) => s.clone(),
                other => other.to_string(),
            };
            filters.insert(k.clone(), s);
        }
    }
    let row = db::latest_info_row(pool, register, &filters).await?;
    Ok(serde_json::to_string_pretty(&row).unwrap_or_else(|_| "null".to_string()))
}

/// Create a document from structured arguments, then post it right away.
async fn create_and_post(
    schema: &Arc<Schema>,
    pool: &SqlitePool,
    scripts_dir: &PathBuf,
    plugins: &Arc<crate::plugins::PluginSet>,
    args: &JsonValue,
) -> Result<String, ApiError> {
    let doc_name = args
        .get("doc")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::bad_request("create_and_post_document needs a 'doc' argument"))?;
    let fields_obj = args
        .get("fields")
        .and_then(|v| v.as_object())
        .ok_or_else(|| ApiError::bad_request("'fields' must be an object"))?;
    let entity = crate::metadata::resolve_entity(schema, doc_name)
        .filter(|e| e.kind == EntityKind::Document)
        .ok_or_else(|| ApiError::not_found(format!("document '{}' not found", doc_name)))?;

    let fields = coerce_fields(&entity.fields, fields_obj, &["id", "date"])
        .map_err(ApiError::bad_request)?;
    crate::values::validate_enum_fields(schema, &entity.fields, &fields)
        .map_err(ApiError::bad_request)?;
    let mut lines: Vec<Vec<(String, DynValue)>> = vec![];
    if let Some(JsonValue::Array(arr)) = args.get("lines") {
        for (i, item) in arr.iter().enumerate() {
            let line_obj = item
                .as_object()
                .ok_or_else(|| ApiError::bad_request(format!("lines[{}] must be an object", i)))?;
            let line_fields = coerce_fields(&entity.lines, line_obj, &[])
                .map_err(|e| ApiError::bad_request(format!("lines[{}]: {}", i, e)))?;
            crate::values::validate_enum_fields(schema, &entity.lines, &line_fields)
                .map_err(|e| ApiError::bad_request(format!("lines[{}]: {}", i, e)))?;
            lines.push(line_fields);
        }
    }

    let id = fields_obj
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let date = fields_obj
        .get("date")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    // The row, its lines and the audit entry (step 8.3) are written in
    // one transaction — a failed line never leaves a bare header, and
    // the audit trail never misses a create. (MCP has no user, so the
    // audit entry's username is NULL.)
    let mut tx = pool.begin().await?;
    let created: Result<(), ApiError> = async {
        db::insert_row(&mut *tx, &entity, &id, &fields, date.as_deref()).await?;
        for (i, line_fields) in lines.iter().enumerate() {
            db::insert_line(&mut *tx, &entity, &id, i as i64, line_fields).await?;
        }
        let mut created_row = db::get_row(&mut *tx, &entity, &id)
            .await?
            .ok_or_else(|| ApiError::internal("created row vanished"))?;
        if let JsonValue::Object(map) = &mut created_row {
            let doc_lines = db::get_lines(&mut *tx, &entity, &id).await?;
            map.insert("lines".to_string(), JsonValue::Array(doc_lines));
        }
        db::audit_log(
            &mut tx,
            &entity.name,
            &id,
            "create",
            None,
            None,
            Some(&created_row),
        )
        .await?;
        Ok(())
    }
    .await;
    match created {
        Ok(()) => tx.commit().await?,
        Err(e) => {
            let _ = tx.rollback().await;
            return Err(e);
        }
    }
    let summary =
        crate::posting::post_document(pool, schema, scripts_dir, plugins, doc_name, &id).await?;
    Ok(serde_json::to_string_pretty(&summary).unwrap_or_else(|_| "{}".to_string()))
}
