# Meta-ERP mobile app

Flutter client for the meta-erp REST API (Block 4, part 1 of v1.0.0).
Package / application ID: `com.metaerp.app`.

Four tabs, bottom navigation:

| Tab | What it does |
| --- | --- |
| Director | Stock overview (units + value at catalog price), trial-balance totals, SHA-256 integrity badge (`GET /api/system/verify-integrity`), revenue vs COGS vs profit. |
| Warehouse | Searchable stock list + barcode scan-by-input and a stock-adjust flow (create + post a `goods_receipt`). |
| Sales | Create sales invoices from cached products/clients; offline queue with per-item sync. |
| Settings | Server URL, connection test, login (Bearer token), theme. |

## Design

Strict "no AI slop", same tokens as the web UI (`static/app.css`):
light `#FFFFFF` / `#F8FAFC`, 1px `#E2E8F0` borders, accent `#2563EB`;
dark zinc `#09090B` / `#111113`, 1px `#27272A`; zero emoji; outlined
icons only; numbers/prices/balances in tabular figures (`MonoText`).

## Run

```bash
cd mobile_flutter
flutter run
```

Requirements: Flutter 3.50.2 / Dart 3.14.2 (SDK at `~/flutter` on this
VM — run with `PATH="$HOME/bin:$HOME/flutter/bin:$PATH"`; the `~/bin/tar`
wrapper is needed for the Gradle wrapper extraction when run as root).

The app needs a running meta-erp server:

```bash
# from the repo root
DATABASE_URL=sqlite:/tmp/meta-erp-mobile.db PORT=3000 ./target/debug/meta-erp --seed
```

Then open Settings and set the server URL (default
`http://localhost:3000`). On Android, `localhost` is the emulator
itself — use `http://10.0.2.2:3000` for an emulator, or the machine's
LAN IP for a physical device.

## Server URL config

Settings → Server URL → Save URL. The URL and the login token are
stored locally (SharedPreferences) and survive restarts.

## Auth

The main schema runs in **open mode** (no `roles:` in `schema.yaml`),
so no login is needed. On a server with roles enabled, log in under
Settings → Account (username/password → `POST /api/login`); the
Bearer token is stored locally and sent as
`Authorization: Bearer <token>` on every call.

## What works offline

- **Sales invoices**: with "Offline mode" on — or when the create call
  fails with a network error — the invoice is queued locally
  (SharedPreferences) and synced later via **Sync now** (create +
  post per item, each marked synced or failed with the server's
  message). A *server* error (e.g. not enough stock) is shown
  immediately and is **not** queued — retrying would fail the same way.
- **Products + clients** are cached on every successful fetch, so the
  Sales form and the barcode lookup keep working offline. The cache is
  only a fallback: it refreshes whenever the server is reachable.
- **Dashboard and Warehouse stock** need the server (no offline stock
  snapshot is kept — showing stale balances would be worse than
  showing an error).

## Barcode scanning

Camera scanning is **out of scope for this VM build** (no camera, no
device). Scanning is "scan-by-input": type or paste the barcode (or
product code) and the app looks it up in the fetched product list
(`lib/barcode.dart`, mirroring the server's `find_by_barcode` in
`src/receipt.rs` — exact match, whitespace ignored).

Lookup order: the product's `barcode` field when the server provides
one (the `pos-offline` config pack has it), otherwise the product
`code`. The main schema has **no barcode field**, so with the default
schema a scan resolves by code (e.g. `P-001`).

A found product shows its on-hand stock in the selected warehouse;
the adjust form creates + posts a `goods_receipt` for the entered
quantity and price (supplier optional).

## API surface used

- `GET /health` — connection test
- `POST /api/login` — Bearer token
- `GET /api/products`, `/api/clients`, `/api/warehouses`
- `GET /api/reports/stock`, `/api/reports/trial-balance`,
  `/api/reports/cogs`
- `GET /api/system/verify-integrity`
- `POST /api/goods_receipt` + `POST /api/documents/goods_receipt/{id}/post`
- `POST /api/sales_invoice` + `POST /api/documents/sales_invoice/{id}/post`

Money/quantities arrive as JSON numbers (the server's `decimal_json`);
the app parses them as `double`. That is display + transport precision
only — all server-side math stays exact `Decimal`.

## Tests

```bash
flutter analyze   # 0 errors, 0 warnings, 0 info
flutter test      # ApiClient (mocked http), offline queue, barcode lookup, app shell
```

## Known limits

- No camera barcode scanning (scan-by-input only, see above).
- No local APK build on this VM (no Java/Android SDK) — APKs build via
  GitHub Actions (`.github/workflows/`, not part of this change).
- The app assumes the main shop schema (products/clients/warehouses,
  `goods_receipt`, `sales_invoice`, stock register, ledger). Against a
  config pack without one of those, the corresponding screen shows the
  server's error.
- The sales form prices lines at the product's catalog price; there is
  no per-line price editing or discount yet.
- Cleartext HTTP is allowed (Android `usesCleartextTraffic`, iOS
  `NSAllowsArbitraryLoads`) because the server is self-hosted on a LAN
  without TLS. If the server gets HTTPS, remove both and use an
  `https://` URL.
- `flutter/material.dart` is deprecated in Flutter 3.50 in favour of
  `package:material_ui/material_ui.dart` — the app already imports the
  latter (drop-in re-export).
