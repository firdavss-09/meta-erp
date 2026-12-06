import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../models.dart';
import '../offline_cache.dart';
import '../theme.dart';

/// Sales Agent: create sales invoices from the locally cached
/// products + clients, and sync the offline queue when back online.
///
/// Flow: while the server is reachable the invoice is created + posted
/// immediately. With "Offline mode" on — or when the create call fails
/// with a network error — the invoice is queued locally and synced
/// later (create + post per item, marked synced/failed individually).
class SalesScreen extends StatefulWidget {
  const SalesScreen({
    super.key,
    required this.api,
    required this.cache,
  });

  final ApiClient api;
  final OfflineCache cache;

  @override
  State<SalesScreen> createState() => _SalesScreenState();
}

const _paymentMethods = ['cash', 'card', 'transfer'];

class _SalesScreenState extends State<SalesScreen> {
  List<Product> _products = [];
  List<Client> _clients = [];
  List<Warehouse> _warehouses = [];
  List<QueuedInvoice> _queue = [];
  String? _warehouseId;
  String? _clientId;
  String _paymentMethod = 'cash';
  bool _offlineMode = false;
  bool _loading = true;
  bool _syncing = false;
  String? _statusMessage;
  String? _loadError;

  // Draft invoice lines being built.
  final List<DocLine> _lines = [];
  String? _lineProductId;
  final _qtyController = TextEditingController(text: '1');

  @override
  void initState() {
    super.initState();
    _products = widget.cache.loadProducts();
    _clients = widget.cache.loadClients();
    _queue = widget.cache.loadQueue();
    _refreshReferenceData();
  }

  @override
  void dispose() {
    _qtyController.dispose();
    super.dispose();
  }

  Future<void> _refreshReferenceData() async {
    setState(() => _loading = true);
    try {
      final results = await Future.wait([
        widget.api.listProducts(),
        widget.api.listClients(),
        widget.api.listWarehouses(),
      ]);
      final products = results[0] as List<Product>;
      final clients = results[1] as List<Client>;
      final warehouses = results[2] as List<Warehouse>;
      await widget.cache.saveProducts(products);
      await widget.cache.saveClients(clients);
      setState(() {
        _products = products;
        _clients = clients;
        _warehouses = warehouses;
        _warehouseId ??= warehouses.isNotEmpty ? warehouses.first.id : null;
        _loading = false;
        _loadError = null;
      });
    } on ApiException catch (e) {
      // Offline: keep using the cache; the queue still works.
      setState(() {
        _loading = false;
        _loadError = e.isNetworkError
            ? 'Offline — using cached products and clients.'
            : e.message;
        if (_warehouses.isEmpty && _products.isNotEmpty) {
          // Without warehouses from the server we cannot create an
          // invoice at all; the user must reconnect.
          _loadError =
              'Could not load warehouses: ${e.message}. Reconnect to sell.';
        }
      });
    }
  }

  void _reloadQueue() {
    setState(() => _queue = widget.cache.loadQueue());
  }

  Product? get _selectedLineProduct {
    if (_lineProductId == null) return null;
    for (final p in _products) {
      if (p.id == _lineProductId) return p;
    }
    return null;
  }

  double get _draftTotal =>
      _lines.fold(0, (sum, line) => sum + line.total);

  void _addLine() {
    final product = _selectedLineProduct;
    final qty = double.tryParse(_qtyController.text.trim());
    if (product == null || qty == null || qty <= 0) {
      setState(
        () => _statusMessage = 'Pick a product and a quantity above 0.',
      );
      return;
    }
    setState(() {
      _lines.add(
        DocLine(productId: product.id, quantity: qty, price: product.price),
      );
      _statusMessage = null;
    });
  }

