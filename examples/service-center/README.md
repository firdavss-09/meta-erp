# Service Center

A service/repair center with spare-parts accounting, ready to run.

## Run

```bash
DATABASE_URL=sqlite:service.db cargo run -- examples/service-center/schema.yaml
# open http://localhost:3000
```

## What's in it

- **Catalogs:** spare parts (sku, name, price), clients (name, phone, car),
  technicians (name, phone, specialty), warehouses.
- **Documents:** parts receipt (parts in), **service order** (parts used +
  labor: header has `service_name` and `labor_price`, lines are the parts
  consumed).
- **Register:** `parts_stock` — its item dimension is `part`, not
  `product`. This proves the engine is generic: any item dimension +
  warehouse works, and the stock report, posting and unposting all follow
  the schema.

## Try it

```bash
# 1. Create a part, a client, a technician and a warehouse
curl -s -X POST localhost:3000/api/spare_parts -H 'Content-Type: application/json' \
  -d '{"sku":"BRK-001","name":"Brake Pad","price":45}'

# 2. Receive 20 brake pads, then post
curl -s -X POST localhost:3000/api/parts_receipt -H 'Content-Type: application/json' \
  -d '{"warehouse":"<WAREHOUSE_ID>","supplier":"AutoParts Ltd","lines":[{"part":"<PART_ID>","quantity":20,"price":40}]}'
curl -s -X POST localhost:3000/api/documents/parts_receipt/<DOC_ID>/post

# 3. A service order using 2 brake pads + $50 labor — balance ends at 18
curl -s localhost:3000/api/reports/stock
```
