use std::str::FromStr;

use serde_json::{json, Value as JsonValue};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteRow};
use sqlx::{Column, Row, Sqlite, SqlitePool, Transaction, TypeInfo};

use crate::error::ApiError;
use crate::metadata::{EntityDef, EntityKind, FieldDef, Schema};
use crate::values::DynValue;

pub async fn create_pool(database_url: &str) -> anyhow::Result<SqlitePool> {
    // create_if_missing(true): the data.db file is created on first run.
    // (SqlitePool::connect alone does NOT create a missing file.)
    let options = SqliteConnectOptions::from_str(database_url)?.create_if_missing(true);
    let pool = SqlitePoolOptions::new().connect_with(options).await?;
    Ok(pool)
}

/// Create SQLite tables from the metadata schema (idempotent).
///
/// Naming, 1C-style:
/// - catalogs:   `catalog_<name>`        (id TEXT PK + fields)
/// - documents:  `document_<name>`       (id, date, posted + header fields)
///               `document_<name>_lines` (id, document_id, line_no + line fields)
/// - registers:  `register_<name>`       (id, document_id, date + dimensions + resources)
pub async fn init_from_schema(pool: &SqlitePool, schema: &Schema) -> anyhow::Result<()> {
    for catalog in &schema.catalogs {
        let mut sql = format!(
            "CREATE TABLE IF NOT EXISTS catalog_{} (\n  id TEXT PRIMARY KEY",
            catalog.name
        );
        push_columns(&mut sql, &catalog.fields);
        sql.push_str("\n);");
        sqlx::query(&sql).execute(pool).await?;
    }

    for doc in &schema.documents {
        let mut header = format!(
            "CREATE TABLE IF NOT EXISTS document_{} (\n  id TEXT PRIMARY KEY,\n  date TEXT NOT NULL,\n  posted INTEGER NOT NULL DEFAULT 0",
            doc.name
        );
        push_columns(&mut header, &doc.fields);
        header.push_str("\n);");
        sqlx::query(&header).execute(pool).await?;

        let mut lines = format!(
            "CREATE TABLE IF NOT EXISTS document_{}_lines (\n  id TEXT PRIMARY KEY,\n  parent_id TEXT NOT NULL,\n  line_no INTEGER NOT NULL",
            doc.name
        );
        push_columns(&mut lines, &doc.lines);
        lines.push_str(&format!(
            ",\n  FOREIGN KEY (parent_id) REFERENCES document_{}(id)\n);",
            doc.name
        ));
        sqlx::query(&lines).execute(pool).await?;
        // Migration for databases created before the rename (step 4.2):
        // the parent link was called document_id.
        migrate_lines_parent_id(pool, &doc.name).await?;
    }

    for register in &schema.registers {
        // Accumulation registers are only ever written by document
        // posting, so document_id/document_type are NOT NULL there.
        // Information registers can also be written directly via the
        // API (no document), so those two columns are nullable for
        // them. `date` doubles as the period for periodic registers.
        let (doc_id_col, doc_type_col) = match register.register_type {
            crate::metadata::RegisterType::Accumulation => {
                ("document_id TEXT NOT NULL", "document_type TEXT NOT NULL")
            }
            crate::metadata::RegisterType::Information => {
                ("document_id TEXT", "document_type TEXT")
            }
        };
        let mut sql = format!(
            "CREATE TABLE IF NOT EXISTS register_{} (\n  id TEXT PRIMARY KEY,\n  {},\n  {},\n  date TEXT NOT NULL",
            register.name, doc_id_col, doc_type_col
        );
        push_columns(&mut sql, &register.dimensions);
        push_columns(&mut sql, &register.resources);
        sql.push_str("\n);");
        sqlx::query(&sql).execute(pool).await?;
        // Migration for databases created before document_type existed.
        ensure_register_document_type(pool, &register.name).await?;
    }

    // System tables (step 7.3 + 7.4): users and job-run history.
    // They are not in schema.yaml — they belong to the engine itself.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _users (
           id TEXT PRIMARY KEY,
           username TEXT UNIQUE NOT NULL,
           password_hash TEXT NOT NULL,
           role TEXT NOT NULL
         )",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _job_runs (
           id TEXT PRIMARY KEY,
           job_name TEXT NOT NULL,
           started_at TEXT NOT NULL,
           finished_at TEXT NOT NULL,
           status TEXT NOT NULL,
           output TEXT NOT NULL DEFAULT ''
         )",
    )
    .execute(pool)
    .await?;

    Ok(())
}

