# SDKs + interactive API docs (v1.0, block 4, part 2)

meta-erp exposes its whole REST API as **OpenAPI 3.0.3, generated
from the live schema** — no hand-written spec to drift out of date.
A configurator edit is reflected in the document immediately.

## Interactive docs

- `GET /api/openapi.json` — the OpenAPI 3.0.3 document as JSON.
- `GET /api/docs` — an interactive docs page: every endpoint grouped
  by tag, with a try-it form (path params, query params, JSON body
  textarea prefilled with an example, Bearer token field, `fetch()`
  call, pretty response view) and a filter box.

The page is **offline**: hand-rolled HTML + vanilla JS served from
the binary, no CDN anywhere (no unpkg/jsdelivr), in the same strict
design as the rest of the UI (light `#FFFFFF` / `#F8FAFC`, 1px
`#E2E8F0`, accent `#2563EB`; dark zinc; zero emoji; tabular
monospace numbers).

Auth note: the two routes fall through `auth_middleware` like the
custom reports. In open mode (no `roles:` in schema.yaml) anyone may
use them. In RBAC mode the generic `["api", entity]` arm maps them
to the synthetic entities `openapi.json` / `docs` (read), so
effectively only admin (`*`/`*`) may — add explicit
`["api", "openapi.json"] => None` and `["api", "docs"] => None` arms
in `src/auth.rs` if the docs should be readable by any logged-in
user.

## SDKs

All three SDKs have the same surface:

| Method | Endpoint |
|---|---|
| `list(entity)` / `get(entity, id)` / `create(entity, data)` / `update(entity, id, data)` / `delete(entity, id)` | Generic CRUD — every catalog, document and register in schema.yaml |
| `postDocument(doc, id)` / `unpostDocument(doc, id)` | `POST /api/documents/{doc}/{id}/post` / `unpost` |
| `createBasedOn(doc, id, target)` | `POST /api/documents/{doc}/{id}/create-based-on/{target}` |
| `stockReport(asOf?)` / `trialBalance(asOf?)` / `cogsReport()` / `customReport(name)` | Reports |
| `propose(doc, data)` / `approvalQueue()` / `approve(id)` / `reject(id, reason?)` | AI approval queue |
| `anomalies()` / `verifyIntegrity()` / `health()` / `schema()` / `openapi()` | System + meta |

Every failure raises/throws an error carrying the HTTP status and
the parsed `{"error": ...}` body:

- Python: `MetaErpError` (`.status`, `.body`)
- TypeScript: `MetaErpError` (`.status`, `.body`)
- Dart: `MetaErpError` (`.status`, `.body`)

### Python — `sdk/python/`

Zero-dependency (urllib only), Python 3.8+.

```bash
cp -r sdk/python/meta_erp /path/to/your/project/
```

```python
from meta_erp import MetaErpClient

client = MetaErpClient("http://localhost:3000", token="...")
products = client.list("products")
```

Tests (offline, mocked transport):

```bash
cd sdk/python && python3 -m unittest discover -s tests -v
```

### TypeScript — `sdk/typescript/`

Fetch-based, no runtime dependencies. Node 18+, Deno, browsers.

```bash
cd sdk/typescript && npm run build   # tsc -> dist/
```

```ts
import { MetaErpClient } from "meta-erp-client";

const client = new MetaErpClient("http://localhost:3000", "token");
const products = await client.list<Product>("products");
```

Entities are typed with generics (`list<Product>`, `get<Product>`,
...). Pass `{ fetch: customFetch }` to inject a custom fetch
implementation and `{ timeoutMs: 5000 }` for a per-request timeout.

Tests (offline, mocked fetch):

```bash
cd sdk/typescript && npm test   # tsc && node --test dist/test/client.test.js
```

### Dart — `sdk/dart/`

Zero-dependency (`dart:io` HttpClient), so it works in Dart CLI and
Flutter.

```yaml
dependencies:
  meta_erp:
    path: /path/to/meta-erp/sdk/dart
```

```dart
import 'package:meta_erp/meta_erp.dart';

final client = MetaErpClient('http://localhost:3000', token: '...');
final products = await client.list('products');
```

For tests, pass a fake `transport:` function to the constructor —
see `test/client_test.dart`.

Tests (offline, faked transport):

```bash
cd sdk/dart && dart pub get --offline && dart test
```

## Auth

Log in once, then pass the token:

```bash
curl -X POST http://localhost:3000/api/login \
  -H 'Content-Type: application/json' \
  -d '{"username": "admin", "password": "admin"}'
# {"token": "...", "username": "admin", "role": "admin"}
```

Send it as `Authorization: Bearer <token>` (or use the `session`
cookie in a browser). In open mode (no `roles:` in schema.yaml) no
token is needed. A fresh admin gets `{"must_change_password": true}`
and a limited token that can only call `POST /api/change-password`.

## Conventions shared by all SDKs

- `update()` needs the row's current `_version` — read the row
  first; a stale version is a 409. Posted documents cannot be
  edited or deleted; unpost them first.
- Money and quantities are exact decimals, returned as JSON numbers.
- `createBasedOn` follows the `based_on:` rules in schema.yaml;
  approving a proposed document writes it as a draft, never
  auto-posted.
