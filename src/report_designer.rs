//! Report designer (v1.0, block 1): filters, pivot tables, charts,
//! drill-down links and saved filter variants on top of the
//! declarative reports (step 9.4).
//!
//! The SQL stays in `db::custom_report` — built only from
//! schema-validated identifiers. Everything here (filtering, pivot,
//! chart) is computed in Rust over the rows it returns, so no user
//! input ever reaches SQL.
//!
//! Saved variants live in `_report_variants`, created lazily with
//! `CREATE TABLE IF NOT EXISTS` on first use (the coordinator owns
//! `db::init_from_schema`; this table is deliberately not part of it,
//! so a designer-only deployment never touches the core schema).

use std::collections::HashMap;

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Html,
    Json,
};
use rust_decimal::Decimal;
use serde_json::{json, Value as JsonValue};
use crate::db::AnyPool;

use crate::api::ApiState;
use crate::db;
use crate::error::ApiError;
use crate::metadata::{find_report, ChartKind, ReportDef};
use crate::ui::{esc, icon};

// ---------------------------------------------------------------------------
// Shared core: run the report, apply ?filter_<col>= params, build the
// pivot / chart / drill-down views. Used by the JSON API and the UI page.
// ---------------------------------------------------------------------------

/// String form of a cell, used for exact-match filtering and pivot
/// keys: a string cell is its own text, anything else is its JSON
/// text (`12`, `true`, `null`).
fn cell_text(value: &JsonValue) -> String {
    match value {
        JsonValue::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// `?filter_<col>=<value>` params: only columns listed in
/// `report.filters` are allowed (anything else is a 400); an empty
/// value means "no filter" and is skipped, so a filter form with
/// blank inputs still returns the full report.
fn parse_filters(
    report: &ReportDef,
    params: &HashMap<String, String>,
) -> Result<HashMap<String, String>, ApiError> {
    let mut out = HashMap::new();
    for (key, value) in params {
        let Some(col) = key.strip_prefix("filter_") else {
            continue;
        };
        if !report.filters.iter().any(|f| f == col) {
            return Err(ApiError::bad_request(format!(
                "filter '{}' is not a filterable column of report '{}'",
                col, report.name
            )));
        }
        if !value.is_empty() {
            out.insert(col.to_string(), value.clone());
        }
    }
    Ok(out)
}

/// Which metric column carries the pivot value: the metric matching
/// `pivot_value` (same field + aggregation), else the first metric
/// with the same field, else `m_0`.
fn pivot_value_column(report: &ReportDef) -> Option<String> {
    if report.metrics.is_empty() {
        return None;
    }
    if let Some(pv) = &report.pivot_value {
        if let Some((i, _)) = report
            .metrics
            .iter()
            .enumerate()
            .find(|(_, m)| m.field == pv.field && m.agg == pv.agg)
        {
            return Some(format!("m_{}", i));
        }
        if let Some((i, _)) = report
            .metrics
            .iter()
            .enumerate()
            .find(|(_, m)| m.field == pv.field)
        {
            return Some(format!("m_{}", i));
        }
    }
    Some("m_0".to_string())
}

/// Build the pivot object from the (already filtered) rows:
/// `{rows, cols, cells, row_totals, col_totals, grand_total}`.
/// `rows`/`cols` are the distinct key tuples in first-seen order;
/// a cell key is `row-key \u{1f} col-key` (each key is its columns
/// joined with `\u{1f}`); the value is the Decimal SUM of the pivot
/// metric over the matching rows.
fn build_pivot(report: &ReportDef, rows: &[JsonValue]) -> JsonValue {
    let value_col = pivot_value_column(report);
    let mut row_keys: Vec<Vec<String>> = vec![];
    let mut col_keys: Vec<Vec<String>> = vec![];
    let mut cells: HashMap<String, Decimal> = HashMap::new();
    for row in rows {
        let row_key: Vec<String> = report
            .pivot_rows
            .iter()
            .map(|c| row.get(c).map(cell_text).unwrap_or_default())
            .collect();
        let col_key: Vec<String> = report
            .pivot_cols
            .iter()
            .map(|c| row.get(c).map(cell_text).unwrap_or_default())
            .collect();
        if !row_keys.contains(&row_key) {
            row_keys.push(row_key.clone());
        }
        if !col_keys.contains(&col_key) {
            col_keys.push(col_key.clone());
        }
        let add = value_col
            .as_ref()
            .and_then(|c| row.get(c))
            .and_then(db::json_to_decimal)
            .unwrap_or(Decimal::ZERO);
        let key = format!("{}\u{1f}{}", row_key.join("\u{1f}"), col_key.join("\u{1f}"));
        *cells.entry(key).or_insert(Decimal::ZERO) += add;
    }
    let mut cells_json = serde_json::Map::new();
    for (key, sum) in &cells {
        cells_json.insert(key.clone(), db::decimal_json(*sum));
    }
    let mut row_totals = serde_json::Map::new();
    let mut col_totals = serde_json::Map::new();
    let mut grand = Decimal::ZERO;
    for rk in &row_keys {
        let mut total = Decimal::ZERO;
        for ck in &col_keys {
            let key = format!("{}\u{1f}{}", rk.join("\u{1f}"), ck.join("\u{1f}"));
            if let Some(v) = cells.get(&key) {
                total += *v;
            }
        }
        row_totals.insert(rk.join("\u{1f}"), db::decimal_json(total));
        grand += total;
    }
    for ck in &col_keys {
        let mut total = Decimal::ZERO;
        for rk in &row_keys {
            let key = format!("{}\u{1f}{}", rk.join("\u{1f}"), ck.join("\u{1f}"));
            if let Some(v) = cells.get(&key) {
                total += *v;
            }
        }
        col_totals.insert(ck.join("\u{1f}"), db::decimal_json(total));
    }
    json!({
        "rows": row_keys,
        "cols": col_keys,
        "cells": cells_json,
        "row_totals": row_totals,
        "col_totals": col_totals,
        "grand_total": db::decimal_json(grand),
    })
}

/// Run the report and apply the designer views. Returns the JSON the
/// API endpoint serves (and the UI page renders from).
async fn designer_data(
    state: &ApiState,
    name: &str,
    params: &HashMap<String, String>,
) -> Result<JsonValue, ApiError> {
    let schema = state.schema_snapshot();
    let report = find_report(&schema, name)
        .ok_or_else(|| ApiError::not_found(format!("report '{}' not found", name)))?;
    let result = db::custom_report(&state.pool, &schema, report).await?;
    let columns = result
        .get("columns")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let all_rows = result
        .get("rows")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let filters_applied = parse_filters(report, params)?;
    let rows: Vec<JsonValue> = all_rows
        .into_iter()
        .filter(|row| {
            filters_applied.iter().all(|(col, want)| {
                row.get(col).map(cell_text).as_deref() == Some(want.as_str())
            })
        })
        .collect();

    let pivot = if report.pivot_rows.is_empty() {
        JsonValue::Null
    } else {
        build_pivot(report, &rows)
    };

    let chart = match &report.chart {
        Some(chart) => {
            let labels: Vec<JsonValue> = rows
                .iter()
                .map(|row| json!(row.get(&chart.x).map(cell_text).unwrap_or_default()))
                .collect();
            let values: Vec<JsonValue> = rows
                .iter()
                .map(|row| {
                    row.get(&chart.y)
                        .and_then(db::json_to_decimal)
                        .map(db::decimal_json)
                        .unwrap_or(JsonValue::Null)
                })
                .collect();
            json!({
                "kind": chart.kind,
                "labels": labels,
                "values": values,
            })
        }
        None => JsonValue::Null,
    };

    let (drill_down, drill_column) = match &report.drill_down {
        Some(entity) => (
            json!(entity),
            report
                .group_by
                .first()
                .map(|c| json!(c))
                .unwrap_or(JsonValue::Null),
        ),
        None => (JsonValue::Null, JsonValue::Null),
    };

    Ok(json!({
        "report": report.name,
        "columns": columns,
        "rows": rows,
        "pivot": pivot,
        "chart": chart,
        "filters_applied": filters_applied,
        "drill_down": drill_down,
        "drill_column": drill_column,
    }))
}

// ---------------------------------------------------------------------------
// GET /api/reports/designer/{name}?filter_<col>=<value>&...
// ---------------------------------------------------------------------------

pub async fn designer_report(
    State(state): State<ApiState>,
    Path(name): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<JsonValue>, ApiError> {
    Ok(Json(designer_data(&state, &name, &params).await?))
}

// ---------------------------------------------------------------------------
// Saved variants: _report_variants (created lazily, see module docs).
// ---------------------------------------------------------------------------

async fn ensure_variants_table(pool: &AnyPool) -> Result<(), ApiError> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _report_variants (\
         id TEXT PRIMARY KEY, report TEXT NOT NULL, name TEXT NOT NULL, \
         filters_json TEXT NOT NULL, created_at TEXT NOT NULL)",
    )
    .execute(pool)
    .await?;
    Ok(())
}

fn variant_json(id: &str, report: &str, name: &str, filters: &JsonValue, created_at: &str) -> JsonValue {
    json!({
        "id": id,
        "report": report,
        "name": name,
        "filters": filters,
        "created_at": created_at,
    })
}

async fn list_variants_inner(
    pool: &AnyPool,
    report: &str,
) -> Result<Vec<JsonValue>, ApiError> {
    ensure_variants_table(pool).await?;
    let rows = sqlx::query(
        "SELECT id, report, name, filters_json, created_at \
         FROM _report_variants WHERE report = $1 \
         ORDER BY created_at ASC, name ASC",
    )
    .bind(report)
    .fetch_all(pool)
    .await?;
    let mut out = vec![];
    for row in rows {
        use sqlx::Row;
        let id: String = row.try_get("id").unwrap_or_default();
        let name: String = row.try_get("name").unwrap_or_default();
        let filters_text: String = row.try_get("filters_json").unwrap_or_default();
        let created_at: String = row.try_get("created_at").unwrap_or_default();
        let filters: JsonValue =
            serde_json::from_str(&filters_text).unwrap_or_else(|_| json!({}));
        out.push(variant_json(&id, report, &name, &filters, &created_at));
    }
    Ok(out)
}

/// GET /api/reports/designer/{name}/variants — the saved filter
/// variants of this report, oldest first.
pub async fn list_variants(
    State(state): State<ApiState>,
    Path(name): Path<String>,
) -> Result<Json<JsonValue>, ApiError> {
    let schema = state.schema_snapshot();
    if find_report(&schema, &name).is_none() {
        return Err(ApiError::not_found(format!("report '{}' not found", name)));
    }
    Ok(Json(json!(list_variants_inner(&state.pool, &name).await?)))
}

/// POST /api/reports/designer/{name}/variants — save the current
/// filters as a named variant. Body: {"name", "filters": {col: value}}.
/// Filter columns must be listed in `report.filters` (400 otherwise).
pub async fn create_variant(
    State(state): State<ApiState>,
    Path(name): Path<String>,
    Json(body): Json<JsonValue>,
) -> Result<(StatusCode, Json<JsonValue>), ApiError> {
    let schema = state.schema_snapshot();
    let report = find_report(&schema, &name)
        .ok_or_else(|| ApiError::not_found(format!("report '{}' not found", name)))?;
    let variant_name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if variant_name.is_empty() {
        return Err(ApiError::bad_request("variant name must not be empty"));
    }
    let filters = body.get("filters").cloned().unwrap_or(json!({}));
    let filters_obj = filters.as_object().ok_or_else(|| {
        ApiError::bad_request("filters must be an object {column: value}")
    })?;
    for col in filters_obj.keys() {
        if !report.filters.iter().any(|f| f == col) {
            return Err(ApiError::bad_request(format!(
                "filter '{}' is not a filterable column of report '{}'",
                col, report.name
            )));
        }
    }
    ensure_variants_table(&state.pool).await?;
    let id = uuid::Uuid::new_v4().to_string();
    let created_at = chrono::Utc::now().to_rfc3339();
    let filters_text = serde_json::to_string(&filters).unwrap_or_else(|_| "{}".to_string());
    sqlx::query(
        "INSERT INTO _report_variants (id, report, name, filters_json, created_at) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(&id)
    .bind(&report.name)
    .bind(variant_name)
    .bind(&filters_text)
    .bind(&created_at)
    .execute(&state.pool)
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(variant_json(&id, &report.name, variant_name, &filters, &created_at)),
    ))
}

