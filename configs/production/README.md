# Production

Materials in, finished goods out — ready to run, no code changes
needed. One `items` catalog holds both materials and finished goods
(`kind: material / finished_good`), so a single stock register covers
the whole flow.

## Run

```bash
DATABASE_URL=sqlite:production.db PORT=3032 ./meta-erp configs/production/schema.yaml
# open http://localhost:3032
```

Boots empty — `--seed` only knows the shop schema, so create records
with the API as below.

## What's in it

- **Catalogs:** items (code, name, kind material/finished_good, unit,
  price), warehouses.
- **Documents:** goods_receipt (materials in, writes price_history),
  bill_of_materials (what one unit of a finished good needs —
  record only), production_order (consumes materials FIFO, produces
  finished goods; throws on material shortage and rolls back).
- **Registers:** stock (FIFO costing), price_history (information,
  periodic).
- **Reports:** stock_by_item, materials_used.

## Example flow — make 5 wooden chairs from 10 planks each

```bash
# 1. Warehouse, 1 plank item (material) and 1 chair item (finished good)
curl -s -X POST localhost:3032/api/warehouses -H 'Content-Type: application/json' \
  -d '{"name":"Main"}'
curl -s -X POST localhost:3032/api/items -H 'Content-Type: application/json' \
  -d '{"code":"M-PLANK","name":"Wood plank","kind":"material","unit":"pcs","price":50000}'
curl -s -X POST localhost:3032/api/items -H 'Content-Type: application/json' \
  -d '{"code":"F-CHAIR","name":"Wooden chair","kind":"finished_good","unit":"pcs","price":400000}'

# 2. Receive 100 planks, then post
curl -s -X POST localhost:3032/api/goods_receipt -H 'Content-Type: application/json' \
  -d '{"warehouse":"<WH_ID>","supplier":"Timber LLC","lines":[{"item":"<PLANK_ID>","quantity":100,"price":50000}]}'
curl -s -X POST localhost:3032/api/documents/goods_receipt/<DOC_ID>/post

# 3. Bill of materials: 1 chair needs 10 planks, then post (record only)
curl -s -X POST localhost:3032/api/bill_of_materials -H 'Content-Type: application/json' \
  -d '{"product":"<CHAIR_ID>","lines":[{"material":"<PLANK_ID>","quantity":10}]}'
curl -s -X POST localhost:3032/api/documents/bill_of_materials/<DOC_ID>/post

# 4. Produce 5 chairs (consumes 50 planks), then post
curl -s -X POST localhost:3032/api/production_order -H 'Content-Type: application/json' \
  -d '{"warehouse":"<WH_ID>","product":"<CHAIR_ID>","output_quantity":5,"lines":[{"material":"<PLANK_ID>","quantity":50}]}'
curl -s -X POST localhost:3032/api/documents/production_order/<DOC_ID>/post

# 5. Stock: 50 planks left, 5 chairs
curl -s localhost:3032/api/reports/stock
```

**Honest limit:** a produced finished good opens its FIFO batch at
cost 0 (no purchase price line exists for it), so the COGS report
shows 0 cost for produced goods. Costing finished goods from their
consumed materials is a follow-up, not part of this pack.
