use std::collections::HashMap;

use axum::{
    extract::{Extension, Form, Path, Query, State},
    response::Html,
    Json,
};
use serde_json::Value as JsonValue;

use crate::api::ApiState;
use crate::db;
use crate::error::ApiError;
use crate::metadata::{EntityDef, EntityKind, FieldDef, Schema};
use crate::values::{coerce_str, DynValue};

/// Minimal HTML escaping — values from the DB must never break the page.
pub(crate) fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn err_html(message: &str) -> Html<String> {
    Html(format!(
        "<div class=\"error-box bg-red-100 border border-red-400 text-red-800 px-4 py-3 rounded\">Error: {}</div>",
        esc(message)
    ))
}

fn ok_html(message: &str) -> String {
    format!(
        "<div class=\"success-box bg-green-100 border border-green-400 text-green-800 px-4 py-3 rounded mb-3\">{}</div>",
        esc(message)
    )
}

fn fmt_value(col: &str, value: &JsonValue) -> String {
    if col == "posted" {
        return match value.as_i64() {
            Some(1) => "<span class=\"bg-green-100 text-green-800 px-2 py-0.5 rounded text-xs\">Posted</span>".to_string(),
            _ => "<span class=\"bg-slate-200 text-slate-700 px-2 py-0.5 rounded text-xs\">Draft</span>".to_string(),
        };
    }
    match value {
        JsonValue::Null => "<span class=\"text-slate-400\">—</span>".to_string(),
        JsonValue::String(s) => esc(s),
        other => esc(&other.to_string()),
    }
}

/// GET /ui/menu — left sidebar: all catalogs, documents, registers + reports.
/// Step 7.3: in auth mode only the entities this user may read are shown.
pub async fn menu(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
) -> Html<String> {
    let schema = &state.schema;
    let mut out = String::new();
    out.push_str(
        "<div class=\"space-y-4 text-sm\">\
         <a href=\"#\" class=\"block px-2 py-2 rounded bg-slate-800 text-white font-semibold\" hx-get=\"/ui/dashboard\" hx-target=\"#content\">Dashboard</a>",
    );
    let visible = |items: Vec<(String, String)>| -> Vec<(String, String)> {
        items
            .into_iter()
            .filter(|(name, _)| auth.can(schema, name, "read"))
            .collect()
    };
    out.push_str(&group_html(schema, "Catalogs", &visible(schema.catalogs.iter().map(|c| (c.name.clone(), c.label.clone())).collect::<Vec<_>>())));
    out.push_str(&group_html(schema, "Documents", &visible(schema.documents.iter().map(|d| (d.name.clone(), d.label.clone())).collect::<Vec<_>>())));
    out.push_str(&group_html(schema, "Registers", &visible(schema.registers.iter().map(|r| (r.name.clone(), r.label.clone())).collect::<Vec<_>>())));
    let mut reports = String::from(
        "<div><h3 class=\"font-semibold text-slate-500 uppercase text-xs mb-1\">Reports</h3>",
    );
    let stock_name = crate::metadata::stock_register(schema).map(|r| r.name);
    if stock_name
        .as_deref()
        .map(|n| auth.can(schema, n, "read"))
        .unwrap_or(true)
    {
        reports.push_str(
            "<a href=\"#\" class=\"block px-2 py-1 rounded hover:bg-slate-100\" hx-get=\"/ui/reports/stock\" hx-target=\"#content\">Stock balances</a>",
        );
    }
    // Step 8.2: trial balance, only when the schema has a ledger.
    let ledger_name = crate::metadata::accounting_register(schema).map(|r| r.name.clone());
    if let Some(ledger) = ledger_name {
        if auth.can(schema, &ledger, "read") {
            reports.push_str(
                "<a href=\"#\" class=\"block px-2 py-1 rounded hover:bg-slate-100\" hx-get=\"/ui/reports/trial-balance\" hx-target=\"#content\">Trial balance</a>",
            );
        }
    }
    // Step 9.4: declarative reports — one menu link each.
    for report in &schema.reports {
        let label = if report.label.is_empty() {
            &report.name
        } else {
            &report.label
        };
        reports.push_str(&format!(
            "<a href=\"#\" class=\"block px-2 py-1 rounded hover:bg-slate-100\" hx-get=\"/ui/reports/custom/{}\" hx-target=\"#content\">{}</a>",
            esc(&report.name),
            esc(label)
        ));
    }
    if auth.can(schema, "jobs", "read") {
        reports.push_str(
            "<a href=\"#\" class=\"block px-2 py-1 rounded hover:bg-slate-100\" hx-get=\"/ui/jobs\" hx-target=\"#content\">Scheduled jobs</a>",
        );
    }
    reports.push_str("</div>");
    out.push_str(&reports);
    out.push_str("</div>");
    Html(out)
}

fn group_html(_schema: &Schema, title: &str, items: &[(String, String)]) -> String {
    let mut s = format!(
        "<div><h3 class=\"font-semibold text-slate-500 uppercase text-xs mb-1\">{}</h3>",
        esc(title)
    );
    for (name, label) in items {
        let shown = if label.is_empty() { name } else { label };
        s.push_str(&format!(
            "<a href=\"#\" class=\"block px-2 py-1 rounded hover:bg-slate-100\" hx-get=\"/ui/{}\" hx-target=\"#content\">{}</a>",
            esc(name),
            esc(shown)
        ));
    }
    s.push_str("</div>");
    s
}

