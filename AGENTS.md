# AGENTS.md — instructions for AI agents working in this repo

Meta-ERP is a metadata-driven ERP engine (the 1C:Enterprise business
architecture — Catalog → Document → Register) rebuilt in Rust as a **single
binary with no system dependencies**. Read this file before changing
anything; the rules below are the difference between a change that works
first try and one that compiles but corrupts stock.

## Run, build, test

```bash
cargo run                          # web UI on http://localhost:3000 (schema.yaml + sqlite:data.db)
cargo run examples/retail-shop/schema.yaml   # run a different config (scripts live next to the schema)
./meta-erp --mcp                   # MCP server over stdio (JSON-RPC 2.0) for AI clients
./smoke-test.sh                    # full end-to-end suite (312 checks) — MUST pass after every change
cargo build --release              # release binary (~10.3 MB)
```

`DATABASE_URL=sqlite:other.db` overrides the database file.

## Architecture (one file per concern)

| File | Owns |
|---|---|
| `schema.yaml` | The whole business model: catalogs, documents, registers. Tables are created from it. |
| `src/metadata.rs` | Schema structs, `resolve_entity` (case-insensitive), `stock_register`, costing + reports |
| `src/db.rs` | Pool (+ PRAGMAs, step 8.1), `init_from_schema` (+ migrations), generic CRUD, `row_to_json`, `stock_report`, `trial_balance`, `audit_log`, `decimal_json`, `chain_hash`, `custom_report` — dual DB since v1.0 block 2 (`sqlx::Any`, `DbKind`, `rowid_expr`, `bind_decimal`, `placeholder`) |
| `src/import_1c.rs` | 1C exchange import (v1.0, block 2): `POST /api/import/1c`, XML/CSV |
| `src/uz_tax.rs` | Uzbekistan tax helpers (v1.0, block 3): exact Decimal QQS 12%, MXIK/STIR/PINFL/MFO + marking-code validation |
| `src/esf.rs` | ESF documents (v1.0, block 3): Faktura.uz JSON + soliq.uz XML + unsigned E-imzo block |
| `src/uz_payments.rs` | Uzbekistan payment webhooks (v1.0, block 3): Click (MD5), Payme (JSON-RPC 2.0), Uzum (HMAC-SHA256), `_payments` ledger, Bank-Client export |
| `src/bank_client.rs` | Bank-Client 1C-format export + import parser (v1.0, block 3) |
| `src/i18n.rs` + `locales/*.json` | i18n (v1.0, block 3): 45 keys × 4 languages (uz-latn, uz-cyrl, ru, en), `lang` cookie |
| `src/payroll.rs` | Payroll math (v1.0, block 3): pure Decimal salary/vacation, PIT 12% + INPS 0.1% + social tax 12% |
| `src/receipt.rs` | Offline POS receipt (v1.0, block 3): 40-column `receipt_text` + `find_by_barcode` |
| `src/approval.rs` | AI Approval Queue (v1.0, block 3): propose / queue / approve / reject |
| `src/anomaly.rs` | Anomaly detector (v1.0, block 3): `GET /api/system/anomalies` |
| `examples/uz-enterprise/` | Uzbekistan example config (v1.0, block 3): BHMS chart, QQS 12%, MXIK/IKPU |
| `configs/` | Six ready config packs (v1.0, block 3): trade-warehouse, accounting, payroll, crm, production, pos-offline |
| `docs/approval-anomalies.md` | Approval queue + anomaly detector design (v1.0, block 3) |
| `src/openapi.rs` | OpenAPI 3.0.3 from the live schema (v1.0, block 4): `GET /api/openapi.json` + offline interactive `GET /api/docs` |
| `sdk/` | SDK clients (v1.0, block 4): `python/` (urllib, zero-dep), `typescript/` (fetch, typed), `dart/` (`dart:io`, zero-dep) — see `docs/sdk.md` |
| `docs/sdk.md` | SDK overview (v1.0, block 4) |
| `docs/plugin-manifest.md` | Plugin manifest standard (v1.0, block 4) |
| `examples/plugin-hello/` | Example plugin with manifest + real `hello.wasm` (v1.0, block 4) |
| `mobile_flutter/` | Flutter mobile app (v1.0, block 4): `com.metaerp.app` — Director / Warehouse / Sales Agent / Settings |
| `src/security.rs` | Enterprise security helpers (v1.0, block 2): RLS `apply_row_filter`, FLS `strip_hidden_fields` / `hidden_fields_for`, TOTP primitives |
| `src/metrics.rs` | Observability (v1.0, block 2): `GET /health` + Prometheus `GET /metrics` |
| `tests/property_tests.rs` | proptest property tests (v1.0, block 2): FIFO exactness + Decimal invariants |
| `benches/bench-1m.sh` + `benches/bench-1m.py` | The 1M-row benchmark runner (v1.0, block 2); results in `BENCHMARKS.md` |
| `docs/POSTGRES.md` | How to run against PostgreSQL (v1.0, block 2) |
| `CONTRIBUTING.md` | Contributor guide (v1.0, block 2) |
| `src/api.rs` | REST handlers (`ApiState` carries schema + pool + scripts dir + plugins) |
| `src/ui.rs` | HTMX fragments (menu, tables, forms, dashboard) |
| `src/posting.rs` | Post/unpost: Rhai script + movements + transaction + safety nets + FIFO + plugins |
| `src/fifo.rs` | FIFO costing (step 9.1): batches, consumption, COGS/profit |
| `src/system.rs` | System endpoints (step 9.2–9.3): `parse_as_of`, `repost_from`, `verify_integrity` |
| `src/plugins.rs` | WASM plugin runtime (step 9.5): wasmi, fuel-limited, `PluginSet::run_all` |
| `src/configurator.rs` | Visual Configurator (v1.0, block 1): schema mutations + hot-reload, YAML editor |
| `src/based_on.rs` | Create Based On (v1.0, block 1) + the WMS batches report |
| `src/report_designer.rs` | Report Designer (v1.0, block 1): filters, pivot, chart, drill-down, saved variants |
| `src/mcp.rs` | MCP server over stdio (5 tools) — `--mcp-token` / `--mcp-readonly` since v1.0 block 2 |
| `src/auth.rs` | RBAC (7.3): roles, users, Argon2, `/login`, Bearer tokens, middleware — forced password change + TOTP 2FA + RLS/FLS since v1.0 block 2 |
| `src/jobs.rs` | Scheduled jobs (7.4): backup + Rhai script jobs, `_job_runs` |
| `src/outbox.rs` | Webhook outbox (8.4): `emit_event` queue, delivery worker, retries |
| `src/values.rs` | `DynValue` (`Dec` since 9.1), `coerce_json`/`coerce_str`/`coerce_fields`, `validate_enum_fields`, `dec_from_f64` |
| `scripts/*.rhai` | Posting logic, one file per document |
| `static/index.html` | App shell (v0.5.0): sidebar layout, theme toggle, Ctrl+K palette — NO CDN, local assets only |
| `static/app.css` | The design system (v0.5.0): light/dark tokens, tables, sidebar, palette, print |
| `static/vendor/` | Vendored offline JS/CSS: `htmx.min.js` 1.9.12, `uplot.min.js` + `uplot.min.css` 1.6.32 |
| `docs/dashboard-light.png`, `docs/dashboard-dark.png` | Real screenshots (`./meta-erp --seed` + headless Chrome) for the README hero |
| `plugins-src/` | Example WASM plugin sources (Rust cdylib); compiled files in `examples/wasm-plugin/` |

## The rules that matter

### 1. Schema is the source of truth — never hard-code entities

No per-entity handlers. A new catalog/document/register is added **only**
in `schema.yaml` (+ a Rhai script for documents). The API, UI and MCP pick
it up automatically. Field types: `string, number, integer, boolean, date,
reference` (`ref: <catalog>`), `uuid`, `enum` (`enum: <name>`, see §6) →
SQLite TEXT/REAL/INTEGER. `load_schema` validates the schema at startup
(every enum field must name a defined, non-empty enum) — a bad schema
fails fast, not on the first bad write.

### 2. The stock register contract

A stock register has **two dimensions** (item + `warehouse`) and **one
resource** (`quantity`). The item dimension can be named `product`, `part`,
... — `metadata::stock_register` finds it (prefers a register with a
`warehouse` dimension). Posting scripts use this contract:

