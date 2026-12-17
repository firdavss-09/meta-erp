use std::collections::HashMap;

use axum::{
    extract::{Extension, Form, Path, Query, State},
    http::HeaderMap,
    response::Html,
    Json,
};
use serde_json::Value as JsonValue;

use crate::api::ApiState;
use crate::db;
use crate::error::ApiError;
use crate::metadata::{EntityDef, EntityKind, FieldDef, Schema};
use crate::values::{coerce_str_lang, DynValue};

/// Minimal HTML escaping — values from the DB must never break the page.
/// The implementation lives in `i18n` so that module stays self-contained
/// (integration tests compile it without `ui`).
pub(crate) fn esc(s: &str) -> String {
    crate::i18n::esc(s)
}

/// Lucide-style inline SVG icons (v0.5.0): one stroke width (1.5),
/// no fill, currentColor. Zero emoji anywhere in the UI.
pub(crate) fn icon(name: &str) -> String {
    let inner = match name {
        "dashboard" => "<rect width=\"7\" height=\"9\" x=\"3\" y=\"3\" rx=\"1\"/><rect width=\"7\" height=\"5\" x=\"14\" y=\"3\" rx=\"1\"/><rect width=\"7\" height=\"9\" x=\"14\" y=\"12\" rx=\"1\"/><rect width=\"7\" height=\"5\" x=\"3\" y=\"16\" rx=\"1\"/>",
        "package" => "<path d=\"m7.5 4.27 9 5.15\"/><path d=\"M21 8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16Z\"/><path d=\"m3.3 7 8.7 5 8.7-5\"/><path d=\"M12 22V12\"/>",
        "file-text" => "<path d=\"M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z\"/><path d=\"M14 2v4a2 2 0 0 0 2 2h4\"/><path d=\"M10 9H8\"/><path d=\"M16 13H8\"/><path d=\"M16 17H8\"/>",
        "table" => "<path d=\"M12 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7\"/><path d=\"M18 3h4\"/><path d=\"M18 3v4\"/><path d=\"M3 9h18\"/><path d=\"M3 15h18\"/><path d=\"M9 3v18\"/>",
        "chart" => "<path d=\"M3 3v16a2 2 0 0 0 2 2h16\"/><path d=\"M7 16v-5\"/><path d=\"M12 16V8\"/><path d=\"M17 16v-8\"/>",
        "shield" => "<path d=\"M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z\"/><path d=\"m9 12 2 2 4-4\"/>",
        "clock" => "<circle cx=\"12\" cy=\"12\" r=\"10\"/><polyline points=\"12 6 12 12 16 14\"/>",
        "search" => "<circle cx=\"11\" cy=\"11\" r=\"8\"/><path d=\"m21 21-4.3-4.3\"/>",
        "printer" => "<polyline points=\"6 9 6 2 18 2 18 9\"/><path d=\"M6 18H4a2 2 0 0 1-2-2v-5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v5a2 2 0 0 1-2 2h-2\"/><rect width=\"12\" height=\"8\" x=\"6\" y=\"14\"/>",
        "download" => "<path d=\"M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4\"/><polyline points=\"7 10 12 15 17 10\"/><line x1=\"12\" x2=\"12\" y1=\"15\" y2=\"3\"/>",
        "plus" => "<path d=\"M5 12h14\"/><path d=\"M12 5v14\"/>",
        "x" => "<path d=\"M18 6 6 18\"/><path d=\"m6 6 12 12\"/>",
        "check" => "<path d=\"M20 6 9 17l-5-5\"/>",
        "send" => "<path d=\"m22 2-7 20-4-9-9-4Z\"/><path d=\"M22 2 11 13\"/>",
        "refresh" => "<path d=\"M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8\"/><path d=\"M21 3v5h-5\"/><path d=\"M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16\"/><path d=\"M8 16H3v5\"/>",
        "settings" => "<path d=\"M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z\"/><circle cx=\"12\" cy=\"12\" r=\"3\"/>",
        _ => "<circle cx=\"12\" cy=\"12\" r=\"9\"/>",
    };
    format!(
        "<svg width=\"16\" height=\"16\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.5\" stroke-linecap=\"round\" stroke-linejoin=\"round\">{}</svg>",
        inner
    )
}

/// A schema field name as a label: translated when the locale defines
/// `field.<name>` (the bundled schema's field names), otherwise the
/// schema's own name (custom schema names stay as the schema spells them).
pub(crate) fn field_label(lang: &str, name: &str) -> String {
    let key = format!("field.{}", name);
    if crate::i18n::has(lang, &key) {
        crate::i18n::t(lang, &key)
    } else {
        name.to_string()
    }
}

/// A table column header: system columns and the field dictionary
/// translate, unknown schema columns fall back to their own name.
fn col_label(lang: &str, col: &str) -> String {
    match col {
        "id" => crate::i18n::t(lang, "col.id"),
        "date" => crate::i18n::t(lang, "col.date"),
        "posted" => crate::i18n::t(lang, "common.posted"),
        "document_id" => crate::i18n::t(lang, "col.document_id"),
        other => field_label(lang, other),
    }
}

fn err_html(lang: &str, message: &str) -> Html<String> {
    Html(format!(
        "<div class=\"error-box alert alert-error\">{}</div>",
        crate::i18n::t(lang, "common.error_prefix").replace("{msg}", &esc(message))
    ))
}

fn ok_html(message: &str) -> String {
    format!(
        "<div class=\"success-box alert alert-success\">{}</div>",
        esc(message)
    )
}

fn fmt_value(lang: &str, col: &str, value: &JsonValue) -> String {
    if col == "posted" {
        return match value.as_i64() {
            Some(1) => format!(
                "<span class=\"badge badge-success\">{}</span>",
                esc(&crate::i18n::t(lang, "common.posted"))
            ),
            _ => format!(
                "<span class=\"badge\">{}</span>",
                esc(&crate::i18n::t(lang, "common.draft"))
            ),
        };
    }
    match value {
        JsonValue::Null => "<span class=\"muted\">—</span>".to_string(),
        JsonValue::String(s) => esc(s),
        // Numbers render monospace + tabular figures (v0.5.0).
        JsonValue::Number(n) => format!("<span class=\"num\">{}</span>", esc(&n.to_string())),
        other => esc(&other.to_string()),
    }
}

/// A toolbar above every table/report: live search + optional CSV export.
pub(crate) fn toolbar_html(lang: &str, export_url: Option<&str>) -> String {
    let export = match export_url {
        Some(url) => format!(
            "<a class=\"btn btn-sm\" href=\"{}\">{} {}</a>",
            esc(url),
            icon("download"),
            esc(&crate::i18n::t(lang, "common.export_csv"))
        ),
        None => String::new(),
    };
    format!(
        "<div class=\"toolbar\">\
         <span class=\"search-wrap\">{}<input type=\"text\" class=\"live-search search-input\" placeholder=\"{}\" autocomplete=\"off\"></span>\
         <span class=\"spacer\"></span>\
         {}\
         </div>",
        icon("search"),
        esc(&crate::i18n::t(lang, "common.search")),
        export
    )
}

/// Is this cell a number? Numbers get the monospace .num treatment.
fn is_num(value: &JsonValue) -> bool {
    value.is_number()
}