/// Add the `document_type` column to a register table created before it
/// existed (step 4.1). New databases get it from CREATE TABLE above.
async fn ensure_register_document_type(pool: &SqlitePool, register_name: &str) -> anyhow::Result<()> {
    let table = format!("register_{}", register_name);
    let cols: Vec<String> =
        sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{}')", table))
            .fetch_all(pool)
            .await?;
    if !cols.iter().any(|c| c == "document_type") {
        sqlx::query(&format!(
            "ALTER TABLE {} ADD COLUMN document_type TEXT NOT NULL DEFAULT ''",
            table
        ))
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Rename the lines-table parent link from `document_id` to `parent_id`
/// (step 4.2). New databases get `parent_id` from CREATE TABLE above.
async fn migrate_lines_parent_id(pool: &SqlitePool, doc_name: &str) -> anyhow::Result<()> {
    let table = format!("document_{}_lines", doc_name);
    let cols: Vec<String> =
        sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{}')", table))
            .fetch_all(pool)
            .await?;
    if cols.iter().any(|c| c == "document_id") && !cols.iter().any(|c| c == "parent_id") {
        sqlx::query(&format!(
            "ALTER TABLE {} RENAME COLUMN document_id TO parent_id",
            table
        ))
        .execute(pool)
        .await?;
    }
    Ok(())
}

fn push_columns(sql: &mut String, fields: &[FieldDef]) {
    for field in fields {
        sql.push_str(&format!(",\n  {} {}", field.name, field.field_type.sql_type()));
    }
}

// ---------------------------------------------------------------------------
// Dynamic CRUD (step 2). All values are bound parameters — never interpolated.
// ---------------------------------------------------------------------------

/// Convert one SQLite row to JSON, using the declared column types.
pub fn row_to_json(row: &SqliteRow) -> JsonValue {
    let mut obj = serde_json::Map::new();
    for (i, col) in row.columns().iter().enumerate() {
        let name = col.name().to_string();
        let value = match col.type_info().name() {
            "INTEGER" => {
                let v: Option<i64> = row.try_get(i).ok().flatten();
                match v {
                    Some(n) => json!(n),
                    None => JsonValue::Null,
                }
            }
            "REAL" => {
                let v: Option<f64> = row.try_get(i).ok().flatten();
                match v {
                    Some(n) => json!(n),
                    None => JsonValue::Null,
                }
            }
            _ => {
                // Computed columns (e.g. SUM(...)) have no declared type:
                // try REAL, then INTEGER, then TEXT.
                let as_real: Option<f64> = row.try_get(i).ok().flatten();
                if let Some(n) = as_real {
                    json!(n)
                } else {
                    let as_int: Option<i64> = row.try_get(i).ok().flatten();
                    if let Some(n) = as_int {
                        json!(n)
                    } else {
                        let as_text: Option<String> = row.try_get(i).ok().flatten();
                        match as_text {
                            Some(s) => json!(s),
                            None => JsonValue::Null,
                        }
                    }
                }
            }
        };
        obj.insert(name, value);
    }
    JsonValue::Object(obj)
}

/// List all rows of an entity table.
pub async fn list_rows(pool: &SqlitePool, entity: &EntityDef) -> Result<Vec<JsonValue>, ApiError> {
    let sql = format!("SELECT * FROM {}", entity.table());
    let rows = sqlx::query(&sql).fetch_all(pool).await?;
    Ok(rows.iter().map(row_to_json).collect())
}

/// One row by id, or None.
pub async fn get_row(
    pool: &SqlitePool,
    entity: &EntityDef,
    id: &str,
) -> Result<Option<JsonValue>, ApiError> {
    let sql = format!("SELECT * FROM {} WHERE id = ?", entity.table());
    let row = sqlx::query(&sql).bind(id).fetch_optional(pool).await?;
    Ok(row.map(|r| row_to_json(&r)))
}

/// Lines of a document, ordered.
pub async fn get_lines(
    pool: &SqlitePool,
    doc: &EntityDef,
    document_id: &str,
) -> Result<Vec<JsonValue>, ApiError> {
    let sql = format!(
        "SELECT * FROM {} WHERE parent_id = ? ORDER BY line_no",
        doc.lines_table()
    );
    let rows = sqlx::query(&sql)
        .bind(document_id)
        .fetch_all(pool)
        .await?;
    Ok(rows.iter().map(row_to_json).collect())
}

/// Bind one typed value to a query (dynamic number of parameters).
fn bind_value<'q>(
    query: sqlx::query::Query<'q, Sqlite, sqlx::sqlite::SqliteArguments<'q>>,
    value: &'q DynValue,
) -> sqlx::query::Query<'q, Sqlite, sqlx::sqlite::SqliteArguments<'q>> {
    match value {
        DynValue::Text(s) => query.bind(s),
        DynValue::Real(n) => query.bind(n),
        DynValue::Int(n) => query.bind(n),
        DynValue::Bool(b) => query.bind(b),
        DynValue::Null => query.bind(Option::<String>::None),
    }
}

/// Insert one row into an entity table.
/// `fields` are (column, value) pairs already coerced by the schema.
/// `date` overrides the document date (documents only; None = now).
/// Works with a pool or inside a transaction (generic executor).
/// Returns the new row id.
pub async fn insert_row<'e, E>(
    executor: E,
    entity: &EntityDef,
    id: &str,
    fields: &[(String, DynValue)],
    date: Option<&str>,
) -> Result<String, ApiError>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    let mut columns = vec!["id".to_string()];
    let mut values: Vec<&DynValue> = vec![];
    let id_value = DynValue::Text(id.to_string());
    values.push(&id_value);
    for (name, value) in fields {
        columns.push(name.clone());
        values.push(value);
    }
    if entity.kind == EntityKind::Document {
        columns.push("date".to_string());
        columns.push("posted".to_string());
    }
    let placeholders = std::iter::repeat("?")
        .take(columns.len())
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({})",
        entity.table(),
        columns.join(", "),
        placeholders
    );
    let mut query = sqlx::query(&sql);
    for value in &values {
        query = bind_value(query, value);
    }
    if entity.kind == EntityKind::Document {
        let now = date.map(|d| d.to_string()).unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
        query = query.bind(now).bind(0_i64);
    }
    query.execute(executor).await?;
    Ok(id.to_string())
}