- `doc` — the document map: header fields + `lines` **and** `items`
  (both are the same tabular section; scripts use `doc.items`).
- `stock` — a map `"item-id|warehouse-id" -> balance` (only for the pairs
  this document uses; missing pairs read as `0.0`).
- The script returns movements `#{ product, warehouse, quantity }` —
  `product` means **the item-dimension value** (a product id, a part id…).
- `sales_invoice.rhai` throws `"Omborda tovar yetarli emas: …"` when stock
  is short — the throw rolls the whole transaction back.
- Rust double-checks negative movements against the same balances, so
  stock can never go below zero even if a script forgets the check.

### 3. Posting is one transaction; unposting is its mirror

`post_document`: load header+lines → run script → safety-net check →
insert movements (with `document_type` + `document_id`) → write the
script's `write_info` rows (step 7.2) → `posted = 1`.
`unpost_document`: refuse if draft (400) → refuse if removing the
movements would drive any balance below zero (400) → DELETE the
document's movements **and its information-register rows** → `posted = 0`.
Both commit or roll back as one.

### 4. Lines tables

`{doc}_lines` has `parent_id` (FK → the document) + `line_no` + the line
fields. Never name the parent link `document_id` again (renamed in step
4.2; a migration renames it in old databases).

### 5. Gotchas (paid for with real debugging time)

- **Axum 0.8 routes use `{param}`, not `:param`** — `:param` panics at
  startup ("Path segments must not start with `:`").
- **Rhai `Engine`/`Scope` are `!Send`** — evaluate the script inside a
  block that ends before any `.await`, or the handler future is not `Send`.
- **Movement maps use the literal `product` key** — the engine reads
  `product` as the stock register's item-dimension value whatever the
  dimension is named (`part` in service-center, `item` in the
  production pack). A map keyed by the dimension name fails with
  "bad movement from script: missing product".
- **A schema may have no stock register** (Block 3: pure accounting /
  CRM / payroll packs) — posting a document that returns no movements
  works (ledger-only / record-only); a script that returns movements
  in such a schema fails with "document returns stock movements but
  the schema has no stock register".
  The same applies to `rhai::Map`/`Dynamic`: the `write_info`,
  `post_entry` and `emit_event` queues (which hold `rhai::Map`s /
  `Dynamic`s) are created *inside* the eval block and only plain JSON
  leaves it — an `Arc<Mutex<Vec<(String, rhai::Map)>>>` held
  in the async function itself makes the handler future `!Send`, even
  with an explicit `drop()` before the awaits.
- **`sqlx::Row::try_get` takes 2 generic args** — use type-annotated
  `let v: Option<f64> = row.try_get(i).ok().flatten();`, never a turbofish.
- **`row_to_json` must handle computed columns** (`SUM(...)` has no
  declared type): try REAL, then INTEGER, then TEXT.
- **Scripts live next to the schema file** (`{schema-dir}/scripts/`),
  not in a hard-coded `scripts/` — examples/ configs depend on this.
- **In `--mcp` mode stdout is pure JSON-RPC** — logs go to stderr, never
  print anything else to stdout.
- **Values are always bound as SQL parameters**, never interpolated.
- **A `Transaction` owned by the function uses `&mut *tx`** (one deref)
  for executor arguments; a `&mut Transaction` passed in as a parameter
  uses `&mut **tx` (two derefs). Mixing them up is a compile error
  ("type `SqliteConnection` cannot be dereferenced").
- **reqwest needs the `json` feature** for `.json(&payload)` — with
  `default-features = false` it is off, and the build fails with "no
  method named `json`".
- **Argon2's `OsRng` is unavailable** (rand_core `getrandom` feature not
  enabled) — salts are 16 random bytes from a v4 UUID.
- **`pkill -f` can match your own shell** — kill test servers by port
  (`fuser -k <port>/tcp`).
- **Never `SELECT *` a user table** — sqlx caches prepared statements
  per connection, keyed by the SQL text; after a configurator
  `ALTER TABLE ... ADD COLUMN` a cached `SELECT *` reuses the stale
  column metadata while the live statement returns one more column,
  and the SQLite driver panics (`SqliteRow::current`: index out of
  bounds) in a worker thread. `db::entity_columns` /
  `db::line_columns` build explicit column lists, so the SQL text
  changes when the schema does and the statement is freshly prepared.
  (Paid for on v1.0 block 2: the configurator enum smoke check
  failed with exactly this panic.) System tables (`_audit_log`,
  `_batches`, `_job_runs`, `_outbox`, `_cogs`) never change at
  runtime, so `SELECT *` there is safe.
- **`PPID` is a readonly bash variable** (the parent process ID) — never
  use it as a PID variable in a script; `PPID=$!` fails silently and a
  later `kill $PPID` SIGTERMs the script's parent (on CI: the runner
  step, exit 143). Use `PLUGIN_PID` / `SERVER_PID` instead. (Paid for
  on v0.4.0: CI went red after all 170 checks had passed.)
- **Decimal's serde is a JSON string** — a `Decimal` serialized with
  serde becomes `"0.1"`, not `0.1`. Every Decimal that leaves the
  engine goes through `db::decimal_json` (a JSON number built from
  the shortest string form). Values enter through
  `dec_from_f64` / `dec_from_json_number` (string form, never binary
  f64). Never let a raw Decimal reach `json!()` or a response.
- **Hash inputs must be scale-free** — `Decimal::to_string()` keeps
  the scale (`1.0` vs `1`), and SQLite REAL columns read back as
  `1`. Hash a decimal only via `.normalize()` on BOTH sides (insert
  and verify), or the chain breaks on its own rows.
- **`consume_fifo` / `batches_consumed` take `&mut Tx`** — they do
  sequential read-then-write per batch, so a generic executor
  (which borrows the transaction immutably for reads) does not work.
  `create_batch` and `record_cogs` take a generic executor.
- **`try_cast` returns `Option`, not `Result`** — a failed Rhai cast
  is `None`, not an `Err`; `let x: Decimal = v.try_cast()?` does not
  compile the way `try_cast::<Decimal>()?` looks like it should.
- **Rhai queues convert via `dynamic_to_json`** — `write_info`,
  `post_entry` and `emit_event` payloads are `rhai::Map`/`Dynamic`;
  convert them with the posting module's `dynamic_to_json`
  (Decimal → `decimal_json` number), not `rhai::serde::from_dynamic`
  (which turns Decimals into strings).

## Adding a new business module (e.g. Cash, Payroll, CRM)

1. Add catalogs/documents/registers to `schema.yaml` (follow the existing
   shape; see `examples/` for two complete configs).
2. Add `scripts/{new_doc}.rhai` for each new document — copy
   `scripts/sales_invoice.rhai` as the template (iterate `doc.items`,
   check `stock[key]`, throw in Uzbek on shortage, return movements).
3. Run `./smoke-test.sh` and add checks for the new module (create →
   post → balance → unpost → rollback on oversell).
4. If the module needs a new report, add it to `src/db.rs` (generic over
   the schema) and expose it in `src/api.rs` + `src/ui.rs` + `src/mcp.rs`.

## MCP tools (for AI clients)

`get_schema` (learn the model) → `list_records` (resolve names to IDs) →
`create_and_post_document` (create + post in one call) → `get_stock_balance`
→ `get_latest_record` (newest row of an information register).
Reference fields always take **IDs**, never names. See `src/mcp.rs` and
the smoke test's MCP section for the exact wire format.

## Auth + RBAC (v0.2.0, step 7.3)

Top-level `roles:` in `schema.yaml`, e.g. `admin` (entity `*`, actions
`*`) and `cashier` (`products` read; `sales_invoice` create + post).
**If `roles:` is absent, the server runs in open mode** (no auth) — this
is how the main schema and the retail-shop / service-center examples
stay backward compatible.

- **Users** live in the `_users` table (id, username UNIQUE,
  password_hash, role). At startup `ensure_default_users` creates
  **admin/admin and cashier/cashier** — only for roles the schema
  actually defines. Passwords are Argon2 hashes, never plaintext.
  **Change the default passwords after the first login.**
- **Login:** `GET /login` (Tailwind form) + `POST /login` (302 `/` with
  a `Set-Cookie: session=<token>; HttpOnly; Path=/; SameSite=Lax`);
  `POST /api/login` JSON → `{token, username, role}`. Wrong credentials
  → 401. `POST /logout` drops the session.