  Future<void> _submit() async {
    if (_warehouseId == null) {
      setState(() => _statusMessage = 'No warehouse available — reconnect first.');
      return;
    }
    if (_lines.isEmpty) {
      setState(() => _statusMessage = 'Add at least one line first.');
      return;
    }
    final lines = List<DocLine>.of(_lines);
    final warehouseId = _warehouseId!;
    final clientId = _clientId;
    final paymentMethod = _paymentMethod;

    if (!_offlineMode) {
      try {
        final id = await widget.api.createAndPostSalesInvoice(
          warehouseId: warehouseId,
          clientId: clientId,
          paymentMethod: paymentMethod,
          lines: lines,
        );
        setState(() {
          _lines.clear();
          _statusMessage = 'Invoice posted (server id ${id.substring(0, 8)}…).';
        });
        return;
      } on ApiException catch (e) {
        if (!e.isNetworkError) {
          // A real server error (e.g. not enough stock): show it,
          // do not queue — retrying would fail the same way.
          setState(() => _statusMessage = 'Server refused: ${e.message}');
          return;
        }
        // Network failed mid-submit: fall through and queue it.
      }
    }

    final queued = await widget.cache.enqueue(
      warehouseId: warehouseId,
      clientId: clientId,
      paymentMethod: paymentMethod,
      lines: lines,
    );
    setState(() {
      _lines.clear();
      _queue = widget.cache.loadQueue();
      _statusMessage =
          'Saved offline (queue ${queued.localId}). Sync it when back online.';
    });
  }

  /// Sync every pending/failed item: create + post, one at a time,
  /// marking each synced or failed with the server's message.
  Future<void> _syncQueue() async {
    setState(() {
      _syncing = true;
      _statusMessage = null;
    });
    var synced = 0;
    var failed = 0;
    final pending = widget.cache.loadQueue().where(
      (q) => q.status != QueueStatus.synced,
    );
    for (final item in pending) {
      try {
        final serverId = await widget.api.syncQueuedInvoice(item);
        await widget.cache.updateQueued(
          item.copyWith(status: QueueStatus.synced, serverId: serverId),
        );
        synced++;
      } on ApiException catch (e) {
        if (e.isNetworkError) {
          // Still offline: stop here, leave the rest pending.
          break;
        }
        await widget.cache.updateQueued(
          item.copyWith(status: QueueStatus.failed, error: e.message),
        );
        failed++;
      }
    }
    if (!mounted) return;
    setState(() {
      _syncing = false;
      _queue = widget.cache.loadQueue();
      _statusMessage = synced == 0 && failed == 0
          ? 'Still offline — the queue is unchanged.'
          : 'Sync done: $synced posted, $failed failed.';
    });
  }

  Future<void> _deleteQueued(QueuedInvoice item) async {
    await widget.cache.removeQueued(item.localId);
    _reloadQueue();
  }

  String _formatDate(DateTime at) {
    final local = at.toLocal();
    String two(int n) => n.toString().padLeft(2, '0');
    return '${local.year}-${two(local.month)}-${two(local.day)} '
        '${two(local.hour)}:${two(local.minute)}';
  }

  String _productName(String id) {
    for (final p in _products) {
      if (p.id == id) return p.name;
    }
    return id;
  }

  String _clientName(String? id) {
    if (id == null) return 'No client';
    for (final c in _clients) {
      if (c.id == id) return c.name;
    }
    return id;
  }

  String _warehouseName(String id) {
    for (final w in _warehouses) {
      if (w.id == id) return w.name;
    }
    return id;
  }

