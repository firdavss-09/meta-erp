//! OpenAPI 3.0.3 document generated from the live schema (v1.0, block 4,
//! part 2) + an offline interactive docs page.
//!
//! The document is built at request time from the hot-reloadable schema
//! snapshot, so a configurator edit is reflected immediately — no
//! hand-written spec to drift out of date. The docs page (`GET /api/docs`)
//! is hand-rolled HTML + vanilla JS served from the binary: no CDN
//! anywhere (no unpkg/jsdelivr), exactly like the rest of the UI.
//!
//! Auth: the two routes fall through `auth_middleware`'s
//! `required_permission` like the custom reports do — in open mode
//! (no `roles:` in the schema) anyone may use them; in RBAC mode the
//! generic `["api", entity]` arm maps them to the synthetic entities
//! `openapi.json` / `docs` (read), so effectively only admin (`*`/`*`)
//! may. The coordinator may add explicit `["api", "openapi.json"] => None`
//! and `["api", "docs"] => None` arms in `src/auth.rs` if the docs
//! should be readable by any logged-in user. This module does not
//! touch `src/auth.rs`.

use axum::{extract::State, response::Html, Json};
use serde_json::{json, Map, Value};

use crate::api::ApiState;
use crate::metadata::{FieldDef, FieldType, RegisterType, Schema};

// ---------------------------------------------------------------------------
// Field -> JSON Schema
// ---------------------------------------------------------------------------

fn field_schema(field: &FieldDef, schema: &Schema) -> Value {
    match field.field_type {
        FieldType::String => json!({"type": "string"}),
        FieldType::Number => json!({"type": "number"}),
        FieldType::Integer => json!({"type": "integer"}),
        FieldType::Boolean => json!({"type": "boolean"}),
        FieldType::Date => json!({"type": "string", "format": "date-time"}),
        FieldType::Uuid => json!({"type": "string", "format": "uuid"}),
        FieldType::Reference => {
            let target = field.reference.as_deref().unwrap_or("catalog");
            json!({
                "type": "string",
                "format": "uuid",
                "description": format!("ID of a {} row", target),
            })
        }
        FieldType::Enum => {
            let values = field
                .enum_name
                .as_ref()
                .and_then(|name| schema.enums.iter().find(|e| &e.name == name))
                .map(|e| e.values.clone())
                .unwrap_or_default();
            json!({"type": "string", "enum": values})
        }
    }
}

fn example_for(field: &FieldDef, schema: &Schema) -> Value {
    match field.field_type {
        FieldType::String => json!(""),
        FieldType::Number => json!(0),
        FieldType::Integer => json!(0),
        FieldType::Boolean => json!(false),
        FieldType::Date => json!("2026-12-07T00:00:00Z"),
        FieldType::Uuid | FieldType::Reference => {
            json!("00000000-0000-0000-0000-000000000000")
        }
        FieldType::Enum => {
            let first = field
                .enum_name
                .as_ref()
                .and_then(|name| schema.enums.iter().find(|e| &e.name == name))
                .and_then(|e| e.values.first().cloned())
                .unwrap_or_default();
            json!(first)
        }
    }
}

/// One entity (catalog / document / register) as an OpenAPI component
/// schema. Documents carry `date`, `posted` and a `lines` array; every
/// row carries `id` and `_version` (optimistic concurrency, step 8.3).
fn entity_schema(
    name: &str,
    label: &str,
    fields: &[FieldDef],
    lines: &[FieldDef],
    is_document: bool,
    schema: &Schema,
) -> Value {
    let mut props = Map::new();
    props.insert(
        "id".to_string(),
        json!({"type": "string", "format": "uuid", "readOnly": true}),
    );
    if is_document {
        props.insert(
            "date".to_string(),
            json!({"type": "string", "format": "date-time", "description": "Document date (defaults to now)"}),
        );
        props.insert(
            "posted".to_string(),
            json!({"type": "integer", "description": "1 when posted, 0 when a draft. Change only via /post and /unpost.", "readOnly": true}),
        );
    }
    for f in fields {
        props.insert(f.name.clone(), field_schema(f, schema));
    }
    if is_document && !lines.is_empty() {
        let mut line_props = Map::new();
        for f in lines {
            line_props.insert(f.name.clone(), field_schema(f, schema));
        }
        props.insert(
            "lines".to_string(),
            json!({
                "type": "array",
                "description": "Tabular section (lines). A PUT replaces the whole section.",
                "items": {"type": "object", "properties": line_props},
            }),
        );
    }
    props.insert(
        "_version".to_string(),
        json!({"type": "integer", "description": "Optimistic-concurrency version. PUT requires the current value; a stale value is 409.", "readOnly": true}),
    );
    json!({
        "type": "object",
        "description": label,
        "properties": props,
        "x-entity": name,
    })
}

/// Example request body for creating a row of this entity.
fn entity_example(
    fields: &[FieldDef],
    lines: &[FieldDef],
    schema: &Schema,
) -> Value {
    let mut obj = Map::new();
    for f in fields {
        obj.insert(f.name.clone(), example_for(f, schema));
    }
    if !lines.is_empty() {
        let mut line = Map::new();
        for f in lines {
            line.insert(f.name.clone(), example_for(f, schema));
        }
        obj.insert("lines".to_string(), json!([line]));
    }
    Value::Object(obj)
}

// ---------------------------------------------------------------------------
// Operation helpers
// ---------------------------------------------------------------------------

fn param(name: &str, location: &str, description: &str, required: bool) -> Value {
    json!({
        "name": name,
        "in": location,
        "description": description,
        "required": required,
        "schema": {"type": "string"},
    })
}

fn resp(description: &str) -> Value {
    json!({"description": description})
}

fn resp_json(description: &str, schema: Value) -> Value {
    json!({"description": description, "content": {"application/json": {"schema": schema}}})
}

fn resp_text(description: &str, media_type: &str) -> Value {
    let mut content = Map::new();
    content.insert(
        media_type.to_string(),
        json!({"schema": {"type": "string"}}),
    );
    json!({"description": description, "content": content})
}

fn body_json(description: &str, schema: Value, example: Option<Value>) -> Value {
    let mut content = json!({"application/json": {"schema": schema}});
    if let Some(ex) = example {
        content["application/json"]["example"] = ex;
    }
    json!({"description": description, "required": true, "content": content})
}

fn op(summary: &str, tag: &str, description: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("summary".to_string(), json!(summary));
    m.insert("tags".to_string(), json!([tag]));
    m.insert("description".to_string(), json!(description));
    m.insert(
        "responses".to_string(),
        json!({
            "200": resp("OK"),
            "400": resp("Bad request — validation failed"),
            "401": resp("Unauthenticated — Bearer token or session cookie required"),
            "403": resp("Forbidden — the role lacks this permission"),
            "404": resp("Not found"),
        }),
    );
    m
}

fn with_params(mut m: Map<String, Value>, params: Vec<Value>) -> Map<String, Value> {
    m.insert("parameters".to_string(), json!(params));
    m
}

fn with_body(mut m: Map<String, Value>, body: Value) -> Map<String, Value> {
    m.insert("requestBody".to_string(), body);
    m
}

fn with_responses(mut m: Map<String, Value>, responses: Value) -> Map<String, Value> {
    m.insert("responses".to_string(), responses);
    m
}

fn entity_ref(name: &str) -> Value {
    json!({"$ref": format!("#/components/schemas/{}", name)})
}

fn id_param(entity: &str) -> Value {
    param(
        "id",
        "path",
        &format!("UUID of the {} row", entity),
        true,
    )
}

// ---------------------------------------------------------------------------
// Configurator request bodies (BUG-16)
// ---------------------------------------------------------------------------

