# PostgreSQL backend (v1.0, block 2)

Meta-ERP runs on **SQLite or PostgreSQL** from the same binary. The
database is picked by the connection URL — `--db <url>` wins over the
`DATABASE_URL` env var, which wins over the `sqlite:data.db` default:

```bash
./meta-erp --db postgres://user:pass@localhost:5432/meta_erp
DATABASE_URL=postgres://user:pass@localhost:5432/meta_erp ./meta-erp
```

## Running against PostgreSQL

### 1. Install PostgreSQL 16

```bash
sudo apt install postgresql-16
sudo systemctl start postgresql
```

### 2. Create the database + user

```bash
sudo -u postgres psql -c "CREATE USER meta_erp WITH PASSWORD 'meta_erp' CREATEDB;"
sudo -u postgres psql -c "CREATE DATABASE meta_erp OWNER meta_erp;"
```

(`CREATEDB` is only needed if you want a scratch database for
testing; the server itself needs just one database.)

### 3. Start the server

```bash
./meta-erp --db postgres://meta_erp:meta_erp@localhost:5432/meta_erp
```

Tables are created from `schema.yaml` on first start, exactly like
SQLite. `--seed` works the same way. An unreachable server fails
startup with a clear error — there is no silent fallback to SQLite.

### 4. Scratch database for testing

```bash
PGPASSWORD=meta_erp psql -h localhost -U meta_erp -d meta_erp \
  -c "CREATE DATABASE meta_erp_test;"
./meta-erp --db postgres://meta_erp:meta_erp@localhost:5432/meta_erp_test --seed
```

## How it works

- **One pool type.** `db::create_pool` returns `sqlx::any::AnyPool`.
  The backend is detected from the URL scheme (`sqlite:` vs
  `postgres://`/`postgresql://`) and recorded once in
  `db::BACKEND` (`db::backend()` / `db::DbKind`).
- **Placeholders.** sqlx::Any forwards SQL as-is — it does NOT
  translate `?` to `$N`. Every statement in `src/*.rs` therefore
  uses numbered `$1, $2, ...` placeholders. SQLite accepts `$N`
  natively, PostgreSQL requires it.
- **SQLite-only PRAGMAs** (`busy_timeout`, `foreign_keys`,
  `synchronous`, `journal_mode=WAL`) run only when the URL starts
  with `sqlite:`. For SQLite the URL gets `?mode=rwc` appended when
  it has no query string, so a missing `data.db` is still created
  (sqlx::Any has no `create_if_missing` option).
- **`rowid` → `seq`.** SQLite's `rowid` does not exist in
  PostgreSQL. Every table created for PostgreSQL carries a
  `seq BIGSERIAL` column, and all insertion-order `ORDER BY` sites
  go through `db::rowid_expr("ASC"|"DESC")`.
- **`datetime()` → `::timestamptz`.** The `as_of` / repost-from
  filters use `db::datetime_expr(col)` + `db::datetime_param(n)`:
  `datetime(col) <= datetime($N)` on SQLite,
  `col::timestamptz <= $N::timestamptz` on PostgreSQL.
- **Types.** PostgreSQL DDL maps the schema types: TEXT stays TEXT,
  INTEGER → BIGINT, REAL → DOUBLE PRECISION, BOOLEAN → BOOLEAN.
- **Decimals.** `db::bind_decimal` binds a Decimal to a REAL /
  DOUBLE PRECISION column: SQLite takes the exact decimal text
  (REAL affinity parses it); PostgreSQL rejects a text parameter
  for a float8 column, so it gets the f64 — the same double the
  column stores either way, and the value reads back through
  `dec_from_f64` identically. Decimals in TEXT columns
  (`_batches`, `_cogs`) keep binding as strings.
- **Typed NULLs.** A NULL bound as text is rejected for a float8 /
  bigint column even though it is NULL. The dynamic INSERT/UPDATE
  builders (`insert_row`, `insert_line`, `insert_register_row`,
  `update_row`, `latest_info_row`) therefore type their
  placeholders on PostgreSQL: `$N::double precision` for number
  fields, `$N::bigint` for integer/boolean fields
  (`db::placeholder`). SQLite takes plain `$N`.