/// GET /ui/menu — left sidebar (v0.5.0): grouped nav with Lucide-style
/// SVG icons, plus window.META_COMMANDS for the Ctrl+K palette.
/// Step 7.3: in auth mode only the entities this user may read are shown.
pub async fn menu(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    headers: HeaderMap,
) -> Html<String> {
    let schema = &state.schema_snapshot();
    // v1.0, block 3 (i18n): the sidebar labels follow the `lang`
    // cookie (default uz-latn). Schema labels (catalog/document names)
    // are business data and stay as the schema defines them.
    let lang = crate::i18n::lang_from_headers(&headers);
    let t = |key: &str| crate::i18n::t(lang, key);
    let mut out = String::new();
    out.push_str(&format!(
        "<div class=\"brand\" style=\"padding: 2px 8px 14px;\">Meta-ERP<small>{}</small></div>",
        esc(&t("nav.brand_sub"))
    ));
    out.push_str("<nav>");
    // Dashboard.
    out.push_str(&format!(
        "<div class=\"nav-group\"><div class=\"nav-group-label\">{}</div>\
         <a href=\"#\" class=\"nav-link active\" hx-get=\"/ui/dashboard\" hx-target=\"#content\">{}{}</a></div>",
        esc(&t("nav.overview")),
        icon("dashboard"),
        esc(&t("nav.dashboard"))
    ));
    let visible = |items: Vec<(String, String)>| -> Vec<(String, String)> {
        items
            .into_iter()
            .filter(|(name, _)| auth.can(schema, name, "read"))
            .collect()
    };
    let catalogs = visible(schema.catalogs.iter().map(|c| (c.name.clone(), c.label.clone())).collect::<Vec<_>>());
    let documents = visible(schema.documents.iter().map(|d| (d.name.clone(), d.label.clone())).collect::<Vec<_>>());
    let registers = visible(schema.registers.iter().map(|r| (r.name.clone(), r.label.clone())).collect::<Vec<_>>());
    out.push_str(&group_html(schema, &t("nav.catalogs"), "package", &catalogs));
    out.push_str(&group_html(schema, &t("nav.documents"), "file-text", &documents));
    out.push_str(&group_html(schema, &t("nav.registers"), "table", &registers));

    // Reports.
    let mut reports = format!("<div class=\"nav-group\"><div class=\"nav-group-label\">{}</div>", esc(&t("nav.reports")));
    let stock_name = crate::metadata::stock_register(schema).map(|r| r.name);
    if stock_name
        .as_deref()
        .map(|n| auth.can(schema, n, "read"))
        .unwrap_or(true)
    {
        reports.push_str(&format!(
            "<a href=\"#\" class=\"nav-link\" hx-get=\"/ui/reports/stock\" hx-target=\"#content\">{}{}</a>",
            icon("chart"),
            esc(&t("nav.stock"))
        ));
        reports.push_str(&format!(
            "<a href=\"#\" class=\"nav-link\" hx-get=\"/ui/reports/cogs\" hx-target=\"#content\">{}{}</a>",
            icon("chart"),
            esc(&t("nav.cogs"))
        ));
    }
    // Step 8.2: trial balance, only when the schema has a ledger.
    let ledger_name = crate::metadata::accounting_register(schema).map(|r| r.name.clone());
    if let Some(ledger) = &ledger_name {
        if auth.can(schema, ledger, "read") {
            reports.push_str(&format!(
                "<a href=\"#\" class=\"nav-link\" hx-get=\"/ui/reports/trial-balance\" hx-target=\"#content\">{}{}</a>",
                icon("chart"),
                esc(&t("nav.trial_balance"))
            ));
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
            "<a href=\"#\" class=\"nav-link\" hx-get=\"/ui/reports/custom/{}\" hx-target=\"#content\">{}{}</a>",
            esc(&report.name),
            icon("chart"),
            esc(label)
        ));
    }
    reports.push_str("</div>");
    out.push_str(&reports);

    // System & Integrity.
    let mut system = format!("<div class=\"nav-group\"><div class=\"nav-group-label\">{}</div>", esc(&t("nav.system")));
    system.push_str(&format!(
        "<a href=\"#\" class=\"nav-link\" hx-get=\"/ui/system/verify\" hx-target=\"#content\">{}{}</a>",
        icon("shield"),
        esc(&t("nav.verify"))
    ));
    system.push_str(&format!(
        "<a href=\"#\" class=\"nav-link\" hx-get=\"/ui/outbox\" hx-target=\"#content\">{}{}</a>",
        icon("send"),
        esc(&t("nav.outbox"))
    ));
    // v1.0, block 3: AI approval queue — only shown to roles that
    // may read it (open mode: everyone).
    if auth.can(schema, "approval", "read") {
        system.push_str(&format!(
            "<a href=\"#\" class=\"nav-link\" hx-get=\"/ui/approval\" hx-target=\"#content\">{}{}</a>",
            icon("check"),
            esc(&t("nav.approval"))
        ));
    }
    // Visual Configurator (v1.0, block 1): edit the business model.
    system.push_str(&format!(
        "<a href=\"#\" class=\"nav-link\" hx-get=\"/ui/configurator\" hx-target=\"#content\">{}{}</a>",
        icon("settings"),
        esc(&t("nav.configurator"))
    ));
    system.push_str("</div>");
    out.push_str(&system);

    // Jobs.
    if auth.can(schema, "jobs", "read") {
        out.push_str(&format!(
            "<div class=\"nav-group\"><div class=\"nav-group-label\">{}</div>\
             <a href=\"#\" class=\"nav-link\" hx-get=\"/ui/jobs\" hx-target=\"#content\">{}{}</a></div>",
            esc(&t("nav.jobs")),
            icon("clock"),
            esc(&t("nav.jobs"))
        ));
    }
    out.push_str("</nav>");

    // Command palette data (v0.5.0): every navigation target + the
    // system actions, as JSON. HTMX evaluates this script on swap.
    let mut commands: Vec<JsonValue> = vec![
        serde_json::json!({"group": t("palette.group.navigate"), "title": t("nav.dashboard"), "hint": t("nav.overview"), "kind": "nav", "url": "/ui/dashboard", "icon": icon("dashboard")}),
        serde_json::json!({"group": t("palette.group.system"), "title": t("palette.cmd.verify"), "hint": t("palette.hint.sha256"), "kind": "verify", "icon": icon("shield")}),
        serde_json::json!({"group": t("palette.group.reports"), "title": t("palette.cmd.stock_report"), "hint": t("palette.hint.balances"), "kind": "nav", "url": "/ui/reports/stock", "icon": icon("chart")}),
        serde_json::json!({"group": t("palette.group.reports"), "title": t("nav.cogs"), "hint": t("palette.hint.fifo"), "kind": "nav", "url": "/ui/reports/cogs", "icon": icon("chart")}),
    ];
    if ledger_name.is_some() {
        commands.push(serde_json::json!({"group": t("palette.group.reports"), "title": t("nav.trial_balance"), "hint": t("palette.hint.double_entry"), "kind": "nav", "url": "/ui/reports/trial-balance", "icon": icon("chart")}));
    }
    for (name, label) in catalogs.iter().chain(documents.iter()) {
        let shown = if label.is_empty() { name } else { label };
        let is_doc = documents.iter().any(|(n, _)| n == name);
        commands.push(serde_json::json!({
            "group": if is_doc { t("palette.group.documents") } else { t("palette.group.catalogs") },
            "title": shown,
            "hint": if is_doc { t("palette.hint.open_list") } else { t("palette.hint.catalog") },
            "kind": "nav",
            "url": format!("/ui/{}", name),
            "icon": icon(if is_doc { "file-text" } else { "package" }),
        }));
        if is_doc {
            commands.push(serde_json::json!({
                "group": t("palette.group.actions"),
                "title": t("palette.new_doc").replace("{name}", shown.as_str()),
                "hint": t("common.create"),
                "kind": "nav",
                "url": format!("/ui/{}", name),
                "icon": icon("plus"),
            }));
        }
    }
    for report in &schema.reports {
        let label = if report.label.is_empty() {
            &report.name
        } else {
            &report.label
        };
        commands.push(serde_json::json!({
            "group": t("palette.group.reports"), "title": label, "hint": t("palette.hint.custom_report"),
            "kind": "nav", "url": format!("/ui/reports/custom/{}", report.name),
            "icon": icon("chart"),
        }));
    }
    commands.push(serde_json::json!({"group": t("palette.group.system"), "title": t("nav.outbox"), "hint": t("palette.hint.events"), "kind": "nav", "url": "/ui/outbox", "icon": icon("send")}));
    commands.push(serde_json::json!({"group": t("palette.group.system"), "title": t("nav.approval"), "hint": t("palette.hint.ai_proposals"), "kind": "nav", "url": "/ui/approval", "icon": icon("check")}));
    commands.push(serde_json::json!({"group": t("palette.group.system"), "title": t("nav.configurator"), "hint": t("palette.hint.edit_model"), "kind": "nav", "url": "/ui/configurator", "icon": icon("settings")}));
    commands.push(serde_json::json!({"group": t("palette.group.jobs"), "title": t("palette.cmd.jobs"), "hint": t("palette.hint.runs"), "kind": "nav", "url": "/ui/jobs", "icon": icon("clock")}));
    out.push_str(&format!(
        "<script>window.META_COMMANDS = {};</script>",
        serde_json::to_string(&commands).unwrap_or_else(|_| "[]".to_string())
    ));
    Html(out)
}

fn group_html(_schema: &Schema, title: &str, icon_name: &str, items: &[(String, String)]) -> String {
    let mut s = format!(
        "<div class=\"nav-group\"><div class=\"nav-group-label\">{}</div>",
        esc(title)
    );
    for (name, label) in items {
        let shown = if label.is_empty() { name } else { label };
        s.push_str(&format!(
            "<a href=\"#\" class=\"nav-link\" hx-get=\"/ui/{}\" hx-target=\"#content\">{}{}</a>",
            esc(name),
            icon(icon_name),
            esc(shown)
        ));
    }
    s.push_str("</div>");
    s
}

/// GET /ui/{entity} — table of rows + add form (auto-generated from schema).
pub async fn entity_fragment(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path(entity_name): Path<String>,
    headers: HeaderMap,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    match entity_fragment_inner(&state, &entity_name, auth.role(), lang).await {
        Ok(html) => Html(html),
        Err(e) => err_html(lang, &e.message),
    }
}

async fn entity_fragment_inner(
    state: &ApiState,
    entity_name: &str,
    role: Option<&str>,
    lang: &str,
) -> Result<String, ApiError> {
    let t = |key: &str| crate::i18n::t(lang, key);
    let entity = crate::metadata::resolve_entity(&state.schema_snapshot(), entity_name)
        .ok_or_else(|| ApiError::not_found(t("err.entity_not_found").replace("{name}", entity_name)))?;
    let rows = db::list_rows(&state.pool, &entity).await?;

    let mut out = format!(
        "<h1 class=\"page-title\">{}</h1>",
        esc(&entity.label)
    );
    out.push_str(&table_html(state, &entity, &rows, true, true, role, lang));

    if entity.kind == EntityKind::Register {
        if entity.register_type == crate::metadata::RegisterType::Information {
            // Step 7.2: information registers accept direct writes.
            // Periodic ones keep every dated record (price history).
            if entity.periodic {
                out.push_str(&format!(
                    "<p class=\"small muted\" style=\"margin-top: 12px;\">{}</p>",
                    esc(&t("entity.periodic_note"))
                ));
            }
            out.push_str(&add_form_html(state, &entity, lang).await?);
        } else {
            out.push_str(&format!(
                "<p class=\"small muted\" style=\"margin-top: 12px;\">{}</p>",
                esc(&t("entity.register_note"))
            ));
        }
    } else {
        out.push_str(&add_form_html(state, &entity, lang).await?);
    }
    Ok(out)
}

/// Render a rows table. `link_id` makes the id column open the detail view.
/// `with_toolbar` adds the live-search input + Export CSV button (v0.5.0).
/// v1.0, block 2 (FLS): `role` is the viewer's role; hidden fields for
/// that role are stripped from a copy of every row before rendering,
/// so a restricted role never sees the values — not even in the HTML.
fn table_html(
    state: &ApiState,
    entity: &EntityDef,
    rows: &[JsonValue],
    link_id: bool,
    with_toolbar: bool,
    role: Option<&str>,
    lang: &str,
) -> String {
    let schema = state.schema_snapshot();
    let mut rows: Vec<JsonValue> = rows.to_vec();
    for row in &mut rows {
        crate::security::strip_hidden_fields(&schema, role, &entity.name, row);
    }
    let rows = &rows;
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
    // v1.0, block 2 (FLS): hidden columns do not even get a header —
    // the role must not learn the field exists from this table.
    if let Some(role_name) = role {
        if let Some(role_def) = schema.find_role(role_name) {
            if let Some(hidden) = role_def.hidden_fields.get(&entity.name) {
                cols.retain(|c| !hidden.iter().any(|h| h == c));
            }
        }
    }

    let mut s = String::from("<div class=\"search-scope\">");
    if with_toolbar {
        s.push_str(&toolbar_html(lang, Some(&format!("/api/{}/export.csv", entity.name))));
    }
    s.push_str("<div class=\"table-wrap\"><table class=\"tbl\"><thead><tr>");
    for col in &cols {
        s.push_str(&format!("<th>{}</th>", esc(&col_label(lang, col))));
    }
    s.push_str("</tr></thead><tbody>");
    if rows.is_empty() {
        s.push_str(&format!(
            "<tr class=\"empty-row\"><td colspan=\"{}\">{}</td></tr>",
            cols.len(),
            esc(&crate::i18n::t(lang, "table.no_rows"))
        ));
    }
    for row in rows {
        s.push_str("<tr>");
        for col in &cols {
            let value = row.get(col).cloned().unwrap_or(JsonValue::Null);
            let num_class = if is_num(&value) { " class=\"num\"" } else { "" };
            if link_id && col == "id" {
                let id = value.as_str().unwrap_or("");
                s.push_str(&format!(
                    "<td><a href=\"#\" hx-get=\"/ui/{}/{}\" hx-target=\"#content\">{}</a></td>",
                    esc(&entity.name),
                    esc(id),
                    esc(id)
                ));
            } else {
                s.push_str(&format!(
                    "<td{}>{}</td>",
                    num_class,
                    fmt_value(lang, col, &value)
                ));
            }
        }
        s.push_str("</tr>");
    }
    s.push_str("</tbody></table></div></div>");
    s
}

/// Add form, inputs generated from the schema field types.
async fn add_form_html(state: &ApiState, entity: &EntityDef, lang: &str) -> Result<String, ApiError> {
    let t = |key: &str| crate::i18n::t(lang, key);
    let mut s = format!(
        "<form hx-post=\"/ui/{}\" hx-target=\"#content\" class=\"form-card\">",
        esc(&entity.name)
    );
    s.push_str(&format!("<h3>{}</h3>", esc(&t("entity.add_new"))));
    s.push_str("<div class=\"form-grid\">");
    for field in &entity.fields {
        s.push_str(&format!(
            "<label class=\"field\"><span>{}</span>{}</label>",
            esc(&field_label(lang, &field.name)),
            input_html(state, field, &field.name).await?
        ));
    }
    s.push_str("</div>");
    if entity.kind == EntityKind::Document {
        // Tabular section (step 4.2): rows can be added in the creation
        // form itself. "+ Add Row" fetches one more row from the server;
        // the button replaces itself with the row + a new button.
        s.push_str(&format!("<h3 class=\"mt-4\">{}</h3>", esc(&t("entity.lines"))));
        s.push_str("<div id=\"lines\">");
        s.push_str(&line_row_html(state, entity, 0, lang).await?);
        s.push_str("</div>");
        s.push_str(&format!(
            "<button id=\"add-row\" hx-get=\"/ui/{}/line-row?index=1\" hx-target=\"#add-row\" hx-swap=\"outerHTML\" type=\"button\" class=\"btn mt-2\">{} {}</button>",
            esc(&entity.name),
            icon("plus"),
            esc(&t("common.add_row"))
        ));
    }
    s.push_str(&format!(
        "<div class=\"form-actions\"><button class=\"btn btn-primary\">{}</button></div>",
        esc(&t("common.add"))
    ));
    s.push_str("</form>");
    Ok(s)
}

