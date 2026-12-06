# meta-erp Python SDK

Zero-dependency client for the meta-erp REST API (Python 3.8+,
standard library only — `urllib`).

## Install

No package install needed: copy the `meta_erp/` directory into your
project (or add this folder to `PYTHONPATH`).

```bash
cp -r meta_erp /path/to/your/project/
```

## Quickstart

```python
from meta_erp import MetaErpClient, MetaErpError

# Open mode (no `roles:` in schema.yaml): no token needed.
client = MetaErpClient("http://localhost:3000")

# With auth: log in once, then pass the Bearer token.
# (Token comes from POST /api/login {"username": "admin", "password": "..."})
client = MetaErpClient("http://localhost:3000", token="...")

# Generic CRUD — every catalog / document / register in schema.yaml.
products = client.list("products")
laptop = client.create("products", {"code": "P1", "name": "Laptop", "price": 1200})
one = client.get("products", laptop["id"])
updated = client.update("products", laptop["id"], {"price": 1150, "_version": one["_version"]})
client.delete("products", laptop["id"])

# Documents: create, then post (movements + ledger in one transaction).
invoice = client.create("sales_invoice", {
    "client": "<client-id>", "payment_method": "cash",
    "lines": [{"product": "<product-id>", "quantity": 2, "price": 1200}],
})
client.post_document("sales_invoice", invoice["id"])
client.unpost_document("sales_invoice", invoice["id"])

# Reports.
stock = client.stock_report()
stock_then = client.stock_report(as_of="2026-12-01")
trial = client.trial_balance()
cogs = client.cogs_report()

# AI approval queue: propose (validates, writes nothing), then decide.
entry = client.propose("sales_invoice", {"client": "<id>", "lines": []})
queue = client.approval_queue()
client.approve(entry["id"])          # writes the document as a draft
client.reject(entry["id"], reason="bad price")

# System.
print(client.anomalies())
print(client.verify_integrity())
print(client.health())
```

## Errors

Every HTTP failure raises `MetaErpError` with `.status` (HTTP code,
`0` when the server is unreachable) and `.body` (the parsed
`{"error": ...}` JSON, or raw text):

```python
try:
    client.get("products", "missing-id")
except MetaErpError as e:
    print(e.status, e.body)  # 404 {'error': "row not found"}
```

Notes:

- `update()` needs the row's current `_version` — a stale version is
  a 409. Posted documents cannot be edited or deleted; unpost first.
- Money and quantities are exact decimals, returned as JSON numbers.
- `create_based_on(doc, id, target)` creates a draft of `target`
  based on the `doc` document (see the `based_on:` rules in
  schema.yaml).

## Tests

Offline — the transport is mocked, no server needed:

```bash
python3 -m unittest discover -s tests -v
```
