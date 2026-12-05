<div align="center">

# meta-erp

### A ~5 MB, zero-dependency, schema-driven ERP & Business Logic engine in Rust — with a built-in MCP server

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![Rust](https://img.shields.io/badge/rust-stable-orange.svg)](https://www.rust-lang.org/)
[![Binary](https://img.shields.io/badge/binary-4.5%20MB-blue.svg)](#quickstart)
[![CI](https://github.com/firdavss-09/meta-erp/actions/workflows/ci.yml/badge.svg)](https://github.com/firdavss-09/meta-erp/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/firdavss-09/meta-erp)](https://github.com/firdavss-09/meta-erp/releases)

**The 1C:Enterprise business architecture (Catalog → Document → Register) —
rebuilt as a single binary. No PostgreSQL, no Docker, no setup. Define your
business in YAML, and get a web UI, a REST API, and an AI agent interface
for free.**

[Quickstart](#quickstart-30-seconds) · [Why meta-erp?](#why-meta-erp) ·
[AI & MCP](#ai--mcp-integration) · [Examples](#examples)

</div>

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
| Size | Hundreds of MB | Hundreds of MB | GBs | **~5 MB** |
| License | Proprietary, expensive | Open Core (paid modules) | Proprietary | **MIT** |
| Business logic | Built-in language | Python modules | Custom code | **YAML metadata + Rhai scripts** |
| Database | External (MS SQL / PG) | PostgreSQL | External | **Embedded SQLite, one file** |
| AI integration | None | None | None | **Built-in MCP server** |
| New module | Configurator, hours | Code a module | A project | **Edit `schema.yaml`, done** |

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
- **Real-world templates** — `examples/retail-shop` (with customer
  returns), `examples/service-center` (spare parts; its register's item
  dimension is `part`, proving the engine is generic) and
  `examples/rbac-shop` (roles + jobs enabled: admin/admin and
  cashier/cashier).
- **Demo data** — `--seed` fills an empty database with a small shop.
- **Tiny** — ~5 MB release binary, zero external dependencies.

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
| `get_schema` | Learn the business model (catalogs, documents, registers, enums) |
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
| `POST /api/documents/{doc}/{id}/post` | Post: run the Rhai script, write movements, mark posted |
| `POST /api/documents/{doc}/{id}/unpost` | Unpost: delete the document's movements, mark draft |
| `GET /api/reports/stock` | Current balances (`SUM(quantity)` by item × warehouse) |
| `GET /api/registers/{name}/latest?{dimension}={value}` | Newest record of an information register for the filter |
| `GET /api/schema` | The loaded metadata as JSON |
| `POST /api/login` | Log in: `{"username", "password"}` → `{token, username, role}` |
| `GET /api/jobs` | Scheduled jobs with each job's latest run |
| `POST /api/jobs/{name}/run` | Run a job now (200 with `{job, status, output, run}`) |
| `GET /ui/dashboard` | Dashboard (counts + stock cards) |
| `GET /ui/jobs` | Scheduled jobs page (jobs + run history) |

## Development

```bash
cargo run                    # web UI on http://localhost:3000
cargo run -- --seed          # ...with demo data
./meta-erp --mcp             # MCP server over stdio
./smoke-test.sh              # full end-to-end suite (92 checks) — must pass
cargo build --release        # ~5 MB binary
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
`schema.yaml`, `scripts/`, `examples/` and docs. Every push also runs
[CI](.github/workflows/ci.yml) (`cargo test` + `./smoke-test.sh`).

## License

Dual-licensed under MIT ([LICENSE-MIT](LICENSE-MIT)) and Apache 2.0
([LICENSE-APACHE](LICENSE-APACHE)).