async fn input_html(state: &ApiState, field: &FieldDef, input_name: &str) -> Result<String, ApiError> {
    use crate::metadata::FieldType;
    let name = esc(input_name);
    Ok(match field.field_type {
        FieldType::Boolean => format!(
            "<input type=\"checkbox\" name=\"{}\">",
            name
        ),
        FieldType::Number => format!(
            "<input type=\"number\" step=\"any\" name=\"{}\">",
            name
        ),
        FieldType::Integer => format!(
            "<input type=\"number\" step=\"1\" name=\"{}\">",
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
                "<select name=\"{}\">{}</select>",
                name, opts
            )
        }
        FieldType::Enum => {
            // Step 7.1: enum fields render as a dropdown of the enum's
            // values (unknown enum falls back to a plain text input).
            let schema = state.schema_snapshot();
            let values = field
                .enum_name
                .as_deref()
                .and_then(|n| schema.find_enum(n))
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
                "<select name=\"{}\">{}</select>",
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
    let Some(entity) = crate::metadata::resolve_entity(&state.schema_snapshot(), catalog_name) else {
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
    lang: &str,
) -> Result<String, ApiError> {
    let mut s = String::from("<div class=\"form-grid-3\">");
    for field in &entity.lines {
        let input_name = format!("lines[{}][{}]", index, field.name);
        s.push_str(&format!(
            "<label class=\"field\"><span>{}</span>{}</label>",
            esc(&field_label(lang, &field.name)),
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
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    let index: usize = params.get("index").and_then(|v| v.parse().ok()).unwrap_or(0);
    match line_row_inner(&state, &entity_name, index, lang).await {
        Ok(html) => Html(html),
        Err(e) => err_html(lang, &e.message),
    }
}

async fn line_row_inner(
    state: &ApiState,
    entity_name: &str,
    index: usize,
    lang: &str,
) -> Result<String, ApiError> {
    let t = |key: &str| crate::i18n::t(lang, key);
    let entity = crate::metadata::resolve_entity(&state.schema_snapshot(), entity_name)
        .ok_or_else(|| ApiError::not_found(t("err.entity_not_found").replace("{name}", entity_name)))?;
    if entity.kind != EntityKind::Document {
        return Err(ApiError::bad_request(t("err.only_documents_lines")));
    }
    let mut s = line_row_html(state, &entity, index, lang).await?;
    s.push_str(&format!(
        "<button id=\"add-row\" hx-get=\"/ui/{}/line-row?index={}\" hx-target=\"#add-row\" hx-swap=\"outerHTML\" type=\"button\" class=\"btn mt-2\">{} {}</button>",
        esc(&entity.name),
        index + 1,
        icon("plus"),
        esc(&t("common.add_row"))
    ));
    Ok(s)
}

/// Rebuild document lines from flat form keys like lines[0][product].
fn parse_form_lines(
    form: &HashMap<String, String>,
    entity: &EntityDef,
    lang: &str,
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
            return Err(ApiError::bad_request(
                crate::i18n::t(lang, "err.unknown_line_field").replace("{name}", field_name),
            ));
        };
        let value = coerce_str_lang(lang, field.field_type, raw).map_err(|e| {
            ApiError::bad_request(
                crate::i18n::t(lang, "err.line_field")
                    .replace("{field}", &field.name)
                    .replace("{msg}", &e),
            )
        })?;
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
        // v1.0 bugfix: the creation form always renders one empty line
        // row — a row where every field was left empty must not become
        // an all-NULL line in the database.
        if fields.iter().all(|(_, v)| matches!(v, DynValue::Null)) {
            continue;
        }
        lines.push(fields);
    }
    Ok(lines)
}

/// BUG-07: a form action that writes to an EXISTING row must obey the
/// same row filter as POST/PUT. The header itself carries the filtered
/// field (e.g. `organization`), so compare that value with the user's
/// organization before inserting a line / posting / unposting.
async fn check_write_row_for_id(
    state: &ApiState,
    entity: &crate::metadata::EntityDef,
    id: &str,
    role: Option<&str>,
    org: Option<&str>,
) -> Result<(), ApiError> {
    if let Some((field, expected)) =
        crate::api::write_row_filter_for(&state.schema_snapshot(), role, org, entity)
    {
        let value = db::get_row(&state.pool, entity, id).await?.and_then(|row| {
            row.get(&field)
                .and_then(|v| v.as_str())
                .map(str::to_string)
        });
        crate::api::check_write_scope(entity, &field, &expected, value.as_deref())?;
    }
    Ok(())
}

/// POST /ui/{entity} — create from an HTML form, then show the refreshed view.
/// Documents open their detail view (so lines can be added); others show the list.
pub async fn create_entity_form(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path(entity_name): Path<String>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    match create_entity_form_inner(
        &state,
        &entity_name,
        form,
        auth.username(),
        auth.role(),
        auth.organization(),
        lang,
    )
    .await
    {
        Ok(html) => Html(html),
        Err(e) => err_html(lang, &e.message),
    }
}

async fn create_entity_form_inner(
    state: &ApiState,
    entity_name: &str,
    form: HashMap<String, String>,
    username: Option<&str>,
    role: Option<&str>,
    org: Option<&str>,
    lang: &str,
) -> Result<String, ApiError> {
    let entity = crate::metadata::resolve_entity(&state.schema_snapshot(), entity_name)
        .ok_or_else(|| {
            ApiError::not_found(
                crate::i18n::t(lang, "err.entity_not_found").replace("{name}", entity_name),
            )
        })?;
    // BUG-07: the HTML create form obeys the same write-RLS rule.
    if let Some((field, expected)) =
        crate::api::write_row_filter_for(&state.schema_snapshot(), role, org, &entity)
    {
        crate::api::check_write_scope(
            &entity,
            &field,
            &expected,
            form.get(&field).map(String::as_str),
        )?;
    }
    // The row, its lines and the audit entry (step 8.3) are written in
    // one transaction, like the API create.
    let mut tx = state.pool.begin().await?;
    let result = create_form_in_tx(state, &mut tx, &entity, &form, username, lang).await;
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
        entity_detail_inner(state, &entity_name, &id, role, lang).await
    } else {
        entity_fragment_inner(state, &entity_name, role, lang).await
    }
}

async fn create_form_in_tx(
    state: &ApiState,
    tx: &mut db::Tx<'_>,
    entity: &EntityDef,
    form: &HashMap<String, String>,
    username: Option<&str>,
    lang: &str,
) -> Result<String, ApiError> {
    let t = |key: &str| crate::i18n::t(lang, key);
    // BUG-10: the HTML create form obeys the same requisite format rules.
    for (field, value) in form {
        crate::uz_tax::validate_requisite(field, value).map_err(ApiError::bad_request)?;
    }
    let field_err = |name: &str, msg: &str| {
        ApiError::bad_request(t("err.field").replace("{field}", name).replace("{msg}", msg))
    };
    if entity.kind == EntityKind::Register {
        if entity.register_type != crate::metadata::RegisterType::Information {
            return Err(ApiError::bad_request(t("err.register_no_manual")));
        }
        // Step 7.2: direct write into an information register.
        let mut fields: Vec<(String, DynValue)> = vec![];
        for field in &entity.fields {
            let raw = form.get(&field.name).map(|s| s.as_str()).unwrap_or("");
            let value = coerce_str_lang(lang, field.field_type, raw)
                .map_err(|e| field_err(&field.name, &e))?;
            fields.push((field.name.clone(), value));
        }
        crate::values::validate_enum_fields_lang(lang, &state.schema_snapshot(), &entity.fields, &fields)
            .map_err(ApiError::bad_request)?;
        let id = uuid::Uuid::new_v4().to_string();
        db::insert_register_row(&mut **tx, entity, &id, &fields, None, None).await?;
        let created = db::get_row(&mut **tx, entity, &id)
            .await?
            .ok_or_else(|| ApiError::internal(t("err.row_vanished")))?;
        db::audit_log(tx, &entity.name, &id, "create", username, None, Some(&created))
            .await?;
        return Ok(id);
    }
    let mut fields: Vec<(String, DynValue)> = vec![];
    for field in &entity.fields {
        let raw = form.get(&field.name).map(|s| s.as_str()).unwrap_or("");
        let value = coerce_str_lang(lang, field.field_type, raw)
            .map_err(|e| field_err(&field.name, &e))?;
        fields.push((field.name.clone(), value));
    }
    crate::values::validate_enum_fields_lang(lang, &state.schema_snapshot(), &entity.fields, &fields)
        .map_err(ApiError::bad_request)?;
    let id = uuid::Uuid::new_v4().to_string();
    let date = form.get("date").map(|s| s.as_str());

    // Lines entered in the creation form itself (step 4.2). Parse and
    // validate them BEFORE the header is inserted: an empty document or
    // a non-positive line is refused with 400 (BUG-01 / BUG-14).
    let mut lines: Vec<Vec<(String, DynValue)>> = vec![];
    if entity.kind == EntityKind::Document {
        lines = parse_form_lines(form, entity, lang)?;
        for line_fields in &lines {
            crate::values::validate_enum_fields_lang(
                lang,
                &state.schema_snapshot(),
                &entity.lines,
                line_fields,
            )
            .map_err(ApiError::bad_request)?;
        }
        crate::api::validate_document_lines(entity, &lines)?;
    }
    db::insert_row(&mut **tx, entity, &id, &fields, date).await?;
    for (i, line_fields) in lines.iter().enumerate() {
        db::insert_line(&mut **tx, entity, &id, i as i64, line_fields).await?;
    }
    let created = crate::api::read_full_row(tx, entity, &id)
        .await?
        .ok_or_else(|| ApiError::internal(t("err.row_vanished")))?;
    db::audit_log(tx, &entity.name, &id, "create", username, None, Some(&created)).await?;
    Ok(id)
}

/// GET /ui/{entity}/{id} — detail view (documents: header + lines + add-line form).
pub async fn entity_detail(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path((entity_name, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    match entity_detail_inner(&state, &entity_name, &id, auth.role(), lang).await {
        Ok(html) => Html(html),
        Err(e) => err_html(lang, &e.message),
    }
}

async fn entity_detail_inner(
    state: &ApiState,
    entity_name: &str,
    id: &str,
    role: Option<&str>,
    lang: &str,
) -> Result<String, ApiError> {
    let t = |key: &str| crate::i18n::t(lang, key);
    let schema = state.schema_snapshot();
    let entity = crate::metadata::resolve_entity(&schema, entity_name)
        .ok_or_else(|| ApiError::not_found(t("err.entity_not_found").replace("{name}", entity_name)))?;
    let mut row = db::get_row(&state.pool, &entity, id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found(
                t("err.not_found")
                    .replace("{entity}", &entity.name)
                    .replace("{id}", id),
            )
        })?;
    // v1.0, block 2 (FLS): strip hidden fields before the key-value
    // view renders them.
    crate::security::strip_hidden_fields(&schema, role, &entity.name, &mut row);

    let mut out = format!(
        "<h1 class=\"page-title\">{} — {}</h1>",
        esc(&entity.label),
        esc(id)
    );
    // Key-value view of the header.
    out.push_str("<div class=\"card\" style=\"margin-bottom: 16px;\"><dl class=\"kv\">");
    if let JsonValue::Object(map) = &row {
        for (k, v) in map {
            out.push_str(&format!(
                "<dt>{}</dt><dd>{}</dd>",
                esc(&col_label(lang, k)),
                fmt_value(lang, k, v)
            ));
        }
    }
    out.push_str("</dl></div>");

    if entity.kind == EntityKind::Document {
        let posted = row.get("posted").and_then(|v| v.as_i64()).unwrap_or(0);
        let lines = db::get_lines(&state.pool, &entity, id).await?;
        out.push_str(&format!("<h3>{}</h3>", esc(&t("entity.lines"))));
        let mut line_entity = entity.clone();
        line_entity.fields = entity.lines.clone();
        out.push_str(&table_html(state, &line_entity, &lines, false, false, role, lang));
        out.push_str(&format!(
            "<div class=\"form-actions\"><a class=\"btn\" href=\"/ui/documents/{}/{}/print\" target=\"_blank\">{} {}</a>",
            esc(&entity.name),
            esc(id),
            icon("printer"),
            esc(&t("common.print_invoice"))
        ));
        // v1.0, block 1: create-based-on — one button per document
        // type that can be created from this one.
        for target in crate::based_on::based_on_targets(&schema, &entity.name) {
            let label = schema
                .documents
                .iter()
                .find(|d| d.name == target)
                .map(|d| {
                    if d.label.is_empty() {
                        d.name.clone()
                    } else {
                        d.label.clone()
                    }
                })
                .unwrap_or_else(|| target.clone());
            out.push_str(&format!(
                "<button hx-post=\"/ui/documents/{}/{}/create-based-on/{}\" hx-confirm=\"{}\" class=\"btn\">{}</button>",
                esc(&entity.name),
                esc(id),
                esc(&target),
                esc(&t("entity.confirm.based_on").replace("{label}", &label)),
                esc(&t("entity.create_based_on").replace("{label}", &label))
            ));
        }
        if posted == 0 {
            out.push_str(&add_line_form_html(state, &entity, id, lang).await?);
            out.push_str(&format!(
                "<button hx-post=\"/ui/{}/{}/post\" hx-target=\"#content\" hx-confirm=\"{}\" class=\"btn btn-success\">{}</button>",
                esc(&entity.name),
                esc(id),
                esc(&t("entity.confirm.post")),
                esc(&t("common.post_document"))
            ));
        } else {
            out.push_str(&format!(
                "<p class=\"small\" style=\"color: var(--success);\">{}</p>",
                esc(&t("entity.posted_note"))
            ));
            out.push_str(&format!(
                "<button hx-post=\"/ui/{}/{}/unpost\" hx-target=\"#content\" hx-confirm=\"{}\" class=\"btn btn-danger\">{}</button>",
                esc(&entity.name),
                esc(id),
                esc(&t("entity.confirm.unpost")),
                esc(&t("common.unpost_document"))
            ));
        }
        out.push_str("</div>");
    }
    Ok(out)
}

async fn add_line_form_html(
    state: &ApiState,
    entity: &EntityDef,
    id: &str,
    lang: &str,
) -> Result<String, ApiError> {
    let t = |key: &str| crate::i18n::t(lang, key);
    let mut s = format!(
        "<form hx-post=\"/ui/{}/{}/lines\" hx-target=\"#content\" class=\"form-card\">",
        esc(&entity.name),
        esc(id)
    );
    s.push_str(&format!("<h3>{}</h3>", esc(&t("entity.add_line_title"))));
    s.push_str("<div class=\"form-grid-3\">");
    for field in &entity.lines {
        s.push_str(&format!(
            "<label class=\"field\"><span>{}</span>{}</label>",
            esc(&field_label(lang, &field.name)),
            input_html(state, field, &field.name).await?
        ));
    }
    s.push_str("</div>");
    s.push_str(&format!(
        "<div class=\"form-actions\"><button class=\"btn btn-primary\">{}</button></div>",
        esc(&t("common.add_line"))
    ));
    s.push_str("</form>");
    Ok(s)
}

/// POST /ui/{entity}/{id}/lines — add one document line, refresh the detail view.
pub async fn add_line_form(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path((entity_name, id)): Path<(String, String)>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    match add_line_form_inner(
        &state,
        &entity_name,
        &id,
        form,
        auth.username(),
        auth.role(),
        auth.organization(),
        lang,
    )
    .await
    {
        Ok(html) => Html(html),
        Err(e) => err_html(lang, &e.message),
    }
}

async fn add_line_form_inner(
    state: &ApiState,
    entity_name: &str,
    id: &str,
    form: HashMap<String, String>,
    username: Option<&str>,
    role: Option<&str>,
    org: Option<&str>,
    lang: &str,
) -> Result<String, ApiError> {
    let t = |key: &str| crate::i18n::t(lang, key);
    let entity = crate::metadata::resolve_entity(&state.schema_snapshot(), entity_name)
        .ok_or_else(|| ApiError::not_found(t("err.entity_not_found").replace("{name}", entity_name)))?;
    if entity.kind != EntityKind::Document {
        return Err(ApiError::bad_request(t("err.only_documents_lines")));
    }
    // BUG-07: adding a line is also a write to that document.
    check_write_row_for_id(state, &entity, id, role, org).await?;
    let mut fields: Vec<(String, DynValue)> = vec![];
    for field in &entity.lines {
        let raw = form.get(&field.name).map(|s| s.as_str()).unwrap_or("");
        let value = coerce_str_lang(lang, field.field_type, raw).map_err(|e| {
            ApiError::bad_request(
                t("err.line_field")
                    .replace("{field}", &field.name)
                    .replace("{msg}", &e),
            )
        })?;
        fields.push((field.name.clone(), value));
    }
    crate::values::validate_enum_fields_lang(lang, &state.schema_snapshot(), &entity.lines, &fields)
        .map_err(ApiError::bad_request)?;
    // v1.0 bugfix: an "Add line" form submitted without any value must
    // not insert an all-NULL line.
    if fields.iter().all(|(_, v)| matches!(v, DynValue::Null)) {
        return Err(ApiError::bad_request(t("entity.line_empty")));
    }
    // BUG-01: a single line added from the detail view obeys the same
    // quantity > 0 / price >= 0 rule as a create.
    crate::api::validate_document_lines(entity, std::slice::from_ref(&fields))?;
    // The line and the audit entry (step 8.3) go in one transaction.
    let mut tx = state.pool.begin().await?;
    let result: Result<(), ApiError> = async {
        let old = crate::api::read_full_row(&mut tx, &entity, id)
            .await?
            .ok_or_else(|| ApiError::not_found(t("err.document_not_found")))?;
        if old.get("posted").and_then(|v| v.as_i64()).unwrap_or(0) != 0 {
            return Err(ApiError::bad_request(t("err.cannot_edit_posted")));
        }
        let line_no = db::next_line_no(&mut *tx, &entity, id).await?;
        db::insert_line(&mut *tx, &entity, id, line_no, &fields).await?;
        let new = crate::api::read_full_row(&mut tx, &entity, id)
            .await?
            .ok_or_else(|| ApiError::internal(t("err.document_vanished")))?;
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
    entity_detail_inner(state, &entity_name, id, role, lang).await
}

/// POST /ui/{entity}/{id}/post — post the document, refresh the detail view.
pub async fn post_document_form(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path((entity_name, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    let schema = state.schema_snapshot();
    let Some(entity) = crate::metadata::resolve_entity(&schema, &entity_name) else {
        return err_html(
            lang,
            &crate::i18n::t(lang, "err.entity_not_found").replace("{name}", &entity_name),
        );
    };
    if let Err(e) =
        check_write_row_for_id(&state, &entity, &id, auth.role(), auth.organization()).await
    {
        return err_html(lang, &e.message);
    }
    match crate::posting::post_document(
        &state.pool,
        &state.schema_snapshot(),
        &state.scripts_dir,
        &state.plugins,
        &entity_name,
        &id,
    )
    .await
    {
        Ok(_) => match entity_detail_inner(&state, &entity_name, &id, auth.role(), lang).await {
            Ok(html) => Html(format!(
                "{}{}",
                ok_html(&crate::i18n::t(lang, "entity.posted_ok")),
                html
            )),
            Err(e) => err_html(lang, &e.message),
        },
        Err(e) => err_html(lang, &e.message),
    }
}

/// POST /ui/{entity}/{id}/unpost — unpost the document, refresh the detail view.
pub async fn unpost_document_form(
    State(state): State<ApiState>,
    Extension(auth): Extension<crate::auth::Auth>,
    Path((entity_name, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    let schema = state.schema_snapshot();
    let Some(entity) = crate::metadata::resolve_entity(&schema, &entity_name) else {
        return err_html(
            lang,
            &crate::i18n::t(lang, "err.entity_not_found").replace("{name}", &entity_name),
        );
    };
    if let Err(e) =
        check_write_row_for_id(&state, &entity, &id, auth.role(), auth.organization()).await
    {
        return err_html(lang, &e.message);
    }
    match crate::posting::unpost_document(&state.pool, &state.schema_snapshot(), &entity_name, &id).await {
        Ok(_) => match entity_detail_inner(&state, &entity_name, &id, auth.role(), lang).await {
            Ok(html) => Html(format!(
                "{}{}",
                ok_html(&crate::i18n::t(lang, "entity.unposted_ok")),
                html
            )),
            Err(e) => err_html(lang, &e.message),
        },
        Err(e) => err_html(lang, &e.message),
    }
}

/// GET /ui/dashboard — home: entity counts + stock balance cards.
pub async fn dashboard_fragment(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Html<String> {
    // v1.0, block 3 (i18n): title/subtitle follow the `lang` cookie.
    let lang = crate::i18n::lang_from_headers(&headers);
    match dashboard_inner(&state, lang).await {
        Ok(html) => Html(html),
        Err(e) => err_html(lang, &e.message),
    }
}

async fn dashboard_inner(state: &ApiState, lang: &str) -> Result<String, ApiError> {
    let t = |key: &str| crate::i18n::t(lang, key);
    let mut s = format!(
        "<h1 class=\"page-title\">{}</h1><p class=\"page-sub\">{}</p>",
        esc(&t("dashboard.title")),
        esc(&t("dashboard.subtitle"))
    );

    // Summary counts.
    s.push_str("<div class=\"card-grid\">");
    let mut total_docs = 0i64;
    let mut posted_docs = 0i64;
    for doc in &state.schema_snapshot().documents {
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
    for cat in &state.schema_snapshot().catalogs {
        let n: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM catalog_{}", cat.name))
            .fetch_one(&state.pool)
            .await?;
        total_rows += n;
    }
    let movements: i64 = match crate::metadata::stock_register(&state.schema_snapshot()) {
        Some(reg) => sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {}", reg.table()))
            .fetch_one(&state.pool)
            .await?,
        None => 0,
    };
    for (label, value) in [
        (t("dashboard.catalog_rows"), total_rows),
        (t("dashboard.documents"), total_docs),
        (t("dashboard.posted"), posted_docs),
        (t("dashboard.movements"), movements),
    ] {
        s.push_str(&format!(
            "<div class=\"card\"><div class=\"stat-value num\">{}</div><div class=\"stat-label\">{}</div></div>",
            value, label
        ));
    }
    s.push_str("</div>");

    // Cryptographic integrity badge (v0.5.0, step 10.2): a button that
    // calls /api/system/verify-integrity and shows the verdict inline.
    s.push_str(&format!(
        "<div class=\"card\" style=\"margin-bottom: 20px; display: flex; align-items: center; gap: 12px; flex-wrap: wrap;\">\
         <span id=\"integrity-badge\" class=\"badge\">{}</span>\
         <span class=\"small muted\">{}</span>\
         <span style=\"flex: 1;\"></span>\
         <button class=\"btn btn-sm\" id=\"verify-btn\" type=\"button\">{}</button>\
         </div>",
        esc(&t("dashboard.integrity_not_checked")),
        esc(&t("dashboard.integrity_desc")),
        esc(&t("dashboard.verify_integrity")),
    ));
    let js_verifying = serde_json::to_string(&t("dashboard.verifying")).unwrap_or_default();
    let js_verified = serde_json::to_string(&t("dashboard.verified")).unwrap_or_default();
    let js_failed = serde_json::to_string(&t("dashboard.integrity_failed")).unwrap_or_default();
    let js_broken = serde_json::to_string(&t("dashboard.chain_broken")).unwrap_or_default();
    let js_check_failed =
        serde_json::to_string(&t("dashboard.integrity_check_failed")).unwrap_or_default();
    s.push_str(&format!(
        "<script>\
         (function () {{\
           var btn = document.getElementById('verify-btn');\
           var badge = document.getElementById('integrity-badge');\
           if (!btn || !badge) return;\
           btn.addEventListener('click', function () {{\
             badge.textContent = {};\
             badge.className = 'badge';\
             fetch('/api/system/verify-integrity').then(function (r) {{ return r.json(); }}).then(function (d) {{\
               if (d.ok) {{ badge.textContent = {}.replace('{{n}}', d.checked); badge.className = 'badge badge-success'; }}\
               else {{ badge.textContent = {}.replace('{{detail}}', (d.broken && d.broken.length ? d.broken[0].table + ' #' + d.broken[0].id : {})); badge.className = 'badge badge-danger'; }}\
             }}).catch(function () {{ badge.textContent = {}; badge.className = 'badge badge-danger'; }});\
           }});\
         }})();\
         </script>",
        js_verifying, js_verified, js_failed, js_broken, js_check_failed
    ));

    // Charts (v0.5.0, step 10.2): uPlot, vendored in static/vendor/,
    // data fetched from the JSON APIs. Colors follow the theme.
    s.push_str(&format!(
        "<div class=\"chart-grid\">\
         <div class=\"card\"><div class=\"chart-title\">{}</div><div class=\"chart-sub\">{}</div><div class=\"chart-box\" id=\"chart-stock\"></div></div>\
         <div class=\"card\"><div class=\"chart-title\">{}</div><div class=\"chart-sub\">{}</div><div class=\"chart-box\" id=\"chart-cogs\"></div></div>\
         </div>",
        esc(&t("dashboard.stock_overview")),
        esc(&t("dashboard.stock_chart_sub")),
        esc(&t("dashboard.cogs_profit")),
        esc(&t("dashboard.cogs_chart_sub")),
    ));

    // Stock balance table (compact, with live search).
    let balances = db::stock_report(&state.pool, &state.schema_snapshot(), None).await?;
    s.push_str(&format!("<h3>{}</h3>", esc(&t("nav.stock"))));
    if balances.is_empty() {
        s.push_str(&format!(
            "<p class=\"small muted\">{}</p>",
            esc(&t("dashboard.no_stock"))
        ));
    } else {
        s.push_str("<div class=\"search-scope\">");
        s.push_str(&toolbar_html(lang, Some("/api/reports/stock/export.csv")));
        s.push_str(&format!(
            "<div class=\"table-wrap\"><table class=\"tbl\"><thead><tr><th>{}</th><th>{}</th><th class=\"num\">{}</th></tr></thead><tbody>",
            esc(&t("col.product")),
            esc(&t("col.warehouse")),
            esc(&t("col.balance"))
        ));
        for row in &balances {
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
                "<tr><td>{}</td><td>{}</td><td class=\"num\">{}</td></tr>",
                esc(product),
                esc(warehouse),
                esc(&balance.to_string())
            ));
        }
        s.push_str("</tbody></table></div></div>");
    }

    // Chart boot: fetch the two reports, draw uPlot bar charts.
    // window.__metaInitDashboard re-runs on theme toggle (colors change).
    let js_no_stock = serde_json::to_string(&t("chart.no_stock")).unwrap_or_default();
    let js_balance = serde_json::to_string(&t("col.balance")).unwrap_or_default();
    let js_no_sales = serde_json::to_string(&t("chart.no_sales")).unwrap_or_default();
    let js_sale = serde_json::to_string(&t("chart.sale")).unwrap_or_default();
    let js_revenue = serde_json::to_string(&t("col.revenue")).unwrap_or_default();
    let js_cogs = serde_json::to_string(&t("col.cogs")).unwrap_or_default();
    let js_profit = serde_json::to_string(&t("col.profit")).unwrap_or_default();
    s.push_str(&format!(
        "<script>\
         window.__metaCharts = window.__metaCharts || [];\
         window.__metaInitDashboard = function () {{\
           if (typeof uPlot === 'undefined') return;\
           (window.__metaCharts || []).forEach(function (c) {{ try {{ c.destroy(); }} catch (e) {{}} }});\
           window.__metaCharts = [];\
           var dark = document.documentElement.getAttribute('data-theme') === 'dark';\
           var grid = dark ? '#27272a' : '#e2e8f0';\
           var txt = dark ? '#a1a1aa' : '#64748b';\
           var blue = '#2563eb', green = '#059669', slate = '#64748b';\
           function bars(opts) {{ return uPlot.paths.bars(Object.assign({{ size: [0.55] }}, opts || {{}})); }}\
           fetch('/api/reports/stock').then(function (r) {{ return r.json(); }}).then(function (rows) {{\
             var box = document.getElementById('chart-stock');\
             if (!box) return;\
             var labels = rows.map(function (r) {{ return r.product_name || '?'; }});\
             var vals = rows.map(function (r) {{ return Number(r.balance) || 0; }});\
             if (!rows.length) {{ box.innerHTML = '<p class=\"small muted\">' + {} + '</p>'; return; }}\
             var u = new uPlot({{\
               width: box.clientWidth || 480, height: 220,\
               axes: [ {{ stroke: txt, grid: {{ show: false }}, values: function (u, vals) {{ return vals.map(function (v) {{ return labels[v] || ''; }}); }} }}, {{ grid: {{ stroke: grid }}, stroke: txt, size: 44 }} ],\
               series: [ {{}}, {{ label: {}, fill: blue, stroke: blue, paths: bars(), points: {{ show: false }} }} ],\
               legend: {{ show: false }}\
             }}, [ labels.map(function (_, i) {{ return i; }}), vals ], box);\
             window.__metaCharts.push(u);\
           }});\
           fetch('/api/reports/cogs').then(function (r) {{ return r.json(); }}).then(function (d) {{\
             var box = document.getElementById('chart-cogs');\
             if (!box) return;\
             var rows = (d.rows || []).slice(0, 10);\
             if (!rows.length) {{ box.innerHTML = '<p class=\"small muted\">' + {} + '</p>'; return; }}\
             var labels = rows.map(function (r) {{ return String(r.document_id || '').slice(0, 8); }});\
             var rev = rows.map(function (r) {{ return Number(r.revenue) || 0; }});\
             var cogs = rows.map(function (r) {{ return Number(r.cogs) || 0; }});\
             var prof = rows.map(function (r) {{ return Number(r.profit) || 0; }});\
             var x = labels.map(function (_, i) {{ return i; }});\
             var u = new uPlot({{\
               width: box.clientWidth || 480, height: 220,\
               axes: [ {{ stroke: txt, grid: {{ show: false }}, values: function (u, vals) {{ return vals.map(function (v) {{ return labels[v] || ''; }}); }} }}, {{ grid: {{ stroke: grid }}, stroke: txt, size: 44 }} ],\
               series: [ {{ label: {}, value: function (u, v) {{ return labels[v] || ''; }} }},\
                 {{ label: {}, fill: blue, stroke: blue, paths: bars({{ size: [0.6] }}), points: {{ show: false }} }},\
                 {{ label: {}, fill: slate, stroke: slate, paths: bars({{ size: [0.38] }}), points: {{ show: false }} }},\
                 {{ label: {}, fill: green, stroke: green, paths: bars({{ size: [0.18] }}), points: {{ show: false }} }} ],\
               legend: {{ show: true }}\
             }}, [ x, rev, cogs, prof ], box);\
             window.__metaCharts.push(u);\
           }});\
         }};\
         window.__metaInitDashboard();\
         </script>",
        js_no_stock, js_balance, js_no_sales, js_sale, js_revenue, js_cogs, js_profit
    ));
    Ok(s)
}

/// GET /ui/reports/stock — stock balances as an HTML table.
/// Step 9.2: `?as_of=<ISO8601>` shows the balances as of then.
pub async fn stock_report_fragment(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    let t = |key: &str| crate::i18n::t(lang, key);
    match crate::api::stock_report(State(state.clone()), Query(params)).await {
        Ok(Json(JsonValue::Array(rows))) => {
            let mut s = format!(
                "<h1 class=\"page-title\">{}</h1><div class=\"search-scope\">",
                esc(&t("nav.stock"))
            );
            s.push_str(&toolbar_html(lang, Some("/api/reports/stock/export.csv")));
            s.push_str(&format!(
                "<div class=\"table-wrap\"><table class=\"tbl\">\
                 <thead><tr>\
                 <th>{}</th><th>{}</th><th class=\"num\">{}</th>\
                 </tr></thead><tbody>",
                esc(&t("col.product")),
                esc(&t("col.warehouse")),
                esc(&t("col.balance"))
            ));
            if rows.is_empty() {
                s.push_str(&format!(
                    "<tr class=\"empty-row\"><td colspan=\"3\">{}</td></tr>",
                    esc(&t("report.stock_empty"))
                ));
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
                    "<tr><td>{}</td><td>{}</td><td class=\"num\">{}</td></tr>",
                    esc(product),
                    esc(warehouse),
                    esc(&balance.to_string())
                ));
            }
            s.push_str("</tbody></table></div></div>");
            Html(s)
        }
        Ok(_) => err_html(lang, &t("err.unexpected_report")),
        Err(e) => err_html(lang, &e.message),
    }
}

/// GET /ui/reports/trial-balance — the trial balance as an HTML table
/// (step 8.2): account, debit, credit, balance, plus totals.
/// Step 9.2: `?as_of=<ISO8601>` shows the trial balance as of then.
pub async fn trial_balance_fragment(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    let t = |key: &str| crate::i18n::t(lang, key);
    match crate::api::trial_balance(State(state.clone()), Query(params)).await {
        Ok(Json(report)) => {
            let accounts = report
                .get("accounts")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let mut s = format!(
                "<h1 class=\"page-title\">{}</h1><div class=\"search-scope\">",
                esc(&t("nav.trial_balance"))
            );
            s.push_str(&toolbar_html(lang, Some("/api/reports/trial-balance/export.csv")));
            s.push_str(&format!(
                "<div class=\"table-wrap\"><table class=\"tbl\">\
                 <thead><tr>\
                 <th>{}</th><th>{}</th><th class=\"num\">{}</th><th class=\"num\">{}</th><th class=\"num\">{}</th>\
                 </tr></thead><tbody>",
                esc(&t("col.account")),
                esc(&t("col.name")),
                esc(&t("col.debit")),
                esc(&t("col.credit")),
                esc(&t("col.balance"))
            ));
            if accounts.is_empty() {
                s.push_str(&format!(
                    "<tr class=\"empty-row\"><td colspan=\"5\">{}</td></tr>",
                    esc(&t("report.tb_empty"))
                ));
            }
            for row in &accounts {
                let account = row.get("account").and_then(|v| v.as_str()).unwrap_or("?");
                let name = row.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                let debit = row.get("debit").cloned().unwrap_or(JsonValue::Null);
                let credit = row.get("credit").cloned().unwrap_or(JsonValue::Null);
                let balance = row.get("balance").cloned().unwrap_or(JsonValue::Null);
                s.push_str(&format!(
                    "<tr><td class=\"num\">{}</td><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>",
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
                "</tbody><tfoot><tr><td colspan=\"2\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>",
                esc(&t("common.total")),
                esc(&total_debit.to_string()),
                esc(&total_credit.to_string()),
                esc(&total_balance.to_string())
            ));
            s.push_str("</tfoot></table></div></div>");
            Html(s)
        }
        Err(e) => err_html(lang, &e.message),
    }
}

/// GET /ui/reports/custom/{name} — a declarative report (step 9.4)
/// as an HTML table: the group_by columns first, then the metrics.
pub async fn custom_report_fragment(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    let t = |key: &str| crate::i18n::t(lang, key);
    match crate::api::custom_report(State(state.clone()), Path(name.clone())).await {
        Ok(Json(report)) => {
            let title = crate::metadata::find_report(&state.schema_snapshot(), &name)
                .map(|r| {
                    if r.label.is_empty() {
                        r.name.clone()
                    } else {
                        r.label.clone()
                    }
                })
                .unwrap_or_else(|| name.clone());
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
                "<h1 class=\"page-title\">{}</h1><div class=\"search-scope\">",
                esc(&title)
            );
            s.push_str(&toolbar_html(lang, Some(&format!(
                "/api/reports/custom/{}/export.csv",
                name
            ))));
            // v1.0, block 1: the same report in the Report Designer
            // (filters, pivot, chart, saved variants, drill-down).
            s.push_str(&format!(
                "<div style=\"margin-bottom: 12px;\"><a class=\"btn btn-sm\" href=\"/ui/reports/designer/{}\">{} {}</a></div>",
                esc(&name),
                icon("chart"),
                esc(&t("report.open_designer"))
            ));
            s.push_str(
                "<div class=\"table-wrap\"><table class=\"tbl\">\
                 <thead><tr>",
            );
            for col in &columns {
                s.push_str(&format!(
                    "<th>{}</th>",
                    esc(col.as_str().unwrap_or("?"))
                ));
            }
            s.push_str("</tr></thead><tbody>");
            if rows.is_empty() {
                s.push_str(&format!(
                    "<tr class=\"empty-row\"><td colspan=\"{}\">{}</td></tr>",
                    columns.len().max(1),
                    esc(&t("table.no_rows"))
                ));
            }
            for row in &rows {
                s.push_str("<tr>");
                for col in &columns {
                    let key = col.as_str().unwrap_or("");
                    let value = row.get(key).cloned().unwrap_or(JsonValue::Null);
                    let num_class = if is_num(&value) { " class=\"num\"" } else { "" };
                    s.push_str(&format!(
                        "<td{}>{}</td>",
                        num_class,
                        esc(&value.to_string())
                    ));
                }
                s.push_str("</tr>");
            }
            s.push_str("</tbody></table></div></div>");
            Html(s)
        }
        Err(e) => err_html(lang, &e.message),
    }
}

/// GET /ui/jobs — scheduled jobs (step 7.4): each job with its latest
/// run, plus the recent run history.
pub async fn jobs_fragment(State(state): State<ApiState>, headers: HeaderMap) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    match jobs_inner(&state, lang).await {
        Ok(html) => Html(html),
        Err(e) => err_html(lang, &e.message),
    }
}

async fn jobs_inner(state: &ApiState, lang: &str) -> Result<String, ApiError> {
    let t = |key: &str| crate::i18n::t(lang, key);
    let jobs = crate::jobs::list_jobs(state).await?;
    let runs = crate::jobs::recent_runs(state, 20).await?;
    let mut s = format!("<h1 class=\"page-title\">{}</h1>", esc(&t("jobs.title")));
    if jobs.is_empty() {
        s.push_str(&format!(
            "<p class=\"small muted\">{}</p>",
            t("jobs.empty")
        ));
        return Ok(s);
    }
    s.push_str(&format!(
        "<div class=\"table-wrap\" style=\"margin-bottom: 20px;\"><table class=\"tbl\"><thead><tr><th>{}</th><th>{}</th><th class=\"num\">{}</th><th>{}</th><th></th></tr></thead><tbody>",
        esc(&t("jobs.col.job")),
        esc(&t("jobs.col.type")),
        esc(&t("jobs.col.interval")),
        esc(&t("jobs.col.last_run"))
    ));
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
                    format!(
                        "<span class=\"badge badge-success\">{}</span>",
                        esc(&t("jobs.status.ok"))
                    )
                } else {
                    format!(
                        "<span class=\"badge badge-danger\">{}</span>",
                        esc(&t("jobs.status.error"))
                    )
                };
                format!("{} {}", badge, esc(started))
            }
            _ => format!(
                "<span class=\"muted\">{}</span>",
                esc(&t("jobs.never_run"))
            ),
        };
        s.push_str(&format!(
            "<tr><td style=\"font-weight: 600;\">{}</td><td>{}</td><td class=\"num\">{}</td><td>{}</td>\
             <td><button hx-post=\"/ui/jobs/{}/run\" hx-target=\"#content\" class=\"btn btn-sm btn-primary\">{}</button></td></tr>",
            esc(name),
            esc(kind),
            esc(&t("jobs.seconds").replace("{n}", &interval)),
            last_html,
            esc(name),
            esc(&t("jobs.run_now"))
        ));
    }
    s.push_str("</tbody></table></div>");
    s.push_str(&format!("<h3>{}</h3>", esc(&t("jobs.run_history"))));
    if runs.is_empty() {
        s.push_str(&format!(
            "<p class=\"small muted\">{}</p>",
            esc(&t("jobs.no_runs"))
        ));
    } else {
        s.push_str("<div class=\"search-scope\">");
        s.push_str(&toolbar_html(lang, None));
        s.push_str(&format!(
            "<div class=\"table-wrap\"><table class=\"tbl\"><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>",
            esc(&t("jobs.col.job")),
            esc(&t("jobs.col.started")),
            esc(&t("jobs.col.status")),
            esc(&t("jobs.col.output"))
        ));
        for run in &runs {
            let job = run.get("job_name").and_then(|v| v.as_str()).unwrap_or("?");
            let started = run.get("started_at").and_then(|v| v.as_str()).unwrap_or("?");
            let status = run.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            let output = run.get("output").and_then(|v| v.as_str()).unwrap_or("");
            let badge = if status == "ok" {
                format!(
                    "<span class=\"badge badge-success\">{}</span>",
                    esc(&t("jobs.status.ok"))
                )
            } else {
                format!(
                    "<span class=\"badge badge-danger\">{}</span>",
                    esc(&t("jobs.status.error"))
                )
            };
            s.push_str(&format!(
                "<tr><td>{}</td><td class=\"num\">{}</td><td>{}</td><td class=\"small\" style=\"white-space: pre-wrap;\">{}</td></tr>",
                esc(job),
                esc(started),
                badge,
                esc(output)
            ));
        }
        s.push_str("</tbody></table></div></div>");
    }
    Ok(s)
}

/// POST /ui/jobs/{name}/run — run one job now, refresh the Jobs page.
pub async fn run_job_form(
    State(state): State<ApiState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    match run_job_form_inner(&state, &name, lang).await {
        Ok(html) => Html(html),
        Err(e) => err_html(lang, &e.message),
    }
}

async fn run_job_form_inner(state: &ApiState, name: &str, lang: &str) -> Result<String, ApiError> {
    let t = |key: &str| crate::i18n::t(lang, key);
    let job = state
        .schema_snapshot()
        .jobs
        .iter()
        .find(|j| j.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| ApiError::not_found(t("err.job_not_found").replace("{name}", name)))?
        .clone();
    let (status, _output) = crate::jobs::run_job(state, &job).await;
    let banner = ok_html(
        &t("jobs.finished")
            .replace("{name}", &job.name)
            .replace("{status}", &status),
    );
    let mut html = jobs_inner(state, lang).await?;
    html.insert_str(0, &banner);
    Ok(html)
}

/// GET /ui/reports/cogs — FIFO costing (step 9.1) as an HTML table:
/// every sale's revenue, COGS and profit, plus totals.
pub async fn cogs_fragment(State(state): State<ApiState>, headers: HeaderMap) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    let t = |key: &str| crate::i18n::t(lang, key);
    match crate::api::cogs_report(State(state.clone())).await {
        Ok(Json(report)) => {
            let rows = report
                .get("rows")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let mut s = format!(
                "<h1 class=\"page-title\">{}</h1><p class=\"page-sub\">{}</p><div class=\"search-scope\">",
                esc(&t("nav.cogs")),
                esc(&t("report.cogs_sub"))
            );
            s.push_str(&toolbar_html(lang, Some("/api/reports/cogs/export.csv")));
            s.push_str(&format!(
                "<div class=\"table-wrap\"><table class=\"tbl\">\
                 <thead><tr>\
                 <th>{}</th><th>{}</th><th>{}</th><th class=\"num\">{}</th><th class=\"num\">{}</th><th class=\"num\">{}</th><th class=\"num\">{}</th>\
                 </tr></thead><tbody>",
                esc(&t("col.document")),
                esc(&t("col.item")),
                esc(&t("col.warehouse")),
                esc(&t("col.qty")),
                esc(&t("col.revenue")),
                esc(&t("col.cogs")),
                esc(&t("col.profit"))
            ));
            if rows.is_empty() {
                s.push_str(&format!(
                    "<tr class=\"empty-row\"><td colspan=\"7\">{}</td></tr>",
                    esc(&t("report.cogs_empty"))
                ));
            }
            for row in &rows {
                let doc = row.get("document_type").and_then(|v| v.as_str()).unwrap_or("?");
                let id = row.get("document_id").and_then(|v| v.as_str()).unwrap_or("?");
                let item = row.get("item").and_then(|v| v.as_str()).unwrap_or("?");
                let wh = row.get("warehouse").and_then(|v| v.as_str()).unwrap_or("?");
                let qty = row.get("quantity").cloned().unwrap_or(JsonValue::Null);
                let revenue = row.get("revenue").cloned().unwrap_or(JsonValue::Null);
                let cogs = row.get("cogs").cloned().unwrap_or(JsonValue::Null);
                let profit = row.get("profit").cloned().unwrap_or(JsonValue::Null);
                s.push_str(&format!(
                    "<tr><td>{} <span class=\"hash\">{}</span></td><td class=\"hash\">{}</td><td class=\"hash\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>",
                    esc(doc), esc(id), esc(item), esc(wh),
                    esc(&qty.to_string()), esc(&revenue.to_string()),
                    esc(&cogs.to_string()), esc(&profit.to_string())
                ));
            }
            let tr = report.get("total_revenue").cloned().unwrap_or(JsonValue::Null);
            let tc = report.get("total_cogs").cloned().unwrap_or(JsonValue::Null);
            let tp = report.get("total_profit").cloned().unwrap_or(JsonValue::Null);
            s.push_str(&format!(
                "</tbody><tfoot><tr><td colspan=\"4\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>",
                esc(&t("common.total")),
                esc(&tr.to_string()), esc(&tc.to_string()), esc(&tp.to_string())
            ));
            s.push_str("</tfoot></table></div></div>");
            Html(s)
        }
        Err(e) => err_html(lang, &e.message),
    }
}

/// GET /ui/system/verify — the hash-chain verdict (step 9.3) as a page:
/// ok → green badge with the row count; broken → the tampered rows.
pub async fn verify_fragment(State(state): State<ApiState>, headers: HeaderMap) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    let t = |key: &str| crate::i18n::t(lang, key);
    match crate::system::verify_integrity(&state.pool, &state.schema_snapshot()).await {
        Ok(report) => {
            let ok = report.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let checked = report.get("checked").cloned().unwrap_or(JsonValue::Null);
            let legacy = report.get("legacy").cloned().unwrap_or(JsonValue::Null);
            let broken = report
                .get("broken")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let mut s = format!(
                "<h1 class=\"page-title\">{}</h1><p class=\"page-sub\">{}</p>",
                esc(&t("verify.title")),
                esc(&t("verify.sub"))
            );
            if ok {
                let rows_text = t("verify.rows_checked")
                    .replace(
                        "{checked}",
                        &format!("<span class=\"num\">{}</span>", esc(&checked.to_string())),
                    )
                    .replace(
                        "{legacy}",
                        &format!("<span class=\"num\">{}</span>", esc(&legacy.to_string())),
                    );
                s.push_str(&format!(
                    "<div class=\"card\" style=\"margin-bottom: 16px;\"><span class=\"badge badge-success\">{}</span>\
                     <p style=\"margin: 12px 0 0;\">{}</p></div>",
                    esc(&t("verify.verified_badge")),
                    rows_text
                ));
            } else {
                s.push_str(&format!(
                    "<div class=\"alert alert-error\">{}</div>",
                    esc(&t("verify.failed"))
                ));
                s.push_str(&format!(
                    "<div class=\"table-wrap\"><table class=\"tbl\"><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>",
                    esc(&t("verify.col.table")),
                    esc(&t("verify.col.id")),
                    esc(&t("verify.col.reason")),
                    esc(&t("verify.col.expected")),
                    esc(&t("verify.col.stored"))
                ));
                for row in &broken {
                    let table = row.get("table").and_then(|v| v.as_str()).unwrap_or("?");
                    let id = row.get("id").cloned().unwrap_or(JsonValue::Null);
                    let reason = row.get("reason").and_then(|v| v.as_str()).unwrap_or("?");
                    let reason_text = if reason.contains("prev_hash") {
                        t("verify.reason.prev_hash")
                    } else if reason.contains("row_hash") {
                        t("verify.reason.row_hash")
                    } else {
                        reason.to_string()
                    };
                    let expected = row
                        .get("expected")
                        .or_else(|| row.get("expected_prev"))
                        .cloned()
                        .unwrap_or(JsonValue::Null);
                    let stored = row
                        .get("stored")
                        .or_else(|| row.get("stored_prev"))
                        .cloned()
                        .unwrap_or(JsonValue::Null);
                    s.push_str(&format!(
                        "<tr><td>{}</td><td class=\"num\">{}</td><td>{}</td><td class=\"hash\">{}</td><td class=\"hash\">{}</td></tr>",
                        esc(table),
                        esc(&id.to_string()),
                        esc(&reason_text),
                        esc(&expected.as_str().unwrap_or("")),
                        esc(&stored.as_str().unwrap_or(""))
                    ));
                }
                s.push_str("</tbody></table></div>");
            }
            s.push_str(&format!(
                "<button class=\"btn\" hx-get=\"/ui/system/verify\" hx-target=\"#content\">{}</button>",
                esc(&t("verify.run_again"))
            ));
            Html(s)
        }
        Err(e) => err_html(lang, &e.message),
    }
}