/// DELETE /api/reports/designer/{name}/variants/{id} — delete a saved
/// variant (404 when it does not exist for this report).
pub async fn delete_variant(
    State(state): State<ApiState>,
    Path((name, id)): Path<(String, String)>,
) -> Result<Json<JsonValue>, ApiError> {
    let schema = state.schema_snapshot();
    if find_report(&schema, &name).is_none() {
        return Err(ApiError::not_found(format!("report '{}' not found", name)));
    }
    ensure_variants_table(&state.pool).await?;
    let done = sqlx::query(
        "DELETE FROM _report_variants WHERE report = $1 AND id = $2",
    )
    .bind(&name)
    .bind(&id)
    .execute(&state.pool)
    .await?;
    if done.rows_affected() == 0 {
        return Err(ApiError::not_found(format!(
            "variant '{}' not found for report '{}'",
            id, name
        )));
    }
    Ok(Json(json!({ "deleted": true, "id": id })))
}

// ---------------------------------------------------------------------------
// GET /ui/reports/designer/{name} — the designer page.
// ---------------------------------------------------------------------------

/// Percent-encode a query value (unreserved characters pass through).
fn url_encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// The query string that reproduces the currently applied filters
/// (used by the chart fetch and the variant links).
fn filters_query(filters_applied: &serde_json::Map<String, JsonValue>) -> String {
    let mut parts: Vec<String> = vec![];
    // Sorted for a stable URL.
    let mut keys: Vec<&String> = filters_applied.keys().collect();
    keys.sort();
    for col in keys {
        let value = cell_text(&filters_applied[col]);
        parts.push(format!("filter_{}={}", url_encode(col), url_encode(&value)));
    }
    parts.join("&")
}

