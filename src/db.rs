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
    let pool = SqlitePoolOptions::new()
        // Step 8.1 — per-connection settings (not persisted in the
        // file, so they must be set on every new pool connection):
        //   busy_timeout = 5000 — a writer waits up to 5 s on a locked
        //     database instead of failing at once ("database is locked").
        //   foreign_keys = ON — enforce lines.parent_id -> document(id)
        //     (SQLite has foreign keys OFF by default).
        //   synchronous = NORMAL — WAL + NORMAL is crash-safe (a power
        //     loss can only lose the last committed transaction, never
        //     corrupt the database) and much faster than FULL.
        //     (Only journal_mode is persistent; the other three are
        //     per-connection, so they live in this hook, not below.)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                use sqlx::Executor;
                conn.execute("PRAGMA busy_timeout = 5000").await?;
                conn.execute("PRAGMA foreign_keys = ON").await?;
                conn.execute("PRAGMA synchronous = NORMAL").await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?;
    // Step 8.1 — the one persistent setting (stored in the DB file
    // header, set once; every later connection reads it back):
    //   journal_mode = WAL — concurrent readers + one writer, no more
    //     "database is locked" under load.
    sqlx::query("PRAGMA journal_mode = WAL").execute(&pool).await?;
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
            "CREATE TABLE IF NOT EXISTS catalog_{} (\n  id TEXT PRIMARY KEY,\n  _version INTEGER NOT NULL DEFAULT 1",
            catalog.name
        );
        push_columns(&mut sql, &catalog.fields);
        sql.push_str("\n);");
        sqlx::query(&sql).execute(pool).await?;
        // Step 8.1: a field added to schema.yaml later appears here.
        // Step 8.3: `_version` (optimistic concurrency) is added to
        // tables created before it existed the same way.
        let mut cols: Vec<(String, String)> = vec![(
            "_version".to_string(),
            "_version INTEGER NOT NULL DEFAULT 1".to_string(),
        )];
        cols.extend(field_columns(&catalog.fields));
        let refs: Vec<(&str, String)> =
            cols.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
        ensure_columns(pool, &format!("catalog_{}", catalog.name), &refs).await?;
    }

    for doc in &schema.documents {
        let mut header = format!(
            "CREATE TABLE IF NOT EXISTS document_{} (\n  id TEXT PRIMARY KEY,\n  date TEXT NOT NULL,\n  posted INTEGER NOT NULL DEFAULT 0,\n  _version INTEGER NOT NULL DEFAULT 1",
            doc.name
        );
        push_columns(&mut header, &doc.fields);
        header.push_str("\n);");
        sqlx::query(&header).execute(pool).await?;
        let mut cols: Vec<(String, String)> = vec![(
            "_version".to_string(),
            "_version INTEGER NOT NULL DEFAULT 1".to_string(),
        )];
        cols.extend(field_columns(&doc.fields));
        let refs: Vec<(&str, String)> =
            cols.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
        ensure_columns(pool, &format!("document_{}", doc.name), &refs).await?;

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
        let cols = field_columns(&doc.lines);
        let refs: Vec<(&str, String)> =
            cols.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
        ensure_columns(pool, &format!("document_{}_lines", doc.name), &refs).await?;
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
        // Accounting registers (step 8.2) are also only written by
        // posting (post_entry), so their document columns are NOT
        // NULL too; they additionally carry a `memo` column.
        let (doc_id_col, doc_type_col) = match register.register_type {
            crate::metadata::RegisterType::Accumulation
            | crate::metadata::RegisterType::Accounting => {
                ("document_id TEXT NOT NULL", "document_type TEXT NOT NULL")
            }
            crate::metadata::RegisterType::Information => {
                ("document_id TEXT", "document_type TEXT")
            }
        };
        let memo_col = if register.register_type == crate::metadata::RegisterType::Accounting {
            ",\n  memo TEXT"
        } else {
            ""
        };
        let mut sql = format!(
            "CREATE TABLE IF NOT EXISTS register_{} (\n  id TEXT PRIMARY KEY,\n  {},\n  {},\n  date TEXT NOT NULL{}",
            register.name, doc_id_col, doc_type_col, memo_col
        );
        push_columns(&mut sql, &register.dimensions);
        push_columns(&mut sql, &register.resources);
        sql.push_str("\n);");
        sqlx::query(&sql).execute(pool).await?;
        // Step 8.1: migrate an old register table — add document_type
        // (step 4.1: tables created before it existed) and any new
        // dimension/resource added to schema.yaml since.
        let (doc_id_ddl, doc_type_ddl) = match register.register_type {
            crate::metadata::RegisterType::Accumulation
            | crate::metadata::RegisterType::Accounting => (
                "document_id TEXT NOT NULL DEFAULT ''",
                "document_type TEXT NOT NULL DEFAULT ''",
            ),
            crate::metadata::RegisterType::Information => {
                ("document_id TEXT", "document_type TEXT")
            }
        };
        let mut reg_cols: Vec<(String, String)> = vec![
            ("document_id".to_string(), doc_id_ddl.to_string()),
            ("document_type".to_string(), doc_type_ddl.to_string()),
        ];
        if register.register_type == crate::metadata::RegisterType::Accounting {
            reg_cols.push(("memo".to_string(), "memo TEXT".to_string()));
        }
        reg_cols.extend(field_columns(&register.dimensions));
        reg_cols.extend(field_columns(&register.resources));
        let refs: Vec<(&str, String)> = reg_cols
            .iter()
            .map(|(n, d)| (n.as_str(), d.clone()))
            .collect();
        ensure_columns(pool, &format!("register_{}", register.name), &refs).await?;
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
    // Step 8.3: the audit trail — one row per create/update/delete,
    // with the user, the time and the JSON diff (old vs new value).
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _audit_log (
           id TEXT PRIMARY KEY,
           entity TEXT NOT NULL,
           entity_id TEXT NOT NULL,
           action TEXT NOT NULL,
           username TEXT,
           created_at TEXT NOT NULL,
           old_value TEXT,
           new_value TEXT
         )",
    )
    .execute(pool)
    .await?;
    // Step 8.4: the transactional outbox — events a posting script
    // emitted (emit_event), waiting for the webhook worker to deliver.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _outbox (
           id TEXT PRIMARY KEY,
           topic TEXT NOT NULL,
           payload TEXT NOT NULL,
           webhook_url TEXT NOT NULL,
           status TEXT NOT NULL DEFAULT 'pending',
           attempts INTEGER NOT NULL DEFAULT 0,
           created_at TEXT NOT NULL,
           next_attempt_at TEXT,
           last_error TEXT
         )",
    )
    .execute(pool)
    .await?;

    Ok(())
}