/// GET /ui/outbox — the transactional outbox (step 8.4): newest rows,
/// their status, attempts and last error.
pub async fn outbox_fragment(State(state): State<ApiState>, headers: HeaderMap) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    let t = |key: &str| crate::i18n::t(lang, key);
    match crate::outbox::list_outbox(&state, 50).await {
        Ok(rows) => {
            let mut s = format!(
                "<h1 class=\"page-title\">{}</h1><p class=\"page-sub\">{}</p><div class=\"search-scope\">",
                esc(&t("nav.outbox")),
                esc(&t("outbox.sub"))
            );
            s.push_str(&toolbar_html(lang, None));
            s.push_str(&format!(
                "<div class=\"table-wrap\"><table class=\"tbl\"><thead><tr><th>{}</th><th>{}</th><th>{}</th><th class=\"num\">{}</th><th>{}</th><th>{}</th></tr></thead><tbody>",
                esc(&t("outbox.col.topic")),
                esc(&t("outbox.col.url")),
                esc(&t("jobs.col.status")),
                esc(&t("outbox.col.attempts")),
                esc(&t("outbox.col.created")),
                esc(&t("outbox.col.last_error"))
            ));
            if rows.is_empty() {
                s.push_str(&format!(
                    "<tr class=\"empty-row\"><td colspan=\"6\">{}</td></tr>",
                    esc(&t("outbox.empty"))
                ));
            }
            for row in &rows {
                let topic = row.get("topic").and_then(|v| v.as_str()).unwrap_or("?");
                let url = row.get("url").and_then(|v| v.as_str()).unwrap_or("?");
                let status = row.get("status").and_then(|v| v.as_str()).unwrap_or("?");
                let attempts = row.get("attempts").cloned().unwrap_or(JsonValue::Null);
                let created = row.get("created_at").and_then(|v| v.as_str()).unwrap_or("?");
                let last_error = row.get("last_error").and_then(|v| v.as_str()).unwrap_or("");
                let badge = match status {
                    "sent" => format!(
                        "<span class=\"badge badge-success\">{}</span>",
                        esc(&t("outbox.status.sent"))
                    ),
                    "pending" => format!(
                        "<span class=\"badge badge-warning\">{}</span>",
                        esc(&t("outbox.status.pending"))
                    ),
                    "sending" => format!(
                        "<span class=\"badge badge-warning\">{}</span>",
                        esc(&t("outbox.status.sending"))
                    ),
                    _ => format!(
                        "<span class=\"badge badge-danger\">{}</span>",
                        esc(&t("outbox.status.failed"))
                    ),
                };
                s.push_str(&format!(
                    "<tr><td>{}</td><td class=\"small\">{}</td><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"small\">{}</td></tr>",
                    esc(topic), esc(url), badge,
                    esc(&attempts.to_string()), esc(created), esc(last_error)
                ));
            }
            s.push_str("</tbody></table></div></div>");
            s.push_str(&format!(
                "<div class=\"form-actions\"><button class=\"btn\" hx-post=\"/api/outbox/deliver\" hx-target=\"#content\" hx-swap=\"none\">{}</button></div>",
                esc(&t("outbox.deliver_now"))
            ));
            Html(s)
        }
        Err(e) => err_html(lang, &e.message),
    }
}

