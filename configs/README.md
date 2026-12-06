# Ready-made config packs

Six self-contained business configurations for meta-erp. Each pack is
one directory with a `schema.yaml` (the whole business model), a
`scripts/` directory (one Rhai posting script per document) and a
`README.md` (what it is, how to run it, one example flow). No code
changes are needed to run any of them — the API, UI and MCP tools are
generated from the schema.

| Pack | What it is |
| --- | --- |
| [trade-warehouse](trade-warehouse/) | Trading company: products/clients/warehouses, goods receipt + sales invoice, FIFO stock, price history, ledger |
| [accounting](accounting/) | Double-entry bookkeeping on a simplified BHMS chart, QQS-aware postings, trial balance |
| [payroll](payroll/) | Employees, departments, timesheet + salary + vacation (PIT 12%, INPS 0.1%, social tax 12%) |
| [crm](crm/) | Leads, clients, deals, interactions, sales funnel report |
| [production](production/) | Materials, bill of materials, production orders consuming materials and producing finished goods |
| [pos-offline](pos-offline/) | Offline POS cash register: barcode products, cash sales, 40-column text receipts |

## How to run any pack

Build once from the repo root:

```bash
cargo build
```

Then start a pack (each pack gets its own database file; use a
different `PORT` if you run several at once):

```bash
DATABASE_URL=sqlite:<pack>.db PORT=3032 ./target/debug/meta-erp --seed configs/<pack>/schema.yaml
# open http://localhost:3032
```

`--seed` only knows the shop schema, so it actually seeds just
**trade-warehouse** (6 products, 2 warehouses, 3 clients, one posted
receipt and one posted invoice). The other five packs boot empty —
create their records with the API; each pack README shows the exact
`curl` flow, including posting one document end-to-end.

## Notes

- **Payroll numbers** come from the engine module `src/payroll.rs`
  (pure Decimal functions + unit tests). The payroll pack's Rhai
  scripts implement the same formulas — keep the two in sync. Rates
  (PIT 12%, INPS 0.1%, social tax 12%, 21 calendar days of annual
  leave) are cited in `src/payroll.rs` with the caveat to verify them
  against the current Tax Code and Labour Code before production use.
- **POS receipts** come from `src/receipt.rs` (`receipt_text` — a pure
  function producing a 40-column plain-text receipt, plus
  `find_by_barcode`). Text only, no ESC/POS bytes.
- **Honest limits, per pack:** production costs finished goods at 0
  (no purchase price exists for them); POS has no cloud sync — a sale
  lives in the local database only. Both are documented in the pack
  READMEs as follow-ups.