/// GET /ui/{entity} — table of rows + add form (auto-generated from schema).
pub async fn entity_fragment(
    State(state): State<ApiState>,
    Path(entity_name): Path<String>,
) -> Html<String> {
    match entity_fragment_inner(&state, &entity_name).await {
        Ok(html) => Html(html),
        Err(e) => err_html(&e.message),
    }
}

async fn entity_fragment_inner(state: &ApiState, entity_name: &str) -> Result<String, ApiError> {
    let entity = crate::metadata::resolve_entity(&state.schema, entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    let rows = db::list_rows(&state.pool, &entity).await?;

    let mut out = format!(
        "<h2 class=\"text-lg font-semibold mb-3\">{}</h2>",
        esc(&entity.label)
    );
    out.push_str(&table_html(state, &entity, &rows, true));

    if entity.kind == EntityKind::Register {
        if entity.register_type == crate::metadata::RegisterType::Information {
            // Step 7.2: information registers accept direct writes.
            // Periodic ones keep every dated record (price history).
            if entity.periodic {
                out.push_str(
                    "<p class=\"mt-3 text-xs text-slate-500\">Periodic information register — every dated record is kept; the latest value is the newest date.</p>",
                );
            }
            out.push_str(&add_form_html(state, &entity).await?);
        } else {
            out.push_str(
                "<p class=\"mt-3 text-xs text-slate-500\">Registers are written by document posting — no manual entry.</p>",
            );
        }
    } else {
        out.push_str(&add_form_html(state, &entity).await?);
    }
    Ok(out)
}

/// Render a rows table. `link_id` makes the id column open the detail view.
fn table_html(_state: &ApiState, entity: &EntityDef, rows: &[JsonValue], link_id: bool) -> String {
    let mut cols: Vec<String> = vec!["id".to_string()];
    if entity.kind == EntityKind::Document {
        cols.push("date".to_string());
        cols.push("posted".to_string());
    }
    if entity.kind == EntityKind::Register {
        cols.push("document_id".to_string());
        cols.push("date".to_string());
    }
    for f in &entity.fields {
        cols.push(f.name.clone());
    }

    let mut s = String::from("<div class=\"overflow-x-auto bg-white rounded shadow\"><table class=\"min-w-full text-sm\"><thead><tr class=\"bg-slate-50 text-left\">");
    for col in &cols {
        s.push_str(&format!("<th class=\"px-3 py-2 font-semibold\">{}</th>", esc(col)));
    }
    s.push_str("</tr></thead><tbody>");
    if rows.is_empty() {
        s.push_str(&format!(
            "<tr><td colspan=\"{}\" class=\"px-3 py-4 text-center text-slate-400\">No rows yet</td></tr>",
            cols.len()
        ));
    }
    for row in rows {
        s.push_str("<tr class=\"border-t hover:bg-slate-50\">");
        for col in &cols {
            let value = row.get(col).cloned().unwrap_or(JsonValue::Null);
            if link_id && col == "id" {
                let id = value.as_str().unwrap_or("");
                s.push_str(&format!(
                    "<td class=\"px-3 py-2\"><a href=\"#\" class=\"text-blue-600 hover:underline\" hx-get=\"/ui/{}/{}\" hx-target=\"#content\">{}</a></td>",
                    esc(&entity.name),
                    esc(id),
                    esc(id)
                ));
            } else {
                s.push_str(&format!(
                    "<td class=\"px-3 py-2\">{}</td>",
                    fmt_value(col, &value)
                ));
            }
        }
        s.push_str("</tr>");
    }
    s.push_str("</tbody></table></div>");
    s
}

/// Add form, inputs generated from the schema field types.
async fn add_form_html(state: &ApiState, entity: &EntityDef) -> Result<String, ApiError> {
    let mut s = format!(
        "<form hx-post=\"/ui/{}\" hx-target=\"#content\" class=\"mt-4 bg-white rounded shadow p-4 space-y-3\">",
        esc(&entity.name)
    );
    s.push_str("<h3 class=\"font-semibold\">Add new</h3>");
    s.push_str("<div class=\"grid grid-cols-2 gap-3\">");
    for field in &entity.fields {
        s.push_str(&format!(
            "<label class=\"block text-sm\"><span class=\"text-slate-600\">{}</span>{}</label>",
            esc(&field.name),
            input_html(state, field, &field.name).await?
        ));
    }
    s.push_str("</div>");
    if entity.kind == EntityKind::Document {
        // Tabular section (step 4.2): rows can be added in the creation
        // form itself. "+ Add Row" fetches one more row from the server;
        // the button replaces itself with the row + a new button.
        s.push_str("<h3 class=\"font-semibold mt-4\">Lines</h3>");
        s.push_str("<div id=\"lines\">");
        s.push_str(&line_row_html(state, entity, 0).await?);
        s.push_str("</div>");
        s.push_str(&format!(
            "<button id=\"add-row\" hx-get=\"/ui/{}/line-row?index=1\" hx-target=\"#add-row\" hx-swap=\"outerHTML\" type=\"button\" class=\"mt-2 bg-slate-600 text-white px-3 py-1 rounded text-sm\">+ Add Row</button>",
            esc(&entity.name)
        ));
    }
    s.push_str("<button class=\"bg-blue-600 text-white px-4 py-2 rounded text-sm\">Add</button>");
    s.push_str("</form>");
    Ok(s)
}

async fn input_html(state: &ApiState, field: &FieldDef, input_name: &str) -> Result<String, ApiError> {
    use crate::metadata::FieldType;
    let name = esc(input_name);
    Ok(match field.field_type {
        FieldType::Boolean => format!(
            "<input type=\"checkbox\" name=\"{}\" class=\"mt-1\">",
            name
        ),
        FieldType::Number => format!(
            "<input type=\"number\" step=\"any\" name=\"{}\" class=\"mt-1 block w-full border rounded px-2 py-1\">",
            name
        ),
        FieldType::Integer => format!(
            "<input type=\"number\" step=\"1\" name=\"{}\" class=\"mt-1 block w-full border rounded px-2 py-1\">",
            name
        ),
        FieldType::Reference => {
            let ref_name = field.reference.clone().unwrap_or_default();
            let options = reference_options(state, &ref_name).await?;
            let mut opts = String::from("<option value=\"\">—</option>");
            for (id, label) in options {
                opts.push_str(&format!(
                    "<option value=\"{}\">{}</option>",
                    esc(&id),
                    esc(&label)
                ));
            }
            format!(
                "<select name=\"{}\" class=\"mt-1 block w-full border rounded px-2 py-1\">{}</select>",
                name, opts
            )
        }
        FieldType::Enum => {
            // Step 7.1: enum fields render as a dropdown of the enum's
            // values (unknown enum falls back to a plain text input).
            let values = field
                .enum_name
                .as_deref()
                .and_then(|n| state.schema.find_enum(n))
                .map(|e| e.values.clone())
                .unwrap_or_default();
            let mut opts = String::from("<option value=\"\">—</option>");
            for v in values {
                opts.push_str(&format!(
                    "<option value=\"{}\">{}</option>",
                    esc(&v),
                    esc(&v)
                ));
            }
            format!(
                "<select name=\"{}\" class=\"mt-1 block w-full border rounded px-2 py-1\">{}</select>",
                name, opts
            )
        }
        _ => format!(
            "<input type=\"text\" name=\"{}\" class=\"mt-1 block w-full border rounded px-2 py-1\">",
            name
        ),
    })
}

/// (id, display label) options for a reference field's catalog.
async fn reference_options(
    state: &ApiState,
    catalog_name: &str,
) -> Result<Vec<(String, String)>, ApiError> {
    let Some(entity) = crate::metadata::resolve_entity(&state.schema, catalog_name) else {
        return Ok(vec![]);
    };
    let rows = db::list_rows(&state.pool, &entity).await?;
    Ok(rows
        .iter()
        .map(|row| {
            let id = row
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let label = row
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| id.clone());
            (id, label)
        })
        .collect())
}