/// GET /ui/approval — the AI approval queue (v1.0, block 3):
/// every AI-proposed document, pending and decided, with Approve /
/// Reject buttons for the pending ones. The buttons POST JSON to
/// the API endpoints (`/api/approval/{id}/approve|reject`) and
/// refresh this fragment with htmx.ajax — the same pattern the
/// report designer uses for its JSON API calls (stock htmx posts
/// form-encoded bodies, which the JSON API does not accept).
pub async fn approval_fragment(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    match approval_inner(&state, lang).await {
        Ok(html) => Html(html),
        Err(e) => err_html(lang, &e.message),
    }
}

async fn approval_inner(state: &ApiState, lang: &str) -> Result<String, ApiError> {
    let t = |key: &str| crate::i18n::t(lang, key);
    let rows = crate::approval::list_queue_rows(&state.pool).await?;
    let mut s = format!(
        "<h1 class=\"page-title\">{}</h1><p class=\"page-sub\">{}</p><div class=\"search-scope\">",
        esc(&t("approval.title")),
        esc(&t("approval.sub"))
    );
    s.push_str(&toolbar_html(lang, None));
    s.push_str(&format!(
        "<div class=\"table-wrap\"><table class=\"tbl\"><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>",
        esc(&t("approval.col.document")),
        esc(&t("approval.col.proposed_by")),
        esc(&t("jobs.col.status")),
        esc(&t("approval.col.proposed")),
        esc(&t("approval.col.payload")),
        esc(&t("approval.col.decision"))
    ));
    if rows.is_empty() {
        s.push_str(&format!(
            "<tr class=\"empty-row\"><td colspan=\"6\">{}</td></tr>",
            esc(&t("approval.empty"))
        ));
    }
    for row in &rows {
        let id = row.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let doc = row.get("document").and_then(|v| v.as_str()).unwrap_or("?");
        let by = row.get("proposed_by").and_then(|v| v.as_str()).unwrap_or("—");
        let status = row.get("status").and_then(|v| v.as_str()).unwrap_or("?");
        let created = row.get("created_at").and_then(|v| v.as_str()).unwrap_or("?");
        let payload = row.get("payload").cloned().unwrap_or(JsonValue::Null);
        let payload_text = serde_json::to_string(&payload).unwrap_or_default();
        let payload_short = if payload_text.len() > 160 {
            format!("{}…", &payload_text[..160])
        } else {
            payload_text
        };
        let badge = match status {
            "pending" => format!(
                "<span class=\"badge badge-warning\">{}</span>",
                esc(&t("approval.status.pending"))
            ),
            "approved" => format!(
                "<span class=\"badge badge-success\">{}</span>",
                esc(&t("approval.status.approved"))
            ),
            _ => format!(
                "<span class=\"badge badge-danger\">{}</span>",
                esc(&t("approval.status.rejected"))
            ),
        };
        let decision = match status {
            "pending" => format!(
                "<div style=\"display: flex; gap: 6px; align-items: center; flex-wrap: wrap;\">\
                 <button class=\"btn btn-sm btn-primary\" type=\"button\" onclick=\"metaApproveQueue('{}');\">{} {}</button>\
                 <input type=\"text\" id=\"reject-reason-{}\" placeholder=\"{}\" autocomplete=\"off\" style=\"max-width: 180px;\">\
                 <button class=\"btn btn-sm\" type=\"button\" onclick=\"metaRejectQueue('{}');\">{}</button>\
                 </div>",
                esc(id),
                icon("check"),
                esc(&t("approval.approve")),
                esc(id),
                esc(&t("approval.reject_placeholder")),
                esc(id),
                esc(&t("approval.reject"))
            ),
            _ => {
                let reason = row.get("reason").and_then(|v| v.as_str()).unwrap_or("");
                let decided = row.get("decided_at").and_then(|v| v.as_str()).unwrap_or("");
                if reason.is_empty() {
                    esc(decided)
                } else {
                    format!("{} — {}", esc(decided), esc(reason))
                }
            }
        };
        s.push_str(&format!(
            "<tr><td style=\"font-weight: 600;\">{}</td><td>{}</td><td>{}</td><td class=\"num\">{}</td><td class=\"small hash\" style=\"max-width: 320px; overflow-wrap: anywhere;\">{}</td><td>{}</td></tr>",
            esc(doc), esc(by), badge, esc(created), esc(&payload_short), decision
        ));
    }
    s.push_str("</tbody></table></div></div>");
    s.push_str("<p id=\"approval-status\" class=\"small muted\"></p>");
    let js_approve_failed = serde_json::to_string(&t("approval.approve_failed")).unwrap_or_default();
    let js_reject_failed = serde_json::to_string(&t("approval.reject_failed")).unwrap_or_default();
    let js_unknown = serde_json::to_string(&t("common.unknown_error")).unwrap_or_default();
    s.push_str(&format!(
        "<script>\
         window.metaApproveQueue = function (id) {{\
           var status = document.getElementById('approval-status');\
           fetch('/api/approval/' + encodeURIComponent(id) + '/approve', {{ method: 'POST' }})\
             .then(function (r) {{ return r.json().then(function (d) {{ return {{ ok: r.ok, d: d }}; }}); }})\
             .then(function (res) {{\
               if (!res.ok) {{ if (status) status.textContent = {} + (res.d.error || {}); return; }}\
               htmx.ajax('GET', '/ui/approval', {{ target: '#content', swap: 'innerHTML' }});\
             }});\
         }};\
         window.metaRejectQueue = function (id) {{\
           var status = document.getElementById('approval-status');\
           var el = document.getElementById('reject-reason-' + id);\
           var reason = el ? el.value.trim() : '';\
           fetch('/api/approval/' + encodeURIComponent(id) + '/reject', {{\
             method: 'POST', headers: {{ 'Content-Type': 'application/json' }},\
             body: JSON.stringify({{ reason: reason }})\
           }})\
             .then(function (r) {{ return r.json().then(function (d) {{ return {{ ok: r.ok, d: d }}; }}); }})\
             .then(function (res) {{\
               if (!res.ok) {{ if (status) status.textContent = {} + (res.d.error || {}); return; }}\
               htmx.ajax('GET', '/ui/approval', {{ target: '#content', swap: 'innerHTML' }});\
             }});\
         }};\
         </script>",
        js_approve_failed, js_unknown, js_reject_failed, js_unknown
    ));
    Ok(s)
}