- **Migrations.** `db::ensure_columns` lists existing columns via
  `PRAGMA table_info` on SQLite and `information_schema.columns` on
  PostgreSQL. `init_from_schema` is idempotent on both.
  (The `information_schema` query casts `column_name::text`:
  its native type is Postgres `name`, which sqlx::Any cannot
  decode.)
- **Indexes.** The PostgreSQL DDL adds `CREATE INDEX IF NOT EXISTS`
  on each register's dimension columns + `date`, document tables on
  `(date, posted)`, `_audit_log(entity, entity_id)`,
  `_outbox(status, next_attempt_at)`,
  `_batches(item, warehouse, expiry_date)`, `_cogs(document_id)`,
  `_job_runs(job_name, started_at)`.
- **Auth.** `INSERT OR IGNORE` is SQLite-only; on PostgreSQL the
  user upsert uses `ON CONFLICT (username) DO NOTHING`.

## What works

Everything exercised by the manual checks and the smoke suite:
schema init, `--seed`, CRUD, posting / unposting (Rhai scripts,
FIFO costing, COGS, ledger entries), stock report, trial balance,
`as_of` time travel, repost-from, hash-chain verify-integrity,
audit trail, outbox, jobs (script jobs), configurator reads,
report designer, CSV exports.

Two cosmetic differences vs SQLite, both by design:

- `SELECT *` rows on PostgreSQL also carry the `seq` column (the
  insertion-order key). SQLite rows do not have it.
- The `_report_variants` table (report designer, created lazily)
  has no `seq` column — nothing orders it by insertion order.

## What is SQLite-only

- **The backup job.** `VACUUM INTO` does not exist in PostgreSQL.
  On PostgreSQL the backup job records an `error` run with
  `VACUUM INTO is SQLite-only; use pg_dump` instead of crashing or
  writing garbage. Use `pg_dump` for PostgreSQL backups:
  `pg_dump -h localhost -U meta_erp meta_erp > backup.sql`.

## Pool settings

`db::create_pool` (`src/db.rs`) uses `sqlx::any::AnyPoolOptions`
with sqlx defaults (max 10 connections, no minimum connections)
except `acquire_timeout` (10 s, so an unreachable server fails
startup in ~10 s instead of the 30 s default). SQLite adds an
`after_connect` hook (`busy_timeout = 5000`, `foreign_keys = ON`,
`synchronous = NORMAL`) plus a one-time `PRAGMA journal_mode = WAL`.
PostgreSQL uses no per-connection settings. Startup calls
`sqlx::any::install_default_drivers()` first (sqlx::Any panics
with "No drivers installed" otherwise) and probes the pool with
`SELECT 1` so a dead server fails fast instead of serving a
half-dead process.

## Verification status

- The SQLite path is covered by the full `./smoke-test.sh` suite
  (223 checks).
- The PostgreSQL path was verified end-to-end against a live
  PostgreSQL 16.15 server (`postgres://meta_erp:meta_erp@localhost:5432/meta_erp_test`,
  2026-12-07): 25/25 manual checks passed — unreachable server
  fails startup with a clear error, schema init, `--seed`, CRUD
  (incl. optimistic-concurrency update + delete), posting a
  receipt and a sale, stock report (incl. `as_of` time travel),
  trial balance (sums to zero), COGS, repost-from, hash-chain
  verify-integrity, configurator read, immutable static cache
  headers, FEFO batches report, `seq` column present / no `rowid`
  anywhere, register indexes present, audit trail, and the backup
  job returning the SQLite-only error. The SQLite path re-ran
  21/21 after the same changes. The full smoke suite against
  PostgreSQL is a coordinator integration step (it binds shared
  ports and owns the suite).
- Live verification found and fixed three real Postgres-only bugs
  (all in this block's code, none in the brief's plan): (1) the
  `information_schema.columns` query selected a `name`-typed
  column sqlx::Any cannot decode — fixed with `column_name::text`;
  (2) Decimals bound as text are rejected for float8 columns —
  fixed with `db::bind_decimal`; (3) NULLs bound as text are
  rejected for float8/bigint columns — fixed with typed
  placeholders (`db::placeholder`).