/// Add columns that the schema declares but the table does not have
/// yet (step 8.1 — declarative auto-migration). A new field in
/// `schema.yaml` appears in an existing database without any manual
/// migration: `init_from_schema` compares `PRAGMA table_info` with the
/// desired columns and `ALTER TABLE ... ADD COLUMN`s the missing ones.
/// `columns` is (name, full column DDL) — e.g. `("phone", "phone TEXT")`.
/// ADD COLUMN cannot add a NOT NULL column without a default, so the
/// DDL must carry a DEFAULT for NOT NULL columns.
pub async fn ensure_columns(
    pool: &SqlitePool,
    table: &str,
    columns: &[(&str, String)],
) -> anyhow::Result<()> {
    let existing: Vec<String> =
        sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{}')", table))
            .fetch_all(pool)
            .await?;
    for (name, ddl) in columns {
        if !existing.iter().any(|c| c == name) {
            sqlx::query(&format!("ALTER TABLE {} ADD COLUMN {}", table, ddl))
                .execute(pool)
                .await?;
        }
    }
    Ok(())
}

/// Desired columns for a field list: "name TYPE" (all nullable, like
/// CREATE TABLE builds them in `push_columns`).
fn field_columns(fields: &[FieldDef]) -> Vec<(String, String)> {
    fields
        .iter()
        .map(|f| {
            (
                f.name.clone(),
                format!("{} {}", f.name, f.field_type.sql_type()),
            )
        })
        .collect()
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
/// Works with a pool or inside a transaction (generic executor).
pub async fn get_row<'e, E>(
    executor: E,
    entity: &EntityDef,
    id: &str,
) -> Result<Option<JsonValue>, ApiError>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    let sql = format!("SELECT * FROM {} WHERE id = ?", entity.table());
    let row = sqlx::query(&sql).bind(id).fetch_optional(executor).await?;
    Ok(row.map(|r| row_to_json(&r)))
}

