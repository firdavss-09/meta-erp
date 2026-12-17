use std::collections::BTreeMap;
use std::str::FromStr;

use rust_decimal::Decimal;
use serde_json::{json, Value as JsonValue};
use sqlx::any::AnyRow;
use sqlx::{Column, Row, Transaction, TypeInfo};

use crate::error::ApiError;
use crate::metadata::{EntityDef, EntityKind, FieldDef, FieldType, Schema};
use crate::values::DynValue;

/// Which database engine the pool talks to (v1.0, block 2 — dual
/// SQLite + PostgreSQL). sqlx::Any forwards SQL as-is, so every
/// statement in the engine uses numbered `$1, $2, ...` placeholders:
/// SQLite accepts `$N` natively and PostgreSQL requires it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbKind {
    Sqlite,
    Postgres,
}

/// The connection pool type. sqlx 0.8 has no `sqlx::any::AnyPool`
/// alias — the pool is `Pool<Any>` — so the engine defines its own.
pub type AnyPool = sqlx::Pool<sqlx::any::Any>;

/// The backend in use, set once by `create_pool` at startup.
pub static BACKEND: std::sync::OnceLock<DbKind> = std::sync::OnceLock::new();

/// The backend this process runs against. Defaults to SQLite when
/// `create_pool` has not run yet (unit tests that never open a pool).
pub fn backend() -> DbKind {
    *BACKEND.get().unwrap_or(&DbKind::Sqlite)
}

/// Insertion-order column: `rowid` exists only in SQLite. Every
/// table created for PostgreSQL carries a `seq BIGSERIAL` column
/// instead, so ORDER BY sites use this helper, never a literal.
pub fn rowid_expr(direction: &str) -> String {
    match backend() {
        DbKind::Sqlite => format!("rowid {}", direction),
        DbKind::Postgres => format!("seq {}", direction),
    }
}

/// A date/timestamp column as a canonical timestamp: SQLite's
/// `datetime()` parses every ISO8601 spelling (Z, +00:00, a plain
/// date) into one form; PostgreSQL casts the TEXT column to
/// `timestamptz`, which parses the same spellings.
pub fn datetime_expr(col: &str) -> String {
    match backend() {
        DbKind::Sqlite => format!("datetime({})", col),
        DbKind::Postgres => format!("{}::timestamptz", col),
    }
}

/// The bound-parameter side of a datetime comparison: `datetime($N)`
/// on SQLite, `$N::timestamptz` on PostgreSQL.
pub fn datetime_param(n: usize) -> String {
    match backend() {
        DbKind::Sqlite => format!("datetime(${})", n),
        DbKind::Postgres => format!("${}::timestamptz", n),
    }
}

/// A SQLite column type (`metadata::FieldType::sql_type`) mapped to
/// its PostgreSQL equivalent for the Postgres DDL path.
fn pg_type(sqlite_type: &str) -> &'static str {
    match sqlite_type {
        "INTEGER" => "BIGINT",
        "REAL" => "DOUBLE PRECISION",
        _ => "TEXT",
    }
}

/// A Decimal as a JSON number. rust_decimal serializes as a JSON
/// *string* by default ("0.1") — the API contract is a number, so
/// every Decimal leaving the engine goes through this helper.
pub fn decimal_json(value: Decimal) -> JsonValue {
    match serde_json::Number::from_str(&value.to_string()) {
        Ok(n) => JsonValue::Number(n),
        Err(_) => JsonValue::Null,
    }
}

/// A JSON value holding a number -> Decimal (exact, via its text).
pub fn json_to_decimal(value: &JsonValue) -> Option<Decimal> {
    match value {
        JsonValue::Number(n) => Decimal::from_str(&n.to_string()).ok(),
        JsonValue::String(s) => Decimal::from_str(s).ok(),
        _ => None,
    }
}

