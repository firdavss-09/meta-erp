import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:meta_erp/api_client.dart';
import 'package:meta_erp/models.dart';

void main() {
  group('ApiClient', () {
    test('listProducts parses the JSON array', () async {
      final client = MockClient((request) async {
        expect(request.url.path, '/api/products');
        return http.Response(
          jsonEncode([
            {
              'id': 'p1',
              'code': 'P-001',
              'name': 'Laptop',
              'price': 1200,
              'unit': 'pcs',
              'units_in_package': 1,
            },
            {'id': 'p2', 'code': 'P-002', 'name': 'Mouse', 'price': 25.5},
          ]),
          200,
        );
      });
      final api = ApiClient(baseUrl: 'http://localhost:3000', httpClient: client);

      final products = await api.listProducts();

      expect(products, hasLength(2));
      expect(products[0].name, 'Laptop');
      expect(products[0].price, 1200);
      expect(products[0].unit, 'pcs');
      expect(products[1].price, 25.5);
      expect(products[1].unit, isNull);
    });

    test('sends the Bearer token when one is set', () async {
      late Map<String, String> seenHeaders;
      final client = MockClient((request) async {
        seenHeaders = request.headers;
        return http.Response('[]', 200);
      });
      final api = ApiClient(
        baseUrl: 'http://localhost:3000',
        token: 'tok-123',
        httpClient: client,
      );

      await api.listClients();

      expect(seenHeaders['Authorization'], 'Bearer tok-123');
    });

    test('stockReport parses balances', () async {
      final client = MockClient((request) async {
        return http.Response(
          jsonEncode([
            {
              'product': 'p1',
              'product_name': 'Laptop',
              'warehouse': 'w1',
              'warehouse_name': 'Main',
              'balance': 8,
            },
          ]),
          200,
        );
      });
      final api = ApiClient(baseUrl: 'http://x', httpClient: client);

      final rows = await api.stockReport();

      expect(rows, hasLength(1));
      expect(rows[0].productName, 'Laptop');
      expect(rows[0].warehouseName, 'Main');
      expect(rows[0].balance, 8);
    });

    test('trialBalance parses totals and accounts', () async {
      final client = MockClient((request) async {
        return http.Response(
          jsonEncode({
            'accounts': [
              {
                'account': '1010',
                'name': 'Cash',
                'debit': 100,
                'credit': 40,
                'balance': 60,
              },
            ],
            'total_debit': 100,
            'total_credit': 40,
            'total_balance': 60,
          }),
          200,
        );
      });
      final api = ApiClient(baseUrl: 'http://x', httpClient: client);

      final tb = await api.trialBalance();

      expect(tb.accounts, hasLength(1));
      expect(tb.accounts[0].account, '1010');
      expect(tb.totalDebit, 100);
      expect(tb.totalCredit, 40);
      expect(tb.totalBalance, 60);
    });

    test('cogsReport parses totals', () async {
      final client = MockClient((request) async {
        return http.Response(
          jsonEncode({
            'rows': [],
            'total_revenue': 500,
            'total_cogs': 300,
            'total_profit': 200,
          }),
          200,
        );
      });
      final api = ApiClient(baseUrl: 'http://x', httpClient: client);

      final cogs = await api.cogsReport();

      expect(cogs.totalRevenue, 500);
      expect(cogs.totalCogs, 300);
      expect(cogs.totalProfit, 200);
    });

    test('verifyIntegrity parses an ok report and a broken one', () async {
      final okClient = MockClient((request) async {
        return http.Response(
          jsonEncode({
            'ok': true,
            'checked': 42,
            'legacy': 0,
            'broken': [],
          }),
          200,
        );
      });
      final okApi = ApiClient(baseUrl: 'http://x', httpClient: okClient);
      final okReport = await okApi.verifyIntegrity();
      expect(okReport.ok, isTrue);
      expect(okReport.checked, 42);
      expect(okReport.broken, isEmpty);

      final brokenClient = MockClient((request) async {
        return http.Response(
          jsonEncode({
            'ok': false,
            'checked': 10,
            'legacy': 2,
            'broken': [
              {'table': 'register_general_ledger', 'id': 'r1', 'reason': 'bad hash'},
            ],
          }),
          200,
        );
      });
      final brokenApi = ApiClient(baseUrl: 'http://x', httpClient: brokenClient);
      final brokenReport = await brokenApi.verifyIntegrity();
      expect(brokenReport.ok, isFalse);
      expect(brokenReport.legacy, 2);
      expect(brokenReport.broken, hasLength(1));
      expect(brokenReport.broken[0].reason, 'bad hash');
    });

    test('login returns the token', () async {
      final client = MockClient((request) async {
        expect(request.url.path, '/api/login');
        final body = jsonDecode(request.body) as Map<String, dynamic>;
        expect(body['username'], 'admin');
        return http.Response(
          jsonEncode({'token': 'tok-abc', 'username': 'admin', 'role': 'admin'}),
          200,
        );
      });
      final api = ApiClient(baseUrl: 'http://x', httpClient: client);

      expect(await api.login('admin', 'admin'), 'tok-abc');
    });

    test('createAndPostSalesInvoice creates then posts', () async {
      final seenPaths = <String>[];
      final client = MockClient((request) async {
        seenPaths.add('${request.method} ${request.url.path}');
        if (request.url.path == '/api/sales_invoice') {
          final body = jsonDecode(request.body) as Map<String, dynamic>;
          expect(body['warehouse'], 'w1');
          expect(body['client'], 'c1');
          expect(body['payment_method'], 'cash');
          expect((body['lines'] as List).length, 1);
          return http.Response(jsonEncode({'id': 'doc-1'}), 201);
        }
        return http.Response(jsonEncode({'posted': true}), 200);
      });
      final api = ApiClient(baseUrl: 'http://x', httpClient: client);

      final id = await api.createAndPostSalesInvoice(
        warehouseId: 'w1',
        clientId: 'c1',
        paymentMethod: 'cash',
        lines: [DocLine(productId: 'p1', quantity: 2, price: 25)],
      );

      expect(id, 'doc-1');
      expect(seenPaths, [
        'POST /api/sales_invoice',
        'POST /api/documents/sales_invoice/doc-1/post',
      ]);
    });

    test('createAndPostGoodsReceipt creates then posts', () async {
      final seenPaths = <String>[];
      final client = MockClient((request) async {
        seenPaths.add('${request.method} ${request.url.path}');
        if (request.url.path == '/api/goods_receipt') {
          return http.Response(jsonEncode({'id': 'doc-2'}), 201);
        }
        return http.Response(jsonEncode({'posted': true}), 200);
      });
      final api = ApiClient(baseUrl: 'http://x', httpClient: client);

      final id = await api.createAndPostGoodsReceipt(
        warehouseId: 'w1',
        lines: [DocLine(productId: 'p1', quantity: 5, price: 10)],
      );

      expect(id, 'doc-2');
      expect(seenPaths, [
        'POST /api/goods_receipt',
        'POST /api/documents/goods_receipt/doc-2/post',
      ]);
    });

    test('server errors surface the {"error": ...} message', () async {
      final client = MockClient((request) async {
        return http.Response(
          jsonEncode({'error': 'Omborda tovar yetarli emas: p1'}),
          400,
        );
      });
      final api = ApiClient(baseUrl: 'http://x', httpClient: client);

      try {
        await api.listProducts();
        fail('expected ApiException');
      } on ApiException catch (e) {
        expect(e.statusCode, 400);
        expect(e.message, contains('yetarli emas'));
        expect(e.isNetworkError, isFalse);
      }
    });

    test('a thrown client error becomes a network error', () async {
      final client = MockClient((request) async {
        throw http.ClientException('Connection refused');
      });
      final api = ApiClient(baseUrl: 'http://x', httpClient: client);

      try {
        await api.listProducts();
        fail('expected ApiException');
      } on ApiException catch (e) {
        expect(e.isNetworkError, isTrue);
        expect(e.statusCode, isNull);
      }
    });

    test('checkHealth is true only on {"status": "ok"}', () async {
      final okClient = MockClient(
        (request) async => http.Response(
          jsonEncode({'status': 'ok', 'db': 'sqlite', 'version': '1.0.0'}),
          200,
        ),
      );
      expect(
        await ApiClient(baseUrl: 'http://x', httpClient: okClient).checkHealth(),
        isTrue,
      );

      final badClient = MockClient(
        (request) async =>
            http.Response(jsonEncode({'status': 'down'}), 200),
      );
      expect(
        await ApiClient(baseUrl: 'http://x', httpClient: badClient).checkHealth(),
        isFalse,
      );
    });
  });
}