/// Lines of a document, ordered.
/// Works with a pool or inside a transaction (generic executor).
pub async fn get_lines<'e, E>(
    executor: E,
    doc: &EntityDef,
    document_id: &str,
) -> Result<Vec<JsonValue>, ApiError>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    let sql = format!(
        "SELECT * FROM {} WHERE parent_id = ? ORDER BY line_no",
        doc.lines_table()
    );
    let rows = sqlx::query(&sql)
        .bind(document_id)
        .fetch_all(executor)
        .await?;
    Ok(rows.iter().map(row_to_json).collect())
}

/// UPDATE a row with optimistic concurrency (step 8.3): sets the given
/// fields and bumps `_version`, but only when the row still has
/// `expected_version`. Returns true when a row was updated (false =
/// the version moved — the caller turns that into a 409 Conflict).
/// Works with a pool or inside a transaction (generic executor).
pub async fn update_row<'e, E>(
    executor: E,
    entity: &EntityDef,
    id: &str,
    fields: &[(String, DynValue)],
    expected_version: i64,
) -> Result<bool, ApiError>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    let mut parts: Vec<String> = fields
        .iter()
        .map(|(name, _)| format!("{} = ?", name))
        .collect();
    parts.push("_version = _version + 1".to_string());
    let sql = format!(
        "UPDATE {} SET {} WHERE id = ? AND _version = ?",
        entity.table(),
        parts.join(", ")
    );
    let mut query = sqlx::query(&sql);
    for (_, value) in fields {
        query = bind_value(query, value);
    }
    query = query.bind(id).bind(expected_version);
    let affected = query.execute(executor).await?.rows_affected();
    Ok(affected == 1)
}

/// Append one row to _audit_log (step 8.3). `action` is create /
/// update / delete; `username` is None in open mode (or for MCP).
/// old/new are stored as JSON text (or NULL). Runs inside the
/// caller's transaction, so a failed write never leaves a stray entry.
pub async fn audit_log<'e, E>(
    executor: E,
    entity: &str,
    entity_id: &str,
    action: &str,
    username: Option<&str>,
    old_value: Option<&JsonValue>,
    new_value: Option<&JsonValue>,
) -> Result<(), ApiError>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    let old_text = old_value.map(|v| v.to_string());
    let new_text = new_value.map(|v| v.to_string());
    sqlx::query(
        "INSERT INTO _audit_log (id, entity, entity_id, action, username, created_at, old_value, new_value) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(entity)
    .bind(entity_id)
    .bind(action)
    .bind(username)
    .bind(chrono::Utc::now().to_rfc3339())
    .bind(old_text)
    .bind(new_text)
    .execute(executor)
    .await?;
    Ok(())
}

