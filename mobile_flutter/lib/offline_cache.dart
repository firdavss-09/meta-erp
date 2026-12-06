import 'dart:convert';
import 'dart:math';

import 'package:shared_preferences/shared_preferences.dart';

import 'models.dart';

/// Offline storage: cached reference data + the outbox of sales
/// invoices created while offline.
///
/// Everything lives in SharedPreferences as JSON strings, so it
/// survives app restarts and works with zero native setup:
/// - `meta_erp_cache_products` / `meta_erp_cache_clients`: the last
///   successfully fetched lists, with a fetch timestamp.
/// - `meta_erp_invoice_queue`: queued invoices (see [QueuedInvoice]).
///
/// Cache freshness: the app refreshes from the server whenever it is
/// online; the cache is only a fallback for offline use, so a stale
/// cache is always better than no data. The queue is the source of
/// truth for unsynced invoices — an item leaves it only when the
/// user deletes it or it syncs successfully.
class OfflineCache {
  OfflineCache(this._prefs);

  static const String _keyProducts = 'meta_erp_cache_products';
  static const String _keyProductsAt = 'meta_erp_cache_products_at';
  static const String _keyClients = 'meta_erp_cache_clients';
  static const String _keyClientsAt = 'meta_erp_cache_clients_at';
  static const String _keyQueue = 'meta_erp_invoice_queue';

  static Future<OfflineCache> load() async {
    final prefs = await SharedPreferences.getInstance();
    return OfflineCache(prefs);
  }

  final SharedPreferences _prefs;

  // --- Reference data cache ------------------------------------------

  Future<void> saveProducts(List<Product> products) async {
    await _prefs.setString(
      _keyProducts,
      jsonEncode(products.map((p) => p.toJson()).toList()),
    );
    await _prefs.setString(_keyProductsAt, DateTime.now().toIso8601String());
  }

  List<Product> loadProducts() {
    final raw = _prefs.getString(_keyProducts);
    if (raw == null) return const [];
    try {
      final decoded = jsonDecode(raw);
      if (decoded is! List) return const [];
      return decoded
          .whereType<Map<String, dynamic>>()
          .map(Product.fromJson)
          .toList();
    } catch (_) {
      return const [];
    }
  }

  DateTime? get productsCachedAt =>
      DateTime.tryParse(_prefs.getString(_keyProductsAt) ?? '');

  Future<void> saveClients(List<Client> clients) async {
    await _prefs.setString(
      _keyClients,
      jsonEncode(clients.map((c) => c.toJson()).toList()),
    );
    await _prefs.setString(_keyClientsAt, DateTime.now().toIso8601String());
  }

  List<Client> loadClients() {
    final raw = _prefs.getString(_keyClients);
    if (raw == null) return const [];
    try {
      final decoded = jsonDecode(raw);
      if (decoded is! List) return const [];
      return decoded
          .whereType<Map<String, dynamic>>()
          .map(Client.fromJson)
          .toList();
    } catch (_) {
      return const [];
    }
  }

  DateTime? get clientsCachedAt =>
      DateTime.tryParse(_prefs.getString(_keyClientsAt) ?? '');

  // --- Offline invoice queue -----------------------------------------

  /// Always returns a growable list — callers (enqueue, removeQueued)
  /// mutate the result in place.
  List<QueuedInvoice> loadQueue() {
    final raw = _prefs.getString(_keyQueue);
    if (raw == null) return <QueuedInvoice>[];
    try {
      final decoded = jsonDecode(raw);
      if (decoded is! List) return <QueuedInvoice>[];
      return decoded
          .whereType<Map<String, dynamic>>()
          .map(QueuedInvoice.fromJson)
          .toList();
    } catch (_) {
      return <QueuedInvoice>[];
    }
  }

  Future<void> _saveQueue(List<QueuedInvoice> queue) async {
    await _prefs.setString(
      _keyQueue,
      jsonEncode(queue.map((q) => q.toJson()).toList()),
    );
  }

  /// Local id for a new queued invoice: timestamp + random suffix.
  static String newLocalId() {
    final random = Random().nextInt(1 << 32).toRadixString(16);
    return 'q_${DateTime.now().millisecondsSinceEpoch}_$random';
  }

  Future<QueuedInvoice> enqueue({
    required String warehouseId,
    String? clientId,
    String? paymentMethod,
    required List<DocLine> lines,
  }) async {
    final invoice = QueuedInvoice(
      localId: newLocalId(),
      createdAt: DateTime.now(),
      warehouseId: warehouseId,
      clientId: clientId,
      paymentMethod: paymentMethod,
      lines: List.of(lines),
    );
    final queue = loadQueue();
    queue.add(invoice);
    await _saveQueue(queue);
    return invoice;
  }

  Future<void> updateQueued(QueuedInvoice updated) async {
    final queue = loadQueue();
    final index = queue.indexWhere((q) => q.localId == updated.localId);
    if (index == -1) return;
    queue[index] = updated;
    await _saveQueue(queue);
  }

  Future<void> removeQueued(String localId) async {
    final queue = loadQueue()..removeWhere((q) => q.localId == localId);
    await _saveQueue(queue);
  }

  List<QueuedInvoice> get pendingQueue =>
      loadQueue().where((q) => q.status != QueueStatus.synced).toList();
}