/// Insert one document line. Returns the new line id.
pub async fn insert_line<'e, E>(
    executor: E,
    doc: &EntityDef,
    document_id: &str,
    line_no: i64,
    fields: &[(String, DynValue)],
) -> Result<String, ApiError>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    let line_id = uuid::Uuid::new_v4().to_string();
    let mut columns = vec![
        "id".to_string(),
        "parent_id".to_string(),
        "line_no".to_string(),
    ];
    let mut values: Vec<DynValue> = vec![
        DynValue::Text(line_id.clone()),
        DynValue::Text(document_id.to_string()),
        DynValue::Int(line_no),
    ];
    for (name, value) in fields {
        columns.push(name.clone());
        values.push(value.clone());
    }
    let placeholders = std::iter::repeat("?")
        .take(columns.len())
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({})",
        doc.lines_table(),
        columns.join(", "),
        placeholders
    );
    let mut query = sqlx::query(&sql);
    for value in &values {
        query = bind_value(query, value);
    }
    query.execute(executor).await?;
    Ok(line_id)
}

/// Next line number for a document.
pub async fn next_line_no(
    pool: &SqlitePool,
    doc: &EntityDef,
    document_id: &str,
) -> Result<i64, ApiError> {
    let sql = format!(
        "SELECT COALESCE(MAX(line_no), -1) + 1 FROM {} WHERE parent_id = ?",
        doc.lines_table()
    );
    let n: i64 = sqlx::query_scalar(&sql)
        .bind(document_id)
        .fetch_one(pool)
        .await?;
    Ok(n)
}

