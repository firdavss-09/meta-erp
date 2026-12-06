# Accounting

Double-entry bookkeeping on a simplified BHMS-style chart of accounts
(O'zbekiston buxgalteriya hisobining milliy standartlari) — ready to
run, no code changes needed. All three documents are QQS-aware
(QQS = VAT, 12% in Uzbekistan): amounts are VAT-inclusive and the
scripts split the VAT slice onto 6410 (Budjetga to'lovlar).

## Run

```bash
DATABASE_URL=sqlite:accounting.db PORT=3032 ./meta-erp configs/accounting/schema.yaml
# open http://localhost:3032
```

Boots empty — `--seed` only knows the shop schema, so create records
with the API as below.

## What's in it

- **Catalogs:** counterparties (name, phone, tin/STIR).
- **Documents:** journal_entry (generic lines: debit_account,
  credit_account, amount, vat_amount, vat_kind none/output/input),
  sales_invoice (Dr 4010 / Cr 9010 net + Dr 4010 / Cr 6410 output VAT),
  purchase_invoice (Dr 2910 / Cr 6010 net + Dr 6410 / Cr 6010 input VAT).
- **Registers:** general_ledger (accounting — trial balance at
  `GET /api/reports/trial-balance`, always sums to zero).
- **Chart of accounts:** 1010 Kassa, 1110 Bank, 2910 Tovarlar,
  4010 Xaridorlar, 6010 Yetkazib beruvchilar, 6410 Budjetga to'lovlar
  (QQS lives here), 6710 Mehnat haqi, 9010 Daromad, 9110 Tannarx.
- **Reports:** ledger_by_account (debit/credit totals per account).

## Example flow — a 1,120,000 sale with 120,000 QQS inside it

```bash
# 1. A client
curl -s -X POST localhost:3032/api/counterparties -H 'Content-Type: application/json' \
  -d '{"name":"ACME Corp","phone":"+998 90 111 11 11","tin":"123456789"}'

# 2. Sell for 1,120,000 (VAT-inclusive, 120,000 of it QQS), then post
curl -s -X POST localhost:3032/api/sales_invoice -H 'Content-Type: application/json' \
  -d '{"client":"<CLIENT_ID>","lines":[{"description":"Consulting","amount":1120000,"vat_amount":120000}]}'
curl -s -X POST localhost:3032/api/documents/sales_invoice/<DOC_ID>/post

# 3. Trial balance: 4010 Dr 1,120,000; 9010 Cr 1,000,000; 6410 Cr 120,000
curl -s localhost:3032/api/reports/trial-balance
```

A journal entry with `vat_kind: "output"` posts the VAT slice
Dr \<debit\> / Cr 6410; `"input"` posts Dr 6410 / Cr \<credit\>;
`"none"` (or no VAT) posts one plain entry. Unknown account codes
fail the posting and roll it back.