/// Hash-chain (step 9.3): SHA-256 over the previous row's hash and
/// this row's canonical field values, in a fixed order. The chain
/// starts at "GENESIS". Anyone changing a field (or reordering the
/// chain) breaks every hash from that row on — see
/// GET /api/system/verify-integrity.
pub fn chain_hash(prev_hash: &str, parts: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(prev_hash.as_bytes());
    for part in parts {
        hasher.update(b"\n");
        hasher.update(part.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

/// The last hash of a chain table (the newest row that has one), or
/// "GENESIS" when the chain is empty or all rows predate hashing.
/// Works with a pool or inside a transaction (generic executor).
pub async fn last_chain_hash<'e, E>(executor: E, table: &str) -> Result<String, ApiError>
where
    E: sqlx::Executor<'e, Database = sqlx::any::Any>,
{
    let hash: Option<Option<String>> = sqlx::query_scalar(&format!(
        "SELECT row_hash FROM {} WHERE row_hash IS NOT NULL ORDER BY {} LIMIT 1",
        table,
        rowid_expr("DESC")
    ))
    .fetch_optional(executor)
    .await?;
    Ok(hash.flatten().unwrap_or_else(|| "GENESIS".to_string()))
}

pub async fn create_pool(database_url: &str) -> anyhow::Result<AnyPool> {
    // sqlx::Any panics ("No drivers installed") unless the drivers
    // are registered first — install the compiled-in ones (SQLite +
    // PostgreSQL). Safe to call on every create_pool: installing
    // twice is a no-op for the default set.
    sqlx::any::install_default_drivers();
    // The URL scheme picks the backend. Anything else fails fast —
    // a typo'd scheme must never silently become a SQLite file.
    let kind = if database_url.starts_with("sqlite:") {
        DbKind::Sqlite
    } else if database_url.starts_with("postgres://")
        || database_url.starts_with("postgresql://")
    {
        DbKind::Postgres
    } else {
        return Err(anyhow::anyhow!(
            "unsupported database URL scheme (expected sqlite: or postgres://)"
        ));
    };
    let _ = BACKEND.set(kind);

    // sqlx::Any has no create_if_missing option: a SQLite URL
    // without `mode=rwc` opens read-write and refuses to create a
    // missing file. Append it (unless the URL already has a query
    // string, or is an in-memory database, which sqlx handles).
    let url = if kind == DbKind::Sqlite
        && !database_url.contains('?')
        && !database_url.contains(":memory:")
    {
        format!("{}?mode=rwc", database_url)
    } else {
        database_url.to_string()
    };

    let mut options = sqlx::any::AnyPoolOptions::new()
        // Bound how long startup waits on a dead server: the
        // default 30 s acquire timeout makes an unreachable
        // PostgreSQL look hung. 10 s is plenty for a local server
        // to answer, and the probe below turns the timeout into a
        // clear "unreachable" startup error.
        .acquire_timeout(std::time::Duration::from_secs(10));
    if kind == DbKind::Sqlite {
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
        options = options.after_connect(|conn, _meta| {
            Box::pin(async move {
                use sqlx::Executor;
                conn.execute("PRAGMA busy_timeout = 5000").await?;
                conn.execute("PRAGMA foreign_keys = ON").await?;
                conn.execute("PRAGMA synchronous = NORMAL").await?;
                Ok(())
            })
        });
    }
    let pool = options.connect(&url).await.map_err(|e| {
        anyhow::anyhow!(
            "failed to connect to the {:?} database: {}",
            kind,
            e
        )
    })?;
    if kind == DbKind::Sqlite {
        // Step 8.1 — the one persistent setting (stored in the DB file
        // header, set once; every later connection reads it back):
        //   journal_mode = WAL — concurrent readers + one writer, no more
        //     "database is locked" under load.
        sqlx::query("PRAGMA journal_mode = WAL").execute(&pool).await?;
    }
    // AnyPoolOptions::connect opens no connection when
    // min_connections is 0 (the default), so an unreachable Postgres
    // server would only fail on the first real query. Probe now so
    // startup fails fast with a clear error instead of serving a
    // half-dead server.
    sqlx::query("SELECT 1").execute(&pool).await.map_err(|e| {
        anyhow::anyhow!("database {:?} is unreachable: {}", kind, e)
    })?;
    Ok(pool)
}

/// Create SQLite tables from the metadata schema (idempotent).
///
/// Naming, 1C-style:
/// - catalogs:   `catalog_<name>`        (id TEXT PK + fields)
/// - documents:  `document_<name>`       (id, date, posted + header fields)
///               `document_<name>_lines` (id, document_id, line_no + line fields)
/// - registers:  `register_<name>`       (id, document_id, date + dimensions + resources)
pub async fn init_from_schema(pool: &AnyPool, schema: &Schema) -> anyhow::Result<()> {
    // Block 2: the DDL branches on the backend. The SQLite path
    // below is unchanged; PostgreSQL gets its own DDL (same tables
    // and columns, Postgres types, a `seq BIGSERIAL` column on every
    // table instead of SQLite's `rowid`, plus indexes).
    if backend() == DbKind::Postgres {
        return init_from_schema_postgres(pool, schema).await;
    }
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
            // Step 9.3: the ledger is hash-chained like the audit log.
            reg_cols.push(("prev_hash".to_string(), "prev_hash TEXT".to_string()));
            reg_cols.push(("row_hash".to_string(), "row_hash TEXT".to_string()));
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
    // v1.0, block 2 (security): forced password change on first login
    // (admin only, set at creation), TOTP 2FA, and the user's
    // organization for row-level security. Old databases gain the
    // columns with safe defaults: no forced change, no 2FA, no org.
    ensure_columns(
        pool,
        "_users",
        &[
            (
                "must_change_password",
                "must_change_password INTEGER NOT NULL DEFAULT 0".to_string(),
            ),
            ("totp_secret", "totp_secret TEXT".to_string()),
            (
                "totp_enabled",
                "totp_enabled INTEGER NOT NULL DEFAULT 0".to_string(),
            ),
            ("organization", "organization TEXT".to_string()),
        ],
    )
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
    // Step 9.3: prev_hash / row_hash chain the rows (SHA-256).
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _audit_log (
           id TEXT PRIMARY KEY,
           entity TEXT NOT NULL,
           entity_id TEXT NOT NULL,
           action TEXT NOT NULL,
           username TEXT,
           created_at TEXT NOT NULL,
           old_value TEXT,
           new_value TEXT,
           prev_hash TEXT,
           row_hash TEXT
         )",
    )
    .execute(pool)
    .await?;
    ensure_columns(
        pool,
        "_audit_log",
        &[
            ("prev_hash", "prev_hash TEXT".to_string()),
            ("row_hash", "row_hash TEXT".to_string()),
        ],
    )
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
    // Step 9.1: FIFO costing — one row per received batch (a receipt
    // line: item + warehouse + quantity + the unit cost it came in
    // at). Quantities and costs are stored as exact decimal TEXT, so
    // no float ever touches a cost. A sale consumes the oldest
    // batches first; the consumption is recorded in
    // _batch_consumptions so an unpost can put the goods back.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _batches (
           id TEXT PRIMARY KEY,
           register TEXT NOT NULL,
           item TEXT NOT NULL,
           warehouse TEXT NOT NULL,
           quantity TEXT NOT NULL,
           unit_cost TEXT NOT NULL,
           document_type TEXT NOT NULL,
           document_id TEXT NOT NULL,
           date TEXT NOT NULL,
           batch_no TEXT,
           expiry_date TEXT
         )",
    )
    .execute(pool)
    .await?;
    // WMS (v1.0, block 1): batches created before these columns
    // existed gain them here (step 8.1 pattern).
    ensure_columns(
        pool,
        "_batches",
        &[
            ("batch_no", "batch_no TEXT".to_string()),
            ("expiry_date", "expiry_date TEXT".to_string()),
        ],
    )
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _batch_consumptions (
           id TEXT PRIMARY KEY,
           batch_id TEXT NOT NULL,
           document_type TEXT NOT NULL,
           document_id TEXT NOT NULL,
           quantity TEXT NOT NULL
         )",
    )
    .execute(pool)
    .await?;
    // Step 9.1: the COGS ledger — one row per (document, item,
    // warehouse) sale: what it sold for, what it cost (FIFO) and the
    // profit. Written by the posting engine, removed by unposting.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _cogs (
           id TEXT PRIMARY KEY,
           document_type TEXT NOT NULL,
           document_id TEXT NOT NULL,
           item TEXT NOT NULL,
           warehouse TEXT NOT NULL,
           quantity TEXT NOT NULL,
           revenue TEXT NOT NULL,
           cogs TEXT NOT NULL,
           profit TEXT NOT NULL,
           date TEXT NOT NULL
         )",
    )
    .execute(pool)
    .await?;

    Ok(())
}