/// A field definition, serialized exactly like `metadata::FieldDef`:
/// `type` is the enum discriminant, `ref`/`enum` are optional and
/// conditionally required by the server.
fn configurator_field_def_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name", "type"],
        "description": "One metadata field. The server additionally requires `ref` when type is `reference` and `enum` when type is `enum`.",
        "properties": {
            "name": {
                "type": "string",
                "description": "SQL-safe identifier: starts with a letter or underscore, then letters/digits/underscores only."
            },
            "type": {
                "type": "string",
                "enum": ["string", "number", "integer", "boolean", "date", "reference", "uuid", "enum"],
                "description": "Column type. Must be lowercase."
            },
            "ref": {
                "type": "string",
                "description": "Required when type is `reference`: name of the catalog this field points to."
            },
            "enum": {
                "type": "string",
                "description": "Required when type is `enum`: name of a top-level enum from schema.yaml."
            }
        },
        "example": {"name": "warranty_months", "type": "number"}
    })
}

/// Payload used by both `/api/configurator/field` and its documented
/// alias `/api/configurator/entity`.
fn configurator_field_request_schema() -> Value {
    json!({
        "type": "object",
        "required": ["kind", "entity", "field"],
        "properties": {
            "kind": {
                "type": "string",
                "enum": ["catalog", "document", "lines"],
                "description": "Where to add the field: `catalog` = catalog header, `document` = document header, `lines` = document tabular section."
            },
            "entity": {
                "type": "string",
                "description": "Existing catalog/document name, matched case-insensitively (e.g. `products`, `sales_invoice`)."
            },
            "field": {
                "$ref": "#/components/schemas/ConfiguratorFieldDef"
            }
        },
        "example": {
            "kind": "catalog",
            "entity": "products",
            "field": {"name": "warranty_months", "type": "number"}
        }
    })
}

fn configurator_catalog_request_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name"],
        "properties": {
            "name": {"type": "string", "description": "Unique SQL-safe catalog name (letters, digits, underscores)."},
            "label": {"type": "string", "description": "Human-readable label; defaults to name."},
            "fields": {
                "type": "array",
                "description": "Initial fields; an empty array is allowed.",
                "items": {"$ref": "#/components/schemas/ConfiguratorFieldDef"}
            }
        },
        "example": {
            "name": "brands",
            "label": "Brands",
            "fields": [{"name": "name", "type": "string"}]
        }
    })
}

fn configurator_document_request_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name"],
        "properties": {
            "name": {"type": "string", "description": "Unique SQL-safe document name."},
            "label": {"type": "string", "description": "Human-readable label; defaults to name."},
            "fields": {
                "type": "array",
                "description": "Header fields.",
                "items": {"$ref": "#/components/schemas/ConfiguratorFieldDef"}
            },
            "lines": {
                "type": "array",
                "description": "Tabular-section fields.",
                "items": {"$ref": "#/components/schemas/ConfiguratorFieldDef"}
            },
            "based_on": {
                "type": "array",
                "description": "Optional create-based-on rules (same shape as schema.yaml).",
                "items": {"type": "object"}
            }
        },
        "example": {
            "name": "repair_order",
            "label": "Repair order",
            "fields": [{"name": "client", "type": "reference", "ref": "clients"}],
            "lines": [{"name": "product", "type": "reference", "ref": "products"}, {"name": "quantity", "type": "number"}]
        }
    })
}

fn configurator_enum_request_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name", "values"],
        "properties": {
            "name": {"type": "string", "description": "Unique enum name used by fields with `type: enum`."},
            "values": {
                "type": "array",
                "minItems": 1,
                "items": {"type": "string"},
                "description": "At least one value. Form posts may send a comma-separated string instead."
            }
        },
        "example": {"name": "payment_method", "values": ["cash", "card", "transfer"]}
    })
}

fn configurator_template_request_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name", "document"],
        "properties": {
            "name": {"type": "string", "description": "Unique print template name."},
            "label": {"type": "string", "description": "Human-readable label."},
            "document": {"type": "string", "description": "Document name this template prints."},
            "title": {"type": "string", "description": "Printed title."},
            "header_fields": {
                "type": "array",
                "items": {"type": "string"},
                "description": "Header field names; form posts may send a comma-separated string."
            },
            "line_fields": {
                "type": "array",
                "items": {"type": "string"},
                "description": "Line field names; form posts may send a comma-separated string."
            },
            "footer": {"type": "string", "description": "Printed footer text."}
        },
        "example": {
            "name": "invoice_print",
            "label": "Invoice",
            "document": "sales_invoice",
            "title": "Invoice",
            "header_fields": ["id", "date"],
            "line_fields": ["product", "quantity", "price"],
            "footer": "Thank you"
        }
    })
}

// ---------------------------------------------------------------------------
// The document
// ---------------------------------------------------------------------------