  @override
  Widget build(BuildContext context) {
    final pendingCount =
        _queue.where((q) => q.status != QueueStatus.synced).length;
    return Scaffold(
      appBar: AppBar(
        title: const Text('Sales'),
        actions: [
          IconButton(
            icon: const Icon(Icons.refresh_outlined),
            tooltip: 'Refresh products / clients',
            onPressed: _refreshReferenceData,
          ),
        ],
      ),
      body: _loading
          ? const Center(child: CircularProgressIndicator())
          : ListView(
              padding: const EdgeInsets.all(16),
              children: [
                if (_loadError != null)
                  _Notice(text: _loadError!, isError: false),
                Row(
                  children: [
                    const Expanded(
                      child: Text(
                        'Offline mode',
                        style: TextStyle(fontWeight: FontWeight.w600),
                      ),
                    ),
                    Switch(
                      value: _offlineMode,
                      onChanged: (value) =>
                          setState(() => _offlineMode = value),
                    ),
                  ],
                ),
                Text(
                  _offlineMode
                      ? 'Invoices are queued locally and synced later.'
                      : 'Invoices post to the server immediately; a '
                          'network failure queues them instead.',
                  style: Theme.of(context).textTheme.bodySmall,
                ),
                const SizedBox(height: 16),
                Text('New invoice', style: Theme.of(context).textTheme.titleMedium),
                const SizedBox(height: 8),
                DropdownMenu<String>(
                  label: const Text('Warehouse'),
                  initialSelection: _warehouseId,
                  width: double.infinity,
                  dropdownMenuEntries: _warehouses
                      .map((w) => DropdownMenuEntry(value: w.id, label: w.name))
                      .toList(),
                  onSelected: (value) =>
                      setState(() => _warehouseId = value),
                ),
                const SizedBox(height: 12),
                DropdownMenu<String?>(
                  label: const Text('Client'),
                  initialSelection: _clientId,
                  width: double.infinity,
                  dropdownMenuEntries: [
                    const DropdownMenuEntry<String?>(
                      value: null,
                      label: 'No client',
                    ),
                    ..._clients.map(
                      (c) => DropdownMenuEntry<String?>(
                        value: c.id,
                        label: c.name,
                      ),
                    ),
                  ],
                  onSelected: (value) => setState(() => _clientId = value),
                ),
                const SizedBox(height: 12),
                DropdownMenu<String>(
                  label: const Text('Payment method'),
                  initialSelection: _paymentMethod,
                  width: double.infinity,
                  dropdownMenuEntries: _paymentMethods
                      .map((m) => DropdownMenuEntry(value: m, label: m))
                      .toList(),
                  onSelected: (value) {
                    if (value != null) {
                      setState(() => _paymentMethod = value);
                    }
                  },
                ),
                const SizedBox(height: 16),
                Text('Lines', style: Theme.of(context).textTheme.titleMedium),
                const SizedBox(height: 8),
                Row(
                  children: [
                    Expanded(
                      flex: 3,
                      child: DropdownMenu<String>(
                        label: const Text('Product'),
                        width: double.infinity,
                        dropdownMenuEntries: _products
                            .map(
                              (p) => DropdownMenuEntry(
                                value: p.id,
                                label: '${p.name} — ${fmtMoney(p.price)}',
                              ),
                            )
                            .toList(),
                        onSelected: (value) =>
                            setState(() => _lineProductId = value),
                      ),
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: TextField(
                        controller: _qtyController,
                        decoration: const InputDecoration(labelText: 'Qty'),
                        keyboardType: const TextInputType.numberWithOptions(
                          decimal: true,
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                    IconButton(
                      icon: const Icon(Icons.add_circle_outline),
                      tooltip: 'Add line',
                      onPressed: _addLine,
                    ),
                  ],
                ),
                if (_products.isEmpty)
                  Padding(
                    padding: const EdgeInsets.only(top: 8),
                    child: Text(
                      'No cached products yet — connect to the server '
                      'once to load them.',
                      style: Theme.of(context).textTheme.bodySmall,
                    ),
                  ),
                for (var i = 0; i < _lines.length; i++)
                  Padding(
                    padding: const EdgeInsets.only(top: 8),
                    child: Card(
                      child: ListTile(
                        title: Text(_productName(_lines[i].productId)),
                        subtitle: MonoText(
                          '${fmtQty(_lines[i].quantity)} × '
                          '${fmtMoney(_lines[i].price)}',
                        ),
                        trailing: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            MonoText(fmtMoney(_lines[i].total)),
                            IconButton(
                              icon: const Icon(Icons.delete_outline),
                              tooltip: 'Remove line',
                              onPressed: () =>
                                  setState(() => _lines.removeAt(i)),
                            ),
                          ],
                        ),
                      ),
                    ),
                  ),
                if (_lines.isNotEmpty) ...[
                  const SizedBox(height: 12),
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      const Text(
                        'Total',
                        style: TextStyle(fontWeight: FontWeight.w600),
                      ),
                      MonoText(
                        fmtMoney(_draftTotal),
                        style: const TextStyle(fontWeight: FontWeight.w600),
                      ),
                    ],
                  ),
                ],
                const SizedBox(height: 16),
                ElevatedButton.icon(
                  onPressed: _submit,
                  icon: Icon(
                    _offlineMode
                        ? Icons.save_outlined
                        : Icons.receipt_long_outlined,
                  ),
                  label: Text(
                    _offlineMode ? 'Save offline' : 'Create + post invoice',
                  ),
                ),
                if (_statusMessage != null) ...[
                  const SizedBox(height: 12),
                  _Notice(text: _statusMessage!),
                ],
                const SizedBox(height: 24),
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        'Offline queue ($pendingCount pending)',
                        style: Theme.of(context).textTheme.titleMedium,
                      ),
                    ),
                    OutlinedButton.icon(
                      onPressed: _syncing || pendingCount == 0
                          ? null
                          : _syncQueue,
                      icon: _syncing
                          ? const SizedBox(
                              width: 16,
                              height: 16,
                              child:
                                  CircularProgressIndicator(strokeWidth: 2),
                            )
                          : const Icon(Icons.sync_outlined),
                      label: Text(_syncing ? 'Syncing…' : 'Sync now'),
                    ),
                  ],
                ),
                const SizedBox(height: 8),
                if (_queue.isEmpty)
                  const Text('Queue is empty.'),
                for (final item in _queue)
                  Padding(
                    padding: const EdgeInsets.only(bottom: 8),
                    child: Card(
                      child: ListTile(
                        leading: Icon(
                          item.status == QueueStatus.synced
                              ? Icons.check_circle_outline
                              : item.status == QueueStatus.failed
                                  ? Icons.error_outline
                                  : Icons.schedule_outlined,
                          color: item.status == QueueStatus.synced
                              ? AppTokens.ok
                              : item.status == QueueStatus.failed
                                  ? AppTokens.danger
                                  : AppTokens.warn,
                        ),
                        title: Text(
                          '${_clientName(item.clientId)} — '
                          '${_warehouseName(item.warehouseId)}',
                        ),
                        subtitle: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              '${item.lines.length} lines · '
                              '${_formatDate(item.createdAt)}',
                            ),
                            if (item.error != null)
                              Text(
                                item.error!,
                                style: const TextStyle(
                                  color: AppTokens.danger,
                                ),
                              ),
                            if (item.serverId != null)
                              MonoText('Server: ${item.serverId}'),
                          ],
                        ),
                        trailing: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            MonoText(fmtMoney(item.total)),
                            IconButton(
                              icon: const Icon(Icons.delete_outline),
                              tooltip: 'Delete from queue',
                              onPressed: () => _deleteQueued(item),
                            ),
                          ],
                        ),
                      ),
                    ),
                  ),
              ],
            ),
    );
  }
}

class _Notice extends StatelessWidget {
  const _Notice({required this.text, this.isError = true});

  final String text;
  final bool isError;

  @override
  Widget build(BuildContext context) {
    final isDark = Theme.of(context).brightness == Brightness.dark;
    final background = isError
        ? (isDark ? const Color(0xFF450A0A) : AppTokens.dangerBackground)
        : (isDark ? const Color(0xFF1E293B) : AppTokens.warnBackground);
    final foreground = isError ? AppTokens.danger : AppTokens.warn;
    return Container(
      padding: const EdgeInsets.all(12),
      margin: const EdgeInsets.only(bottom: 12),
      decoration: BoxDecoration(
        color: background,
        borderRadius: BorderRadius.circular(AppTokens.radius),
        border: Border.all(color: foreground, width: AppTokens.borderWidth),
      ),
      child: Text(text, style: TextStyle(color: foreground)),
    );
  }
}