/// PostgreSQL twin of `init_from_schema` (block 2): the same tables
/// and columns, with Postgres types (TEXT stays TEXT, INTEGER ->
/// BIGINT, REAL -> DOUBLE PRECISION, BOOLEAN -> BOOLEAN), a `seq
/// BIGSERIAL` column on every table (the insertion-order key —
/// SQLite's `rowid` does not exist here), and indexes on the
/// columns the engine filters and sorts by. Fresh databases only:
/// `CREATE TABLE IF NOT EXISTS` never adds `seq` to a table created
/// without it.
async fn init_from_schema_postgres(pool: &AnyPool, schema: &Schema) -> anyhow::Result<()> {
    for catalog in &schema.catalogs {
        let mut sql = format!(
            "CREATE TABLE IF NOT EXISTS catalog_{} (\n  id TEXT PRIMARY KEY,\n  seq BIGSERIAL,\n  _version BIGINT NOT NULL DEFAULT 1",
            catalog.name
        );
        push_columns_pg(&mut sql, &catalog.fields);
        sql.push_str("\n);");
        sqlx::query(&sql).execute(pool).await?;
        let mut cols: Vec<(String, String)> = vec![(
            "_version".to_string(),
            "_version BIGINT NOT NULL DEFAULT 1".to_string(),
        )];
        cols.extend(field_columns_pg(&catalog.fields));
        let refs: Vec<(&str, String)> =
            cols.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
        ensure_columns(pool, &format!("catalog_{}", catalog.name), &refs).await?;
    }

    for doc in &schema.documents {
        let mut header = format!(
            "CREATE TABLE IF NOT EXISTS document_{} (\n  id TEXT PRIMARY KEY,\n  seq BIGSERIAL,\n  date TEXT NOT NULL,\n  posted BIGINT NOT NULL DEFAULT 0,\n  _version BIGINT NOT NULL DEFAULT 1",
            doc.name
        );
        push_columns_pg(&mut header, &doc.fields);
        header.push_str("\n);");
        sqlx::query(&header).execute(pool).await?;
        let mut cols: Vec<(String, String)> = vec![(
            "_version".to_string(),
            "_version BIGINT NOT NULL DEFAULT 1".to_string(),
        )];
        cols.extend(field_columns_pg(&doc.fields));
        let refs: Vec<(&str, String)> =
            cols.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
        ensure_columns(pool, &format!("document_{}", doc.name), &refs).await?;

        let mut lines = format!(
            "CREATE TABLE IF NOT EXISTS document_{}_lines (\n  id TEXT PRIMARY KEY,\n  seq BIGSERIAL,\n  parent_id TEXT NOT NULL,\n  line_no BIGINT NOT NULL",
            doc.name
        );
        push_columns_pg(&mut lines, &doc.lines);
        lines.push_str(&format!(
            ",\n  FOREIGN KEY (parent_id) REFERENCES document_{}(id)\n);",
            doc.name
        ));
        sqlx::query(&lines).execute(pool).await?;
        let cols = field_columns_pg(&doc.lines);
        let refs: Vec<(&str, String)> =
            cols.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
        ensure_columns(pool, &format!("document_{}_lines", doc.name), &refs).await?;
        // A table created before the rename (step 4.2) still has
        // document_id instead of parent_id.
        migrate_lines_parent_id(pool, &doc.name).await?;
        sqlx::query(&format!(
            "CREATE INDEX IF NOT EXISTS idx_document_{}_date_posted ON document_{} (date, posted)",
            doc.name, doc.name
        ))
        .execute(pool)
        .await?;
    }

    for register in &schema.registers {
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
            "CREATE TABLE IF NOT EXISTS register_{} (\n  id TEXT PRIMARY KEY,\n  seq BIGSERIAL,\n  {},\n  {},\n  date TEXT NOT NULL{}",
            register.name, doc_id_col, doc_type_col, memo_col
        );
        push_columns_pg(&mut sql, &register.dimensions);
        push_columns_pg(&mut sql, &register.resources);
        sql.push_str("\n);");
        sqlx::query(&sql).execute(pool).await?;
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
            reg_cols.push(("prev_hash".to_string(), "prev_hash TEXT".to_string()));
            reg_cols.push(("row_hash".to_string(), "row_hash TEXT".to_string()));
        }
        reg_cols.extend(field_columns_pg(&register.dimensions));
        reg_cols.extend(field_columns_pg(&register.resources));
        let refs: Vec<(&str, String)> = reg_cols
            .iter()
            .map(|(n, d)| (n.as_str(), d.clone()))
            .collect();
        ensure_columns(pool, &format!("register_{}", register.name), &refs).await?;
        // One index per dimension column + date: the stock report,
        // latest-row lookups and repost scans all filter on these.
        let mut index_cols: Vec<String> = register
            .dimensions
            .iter()
            .map(|d| d.name.clone())
            .collect();
        index_cols.push("date".to_string());
        for col in &index_cols {
            sqlx::query(&format!(
                "CREATE INDEX IF NOT EXISTS idx_register_{}_{} ON register_{} ({})",
                register.name, col, register.name, col
            ))
            .execute(pool)
            .await?;
        }
    }

    // System tables (step 7.3 + 7.4): users and job-run history.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _users (
           id TEXT PRIMARY KEY,
           seq BIGSERIAL,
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
           seq BIGSERIAL,
           job_name TEXT NOT NULL,
           started_at TEXT NOT NULL,
           finished_at TEXT NOT NULL,
           status TEXT NOT NULL,
           output TEXT NOT NULL DEFAULT ''
         )",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_job_runs_job_started ON _job_runs (job_name, started_at)",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _audit_log (
           id TEXT PRIMARY KEY,
           seq BIGSERIAL,
           entity TEXT NOT NULL,
           entity_id TEXT NOT NULL,
           action TEXT NOT NULL,
           username TEXT,
           created_at TEXT NOT NULL,
           old_value TEXT,
           new_value TEXT,
           prev_hash TEXT,
           row_hash TEXT
         )",
    )
    .execute(pool)
    .await?;
    ensure_columns(
        pool,
        "_audit_log",
        &[
            ("prev_hash", "prev_hash TEXT".to_string()),
            ("row_hash", "row_hash TEXT".to_string()),
        ],
    )
    .await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_audit_log_entity ON _audit_log (entity, entity_id)",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _outbox (
           id TEXT PRIMARY KEY,
           seq BIGSERIAL,
           topic TEXT NOT NULL,
           payload TEXT NOT NULL,
           webhook_url TEXT NOT NULL,
           status TEXT NOT NULL DEFAULT 'pending',
           attempts BIGINT NOT NULL DEFAULT 0,
           created_at TEXT NOT NULL,
           next_attempt_at TEXT,
           last_error TEXT
         )",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_outbox_status_next ON _outbox (status, next_attempt_at)",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _batches (
           id TEXT PRIMARY KEY,
           seq BIGSERIAL,
           register TEXT NOT NULL,
           item TEXT NOT NULL,
           warehouse TEXT NOT NULL,
           quantity TEXT NOT NULL,
           unit_cost TEXT NOT NULL,
           document_type TEXT NOT NULL,
           document_id TEXT NOT NULL,
           date TEXT NOT NULL,
           batch_no TEXT,
           expiry_date TEXT
         )",
    )
    .execute(pool)
    .await?;
    ensure_columns(
        pool,
        "_batches",
        &[
            ("batch_no", "batch_no TEXT".to_string()),
            ("expiry_date", "expiry_date TEXT".to_string()),
        ],
    )
    .await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_batches_item_wh_expiry ON _batches (item, warehouse, expiry_date)",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _batch_consumptions (
           id TEXT PRIMARY KEY,
           seq BIGSERIAL,
           batch_id TEXT NOT NULL,
           document_type TEXT NOT NULL,
           document_id TEXT NOT NULL,
           quantity TEXT NOT NULL
         )",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _cogs (
           id TEXT PRIMARY KEY,
           seq BIGSERIAL,
           document_type TEXT NOT NULL,
           document_id TEXT NOT NULL,
           item TEXT NOT NULL,
           warehouse TEXT NOT NULL,
           quantity TEXT NOT NULL,
           revenue TEXT NOT NULL,
           cogs TEXT NOT NULL,
           profit TEXT NOT NULL,
           date TEXT NOT NULL
         )",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_cogs_document ON _cogs (document_id)",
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
/// Column names a table already has: `PRAGMA table_info` on
/// SQLite, `information_schema.columns` on PostgreSQL (there is no
/// PRAGMA there). The table name is engine-internal, never user input.
async fn table_columns(pool: &AnyPool, table: &str) -> anyhow::Result<Vec<String>> {
    match backend() {
        DbKind::Sqlite => {
            let cols: Vec<String> =
                sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{}')", table))
                    .fetch_all(pool)
                    .await?;
            Ok(cols)
        }
        DbKind::Postgres => {
            // NOTE: column_name must be cast to text — its native
            // type is Postgres `name`, which sqlx::Any cannot
            // decode ("Any driver does not support the Postgres
            // type PgTypeInfo(Name)").
            let cols: Vec<String> = sqlx::query_scalar(
                "SELECT column_name::text FROM information_schema.columns \
                 WHERE table_schema = 'public' AND table_name = $1",
            )
            .bind(table)
            .fetch_all(pool)
            .await?;
            Ok(cols)
        }
    }
}