/// Build the OpenAPI 3.0.3 document from the live schema plus the fixed
/// system endpoints. Pure function of the schema — no DB access.
pub fn build_openapi(schema: &Schema) -> Value {
    let mut paths = Map::new();
    let mut components = Map::new();

    // -- Component schemas: one per catalog / document / register. --
    for c in &schema.catalogs {
        components.insert(
            c.name.clone(),
            entity_schema(&c.name, &label_or(&c.label, &c.name), &c.fields, &[], false, schema),
        );
    }
    for d in &schema.documents {
        components.insert(
            d.name.clone(),
            entity_schema(&d.name, &label_or(&d.label, &d.name), &d.fields, &d.lines, true, schema),
        );
        let line_name = format!("{}_line", d.name);
        let mut line_props = Map::new();
        for f in &d.lines {
            line_props.insert(f.name.clone(), field_schema(f, schema));
        }
        components.insert(
            line_name,
            json!({"type": "object", "properties": line_props}),
        );
    }
    for r in &schema.registers {
        let mut all = r.dimensions.clone();
        all.extend(r.resources.iter().cloned());
        let kind = match r.register_type {
            RegisterType::Accumulation => "accumulation",
            RegisterType::Information => "information",
            RegisterType::Accounting => "accounting",
        };
        components.insert(
            r.name.clone(),
            entity_schema(
                &r.name,
                &format!("{} ({} register)", label_or(&r.label, &r.name), kind),
                &all,
                &[],
                false,
                schema,
            ),
        );
    }

    // BUG-16: configurator bodies are explicit instead of `object`.
    components.insert(
        "ConfiguratorFieldDef".to_string(),
        configurator_field_def_schema(),
    );
    components.insert(
        "ConfiguratorFieldRequest".to_string(),
        configurator_field_request_schema(),
    );

    let add_path = |paths: &mut Map<String, Value>, path: &str, ops: Map<String, Value>| {
        paths.insert(path.to_string(), Value::Object(ops));
    };
    let mut ops_map = |pairs: Vec<(&str, Map<String, Value>)>| -> Map<String, Value> {
        let mut m = Map::new();
        for (method, o) in pairs {
            m.insert(method.to_string(), Value::Object(o));
        }
        m
    };

    // -- Meta: schema, health, metrics, this document, the docs page. --
    add_path(
        &mut paths,
        "/api/schema",
        ops_map(vec![(
            "get",
            with_responses(
                op(
                    "Schema",
                    "Meta",
                    "The whole business model (catalogs, documents, registers, enums, chart of accounts, reports) as JSON.",
                ),
                json!({"200": resp_json("The schema", json!({"type": "object"}))}),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/health",
        ops_map(vec![(
            "get",
            with_responses(
                op("Health", "Meta", "Liveness probe. Public — no auth."),
                json!({"200": resp_json("Health", json!({"type": "object", "properties": {"status": {"type": "string"}, "db": {"type": "string"}, "version": {"type": "string"}}}))}),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/metrics",
        ops_map(vec![(
            "get",
            with_responses(
                op("Prometheus metrics", "Meta", "Prometheus text exposition. Public — no auth."),
                json!({"200": resp("Prometheus text")}),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/openapi.json",
        ops_map(vec![(
            "get",
            with_responses(
                op(
                    "OpenAPI document",
                    "Meta",
                    "This document, generated from the live schema.",
                ),
                json!({"200": resp_json("OpenAPI 3.0.3 document", json!({"type": "object"}))}),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/docs",
        ops_map(vec![(
            "get",
            with_responses(
                op(
                    "Interactive API docs",
                    "Meta",
                    "Offline interactive docs page (hand-rolled HTML + vanilla JS, no CDN) with a try-it form per endpoint.",
                ),
                json!({"200": resp("HTML page")}),
            ),
        )]),
    );

    // -- Generic CRUD for every catalog, document and register. --
    for c in &schema.catalogs {
        add_entity_paths(&mut paths, &mut ops_map, &c.name, &c.label, &c.fields, &[], false, schema);
    }
    for d in &schema.documents {
        add_entity_paths(&mut paths, &mut ops_map, &d.name, &d.label, &d.fields, &d.lines, true, schema);
    }
    for r in &schema.registers {
        let mut all = r.dimensions.clone();
        all.extend(r.resources.iter().cloned());
        let direct = r.register_type != RegisterType::Accumulation;
        add_register_paths(&mut paths, &mut ops_map, &r.name, &r.label, &all, direct, schema);
    }

    // -- Document posting / approval / create-based-on. --
    for d in &schema.documents {
        let tag = "Documents";
        let base = format!("/api/documents/{}/{{id}}", d.name);
        add_path(
            &mut paths,
            &format!("{}/post", base),
            ops_map(vec![(
                "post",
                with_params(
                    with_responses(
                        op(
                            &format!("Post {}", d.name),
                            tag,
                            "Run the posting script, write movements + ledger entries in one transaction. 400 when stock is short or a plugin rejects it.",
                        ),
                        json!({"200": resp_json("Post summary", json!({"type": "object"})), "400": resp("Posting failed")}),
                    ),
                    vec![id_param(&d.name)],
                ),
            )]),
        );
        add_path(
            &mut paths,
            &format!("{}/unpost", base),
            ops_map(vec![(
                "post",
                with_params(
                    with_responses(
                        op(
                            &format!("Unpost {}", d.name),
                            tag,
                            "Remove the document's movements and information-register rows. Refused (400) when a later sale consumed its FIFO batches.",
                        ),
                        json!({"200": resp_json("Unpost summary", json!({"type": "object"})), "400": resp("Unpost refused")}),
                    ),
                    vec![id_param(&d.name)],
                ),
            )]),
        );
        add_path(
            &mut paths,
            &format!("/api/documents/{}/propose", d.name),
            ops_map(vec![(
                "post",
                with_body(
                    with_responses(
                        op(
                            &format!("Propose {}", d.name),
                            "Approval",
                            "Validate a document like a create, but write nothing: it enters the AI approval queue instead. Approve writes it as a draft (never auto-posted).",
                        ),
                        json!({"200": resp_json("Queue entry", json!({"type": "object"})), "400": resp("Validation failed")}),
                    ),
                    body_json(
                        "Document fields + lines",
                        entity_ref(&d.name),
                        Some(entity_example(&d.fields, &d.lines, schema)),
                    ),
                ),
            )]),
        );
        // (Create-based-on is documented once, generically, below —
        // the route is /api/documents/{doc}/{id}/create-based-on/{target}.)
    }
    // Create-based-on as routed: POST /api/documents/{doc}/{id}/create-based-on/{target}
    // creates a document of type {target} from {doc}. Documented once,
    // generically, so the path template matches the router.
    add_path(
        &mut paths,
        "/api/documents/{doc}/{id}/create-based-on/{target}",
        ops_map(vec![(
            "post",
            with_params(
                with_responses(
                    op(
                        "Create a document based on another",
                        "Documents",
                        "Create a fresh draft of {target} based on the {doc} document {id}, copying header fields and lines per the target's based_on rules. 404 when the target has no rule for this source.",
                    ),
                    json!({"201": resp_json("Created document", json!({"type": "object"})), "404": resp("No based-on rule")}),
                ),
                vec![
                    param("doc", "path", "Source document name", true),
                    id_param("source document"),
                    param("target", "path", "Target document name to create", true),
                ],
            ),
        )]),
    );

    // -- Registers: latest row of an information register. --
    for r in &schema.registers {
        if r.register_type == RegisterType::Information {
            add_path(
                &mut paths,
                &format!("/api/registers/{}/latest", r.name),
                ops_map(vec![(
                    "get",
                    with_responses(
                        op(
                            &format!("Latest {}", r.name),
                            "Registers",
                            "Newest record by date (ties: insertion order) matching the dimension query params. 404 when nothing matches.",
                        ),
                        json!({"200": resp_json("Latest row", entity_ref(&r.name)), "404": resp("No matching row")}),
                    ),
                )]),
            );
        }
    }

    // -- Uzbekistan ESF (electronic invoice) exports. --
    add_path(
        &mut paths,
        "/api/sales_invoice/{id}/esf.json",
        ops_map(vec![(
            "get",
            with_params(
                with_responses(
                    op(
                        "Sales invoice as ESF JSON",
                        "ESF",
                        "Faktura.uz-style electronic invoice: seller/buyer STIR, lines with MXIK, QQS 12%, net/gross totals. Generated locally; nothing is sent to the operator.",
                    ),
                    json!({
                        "200": resp_json("Factura document", json!({"type": "object"})),
                        "400": resp("Missing STIR/MXIK or invalid line data"),
                    }),
                ),
                vec![id_param("sales_invoice")],
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/sales_invoice/{id}/esf.xml",
        ops_map(vec![(
            "get",
            with_params(
                with_responses(
                    op(
                        "Sales invoice as ESF XML",
                        "ESF",
                        "soliq.uz-style XML with the same data as esf.json (QQS 12%, STIR, MXIK). Generated locally; validate against the current XSD before submitting.",
                    ),
                    json!({
                        "200": resp_text("Factura XML", "application/xml"),
                        "400": resp("Missing STIR/MXIK or invalid line data"),
                    }),
                ),
                vec![id_param("sales_invoice")],
            ),
        )]),
    );

    // -- Reports. --
    add_path(
        &mut paths,
        "/api/reports/stock",
        ops_map(vec![(
            "get",
            with_params(
                with_responses(
                    op("Stock report", "Reports", "Current balances (SUM quantity by product + warehouse). ?as_of=<ISO8601> shows the balance as of that moment."),
                    json!({"200": resp_json("Stock rows", json!({"type": "array", "items": {"type": "object"}}))}),
                ),
                vec![param("as_of", "query", "ISO8601 timestamp (RFC3339 or YYYY-MM-DD)", false)],
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/reports/trial-balance",
        ops_map(vec![(
            "get",
            with_params(
                with_responses(
                    op("Trial balance", "Reports", "Per-account debit / credit / balance from the general ledger. Balances sum to zero. 400 when the schema has no accounting register."),
                    json!({"200": resp_json("Trial balance", json!({"type": "object"}))}),
                ),
                vec![param("as_of", "query", "ISO8601 timestamp", false)],
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/reports/cogs",
        ops_map(vec![(
            "get",
            with_responses(
                op("COGS report", "Reports", "Every sale's revenue, FIFO cost of goods sold and profit, plus totals."),
                json!({"200": resp_json("COGS rows + totals", json!({"type": "object"}))}),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/reports/batches",
        ops_map(vec![(
            "get",
            with_params(
                with_responses(
                    op("Batches (WMS)", "Reports", "FIFO batches in FEFO order (earliest expiry first). ?days=N keeps only batches expiring within N days."),
                    json!({"200": resp_json("Batches", json!({"type": "array", "items": {"type": "object"}}))}),
                ),
                vec![
                    param("product", "query", "Product id", false),
                    param("warehouse", "query", "Warehouse id", false),
                    param("days", "query", "Only batches expiring within N days", false),
                ],
            ),
        )]),
    );
    for rep in &schema.reports {
        add_path(
            &mut paths,
            &format!("/api/reports/custom/{}", rep.name),
            ops_map(vec![(
                "get",
                with_responses(
                    op(
                        &format!("Report: {}", rep.label),
                        "Reports",
                        &format!("Declarative report '{}' (source {}). SQL is generated from the schema-validated definition — no user SQL.", rep.name, rep.source),
                    ),
                    json!({"200": resp_json("Report result", json!({"type": "object", "properties": {"report": {"type": "string"}, "columns": {"type": "array"}, "rows": {"type": "array"}}}))}),
                ),
            )]),
        );
        add_path(
            &mut paths,
            &format!("/api/reports/designer/{}", rep.name),
            ops_map(vec![(
                "get",
                with_responses(
                    op(
                        &format!("Report designer: {}", rep.label),
                        "Reports",
                        "Declarative report with filters (?filter_<col>=<value>), pivot, chart and drill-down, computed in Rust.",
                    ),
                    json!({"200": resp_json("Designer result", json!({"type": "object"}))}),
                ),
            )]),
        );
        add_path(
            &mut paths,
            &format!("/api/reports/designer/{}/variants", rep.name),
            ops_map(vec![
                (
                    "get",
                    with_responses(
                        op("List saved filter variants", "Reports", "Saved filter sets for this report."),
                        json!({"200": resp_json("Variants", json!({"type": "array"}))}),
                    ),
                ),
                (
                    "post",
                    with_body(
                        with_responses(
                            op("Save a filter variant", "Reports", "Save the current filters as a named variant."),
                            json!({"200": resp_json("Variant", json!({"type": "object"}))}),
                        ),
                        body_json("Variant", json!({"type": "object", "properties": {"name": {"type": "string"}, "filters": {"type": "object"}}}), None),
                    ),
                ),
            ]),
        );
        add_path(
            &mut paths,
            &format!("/api/reports/designer/{}/variants/{{id}}", rep.name),
            ops_map(vec![(
                "delete",
                with_params(
                    with_responses(
                        op("Delete a filter variant", "Reports", "404 when the variant is absent."),
                        json!({"200": resp("Deleted"), "404": resp("Variant not found")}),
                    ),
                    vec![id_param("variant")],
                ),
            )]),
        );
    }

    // -- System / jobs / outbox / audit. --
    add_path(
        &mut paths,
        "/api/system/verify-integrity",
        ops_map(vec![(
            "get",
            with_responses(
                op("Verify integrity", "System", "Walk the hash-chained audit log and ledger in rowid order; report broken links. A hash chain detects tampering, it does not prevent it."),
                json!({"200": resp_json("Integrity verdict", json!({"type": "object", "properties": {"ok": {"type": "boolean"}, "checked": {"type": "integer"}, "legacy": {"type": "integer"}, "broken": {"type": "array"}}}))}),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/system/repost-from",
        ops_map(vec![(
            "post",
            with_params(
                with_responses(
                    op("Re-post from a date", "System", "Unpost (newest first) then re-post (oldest first) every posted document dated at or after ?date=. Drafts are skipped and listed in `skipped_drafts` (id, type, date). On failure it stops and names the document; the unposted ones stay drafts."),
                    json!({"200": resp_json("Repost summary", json!({"type": "object", "properties": {"from": {"type": "string"}, "reposted": {"type": "integer"}, "documents": {"type": "array"}, "skipped_drafts": {"type": "array", "items": {"type": "object", "properties": {"document": {"type": "string"}, "id": {"type": "string"}, "date": {"type": "string"}}}}, "skipped_drafts_count": {"type": "integer"}}})), "400": resp("Repost failed part-way")}),
                ),
                vec![param("date", "query", "ISO8601 timestamp (required)", true)],
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/system/anomalies",
        ops_map(vec![(
            "get",
            with_responses(
                op("Anomaly detector", "System", "Heuristic flags over POSTED documents only: unbalanced ledger, zero/negative totals, negative quantities, duplicate documents and price outliers (deviation from the historical median: >3x low, >5x medium, >10x high). Heuristics, not proof of fraud."),
                json!({"200": resp_json("Anomalies", json!({"type": "object", "properties": {"checked": {"type": "integer"}, "anomalies": {"type": "array"}}}))}),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/jobs",
        ops_map(vec![(
            "get",
            with_responses(
                op("Scheduled jobs", "System", "Every job from schema.yaml with its latest run."),
                json!({"200": resp_json("Jobs", json!({"type": "array"}))}),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/jobs/{name}/run",
        ops_map(vec![(
            "post",
            with_params(
                with_responses(
                    op("Run a job now", "System", "Run one scheduled job immediately. 404 for an unknown job."),
                    json!({"200": resp_json("Run result", json!({"type": "object"})), "404": resp("Unknown job")}),
                ),
                vec![param("name", "path", "Job name from schema.yaml", true)],
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/outbox",
        ops_map(vec![(
            "get",
            with_responses(
                op("Webhook outbox", "System", "Newest 50 outbox rows, payload parsed back to JSON."),
                json!({"200": resp_json("Outbox rows", json!({"type": "array"}))}),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/outbox/deliver",
        ops_map(vec![(
            "post",
            with_responses(
                op("Deliver the outbox now", "System", "One delivery pass over due rows."),
                json!({"200": resp_json("Delivery result", json!({"type": "object", "properties": {"delivered": {"type": "integer"}, "failed": {"type": "integer"}, "pending": {"type": "integer"}}}))}),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/audit/{entity}/{id}",
        ops_map(vec![(
            "get",
            with_params(
                with_responses(
                    op("Audit trail", "System", "The audit trail of one row, newest first, with old/new values parsed back to JSON."),
                    json!({"200": resp_json("Audit rows", json!({"type": "array"}))}),
                ),
                vec![
                    param("entity", "path", "Entity name", true),
                    id_param("row"),
                ],
            ),
        )]),
    );

    // -- Approval queue. --
    add_path(
        &mut paths,
        "/api/approval/queue",
        ops_map(vec![(
            "get",
            with_responses(
                op("Approval queue", "Approval", "Pending proposed documents awaiting a human decision."),
                json!({"200": resp_json("Queue", json!({"type": "array"}))}),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/approval/{id}/approve",
        ops_map(vec![(
            "post",
            with_params(
                with_responses(
                    op("Approve", "Approval", "Write the proposed document as a draft (never auto-posted). Re-deciding is 409."),
                    json!({"200": resp_json("Created document", json!({"type": "object"})), "404": resp("Queue entry not found"), "409": resp("Already decided")}),
                ),
                vec![id_param("queue entry")],
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/approval/{id}/reject",
        ops_map(vec![(
            "post",
            with_body(
                with_params(
                    with_responses(
                        op("Reject", "Approval", "Reject the proposed document with an optional reason. Re-deciding is 409."),
                        json!({"200": resp_json("Decision", json!({"type": "object"})), "404": resp("Queue entry not found"), "409": resp("Already decided")}),
                    ),
                    vec![id_param("queue entry")],
                ),
                body_json("Reason", json!({"type": "object", "properties": {"reason": {"type": "string"}}}), Some(json!({"reason": ""}))),
            ),
        )]),
    );

    // -- 1C import. --
    add_path(
        &mut paths,
        "/api/import/1c",
        ops_map(vec![(
            "post",
            with_params(
                with_body(
                    with_responses(
                        op("Import from 1C", "Import", "XML or CSV exchange file (products, clients, balances). ?format=xml|csv, ?section= for one section, ?supplier= for the receipt supplier. Products dedupe by code, clients by name; balances become one posted goods_receipt per (warehouse, supplier)."),
                        json!({"200": resp_json("Import result", json!({"type": "object"})), "400": resp("Bad payload")}),
                    ),
                    body_json("1C exchange file (XML or CSV text)", json!({"type": "string"}), None),
                ),
                vec![
                    param("format", "query", "xml or csv (sniffed from the body when absent)", false),
                    param("section", "query", "One section only: products, clients or balances", false),
                    param("supplier", "query", "Supplier client name for the receipts", false),
                ],
            ),
        )]),
    );

    // -- Visual Configurator (admin-only in RBAC mode). --
    add_path(
        &mut paths,
        "/api/configurator/schema",
        ops_map(vec![
            (
                "get",
                with_responses(
                    op("Configurator: current schema", "Configurator", "The schema as YAML plus its parsed form."),
                    json!({"200": resp_json("Schema", json!({"type": "object"}))}),
                ),
            ),
            (
                "post",
                with_body(
                    with_responses(
                        op("Configurator: replace schema", "Configurator", "Whole-schema replace: validates, saves atomically (keeps a .bak), migrates the DB and hot-reloads. One failure anywhere = nothing changes."),
                        json!({"200": resp_json("Result", json!({"type": "object"}))}),
                    ),
                    body_json("Schema", json!({"type": "object", "properties": {"yaml": {"type": "string"}}}), None),
                ),
            ),
        ]),
    );
    for (suffix, summary, desc, body_schema) in [
        (
            "catalog",
            "Configurator: add catalog",
            "Add a catalog to the schema and hot-reload. Body: name (required), label, fields[].",
            configurator_catalog_request_schema(),
        ),
        (
            "document",
            "Configurator: add document",
            "Add a document to the schema and hot-reload. Body: name (required), label, fields[], lines[], based_on[].",
            configurator_document_request_schema(),
        ),
        (
            "enum",
            "Configurator: add enum",
            "Add an enum to the schema and hot-reload. Body: name and a non-empty values[] array.",
            configurator_enum_request_schema(),
        ),
        (
            "field",
            "Configurator: add field",
            "Add one field to an existing catalog or document. Body: kind, entity, field. See also the /api/configurator/entity alias.",
            entity_ref("ConfiguratorFieldRequest"),
        ),
        (
            "template",
            "Configurator: add print template",
            "Add a print template and hot-reload. Body: name, document (required), label, title, header_fields[], line_fields[], footer.",
            configurator_template_request_schema(),
        ),
    ] {
        add_path(
            &mut paths,
            &format!("/api/configurator/{}", suffix),
            ops_map(vec![(
                "post",
                with_body(
                    with_responses(
                        op(summary, "Configurator", desc),
                        json!({
                            "200": resp_json("Result", json!({"type": "object", "properties": {"ok": {"type": "boolean"}, "message": {"type": "string"}}})),
                            "400": resp("Bad request — missing/invalid body field; the error text includes a complete example payload")
                        }),
                    ),
                    body_json(
                        "Mutation body — exact fields are documented in the schema and example",
                        body_schema,
                        None,
                    ),
                ),
            )]),
        );
    }
    // BUG-16: this is the name QA used for the same payload. The live
    // route is registered in main.rs; documenting it here stops clients
    // from guessing the body fields by trial and error.
    add_path(
        &mut paths,
        "/api/configurator/entity",
        ops_map(vec![(
            "post",
            with_body(
                with_responses(
                    op(
                        "Configurator: add field to entity (alias)",
                        "Configurator",
                        "Alias of POST /api/configurator/field. Identical body: kind, entity, field. `kind` selects catalog / document / lines; `entity` names the target; `field` is a FieldDef object with `name` and `type` (plus `ref` or `enum` where required).",
                    ),
                    json!({
                        "200": resp_json("Result", json!({"type": "object", "properties": {"ok": {"type": "boolean"}, "message": {"type": "string"}}})),
                        "400": resp("Bad request — missing/invalid kind, entity or field")
                    }),
                ),
                body_json(
                    "Add field to entity: {kind, entity, field}",
                    entity_ref("ConfiguratorFieldRequest"),
                    None,
                ),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/configurator/{kind}/{name}",
        ops_map(vec![(
            "delete",
            with_params(
                with_responses(
                    op("Configurator: delete item", "Configurator", "Delete a catalog, document, enum or template from the schema (kind = catalog, document, enum, template). The table and its rows stay in the DB."),
                    json!({"200": resp_json("Result", json!({"type": "object"}))}),
                ),
                vec![
                    param("kind", "path", "catalog, document, enum or template", true),
                    param("name", "path", "Item name", true),
                ],
            ),
        )]),
    );

    // -- Uzbekistan payments (public webhooks — the provider signature
    // is the auth) + Bank-Client export. --
    for (suffix, summary, desc) in [
        ("click", "Click webhook", "Click payment webhook (MD5 signature). Public: the provider signature is the auth."),
        ("payme", "Payme webhook", "Payme JSON-RPC 2.0 webhook. Public: the provider signature is the auth."),
        ("uzum", "Uzum webhook", "Uzum webhook (HMAC-SHA256 signature). Public: the provider signature is the auth."),
    ] {
        add_path(
            &mut paths,
            &format!("/api/payments/{}", suffix),
            ops_map(vec![(
                "post",
                with_body(
                    with_responses(
                        op(summary, "Payments", desc),
                        json!({"200": resp_json("Provider response", json!({"type": "object"}))}),
                    ),
                    body_json("Provider payload", json!({"type": "object"}), None),
                ),
            )]),
        );
    }
    add_path(
        &mut paths,
        "/api/payments/bank-client",
        ops_map(vec![(
            "get",
            with_params(
                with_responses(
                    op("Bank-Client export", "Payments", "1C-format Bank-Client export of the payments ledger. RBAC mode requires `payments:export` (admin); it is not public."),
                    json!({"200": resp("Bank-Client text")}),
                ),
                vec![
                    param("from", "query", "Start date", false),
                    param("to", "query", "End date", false),
                ],
            ),
        )]),
    );

    // -- Auth. --
    add_path(
        &mut paths,
        "/api/login",
        ops_map(vec![(
            "post",
            with_body(
                with_responses(
                    op("Log in (API)", "Auth", "JSON login. Returns {token, username, role}. A fresh admin gets {must_change_password: true} and a limited token that can only call POST /api/change-password."),
                    json!({"200": resp_json("Session", json!({"type": "object", "properties": {"token": {"type": "string"}, "username": {"type": "string"}, "role": {"type": "string"}}}))}),
                ),
                body_json("Credentials", json!({"type": "object", "properties": {"username": {"type": "string"}, "password": {"type": "string"}, "totp_code": {"type": "string"}}}), Some(json!({"username": "admin", "password": "admin"}))),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/logout",
        ops_map(vec![(
            "post",
            with_responses(
                op("Log out", "Auth", "Drop the session."),
                json!({"200": resp("Logged out")}),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/change-password",
        ops_map(vec![(
            "post",
            with_body(
                with_responses(
                    op("Change password", "Auth", "New passwords need at least 8 characters. A limited (must-change) token can only call this endpoint."),
                    json!({"200": resp_json("Result", json!({"type": "object"}))}),
                ),
                body_json("Passwords", json!({"type": "object", "properties": {"old_password": {"type": "string"}, "new_password": {"type": "string"}}}), None),
            ),
        )]),
    );
    add_path(
        &mut paths,
        "/api/users/{username}/reset-password",
        ops_map(vec![(
            "post",
            with_body(
                with_params(
                    with_responses(
                        op("Reset a user's password", "Auth", "Admin only. Resets the password and re-arms must_change_password."),
                        json!({"200": resp_json("Result", json!({"type": "object"}))}),
                    ),
                    vec![param("username", "path", "Username", true)],
                ),
                body_json("New password", json!({"type": "object", "properties": {"new_password": {"type": "string"}}}), None),
            ),
        )]),
    );
    for (suffix, summary, desc) in [
        ("setup", "2FA setup", "Start TOTP setup. Returns {secret, otpauth_url}."),
        ("verify", "2FA verify", "Verify a TOTP code to enable 2FA."),
        ("disable", "2FA disable", "Disable 2FA (needs the password)."),
    ] {
        add_path(
            &mut paths,
            &format!("/api/2fa/{}", suffix),
            ops_map(vec![(
                "post",
                with_body(
                    with_responses(
                        op(summary, "Auth", desc),
                        json!({"200": resp_json("Result", json!({"type": "object"}))}),
                    ),
                    body_json("2FA payload", json!({"type": "object", "properties": {"code": {"type": "string"}, "password": {"type": "string"}}}), None),
                ),
            )]),
        );
    }

    let mut tags: Vec<Value> = vec![];
    for (name, desc) in [
        ("Meta", "Schema, health, metrics and these docs."),
        ("Catalogs", "Reference lists from schema.yaml."),
        ("Documents", "Business documents: create, post, unpost."),
        ("Registers", "Accumulation / information / accounting registers."),
        ("Reports", "Stock, trial balance, COGS, declarative and designer reports."),
        ("System", "Integrity, re-posting, anomalies, jobs, outbox, audit."),
        ("Approval", "AI approval queue: propose, review, decide."),
        ("Import", "1C exchange import."),
        ("Configurator", "Visual Configurator: edit the schema live (admin-only in RBAC mode)."),
        ("Payments", "Uzbekistan payment webhooks + Bank-Client export."),
        ("Auth", "Login, password change, 2FA."),
    ] {
        tags.push(json!({"name": name, "description": desc}));
    }

    json!({
        "openapi": "3.0.3",
        "info": {
            "title": "meta-erp API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Metadata-driven ERP (1C architecture: Catalog → Document → Register) as a single-binary Rust server. This document is generated from the live schema — catalogs, documents, registers, enums and reports come from schema.yaml; the system endpoints are fixed. Auth: Authorization: Bearer <token> (POST /api/login) or the session cookie; open mode when the schema has no roles. Money and quantities are exact decimals (JSON numbers, never strings).",
        },
        "servers": [{"url": "/", "description": "This server"}],
        "tags": tags,
        "paths": paths,
        "components": {
            "schemas": components,
            "securitySchemes": {
                "bearerAuth": {"type": "http", "scheme": "bearer", "bearerFormat": "UUID"},
            },
        },
        "security": [{"bearerAuth": []}],
    })
}

fn label_or<'a>(label: &'a str, name: &'a str) -> &'a str {
    if label.is_empty() {
        name
    } else {
        label
    }
}

fn add_entity_paths(
    paths: &mut Map<String, Value>,
    ops_map: &mut dyn FnMut(Vec<(&str, Map<String, Value>)>) -> Map<String, Value>,
    name: &str,
    label: &str,
    fields: &[FieldDef],
    lines: &[FieldDef],
    is_document: bool,
    schema: &Schema,
) {
    let tag = if is_document { "Documents" } else { "Catalogs" };
    let list_path = format!("/api/{}", name);
    let item_path = format!("/api/{}/{{id}}", name);
    let example = entity_example(fields, lines, schema);
    let create_op = with_body(
        with_responses(
            op(
                &format!("Create {}", label),
                tag,
                &format!("Create one {} row. Returns the created row.", label),
            ),
            json!({"201": resp_json("Created row", entity_ref(name)), "400": resp("Validation failed (bad enum value, bad reference, bad type)")}),
        ),
        body_json(
            &format!("{} fields", label),
            entity_ref(name),
            Some(example.clone()),
        ),
    );
    let list_op = with_responses(
        op(
            &format!("List {}", label),
            tag,
            &format!("All {} rows (newest first).", label),
        ),
        json!({"200": resp_json("Rows", json!({"type": "array", "items": entity_ref(name)}))}),
    );
    paths.insert(list_path.clone(), Value::Object(ops_map(vec![("get", list_op), ("post", create_op)])));

    let mut update_body = Map::new();
    for f in fields {
        update_body.insert(f.name.clone(), example_for(f, schema));
    }
    update_body.insert(
        "_version".to_string(),
        json!(1),
    );
    let get_op = with_params(
        with_responses(
            op(&format!("Get {}", label), tag, &format!("One {} row by id.", label)),
            json!({"200": resp_json("Row", entity_ref(name)), "404": resp("No such row")}),
        ),
        vec![id_param(name)],
    );
    let update_op = with_params(
        with_body(
            with_responses(
                op(
                    &format!("Update {}", label),
                    tag,
                    "Partial update (only the fields in the body change; a `lines` array replaces the whole tabular section). `_version` is required and must match the row's current version: stale is 409. Posted documents cannot be edited (400).",
                ),
                json!({"200": resp_json("Updated row", entity_ref(name)), "404": resp("No such row"), "409": resp("Stale _version")}),
            ),
            body_json(
                "Changed fields + current _version",
                entity_ref(name),
                Some(Value::Object(update_body)),
            ),
        ),
        vec![id_param(name)],
    );
    let delete_op = with_params(
        with_responses(
            op(
                &format!("Delete {}", label),
                tag,
                "Delete a catalog row or a draft document (a document's lines go with it). Posted documents cannot be deleted (400). Returns {deleted: true, id}.",
            ),
            json!({"200": resp_json("Deletion", json!({"type": "object", "properties": {"deleted": {"type": "boolean"}, "id": {"type": "string"}}}))}),
        ),
        vec![id_param(name)],
    );
    paths.insert(
        item_path,
        Value::Object(ops_map(vec![("get", get_op), ("put", update_op), ("delete", delete_op)])),
    );

    // CSV export (step 10.3): documents flatten to one row per line.
    paths.insert(
        format!("/api/{}/export.csv", name),
        Value::Object(ops_map(vec![(
            "get",
            with_responses(
                op(
                    &format!("Export {} as CSV", label),
                    tag,
                    "CSV export of the entity (documents: one row per line).",
                ),
                json!({"200": resp("CSV text")}),
            ),
        )])),
    );
}

fn add_register_paths(
    paths: &mut Map<String, Value>,
    ops_map: &mut dyn FnMut(Vec<(&str, Map<String, Value>)>) -> Map<String, Value>,
    name: &str,
    label: &str,
    fields: &[FieldDef],
    direct_writes: bool,
    schema: &Schema,
) {
    let tag = "Registers";
    let list_path = format!("/api/{}", name);
    let item_path = format!("/api/{}/{{id}}", name);
    let example = entity_example(fields, &[], schema);
    let create_desc = if direct_writes {
        "Direct write to an information register (optional `date` = the record's period, default now). Accumulation registers reject direct writes (400)."
    } else {
        "Accumulation registers reject direct writes (400) — movements come only from posting documents."
    };
    let create_op = with_body(
        with_responses(
            op(&format!("Write {}", label), tag, create_desc),
            json!({"201": resp_json("Created row", entity_ref(name)), "400": resp("Direct writes rejected for this register")}),
        ),
        body_json(&format!("{} fields", label), entity_ref(name), Some(example)),
    );
    let list_op = with_responses(
        op(
            &format!("List {}", label),
            tag,
            &format!("All {} rows.", label),
        ),
        json!({"200": resp_json("Rows", json!({"type": "array", "items": entity_ref(name)}))}),
    );
    paths.insert(list_path, Value::Object(ops_map(vec![("get", list_op), ("post", create_op)])));
    let get_op = with_params(
        with_responses(
            op(&format!("Get {}", label), tag, &format!("One {} row by id.", label)),
            json!({"200": resp_json("Row", entity_ref(name)), "404": resp("No such row")}),
        ),
        vec![id_param(name)],
    );
    // Registers are not updated by hand (400); only GET is documented
    // for the item path.
    paths.insert(item_path, Value::Object(ops_map(vec![("get", get_op)])));
}

// ---------------------------------------------------------------------------
// Handlers (wired by the coordinator in src/main.rs)
// ---------------------------------------------------------------------------

/// GET /api/openapi.json — the OpenAPI 3.0.3 document as JSON.
pub async fn openapi_json(State(state): State<ApiState>) -> Json<Value> {
    Json(build_openapi(&state.schema_snapshot()))
}

/// GET /api/docs — the interactive docs page. Offline: hand-rolled HTML
/// + vanilla JS, no CDN. The OpenAPI document is embedded in the page
/// and rendered client-side, grouped by tag, with a try-it form
/// (path params, query params, JSON body, Bearer token, fetch() call,
/// pretty response view) per endpoint.
pub async fn docs_page(State(state): State<ApiState>) -> Html<String> {
    let spec = serde_json::to_string(&build_openapi(&state.schema_snapshot()))
        .unwrap_or_else(|_| "{}".to_string());
    // A literal "</script>" inside the JSON would close our script
    // block early; escape the slash. The JSON stays valid JS.
    let spec = spec.replace("</", "<\\/");
    Html(DOCS_HTML.replace("__SPEC_JSON__", &spec))
}

// ---------------------------------------------------------------------------
// Docs page (offline, NO AI SLOP design tokens)
// ---------------------------------------------------------------------------

const DOCS_HTML: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>meta-erp API docs</title>
<style>
:root{
  --bg:#FFFFFF; --surface:#F8FAFC; --text:#0F172A; --muted:#64748B;
  --border:#E2E8F0; --accent:#2563EB; --accent-soft:#EFF6FF;
  --code-bg:#F1F5F9; --ok:#15803D; --err:#B91C1C; --mono:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;
}
@media (prefers-color-scheme: dark){
  :root{
    --bg:#09090B; --surface:#111113; --text:#F4F4F5; --muted:#A1A1AA;
    --border:#27272A; --accent:#3B82F6; --accent-soft:#172554;
    --code-bg:#18181B; --ok:#4ADE80; --err:#F87171;
  }
}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--text);font:14px/1.5 -apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif}
header{position:sticky;top:0;background:var(--bg);border-bottom:1px solid var(--border);padding:12px 20px;display:flex;gap:16px;align-items:center;flex-wrap:wrap;z-index:10}
header h1{font-size:17px;margin:0;font-weight:600}
header p{margin:0;color:var(--muted);font-size:13px}
header .spacer{flex:1}
label{font-size:12px;color:var(--muted);display:block;margin-bottom:2px}
input,textarea,select{font:13px var(--mono);color:var(--text);background:var(--surface);border:1px solid var(--border);border-radius:6px;padding:7px 9px;width:100%}
input:focus,textarea:focus,select:focus{outline:2px solid var(--accent);outline-offset:0;border-color:var(--accent)}
button{font:13px/1.2 -apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif;background:var(--accent);color:#fff;border:0;border-radius:6px;padding:8px 14px;cursor:pointer}
button.secondary{background:var(--surface);color:var(--text);border:1px solid var(--border)}
main{max-width:960px;margin:0 auto;padding:20px}
.auth{display:flex;gap:12px;align-items:flex-end;flex-wrap:wrap;background:var(--surface);border:1px solid var(--border);border-radius:8px;padding:14px;margin-bottom:20px}
.auth .field{flex:1;min-width:220px}
.hint{color:var(--muted);font-size:12px}
.tag-group{margin-bottom:28px}
.tag-group>h2{font-size:15px;margin:0 0 10px;padding-bottom:6px;border-bottom:1px solid var(--border)}
.op{border:1px solid var(--border);border-radius:8px;margin-bottom:10px;overflow:hidden}
.op>button.toggle{width:100%;text-align:left;background:var(--bg);color:var(--text);border:0;border-radius:0;padding:10px 12px;display:flex;gap:10px;align-items:baseline;cursor:pointer}
.op>button.toggle:hover{background:var(--surface)}
.method{font:12px var(--mono);font-weight:700;padding:2px 7px;border-radius:4px;min-width:52px;text-align:center;color:#fff;flex:none}
.method.get{background:#2563EB}.method.post{background:#15803D}.method.put{background:#B45309}.method.delete{background:#B91C1C}
.op .path{font:13px var(--mono);word-break:break-all}
.op .summary{color:var(--muted);font-size:13px;margin-left:auto;text-align:right;flex:none}
.op .body{display:none;border-top:1px solid var(--border);padding:14px;background:var(--surface)}
.op.open .body{display:block}
.op .desc{margin:0 0 12px;color:var(--muted);font-size:13px}
.grid{display:grid;grid-template-columns:1fr 1fr;gap:12px}
@media (max-width:640px){.grid{grid-template-columns:1fr}}
.field{margin-bottom:10px}
textarea.body-input{min-height:120px;resize:vertical}
pre{font:12px/1.5 var(--mono);font-variant-numeric:tabular-nums;background:var(--code-bg);border:1px solid var(--border);border-radius:6px;padding:10px;overflow:auto;white-space:pre-wrap;word-break:break-word;margin:8px 0 0}
.status{font:12px var(--mono);font-weight:700}
.status.ok{color:var(--ok)}.status.err{color:var(--err)}
.num{font-variant-numeric:tabular-nums}
.hidden{display:none}
</style>
</head>
<body>
<header>
  <h1>meta-erp API</h1>
  <p>OpenAPI 3.0.3, generated from the live schema &middot; <a href="/api/openapi.json" style="color:var(--accent)">openapi.json</a></p>
  <div class="spacer"></div>
  <input id="filter" type="search" placeholder="Filter endpoints…" style="width:220px" aria-label="Filter endpoints">
</header>
<main>
  <div class="auth">
    <div class="field">
      <label for="token">Bearer token (POST /api/login returns one; empty = open mode / session cookie)</label>
      <input id="token" type="text" placeholder="Bearer token" autocomplete="off">
    </div>
    <button class="secondary" id="save-token" type="button">Save token</button>
    <span class="hint" id="token-hint">Stored only in this browser (localStorage).</span>
  </div>
  <p class="hint" id="meta-line"></p>
  <div id="docs"></div>
</main>
<script>
"use strict";
const SPEC = __SPEC_JSON__;
const docsEl = document.getElementById("docs");
const tokenEl = document.getElementById("token");
try { tokenEl.value = localStorage.getItem("meta-erp-token") || ""; } catch (e) {}
document.getElementById("save-token").addEventListener("click", function () {
  try { localStorage.setItem("meta-erp-token", tokenEl.value.trim()); } catch (e) {}
  document.getElementById("token-hint").textContent = "Token saved in this browser.";
});
document.getElementById("meta-line").textContent =
  (SPEC.info && SPEC.info.title ? SPEC.info.title : "meta-erp API") +
  " v" + (SPEC.info && SPEC.info.version ? SPEC.info.version : "?") +
  " — " + Object.keys(SPEC.paths || {}).length + " paths. Auth: Bearer token or session cookie. Money and quantities are exact decimals (JSON numbers).";

function esc(s) { return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;"); }
function resolveRef(ref) {
  if (!ref || ref.indexOf("#/components/schemas/") !== 0) return null;
  return (SPEC.components && SPEC.components.schemas || {})[ref.slice(21)] || null;
}
function exampleValue(schema) {
  if (!schema) return null;
  if (schema.example !== undefined) return schema.example;
  if (schema.$ref) return exampleValue(resolveRef(schema.$ref));
  if (schema.enum && schema.enum.length) return schema.enum[0];
  switch (schema.type) {
    case "object": {
      const out = {};
      for (const k of Object.keys(schema.properties || {})) {
        if (k === "id" || k === "_version" || k === "posted") continue;
        out[k] = exampleValue(schema.properties[k]);
      }
      return out;
    }
    case "array": return schema.items ? [exampleValue(schema.items)] : [];
    case "string": return schema.format === "uuid" ? "00000000-0000-0000-0000-000000000000" : (schema.format === "date-time" ? "2026-12-07T00:00:00Z" : "");
    case "number": case "integer": return 0;
    case "boolean": return false;
    default: return null;
  }
}
function exampleBody(op) {
  const body = op.requestBody && op.requestBody.content && op.requestBody.content["application/json"];
  if (!body) return null;
  if (body.example !== undefined) return body.example;
  return exampleValue(body.schema);
}

const METHODS = ["get", "post", "put", "delete", "patch"];
const groups = {};
for (const path of Object.keys(SPEC.paths || {}).sort()) {
  const item = SPEC.paths[path];
  for (const m of METHODS) {
    if (!item[m]) continue;
    const op = item[m];
    const tag = (op.tags && op.tags[0]) || "Meta";
    (groups[tag] = groups[tag] || []).push({ path, method: m, op });
  }
}
const tagOrder = (SPEC.tags || []).map(function (t) { return t.name; });
const orderedTags = tagOrder.filter(function (t) { return groups[t]; })
  .concat(Object.keys(groups).filter(function (t) { return tagOrder.indexOf(t) < 0; }).sort());

let n = 0;
for (const tag of orderedTags) {
  const section = document.createElement("section");
  section.className = "tag-group";
  section.innerHTML = "<h2>" + esc(tag) + "</h2>";
  for (const entry of groups[tag]) {
    n++;
    const op = entry.op;
    const box = document.createElement("div");
    box.className = "op";
    box.dataset.search = (entry.method + " " + entry.path + " " + (op.summary || "")).toLowerCase();
    const toggle = document.createElement("button");
    toggle.type = "button";
    toggle.className = "toggle";
    toggle.innerHTML = '<span class="method ' + esc(entry.method) + '">' + esc(entry.method.toUpperCase()) + '</span>' +
      '<span class="path">' + esc(entry.path) + '</span>' +
      '<span class="summary">' + esc(op.summary || "") + "</span>";
    const body = document.createElement("div");
    body.className = "body";
    body.innerHTML = '<p class="desc">' + esc(op.description || "") + "</p>";
    const grid = document.createElement("div");
    grid.className = "grid";
    const left = document.createElement("div");
    const right = document.createElement("div");
    const params = op.parameters || [];
    const pathParams = params.filter(function (p) { return p.in === "path"; });
    const queryParams = params.filter(function (p) { return p.in === "query"; });
    const inputs = {};
    function addField(container, p, prefix) {
      const wrap = document.createElement("div");
      wrap.className = "field";
      wrap.innerHTML = "<label>" + esc(prefix + p.name) + (p.required ? " (required)" : "") + " — " + esc(p.description || "") + "</label>";
      const input = document.createElement("input");
      input.type = "text";
      input.placeholder = p.name;
      input.value = "";
      wrap.appendChild(input);
      container.appendChild(wrap);
      inputs[p.name] = input;
    }
    pathParams.forEach(function (p) { addField(left, p, "path: "); });
    queryParams.forEach(function (p) { addField(left, p, "query: "); });
    let bodyInput = null;
    const example = exampleBody(op);
    if (op.requestBody) {
      const wrap = document.createElement("div");
      wrap.className = "field";
      wrap.innerHTML = "<label>JSON body — " + esc(op.requestBody.description || "") + "</label>";
      bodyInput = document.createElement("textarea");
      bodyInput.className = "body-input";
      bodyInput.value = example !== null && example !== undefined ? JSON.stringify(example, null, 2) : "{}";
      wrap.appendChild(bodyInput);
      left.appendChild(wrap);
    }
    const send = document.createElement("button");
    send.type = "button";
    send.textContent = "Try it";
    send.setAttribute("data-try-it", "true");
    const statusEl = document.createElement("div");
    statusEl.className = "status";
    const out = document.createElement("pre");
    out.textContent = "Response will appear here.";
    right.appendChild(send);
    right.appendChild(statusEl);
    right.appendChild(out);
    send.addEventListener("click", async function () {
      let url = entry.path;
      for (const p of pathParams) {
        url = url.replace("{" + p.name + "}", encodeURIComponent(inputs[p.name].value.trim()));
      }
      const qs = [];
      for (const p of queryParams) {
        const v = inputs[p.name].value.trim();
        if (v !== "") qs.push(encodeURIComponent(p.name) + "=" + encodeURIComponent(v));
      }
      if (qs.length) url += (url.indexOf("?") >= 0 ? "&" : "?") + qs.join("&");
      const headers = {};
      const token = tokenEl.value.trim();
      if (token) headers["Authorization"] = "Bearer " + token;
      let bodyText = null;
      if (bodyInput) {
        bodyText = bodyInput.value;
        headers["Content-Type"] = "application/json";
        try { JSON.parse(bodyText); } catch (e) {
          statusEl.textContent = "Invalid JSON body: " + e.message;
          statusEl.className = "status err";
          return;
        }
      }
      send.disabled = true;
      send.textContent = "Sending…";
      statusEl.textContent = "";
      out.textContent = "";
      try {
        const res = await fetch(url, { method: entry.method.toUpperCase(), headers: headers, body: bodyText });
        const text = await res.text();
        let pretty = text;
        try { pretty = JSON.stringify(JSON.parse(text), null, 2); } catch (e) {}
        statusEl.textContent = res.status + " " + res.statusText;
        statusEl.className = "status " + (res.ok ? "ok" : "err");
        out.textContent = pretty;
      } catch (e) {
        statusEl.textContent = "Request failed: " + e.message;
        statusEl.className = "status err";
        out.textContent = "";
      } finally {
        send.disabled = false;
        send.textContent = "Try it";
      }
    });
    grid.appendChild(left);
    grid.appendChild(right);
    body.appendChild(grid);
    box.appendChild(toggle);
    box.appendChild(body);
    toggle.addEventListener("click", function () { box.classList.toggle("open"); });
    section.appendChild(box);
  }
  docsEl.appendChild(section);
}
document.getElementById("filter").addEventListener("input", function (e) {
  const q = e.target.value.trim().toLowerCase();
  document.querySelectorAll(".op").forEach(function (el) {
    el.classList.toggle("hidden", q !== "" && el.dataset.search.indexOf(q) < 0);
  });
  document.querySelectorAll(".tag-group").forEach(function (g) {
    g.classList.toggle("hidden", q !== "" && !g.querySelector(".op:not(.hidden)"));
  });
});
</script>
</body>
</html>
"##;
