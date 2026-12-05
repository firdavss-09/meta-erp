# Retail Shop

A small shop + warehouse, ready to run — no code changes needed.

## Run

```bash
DATABASE_URL=sqlite:retail.db cargo run -- examples/retail-shop/schema.yaml
# open http://localhost:3000
```

## What's in it

- **Catalogs:** products (code, name, category, price, barcode), customers
  (name, phone, discount), suppliers, warehouses.
- **Documents:** goods receipt (stock in), sales invoice (stock out),
  **customer return** (stock back in — a return can never fail on stock).
- **Register:** stock (product × warehouse → quantity).

## Try it

```bash
# 1. Create a product, a customer and a warehouse
curl -s -X POST localhost:3000/api/products -H 'Content-Type: application/json' \
  -d '{"code":"P-001","name":"Laptop","category":"Electronics","price":1200,"barcode":"1234567890123"}'
# ... customers, warehouses the same way ...

# 2. Receive 10 laptops, then post
curl -s -X POST localhost:3000/api/goods_receipt -H 'Content-Type: application/json' \
  -d '{"warehouse":"<WAREHOUSE_ID>","supplier":"<SUPPLIER_ID>","lines":[{"product":"<PRODUCT_ID>","quantity":10,"price":1200}]}'
curl -s -X POST localhost:3000/api/documents/goods_receipt/<DOC_ID>/post

# 3. Sell 2, then return 1 — balance ends at 9
curl -s localhost:3000/api/reports/stock
```

Or use the MCP tools from an AI client — `./meta-erp --mcp
examples/retail-shop/schema.yaml` — and say "5 ta Laptop sotildi".