/// One tabular-section row for the creation form (step 4.2).
/// Inputs are named lines[{index}][{field}] so the form handler can
/// rebuild the lines array from the flat form data.
async fn line_row_html(
    state: &ApiState,
    entity: &EntityDef,
    index: usize,
) -> Result<String, ApiError> {
    let mut s = String::from("<div class=\"grid grid-cols-3 gap-3\">");
    for field in &entity.lines {
        let input_name = format!("lines[{}][{}]", index, field.name);
        s.push_str(&format!(
            "<label class=\"block text-sm\"><span class=\"text-slate-600\">{}</span>{}</label>",
            esc(&field.name),
            input_html(state, field, &input_name).await?
        ));
    }
    s.push_str("</div>");
    Ok(s)
}

/// GET /ui/{entity}/line-row?index=N — one more empty row + a new
/// "+ Add Row" button with the next index (pure HTMX, no JS).
pub async fn line_row(
    State(state): State<ApiState>,
    Path(entity_name): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let index: usize = params.get("index").and_then(|v| v.parse().ok()).unwrap_or(0);
    match line_row_inner(&state, &entity_name, index).await {
        Ok(html) => Html(html),
        Err(e) => err_html(&e.message),
    }
}

async fn line_row_inner(
    state: &ApiState,
    entity_name: &str,
    index: usize,
) -> Result<String, ApiError> {
    let entity = crate::metadata::resolve_entity(&state.schema, entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    if entity.kind != EntityKind::Document {
        return Err(ApiError::bad_request("only documents have lines"));
    }
    let mut s = line_row_html(state, &entity, index).await?;
    s.push_str(&format!(
        "<button id=\"add-row\" hx-get=\"/ui/{}/line-row?index={}\" hx-target=\"#add-row\" hx-swap=\"outerHTML\" type=\"button\" class=\"mt-2 bg-slate-600 text-white px-3 py-1 rounded text-sm\">+ Add Row</button>",
        esc(&entity.name),
        index + 1
    ));
    Ok(s)
}

/// Rebuild document lines from flat form keys like lines[0][product].
fn parse_form_lines(
    form: &HashMap<String, String>,
    entity: &EntityDef,
) -> Result<Vec<Vec<(String, DynValue)>>, ApiError> {
    use std::collections::BTreeMap;
    let mut by_index: BTreeMap<usize, Vec<(String, DynValue)>> = BTreeMap::new();
    for (key, raw) in form {
        let Some(rest) = key.strip_prefix("lines[") else {
            continue;
        };
        let Some((idx_str, field_part)) = rest.split_once("][") else {
            continue;
        };
        let Ok(idx) = idx_str.parse::<usize>() else {
            continue;
        };
        let Some(field_name) = field_part.strip_suffix(']') else {
            continue;
        };
        let Some(field) = entity.lines.iter().find(|f| f.name == field_name) else {
            return Err(ApiError::bad_request(format!(
                "unknown line field '{}'",
                field_name
            )));
        };
        let value = coerce_str(field.field_type, raw)
            .map_err(|e| ApiError::bad_request(format!("line field '{}': {}", field.name, e)))?;
        by_index
            .entry(idx)
            .or_default()
            .push((field.name.clone(), value));
    }
    let mut lines = vec![];
    for (_idx, mut fields) in by_index {
        // Missing line fields become NULL, like header fields.
        for field in &entity.lines {
            if !fields.iter().any(|(n, _)| n == &field.name) {
                fields.push((field.name.clone(), DynValue::Null));
            }
        }
        lines.push(fields);
    }
    Ok(lines)
}

/// POST /ui/{entity} — create from an HTML form, then show the refreshed view.
/// Documents open their detail view (so lines can be added); others show the list.
pub async fn create_entity_form(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path(entity_name): Path<String>,
    Form(form): Form<HashMap<String, String>>,
) -> Html<String> {
    match create_entity_form_inner(&state, &entity_name, form, auth.username()).await {
        Ok(html) => Html(html),
        Err(e) => err_html(&e.message),
    }
}

async fn create_entity_form_inner(
    state: &ApiState,
    entity_name: &str,
    form: HashMap<String, String>,
    username: Option<&str>,
) -> Result<String, ApiError> {
    let entity = crate::metadata::resolve_entity(&state.schema, entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    // The row, its lines and the audit entry (step 8.3) are written in
    // one transaction, like the API create.
    let mut tx = state.pool.begin().await?;
    let result = create_form_in_tx(state, &mut tx, &entity, &form, username).await;
    let id = match result {
        Ok(id) => {
            tx.commit().await?;
            id
        }
        Err(e) => {
            let _ = tx.rollback().await;
            return Err(e);
        }
    };
    if entity.kind == EntityKind::Document {
        entity_detail_inner(state, &entity_name, &id).await
    } else {
        entity_fragment_inner(state, &entity_name).await
    }
}

async fn create_form_in_tx(
    state: &ApiState,
    tx: &mut db::Tx<'_>,
    entity: &EntityDef,
    form: &HashMap<String, String>,
    username: Option<&str>,
) -> Result<String, ApiError> {
    if entity.kind == EntityKind::Register {
        if entity.register_type != crate::metadata::RegisterType::Information {
            return Err(ApiError::bad_request(
                "registers are written by document posting, not by hand",
            ));
        }
        // Step 7.2: direct write into an information register.
        let mut fields: Vec<(String, DynValue)> = vec![];
        for field in &entity.fields {
            let raw = form.get(&field.name).map(|s| s.as_str()).unwrap_or("");
            let value = coerce_str(field.field_type, raw)
                .map_err(|e| ApiError::bad_request(format!("field '{}': {}", field.name, e)))?;
            fields.push((field.name.clone(), value));
        }
        crate::values::validate_enum_fields(&state.schema, &entity.fields, &fields)
            .map_err(ApiError::bad_request)?;
        let id = uuid::Uuid::new_v4().to_string();
        db::insert_register_row(&mut **tx, entity, &id, &fields, None, None).await?;
        let created = db::get_row(&mut **tx, entity, &id)
            .await?
            .ok_or_else(|| ApiError::internal("created row vanished"))?;
        db::audit_log(tx, &entity.name, &id, "create", username, None, Some(&created))
            .await?;
        return Ok(id);
    }
    let mut fields: Vec<(String, DynValue)> = vec![];
    for field in &entity.fields {
        let raw = form.get(&field.name).map(|s| s.as_str()).unwrap_or("");
        let value = coerce_str(field.field_type, raw)
            .map_err(|e| ApiError::bad_request(format!("field '{}': {}", field.name, e)))?;
        fields.push((field.name.clone(), value));
    }
    crate::values::validate_enum_fields(&state.schema, &entity.fields, &fields)
        .map_err(ApiError::bad_request)?;
    let id = uuid::Uuid::new_v4().to_string();
    let date = form.get("date").map(|s| s.as_str());
    db::insert_row(&mut **tx, entity, &id, &fields, date).await?;

    // Lines entered in the creation form itself (step 4.2).
    if entity.kind == EntityKind::Document {
        let lines = parse_form_lines(form, entity)?;
        for line_fields in &lines {
            crate::values::validate_enum_fields(&state.schema, &entity.lines, line_fields)
                .map_err(ApiError::bad_request)?;
        }
        for (i, line_fields) in lines.iter().enumerate() {
            db::insert_line(&mut **tx, entity, &id, i as i64, line_fields).await?;
        }
    }
    let created = crate::api::read_full_row(tx, entity, &id)
        .await?
        .ok_or_else(|| ApiError::internal("created row vanished"))?;
    db::audit_log(tx, &entity.name, &id, "create", username, None, Some(&created)).await?;
    Ok(id)
}

/// GET /ui/{entity}/{id} — detail view (documents: header + lines + add-line form).
pub async fn entity_detail(
    State(state): State<ApiState>,
    Path((entity_name, id)): Path<(String, String)>,
) -> Html<String> {
    match entity_detail_inner(&state, &entity_name, &id).await {
        Ok(html) => Html(html),
        Err(e) => err_html(&e.message),
    }
}

async fn entity_detail_inner(
    state: &ApiState,
    entity_name: &str,
    id: &str,
) -> Result<String, ApiError> {
    let entity = crate::metadata::resolve_entity(&state.schema, entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    let row = db::get_row(&state.pool, &entity, id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("{} '{}' not found", entity.name, id)))?;

    let mut out = format!(
        "<h2 class=\"text-lg font-semibold mb-3\">{} — {}</h2>",
        esc(&entity.label),
        esc(id)
    );
    // Key-value view of the header.
    out.push_str("<div class=\"bg-white rounded shadow p-4 mb-4\"><dl class=\"grid grid-cols-2 gap-2 text-sm\">");
    if let JsonValue::Object(map) = &row {
        for (k, v) in map {
            out.push_str(&format!(
                "<dt class=\"text-slate-500\">{}</dt><dd>{}</dd>",
                esc(k),
                fmt_value(k, v)
            ));
        }
    }
    out.push_str("</dl></div>");

    if entity.kind == EntityKind::Document {
        let posted = row.get("posted").and_then(|v| v.as_i64()).unwrap_or(0);
        let lines = db::get_lines(&state.pool, &entity, id).await?;
        out.push_str("<h3 class=\"font-semibold mb-2\">Lines</h3>");
        let mut line_entity = entity.clone();
        line_entity.fields = entity.lines.clone();
        out.push_str(&table_html(state, &line_entity, &lines, false));
        if posted == 0 {
            out.push_str(&add_line_form_html(state, &entity, id).await?);
            out.push_str(&format!(
                "<button hx-post=\"/ui/{}/{}/post\" hx-target=\"#content\" hx-confirm=\"Post this document?\" class=\"mt-4 bg-green-600 text-white px-4 py-2 rounded text-sm\">Post document</button>",
                esc(&entity.name),
                esc(id)
            ));
        } else {
            out.push_str("<p class=\"mt-4 text-sm text-green-700\">This document is posted.</p>");
            out.push_str(&format!(
                "<button hx-post=\"/ui/{}/{}/unpost\" hx-target=\"#content\" hx-confirm=\"Unpost this document? Its register movements will be deleted.\" class=\"mt-2 bg-amber-600 text-white px-4 py-2 rounded text-sm\">Unpost document</button>",
                esc(&entity.name),
                esc(id)
            ));
        }
    }
    Ok(out)
}

async fn add_line_form_html(
    state: &ApiState,
    entity: &EntityDef,
    id: &str,
) -> Result<String, ApiError> {
    let mut s = format!(
        "<form hx-post=\"/ui/{}/{}/lines\" hx-target=\"#content\" class=\"mt-4 bg-white rounded shadow p-4 space-y-3\">",
        esc(&entity.name),
        esc(id)
    );
    s.push_str("<h3 class=\"font-semibold\">Add line</h3>");
    s.push_str("<div class=\"grid grid-cols-3 gap-3\">");
    for field in &entity.lines {
        s.push_str(&format!(
            "<label class=\"block text-sm\"><span class=\"text-slate-600\">{}</span>{}</label>",
            esc(&field.name),
            input_html(state, field, &field.name).await?
        ));
    }
    s.push_str("</div>");
    s.push_str("<button class=\"bg-blue-600 text-white px-4 py-2 rounded text-sm\">Add line</button>");
    s.push_str("</form>");
    Ok(s)
}

/// POST /ui/{entity}/{id}/lines — add one document line, refresh the detail view.
pub async fn add_line_form(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path((entity_name, id)): Path<(String, String)>,
    Form(form): Form<HashMap<String, String>>,
) -> Html<String> {
    match add_line_form_inner(&state, &entity_name, &id, form, auth.username()).await {
        Ok(html) => Html(html),
        Err(e) => err_html(&e.message),
    }
}

async fn add_line_form_inner(
    state: &ApiState,
    entity_name: &str,
    id: &str,
    form: HashMap<String, String>,
    username: Option<&str>,
) -> Result<String, ApiError> {
    let entity = crate::metadata::resolve_entity(&state.schema, entity_name)
        .ok_or_else(|| ApiError::not_found(format!("entity '{}' not found", entity_name)))?;
    if entity.kind != EntityKind::Document {
        return Err(ApiError::bad_request("only documents have lines"));
    }
    let mut fields: Vec<(String, DynValue)> = vec![];
    for field in &entity.lines {
        let raw = form.get(&field.name).map(|s| s.as_str()).unwrap_or("");
        let value = coerce_str(field.field_type, raw)
            .map_err(|e| ApiError::bad_request(format!("line field '{}': {}", field.name, e)))?;
        fields.push((field.name.clone(), value));
    }
    crate::values::validate_enum_fields(&state.schema, &entity.lines, &fields)
        .map_err(ApiError::bad_request)?;
    // The line and the audit entry (step 8.3) go in one transaction.
    let mut tx = state.pool.begin().await?;
    let result: Result<(), ApiError> = async {
        let old = crate::api::read_full_row(&mut tx, &entity, id)
            .await?
            .ok_or_else(|| ApiError::not_found("document not found"))?;
        if old.get("posted").and_then(|v| v.as_i64()).unwrap_or(0) != 0 {
            return Err(ApiError::bad_request("cannot edit a posted document"));
        }
        let line_no = db::next_line_no(&mut *tx, &entity, id).await?;
        db::insert_line(&mut *tx, &entity, id, line_no, &fields).await?;
        let new = crate::api::read_full_row(&mut tx, &entity, id)
            .await?
            .ok_or_else(|| ApiError::internal("document vanished"))?;
        db::audit_log(
            &mut tx,
            &entity.name,
            id,
            "update",
            username,
            Some(&old),
            Some(&new),
        )
        .await?;
        Ok(())
    }
    .await;
    match result {
        Ok(()) => {
            tx.commit().await?;
        }
        Err(e) => {
            let _ = tx.rollback().await;
            return Err(e);
        }
    }
    entity_detail_inner(state, &entity_name, id).await
}

/// POST /ui/{entity}/{id}/post — post the document, refresh the detail view.
pub async fn post_document_form(
    State(state): State<ApiState>,
    Path((entity_name, id)): Path<(String, String)>,
) -> Html<String> {
    match crate::posting::post_document(
        &state.pool,
        &state.schema,
        &state.scripts_dir,
        &state.plugins,
        &entity_name,
        &id,
    )
    .await
    {
        Ok(_) => match entity_detail_inner(&state, &entity_name, &id).await {
            Ok(html) => Html(format!("{}{}", ok_html("Document posted successfully."), html)),
            Err(e) => err_html(&e.message),
        },
        Err(e) => err_html(&e.message),
    }
}

/// POST /ui/{entity}/{id}/unpost — unpost the document, refresh the detail view.
pub async fn unpost_document_form(
    State(state): State<ApiState>,
    Path((entity_name, id)): Path<(String, String)>,
) -> Html<String> {
    match crate::posting::unpost_document(&state.pool, &state.schema, &entity_name, &id).await {
        Ok(_) => match entity_detail_inner(&state, &entity_name, &id).await {
            Ok(html) => Html(format!(
                "{}{}",
                ok_html("Document unposted. Its register movements were deleted."),
                html
            )),
            Err(e) => err_html(&e.message),
        },
        Err(e) => err_html(&e.message),
    }
}

/// GET /ui/dashboard — home: entity counts + stock balance cards.
pub async fn dashboard_fragment(State(state): State<ApiState>) -> Html<String> {
    match dashboard_inner(&state).await {
        Ok(html) => Html(html),
        Err(e) => err_html(&e.message),
    }
}

async fn dashboard_inner(state: &ApiState) -> Result<String, ApiError> {
    let mut s = String::from("<h2 class=\"text-xl font-semibold mb-4\">Dashboard</h2>");

    // Summary counts.
    s.push_str("<div class=\"grid grid-cols-2 md:grid-cols-4 gap-4 mb-6\">");
    let mut total_docs = 0i64;
    let mut posted_docs = 0i64;
    for doc in &state.schema.documents {
        let table = format!("document_{}", doc.name);
        let n: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {}", table))
            .fetch_one(&state.pool)
            .await?;
        total_docs += n;
        let p: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {} WHERE posted = 1", table))
            .fetch_one(&state.pool)
            .await?;
        posted_docs += p;
    }
    let mut total_rows = 0i64;
    for cat in &state.schema.catalogs {
        let n: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM catalog_{}", cat.name))
            .fetch_one(&state.pool)
            .await?;
        total_rows += n;
    }
    let movements: i64 = match crate::metadata::stock_register(&state.schema) {
        Some(reg) => sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {}", reg.table()))
            .fetch_one(&state.pool)
            .await?,
        None => 0,
    };
    for (label, value) in [
        ("Catalog rows", total_rows),
        ("Documents", total_docs),
        ("Posted", posted_docs),
        ("Stock movements", movements),
    ] {
        s.push_str(&format!(
            "<div class=\"bg-white rounded shadow p-4\"><div class=\"text-2xl font-bold\">{}</div><div class=\"text-sm text-slate-500\">{}</div></div>",
            value, label
        ));
    }
    s.push_str("</div>");

    // Stock balance cards.
    let balances = db::stock_report(&state.pool, &state.schema, None).await?;
    s.push_str("<h3 class=\"font-semibold mb-2\">Stock balances</h3>");
    if balances.is_empty() {
        s.push_str("<p class=\"text-sm text-slate-500\">No stock movements yet — post a goods receipt to see balances here.</p>");
    } else {
        s.push_str("<div class=\"grid grid-cols-2 md:grid-cols-3 gap-4\">");
        for row in &balances {
            let product = row
                .get("product_name")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let warehouse = row
                .get("warehouse_name")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let balance = row.get("balance").map(|v| v.to_string()).unwrap_or_default();
            s.push_str(&format!(
                "<div class=\"bg-white rounded shadow p-4\"><div class=\"text-lg font-semibold\">{}</div><div class=\"text-sm text-slate-500\">{}</div><div class=\"text-2xl font-bold text-blue-700 mt-1\">{}</div></div>",
                esc(product),
                esc(warehouse),
                esc(&balance)
            ));
        }
        s.push_str("</div>");
    }
    Ok(s)
}

/// GET /ui/reports/stock — stock balances as an HTML table.
/// Step 9.2: `?as_of=<ISO8601>` shows the balances as of then.
pub async fn stock_report_fragment(
    State(state): State<ApiState>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    match crate::api::stock_report(State(state.clone()), Query(params)).await {
        Ok(Json(JsonValue::Array(rows))) => {
            let mut s = String::from(
                "<h2 class=\"text-lg font-semibold mb-3\">Stock balances</h2>\
                 <div class=\"overflow-x-auto bg-white rounded shadow\"><table class=\"min-w-full text-sm\">\
                 <thead><tr class=\"bg-slate-50 text-left\">\
                 <th class=\"px-3 py-2\">Product</th><th class=\"px-3 py-2\">Warehouse</th><th class=\"px-3 py-2\">Balance</th>\
                 </tr></thead><tbody>",
            );
            if rows.is_empty() {
                s.push_str("<tr><td colspan=\"3\" class=\"px-3 py-4 text-center text-slate-400\">No stock movements yet</td></tr>");
            }
            for row in &rows {
                let product = row
                    .get("product_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("?");
                let warehouse = row
                    .get("warehouse_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("?");
                let balance = row.get("balance").cloned().unwrap_or(JsonValue::Null);
                s.push_str(&format!(
                    "<tr class=\"border-t\"><td class=\"px-3 py-2\">{}</td><td class=\"px-3 py-2\">{}</td><td class=\"px-3 py-2\">{}</td></tr>",
                    esc(product),
                    esc(warehouse),
                    esc(&balance.to_string())
                ));
            }
            s.push_str("</tbody></table></div>");
            Html(s)
        }
        Ok(_) => err_html("unexpected report shape"),
        Err(e) => err_html(&e.message),
    }
}

/// GET /ui/reports/trial-balance — the trial balance as an HTML table
/// (step 8.2): account, debit, credit, balance, plus totals.
/// Step 9.2: `?as_of=<ISO8601>` shows the trial balance as of then.
pub async fn trial_balance_fragment(
    State(state): State<ApiState>,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    match crate::api::trial_balance(State(state.clone()), Query(params)).await {
        Ok(Json(report)) => {
            let accounts = report
                .get("accounts")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let mut s = String::from(
                "<h2 class=\"text-lg font-semibold mb-3\">Trial balance</h2>\
                 <div class=\"overflow-x-auto bg-white rounded shadow\"><table class=\"min-w-full text-sm\">\
                 <thead><tr class=\"bg-slate-50 text-left\">\
                 <th class=\"px-3 py-2\">Account</th><th class=\"px-3 py-2\">Name</th><th class=\"px-3 py-2\">Debit</th><th class=\"px-3 py-2\">Credit</th><th class=\"px-3 py-2\">Balance</th>\
                 </tr></thead><tbody>",
            );
            if accounts.is_empty() {
                s.push_str("<tr><td colspan=\"5\" class=\"px-3 py-4 text-center text-slate-400\">No ledger entries yet</td></tr>");
            }
            for row in &accounts {
                let account = row.get("account").and_then(|v| v.as_str()).unwrap_or("?");
                let name = row.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                let debit = row.get("debit").cloned().unwrap_or(JsonValue::Null);
                let credit = row.get("credit").cloned().unwrap_or(JsonValue::Null);
                let balance = row.get("balance").cloned().unwrap_or(JsonValue::Null);
                s.push_str(&format!(
                    "<tr class=\"border-t\"><td class=\"px-3 py-2\">{}</td><td class=\"px-3 py-2\">{}</td><td class=\"px-3 py-2\">{}</td><td class=\"px-3 py-2\">{}</td><td class=\"px-3 py-2\">{}</td></tr>",
                    esc(account),
                    esc(name),
                    esc(&debit.to_string()),
                    esc(&credit.to_string()),
                    esc(&balance.to_string())
                ));
            }
            let total_debit = report.get("total_debit").cloned().unwrap_or(JsonValue::Null);
            let total_credit = report.get("total_credit").cloned().unwrap_or(JsonValue::Null);
            let total_balance = report.get("total_balance").cloned().unwrap_or(JsonValue::Null);
            s.push_str(&format!(
                "<tr class=\"border-t bg-slate-50 font-semibold\"><td class=\"px-3 py-2\" colspan=\"2\">Total</td><td class=\"px-3 py-2\">{}</td><td class=\"px-3 py-2\">{}</td><td class=\"px-3 py-2\">{}</td></tr>",
                esc(&total_debit.to_string()),
                esc(&total_credit.to_string()),
                esc(&total_balance.to_string())
            ));
            s.push_str("</tbody></table></div>");
            Html(s)
        }
        Err(e) => err_html(&e.message),
    }
}

/// GET /ui/reports/custom/{name} — a declarative report (step 9.4)
/// as an HTML table: the group_by columns first, then the metrics.
pub async fn custom_report_fragment(
    State(state): State<ApiState>,
    Path(name): Path<String>,
) -> Html<String> {
    match crate::api::custom_report(State(state.clone()), Path(name.clone())).await {
        Ok(Json(report)) => {
            let title = crate::metadata::find_report(&state.schema, &name)
                .map(|r| {
                    if r.label.is_empty() {
                        r.name.clone()
                    } else {
                        r.label.clone()
                    }
                })
                .unwrap_or(name);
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
            let mut s = format!(
                "<h2 class=\"text-lg font-semibold mb-3\">{}</h2>\
                 <div class=\"overflow-x-auto bg-white rounded shadow\"><table class=\"min-w-full text-sm\">\
                 <thead><tr class=\"bg-slate-50 text-left\">",
                esc(&title)
            );
            for col in &columns {
                s.push_str(&format!(
                    "<th class=\"px-3 py-2\">{}</th>",
                    esc(col.as_str().unwrap_or("?"))
                ));
            }
            s.push_str("</tr></thead><tbody>");
            if rows.is_empty() {
                s.push_str(&format!(
                    "<tr><td colspan=\"{}\" class=\"px-3 py-4 text-center text-slate-400\">No rows yet</td></tr>",
                    columns.len().max(1)
                ));
            }
            for row in &rows {
                s.push_str("<tr class=\"border-t\">");
                for col in &columns {
                    let key = col.as_str().unwrap_or("");
                    let value = row.get(key).cloned().unwrap_or(JsonValue::Null);
                    s.push_str(&format!(
                        "<td class=\"px-3 py-2\">{}</td>",
                        esc(&value.to_string())
                    ));
                }
                s.push_str("</tr>");
            }
            s.push_str("</tbody></table></div>");
            Html(s)
        }
        Err(e) => err_html(&e.message),
    }
}

/// GET /ui/jobs — scheduled jobs (step 7.4): each job with its latest
/// run, plus the recent run history.
pub async fn jobs_fragment(State(state): State<ApiState>) -> Html<String> {
    match jobs_inner(&state).await {
        Ok(html) => Html(html),
        Err(e) => err_html(&e.message),
    }
}

async fn jobs_inner(state: &ApiState) -> Result<String, ApiError> {
    let jobs = crate::jobs::list_jobs(state).await?;
    let runs = crate::jobs::recent_runs(state, 20).await?;
    let mut s = String::from("<h2 class=\"text-lg font-semibold mb-3\">Scheduled jobs</h2>");
    if jobs.is_empty() {
        s.push_str("<p class=\"text-sm text-slate-500\">No jobs in schema.yaml — add a <code>jobs:</code> section to schedule backups or scripts.</p>");
        return Ok(s);
    }
    s.push_str("<div class=\"overflow-x-auto bg-white rounded shadow mb-6\"><table class=\"min-w-full text-sm\"><thead><tr class=\"bg-slate-50 text-left\"><th class=\"px-3 py-2\">Job</th><th class=\"px-3 py-2\">Type</th><th class=\"px-3 py-2\">Interval</th><th class=\"px-3 py-2\">Last run</th><th class=\"px-3 py-2\"></th></tr></thead><tbody>");
    for job in &jobs {
        let name = job.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let kind = job.get("type").and_then(|v| v.as_str()).unwrap_or("?");
        let interval = job.get("interval_seconds").map(|v| v.to_string()).unwrap_or_default();
        let last = job.get("last_run");
        let last_html = match last {
            Some(JsonValue::Object(run)) => {
                let status = run.get("status").and_then(|v| v.as_str()).unwrap_or("?");
                let started = run.get("started_at").and_then(|v| v.as_str()).unwrap_or("?");
                let badge = if status == "ok" {
                    "<span class=\"bg-green-100 text-green-800 px-2 py-0.5 rounded text-xs\">ok</span>"
                } else {
                    "<span class=\"bg-red-100 text-red-800 px-2 py-0.5 rounded text-xs\">error</span>"
                };
                format!("{} {}", badge, esc(started))
            }
            _ => "<span class=\"text-slate-400\">never run</span>".to_string(),
        };
        s.push_str(&format!(
            "<tr class=\"border-t\"><td class=\"px-3 py-2 font-medium\">{}</td><td class=\"px-3 py-2\">{}</td><td class=\"px-3 py-2\">{}s</td><td class=\"px-3 py-2\">{}</td>\
             <td class=\"px-3 py-2\"><button hx-post=\"/ui/jobs/{}/run\" hx-target=\"#content\" class=\"bg-blue-600 text-white px-3 py-1 rounded text-xs\">Run now</button></td></tr>",
            esc(name),
            esc(kind),
            esc(&interval),
            last_html,
            esc(name)
        ));
    }
    s.push_str("</tbody></table></div>");
    s.push_str("<h3 class=\"font-semibold mb-2\">Run history</h3>");
    if runs.is_empty() {
        s.push_str("<p class=\"text-sm text-slate-500\">No runs yet.</p>");
    } else {
        s.push_str("<div class=\"overflow-x-auto bg-white rounded shadow\"><table class=\"min-w-full text-sm\"><thead><tr class=\"bg-slate-50 text-left\"><th class=\"px-3 py-2\">Job</th><th class=\"px-3 py-2\">Started</th><th class=\"px-3 py-2\">Status</th><th class=\"px-3 py-2\">Output</th></tr></thead><tbody>");
        for run in &runs {
            let job = run.get("job_name").and_then(|v| v.as_str()).unwrap_or("?");
            let started = run.get("started_at").and_then(|v| v.as_str()).unwrap_or("?");
            let status = run.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            let output = run.get("output").and_then(|v| v.as_str()).unwrap_or("");
            let badge = if status == "ok" {
                "<span class=\"bg-green-100 text-green-800 px-2 py-0.5 rounded text-xs\">ok</span>"
            } else {
                "<span class=\"bg-red-100 text-red-800 px-2 py-0.5 rounded text-xs\">error</span>"
            };
            s.push_str(&format!(
                "<tr class=\"border-t align-top\"><td class=\"px-3 py-2\">{}</td><td class=\"px-3 py-2 whitespace-nowrap\">{}</td><td class=\"px-3 py-2\">{}</td><td class=\"px-3 py-2 whitespace-pre-wrap text-xs\">{}</td></tr>",
                esc(job),
                esc(started),
                badge,
                esc(output)
            ));
        }
        s.push_str("</tbody></table></div>");
    }
    Ok(s)
}

/// POST /ui/jobs/{name}/run — run one job now, refresh the Jobs page.
pub async fn run_job_form(
    State(state): State<ApiState>,
    Path(name): Path<String>,
) -> Html<String> {
    match run_job_form_inner(&state, &name).await {
        Ok(html) => Html(html),
        Err(e) => err_html(&e.message),
    }
}

async fn run_job_form_inner(state: &ApiState, name: &str) -> Result<String, ApiError> {
    let job = state
        .schema
        .jobs
        .iter()
        .find(|j| j.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| ApiError::not_found(format!("job '{}' not found", name)))?
        .clone();
    let (status, _output) = crate::jobs::run_job(state, &job).await;
    let banner = ok_html(&format!("Job '{}' finished: {}.", job.name, status));
    let mut html = jobs_inner(state).await?;
    html.insert_str(0, &banner);
    Ok(html)
}
