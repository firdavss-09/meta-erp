# meta-erp TypeScript SDK

Fetch-based client for the meta-erp REST API — no runtime
dependencies. Works in Node 18+, Deno, and browsers (global `fetch`).

## Install

```bash
npm install meta-erp-client   # once published; or copy src/index.ts
```

From source (this folder):

```bash
npm run build   # tsc -> dist/
```

## Quickstart

```ts
import { MetaErpClient, MetaErpError } from "meta-erp-client";

// Open mode (no `roles:` in schema.yaml): no token needed.
const client = new MetaErpClient("http://localhost:3000");

// With auth: pass the Bearer token from POST /api/login.
const authed = new MetaErpClient("http://localhost:3000", "token");

// Generic CRUD — every catalog / document / register in schema.yaml.
interface Product { id: string; code: string; name: string; price: number; _version: number }
const products = await client.list<Product>("products");
const laptop = await client.create<Product>("products", { code: "P1", name: "Laptop", price: 1200 });
const one = await client.get<Product>("products", laptop.id);
const updated = await client.update<Product>("products", laptop.id, { price: 1150, _version: one._version });
await client.delete("products", laptop.id);

// Documents: create, then post (movements + ledger in one transaction).
const invoice = await client.create("sales_invoice", {
  client: "<client-id>", payment_method: "cash",
  lines: [{ product: "<product-id>", quantity: 2, price: 1200 }],
});
await client.postDocument("sales_invoice", invoice.id);
await client.unpostDocument("sales_invoice", invoice.id);

// Reports.
const stock = await client.stockReport();
const stockThen = await client.stockReport("2026-12-01");
const trial = await client.trialBalance();
const cogs = await client.cogsReport();

// AI approval queue: propose (validates, writes nothing), then decide.
const entry = await client.propose("sales_invoice", { client: "<id>", lines: [] });
const queue = await client.approvalQueue();
await client.approve(entry.id);            // writes the document as a draft
await client.reject(entry.id, "bad price");

// System.
console.log(await client.anomalies());
console.log(await client.verifyIntegrity());
console.log(await client.health());
```

## Errors

Every HTTP failure throws `MetaErpError` with `.status` (HTTP code,
`0` when the server is unreachable) and `.body` (the parsed
`{"error": ...}` JSON, or raw text):

```ts
try {
  await client.get("products", "missing-id");
} catch (e) {
  if (e instanceof MetaErpError) console.log(e.status, e.body); // 404 { error: ... }
}
```

Notes:

- `update()` needs the row's current `_version` — a stale version is
  a 409. Posted documents cannot be edited or deleted; unpost first.
- Money and quantities are exact decimals, returned as JSON numbers.
- `createBasedOn(doc, id, target)` creates a draft of `target`
  based on the `doc` document (see the `based_on:` rules in
  schema.yaml).
- Pass `{ fetch: customFetch }` as the third constructor argument to
  inject a custom fetch implementation (tests, proxies, Deno), and
  `{ timeoutMs: 5000 }` for a per-request timeout.

## Tests

Offline — `fetch` is mocked, no server needed:

```bash
npm test   # tsc && node --test dist/test/client.test.js
```
