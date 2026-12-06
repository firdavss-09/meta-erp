# meta-erp Dart SDK

Zero-dependency client for the meta-erp REST API. Uses `dart:io`
`HttpClient`, so it works in Dart CLI **and** in Flutter.

## Install

Add the package by path (or copy `lib/` into your project):

```yaml
dependencies:
  meta_erp:
    path: /path/to/meta-erp/sdk/dart
```

## Quickstart

```dart
import 'package:meta_erp/meta_erp.dart';

// Open mode (no `roles:` in schema.yaml): no token needed.
final client = MetaErpClient('http://localhost:3000');

// With auth: pass the Bearer token from POST /api/login.
final authed = MetaErpClient('http://localhost:3000', token: '...');

// Generic CRUD — every catalog / document / register in schema.yaml.
final products = await client.list('products');
final laptop = await client.create('products', {
  'code': 'P1', 'name': 'Laptop', 'price': 1200,
});
final one = await client.get('products', laptop['id'] as String);
final updated = await client.update('products', laptop['id'] as String, {
  'price': 1150, '_version': one['_version'],
});
await client.delete('products', laptop['id'] as String);

// Documents: create, then post (movements + ledger in one transaction).
final invoice = await client.create('sales_invoice', {
  'client': '<client-id>', 'payment_method': 'cash',
  'lines': [{'product': '<product-id>', 'quantity': 2, 'price': 1200}],
});
await client.postDocument('sales_invoice', invoice['id'] as String);
await client.unpostDocument('sales_invoice', invoice['id'] as String);

// Reports.
final stock = await client.stockReport();
final stockThen = await client.stockReport(asOf: '2026-12-01');
final trial = await client.trialBalance();
final cogs = await client.cogsReport();

// AI approval queue: propose (validates, writes nothing), then decide.
final entry = await client.propose('sales_invoice', {'client': '<id>', 'lines': []});
final queue = await client.approvalQueue();
await client.approve(entry['id'] as String);          // writes the document as a draft
await client.reject(entry['id'] as String, reason: 'bad price');

// System.
print(await client.anomalies());
print(await client.verifyIntegrity());
print(await client.health());
```

## Errors

Every HTTP failure throws `MetaErpError` with `.status` (HTTP code,
`0` when the server is unreachable) and `.body` (the parsed
`{"error": ...}` JSON, or raw text):

```dart
try {
  await client.get('products', 'missing-id');
} on MetaErpError catch (e) {
  print('${e.status} ${e.body}'); // 404 {error: ...}
}
```

Notes:

- `update()` needs the row's current `_version` — a stale version is
  a 409. Posted documents cannot be edited or deleted; unpost first.
- Money and quantities are exact decimals, returned as JSON numbers.
- `createBasedOn(doc, id, target)` creates a draft of `target`
  based on the `doc` document (see the `based_on:` rules in
  schema.yaml).
- For tests, pass a fake `transport:` function to the constructor —
  see `test/client_test.dart`. The default transport is `HttpClient`.

## Tests

Offline — the transport is faked, no server needed:

```bash
dart pub get --offline   # resolves package:test from the local pub cache
dart test
```
