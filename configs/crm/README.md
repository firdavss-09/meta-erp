# CRM

Leads, clients, deals and interactions, with a simple sales funnel
report — ready to run, no code changes needed.

## Run

```bash
DATABASE_URL=sqlite:crm.db PORT=3032 ./meta-erp configs/crm/schema.yaml
# open http://localhost:3032
```

Boots empty — `--seed` only knows the shop schema, so create records
with the API as below.

## What's in it

- **Catalogs:** leads (name, phone, email, source
  website/referral/ads/cold_call, status new/contacted/qualified/lost),
  clients (name, phone, email).
- **Documents:** deal (client + lead, stage
  prospect/negotiation/proposal/won/lost, amount, close_date),
  interaction (client, kind call/meeting/email/demo, note). Both are
  record-only — posting writes no movements and no ledger rows.
- **Reports:** sales_funnel (deals by stage: total amount + deal count
  — `GET /api/reports/custom/sales_funnel`), interactions_by_type.

## Example flow

```bash
# 1. A lead and a client
curl -s -X POST localhost:3032/api/leads -H 'Content-Type: application/json' \
  -d '{"name":"Dilnoza Karimova","phone":"+998 90 444 44 44","email":"d@example.com","source":"website","status":"new"}'
curl -s -X POST localhost:3032/api/clients -H 'Content-Type: application/json' \
  -d '{"name":"ACME Corp","phone":"+998 90 111 11 11","email":"info@acme.example"}'

# 2. A won deal for 5,000,000, then post
curl -s -X POST localhost:3032/api/deal -H 'Content-Type: application/json' \
  -d '{"client":"<CLIENT_ID>","lead":"<LEAD_ID>","stage":"won","amount":5000000,"close_date":"2026-12-07"}'
curl -s -X POST localhost:3032/api/documents/deal/<DOC_ID>/post

# 3. Log a call, then read the funnel
curl -s -X POST localhost:3032/api/interaction -H 'Content-Type: application/json' \
  -d '{"client":"<CLIENT_ID>","kind":"call","note":"Confirmed delivery dates"}'
curl -s -X POST localhost:3032/api/documents/interaction/<DOC_ID>/post
curl -s localhost:3032/api/reports/custom/sales_funnel
```

Lead → client conversion is manual in this pack (create the client
row from the lead's details); a `deal` may point at the lead before
the client exists — leave `client` empty until then.
