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
cargo build --release              # release binary (target ~20 MB, currently ~4.4 MB)
```

`DATABASE_URL=sqlite:other.db` overrides the database file.

## Architecture (one file per concern)

| File | Owns |
|---|---|
| `schema.yaml` | The whole business model: catalogs, documents, registers. Tables are created from it. |
| `src/metadata.rs` | Schema structs, `resolve_entity` (case-insensitive), `stock_register` |
| `src/db.rs` | Pool, `init_from_schema` (+ migrations), generic CRUD, `row_to_json`, `stock_report` |
| `src/api.rs` | REST handlers (`ApiState` carries schema + pool + scripts dir) |
| `src/ui.rs` | HTMX fragments (menu, tables, forms, dashboard) |
| `src/posting.rs` | Post/unpost: Rhai script + movements + transaction + safety nets |
| `src/mcp.rs` | MCP server over stdio (5 tools) |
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
  The same applies to `rhai::Map`/`Dynamic`: the `write_info` queue
  (which holds `rhai::Map`s) is created *inside* the eval block and only
  plain JSON leaves it — an `Arc<Mutex<Vec<(String, rhai::Map)>>>` held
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
