# POS Offline

An offline cash register — ready to run, no code changes needed.
Products with barcodes, a cash sale document that moves stock and
books cash, and a 40-column text receipt.

## Run

```bash
DATABASE_URL=sqlite:pos.db PORT=3032 ./meta-erp configs/pos-offline/schema.yaml
# open http://localhost:3032
```

Boots empty — `--seed` only knows the shop schema, so create records
with the API as below. "Offline" means the register needs no network
at all: the whole engine is one local binary with an embedded
database. There is no cloud sync in this pack — a sale posted here
lives in this database only; syncing registers to a central server is
a follow-up, not part of this pack.

## What's in it

- **Catalogs:** products (code, name, price, barcode), cashiers,
  warehouses.
- **Documents:** goods_receipt (stock in, writes price_history),
  cash_sale (stock out, throws on shortage, ledger Dr 1010 / Cr 9010).
- **Registers:** stock (FIFO costing), price_history (information,
  periodic), general_ledger (accounting).
- **Reports:** sales_by_product.

## Barcode lookup

The till scans a barcode and resolves it against the products
catalog: `GET /api/products`, match the `barcode` field. The same
match exists as a pure function — `find_by_barcode` in
`src/receipt.rs` (exact match, stray whitespace on the scan ignored,
`None` for an unknown barcode).

## Receipt

The paper receipt is formatted by `receipt_text` in `src/receipt.rs`
— a pure function producing a 40-column plain-text receipt (58 mm
thermal paper). Text only: **no ESC/POS bytes** — a real printer
driver feeds this text to the printer as-is, or wraps it in ESC/POS
commands itself. Sample output for a 1,250.00 cash sale (tendered
1,500.00), exactly as the function produces it:

```
              Corner Shop
        Tashkent, Amir Temur 12
----------------------------------------
Cashier: Nodira         2026-12-07 10:15
----------------------------------------
Laptop
1 x 1200.00                      1200.00
Mouse
2 x 25.00                          50.00
----------------------------------------
TOTAL                            1250.00
Payment: Cash
Tendered                         1500.00
Change                            250.00
----------------------------------------
        Thank you for shopping!
```

## Example flow

```bash
# 1. Warehouse, cashier, a product with a barcode
curl -s -X POST localhost:3032/api/warehouses -H 'Content-Type: application/json' \
  -d '{"name":"Shop"}'
curl -s -X POST localhost:3032/api/cashiers -H 'Content-Type: application/json' \
  -d '{"name":"Nodira"}'
curl -s -X POST localhost:3032/api/products -H 'Content-Type: application/json' \
  -d '{"code":"P-001","name":"Laptop","price":1200,"barcode":"4780001234567"}'

# 2. Barcode lookup: list products, match the barcode
curl -s localhost:3032/api/products

# 3. Receive 10 laptops, then post
curl -s -X POST localhost:3032/api/goods_receipt -H 'Content-Type: application/json' \
  -d '{"warehouse":"<WH_ID>","supplier":"Supplier LLC","lines":[{"product":"<PRODUCT_ID>","quantity":10,"price":1200}]}'
curl -s -X POST localhost:3032/api/documents/goods_receipt/<DOC_ID>/post

# 4. Sell 1 laptop for cash, then post — balance ends at 9
curl -s -X POST localhost:3032/api/cash_sale -H 'Content-Type: application/json' \
  -d '{"warehouse":"<WH_ID>","cashier":"<CASHIER_ID>","payment_method":"cash","lines":[{"product":"<PRODUCT_ID>","quantity":1,"price":1200}]}'
curl -s -X POST localhost:3032/api/documents/cash_sale/<DOC_ID>/post
curl -s localhost:3032/api/reports/stock
```
