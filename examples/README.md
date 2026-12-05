# examples/ — ready business configurations

Five complete configs. Each is a `schema.yaml` + `scripts/*.rhai` + README
— copy one as the starting point for a new business, or run it as-is:

| Config | What it is | Interesting bit |
|---|---|---|
| [retail-shop/](retail-shop/) | Small shop + warehouse | Adds a third document: **customer return** (stock back in) |
| [service-center/](service-center/) | Service/repair center + spare parts | The stock register's item dimension is **`part`**, not `product` — the engine is generic |
| [rbac-shop/](rbac-shop/) | Same shop, with **roles + jobs** | RBAC (`admin` / `cashier`) and scheduled jobs (hourly backup, low-stock check every 5 s for the demo) |
| [webhook-shop/](webhook-shop/) | Same shop, with **webhooks** | `emit_event` in the posting scripts + a `webhooks:` block: sales go to one URL, receipts to another; the outbox worker POSTs each event with retry + backoff |
| [wasm-plugin/](wasm-plugin/) | Two **WASM plugins** (compiled) | `allow-all.wasm` approves every posting; `reject-expensive.wasm` rejects totals over 1000. Copy one into `plugins/` next to a `schema.yaml`; sources in `plugins-src/`, rebuild guide in its README |

## Run one

```bash
DATABASE_URL=sqlite:retail.db cargo run -- examples/retail-shop/schema.yaml
# or
DATABASE_URL=sqlite:service.db cargo run -- examples/service-center/schema.yaml
# or (RBAC demo: browser redirects to /login; default users admin/admin, cashier/cashier)
DATABASE_URL=sqlite:rbac.db PORT=3004 cargo run -- --seed examples/rbac-shop/schema.yaml
```

Scripts live next to the schema file (`{config}/scripts/`), so the
examples work without any code changes. The smoke test (`./smoke-test.sh`)
runs all three configs end-to-end.

## Make your own

1. Copy `retail-shop/` to `examples/my-business/` and edit `schema.yaml`.
2. Add one Rhai script per document in `scripts/` — copy
   `scripts/sales_invoice.rhai` as the template.
3. Run it: `cargo run -- examples/my-business/schema.yaml`.

Rules for new configs live in the repo-root `AGENTS.md` (and
`.cursorrules` for Cursor users).
