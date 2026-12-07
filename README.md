<div align="center">

<img src="docs/logo.svg" alt="meta-erp logo" width="96">

# meta-erp

### A ~10.3 MB, single-binary, schema-driven ERP & Business Logic engine in Rust — with a built-in MCP server

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![Rust](https://img.shields.io/badge/rust-stable-orange.svg)](https://www.rust-lang.org/)
[![Binary](https://img.shields.io/badge/binary-10.3%20MB-blue.svg)](#quickstart)
[![CI](https://github.com/firdavss-09/meta-erp/actions/workflows/ci.yml/badge.svg)](https://github.com/firdavss-09/meta-erp/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/firdavss-09/meta-erp)](https://github.com/firdavss-09/meta-erp/releases)

**The 1C:Enterprise business architecture (Catalog → Document → Register) —
rebuilt as a single binary. No Docker, no setup. SQLite embedded,
PostgreSQL optional. Define your business in YAML, and get a web UI, a
REST API, a mobile app, and an AI agent interface for free.**

[Quickstart](#quickstart-30-seconds) · [What's new in v1.0.0](#whats-new-in-v100) ·
[Why meta-erp?](#why-meta-erp) · [Benchmarks](#benchmarks) ·
[AI & MCP](#ai--mcp-integration) · [Examples](#examples)

</div>

## What's new in v1.0.0

The Enterprise release — four blocks, 312 end-to-end checks, all passing.

| Block | What landed |
|---|---|
| **1 — Visual Configurator** | Edit the schema in the browser (`/ui/configurator`), hot-reloaded without restart; Create Based On (e.g. Order → Sales Invoice); multi-currency + WMS (FEFO batches, serials, bins, package units); Report Designer (pivot, chart, drill-down, saved variants); print templates |
| **2 — Dual database & security** | SQLite **+ PostgreSQL** (`--db postgres://…`); 1C import (XML/CSV) with a measured **1M-row benchmark**; forced password change + TOTP 2FA; row- and field-level security; `--mcp-token` / `--mcp-readonly`; `/health` + Prometheus `/metrics` |
| **3 — Uzbekistan** | `examples/uz-enterprise/`: BHMS chart, QQS 12%, ESF (Faktura.uz JSON + soliq.uz XML), Click / Payme / Uzum webhooks, Bank-Client; 6 ready config packs (Trade, Accounting, Payroll, CRM, Production, Offline POS); AI Approval Queue + anomaly detector; UI in Uzbek Latin, Uzbek Cyrillic, Russian, English |
| **4 — Mobile & developers** | Flutter app (`mobile_flutter/`, `com.metaerp.app`) — Director, Warehouse, Sales Agent, Settings; OpenAPI 3.0.3 (`/api/openapi.json`) + offline interactive docs (`/api/docs`); SDKs for Python, TypeScript and Dart; `plugin install` for WASM plugins |

[Block 1](#enterprise-platform-v100--block-1) · [Block 2](#enterprise-platform-v100--block-2) ·
[Block 3](#enterprise-platform-v100--block-3) · [Block 4](#enterprise-platform-v100--block-4)

<p align="center">
  <img src="docs/dashboard-light.png" alt="meta-erp dashboard — light mode" width="720">
</p>
<p align="center">
  <img src="docs/dashboard-dark.png" alt="meta-erp dashboard — dark mode" width="720">
</p>
<p align="center"><em>Dashboard — light and dark. Sidebar, offline uPlot charts (stock + revenue/COGS/profit), SHA-256 integrity badge. Real screenshots from <code>./meta-erp --seed</code>.</em></p>

---

## Quickstart (30 seconds)

Download the latest release for your platform, unpack it, and run:

```bash
./meta-erp --seed
# open http://localhost:3000
```

That's it. `--seed` creates demo data (6 products, 2 warehouses, 3 clients,
2 posted documents) so the Dashboard shows real numbers immediately.

Or build from source (Rust required):

```bash
git clone https://github.com/firdavss-09/meta-erp.git
cd meta-erp
cargo run -- --seed
```

## Why meta-erp?

|  | 1C:Enterprise | Odoo | Heavy ERPs | **meta-erp** |
|---|---|---|---|---|
| Setup | Server + DB + licenses | Server + PostgreSQL + Docker | Weeks of consultants | **One binary, `./meta-erp --seed`** |
| Size | Hundreds of MB | Hundreds of MB | GBs | **~10.3 MB** |
| License | Proprietary, expensive | Open Core (paid modules) | Proprietary | **MIT** |
| Business logic | Built-in language | Python modules | Custom code | **YAML metadata + Rhai scripts** |
| Database | External (MS SQL / PG) | PostgreSQL | External | **Embedded SQLite, one file — or PostgreSQL** |
| AI integration | None | None | None | **Built-in MCP server** |
| New module | Configurator, hours | Code a module | A project | **Edit `schema.yaml`, done** |

## Benchmarks

Measured, not estimated — the 1M-row 1C import, release build, this VM
(4 CPUs, 7.9 GB RAM). Full numbers and the runner in
[`BENCHMARKS.md`](BENCHMARKS.md) (`benches/bench-1m.sh`).

| Metric | Value |
|---|---|
| Products imported (1C CSV) | **1,000,000 in 66.73 s** |
| Import throughput | **14,986 rows/s** |
| 100 parallel stock reports | p50 **1.28 s**, p95 **2.37 s**, max 2.40 s |
| Release binary | **~10.3 MB**, single file, no system dependencies |
| End-to-end checks | **312** in `smoke-test.sh`, all passing |

The ~1.3 s p50 is the stock report joining the 1M-row products table
for names — a full-table read by design, not a missing index.

## How it works

```mermaid
flowchart LR
    A["YAML Schema\nschema.yaml"] --> C["Rust Core"]
    B["Rhai Scripts\nscripts/*.rhai"] --> C
    C["Axum + SQLite\nACID Posting"] --> D["HTMX Web UI"]
    C --> E["REST API"]
    C --> F["MCP Server\nAI Agents"]
```

**1. Describe your business in `schema.yaml`:**

```yaml
catalogs:
  - name: products
    fields:
      - { name: code, type: string }
      - { name: name, type: string }
      - { name: price, type: number }

documents:
  - name: sales_invoice
    fields:
      - { name: warehouse, type: reference, ref: warehouses }
      - { name: client, type: reference, ref: clients }
    lines:
      - { name: product, type: reference, ref: products }
      - { name: quantity, type: number }
      - { name: price, type: number }

registers:
  - name: stock
    dimensions:
      - { name: product, type: reference, ref: products }
      - { name: warehouse, type: reference, ref: warehouses }
    resources:
      - { name: quantity, type: number }
```

**2. Write the posting logic in Rhai** (`scripts/sales_invoice.rhai`) —
what happens to the register when a document is posted:

```rhai
let movements = [];
for item in doc.items {
    let key = item.product + "|" + doc.warehouse;
    if stock[key] < item.quantity {
        throw `Omborda tovar yetarli emas: ${item.product}`;
    }
    movements.push(#{ product: item.product,
                     warehouse: doc.warehouse,
                     quantity: -item.quantity });
}
movements
```

**3. Everything else is generated.** Tables, the REST API, the HTMX web UI
(with forms, tables, and a Dashboard), and the MCP tools all come from the
schema — no per-entity code anywhere.

## Enums & information registers (v0.2.0)

**Enums** — a closed set of allowed values, declared once and enforced
everywhere:

```yaml
enums:
  - name: payment_method
    values: [cash, card, transfer]

documents:
  - name: sales_invoice
    fields:
      - { name: payment_method, type: enum, enum: payment_method }
```

A value outside the list is a `400 Bad Request` (REST, UI form, MCP).
The UI renders the field as a dropdown; `get_schema` shows the values
to AI clients.

**Information registers** — registers are not only summed movements.
`type: information` holds current values and history (prices, exchange
rates); `periodic: true` keeps every dated record:

```yaml
registers:
  - name: price_history
    type: information
    periodic: true
    dimensions:
      - { name: product, type: reference, ref: products }
    resources:
      - { name: price, type: number }
```

- A posting script writes with `write_info("price_history", #{ product: ...,
  price: ... })` — in the same transaction as the stock movements, so
  unposting removes the price row too. `get_latest("price_history",
  #{ product: ... })` reads the newest row (or `()` when there is none)
  from a pre-posting snapshot.
- Or write directly: `POST /api/price_history {"product": "...",
  "price": 1300}` (optional `"date"` is the record's period).
- Read the current value: `GET
  /api/registers/price_history/latest?product=<id>` — or ask the AI,
  which has a `get_latest_record` MCP tool for the same thing.

## God-tier core (v0.4.0)

**Exact decimals & FIFO costing** — all money and quantity math in
the engine is `rust_decimal`. Values cross from Rhai and JSON through
their shortest string form, so 0.1 stays 0.1 and 0.1 × 3 is 0.3; the
ledger rounds money to 2 places. Scripts compute totals with `dec()`:

```rhai
let total = dec(0);
total = total + dec(item.quantity) * dec(item.price);
```

A register with `costing: fifo` opens one priced batch per receipt
line and consumes the oldest batches first on every sale, recording
revenue, COGS and profit per document (`GET /api/reports/cogs`, and
`cogs`/`profit` in the post summary). Unposting a sale puts the goods
back into the exact batches they came from; unposting a receipt whose
batches were already sold is refused, like the negative-stock guard.

**Time travel** — `GET /api/reports/stock?as_of=2026-01-15` and `GET
/api/reports/trial-balance?as_of=...` show the state at that moment
(the register rows carry the document's date). `POST
/api/system/repost-from?date=<ISO8601>` unposts every posted document
from that date on (newest first, so FIFO guards pass) and posts them
again (oldest first) — a changed posting script or a corrected past
document flows through to everything after it. A failure stops the
run and reports exactly which document failed and how far it got.

**Hash-chained ledger** — `_audit_log` rows and general-ledger rows
carry `prev_hash` (the previous row's hash, `GENESIS` for the first)
and `row_hash` (SHA-256 over prev_hash + the row's fields, computed
inside the same transaction as the write). `GET
/api/system/verify-integrity` recomputes both chains and returns
`{ok, checked, legacy, broken}` — a tampered row is named by table,
id and what mismatched. Rows written before v0.4.0 have no hashes
and count as `legacy`. A chain detects tampering; it does not prevent
a rewrite of the whole chain — that limit is stated, not hidden.

**Declarative reports (1C SKD analog)** — in `schema.yaml`:

```yaml
reports:
  - name: sales_by_product
    label: Sales by Product
    source: sales_invoice.lines
    group_by: [product]
    metrics:
      - { field: quantity, agg: sum }
      - { field: price, agg: avg }
```

The source is a catalog, document, register or a document's `.lines`;
every identifier is validated at startup, so the generated SQL can
never carry user input. `GET /api/reports/custom/{name}` returns
`{report, columns, rows}`; the UI shows the same table from the menu.

**WASM plugins** — drop a `.wasm` file into `plugins/` next to
`schema.yaml` and it runs on every posting, after the Rhai script and
before any row is written, in a wasmi sandbox: no imports (no host,
network or filesystem), 10M fuel per call. The plugin exports
`memory`, `alloc(size)` and `run(ptr, len)`; the input is
`{"document", "movements", "total"}` and the output is
`{"ok": true}` (optionally with a `"note"`) or
`{"ok": false, "error": "..."}`. A rejecting plugin fails the posting
and the transaction rolls back. Two example plugins written in Rust
live in `plugins-src/` (compiled files in `examples/wasm-plugin/`).

## Modern UI (v0.5.0)

A strict, data-dense interface — no gradients, no heavy shadows, no
emoji. Light mode is white (`#FFFFFF`) with a `#F8FAFC` sidebar, 1px
`#E2E8F0` borders and one blue accent (`#2563EB`); dark mode is deep
zinc (`#09090B` / `#111113`, `#27272A` borders). All numbers, prices,
balances and hashes render in monospace with tabular figures, so
columns align to the millimetre. The design lives in `static/app.css`;
the shell (`static/index.html`) loads no CDN at all — htmx and uPlot
are vendored into `static/vendor/` and embedded into the binary with
rust-embed, so the UI works 100% offline.

**Sidebar, themes, command palette** — a grouped sidebar (Dashboard,
Catalogs, Documents, Registers, Reports, System & Integrity, Jobs)
with single-stroke Lucide-style SVG icons; a dark/light toggle saved
in `localStorage` (also forceable with `?theme=dark`); **Ctrl+K** (or
Cmd+K) opens a command palette over every catalog, document, report
and system action — filter as you type, Enter opens it, including
Verify Integrity.

**Dashboard** — offline uPlot charts (stock by product; revenue vs
COGS vs profit from the FIFO report) and a **Verify Ledger Integrity**
button that calls `/api/system/verify-integrity` and shows
"SHA-256 Chain Verified (N rows)" — or names the broken row.

**Print & CSV** — every document page has a **Print invoice** button
(`GET /ui/documents/{doc}/{id}/print`, `@media print` CSS, exact
Decimal total); every table and report has live search plus **Export
CSV** (`GET /api/{entity}/export.csv` — documents flatten to one row
per line — and `/api/reports/{stock,trial-balance,cogs}/export.csv`,
`/api/reports/custom/{name}/export.csv`).

## Enterprise platform (v1.0.0 — Block 1)

The first block of the v1.0.0 Enterprise build. **223 end-to-end
checks** in `smoke-test.sh`, all passing.

**Visual Configurator** — the schema is editable from the browser at
`/ui/configurator`: add catalogs, documents, enums, fields and print
templates, or replace the whole schema as YAML — and the change is
live immediately, no restart (hot-reload via an `RwLock`-guarded
schema snapshot). `GET /api/configurator/schema` returns the current
YAML plus the parsed schema; the mutation endpoints live under
`POST /api/configurator/...` and `DELETE /api/configurator/{kind}/{name}`.
In RBAC mode the configurator is admin-only.

**Create Based On** — a document can be created from another one:
`POST /api/documents/purchase_order/{id}/create-based-on/sales_invoice`
copies the header (via `field_map`, e.g. `client: supplier`) and the
lines into a fresh draft; the document detail page has a "Create
Sales Invoice" button for it.

**Multi-organization, multi-currency & WMS** — documents carry an
`organization` and a `currency`; `base_currency: UZS` is declared in
`schema.yaml` and the `exchange_rates` register holds the rates, so
ledger entries are always booked in the base currency (a missing rate
means 1). Lines carry `batch_no`, `serial_no`, `expiry_date` and
`bin_location`; FIFO consumption is now **FEFO** (first-expiry,
first-out), listed at `GET /api/reports/batches?product=&warehouse=&days=`.
Products declare `units_in_package`, so a box of 12 posts as 12 base
units at one-twelfth the unit cost.

**Report Designer** — every declarative report opens in the designer
at `/ui/reports/designer/{name}` (or `GET /api/reports/designer/{name}`):
filters on declared columns, a pivot table with totals, a uPlot chart,
drill-down from any row to its document or catalog row, and saved
filter variants (`GET/POST/DELETE
/api/reports/designer/{name}/variants`).

**Print templates** — `print_templates` in `schema.yaml` shape the
invoice page: title, header fields, line fields and footer
(`?template=` picks one; the first template for the document is the
default, otherwise the plain layout).

## Enterprise platform (v1.0.0 — Block 2)

The second block of the v1.0.0 Enterprise build. **275 end-to-end
checks** in `smoke-test.sh`, all passing (13 of them are
live-PostgreSQL checks that run only when `PG_URL` is set in the
environment; without a Postgres server the suite is 262).

**Dual database: SQLite + PostgreSQL** — one engine, two backends,
via `sqlx::Any`. Start with `--db postgres://user:pass@localhost:5432/db`
(or `DATABASE_URL`); the default stays `sqlite:data.db`. All SQL uses
numbered `$1…$N` placeholders (PostgreSQL requires them; SQLite
accepts them). Postgres tables carry a `seq BIGSERIAL` column instead
of `rowid`, and startup creates per-register and audit indexes
automatically. Static assets are served with immutable cache headers.
See [`docs/POSTGRES.md`](docs/POSTGRES.md) for the setup. The backup
job is SQLite-only — on Postgres it records a clean error telling
you to use `pg_dump`.

**1C import** — `POST /api/import/1c` takes 1C exchange data as XML
or CSV (products, counterparties, balances) and posts the balances as
real goods receipts, so stock, FIFO and the ledger are written exactly
as for hand-entered documents. Duplicates are skipped and counted;
unknown products or warehouses land in `errors` without aborting the
import. **Measured benchmark (this VM, release build): 1,000,000
products in 66.73 s (14,986 rows/s); 100 parallel stock-report
requests p50 1.28 s, p95 2.37 s.** Full numbers in
[`BENCHMARKS.md`](BENCHMARKS.md); the runner is `benches/bench-1m.sh`.

**Enterprise security & observability** — a freshly created admin
must change the password at first login (limited token,
`POST /api/change-password`, min 8 chars; admins can reset any user
with `POST /api/users/{username}/reset-password`); TOTP two-factor
auth (`/api/2fa/setup|verify|disable`); row-level security
(`row_filters` on `$user.organization` — list, get-by-id and CSV
export) and field-level security (`hidden_fields` — e.g. hide
`cost_price` from cashiers) declared per role in `schema.yaml`; MCP
token auth (`--mcp-token`) and read-only mode (`--mcp-readonly`);
`GET /health` and Prometheus `GET /metrics`. Property tests
(`cargo test`, proptest) cover FIFO exactness and Decimal invariants.
See [`CONTRIBUTING.md`](CONTRIBUTING.md).

## Enterprise platform (v1.0.0 — Block 3)

The third block of the v1.0.0 Enterprise build. **304 end-to-end
checks** in `smoke-test.sh`, all passing (13 of them are
live-PostgreSQL checks that run only when `PG_URL` is set in the
environment; without a Postgres server the suite is 291).

**Uzbekistan localization** — `examples/uz-enterprise/` is a complete
Uzbek trading company: BHMS chart of accounts, products with MXIK/IKPU
and marking codes, clients with STIR/MFO/bank account, and QQS (VAT)
12% booked by the posting scripts (sale: Dr 1010 / Cr 4010 net +
Dr 1010 / Cr 6410 QQS; receipt: Dr 2910 / Cr 6010 net + Dr 4410 /
Cr 6010 input QQS). ESF documents are generated as Faktura.uz JSON
and soliq.uz XML (`src/esf.rs`) with an unsigned E-imzo detached
PKCS#7 block — real signing needs the signer's ERI key via the
E-imzo plugin/DSS and cannot be done server-side. Payment webhooks
are public (the provider signature is the auth): Click MD5
(`POST /api/payments/click`), Payme JSON-RPC 2.0 with Basic auth
(`POST /api/payments/payme`), Uzum HMAC-SHA256
(`POST /api/payments/uzum`), all recorded in a `_payments` ledger;
`GET /api/payments/bank-client` exports the ledger in 1CClientBankExchange
format, and `src/bank_client.rs` parses that format back. The UI is
translated into Uzbek Latin, Uzbek Cyrillic, Russian and English
(`locales/*.json`, 45 keys each) with a language selector in the
shell that sets a `lang` cookie.

**Ready config packs** — `configs/` ships six runnable business
configs, each with `schema.yaml` + `scripts/` + `README.md`:
Trade+Warehouse, Accounting (BHMS-style chart, QQS-aware invoices),
Payroll (timesheet, salary with PIT 12% + INPS 0.1% + employer
social tax 12%, vacation with 2.3 days/month accrual), CRM (leads,
deals, sales funnel), Production (BOM + production orders) and
Offline POS (barcode products, cash sales, 40-column text receipts
via `src/receipt.rs`). Payroll math lives in `src/payroll.rs`
(pure Decimal functions + unit tests); the Rhai salary script mirrors
the same formulas. Posting a document that returns no movements now
works in schemas without a stock register (ledger-only / record-only
documents); movement maps use the literal `product` key whatever the
stock dimension is named.

**AI Approval Queue & anomaly detector** — AI-created documents are
proposed first, not written: `POST /api/documents/{doc}/propose`
validates the payload exactly like a create (same errors, zero rows
written) and queues it; `GET /api/approval/queue` lists pending and
decided proposals; `POST /api/approval/{id}/approve` writes the
document as a draft, `POST /api/approval/{id}/reject` discards it
(re-deciding is 409). `GET /api/system/anomalies` scans the ledger
for accounting errors: unbalanced trial balance, posted zero-total
documents, duplicate documents, and line prices far from the price
history. See [`docs/approval-anomalies.md`](docs/approval-anomalies.md).

## Enterprise platform (v1.0.0 — Block 4)

The fourth and final block of the v1.0.0 Enterprise build.
**312 end-to-end checks** in `smoke-test.sh`, all passing (13 of
them are live-PostgreSQL checks that run only when `PG_URL` is set
in the environment; without a Postgres server the suite is 299).
`Cargo.toml` is now **1.0.0**.

**Flutter mobile app** — `mobile_flutter/` (package
`com.metaerp.app`, Flutter 3.50.2): Director (stock, trial balance,
SHA-256 integrity badge, revenue/COGS/profit), Warehouse (searchable
stock list + scan-by-input barcode lookup with stock-adjust via
goods receipt), Sales Agent (invoice form from a local cache,
offline queue with per-item synced/failed state + Sync now), and
Settings (server URL, login, theme). Same strict design tokens as
the web UI, zero emoji. `flutter analyze` reports no issues and
`flutter test` passes 25/25 (verified on this VM); no on-device run
and no APK build here — no Android SDK on the VM, APK builds via
GitHub Actions. Barcode scanning is scan-by-input (no camera).
See [`mobile_flutter/README.md`](mobile_flutter/README.md).

**Developer ecosystem** — `GET /api/openapi.json` serves an OpenAPI
3.0.3 document generated from the live schema (every catalog,
document, register, enum and report, plus the fixed system
endpoints); `GET /api/docs` is an interactive, fully offline
try-it page (hand-rolled HTML + vanilla JS, no CDN). Both are
readable by any logged-in user. SDK clients in `sdk/`: Python
(zero-dependency, urllib), TypeScript (fetch-based, typed) and Dart
(zero-dependency, `dart:io` — works in Dart CLI and Flutter), each
with a README and tests; see [`docs/sdk.md`](docs/sdk.md). No SDK
is published to any registry — copy/path install for now.

**Plugin install** — `./meta-erp plugin install <dir|.wasm|URL>`
validates a `plugin.toml` manifest, verifies the `.wasm` compiles
under wasmi, then installs into `plugins/<name>/` next to the
schema file; `plugin list` / `plugin uninstall` manage them. The
standard is [`docs/plugin-manifest.md`](docs/plugin-manifest.md)
(name `[a-z0-9-]`, semver version, `entrypoint` = `<name>.wasm`,
`engine = "meta-erp-plugin-v1"`, empty `permissions`, only the
`"post"` hook). `.zip` URLs are not supported (no `zip` crate in
the lockfile — unpack by hand). Example:
`examples/plugin-hello/` (real `hello.wasm` built from its cdylib
source). Install also writes a `plugins/<name>.wasm` copy because
the startup loader only scans top-level `*.wasm`.

## Production hardening (v0.3.0)

**SQLite tuning & auto-migration** — on connect the engine sets
`journal_mode = WAL`, `synchronous = NORMAL`, `busy_timeout = 5000`
and `foreign_keys = ON` (WAL is persistent; the other three are set on
every pool connection). A field added to `schema.yaml` later appears in
an existing database automatically: startup compares
`PRAGMA table_info` with the schema and `ALTER TABLE ... ADD COLUMN`s
the missing columns — no manual migration, no data loss.

**Double-entry accounting** — declare a chart of accounts and a
register with `type: accounting`:

```yaml
chart_of_accounts:
  - { code: "1010", name: Cash }
  - { code: "2910", name: Inventory }
  - { code: "4010", name: Revenue }

registers:
  - name: general_ledger
    type: accounting
    dimensions:
      - { name: account, type: string }
    resources:
      - { name: debit, type: number }
      - { name: credit, type: number }
```

A posting script writes with `post_entry("2910", "1010", amount,
"memo")` — one debit row and one credit row, in the same transaction,
tagged with the source document (unposting removes them). Unknown
accounts and non-positive amounts fail the posting (400) and roll it
back. `GET /api/reports/trial-balance` returns per-account debit,
credit and balance (they always sum to zero), with a matching UI page.

**Optimistic concurrency & audit trail** — every catalog and document
row carries `_version` (INTEGER, starts at 1; added to old tables by
the auto-migration). `PUT /api/{entity}/{id}` requires the `_version`
the client read: a stale version is `409 Conflict`, a match updates
the row (only the fields present in the body change) and bumps
`_version` by 1. Posted documents cannot be edited or deleted (unpost
them first). Every create, update and delete — via the API, the UI
forms or MCP — writes a row to `_audit_log` (user, time, action, JSON
diff `old_value` vs `new_value`); `GET /api/audit/{entity}/{id}`
reads one row's trail, newest first.

**Transactional outbox & webhooks** — declare `webhooks:` in
`schema.yaml` (`event` + `url`; event `"*"` matches all). A posting
script calls `emit_event("sales_invoice.posted", #{...})` — the event
is written to `_outbox` inside the same transaction as the posting, so
a rolled-back posting emits nothing and a committed one never loses
its event. A background worker polls the outbox every 5 s and POSTs
each pending event as JSON to its webhook URL (reqwest + pure-Rust
rustls, no OpenSSL at runtime). A 2xx marks it `sent`; any failure
increments `attempts`, records `last_error` and retries with backoff
(30 s × attempts, capped at 1 h). `GET /api/outbox` lists the rows;
`POST /api/outbox/deliver` runs one pass right now. See
`examples/webhook-shop/` (sales → one URL, receipts → another).

## Features

- **Schema-driven** — catalogs, documents, registers and lines are defined
  in YAML; SQLite tables are created from it automatically.
- **ACID document posting** — a document is a draft until posted; posting
  runs the Rhai script and writes register movements in one SQLite
  transaction. Any error (insufficient stock, script throw) rolls
  everything back.
- **Unposting with protection** — unpost deletes exactly that document's
  movements, and refuses if it would drive stock negative.
- **Tabular sections** — multi-line documents (a sales invoice with many
  products), with a **+ Add Row** button in the UI.
- **Dynamic CRUD API** — `GET/POST /api/{entity}` for every object in the
  schema, case-insensitive, no handlers to write.
- **Enums** — closed value sets in `schema.yaml`
  (`type: enum, enum: payment_method`); validated on every write path,
  rendered as `<select>` dropdowns in the UI, visible to AI via
  `get_schema`.
- **Information registers** — alongside accumulation registers (stock),
  `type: information` registers hold current values and history (prices,
  exchange rates). Written by posting scripts (`write_info`) or directly
  via the API; read with `GET /api/registers/{name}/latest` or the
  `get_latest_record` MCP tool.
- **Auto-generated HTMX UI** — menu, tables, add-forms (references and
  enums become `<select>`), document detail with lines, Post/Unpost buttons, Dashboard
  with stock cards, toast notifications.
- **Built-in MCP server** — AI agents (Cursor, Claude Desktop, Windsurf)
  can read the schema, list records, check stock, read the latest price,
  and create + post documents from natural language.
- **Auth & RBAC** — declare `roles:` in `schema.yaml` (e.g. `admin`
  with `*` / `*`, `cashier` with products read + sales invoices only).
  Login at `/login` (cookie session) or `POST /api/login`
  (`Authorization: Bearer <token>`); forbidden actions return 403.
  Passwords are Argon2 hashes in `_users`. **No `roles:` = open mode**
  (backward compatible). MCP mode is a trusted local channel, no auth.
  Default users are `admin/admin` and `cashier/cashier` — **change the
  passwords after the first login** (they are seeded only for roles the
  schema defines).
- **Scheduled jobs** — declare `jobs:` in `schema.yaml`: a `backup`
  job (`VACUUM INTO` a timestamped copy in `backups/`, no server stop)
  or a `script` job (a read-only Rhai script, e.g. low-stock check).
  Every run is recorded in `_job_runs` and visible in the UI's
  **Scheduled jobs** page; `GET /api/jobs`, `POST /api/jobs/<name>/run`.
- **Double-entry accounting** — a chart of accounts + a
  `type: accounting` register; posting scripts write with
  `post_entry(debit, credit, amount, memo)`; `GET
  /api/reports/trial-balance` (balances always sum to zero).
- **Optimistic concurrency & audit trail** — `_version` on every
  catalog/document row; `PUT` needs the version just read (stale =
  `409 Conflict`); every create/update/delete lands in `_audit_log`
  with a JSON diff (`GET /api/audit/{entity}/{id}`).
- **Transactional outbox & webhooks** — `emit_event(topic, payload)`
  in posting scripts; the outbox worker POSTs each event to the
  subscribed webhook URLs with retry + backoff (`GET /api/outbox`,
  `POST /api/outbox/deliver`).
- **SQLite production tuning** — WAL + `synchronous = NORMAL` +
  `busy_timeout = 5000` + `foreign_keys = ON`; new schema fields
  migrate onto existing databases automatically.
- **Exact decimal arithmetic & FIFO costing** — every money and
  quantity calculation in the engine uses `rust_decimal`, never f64
  (0.1 × 3 is 0.3, never 0.30000000000000004); scripts get a `dec()`
  type for exact totals. A register with `costing: fifo` tracks every
  receipt as a priced batch and computes COGS + profit on every sale
  (`GET /api/reports/cogs`); unposting restores the exact batches.
- **Time travel & chronological re-posting** — `?as_of=<ISO8601>` on
  the stock report and the trial balance shows the state at any moment
  in history; `POST /api/system/repost-from?date=...` recomputes every
  posted document from that date on (unpost newest-first, post
  oldest-first), so a changed rule flows through.
- **Hash-chained ledger** — every `_audit_log` and general-ledger row
  carries `prev_hash` + `row_hash` (SHA-256); `GET
  /api/system/verify-integrity` recomputes the whole chain and names
  any tampered row.
- **Declarative reports** — declare `reports:` in `schema.yaml`
  (source, group_by, metrics: sum/avg/count/min/max); the engine
  generates safe parameterized SQL — no user SQL anywhere — and serves
  `GET /api/reports/custom/{name}` plus a UI table.
- **WASM plugins** — pure-Rust wasmi runtime: drop a `.wasm` file
  into `plugins/` and it runs sandboxed (no imports, fuel-limited) on
  every posting, after Rhai and before any write; `{"ok": false}`
  rejects the posting. See `examples/wasm-plugin/` (two plugins
  written in Rust).
- **Real-world templates** — `examples/retail-shop` (with customer
  returns), `examples/service-center` (spare parts; its register's item
  dimension is `part`, proving the engine is generic),
  `examples/rbac-shop` (roles + jobs enabled: admin/admin and
  cashier/cashier) and `examples/webhook-shop` (sales and receipts
  posted to two webhook URLs).
- **Demo data** — `--seed` fills an empty database with a small shop.
- **Tiny** — ~10.3 MB single release binary, no system dependencies.

## AI & MCP Integration

The same binary is an MCP server (Model Context Protocol) over stdio —
pure Rust, JSON-RPC 2.0, no extra dependencies:

```bash
./meta-erp --mcp
```

### Cursor (`~/.cursor/mcp.json`)

```json
{
  "mcpServers": {
    "meta-erp": {
      "command": "/path/to/meta-erp",
      "args": ["--mcp"],
      "cwd": "/path/to/meta-erp"
    }
  }
}
```

### Claude Desktop (`claude_desktop_config.json`)

```json
{
  "mcpServers": {
    "meta-erp": {
      "command": "/path/to/meta-erp",
      "args": ["--mcp"],
      "cwd": "/path/to/meta-erp"
    }
  }
}
```

### What the AI can do

| Tool | Description |
|---|---|
| `get_schema` | Learn the business model (catalogs, documents, registers, enums, chart of accounts) |
| `list_records` | Read any catalog/document (resolves names to IDs) |
| `create_and_post_document` | Create + post a document in one call |
| `get_stock_balance` | Current balances per product × warehouse |
| `get_latest_record` | Newest record of an information register (e.g. current price) |

Example session:

> **You:** 5 ta Laptop sotildi
> **AI:** *(calls `list_records` to resolve "Laptop" → id, then
> `create_and_post_document` with a sales invoice)* — "Sold 5 Laptops to
> Globex Ltd. Stock left: 3."

## Examples

```bash
# Retail shop (with customer returns)
DATABASE_URL=sqlite:retail.db cargo run -- examples/retail-shop/schema.yaml

# Service center (spare parts; item dimension is `part`)
DATABASE_URL=sqlite:service.db cargo run -- examples/service-center/schema.yaml
```

See [`examples/README.md`](examples/README.md) for the full walkthroughs.

## API

| Endpoint | What it does |
|---|---|
| `GET /api/{entity}` | All rows as JSON (case-insensitive) |
| `GET /api/{entity}/{id}` | One row; documents include `lines` |
| `POST /api/{entity}` | Insert a row (documents accept `"lines": [...]`; information registers accept direct writes) |
| `PUT /api/{entity}/{id}` | Update a row (partial: only the fields in the body change); `_version` is required — stale version is `409 Conflict` |
| `DELETE /api/{entity}/{id}` | Delete a catalog row or a draft document (posted documents: unpost first) |
| `GET /api/audit/{entity}/{id}` | The audit trail of one row (newest first: action, user, time, JSON diff) |
| `POST /api/documents/{doc}/{id}/post` | Post: run the Rhai script, write movements, mark posted |
| `POST /api/documents/{doc}/{id}/unpost` | Unpost: delete the document's movements, mark draft |
| `GET /api/reports/stock` | Current balances (`SUM(quantity)` by item × warehouse); `?as_of=<ISO8601>` for a moment in history |
| `GET /api/reports/trial-balance` | Per-account debit, credit and balance (balances sum to zero); `?as_of=<ISO8601>` |
| `GET /api/reports/cogs` | FIFO costing: every sale's revenue, COGS and profit, plus totals |
| `GET /api/reports/custom/{name}` | A declarative report from schema.yaml (`{report, columns, rows}`) |
| `GET /api/reports/designer/{name}` | The same report with filters (`?filter_<col>=`), pivot, chart and drill-down |
| `GET/POST/DELETE /api/reports/designer/{name}/variants[/{id}]` | Saved filter variants for a report |
| `GET /api/reports/batches` | WMS batches in FEFO order (`?product=&warehouse=&days=`) |
| `POST /api/documents/{doc}/{id}/create-based-on/{target}` | Create a fresh draft of `target` from this document |
| `GET /api/configurator/schema` | The current schema.yaml text + parsed schema |
| `POST /api/configurator/schema` | Replace the whole schema (`{"yaml": ...}`) — validated, saved, hot-reloaded |
| `POST /api/configurator/catalog\|document\|enum\|field\|template` | Add one schema item (JSON or form) |
| `DELETE /api/configurator/{kind}/{name}` | Remove a catalog, document, enum or template from the schema |
| `POST /api/import/1c` | 1C exchange import (XML/CSV: catalogs, counterparties, balances) — `?format=xml\|csv`, `?section=products\|clients\|balances`, `?supplier=` |
| `POST /api/documents/{doc}/propose` | Propose an AI-created document for approval (validated, nothing written) — `{queue_id, status: "pending"}` |
| `GET /api/approval/queue` | The approval queue, pending + decided, newest first |
| `POST /api/approval/{id}/approve` | Approve: writes the document as a draft (201) |
| `POST /api/approval/{id}/reject` | Reject with an optional `{reason}` (nothing written) |
| `GET /api/system/anomalies` | Accounting-error detector: `{checked, anomalies: [{kind, severity, document?, detail}]}` |
| `POST /api/payments/click` | Click SHOP API webhook (MD5 signature) — prepare + complete |
| `POST /api/payments/payme` | Payme Merchant API webhook (JSON-RPC 2.0, Basic auth) |
| `POST /api/payments/uzum` | Uzum webhook (HMAC-SHA256 over the raw body) |
| `GET /api/payments/bank-client` | Bank-Client 1C-format export of the `_payments` ledger (`?from=&to=`) |
| `GET /api/openapi.json` | OpenAPI 3.0.3 document generated from the live schema |
| `GET /api/docs` | Interactive API docs page (offline, try-it per endpoint) |
| `POST /api/system/repost-from?date=<ISO8601>` | Recompute every posted document from that date on (unpost → post, chronological) |
| `GET /api/system/verify-integrity` | Recompute the hash chains: `{ok, checked, legacy, broken}` |
| `GET /api/outbox` | The outbox rows, newest first |
| `POST /api/outbox/deliver` | Run one webhook delivery pass now (`{delivered, failed, pending}`) |
| `GET /api/registers/{name}/latest?{dimension}={value}` | Newest record of an information register for the filter |
| `GET /api/schema` | The loaded metadata as JSON |
| `POST /api/login` | Log in: `{"username", "password"}` → `{token, username, role}` (a fresh admin's first login returns `must_change_password: true` + a limited token; TOTP users need `totp_code`) |
| `POST /api/change-password` | Change your own password (`{"old_password", "new_password"}` — min 8 chars); the only call a limited first-login token may make |
| `POST /api/users/{username}/reset-password` | Admin resets a user's password (re-arms the forced password change) |
| `POST /api/2fa/setup` | Start TOTP 2FA → `{secret, otpauth_url}` |
| `POST /api/2fa/verify` | Enable TOTP with a code (`{"code"}`) |
| `POST /api/2fa/disable` | Disable TOTP (`{"password"}`) |
| `GET /health` | `{status, db, version}` |
| `GET /metrics` | Prometheus text: `meta_erp_uptime_seconds`, `meta_erp_info{version}`, `meta_erp_db_backend{backend}` |
| `GET /api/jobs` | Scheduled jobs with each job's latest run |
| `POST /api/jobs/{name}/run` | Run a job now (200 with `{job, status, output, run}`) |
| `GET /ui/dashboard` | Dashboard (counts + stock cards) |
| `GET /ui/jobs` | Scheduled jobs page (jobs + run history) |

## Development

```bash
cargo run                    # web UI on http://localhost:3000
cargo run -- --seed          # ...with demo data
./meta-erp --mcp             # MCP server over stdio
./smoke-test.sh              # full end-to-end suite (312 checks) — must pass
cargo build --release        # ~10.3 MB binary
```

The rules for adding a new business module (Cash, Payroll, CRM) live in
[`AGENTS.md`](AGENTS.md) — read it before changing anything. The short
version: add objects to `schema.yaml`, add one Rhai script per document,
add smoke-test checks.

### Publishing your own release

```bash
git tag v0.1.0
git push origin main --tags
```

Pushing a `v*` tag triggers [`.github/workflows/release.yml`](.github/workflows/release.yml),
which builds Linux (x86_64), Windows (x86_64) and macOS (aarch64 + x86_64)
binaries and attaches them to the GitHub Release — each packaged with
`schema.yaml`, `scripts/`, `examples/` and docs — plus the Android APK
(`app-release.apk`, built from `mobile_flutter/` with Flutter 3.50.2).
Every push also runs [CI](.github/workflows/ci.yml) (`cargo test` +
`./smoke-test.sh`, and a Flutter job: `flutter analyze` + `flutter test`
in `mobile_flutter/`).

## License

Dual-licensed under MIT ([LICENSE-MIT](LICENSE-MIT)) and Apache 2.0
([LICENSE-APACHE](LICENSE-APACHE)).
