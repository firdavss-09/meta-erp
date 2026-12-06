import 'package:flutter_test/flutter_test.dart';
import 'package:meta_erp/models.dart';
import 'package:meta_erp/offline_cache.dart';
import 'package:shared_preferences/shared_preferences.dart';

void main() {
  late OfflineCache cache;

  setUp(() async {
    SharedPreferences.setMockInitialValues({});
    final prefs = await SharedPreferences.getInstance();
    cache = OfflineCache(prefs);
  });

  group('OfflineCache — reference data', () {
    test('products round-trip through the cache', () async {
      expect(cache.loadProducts(), isEmpty);

      await cache.saveProducts([
        Product(id: 'p1', code: 'P-001', name: 'Laptop', price: 1200),
        Product(id: 'p2', code: 'P-002', name: 'Mouse', price: 25),
      ]);

      final loaded = cache.loadProducts();
      expect(loaded, hasLength(2));
      expect(loaded[0].name, 'Laptop');
      expect(loaded[1].price, 25);
      expect(cache.productsCachedAt, isNotNull);
    });

    test('clients round-trip through the cache', () async {
      await cache.saveClients([
        Client(id: 'c1', name: 'ACME Corp', phone: '+998 90 111 11 11'),
      ]);

      final loaded = cache.loadClients();
      expect(loaded, hasLength(1));
      expect(loaded[0].name, 'ACME Corp');
      expect(loaded[0].phone, '+998 90 111 11 11');
    });

    test('corrupt cached JSON loads as empty, not a crash', () async {
      final prefs = await SharedPreferences.getInstance();
      await prefs.setString('meta_erp_cache_products', '{not json');
      await prefs.setString('meta_erp_cache_clients', '[]');
      expect(cache.loadProducts(), isEmpty);
    });
  });

  group('OfflineCache — invoice queue', () {
    test('enqueue, load, mark synced, remove', () async {
      expect(cache.loadQueue(), isEmpty);

      final queued = await cache.enqueue(
        warehouseId: 'w1',
        clientId: 'c1',
        paymentMethod: 'cash',
        lines: [DocLine(productId: 'p1', quantity: 2, price: 25)],
      );
      expect(queued.status, QueueStatus.pending);
      expect(queued.total, 50);

      var queue = cache.loadQueue();
      expect(queue, hasLength(1));
      expect(queue[0].toCreateBody(), {
        'warehouse': 'w1',
        'client': 'c1',
        'payment_method': 'cash',
        'lines': [
          {'product': 'p1', 'quantity': 2.0, 'price': 25.0},
        ],
      });

      await cache.updateQueued(
        queued.copyWith(status: QueueStatus.synced, serverId: 'doc-9'),
      );
      queue = cache.loadQueue();
      expect(queue[0].status, QueueStatus.synced);
      expect(queue[0].serverId, 'doc-9');
      expect(cache.pendingQueue, isEmpty);

      await cache.removeQueued(queued.localId);
      expect(cache.loadQueue(), isEmpty);
    });

    test('a failed item keeps its error and stays pending-listed', () async {
      final queued = await cache.enqueue(
        warehouseId: 'w1',
        lines: [DocLine(productId: 'p1', quantity: 1, price: 10)],
      );
      await cache.updateQueued(
        queued.copyWith(status: QueueStatus.failed, error: 'out of stock'),
      );

      final queue = cache.loadQueue();
      expect(queue[0].status, QueueStatus.failed);
      expect(queue[0].error, 'out of stock');
      expect(cache.pendingQueue, hasLength(1));
    });

    test('queue items survive a fresh cache instance (persistence)', () async {
      await cache.enqueue(
        warehouseId: 'w1',
        lines: [DocLine(productId: 'p1', quantity: 3, price: 10)],
      );

      final prefs = await SharedPreferences.getInstance();
      final reopened = OfflineCache(prefs);
      expect(reopened.loadQueue(), hasLength(1));
      expect(reopened.loadQueue()[0].lines[0].quantity, 3);
    });

    test('two enqueued invoices get distinct local ids', () async {
      final first = await cache.enqueue(
        warehouseId: 'w1',
        lines: [DocLine(productId: 'p1', quantity: 1, price: 10)],
      );
      final second = await cache.enqueue(
        warehouseId: 'w1',
        lines: [DocLine(productId: 'p1', quantity: 1, price: 10)],
      );
      expect(first.localId, isNot(second.localId));
      expect(cache.loadQueue(), hasLength(2));
    });
  });
}