- **Auth:** `Authorization: Bearer <token>` (API) or the `session`
  cookie (browser). Tokens are UUIDs in an in-memory map — they do not
  survive a restart.
- **Enforcement** is a single Axum middleware (`auth_middleware`) that
  maps every route to an (entity, action) pair — read / create / post /
  unpost / run — and returns **403** when the role lacks it. Public
  paths: `/health`, `/login`, `/api/login`, `/logout`. Unauthenticated
  browser traffic to `/` is 302'd to `/login`; `/api/*` gets 401 JSON;
  `/ui/*` gets 401 HTML. The UI menu hides links the user cannot read,
  so a cashier sees only the entities they may open.
- **MCP mode has no auth** — it is a trusted local stdio channel.
  Never expose it over a network socket.
- **Example:** `examples/rbac-shop/` — the main shop schema with roles
  + jobs enabled, plus a ready `scripts/low_stock_check.rhai`.

## Scheduled jobs (v0.2.0, step 7.4)

Top-level `jobs:` in `schema.yaml`. Each job has `name`, `type`
(`backup` | `script`), `script:` (for script jobs — a path relative to
the schema directory) and `interval_seconds` (default 3600, must be > 0).
`spawn_jobs` starts one tokio task per job; each task sleeps the
interval FIRST, then runs and loops.

- **Backup jobs** run `VACUUM INTO 'backups/<db-file-stem>-YYYYMMDD-HHMMSS.db'`
  (UTC timestamp; a collision gets a `-2`/`-3` suffix). VACUUM INTO is
  a safe online copy — no server stop needed. `backups/` is gitignored.
  The path is relative to the process's working directory, and the DB
  file stem comes from `DATABASE_URL`.