/// Current stock balances, generic over the schema's stock register:
/// [{ product, product_name, warehouse, warehouse_name, balance }].
/// (`product` is the register's item-dimension value — a product, a part,
/// ... — and `product_name` is its catalog name when the dimension has a
/// `ref`.) Rows with a zero balance are omitted.
pub async fn stock_report(pool: &SqlitePool, schema: &Schema) -> Result<Vec<JsonValue>, ApiError> {
    let reg = crate::metadata::stock_register(schema)
        .ok_or_else(|| ApiError::internal("no stock register in schema"))?;
    let (item_join, item_name) = match &reg.item_ref {
        Some(cat) => (
            format!("LEFT JOIN catalog_{} i ON i.id = r.{} ", cat, reg.item_dim),
            "i.name".to_string(),
        ),
        None => (String::new(), "NULL".to_string()),
    };
    let (wh_join, wh_name) = match &reg.warehouse_ref {
        Some(cat) => (
            format!("LEFT JOIN catalog_{} w ON w.id = r.{} ", cat, reg.warehouse_dim),
            "w.name".to_string(),
        ),
        None => (String::new(), "NULL".to_string()),
    };
    let sql = format!(
        "SELECT r.{item} AS product, {item_name} AS product_name, \
         r.{wh} AS warehouse, {wh_name} AS warehouse_name, \
         SUM(r.{res}) AS balance \
         FROM {table} r {item_join}{wh_join}\
         GROUP BY r.{item}, r.{wh} \
         HAVING SUM(r.{res}) != 0 \
         ORDER BY {wh_name}, {item_name}",
        item = reg.item_dim,
        wh = reg.warehouse_dim,
        res = reg.resource,
        table = reg.table(),
    );
    let rows = sqlx::query(&sql).fetch_all(pool).await?;
    Ok(rows.iter().map(row_to_json).collect())
}

/// Insert one row into a register table.
/// `document` is Some((document_type, document_id)) when the row comes
/// from a document posting (Rhai `write_info`), None for a direct API
/// write. `date` is the record's date/period (None = now).
/// Works with a pool or inside a transaction (generic executor).
pub async fn insert_register_row<'e, E>(
    executor: E,
    entity: &EntityDef,
    id: &str,
    fields: &[(String, DynValue)],
    document: Option<(&str, &str)>,
    date: Option<&str>,
) -> Result<String, ApiError>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    let mut columns = vec![
        "id".to_string(),
        "document_id".to_string(),
        "document_type".to_string(),
        "date".to_string(),
    ];
    let mut values: Vec<DynValue> = vec![
        DynValue::Text(id.to_string()),
        document
            .map(|(_, doc_id)| DynValue::Text(doc_id.to_string()))
            .unwrap_or(DynValue::Null),
        document
            .map(|(doc_type, _)| DynValue::Text(doc_type.to_string()))
            .unwrap_or(DynValue::Null),
        DynValue::Text(
            date.map(|d| d.to_string())
                .unwrap_or_else(|| chrono::Utc::now().to_rfc3339()),
        ),
    ];
    for (name, value) in fields {
        columns.push(name.clone());
        values.push(value.clone());
    }
    let placeholders = std::iter::repeat("?")
        .take(columns.len())
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({})",
        entity.table(),
        columns.join(", "),
        placeholders
    );
    let mut query = sqlx::query(&sql);
    for value in &values {
        query = bind_value(query, value);
    }
    query.execute(executor).await?;
    Ok(id.to_string())
}

/// Latest record of an information register for the given dimension
/// filter: newest `date` first (ties broken by insertion order).
/// Only dimension columns are filterable; other query params are ignored.
pub async fn latest_info_row(
    pool: &SqlitePool,
    register: &crate::metadata::RegisterDef,
    filters: &std::collections::HashMap<String, String>,
) -> Result<Option<JsonValue>, ApiError> {
    let table = format!("register_{}", register.name);
    let mut sql = format!("SELECT * FROM {}", table);
    let mut clauses: Vec<String> = vec![];
    let mut values: Vec<String> = vec![];
    for dim in &register.dimensions {
        if let Some(v) = filters.get(&dim.name) {
            clauses.push(format!("{} = ?", dim.name));
            values.push(v.clone());
        }
    }
    if !clauses.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&clauses.join(" AND "));
    }
    sql.push_str(" ORDER BY date DESC, rowid DESC LIMIT 1");
    let mut query = sqlx::query(&sql);
    for v in &values {
        query = query.bind(v);
    }
    let row = query.fetch_optional(pool).await?;
    Ok(row.map(|r| row_to_json(&r)))
}

/// All rows of an information register, newest first — the snapshot
/// Rhai `get_latest` reads from (during a posting, inside the same
/// transaction, so the script sees the pre-posting state).
/// Works with a pool or inside a transaction (generic executor).
pub async fn load_info_rows<'e, E>(
    executor: E,
    register: &crate::metadata::RegisterDef,
) -> Result<Vec<JsonValue>, ApiError>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    let rows = sqlx::query(&format!(
        "SELECT * FROM register_{} ORDER BY date DESC, rowid DESC",
        register.name
    ))
    .fetch_all(executor)
    .await?;
    Ok(rows.iter().map(row_to_json).collect())
}

pub type Tx<'c> = Transaction<'c, Sqlite>;