pub async fn ensure_columns(
    pool: &AnyPool,
    table: &str,
    columns: &[(&str, String)],
) -> anyhow::Result<()> {
    let existing = table_columns(pool, table).await?;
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
async fn migrate_lines_parent_id(pool: &AnyPool, doc_name: &str) -> anyhow::Result<()> {
    let table = format!("document_{}_lines", doc_name);
    let cols = table_columns(pool, &table).await?;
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

/// PostgreSQL twin of `push_columns`: same columns, Postgres types.
fn push_columns_pg(sql: &mut String, fields: &[FieldDef]) {
    for field in fields {
        sql.push_str(&format!(
            ",\n  {} {}",
            field.name,
            pg_type(field.field_type.sql_type())
        ));
    }
}

/// PostgreSQL twin of `field_columns`.
fn field_columns_pg(fields: &[FieldDef]) -> Vec<(String, String)> {
    fields
        .iter()
        .map(|f| {
            (
                f.name.clone(),
                format!("{} {}", f.name, pg_type(f.field_type.sql_type())),
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Dynamic CRUD (step 2). All values are bound parameters — never interpolated.
// ---------------------------------------------------------------------------

/// Convert one row to JSON, using the declared column types.
/// sqlx::Any reports one set of type names for both backends
/// ("BIGINT" for an INTEGER column, "DOUBLE" for REAL,
/// "BOOLEAN", "TEXT", ...), so this matches those names, not the
/// per-engine ones.
pub fn row_to_json(row: &AnyRow) -> JsonValue {
    let mut obj = serde_json::Map::new();
    for (i, col) in row.columns().iter().enumerate() {
        let name = col.name().to_string();
        let value = match col.type_info().name() {
            "INTEGER" | "SMALLINT" | "BIGINT" => {
                let v: Option<i64> = row.try_get(i).ok().flatten();
                match v {
                    Some(n) => json!(n),
                    None => JsonValue::Null,
                }
            }
            "REAL" | "DOUBLE" => {
                // Step 9.1: a REAL column is a decimal stored as a
                // float. The value crosses back to Decimal through
                // its shortest string form, so 0.1 reads as 0.1 and
                // 1200 reads as 1200 — never 0.10000000149011612.
                let v: Option<f64> = row.try_get(i).ok().flatten();
                match v {
                    Some(n) => crate::values::dec_from_f64(n)
                        .map(decimal_json)
                        .unwrap_or(JsonValue::Null),
                    None => JsonValue::Null,
                }
            }
            "BOOLEAN" => {
                let v: Option<bool> = row.try_get(i).ok().flatten();
                match v {
                    Some(b) => json!(b),
                    None => JsonValue::Null,
                }
            }
            _ => {
                // Computed columns (e.g. SUM(...)) have no declared type:
                // try REAL, then INTEGER, then BOOLEAN, then TEXT.
                let as_real: Option<f64> = row.try_get(i).ok().flatten();
                if let Some(n) = as_real {
                    crate::values::dec_from_f64(n)
                        .map(decimal_json)
                        .unwrap_or(JsonValue::Null)
                } else {
                    let as_int: Option<i64> = row.try_get(i).ok().flatten();
                    if let Some(n) = as_int {
                        json!(n)
                    } else {
                        let as_bool: Option<bool> = row.try_get(i).ok().flatten();
                        if let Some(b) = as_bool {
                            json!(b)
                        } else {
                            let as_text: Option<String> = row.try_get(i).ok().flatten();
                            match as_text {
                                Some(s) => json!(s),
                                None => JsonValue::Null,
                            }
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
/// Explicit column list for an entity's table, quoted for the SELECT
/// list. Used by every `SELECT` over a user table (list/get/lines/
/// latest) instead of `SELECT *`.
///
/// Why (paid for on v1.0 block 2): sqlx caches prepared statements
/// per connection, keyed by the SQL text. `SELECT *` has the same
/// text before and after a configurator `ALTER TABLE ... ADD COLUMN`,
/// so a connection that prepared it earlier reuses the stale
/// 3-column metadata while the live statement returns 4 columns —
/// and the SQLite driver panics (`SqliteRow::current`: index out of
/// bounds) in a worker thread, breaking that connection. With
/// explicit columns the SQL text changes when the schema does, so the
/// cache misses and the statement is freshly prepared. Registers
/// never change at runtime (the configurator cannot add one), but
/// they get the same treatment — the list also drops the Postgres
/// `seq` column from JSON responses (it was noise there).
/// Column order follows the CREATE TABLE order (id first, then the
/// declared fields), so `row_to_json` output is unchanged.
pub fn entity_columns(entity: &EntityDef) -> Vec<String> {
    let mut cols: Vec<String> = vec!["id".to_string()];
    match entity.kind {
        EntityKind::Catalog => {
            cols.extend(entity.fields.iter().map(|f| f.name.clone()));
            cols.push("_version".to_string());
        }
        EntityKind::Document => {
            cols.push("date".to_string());
            cols.push("posted".to_string());
            cols.extend(entity.fields.iter().map(|f| f.name.clone()));
            cols.push("_version".to_string());
        }
        EntityKind::Register => {
            // EntityDef.fields for a register is dimensions +
            // resources (see metadata::resolve_entity).
            cols.extend(entity.fields.iter().map(|f| f.name.clone()));
            cols.push("document_type".to_string());
            cols.push("document_id".to_string());
            cols.push("date".to_string());
            if entity.register_type == crate::metadata::RegisterType::Accounting {
                cols.push("memo".to_string());
                cols.push("prev_hash".to_string());
                cols.push("row_hash".to_string());
            }
        }
    }
    cols
}

/// Column list for a document's lines table: id, parent link,
/// line number, then the line fields.
pub fn line_columns(doc: &EntityDef) -> Vec<String> {
    let mut cols: Vec<String> = vec![
        "id".to_string(),
        "parent_id".to_string(),
        "line_no".to_string(),
    ];
    cols.extend(doc.lines.iter().map(|f| f.name.clone()));
    cols
}

/// `"col1", "col2", ...` — quoted identifiers for a SELECT list.
/// Column names come from the validated schema, so quoting is
/// belt-and-braces (a field named `date` stays a column, not a
/// keyword, on both backends).
pub fn select_list(cols: &[String]) -> String {
    cols.iter()
        .map(|c| format!("\"{}\"", c))
        .collect::<Vec<_>>()
        .join(", ")
}

pub async fn list_rows(pool: &AnyPool, entity: &EntityDef) -> Result<Vec<JsonValue>, ApiError> {
    let sql = format!(
        "SELECT {} FROM {}",
        select_list(&entity_columns(entity)),
        entity.table()
    );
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
    E: sqlx::Executor<'e, Database = sqlx::any::Any>,
{
    let sql = format!(
        "SELECT {} FROM {} WHERE id = $1",
        select_list(&entity_columns(entity)),
        entity.table()
    );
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
    E: sqlx::Executor<'e, Database = sqlx::any::Any>,
{
    let sql = format!(
        "SELECT {} FROM {} WHERE parent_id = $1 ORDER BY line_no",
        select_list(&line_columns(doc)),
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
    E: sqlx::Executor<'e, Database = sqlx::any::Any>,
{
    let mut parts: Vec<String> = fields
        .iter()
        .enumerate()
        .map(|(i, (name, _))| {
            let ph = match field_type_of(&entity.fields, name) {
                Some(ty) => placeholder(i + 1, ty),
                None => format!("${}", i + 1),
            };
            format!("{} = {}", name, ph)
        })
        .collect();
    parts.push("_version = _version + 1".to_string());
    let sql = format!(
        "UPDATE {} SET {} WHERE id = ${} AND _version = ${}",
        entity.table(),
        parts.join(", "),
        fields.len() + 1,
        fields.len() + 2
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
///
/// Step 9.3: the row is chained — prev_hash is the previous row's
/// row_hash ("GENESIS" for the first) and row_hash is SHA-256 over
/// prev_hash + the row's fields, so any later edit to this row (or
/// any row before it) is detectable.
pub async fn audit_log(
    tx: &mut Tx<'_>,
    entity: &str,
    entity_id: &str,
    action: &str,
    username: Option<&str>,
    old_value: Option<&JsonValue>,
    new_value: Option<&JsonValue>,
) -> Result<(), ApiError> {
    let old_text = old_value.map(|v| v.to_string());
    let new_text = new_value.map(|v| v.to_string());
    let created_at = chrono::Utc::now().to_rfc3339();
    let prev_hash = last_chain_hash(&mut **tx, "_audit_log").await?;
    let row_hash = chain_hash(
        &prev_hash,
        &[
            entity,
            entity_id,
            action,
            username.unwrap_or(""),
            &created_at,
            old_text.as_deref().unwrap_or(""),
            new_text.as_deref().unwrap_or(""),
        ],
    );
    sqlx::query(
        "INSERT INTO _audit_log (id, entity, entity_id, action, username, created_at, old_value, new_value, prev_hash, row_hash) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(entity)
    .bind(entity_id)
    .bind(action)
    .bind(username)
    .bind(&created_at)
    .bind(old_text)
    .bind(new_text)
    .bind(prev_hash)
    .bind(row_hash)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Audit trail of one row (step 8.3): newest first. old_value /
/// new_value are parsed back to JSON (a value that does not parse
/// stays a string).
pub async fn audit_entries(
    pool: &AnyPool,
    entity: &str,
    entity_id: &str,
) -> Result<Vec<JsonValue>, ApiError> {
    let rows = sqlx::query(&format!(
        "SELECT * FROM _audit_log WHERE entity = $1 AND entity_id = $2 \
         ORDER BY created_at DESC, {}",
        rowid_expr("DESC")
    ))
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

/// Bind a Decimal to a REAL / DOUBLE PRECISION column (block 2).
/// SQLite takes the exact decimal text (REAL affinity parses it);
/// PostgreSQL rejects a text parameter for a float8 column ("column
/// is of type double precision but expression is of type text"), so
/// it gets the f64 — the same double the column stores either way,
/// and the value reads back through `dec_from_f64` identically.
pub fn bind_decimal<'q>(
    query: sqlx::query::Query<'q, sqlx::any::Any, sqlx::any::AnyArguments<'q>>,
    value: Decimal,
) -> sqlx::query::Query<'q, sqlx::any::Any, sqlx::any::AnyArguments<'q>> {
    use rust_decimal::prelude::ToPrimitive;
    match backend() {
        DbKind::Sqlite => query.bind(value.to_string()),
        DbKind::Postgres => query.bind(value.to_f64().unwrap_or(0.0)),
    }
}

/// Placeholder for a bound value in a dynamic INSERT/UPDATE
/// (block 2). On PostgreSQL, number/integer/boolean columns need an
/// explicit cast: a NULL is bound as text (`Option::<String>::None`)
/// and PostgreSQL rejects a text expression — even a NULL — for a
/// float8/bigint column ("column ... is of type double precision but
/// expression is of type text"). The cast types the parameter
/// correctly for NULL and non-NULL alike. SQLite takes plain `$N`.
fn placeholder(n: usize, field_type: &FieldType) -> String {
    match backend() {
        DbKind::Sqlite => format!("${}", n),
        DbKind::Postgres => match field_type {
            FieldType::Number => format!("${}::double precision", n),
            FieldType::Integer | FieldType::Boolean => format!("${}::bigint", n),
            _ => format!("${}", n),
        },
    }
}

/// A field's declared type, looked up by name in the entity's
/// field list (used to type placeholders — see `placeholder`).
fn field_type_of<'a>(defs: &'a [FieldDef], name: &str) -> Option<&'a FieldType> {
    defs.iter()
        .find(|f| f.name == name)
        .map(|f| &f.field_type)
}

/// Bind one typed value to a query (dynamic number of parameters).
fn bind_value<'q>(
    query: sqlx::query::Query<'q, sqlx::any::Any, sqlx::any::AnyArguments<'q>>,
    value: &'q DynValue,
) -> sqlx::query::Query<'q, sqlx::any::Any, sqlx::any::AnyArguments<'q>> {
    match value {
        DynValue::Text(s) => query.bind(s),
        // Step 9.1: a Decimal is bound as its exact decimal text
        // on SQLite. A REAL column's affinity converts "1200.5"
        // back to the float 1200.5 on storage; the exact value
        // lives in the Decimal the caller computed with — never in
        // a float sum. (On PostgreSQL see `bind_decimal`: a text
        // parameter is rejected for a float8 column.)
        DynValue::Dec(n) => bind_decimal(query, *n),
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
    E: sqlx::Executor<'e, Database = sqlx::any::Any>,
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
    let placeholders = (1..=columns.len())
        .map(|i| {
            // Position 1 is the id (TEXT); the field values follow
            // in `fields` order; document date/posted are last.
            if i > 1 && i <= fields.len() + 1 {
                match field_type_of(&entity.fields, &fields[i - 2].0) {
                    Some(ty) => placeholder(i, ty),
                    None => format!("${}", i),
                }
            } else {
                format!("${}", i)
            }
        })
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
    E: sqlx::Executor<'e, Database = sqlx::any::Any>,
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
    let placeholders = (1..=columns.len())
        .map(|i| {
            // Positions 1-3 are id / parent_id / line_no; the line
            // field values follow in `fields` order.
            if i > 3 {
                match field_type_of(&doc.lines, &fields[i - 4].0) {
                    Some(ty) => placeholder(i, ty),
                    None => format!("${}", i),
                }
            } else {
                format!("${}", i)
            }
        })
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
    E: sqlx::Executor<'e, Database = sqlx::any::Any>,
{
    let sql = format!(
        "SELECT COALESCE(MAX(line_no), -1) + 1 FROM {} WHERE parent_id = $1",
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
///
/// Step 9.1: the summing happens in Rust with Decimal, not with SQL
/// SUM — a float sum of 0.1 + 0.2 is 0.30000000000000004, a Decimal
/// sum is 0.3. Step 9.2: `as_of` (an RFC3339 timestamp) limits the
/// rows to movements dated at or before it — the balance as of that
/// moment in history. None = the current balance.
pub async fn stock_report(
    pool: &AnyPool,
    schema: &Schema,
    as_of: Option<&str>,
) -> Result<Vec<JsonValue>, ApiError> {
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
    let mut sql = format!(
        "SELECT r.{item} AS product, {item_name} AS product_name, \
         r.{wh} AS warehouse, {wh_name} AS warehouse_name, \
         r.{res} AS qty \
         FROM {table} r {item_join}{wh_join}",
        item = reg.item_dim,
        wh = reg.warehouse_dim,
        res = reg.resource,
        table = reg.table(),
    );
    if as_of.is_some() {
        // datetime() parses every ISO8601 spelling (Z, +00:00, a
        // plain date) into one canonical form, so the comparison is
        // chronological, not lexicographic — stored dates mix forms.
        sql.push_str(&format!(
            " WHERE {} <= {}",
            datetime_expr("r.date"),
            datetime_param(1)
        ));
    }
    let mut query = sqlx::query(&sql);
    if let Some(as_of) = as_of {
        query = query.bind(as_of);
    }
    let rows = query.fetch_all(pool).await?;
    // Sum per (product, warehouse) in Decimal.
    let mut totals: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    let mut names: BTreeMap<(String, String), (Option<String>, Option<String>)> =
        BTreeMap::new();
    for row in rows {
        let j = row_to_json(&row);
        let product = j
            .get("product")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let warehouse = j
            .get("warehouse")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let qty = j.get("qty").and_then(json_to_decimal).unwrap_or(Decimal::ZERO);
        let key = (product, warehouse);
        *totals.entry(key.clone()).or_default() += qty;
        names.entry(key).or_insert_with(|| {
            (
                j.get("product_name").and_then(|v| v.as_str()).map(|s| s.to_string()),
                j.get("warehouse_name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
            )
        });
    }
    let mut out: Vec<(String, String, JsonValue)> = vec![];
    for ((product, warehouse), balance) in totals {
        if balance.is_zero() {
            continue;
        }
        let (product_name, warehouse_name) = names
            .get(&(product.clone(), warehouse.clone()))
            .cloned()
            .unwrap_or((None, None));
        out.push((
            warehouse_name.clone().unwrap_or_default(),
            product_name.clone().unwrap_or_default(),
            json!({
                "product": product,
                "product_name": product_name,
                "warehouse": warehouse,
                "warehouse_name": warehouse_name,
                "balance": decimal_json(balance),
            }),
        ));
    }
    out.sort_by(|a, b| (a.0.clone(), a.1.clone()).cmp(&(b.0.clone(), b.1.clone())));
    Ok(out.into_iter().map(|(_, _, v)| v).collect())
}

/// Insert one row into the accounting (general ledger) register
/// (step 8.2): one side of a double entry — a debit row or a credit
/// row. The caller writes both sides (see `post_entry` in posting.rs)
/// inside the same posting transaction. The register's shape (an
/// `account` dimension, `debit`/`credit` resources, a `memo` column)
/// is guaranteed by schema validation.
///
/// Step 9.3: the row is hash-chained (prev_hash / row_hash), like the
/// audit log — a tampered ledger row is detectable.
pub async fn insert_ledger_row(
    tx: &mut Tx<'_>,
    register: &crate::metadata::RegisterDef,
    account: &str,
    debit: Decimal,
    credit: Decimal,
    memo: &str,
    document: (&str, &str),
    date: &str,
) -> Result<(), ApiError> {
    let table = format!("register_{}", register.name);
    let prev_hash = last_chain_hash(&mut **tx, &table).await?;
    // The hash uses the NORMALIZED decimal text ("1.0" -> "1"): the
    // value is stored as a REAL and reads back scale-free, so the
    // insert-time string and the verify-time string must agree.
    let row_hash = chain_hash(
        &prev_hash,
        &[
            document.1,
            document.0,
            date,
            memo,
            account,
            &debit.normalize().to_string(),
            &credit.normalize().to_string(),
        ],
    );
    let sql = format!(
        "INSERT INTO register_{} \
         (id, document_id, document_type, date, memo, account, debit, credit, prev_hash, row_hash) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        register.name
    );
    let mut query = sqlx::query(&sql)
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(document.1)
    .bind(document.0)
    .bind(date)
    .bind(memo)
    .bind(account);
    query = bind_decimal(query, debit);
    query = bind_decimal(query, credit);
    query
    .bind(prev_hash)
    .bind(row_hash)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// A JSON value as the canonical decimal text the ledger chain hashes:
/// "1.0" -> "1", "0.30" -> "0.3"; a numeric string is parsed first.
/// The insert-time hash (`insert_ledger_row`), the unpost-time re-chain
/// (`rechain_ledger`) and `verify-integrity` all go through this one
/// function, so the three always agree.
pub fn canonical_number(value: &JsonValue) -> String {
    let text = match value {
        JsonValue::Number(n) => n.to_string(),
        JsonValue::String(s) => s.clone(),
        other => return other.to_string(),
    };
    Decimal::from_str(&text)
        .map(|d| d.normalize().to_string())
        .unwrap_or(text)
}

/// Re-chain an accounting register after rows were legitimately removed
/// (unposting a document). The chain is a linked list over insertion
/// order: deleting a row from the middle would leave every later row
/// pointing at a hash that no longer exists, and `verify-integrity`
/// would report a false tamper alarm. This walks the remaining rows in
/// insertion order and rewrites `prev_hash` / `row_hash` from
/// "GENESIS"; rows whose hashes are already right are left untouched
/// (an unpost of the newest document writes nothing). Runs inside the
/// unpost transaction, so the ledger is never observed with a gap.
pub async fn rechain_ledger(tx: &mut Tx<'_>, table: &str) -> Result<(), ApiError> {
    let rows = sqlx::query(&format!(
        "SELECT id, document_id, document_type, date, memo, account, debit, credit, \
         prev_hash, row_hash FROM {} ORDER BY {}",
        table,
        rowid_expr("ASC")
    ))
    .fetch_all(&mut **tx)
    .await?;
    let mut prev = "GENESIS".to_string();
    for row in rows {
        let j = row_to_json(&row);
        let id = j.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let document_id = j.get("document_id").and_then(|v| v.as_str()).unwrap_or("");
        let document_type = j
            .get("document_type")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let date = j.get("date").and_then(|v| v.as_str()).unwrap_or("");
        let memo = j.get("memo").and_then(|v| v.as_str()).unwrap_or("");
        let account = j.get("account").and_then(|v| v.as_str()).unwrap_or("");
        let debit = j.get("debit").map(canonical_number).unwrap_or_default();
        let credit = j.get("credit").map(canonical_number).unwrap_or_default();
        let row_hash = chain_hash(
            &prev,
            &[
                document_id,
                document_type,
                date,
                memo,
                account,
                debit.as_str(),
                credit.as_str(),
            ],
        );
        let stored_prev = j.get("prev_hash").and_then(|v| v.as_str()).unwrap_or("");
        let stored_hash = j.get("row_hash").and_then(|v| v.as_str()).unwrap_or("");
        if stored_prev != prev || stored_hash != row_hash {
            sqlx::query(&format!(
                "UPDATE {} SET prev_hash = $1, row_hash = $2 WHERE id = $3",
                table
            ))
            .bind(&prev)
            .bind(&row_hash)
            .bind(&id)
            .execute(&mut **tx)
            .await?;
        }
        prev = row_hash;
    }
    Ok(())
}

/// Trial balance (step 8.2): per account, total debit, total credit
/// and balance (debit - credit), plus totals. Accounts with no
/// entries appear with zeros. The balances always sum to zero —
/// every `post_entry` writes equal debit and credit.
///
/// Step 9.1: the sums are computed in Rust with Decimal (SQL SUM is
/// float arithmetic). Step 9.2: `as_of` limits the rows to entries
/// dated at or before the timestamp — the trial balance as of then.
pub async fn trial_balance(
    pool: &AnyPool,
    schema: &Schema,
    as_of: Option<&str>,
) -> Result<JsonValue, ApiError> {
    let reg = crate::metadata::accounting_register(schema)
        .ok_or_else(|| ApiError::internal("no accounting register in schema"))?;
    let mut sql = format!(
        "SELECT account, debit, credit FROM register_{}",
        reg.name
    );
    if as_of.is_some() {
        // datetime() parses every ISO8601 spelling (Z, +00:00, a
        // plain date) into one canonical form — see stock_report.
        sql.push_str(&format!(
            " WHERE {} <= {}",
            datetime_expr("date"),
            datetime_param(1)
        ));
    }
    let mut query = sqlx::query(&sql);
    if let Some(as_of) = as_of {
        query = query.bind(as_of);
    }
    let rows = query.fetch_all(pool).await?;
    let mut by_account: std::collections::HashMap<String, (Decimal, Decimal)> =
        std::collections::HashMap::new();
    for row in rows {
        let j = row_to_json(&row);
        let account = j
            .get("account")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let debit = j.get("debit").and_then(json_to_decimal).unwrap_or(Decimal::ZERO);
        let credit = j
            .get("credit")
            .and_then(json_to_decimal)
            .unwrap_or(Decimal::ZERO);
        let entry = by_account.entry(account).or_default();
        entry.0 += debit;
        entry.1 += credit;
    }
    let mut accounts = vec![];
    let mut total_debit = Decimal::ZERO;
    let mut total_credit = Decimal::ZERO;
    for account in &schema.chart_of_accounts {
        let (debit, credit) = by_account
            .get(&account.code)
            .copied()
            .unwrap_or((Decimal::ZERO, Decimal::ZERO));
        total_debit += debit;
        total_credit += credit;
        accounts.push(json!({
            "account": account.code,
            "name": account.name,
            "debit": decimal_json(debit),
            "credit": decimal_json(credit),
            "balance": decimal_json(debit - credit),
        }));
    }
    Ok(json!({
        "accounts": accounts,
        "total_debit": decimal_json(total_debit),
        "total_credit": decimal_json(total_credit),
        "total_balance": decimal_json(total_debit - total_credit),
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
    E: sqlx::Executor<'e, Database = sqlx::any::Any>,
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
    let placeholders = (1..=columns.len())
        .map(|i| {
            // Positions 1-4 are id / document_id / document_type /
            // date; the field values follow in `fields` order.
            if i > 4 {
                match field_type_of(&entity.fields, &fields[i - 5].0) {
                    Some(ty) => placeholder(i, ty),
                    None => format!("${}", i),
                }
            } else {
                format!("${}", i)
            }
        })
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
    pool: &AnyPool,
    register: &crate::metadata::RegisterDef,
    filters: &std::collections::HashMap<String, String>,
) -> Result<Option<JsonValue>, ApiError> {
    let table = format!("register_{}", register.name);
    let mut cols: Vec<String> = vec!["id".to_string()];
    cols.extend(register.dimensions.iter().map(|f| f.name.clone()));
    cols.extend(register.resources.iter().map(|f| f.name.clone()));
    cols.push("document_type".to_string());
    cols.push("document_id".to_string());
    cols.push("date".to_string());
    if register.register_type == crate::metadata::RegisterType::Accounting {
        cols.push("memo".to_string());
        cols.push("prev_hash".to_string());
        cols.push("row_hash".to_string());
    }
    let mut sql = format!("SELECT {} FROM {}", select_list(&cols), table);
    let mut clauses: Vec<String> = vec![];
    let mut values: Vec<String> = vec![];
    for dim in &register.dimensions {
        if let Some(v) = filters.get(&dim.name) {
            clauses.push(format!(
                "{} = {}",
                dim.name,
                placeholder(clauses.len() + 1, &dim.field_type)
            ));
            values.push(v.clone());
        }
    }
    if !clauses.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&clauses.join(" AND "));
    }
    // Sort by the instant, not the raw text: mixed timezone offsets
    // ("+05:00" vs "Z") order wrongly as strings.
    sql.push_str(&format!(
        " ORDER BY {} DESC, {} LIMIT 1",
        datetime_expr("date"),
        rowid_expr("DESC")
    ));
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
    E: sqlx::Executor<'e, Database = sqlx::any::Any>,
{
    let mut cols: Vec<String> = vec!["id".to_string()];
    cols.extend(register.dimensions.iter().map(|f| f.name.clone()));
    cols.extend(register.resources.iter().map(|f| f.name.clone()));
    cols.push("document_type".to_string());
    cols.push("document_id".to_string());
    cols.push("date".to_string());
    if register.register_type == crate::metadata::RegisterType::Accounting {
        cols.push("memo".to_string());
        cols.push("prev_hash".to_string());
        cols.push("row_hash".to_string());
    }
    let rows = sqlx::query(&format!(
        "SELECT {} FROM register_{} ORDER BY {} DESC, {}",
        select_list(&cols),
        register.name,
        datetime_expr("date"),
        rowid_expr("DESC")
    ))
    .fetch_all(executor)
    .await?;
    Ok(rows.iter().map(row_to_json).collect())
}

/// A declarative report (step 9.4): generate the SQL from the
/// report definition and run it. Every identifier in the query comes
/// from the schema (validated at startup: the source resolves, every
/// group_by column and metric field exists, every agg is one of
/// sum/avg/count/min/max) — no user input ever reaches the SQL, so
/// there is nothing to inject through. The result is
/// { report, columns: [group_by..., m_0...], rows: [...] }.
pub async fn custom_report(
    pool: &AnyPool,
    schema: &Schema,
    report: &crate::metadata::ReportDef,
) -> Result<JsonValue, ApiError> {
    let (table, _fields) = crate::metadata::report_source_fields(schema, &report.source)
        .ok_or_else(|| {
            ApiError::internal(format!("report '{}': unknown source", report.name))
        })?;
    let mut select: Vec<String> = vec![];
    for col in &report.group_by {
        select.push(format!("\"{}\"", col));
    }
    let mut columns: Vec<JsonValue> = report.group_by.iter().map(|c| json!(c)).collect();
    for (i, metric) in report.metrics.iter().enumerate() {
        let alias = format!("m_{}", i);
        let expr = if metric.field == "*" {
            format!("{}(*) AS \"{}\"", metric.agg.sql_fn(), alias)
        } else {
            format!(
                "{}(\"{}\") AS \"{}\"",
                metric.agg.sql_fn(),
                metric.field,
                alias
            )
        };
        select.push(expr);
        columns.push(json!(alias));
    }
    let mut sql = format!("SELECT {} FROM \"{}\"", select.join(", "), table);
    if !report.group_by.is_empty() {
        let groups = report
            .group_by
            .iter()
            .map(|c| format!("\"{}\"", c))
            .collect::<Vec<_>>()
            .join(", ");
        sql.push_str(&format!(" GROUP BY {} ORDER BY {}", groups, groups));
    }
    let rows = sqlx::query(&sql).fetch_all(pool).await?;
    Ok(json!({
        "report": report.name,
        "columns": columns,
        "rows": rows.iter().map(row_to_json).collect::<Vec<_>>(),
    }))
}

pub type Tx<'c> = Transaction<'c, sqlx::any::Any>;
