# uz-enterprise — O'zbekiston korxonasi

A complete runnable meta-erp configuration for a Uzbek trading
company: BHMS chart of accounts, QQS 12%, MXIK/IKPU + marking codes,
ESF-ready data, Click / Payme / Uzum payment webhooks, Bank-Client
exchange, and a 4-language UI (uz-latn, uz-cyrl, ru, en).

## Run

```bash
DATABASE_URL=sqlite:uz.db PORT=3031 cargo run -- --seed examples/uz-enterprise/schema.yaml
# open http://localhost:3031
```

`--seed` creates the demo data (6 products, 2 warehouses, 3 clients,
one posted goods receipt and one posted sales invoice — the same seed
as the main shop schema, so the numbers below are exact).

## QQS 12% — the numbers to check

Line prices are VAT-exclusive (net). The seeded sale is
2 laptops @ 1500 + 3 monitors @ 420 + 5 keyboards @ 60:

- net total: 4 560.00 so'm
- QQS 12%: 547.20 so'm → account **6410** (Byudjetga to'lovlar)
- gross (what the buyer pays): 5 107.20 so'm → account **1010** (Kassa)
- revenue: 4 560.00 so'm → account **4010** (Sotishdan tushum)

Check it:

```bash
curl -s localhost:3031/api/reports/trial-balance | python3 -m json.tool
# 6410 credit 547.20, 4010 credit 4560, 1010 debit 5107.20
```

The seeded receipt books the same way on the purchase side:
Dr 2910 / Cr 6010 net, Dr 4410 / Cr 6010 input QQS 12%.

## Chart of accounts (BHMS / NAS 21)

1010 Kassa, 1110 Hisob-kitob schyoti, 2010 Asosiy ishlab chiqarish,
2810 Tayyor mahsulot, 2910 Tovarlar, 4010 Sotishdan tushum,
4410 Kiritiladigan QQS, 5110 Ustav kapitali, 6010 Mol yetkazib
beruvchilar va pudratchilarga to'lanadigan schyotlar, 6410 Byudjetga
to'lovlar bo'yicha qarz, 6411 QQS bo'yicha qarz (sub-account),
6710 Xodimlar bilan mehnat haqi bo'yicha hisob-kitoblar, 9110 Sotilgan
tovarlar tannarxi, 9420 Ma'muriy xarajatlar.

Note: NAS No. 21 as restated from 1 January 2025 renumbered the
chart (1010 is now materials, revenue moved to 9010, 4010 is now
receivables from buyers). This example keeps the pre-2025 BHMS codes
still used by 1C:Enterprise Uzbekistan configs and by this engine's
main schema — a company adopting the 2025 chart remaps the codes here
and in `scripts/*.rhai`. In strict 1C practice QQS sits on the 6410
sub-account 6411; this example books it to 6410 itself.

## MXIK / IKPU and marking codes

Products carry `mxik` (17 digits, e.g. `01701001001021001` —
packaged sugar, verified against tasnif.soliq.uz), `ikpu` (the same
code under its Russian name, for 1C imports) and `marking_code`
(GS1 DataMatrix: `01` + GTIN-14 + `21` + serial [+ GS + `93` + 4]).
Validation lives in `src/uz_tax.rs`: it checks the FORMAT only —
17 digits in the 3+2+3+3+3+3 hierarchy, the GTIN-14 check digit for
marking codes. There is no MXIK checksum digit; a code is only
really valid if it exists in the tasnif.soliq.uz registry, and a
wrong code on an invoice costs a 1% fine (Tax Code art. 223).

## ESF (electronic invoice)

`src/esf.rs` builds the Faktura.uz/Didox JSON and the soliq.uz XML
for a posted sales invoice (seller, buyer, contract, lines with MXIK
+ QQS, totals) and an E-imzo signature block. The block is an honest
placeholder: real E-imzo signing needs the signer's ERI key via the
E-imzo browser plugin / DSS and cannot be completed server-side.
Validate the output against the operator's current schema before
sending a real invoice — the invoice is only legally final after the
State Tax Committee clears it.

## Payment webhooks

Secrets come from the environment, never from the schema:

```bash
CLICK_SECRET=… CLICK_SERVICE_ID=… PAYME_KEY=… UZUM_SECRET=… \
  cargo run -- examples/uz-enterprise/schema.yaml
```

Routes (added by the Block 3 coordinator — see `src/uz_payments.rs`
for the exact lines):

- `POST /api/payments/click` — Click SHOP API, MD5 `sign_string`
- `POST /api/payments/payme` — Payme Merchant API, JSON-RPC 2.0,
  Basic auth `Paycom:<key>`, amounts in tiyin
- `POST /api/payments/uzum` — Uzum webhook, HMAC-SHA256 over the
  raw body in the `X-Signature` header
- `GET /api/payments/bank-client?from=YYYY-MM-DD&to=YYYY-MM-DD` —
  1C Client-Bank exchange text for recorded payments

Every verified payment is recorded in the `_payments` table. A bad
signature answers 403 (Click/Uzum) or 401 (Payme) and records
nothing — the provider's error code is in the body either way.

## Bank-Client 1C format

`src/bank_client.rs` exports and parses the 1C Client-Bank
exchange file (`1CClientBankExchange`, version 1.02,
`СекцияДокумент=Платежное поручение`, `КонецДокумента`,
`КонецФайла`). Only payment orders are supported.

## Languages

The UI speaks Uzbek (Latin + Cyrillic), Russian and English:
`locales/{uz-latn,uz-cyrl,ru,en}.json`, `src/i18n.rs`. The `<select>`
in the topbar sets a `lang` cookie; the sidebar menu labels, the
dashboard title and the login page follow it (default uz-latn).