/// Resolve a reference-field value (an id) to its display name.
async fn ref_display_name(state: &ApiState, field: &crate::metadata::FieldDef, value: &JsonValue) -> String {
    let Some(id) = value.as_str() else {
        return esc(&value.to_string());
    };
    let Some(ref_name) = field.reference.as_deref() else {
        return esc(id);
    };
    let Some(entity) = crate::metadata::resolve_entity(&state.schema_snapshot(), ref_name) else {
        return esc(id);
    };
    match db::get_row(&state.pool, &entity, id).await {
        Ok(Some(row)) => row
            .get("name")
            .and_then(|v| v.as_str())
            .map(|n| esc(n))
            .unwrap_or_else(|| esc(id)),
        _ => esc(id),
    }
}

/// GET /ui/documents/{doc}/{id}/print — a print-friendly invoice (step 10.3):
/// a standalone page (not an HTMX fragment) with @media print CSS,
/// document number, date, lines table and the exact total.
pub async fn print_invoice(
    State(state): State<ApiState>,
    Path((doc_name, id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    match print_invoice_inner(
        &state,
        &doc_name,
        &id,
        params.get("template").map(|s| s.as_str()),
        lang,
    )
    .await
    {
        Ok(html) => Html(html),
        Err(e) => Html(format!(
            "<!DOCTYPE html><html lang=\"{}\"><head><title>{}</title><link rel=\"stylesheet\" href=\"/static/app.css\"></head><body><div class=\"content\"><div class=\"alert alert-error\">{}</div></div></body></html>",
            crate::i18n::lang_attr(lang),
            esc(&crate::i18n::t(lang, "common.error")),
            crate::i18n::t(lang, "common.error_prefix").replace("{msg}", &esc(&e.message))
        )),
    }
}

async fn print_invoice_inner(
    state: &ApiState,
    doc_name: &str,
    id: &str,
    template_name: Option<&str>,
    lang: &str,
) -> Result<String, ApiError> {
    use rust_decimal::Decimal;
    let t = |key: &str| crate::i18n::t(lang, key);
    let schema = state.schema_snapshot();
    let entity = crate::metadata::resolve_entity(&schema, doc_name)
        .filter(|e| e.kind == EntityKind::Document)
        .ok_or_else(|| ApiError::not_found(t("err.entity_not_found").replace("{name}", doc_name)))?;
    // v1.0, block 1: a print template from schema.yaml shapes the
    // page — `?template=` picks one by name, otherwise the first
    // template declared for this document wins, otherwise the plain
    // layout (all reference header fields, all line fields).
    let template = match template_name {
        Some(name) => Some(
            schema
                .find_print_template(name)
                .ok_or_else(|| {
                    ApiError::not_found(
                        t("err.print_template_not_found").replace("{name}", name),
                    )
                })?,
        ),
        None => schema
            .print_templates
            .iter()
            .find(|t| t.document.eq_ignore_ascii_case(doc_name)),
    };
    let title = template
        .map(|t| t.title.as_str())
        .unwrap_or("__default__");
    let title = if title.is_empty() || title == "__default__" {
        t("print.default_title")
    } else {
        title.to_string()
    };
    let row = db::get_row(&state.pool, &entity, id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found(
                t("err.not_found")
                    .replace("{entity}", &entity.name)
                    .replace("{id}", id),
            )
        })?;
    let lines = db::get_lines(&state.pool, &entity, id).await?;
    let date = row.get("date").and_then(|v| v.as_str()).unwrap_or("");
    let posted = row.get("posted").and_then(|v| v.as_i64()).unwrap_or(0);

    let mut s = format!(
        "<!DOCTYPE html><html lang=\"{}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{} — ",
        crate::i18n::lang_attr(lang),
        esc(&t("print.invoice_title"))
    );
    s.push_str(&esc(id));
    s.push_str(&format!(
        "</title><link rel=\"stylesheet\" href=\"/static/app.css\"></head><body><div class=\"content\">\
         <div class=\"no-print\" style=\"margin-bottom: 16px;\"><button class=\"btn btn-primary\" onclick=\"window.print()\">{}</button></div>",
        esc(&t("common.print"))
    ));
    // Header.
    let badge = if posted == 1 {
        format!(
            "<span class=\"badge badge-success\">{}</span>",
            esc(&t("common.posted"))
        )
    } else {
        format!("<span class=\"badge\">{}</span>", esc(&t("common.draft")))
    };
    s.push_str(&format!(
        "<div class=\"invoice-head\"><div><div class=\"invoice-title\">{}</div><div class=\"muted small\">{} · {}</div></div>\
         <div style=\"text-align: right;\"><div style=\"font-weight: 700;\">Meta-ERP</div><div class=\"muted small\">{} <span class=\"hash\">{}</span></div>\
         <div class=\"muted small\">{} <span class=\"num\">{}</span></div><div style=\"margin-top: 6px;\">{}</div></div></div>",
        esc(&title),
        esc(&entity.label),
        esc(&entity.name),
        esc(&t("print.document")),
        esc(id),
        esc(&t("col.date")),
        esc(date),
        badge
    ));
    // Bill-to: the template's header fields when it names any
    // (references resolved to names), else every reference field.
    let header_field_defs: Vec<&crate::metadata::FieldDef> = match template {
        Some(t) if !t.header_fields.is_empty() => t
            .header_fields
            .iter()
            .filter_map(|name| entity.fields.iter().find(|f| f.name == *name))
            .collect(),
        _ => entity
            .fields
            .iter()
            .filter(|f| f.reference.is_some())
            .collect(),
    };
    let mut bill_to = String::new();
    for field in &header_field_defs {
        if let Some(v) = row.get(&field.name) {
            if !v.is_null() {
                let value = if field.reference.is_some() {
                    ref_display_name(state, field, v).await
                } else if v.is_number() {
                    format!("<span class=\"num\">{}</span>", esc(&v.to_string()))
                } else {
                    esc(&v.to_string())
                };
                bill_to.push_str(&format!(
                    "<dt>{}</dt><dd>{}</dd>",
                    esc(&field_label(lang, &field.name)),
                    value
                ));
            }
        }
    }
    if !bill_to.is_empty() {
        s.push_str(&format!("<div class=\"card\" style=\"margin-bottom: 20px;\"><dl class=\"kv\">{}</dl></div>", bill_to));
    }
    // Lines table + exact Decimal total. The template's line fields
    // when it names any, else every line field; the amount column
    // only appears when both quantity and price are shown.
    let line_field_defs: Vec<&crate::metadata::FieldDef> = match template {
        Some(t) if !t.line_fields.is_empty() => t
            .line_fields
            .iter()
            .filter_map(|name| entity.lines.iter().find(|f| f.name == *name))
            .collect(),
        _ => entity.lines.iter().collect(),
    };
    let show_amount = line_field_defs.iter().any(|f| f.name == "quantity")
        && line_field_defs.iter().any(|f| f.name == "price");
    let mut total = Decimal::ZERO;
    s.push_str("<div class=\"table-wrap\"><table class=\"tbl\"><thead><tr>");
    for f in &line_field_defs {
        let num = matches!(f.field_type, crate::metadata::FieldType::Number | crate::metadata::FieldType::Integer);
        s.push_str(&format!(
            "<th{}>{}</th>",
            if num { " class=\"num\"" } else { "" },
            esc(&field_label(lang, &f.name))
        ));
    }
    if show_amount {
        s.push_str(&format!(
            "<th class=\"num\">{}</th>",
            esc(&t("print.amount"))
        ));
    }
    s.push_str("</tr></thead><tbody>");
    for line in &lines {
        s.push_str("<tr>");
        for f in &line_field_defs {
            let v = line.get(&f.name).cloned().unwrap_or(JsonValue::Null);
            let cell = if f.reference.is_some() {
                ref_display_name(state, f, &v).await
            } else if v.is_number() {
                format!("<span class=\"num\">{}</span>", esc(&v.to_string()))
            } else {
                esc(&v.to_string())
            };
            let num = matches!(f.field_type, crate::metadata::FieldType::Number | crate::metadata::FieldType::Integer);
            s.push_str(&format!("<td{}>{}</td>", if num { " class=\"num\"" } else { "" }, cell));
        }
        let qty = line.get("quantity").and_then(db::json_to_decimal).unwrap_or(Decimal::ZERO);
        let price = line.get("price").and_then(db::json_to_decimal).unwrap_or(Decimal::ZERO);
        let amount = qty * price;
        total += amount;
        if show_amount {
            s.push_str(&format!("<td class=\"num\">{}</td>", amount));
        }
        s.push_str("</tr>");
    }
    if show_amount {
        s.push_str(&format!(
            "</tbody><tfoot><tr><td colspan=\"{}\">{}</td><td class=\"num\">{}</td></tr></tfoot></table></div>",
            line_field_defs.len(),
            esc(&t("common.total")),
            total
        ));
    } else {
        s.push_str("</tbody></table></div>");
    }
    let footer = template
        .map(|t| t.footer.as_str())
        .filter(|f| !f.is_empty())
        .map(|f| f.to_string())
        .unwrap_or_else(|| t("print.footer"));
    s.push_str(&format!(
        "<p class=\"small muted\" style=\"margin-top: 16px;\">{}</p>",
        esc(&footer)
    ));
    s.push_str("</div></body></html>");
    Ok(s)
}