- **Script jobs** run a read-only Rhai script in a fresh engine with
  inputs `stock` (`"item|warehouse" -> balance`), `totals` (item id ->
  total across warehouses, catalog items with no movements included as
  `0.0`), `items` (`[{id, name}]` of the stock register's item catalog),
  plus `log(msg)` (collected into the run output) and `get_latest`
  (the same function posting scripts use). They cannot write anything.
  See `scripts/low_stock_check.rhai` (threshold 5).
- **Every run is recorded in `_job_runs`** (id, job_name, started_at,
  finished_at, status `ok`/`error`, output). A failing job is recorded,
  never crashes the scheduler.
- **API + UI:** `GET /api/jobs` (list with each job's latest run),
  `POST /api/jobs/<name>/run` (run now; 200 with `{job, status, output,
  run}`, 404 for an unknown job). Both need the `jobs` read / run
  permission. UI: "Scheduled jobs" page (`GET /ui/jobs`) with a table,
  "Run now" buttons and a run-history list (newest 20).
- **In open mode the jobs API/UI are open too** (any visitor can run a
  backup) — enable `roles:` if that matters.

## Enums + information registers (v0.2.0, step 7.1–7.2)

### 6. Enums

Top-level `enums:` in `schema.yaml`, e.g. `payment_method: [cash, card,
transfer]`. A field declares `type: enum, enum: payment_method`. The
value is stored as TEXT and validated on every write path (REST, HTMX
form, MCP `create_and_post_document`, Rhai `write_info`): a value outside
the list is a 400. A missing value is NULL (allowed). The UI renders enum
fields as `<select>` dropdowns; `get_schema` returns the enums so AI
clients see the allowed values.

### 7. Information registers

Registers have a `type`: `accumulation` (default — movements that are
summed, e.g. stock) or `information` (current values / history, e.g.
prices, exchange rates). An information register may set `periodic: true`
to keep every dated record instead of one current row per dimension set.

- **Writes:** a posting script calls `write_info("<register>", #{...})`
  (queued, written in the same transaction, tagged with the document so
  unposting removes them); or a direct `POST /api/<register>` (optional
  `date` = the record's period, default now). Accumulation registers
  still reject direct writes (400).
- **Reads:** `GET /api/registers/<name>/latest?{dimension}={value}...`
  returns the newest record by `date` (ties: insertion order), 404 when
  nothing matches; MCP has a `get_latest_record` tool for the same.
- **In scripts:** `get_latest("<register>", #{...})` returns the newest
  matching row as a Map, or `()` when there is none. It reads a
  **pre-posting snapshot** — it does not see the script's own
  `write_info` calls. `goods_receipt.rhai` uses it to write a price row
  only when the price actually changed.
- **Storage:** `register_<name>` has the same columns as accumulation
  registers, but `document_id`/`document_type` are NULLABLE (direct
  writes have no document) and `date` doubles as the period.
- **`stock_register` only ever picks an accumulation register** — an
  information register with two dimensions and one resource is ignored.

## SQLite tuning & auto-migration (v0.3.0, step 8.1)

`create_pool` sets the PRAGMAs: `journal_mode = WAL` (the one persistent
setting, stored in the file header, set once after pool creation) and,
in the pool's `after_connect` hook (per-connection — a fresh connection
reads the defaults, so they must be set on every new connection):
`busy_timeout = 5000`, `foreign_keys = ON`, `synchronous = NORMAL`.
**Do not move `synchronous` out of the hook** — it is per-connection,
not persistent (a fresh connection reads FULL=2 even after NORMAL was
set; only `journal_mode` survives a reconnect).

Auto-migration is `db::ensure_columns(pool, table, &[(name, ddl)])`:
`init_from_schema` compares `PRAGMA table_info` with the desired
columns and `ALTER TABLE ... ADD COLUMN`s the missing ones. It covers
schema fields (catalogs, documents, lines, register dimensions /
resources), the register `document_type` (step 4.1) and `_version`
(step 8.3). Limits: it only ADDS columns — it never renames, drops or
changes a column's type (the lines `document_id` → `parent_id` rename
is still a separate migration).

## Double-entry accounting (v0.3.0, step 8.2)

Top-level `chart_of_accounts:` in `schema.yaml` (`{code, name}`; codes
unique, non-empty) and a register with `type: accounting`. The register
must have an `account` dimension and `debit` + `credit` resources
(validated at startup — a wrong shape fails fast). Its table also
carries a `memo` column.

- **Writes:** a posting script calls `post_entry("2910", "1010",
  amount, "memo")` (queued in the eval block, written in the same
  transaction as the movements: one debit row + one credit row, tagged
  with the document so unposting removes them). Unknown accounts and
  non-positive amounts fail the posting (400) and roll it back. The
  scripts guard with `if total > 0` so a document with no prices posts
  without an entry. `db::trial_balance` returns per-account debit /
  credit / balance plus totals; the balances always sum to zero.
- **Reads:** `GET /api/reports/trial-balance`, UI page
  `GET /ui/reports/trial-balance` (menu link only when the schema has
  a ledger). Both need the accounting register's `read` permission.
- **Rhai totals are `dec(0)`, not `0`:** since step 9.1, money
  totals in scripts start as `let total = dec(0);` and are computed
  with `dec(item.quantity) * dec(item.price)` — exact Decimal math.
  `post_entry` reads the amount as a Decimal and rounds it to 2
  places. (Before 9.1 totals were f64 and started as `0.0`.)

## Optimistic concurrency & audit trail (v0.3.0, step 8.3)

Every catalog and document header table has `_version INTEGER NOT
NULL DEFAULT 1` (added to old tables by the 8.1 migration; lines and
registers have none).

- **PUT `/api/{entity}/{id}`** — partial update (only the fields in the
  body change; a `lines` array replaces the whole tabular section).
  `_version` is required and must match the row's current version:
  a stale version is **409 Conflict**, a match updates the row and
  bumps `_version` by 1 (one atomic `UPDATE ... WHERE id = ? AND
  _version = ?`). Posted documents cannot be edited or deleted (400).
  Registers are not updated by hand (400). RBAC actions `update` /
  `delete` are new — a role without them gets 403 (admin `*` covers
  them; the rbac-shop cashier has neither).
- **DELETE `/api/{entity}/{id}`** — catalog rows and draft documents
  (a document's lines go with it). Returns `{"deleted": true, "id"}`.
- **Audit:** every create / update / delete (API, UI forms, MCP)
  writes one `_audit_log` row in the SAME transaction as the write
  (user from the session, `None` in open mode / MCP; `old_value` /
  `new_value` as JSON text). `GET /api/audit/{entity}/{id}` returns
  the trail newest first, with old/new parsed back to JSON. The UI
  "add line" form is audited as an `update` of the document.

## Transactional outbox & webhooks (v0.3.0, step 8.4)

Top-level `webhooks:` in `schema.yaml` (`{event, url}`; event `"*"`
matches all; URLs must be http(s); duplicate (event, url) pairs are
rejected at startup).

- **Emit:** a posting script calls `emit_event("sales_invoice.posted",
  #{...})` (queued in the eval block, like `write_info`). In the same
  transaction, one `_outbox` row is written per subscribed webhook
  (`status = 'pending'`, `attempts = 0`). No subscribers → no rows.
- **Deliver:** `outbox::spawn_outbox_worker` (web mode only, only when
  `webhooks:` is non-empty) polls every 5 s and POSTs up to 10 due
  rows as JSON (reqwest + rustls, 10 s timeout; the client lives in
  `ApiState.http`). 2xx → `sent`; anything else → `attempts` + 1,
  `last_error` recorded, `next_attempt_at` = now + min(30 s × attempts,
  1 h). The worker never crashes on a bad URL.
- **API:** `GET /api/outbox` (newest 50, payload parsed back to JSON),
  `POST /api/outbox/deliver` (one pass now → `{delivered, failed,
  pending}`). Both are open to any logged-in user.
- **Example:** `examples/webhook-shop/` — the main shop schema with
  sales → one URL and receipts → another (example.com placeholders;
  replace them). The smoke test copies it to /tmp, points the URLs at
  a local Python receiver (good) and a closed port (bad), and checks
  delivery, retry and the manual trigger.

## Exact decimals & FIFO costing (v0.4.0, step 9.1)

Every money and quantity value in the engine is `rust_decimal::Decimal`
(`DynValue::Dec`); there is no f64 left in any calculation. A JSON
number becomes a Decimal from its literal text
(`dec_from_json_number`), an f64 from `dec_from_f64` (shortest string
form, so 0.30000000000000004 → 0.3), a Rhai number via
`dynamic_to_decimal` (Decimal / i64 / f64 / decimal string). Decimals
are stored in SQLite as exact TEXT and returned to clients as JSON
numbers via `db::decimal_json` (Decimal serde would emit a string).

- **Scripts:** `dec()` builds a Decimal from i64/f64/String/Decimal
  and supports `+`, `*`, `==`, `>`, `<` with Decimal/i64/f64.
  `post_entry` amounts are `round_dp(2)` — money has two places.
- **FIFO:** a register with `costing: fifo` (only on accumulation
  registers; `metadata::fifo_register` finds it) opens one row in
  `_batches` per positive movement (unit cost = the matched line's
  price, matched by item + quantity, first unused line wins; 0 when
  no line matches). A negative movement consumes the oldest batches
  first (`ORDER BY date, rowid`), recording each consumption in
  `_batch_consumptions` and one `_cogs` row per document (revenue,
  cogs, profit — all exact TEXT). The post summary reports
  `cogs`/`profit`; `GET /api/reports/cogs` lists every sale's numbers
  plus totals. The stock safety net is exact Decimal now — the old
  `-1e-9` epsilon is gone.
- **Unpost:** a FIFO guard refuses to unpost a receipt whose batches
  a later sale consumed (400 — unpost the sale first). Otherwise
  `fifo::undo_fifo` restores the consumed quantities into their exact
  batches, deletes the document's consumption rows, `_cogs` rows and
  the batches it created. The unpost summary reports
  `restored_batches`, `removed_batches`, `removed_cogs`.

## Time travel & chronological re-posting (v0.4.0, step 9.2)

`stock_report` and `trial_balance` take an optional `as_of`:
`GET /api/reports/stock?as_of=<ISO8601>` / `.../trial-balance?as_of=...`.
The filter is `datetime(date) <= datetime(?)` — `datetime()` in SQLite
canonicalizes mixed ISO8601 spellings (Z, +00:00, plain date), so the
comparison is chronological, not lexicographic. Register rows carry the
document's `date`. `parse_as_of` accepts RFC3339 or a plain
`%Y-%m-%d` date, anything else is a 400 with a helpful message.

`POST /api/system/repost-from?date=<ISO8601>` (`system::repost_from`):
collects every posted document (all types) with
`datetime(date) >= datetime(?)`, sorts by (date, doc, id), **unposts
newest-first** (a sale is unposted before the receipt whose batches it
consumed, so the 9.1 FIFO guard passes) and **posts oldest-first**.
On a failure it stops with a 400 naming the document, how many were
already unposted/reposted, and that the unposted ones stay drafts —
run it again after fixing the cause. The endpoint is open to any
logged-in user (RBAC maps `/api/system/*` to no entity).

## Hash-chained ledger (v0.4.0, step 9.3)

`_audit_log` and every accounting register table carry `prev_hash` /
`row_hash` (added to old tables by the 8.1 migration). `chain_hash`
is SHA-256 hex over `prev_hash` + "\n"-joined parts; the chain starts
at `"GENESIS"`.

- **Audit:** hash parts = [entity, entity_id, action, username|"",
  created_at, old_text|"", new_text|""]. `audit_log` takes `&mut Tx`
  so the read of the last hash and the insert are one transaction.
- **Ledger:** hash parts = [document_id, document_type, date, memo,
  account, **debit.normalize()**, **credit.normalize()**].
  `insert_ledger_row` takes `&mut Tx` for the same reason. Hash the
  `.normalize()`d decimal text — `1.0` and `1` are the same number but
  different strings, and SQLite REAL columns read back scale-less.
- **Verify:** `GET /api/system/verify-integrity` walks both tables in
  rowid order; rows with NULL `row_hash` count as `legacy` (written
  before v0.4.0) and are skipped; every other row is checked for
  `prev_hash == previous row_hash` (chain link) and
  `row_hash == recomputed` (content). Returns `{ok, checked, legacy,
  broken: [{table, id, reason, expected/expected_prev,
  stored/stored_prev}]}`.
- **Honest limit:** a hash chain detects tampering, it does not prevent
  it — someone who recomputes the whole chain from the tampered row on
  produces a chain that verifies. It is tamper-evidence, not a signature.

## Declarative reports (v0.4.0, step 9.4)

Top-level `reports:` in `schema.yaml`: `{name, label, source, group_by,
metrics: [{field, agg}]}` — agg is `sum` (default) / `avg` / `count` /
`min` / `max`. The source is a catalog, document, register, or a
document's `.lines`. Startup validation: unique non-empty names, the
source must resolve, group_by and metrics not both empty, every
group_by column and metric field must exist in the source, non-count
metrics need a number/integer field, `count` accepts `field: "*"`.

`db::custom_report` builds the SQL **only from schema-validated
identifiers** (quoted `"col"`, aggregates from the fixed enum, aliases
`m_<i>`) — no user input ever reaches the SQL. `GET
/api/reports/custom/{name}` → `{report, columns, rows}` (404 for an
unknown report); `GET /ui/reports/custom/{name}` renders the same as
an HTML table; the UI menu lists one link per report. The schema
endpoint (`GET /api/schema`) also returns `reports`.

## WASM plugins (v0.4.0, step 9.5)

`plugins/` next to `schema.yaml`. At startup `PluginSet::load` compiles
every `*.wasm` in filename order (a bad file fails startup loudly —
"failed to compile"); a missing `plugins/` directory means no plugins
and zero overhead. The engine is wasmi with `consume_fuel(true)` and
10M fuel per call; the module is instantiated with an **empty linker**,
so it declares no imports — no host, network or filesystem access.

- **ABI:** the module exports `memory`, `alloc(size: i32) -> i32`
  (bump allocator from offset 1024) and `run(ptr: i32, len: i32) -> i32`.
  The input JSON is at `[ptr, ptr+len)`; the plugin writes the output
  JSON at the same ptr and returns its length (negative = host-level
  failure). The output must fit the input buffer — it always does, the
  input is a whole document and the output is one short verdict.
- **Input:** `{"document": {...}, "movements": [...], "total": N}` —
  `total` is the exact Decimal sum of line quantity × price.
  **Output:** `{"ok": true}` (optional `"note"`) or
  `{"ok": false, "error": "..."}`.
- **When:** after the Rhai script and the stock safety net, before any
  row is written. `run_all` runs the plugins in filename order and
  collects `"name: note"`; the first rejecting plugin fails the posting
  (400) and the transaction rolls back. The post summary reports
  `"plugins": N` and `"plugin_notes": [...]`. Re-posting runs the
  plugins again (they see the recomputed document).
- **Examples:** `plugins-src/allow-all/` (always approves) and
  `plugins-src/reject-expensive/` (rejects totals over 1000) — Rust
  cdylib crates for `wasm32-unknown-unknown`; compiled files and a
  rebuild guide in `examples/wasm-plugin/`. **The main repo's
  `plugins/` directory is intentionally empty in git** — the smoke
  test copies the example plugins into a temp schema instead.

## Plugin manifests + install (v1.0, block 4)

`docs/plugin-manifest.md` is the standard: `plugin.toml` next to the
`.wasm` (`name` `[a-z0-9-]`, semver `version`, `entrypoint` must be
`<name>.wasm`, `engine = "meta-erp-plugin-v1"`, `permissions` must be
`[]` — the ABI has no host imports — `hooks` only `"post"`).
`meta-erp plugin install <dir|.wasm|URL>` validates the manifest,
verifies the `.wasm` compiles under wasmi (in a scratch dir, before
anything is copied), then installs into `plugins/<name>/` next to the
schema file; `plugin list` / `plugin uninstall` manage them. Install
also writes a `plugins/<name>.wasm` copy because the startup loader
only scans top-level `*.wasm` (the load path is untouched in block 4);
`list` hides the copy and `uninstall` removes both. No `toml` /
`semver` / `zip` crate is in Cargo.lock, so the manifest parser and
semver check are hand-rolled and **`.zip` URLs are not supported**
(unpack by hand, install the directory). Example with a manifest:
`examples/plugin-hello/` (real `hello.wasm` built from its cdylib
source). Helpers + unit tests live in `src/plugins.rs`
(`parse_manifest`, `install_plugin`, `list_installed`,
`uninstall_plugin`); the CLI branch is in `src/main.rs`.

## Modern UI (v0.5.0, step 10)

Strict design rules — no gradients, no heavy shadows, no emoji:
light is white `#FFFFFF` + `#F8FAFC` sidebar + 1px `#E2E8F0` borders
+ one blue accent `#2563EB`; dark is zinc `#09090B`/`#111113` +
`#27272A` borders. Numbers/prices/balances/hashes render monospace
with `font-variant-numeric: tabular-nums` (`.num`, `.hash` in
`static/app.css`). Icons are inline Lucide-style SVGs,
`stroke-width="1.5"`, via `ui::icon(name)` — never an emoji.

- **Offline by construction:** no CDN anywhere (`grep -r unpkg
  src/ static/` must be empty). htmx 1.9.12 + uPlot 1.6.32 are
  vendored in `static/vendor/` and served embedded by rust-embed
  (`GET /static/{*path}` in `main.rs`, public in the auth
  middleware so the login page can load `app.css`).
- **10.1 Sidebar + palette:** `ui::menu` renders the grouped sidebar
  and a `<script>window.META_COMMANDS = [...]</script>` (built from
  the schema + RBAC visibility). The shell's palette JS filters it
  on input, arrows + Enter, `kind: "verify"` runs the integrity
  check and toasts the result. Theme: `?theme=dark|light` overrides
  once (screenshots, shared links), else `localStorage`
  `meta-erp-theme`; the toggle calls `window.__metaInitDashboard`
  to rebuild the charts in the new colors.
- **10.2 Dashboard charts:** uPlot, data fetched from
  `/api/reports/stock` and `/api/reports/cogs`. Stock = one bar
  series (x = product index, axis values map index → label).
  Revenue/COGS/Profit = three nested bar series (widths 0.6 / 0.38 /
  0.18 — uPlot has no grouped bars, so the narrower series overlay
  the wider ones). Both axes need an explicit `stroke` color or the
  x labels stay black in dark mode. The integrity card's button
  fetches `/api/system/verify-integrity` and shows
  "SHA-256 Chain Verified (N rows)". `GET /ui/system/verify` renders
  the same verdict server-side; `GET /ui/outbox` lists `_outbox`.
- **10.3 Print + CSV:** `GET /ui/documents/{doc}/{id}/print`
  (standalone page, `@media print` in `app.css`, exact Decimal total
  via `db::json_to_decimal`); CSV exports in `api.rs`
  (`csv_escape`, `csv_response`) — entities
  (`/api/{entity}/export.csv`, documents flatten to one row per
  line), stock, trial-balance, COGS, custom reports. Every table
  gets `toolbar_html` (live search input + Export CSV); the search
  is a delegated `input` listener in the shell that hides non-matching
  rows inside the closest `.search-scope`.
- **10.4 Screenshots:** `/opt/meta-chromium/chrome` refuses to start
  ("Hatch WebGL domain policy"); use
  `~/workspace/chrome-for-testing/chrome --headless=new
  --screenshot --window-size=1440,900 --virtual-time-budget=9000`
  against a `--seed` server. Light = `/`, dark = `/?theme=dark`.
  Files: `docs/dashboard-light.png`, `docs/dashboard-dark.png`.

### Gotcha (v0.5.0)
- The smoke test extracts a created document's id from the detail
  page with the regex `Sales Invoice — ([0-9a-f-]{36})` — the id
  must follow the em-dash directly in the HTML, no wrapping `<span>`.

## Visual Configurator + hot reload (v1.0, block 1)

`src/configurator.rs` lets the schema be edited from the browser and
applied without restarting the server:

- **Hot reload:** `ApiState.schema` is now
  `Arc<RwLock<Arc<Schema>>>` with `schema_snapshot()` (cheap Arc clone
  under a read lock) and `reload_schema(Schema)` (hot-swap). Every
  handler binds `let schema = state.schema_snapshot();` first —
  never borrow a temporary snapshot across statements (it does not
  live long enough). `ApiState` also carries `schema_path` (the
  schema file the server was started with).
- **Mutations:** `apply_mutation` clones the schema, applies the
  change, re-serializes + `parse_schema` (validates), `save_schema`
  (atomic temp+rename, keeps `<path>.bak`), `init_from_schema`
  (migrates the DB — a new catalog gets its table), then
  `reload_schema`. One failure anywhere = nothing changes.
- **Endpoints:** `GET /api/configurator/schema` (yaml + parsed
  schema), `POST /api/configurator/schema {"yaml": ...}` (whole-schema
  replace), `POST /api/configurator/catalog|document|enum|field|template`,
  `DELETE /api/configurator/{kind}/{name}` (kind = catalog, document,
  enum, template — the table and its rows stay in the DB),
  `GET /ui/configurator` + `POST /ui/configurator/apply-yaml`
  (form field `yaml`). Each mutation endpoint accepts JSON (API) and
  urlencoded forms (HTMX) and answers JSON to API callers, the
  refreshed `#configurator-root` fragment to HTMX. **Auth:** the
  configurator routes map to `("configurator", read|update)` — in
  RBAC mode that means admin-only (no role has it by default except
  admin `*`/`*`); in open mode anyone can use them.
- **Schema additions:** `Schema.base_currency: Option<String>`,
  `Schema.print_templates: Vec<PrintTemplateDef>` (`{name, label,
  document, title, header_fields, line_fields, footer}`),
  `DocumentDef.based_on: Vec<BasedOnRule>` (`{from, field_map,
  copy_lines}`), `ReportDef` gains `pivot_rows`, `pivot_cols`,
  `pivot_value`, `chart: {kind, x, y}`, `drill_down`, `filters`.
  `metadata::parse_schema(&str)` + `save_schema(path, &Schema)` are
  the round-trip pair; `find_print_template(name)` is used by the
  print page. `drill_down` may name a catalog or a document.
- **Gotcha:** serde ignores unknown fields — a stale binary silently
  drops new schema fields, so always rebuild before testing a
  schema change. The costing (9.1) validation block in
  `validate_schema` must survive edits — it was once accidentally
  deleted by an insertion and restored.

## Create Based On + Multi-Currency + WMS (v1.0, block 1)

`src/based_on.rs` + `src/posting.rs` + `src/fifo.rs` + the two main
scripts:

- **Create Based On:** a target document declares
  `based_on: [{from: <source>, field_map: {target_field: source_field}, copy_lines: true}]`.
  `POST /api/documents/{doc}/{id}/create-based-on/{target}` (201,
  fresh uuid/date, posted=0, `_version`=1, audited like a create;
  404 when the rule is missing) and the HTMX twin
  `POST /ui/documents/{doc}/{id}/create-based-on/{target}` (answers
  `HX-Redirect` to the new document's detail page). Header fields
  copy by name or via `field_map`; lines copy by same-named fields
  when `copy_lines`. The document detail page shows one "Create
  &lt;label&gt;" button per target (`based_on_targets`). Auth: the API
  route needs (target, "create"), the UI route the same.
- **Multi-currency:** `base_currency: UZS` in schema.yaml; documents
  carry a `currency` reference; `exchange_rates` is a periodic
  information register (currency → rate). Posting preloads `rates`
  (latest per currency id) + `base_currency` into the Rhai scope;
  the scripts book the ledger entry in base currency:
  `total_base = total * rate` when the doc has a currency different
  from base; **a missing rate means 1 (no conversion)**. Quirk to
  know: the script compares the doc's currency **row id** against
  the base-currency **code** — a UZS doc therefore also enters the
  branch, but with no exchange_rates row for UZS the rate defaults
  to 1 and the total is unchanged. Never create an exchange_rates
  row for the base currency unless that is the intent.
- **WMS:** lines carry `batch_no`, `serial_no`, `expiry_date`,
  `bin_location`; movements carry batch_no/expiry_date to FIFO, and
  `_batches` gained `batch_no` + `expiry_date` columns (CREATE TABLE
  + `ensure_columns` migration). `consume_fifo` is now **FEFO**:
  `ORDER BY expiry_date IS NULL, expiry_date ASC, date ASC, rowid
  ASC`. `GET /api/reports/batches?product=&warehouse=&days=` lists
  batches in FEFO order (quantities/costs as JSON numbers; `?days=N`
  keeps only batches expiring within N days, 400 on a bad value).
- **Multiple units:** products have `units_in_package` (number);
  posting preloads `pkg_factor` (product → units per package,
  default 1); movement quantity = line quantity × factor (base
  units); the FIFO batch unit cost is `price / factor` (the line-price
  match has a second pass for package quantities). Stock balances
  are always in base units.
- **Known limitation (deliberate, not a bug):** the COGS report's
  revenue/profit stay in the **document's** currency, while the
  ledger is converted to base currency — a USD sale shows a USD
  profit against UZS batch costs. Converting COGS to base currency
  is a follow-up decision, not part of block 1.

## Report designer (v1.0, block 1)

`src/report_designer.rs` builds on the declarative reports (9.4):
`GET /api/reports/designer/{name}?filter_<col>=<value>&...` runs
`db::custom_report` and computes the rest in Rust (no user input
ever reaches SQL):

- **Filters:** only columns in `report.filters` are allowed
  (anything else is a 400); an empty value means "no filter". A
  filter matches when the cell's string form equals the value
  exactly (strings as-is, numbers/bools as JSON text).
- **Pivot:** when `pivot_rows` is non-empty, `{rows, cols, cells,
  row_totals, col_totals, grand_total}` — distinct key tuples in
  first-seen order; a cell key is `row-key \u{1f} col-key`; the value
  is the Decimal SUM of `pivot_value` (the metric with the same
  field + agg, else the first metric with the same field, else
  `m_0`) over the matching rows. With no `pivot_cols` there is a
  single (empty-key) column.
- **Chart:** `{kind, labels, values}` from the filtered rows —
  `x` is a group_by column, `y` a metric alias (`m_0`, …). Pie
  renders as a bar chart (uPlot has no pie). The page's uPlot code
  follows the dashboard pattern; both axes need an explicit
  `stroke` or the labels stay black in dark mode.
- **Drill-down:** `{drill_down, drill_column}` — `drill_column` is
  the first group_by column; the UI renders its cells as links to
  `/ui/{drill_down}/{value}`. `drill_down` may name a catalog or a
  document — usually the catalog the group_by column references,
  e.g. `products` for a report grouped by `product`. (The foundation
  first validated it as document-only; widened in block 1 because
  the group_by value is that entity's row id.)
- **Saved variants:** `_report_variants` (id, report, name,
  filters_json, created_at) is created lazily with `CREATE TABLE IF
  NOT EXISTS` on first variants call — deliberately NOT in
  `db::init_from_schema`. `GET/POST
  /api/reports/designer/{name}/variants`, `DELETE .../variants/{id}`
  (404 when absent). All values are bound parameters.
- **UI:** `GET /ui/reports/designer/{name}` — filter form (hx-get
  back to this page URL), pivot table with totals, uPlot chart,
  normal report table with drill-down links, saved variants as
  filter-applying links + a save-current-filters form (POSTs JSON
  to the variants API, then refreshes the fragment via `htmx.ajax`).
- **Auth:** the new routes fall through to "any logged-in user"
  in `auth_middleware` (like the custom reports), so `auth.rs`
  needed no change.

## Dual database — SQLite + PostgreSQL (v1.0, block 2)

The engine runs on either backend through `sqlx::Any` (`db::AnyPool =
sqlx::Pool<sqlx::any::Any>`, `db::AnyRow`, `db::Tx = Transaction<'_, Any>`).
Select with `--db <url>` (wins over `DATABASE_URL`; default `sqlite:data.db`).

- **All SQL uses numbered `$1, $2, ...` placeholders.** `sqlx::Any` does
  NOT translate `?` → `$N` for Postgres — it forwards SQL as-is. SQLite
  accepts `$N` natively, so one spelling serves both backends. Dynamic
  SQL (CRUD builders, row filters) must number its placeholders too —
  `db::placeholder(i)` returns `$i` and is used where a value's type
  must be pinned (`$N::double precision`, `$N::bigint`).
- **`rowid` does not exist in Postgres.** Every table created for
  Postgres carries a `seq BIGSERIAL` column instead; ORDER BY sites use
  `db::rowid_expr(direction)` (`rowid ASC` / `seq ASC`), never a literal.
  `_report_variants` has no `seq` (nothing orders it by insertion order).
  `SELECT *` rows on Postgres also carry the `seq` column — harmless,
  it rides along in JSON responses.
- **`sqlx::any::install_default_drivers()` must run before connecting**
  (in `db::create_pool`; tests that open an Any pool directly must call
  it too) or the connect panics with "No drivers installed". `AnyPool`
  is `sqlx::Pool<sqlx::any::Any>` — there is no `sqlx::any::AnyPool`
  type in sqlx 0.8. `AnyPoolOptions::connect` opens no connection
  (min_connections=0), so startup probes with `SELECT 1`; the acquire
  timeout is 10 s, so an unreachable server fails startup in ~10 s
  with a clear "database … is unreachable" error.
- **Decimals and NULLs need typed binds on Postgres.** A Decimal bound
  as text is rejected for float8 columns — `db::bind_decimal` binds
  f64 on Postgres (identical stored value, reads back via
  `dec_from_f64`) and exact text on SQLite. NULLs bound as text are
  rejected for float8/bigint columns — the dynamic CRUD builder uses
  typed placeholders for those.
- **Migrations are backend-aware.** `ensure_columns` reads
  `PRAGMA table_info` on SQLite and `information_schema.columns` on
  Postgres (with `column_name::text` — the `name` type cannot be
  decoded by sqlx::Any). `VACUUM INTO` (backup job) is SQLite-only:
  on Postgres the job records an error ("VACUUM INTO is SQLite-only;
  use pg_dump") instead of crashing.
- **Indexes:** `init_from_schema` creates an index per register
  `(document_type, document_id)` and per `_audit_log`
  `(entity, entity_id)` — auto, on both backends.
- **Static assets** are served with `Cache-Control: public, max-age=31536000, immutable`.
- **How to run against Postgres:** see `docs/POSTGRES.md` (install,
  user/db, `--db postgres://user:pass@localhost:5432/db`). The smoke
  test's Postgres section runs only when `PG_URL` is set in the
  environment (CI has no Postgres server) — `PG_URL=postgres://.../meta_erp ./smoke-test.sh`.
  The same `PG_URL` is used by the section to create/drop a throwaway
  `meta_erp_smoke` database; it never touches the named database's data.

## 1C import (v1.0, block 2)

`POST /api/import/1c` — documented in `src/import_1c.rs`. XML or CSV
(formats: `?format=xml|csv`, Content-Type, or body sniffing — leading
`<` is XML; anything else is a 400). Three sections in one file
(`products`, `clients`, `balances`) or `?section=` for one. Products
dedupe by `code`, clients by `name` (in-payload repeats too); balances
resolve product by code / warehouse by name (unknown → `errors` entry,
row skipped, import continues) and become one posted `goods_receipt`
per (warehouse, supplier) — supplier is `?supplier=`, else the XML
`<supplier>`, else the first client. The import's own writes run in
one transaction; each receipt is then posted through the normal posting
path (its own transaction per receipt — a posting failure deletes that
draft and fails the request with 400, earlier receipts stay posted).
Bulk inserts use 500-row multi-row `VALUES` batches. **Axum's `Bytes`
extractor enforces a 2 MB default body limit** — the handler reads the
raw `Request` via `axum::body::to_bytes` with an explicit 512 MB cap.
No audit rows are written for bulk-imported rows (per-row audit would
defeat the batching). Auth: any logged-in user (RBAC mapping for the
import route is still open — it falls through like the custom reports).

**Benchmark (measured 2026-12-06, release build, this VM — 4 CPUs,
7.9 GB RAM): 1,000,000 products imported in 66.73 s (14,986 rows/s);
100 parallel `GET /api/reports/stock` p50 1.28 s, p95 2.37 s, max 2.40 s.**
Full numbers in `BENCHMARKS.md`; the runner is `benches/bench-1m.sh`
(temp server on port 3022, deterministic 1M-row CSV). The ~1.3 s p50
is the stock report joining the 1M-row products table for names — a
full-table read by design, not a missing index.

## Enterprise security & observability (v1.0, block 2)

`src/security.rs` + `src/metrics.rs` + `src/auth.rs` (+ `tests/property_tests.rs`).

- **Forced password change:** a freshly created admin gets
  `must_change_password = 1` (only on creation — an upgrade never
  resets it). The first login returns `{"must_change_password": true,
  "token": <limited>}`; the limited token can only call
  `POST /api/change-password` (anything else is 401) and dies when
  the password changes. New passwords need ≥ 8 characters.
  `POST /api/users/{username}/reset-password` (admin only) resets a
  user's password and re-arms the flag. `GET /ui/change-password`
  renders the form (a form login with a limited session 303s there).
- **2FA TOTP (RFC 6238, 6 digits, 30 s steps, ±1 window):**
  `POST /api/2fa/setup` → `{secret, otpauth_url}` (secret = 20 bytes
  from /dev/urandom, base32 no padding; fallback two v4 UUIDs —
  Argon2's OsRng is unavailable, see §5); `POST /api/2fa/verify
  {code}` enables it (wrong code is 401); login with TOTP enabled
  and no/wrong `totp_code` is 401 `{"totp_required": true}`;
  `POST /api/2fa/disable {password}` clears it.
- **Row-level security:** a role's `row_filters: {<entity>:
  {<field>: "$user.organization"}}` filters that entity's list AND
  get-by-id (a filtered-out id is the same 404 as a missing row —
  no existence leak) AND the entity CSV export. `admin` is never
  filtered. A user with NULL organization matches nothing (fail
  closed). Only `$user.organization` is a supported filter value
  (validated at startup). `organization` is a plain `string` field,
  not a reference; seeded demo invoices have NULL organization.
- **Field-level security:** `hidden_fields: {<entity>: [<field>]}` —
  stripped from list/get rows (`security::strip_hidden_fields`), from
  UI table headers + detail views, and from CSV exports (the column
  is dropped from the header entirely — `security::hidden_fields_for`).
  The UI "Add new" form still renders a hidden field's *name* (no
  value); a role without `create` cannot submit it anyway.
- **MCP flags:** `--mcp-token <tok>` (else `MCP_TOKEN`) requires
  `params._token` on every JSON-RPC request, else error -32001
  "unauthorized"; `--mcp-readonly` (else `MCP_READONLY=1`) rejects
  the only mutating tool (`create_and_post_document`) with -32002
  "read-only mode". MCP mode still has no web auth — it is a trusted
  local stdio channel.
- **Observability:** `GET /health` → `{status, db, version}`;
  `GET /metrics` (public, Prometheus text) →
  `meta_erp_uptime_seconds`, `meta_erp_info{version}`, 
  `meta_erp_db_backend{backend}`. There is NO per-request counter
  (that needs a middleware in main.rs). Uptime reads
  `/proc/self/stat` on Linux, else seconds since the first scrape.
- **Property tests:** `tests/property_tests.rs` (proptest, dev-dep) —
  FIFO consumption is exact / never negative / oldest-first, Decimal
  round-trip + addition commutes, 0.1 × 3 == 0.3. The test re-declares
  the engine modules via `#[path]` (binary crate, no lib target) and
  opens its own `sqlx::Any` pool on `sqlite::memory:` with
  `max_connections(1)` (every `:memory:` connection is a different
  empty database) + `install_default_drivers()`. Run with `cargo test`.
- **CONTRIBUTING.md** is the contributor guide.

## Uzbekistan localization (v1.0, block 3)

`examples/uz-enterprise/` + `src/uz_tax.rs` + `src/esf.rs` +
`src/uz_payments.rs` + `src/bank_client.rs` + `src/i18n.rs`.

- **Example config:** BHMS chart (1010 Kassa, 2910 Tovarlar, 4010
  revenue, 6410 budget payments, 4410 input QQS), products with
  `mxik`/`ikpu`/`marking_code`/`barcode`, clients with STIR/MFO/bank
  account. QQS is 12% on net prices: a sale books Dr 1010 / Cr 4010
  (net) + Dr 1010 / Cr 6410 (QQS); a receipt books Dr 2910 / Cr 6010
  (net) + Dr 4410 / Cr 6010 (input QQS). **Chart note:** the codes
  are the pre-2025 BHMS working chart; NAS No. 21 (2025) renumbered
  accounts — a company adopting the 2025 chart must remap codes in
  `schema.yaml` and `scripts/*.rhai`.
- **Tax helpers (`uz_tax.rs`):** exact Decimal QQS (12% of net,
  gross from net); MXIK is a format check only (17 digits, hierarchy
  — no checksum digit exists; real validity needs a
  tasnif.soliq.uz registry lookup); marking codes check the format +
  the GTIN-14 mod-10 check digit (the `93` crypto code needs the
  Asl Belgisi/CRPT registry).
- **ESF (`esf.rs`):** Faktura.uz JSON + soliq.uz XML generation from
  a resolved sales invoice, plus an E-imzo detached PKCS#7 block
  that is **unsigned** (`signature_base64: null`) — real signing
  needs the signer's ERI key via the E-imzo browser plugin/DSS and
  cannot be completed server-side. Generation sends nothing; STC
  clearance and buyer acceptance are out of scope. Validate field
  names against the operator's current schema/XSD before a real
  submission.
- **Payment webhooks (`uz_payments.rs`):** Click (MD5 `sign_string`,
  Prepare action=0 / Complete action=1, idempotent, wrong amount
  -2 / already paid -4 / unknown order -5), Payme (JSON-RPC 2.0,
  Basic auth `Paycom:<key>`, CheckPerformTransaction /
  CreateTransaction / PerformTransaction / CheckTransaction, 12 h
  expiry from the transaction's `time`, amounts in tiyin), Uzum
  (HMAC-SHA256 hex of the raw body in `X-Signature`, idempotent
  repeat delivery). All three write the `_payments` ledger
  (created lazily, `CREATE TABLE IF NOT EXISTS`). Secrets come from
  env vars (`CLICK_SECRET`, `CLICK_SERVICE_ID`, `PAYME_KEY`,
  `UZUM_SECRET`, `UZUM_MERCHANT_ID`). **The routes are public (no
  session) — the provider signature is the auth**; in RBAC mode the
  four paths are in the middleware's public list. HTTP 403/401 for a
  bad signature deviates from the providers' usual "HTTP 200 + error
  in body" convention (documented in the module header); the
  provider error code is still in the body.
- **Bank-Client (`bank_client.rs`):** `1CClientBankExchange` v1.02
  export from the `_payments` ledger (`GET
  /api/payments/bank-client?from=&to=`) + an import parser
  (`parse_bank_client`, `date_1c_to_iso` — no in-tree caller yet;
  an import handler is a follow-up). The export reads
  payer/receiver requisites from the webhook payload's raw JSON
  when present, else falls back to provider + order id.
- **i18n (`i18n.rs` + `locales/{uz-latn,uz-cyrl,ru,en}.json`):** 45
  keys each, identical key sets, `t(lang, key)` falls back
  lang → uz-latn → key. The `lang` cookie (1 year, `SameSite=Lax`)
  is read by the sidebar menu, dashboard and login page; the shell
  (`static/index.html`) has a language `<select>` that sets the
  cookie and reloads. **Smoke-test consequence:** UI checks must
  grep language-independent anchors (URLs, element ids, field
  names) — the default language is Uzbek Latin, so English labels
  like "Trial balance" or "Sign in to continue" no longer appear.

## Ready config packs (v1.0, block 3)

`configs/` — six runnable business configs, each `schema.yaml` +
`scripts/` + `README.md` (run one with `DATABASE_URL=sqlite:x.db
./target/debug/meta-erp configs/<pack>/schema.yaml`):

- **trade-warehouse** — products/clients/warehouses, receipt +
  sale with FIFO + price history + ledger; the one pack `--seed`
  knows (Laptop ends at 8 in Main).
- **accounting** — simplified BHMS chart, QQS-aware journal /
  sales / purchase invoices (amounts are VAT-inclusive; the QQS
  slice splits onto 6410).
- **payroll** — departments, employees, timesheet (record-only),
  salary (gross Dr 2010 / Cr 6710, PIT 12% Dr 6710 / Cr 6410,
  INPS 0.1% Dr 6710 / Cr 6510, social tax 12% Dr 2010 / Cr 6510),
  vacation (deducts from the `vacation_balance` register, 2.3
  days/month accrual, 21-day legal floor). Rates are statutory
  values with a "verify against the current Tax Code before
  production use" caveat in the code and README. `src/payroll.rs`
  is the pure-Decimal implementation; the Rhai salary script
  mirrors the same formulas.
- **crm** — leads, clients, deals (record-only) + interactions,
  `sales_funnel` custom report.
- **production** — one `items` catalog (material / finished_good),
  goods receipt, bill of materials (record-only), production order
  (consumes materials FIFO, produces finished goods; throws on
  shortage). **Honest limit:** a produced good opens its FIFO
  batch at cost 0 — costing finished goods from consumed materials
  is a follow-up.
- **pos-offline** — products with barcodes, cashiers, goods receipt,
  cash sale (Dr 1010 / Cr 9010). "Offline" means no network at all
  (one local binary + embedded DB); there is no cloud sync in this
  pack. `src/receipt.rs` is pure: 40-column `receipt_text` (plain
  text, **no ESC/POS bytes** — the printer driver wraps it) +
  `find_by_barcode` (exact match, whitespace ignored).
- **Posting without a stock register:** a schema may have no stock
  register at all — a document that returns no movements posts
  fine (ledger-only / record-only); a script that returns movements
  in such a schema fails with "document returns stock movements but
  the schema has no stock register" (see §5 gotchas). Movement maps
  use the literal `product` key whatever the stock dimension is
  named.

## AI Approval Queue & anomaly detector (v1.0, block 3)

`src/approval.rs` + `src/anomaly.rs` (see
`docs/approval-anomalies.md`).

- **Propose:** `POST /api/documents/{doc}/propose` validates the
  payload exactly like a create — it runs the payload through the
  shared `create_in_tx` inside a transaction that is always rolled
  back (same coerce + enum + unknown-field errors, zero rows
  written: no document, no lines, no audit row), plus
  reference-existence checks — and stores it in `_approval_queue`
  (created lazily, not in `init_from_schema`). The document id is
  pinned into the stored payload. → 201 `{queue_id, status:
  "pending"}`.
- **Decide:** `GET /api/approval/queue` (pending + decided, newest
  first); `POST /api/approval/{id}/approve` inserts via the same
  shared `create_in_tx` in one transaction and marks approved —
  the document is created as a **draft** (`posted = 0`, never
  auto-posted); on failure the transaction rolls back and the row
  stays pending. `POST /api/approval/{id}/reject` `{reason}`
  (optional) marks rejected and writes nothing. Re-deciding is 409,
  unknown id is 404.
- **UI:** `GET /ui/approval` — queue table with Approve/Reject
  buttons (fetch + `htmx.ajax` refresh, since stock htmx can't send
  JSON bodies); sidebar link in System & Integrity (gated on
  `("approval", "read")`) + Ctrl+K palette entry.
- **Anomalies:** `GET /api/system/anomalies` → `{checked,
  anomalies: [{kind, severity, document?, detail}]}` — generic over
  the schema: `unbalanced_ledger` (high), `zero_total` (medium,
  posted doc with Σ qty×price = 0), `duplicate_document` (high,
  same type + client + day + non-zero total, posted only),
  `price_outlier` (low, line price >3× or <⅓ of the `price_history`
  latest; zero/negative prices skipped, exactly 3× not flagged).
  Every hit is a heuristic candidate (markups legitimately trip
  `price_outlier`; two identical invoices can be two real sales);
  fraud that is internally consistent is invisible; drafts are
  scanned for price outliers only.
- **Known gaps (documented, not hidden):** reference checks live
  in the approval module, NOT in the create path — a dangling
  reference is rejected by the queue but still accepted by a direct
  `POST /api/{doc}` (closing that globally is a separate change to
  `create_in_tx`). Stock-negative attempts are skipped, not counted
  — no refused-posting record exists anywhere (audit only records
  successful writes).
- **Auth:** propose → (doc, "create"); queue GET → ("approval",
  "read"); approve/reject → ("approval", "decide"); anomalies GET
  → any logged-in user; `/ui/approval` → ("approval", "read").

## Flutter mobile app (v1.0, block 4)

`mobile_flutter/` (Flutter 3.50.2, Dart 3.14.2, package
`com.metaerp.app`): Director (dashboard: stock, trial balance,
integrity badge, revenue/COGS/profit), Warehouse (searchable stock
+ scan-by-input barcode lookup + stock-adjust via goods receipt),
Sales Agent (invoice form from a local cache, offline queue with
per-item synced/failed state + Sync now), Settings (server URL,
login, theme). `lib/api_client.dart` is typed on `package:http`;
`lib/offline_cache.dart` (SharedPreferences JSON cache + queue),
`lib/barcode.dart` (exact match, trims whitespace; falls back to
the `code` field — the main schema has no barcode field).
`flutter analyze` reports no issues; `flutter test` passes 25/25.
**No on-device run and no APK build on this VM** — no Java/Android
SDK here (do not install one; APK builds via GitHub Actions) and no
camera barcode scanning (scan-by-input only). Verify on a machine
with the Android SDK: `cd mobile_flutter && flutter run` (or
`flutter build apk --release`); point Settings at the server
(`http://10.0.2.2:3000` on an emulator, LAN IP on a device).

## OpenAPI + SDKs + plugin install (v1.0, block 4)

- **OpenAPI (`src/openapi.rs`):** `build_openapi(&Schema)` generates
  OpenAPI 3.0.3 from the live schema snapshot (catalogs, documents +
  lines, registers, enums, declarative + designer reports) plus the
  fixed system endpoints. `GET /api/openapi.json` + `GET /api/docs`
  (hand-rolled HTML + vanilla JS, offline, no CDN, try-it per
  endpoint with a Bearer token field persisted in localStorage).
  Auth: both routes map to `None` in `required_permission` (any
  logged-in user) — without those arms the generic `["api", entity]`
  arm would treat them as synthetic entities readable only by admin.
- **SDKs (`sdk/`):** Python (urllib, zero-dep, 9 unit tests),
  TypeScript (fetch, typed, 7 tests via `tsc && node --test`),
  Dart (`dart:io` HttpClient, zero-dep, 7 tests). All three were
  verified live against a dev server. None is published to a
  registry (PyPI/npm/pub.dev) — copy/path install. See
  `docs/sdk.md`.
- **Plugin install:** see "Plugin manifests + install" above
  (`docs/plugin-manifest.md`, `examples/plugin-hello/`).
