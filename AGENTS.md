# AGENTS.md — instructions for AI agents working in this repo

Meta-ERP is a metadata-driven ERP engine (the 1C:Enterprise business
architecture — Catalog → Document → Register) rebuilt in Rust as a **single
binary with zero external dependencies**. Read this file before changing
anything; the rules below are the difference between a change that works
first try and one that compiles but corrupts stock.

## Run, build, test

```bash
cargo run                          # web UI on http://localhost:3000 (schema.yaml + sqlite:data.db)
cargo run examples/retail-shop/schema.yaml   # run a different config (scripts live next to the schema)
./meta-erp --mcp                   # MCP server over stdio (JSON-RPC 2.0) for AI clients
./smoke-test.sh                    # full end-to-end suite — MUST pass after every change
cargo build --release              # release binary (~6.5 MB)
```

`DATABASE_URL=sqlite:other.db` overrides the database file.

## Architecture (one file per concern)

| File | Owns |
|---|---|
| `schema.yaml` | The whole business model: catalogs, documents, registers. Tables are created from it. |
| `src/metadata.rs` | Schema structs, `resolve_entity` (case-insensitive), `stock_register` |
| `src/db.rs` | Pool (+ PRAGMAs, step 8.1), `init_from_schema` (+ migrations), generic CRUD, `row_to_json`, `stock_report`, `trial_balance`, `audit_log` |
| `src/api.rs` | REST handlers (`ApiState` carries schema + pool + scripts dir) |
| `src/ui.rs` | HTMX fragments (menu, tables, forms, dashboard) |
| `src/posting.rs` | Post/unpost: Rhai script + movements + transaction + safety nets |
| `src/mcp.rs` | MCP server over stdio (5 tools) |
| `src/auth.rs` | RBAC (7.3): roles, users, Argon2, `/login`, Bearer tokens, middleware |
| `src/jobs.rs` | Scheduled jobs (7.4): backup + Rhai script jobs, `_job_runs` |
| `src/outbox.rs` | Webhook outbox (8.4): `emit_event` queue, delivery worker, retries |
| `src/values.rs` | `DynValue`, `coerce_json`/`coerce_str`/`coerce_fields`, `validate_enum_fields` |
| `scripts/*.rhai` | Posting logic, one file per document |
| `static/index.html` | App shell (Tailwind + HTMX via CDN) |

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
- **Rhai totals are `0.0`, not `0`:** a script total must start as a
  float (`let total = 0.0;`) — `total += item.quantity * item.price`
  with integer prices stays an integer, and `post_entry` reads the
  amount as JSON `as_f64` (which handles both).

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