fn err_html(lang: &str, message: &str) -> Html<String> {
    Html(format!(
        "<div class=\"error-box alert alert-error\">{}</div>",
        crate::i18n::t(lang, "common.error_prefix").replace("{msg}", &esc(message))
    ))
}

pub async fn designer_page(
    State(state): State<ApiState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Html<String> {
    let lang = crate::i18n::lang_from_headers(&headers);
    match designer_page_inner(&state, &name, &params, lang).await {
        Ok(html) => Html(html),
        Err(e) => err_html(lang, &e.message),
    }
}

async fn designer_page_inner(
    state: &ApiState,
    name: &str,
    params: &HashMap<String, String>,
    lang: &str,
) -> Result<String, ApiError> {
    let t = |key: &str| crate::i18n::t(lang, key);
    let schema = state.schema_snapshot();
    let report = find_report(&schema, name)
        .ok_or_else(|| ApiError::not_found(t("err.report_not_found").replace("{name}", name)))?;
    let title = if report.label.is_empty() {
        report.name.clone()
    } else {
        report.label.clone()
    };
    let data = designer_data(state, name, params).await?;
    let columns = data
        .get("columns")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let rows = data
        .get("rows")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let filters_applied = data
        .get("filters_applied")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    let query = filters_query(&filters_applied);
    let api_url = if query.is_empty() {
        format!("/api/reports/designer/{}", name)
    } else {
        format!("/api/reports/designer/{}?{}", name, query)
    };
    let page_url = if query.is_empty() {
        format!("/ui/reports/designer/{}", name)
    } else {
        format!("/ui/reports/designer/{}?{}", name, query)
    };
    let variants = list_variants_inner(&state.pool, name).await.unwrap_or_default();

    let mut s = format!(
        "<h1 class=\"page-title\">{}</h1><p class=\"page-sub\">{}</p>",
        esc(&t("designer.title").replace("{title}", &title)),
        esc(&t("designer.sub").replace("{name}", &report.name))
    );

    // Filter form: one input per report.filters column, submitting
    // with hx-get back to this page URL.
    if !report.filters.is_empty() {
        s.push_str(&format!(
            "<div class=\"card\" style=\"margin-bottom: 20px;\"><div class=\"chart-title\">{}</div>",
            esc(&t("designer.filters"))
        ));
        s.push_str(&format!(
            "<form hx-get=\"/ui/reports/designer/{}\" hx-target=\"#content\" hx-swap=\"innerHTML\">",
            esc(name)
        ));
        s.push_str("<div class=\"form-grid\">");
        for col in &report.filters {
            let current = filters_applied
                .get(col)
                .map(cell_text)
                .unwrap_or_default();
            s.push_str(&format!(
                "<label class=\"field\"><span>{}</span><input type=\"text\" name=\"filter_{}\" value=\"{}\" autocomplete=\"off\"></label>",
                esc(col),
                esc(col),
                esc(&current)
            ));
        }
        s.push_str("</div><div class=\"form-actions\">");
        s.push_str(&format!(
            "<button class=\"btn btn-primary\" type=\"submit\">{} {}</button>",
            icon("search"),
            esc(&t("designer.apply_filters"))
        ));
        if !filters_applied.is_empty() {
            s.push_str(&format!(
                "<a class=\"btn\" href=\"#\" hx-get=\"/ui/reports/designer/{}\" hx-target=\"#content\">{}</a>",
                esc(name),
                esc(&t("designer.clear_filters"))
            ));
        }
        s.push_str("</div></form></div>");
    }

    // Saved variants: links that apply their filters + a form to save
    // the current filters as a new variant.
    s.push_str(&format!(
        "<div class=\"card\" style=\"margin-bottom: 20px;\"><div class=\"chart-title\">{}</div>",
        esc(&t("designer.saved_variants"))
    ));
    if variants.is_empty() {
        s.push_str(&format!(
            "<p class=\"small muted\">{}</p>",
            esc(&t("designer.no_variants"))
        ));
    } else {
        s.push_str("<div class=\"toolbar\" style=\"flex-wrap: wrap;\">");
        for v in &variants {
            let vname = v.get("name").and_then(|x| x.as_str()).unwrap_or("?");
            let vid = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
            let vfilters = v
                .get("filters")
                .and_then(|x| x.as_object())
                .cloned()
                .unwrap_or_default();
            let vquery = filters_query(&vfilters);
            let href = if vquery.is_empty() {
                format!("/ui/reports/designer/{}", name)
            } else {
                format!("/ui/reports/designer/{}?{}", name, vquery)
            };
            s.push_str(&format!(
                "<span class=\"badge\" style=\"display: inline-flex; gap: 6px; align-items: center;\">\
                 <a href=\"#\" hx-get=\"{}\" hx-target=\"#content\">{}</a>\
                 <a href=\"#\" title=\"{}\" onclick=\"return metaDeleteVariant('{}', '{}');\" style=\"color: var(--muted);\">&#10005;</a>\
                 </span>",
                esc(&href),
                esc(vname),
                esc(&t("designer.delete_variant")),
                esc(name),
                esc(vid)
            ));
        }
        s.push_str("</div>");
    }
    s.push_str(&format!(
        "<div style=\"display: flex; gap: 8px; align-items: center; flex-wrap: wrap;\">\
         <input type=\"text\" id=\"variant-name\" placeholder=\"{}\" autocomplete=\"off\" style=\"max-width: 220px;\">\
         <button class=\"btn btn-sm\" type=\"button\" onclick=\"metaSaveVariant('{}');\">{} {}</button>\
         <span id=\"variant-status\" class=\"small muted\"></span>\
         </div>",
        esc(&t("designer.variant_name")),
        esc(name),
        icon("plus"),
        esc(&t("designer.save_filters"))
    ));
    let page_url_js = serde_json::to_string(&page_url).unwrap_or_else(|_| "\"\"".to_string());
    let js_name_required = serde_json::to_string(&t("designer.name_required")).unwrap_or_default();
    let js_error_prefix = serde_json::to_string(&t("common.error_prefix")).unwrap_or_default();
    let js_could_not_save = serde_json::to_string(&t("designer.could_not_save")).unwrap_or_default();
    let js_save_network = serde_json::to_string(&t("designer.save_network")).unwrap_or_default();
    s.push_str(&format!(
        "<script>\
         var metaDesignerPage = {};\
         window.metaSaveVariant = function (report) {{\
           var nameEl = document.getElementById('variant-name');\
           var status = document.getElementById('variant-status');\
           var name = nameEl ? nameEl.value.trim() : '';\
           if (!name) {{ if (status) status.textContent = {}; return; }}\
           var filters = {{}};\
           document.querySelectorAll('#content form input[name^=\"filter_\"]').forEach(function (el) {{\
             if (el.value) filters[el.name.slice(7)] = el.value;\
           }});\
           fetch('/api/reports/designer/' + encodeURIComponent(report) + '/variants', {{\
             method: 'POST', headers: {{ 'Content-Type': 'application/json' }},\
             body: JSON.stringify({{ name: name, filters: filters }})\
           }}).then(function (r) {{ return r.json().then(function (d) {{ return {{ ok: r.ok, d: d }}; }}); }}).then(function (res) {{\
             if (!res.ok) {{ if (status) status.textContent = {}.replace('{{msg}}', (res.d.error || {})); return; }}\
             if (window.htmx) htmx.ajax('GET', metaDesignerPage, {{ target: '#content', swap: 'innerHTML' }});\
             else window.location.reload();\
           }}).catch(function () {{ if (status) status.textContent = {}; }});\
         }};\
         window.metaDeleteVariant = function (report, id) {{\
           fetch('/api/reports/designer/' + encodeURIComponent(report) + '/variants/' + encodeURIComponent(id), {{ method: 'DELETE' }})\
             .then(function () {{\
               if (window.htmx) htmx.ajax('GET', metaDesignerPage, {{ target: '#content', swap: 'innerHTML' }});\
               else window.location.reload();\
             }});\
           return false;\
         }};\
         </script>",
        page_url_js,
        js_name_required,
        js_error_prefix,
        js_could_not_save,
        js_save_network
    ));
    s.push_str("</div>");

    // Chart (uPlot, same pattern as the dashboard: theme-aware colors,
    // both axes get an explicit stroke or the labels stay black in
    // dark mode).
    if let Some(chart_def) = &report.chart {
        let kind_label = match chart_def.kind {
            ChartKind::Line => t("designer.chart.line"),
            ChartKind::Pie => t("designer.chart.pie"),
            ChartKind::Bar => t("designer.chart.bar"),
        };
        s.push_str(&format!(
            "<div class=\"card\" style=\"margin-bottom: 20px;\"><div class=\"chart-title\">{} — {}</div><div class=\"chart-sub\">{}</div><div class=\"chart-box\" id=\"chart-designer-{}\"></div></div>",
            esc(&title),
            esc(&kind_label),
            esc(&t("designer.chart_sub")
                .replace("{y}", &chart_def.y)
                .replace("{x}", &chart_def.x)),
            esc(name)
        ));
        let chart_id = format!("chart-designer-{}", name);
        let api_url_js = serde_json::to_string(&api_url).unwrap_or_else(|_| "\"\"".to_string());
        let is_line = chart_def.kind == ChartKind::Line;
        let js_no_match = serde_json::to_string(&t("designer.no_match")).unwrap_or_default();
        let js_value = serde_json::to_string(&t("designer.value")).unwrap_or_default();
        s.push_str(&format!(
            "<script>\
             (function () {{\
               var box = document.getElementById('{}');\
               if (!box || typeof uPlot === 'undefined') return;\
               if (window.__metaDesignerChart) {{ try {{ window.__metaDesignerChart.destroy(); }} catch (e) {{}} }}\
               fetch({}).then(function (r) {{ return r.json(); }}).then(function (d) {{\
                 var labels = (d.chart && d.chart.labels) || [];\
                 var vals = (d.chart && d.chart.values || []).map(function (v) {{ return Number(v) || 0; }});\
                 if (!labels.length) {{ box.innerHTML = '<p class=\"small muted\">' + {} + '</p>'; return; }}\
                 var dark = document.documentElement.getAttribute('data-theme') === 'dark';\
                 var grid = dark ? '#27272a' : '#e2e8f0';\
                 var txt = dark ? '#a1a1aa' : '#64748b';\
                 var blue = '#2563eb';\
                 var series = {{ label: {}, fill: blue, stroke: blue, points: {{ show: false }} }};\
                 if (!{}) {{ series.paths = uPlot.paths.bars({{ size: [0.55] }}); }}\
                 var u = new uPlot({{\
                   width: box.clientWidth || 480, height: 220,\
                   axes: [ {{ stroke: txt, grid: {{ show: false }}, values: function (u, vals) {{ return vals.map(function (v) {{ return labels[v] || ''; }}); }} }}, {{ grid: {{ stroke: grid }}, stroke: txt, size: 44 }} ],\
                   series: [ {{}}, series ],\
                   legend: {{ show: false }}\
                 }}, [ labels.map(function (_, i) {{ return i; }}), vals ], box);\
                 window.__metaDesignerChart = u;\
               }});\
             }})();\
             </script>",
            chart_id, api_url_js, js_no_match, js_value, is_line
        ));
    }

    // Pivot table (rows x cols grid with totals).
    if let Some(pivot) = data.get("pivot").filter(|p| !p.is_null()) {
        // Each key tuple is a JSON array of strings; convert once.
        let key_strings = |v: &JsonValue| -> Vec<String> {
            v.as_array()
                .map(|a| a.iter().map(|x| x.as_str().unwrap_or("").to_string()).collect())
                .unwrap_or_default()
        };
        let p_rows: Vec<Vec<String>> = pivot
            .get("rows")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().map(key_strings).collect())
            .unwrap_or_default();
        let p_cols: Vec<Vec<String>> = pivot
            .get("cols")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().map(key_strings).collect())
            .unwrap_or_default();
        let cells = pivot
            .get("cells")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let row_totals = pivot
            .get("row_totals")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let col_totals = pivot
            .get("col_totals")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let grand_total = pivot
            .get("grand_total")
            .cloned()
            .unwrap_or(JsonValue::Null);
        let cell = |rk: &[String], ck: &[String]| -> String {
            let key = format!("{}\u{1f}{}", rk.join("\u{1f}"), ck.join("\u{1f}"));
            match cells.get(&key) {
                Some(v) => format!("<span class=\"num\">{}</span>", esc(&v.to_string())),
                None => "<span class=\"num\">0</span>".to_string(),
            }
        };
        s.push_str(&format!(
            "<h3>{}</h3><div class=\"search-scope\">",
            esc(&t("designer.pivot"))
        ));
        s.push_str("<div class=\"table-wrap\"><table class=\"tbl\"><thead><tr>");
        for col in &report.pivot_rows {
            s.push_str(&format!("<th>{}</th>", esc(col)));
        }
        for ck in &p_cols {
            let label = ck.join(" / ");
            let header = if label.is_empty() {
                t("common.total")
            } else {
                label.clone()
            };
            s.push_str(&format!(
                "<th class=\"num\">{}</th>",
                esc(&header)
            ));
        }
        s.push_str(&format!(
            "<th class=\"num\">{}</th></tr></thead><tbody>",
            esc(&t("common.total"))
        ));
        for rk in &p_rows {
            s.push_str("<tr>");
            for v in rk {
                s.push_str(&format!("<td>{}</td>", esc(v)));
            }
            for ck in &p_cols {
                s.push_str(&format!("<td class=\"num\">{}</td>", cell(rk, ck)));
            }
            let rkey = rk.join("\u{1f}");
            let total = row_totals.get(&rkey).cloned().unwrap_or(JsonValue::Null);
            s.push_str(&format!(
                "<td class=\"num\"><span class=\"num\">{}</span></td>",
                esc(&total.to_string())
            ));
            s.push_str("</tr>");
        }
        s.push_str("</tbody><tfoot><tr>");
        for _ in &report.pivot_rows {
            s.push_str(&format!("<td>{}</td>", esc(&t("common.total"))));
        }
        for ck in &p_cols {
            let ckey = ck.join("\u{1f}");
            let total = col_totals.get(&ckey).cloned().unwrap_or(JsonValue::Null);
            s.push_str(&format!(
                "<td class=\"num\">{}</td>",
                esc(&total.to_string())
            ));
        }
        s.push_str(&format!(
            "<td class=\"num\">{}</td>",
            esc(&grand_total.to_string())
        ));
        s.push_str("</tr></tfoot></table></div></div>");
    }

    // The normal report table (same look as the custom report page:
    // toolbar + table.tbl), with drill-down links on the drill column.
    let drill_down = data
        .get("drill_down")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let drill_column = data
        .get("drill_column")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    s.push_str(&format!(
        "<h3>{}</h3><div class=\"search-scope\">",
        esc(&t("designer.all_rows"))
    ));
    s.push_str(&crate::ui::toolbar_html(lang, Some(&format!(
        "/api/reports/custom/{}/export.csv",
        name
    ))));
    s.push_str("<div class=\"table-wrap\"><table class=\"tbl\"><thead><tr>");
    for col in &columns {
        s.push_str(&format!("<th>{}</th>", esc(col.as_str().unwrap_or("?"))));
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
            let is_drill = drill_down.is_some() && drill_column.as_deref() == Some(key);
            if is_drill {
                let entity = drill_down.clone().unwrap_or_default();
                let id = cell_text(&value);
                s.push_str(&format!(
                    "<td><a href=\"#\" hx-get=\"/ui/{}/{}\" hx-target=\"#content\">{}</a></td>",
                    esc(&entity),
                    esc(&url_encode(&id)),
                    esc(&id)
                ));
            } else {
                let num_class = if value.is_number() { " class=\"num\"" } else { "" };
                s.push_str(&format!(
                    "<td{}>{}</td>",
                    num_class,
                    esc(&value.to_string())
                ));
            }
        }
        s.push_str("</tr>");
    }
    s.push_str("</tbody></table></div></div>");
    Ok(s)
}
