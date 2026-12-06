# Trade + Warehouse

A trading company, ready to run — no code changes needed. Products,
clients and warehouses; goods receipt (stock in) and sales invoice
(stock out) with FIFO costing, price history and a double-entry ledger.

## Run

```bash
DATABASE_URL=sqlite:trade.db PORT=3032 ./meta-erp --seed configs/trade-warehouse/schema.yaml
# open http://localhost:3032
```

`--seed` creates 6 products, 2 warehouses, 3 clients, one posted goods
receipt and one posted sales invoice (Laptop ends at 8 in Main). This
is the one pack `--seed` knows — the other packs boot empty and are
filled with the `curl` flows in their READMEs.

## What's in it

- **Catalogs:** products (code, name, price, unit, units_in_package),
  clients (name, phone), warehouses (name).
- **Documents:** goods_receipt (stock in, writes price history + ledger
  Dr 2910 / Cr 1010), sales_invoice (stock out, throws on insufficient
  stock, ledger Dr 1010 / Cr 4010).
- **Registers:** stock (FIFO costing — COGS + profit at
  `GET /api/reports/cogs`), price_history (information, periodic),
  general_ledger (accounting — `GET /api/reports/trial-balance`).
- **Reports:** sales_by_product, stock_by_warehouse (pivot + chart +
  drill-down via the report designer).

## Example flow

```bash
# 1. Receive 10 laptops, then post
curl -s -X POST localhost:3032/api/goods_receipt -H 'Content-Type: application/json' \
  -d '{"warehouse":"<WAREHOUSE_ID>","supplier":"<SUPPLIER_ID>","lines":[{"product":"<PRODUCT_ID>","quantity":10,"price":1200}]}'
curl -s -X POST localhost:3032/api/documents/goods_receipt/<DOC_ID>/post

# 2. Sell 2 — balance ends at 8
curl -s -X POST localhost:3032/api/sales_invoice -H 'Content-Type: application/json' \
  -d '{"warehouse":"<WAREHOUSE_ID>","client":"<CLIENT_ID>","payment_method":"cash","lines":[{"product":"<PRODUCT_ID>","quantity":2,"price":1500}]}'
curl -s -X POST localhost:3032/api/documents/sales_invoice/<DOC_ID>/post

# 3. Check stock, trial balance and COGS
curl -s localhost:3032/api/reports/stock
curl -s localhost:3032/api/reports/trial-balance
curl -s localhost:3032/api/reports/cogs
```

IDs come from the create responses (or `GET /api/products`,
`GET /api/warehouses`, `GET /api/clients`). Selling more than the
balance fails with `Omborda tovar yetarli emas` and rolls back.
