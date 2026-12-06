// Offline tests for the meta-erp Dart SDK.
//
// The transport is a fake function injected into the client — no
// server needed. Run with `dart test`.
import 'dart:convert';

import 'package:meta_erp/meta_erp.dart';
import 'package:test/test.dart';

class Call {
  final String method;
  final Uri uri;
  final Map<String, String> headers;
  final String? body;

  Call(this.method, this.uri, this.headers, this.body);
}

({MetaErpClient client, List<Call> calls}) makeClient(
  Object? payload, {
  int status = 200,
  String? token,
  List<Object?>? payloads,
}) {
  final calls = <Call>[];
  Future<MetaErpResponse> transport(
    String method,
    Uri uri,
    Map<String, String> headers,
    String? body,
  ) async {
    calls.add(Call(method, uri, headers, body));
    // With `payloads`, each call gets the next payload in order (so
    // one test can hit endpoints with different response shapes);
    // otherwise every call returns the same `payload`.
    final Object? next = payloads != null
        ? payloads[calls.length - 1 < payloads.length
            ? calls.length - 1
            : payloads.length - 1]
        : payload;
    final text = next is String ? next : jsonEncode(next);
    return MetaErpResponse(status, text);
  }

  return (
    client: MetaErpClient('http://localhost:3000/',
        token: token, transport: transport),
    calls: calls,
  );
}

void main() {
  group('MetaErpClient', () {
    test('lists rows and sends the Bearer token', () async {
      final (:client, :calls) =
          makeClient([{'id': '1', 'name': 'Laptop'}], token: 'tok-1');
      final rows = await client.list('products');
      expect(rows, [
        {'id': '1', 'name': 'Laptop'}
      ]);
      expect(calls, hasLength(1));
      expect(calls[0].method, 'GET');
      expect(calls[0].uri.toString(), 'http://localhost:3000/api/products');
      expect(calls[0].headers['Authorization'], 'Bearer tok-1');
    });

    test('creates, gets, updates and deletes a row', () async {
      var (:client, :calls) = makeClient(
          {'id': '2', 'name': 'Mouse', '_version': 1},
          status: 201);
      final created = await client.create(
          'products', {'code': 'M1', 'name': 'Mouse', 'price': 25});
      expect(created['id'], '2');
      expect(calls[0].method, 'POST');
      expect(calls[0].uri.toString(), 'http://localhost:3000/api/products');
      expect(jsonDecode(calls[0].body!), {'code': 'M1', 'name': 'Mouse', 'price': 25});
      expect(calls[0].headers.containsKey('Authorization'), isFalse);

      (:client, :calls) =
          makeClient({'id': '2', 'name': 'Mouse Pro', '_version': 2});
      final updated = await client
          .update('products', '2', {'name': 'Mouse Pro', '_version': 1});
      expect(updated['_version'], 2);
      expect(calls[0].method, 'PUT');
      expect(calls[0].uri.toString(), 'http://localhost:3000/api/products/2');
      expect(jsonDecode(calls[0].body!), {'name': 'Mouse Pro', '_version': 1});

      (:client, :calls) = makeClient({'deleted': true, 'id': '2'});
      final deleted = await client.delete('products', '2');
      expect(deleted['deleted'], isTrue);
      expect(calls[0].method, 'DELETE');
    });

    test('posts and unposts a document', () async {
      final (:client, :calls) =
          makeClient({'posted': 1, 'movements': 2});
      final out = await client.postDocument('sales_invoice', 'abc');
      expect(out['posted'], 1);
      expect(calls[0].uri.toString(),
          'http://localhost:3000/api/documents/sales_invoice/abc/post');
    });

    test('reads reports, with as_of passed as a query param', () async {
      final (:client, :calls) = makeClient(null, payloads: [
        [
          {'product': 'p1', 'quantity': 3}
        ],
        [
          {'product': 'p1', 'quantity': 3}
        ],
        {'accounts': []},
        {'rows': [], 'totals': {}},
      ]);
      final rows = await client.stockReport();
      expect(rows[0]['quantity'], 3);
      expect(calls[0].uri.toString(), 'http://localhost:3000/api/reports/stock');
      await client.stockReport(asOf: '2026-12-01');
      expect(calls[1].uri.queryParameters['as_of'], '2026-12-01');
      await client.trialBalance();
      expect(calls[2].uri.toString(),
          'http://localhost:3000/api/reports/trial-balance');
      await client.cogsReport();
      expect(calls[3].uri.toString(), 'http://localhost:3000/api/reports/cogs');
    });

    test('runs the approval flow', () async {
      final (:client, :calls) = makeClient(null, payloads: [
        {'id': 'q1', 'status': 'pending'},
        [
          {'id': 'q1', 'status': 'pending'}
        ],
        {'id': 'd1', 'posted': 0},
        {'id': 'q2', 'status': 'rejected'},
      ]);
      final entry = await client
          .propose('sales_invoice', {'client': 'c1', 'lines': []});
      expect(entry['id'], 'q1');
      expect(calls[0].uri.toString(),
          'http://localhost:3000/api/documents/sales_invoice/propose');
      await client.approvalQueue();
      expect(calls[1].uri.toString(), 'http://localhost:3000/api/approval/queue');
      await client.approve('q1');
      expect(calls[2].uri.toString(), 'http://localhost:3000/api/approval/q1/approve');
      await client.reject('q2', reason: 'bad price');
      expect(calls[3].uri.toString(), 'http://localhost:3000/api/approval/q2/reject');
      expect(jsonDecode(calls[3].body!), {'reason': 'bad price'});
    });

    test('throws MetaErpError with status + body on HTTP errors', () async {
      final (:client, calls: _) =
          makeClient({'error': "entity 'nope' not found"}, status: 404);
      expect(
        () => client.list('nope'),
        throwsA(isA<MetaErpError>()
            .having((e) => e.status, 'status', 404)
            .having((e) => e.body, 'body', {'error': "entity 'nope' not found"})
            .having((e) => e.message, 'message', contains("entity 'nope' not found"))),
      );
    });

    test('reads health and anomalies', () async {
      var (:client, :calls) = makeClient(
          {'status': 'ok', 'db': 'sqlite', 'version': '1.0.0'});
      final health = await client.health();
      expect(health['status'], 'ok');
      expect(calls[0].uri.toString(), 'http://localhost:3000/health');

      (:client, :calls) = makeClient({'checked': 5, 'anomalies': []});
      final out = await client.anomalies();
      expect(out['checked'], 5);
      expect(calls[0].uri.toString(),
          'http://localhost:3000/api/system/anomalies');
    });
  });
}