/// Audit trail of one row (step 8.3): newest first. old_value /
/// new_value are parsed back to JSON (a value that does not parse
/// stays a string).
pub async fn audit_entries(
    pool: &SqlitePool,
    entity: &str,
    entity_id: &str,
) -> Result<Vec<JsonValue>, ApiError> {
    let rows = sqlx::query(
        "SELECT * FROM _audit_log WHERE entity = ? AND entity_id = ? \
         ORDER BY created_at DESC, rowid DESC",
    )
    .bind(entity)
    .bind(entity_id)
    .fetch_all(pool)
    .await?;
    let mut out = vec![];
    for row in rows {
        let mut j = row_to_json(&row);
        if let JsonValue::Object(map) = &mut j {
            for key in ["old_value", "new_value"] {
                if let Some(JsonValue::String(text)) = map.get(key).cloned() {
                    let parsed: JsonValue =
                        serde_json::from_str(&text).unwrap_or(JsonValue::String(text));
                    map.insert(key.to_string(), parsed);
                }
            }
        }
        out.push(j);
    }
    Ok(out)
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
/// Works with a pool or inside a transaction (generic executor).
pub async fn next_line_no<'e, E>(
    executor: E,
    doc: &EntityDef,
    document_id: &str,
) -> Result<i64, ApiError>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    let sql = format!(
        "SELECT COALESCE(MAX(line_no), -1) + 1 FROM {} WHERE parent_id = ?",
        doc.lines_table()
    );
    let n: i64 = sqlx::query_scalar(&sql)
        .bind(document_id)
        .fetch_one(executor)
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

/// Insert one row into the accounting (general ledger) register
/// (step 8.2): one side of a double entry — a debit row or a credit
/// row. The caller writes both sides (see `post_entry` in posting.rs)
/// inside the same posting transaction. The register's shape (an
/// `account` dimension, `debit`/`credit` resources, a `memo` column)
/// is guaranteed by schema validation.
pub async fn insert_ledger_row<'e, E>(
    executor: E,
    register: &crate::metadata::RegisterDef,
    account: &str,
    debit: f64,
    credit: f64,
    memo: &str,
    document: (&str, &str),
    date: &str,
) -> Result<(), ApiError>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    sqlx::query(&format!(
        "INSERT INTO register_{} \
         (id, document_id, document_type, date, memo, account, debit, credit) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        register.name
    ))
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(document.1)
    .bind(document.0)
    .bind(date)
    .bind(memo)
    .bind(account)
    .bind(debit)
    .bind(credit)
    .execute(executor)
    .await?;
    Ok(())
}

/// Trial balance (step 8.2): per account, total debit, total credit
/// and balance (debit - credit), plus totals. Accounts with no
/// entries appear with zeros. The balances always sum to zero —
/// every `post_entry` writes equal debit and credit.
pub async fn trial_balance(pool: &SqlitePool, schema: &Schema) -> Result<JsonValue, ApiError> {
    let reg = crate::metadata::accounting_register(schema)
        .ok_or_else(|| ApiError::internal("no accounting register in schema"))?;
    let rows = sqlx::query(&format!(
        "SELECT account, COALESCE(SUM(debit), 0) AS debit, \
         COALESCE(SUM(credit), 0) AS credit \
         FROM register_{} GROUP BY account",
        reg.name
    ))
    .fetch_all(pool)
    .await?;
    let mut by_account: std::collections::HashMap<String, (f64, f64)> =
        std::collections::HashMap::new();
    for row in rows {
        let j = row_to_json(&row);
        let account = j
            .get("account")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let debit = j.get("debit").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let credit = j.get("credit").and_then(|v| v.as_f64()).unwrap_or(0.0);
        by_account.insert(account, (debit, credit));
    }
    let mut accounts = vec![];
    let mut total_debit = 0.0;
    let mut total_credit = 0.0;
    for account in &schema.chart_of_accounts {
        let (debit, credit) = by_account
            .get(&account.code)
            .copied()
            .unwrap_or((0.0, 0.0));
        total_debit += debit;
        total_credit += credit;
        accounts.push(json!({
            "account": account.code,
            "name": account.name,
            "debit": debit,
            "credit": credit,
            "balance": debit - credit,
        }));
    }
    Ok(json!({
        "accounts": accounts,
        "total_debit": total_debit,
        "total_credit": total_credit,
        "total_balance": total_debit - total_credit,
    }))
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
