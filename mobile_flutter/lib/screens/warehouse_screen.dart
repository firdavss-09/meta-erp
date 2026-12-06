import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../barcode.dart';
import '../models.dart';
import '../theme.dart';

/// Warehouse: searchable stock list + barcode scan-by-input with a
/// stock-adjust flow (create + post a goods_receipt).
///
/// Camera scanning is out of scope for this VM build, so scanning is
/// "scan-by-input": type or paste the barcode (or the product code)
/// and the app looks the product up in the fetched product list.
class WarehouseScreen extends StatefulWidget {
  const WarehouseScreen({super.key, required this.api});

  final ApiClient api;

  @override
  State<WarehouseScreen> createState() => _WarehouseScreenState();
}

class _WarehouseScreenState extends State<WarehouseScreen> {
  List<StockRow> _stock = [];
  List<Product> _products = [];
  List<Warehouse> _warehouses = [];
  List<Client> _clients = [];
  String _query = '';
  bool _loading = true;
  String? _error;

  @override
  void initState() {
    super.initState();
    _refresh();
  }

  Future<void> _refresh() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final results = await Future.wait([
        widget.api.stockReport(),
        widget.api.listProducts(),
        widget.api.listWarehouses(),
        widget.api.listClients(),
      ]);
      setState(() {
        _stock = results[0] as List<StockRow>;
        _products = results[1] as List<Product>;
        _warehouses = results[2] as List<Warehouse>;
        _clients = results[3] as List<Client>;
        _loading = false;
      });
    } on ApiException catch (e) {
      setState(() {
        _error = e.message;
        _loading = false;
      });
    }
  }

  List<StockRow> get _filtered {
    final q = _query.trim().toLowerCase();
    if (q.isEmpty) return _stock;
    return _stock
        .where(
          (r) =>
              r.productName.toLowerCase().contains(q) ||
              r.warehouseName.toLowerCase().contains(q),
        )
        .toList();
  }

  void _showSnack(String message, {bool isError = false}) {
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(message),
        backgroundColor: isError ? AppTokens.danger : null,
      ),
    );
  }

  Future<void> _openScanSheet() async {
    final changed = await showModalBottomSheet<bool>(
      context: context,
      isScrollControlled: true,
      builder: (context) => _ScanSheet(
        api: widget.api,
        products: _products,
        warehouses: _warehouses,
        clients: _clients,
        stock: _stock,
      ),
    );
    if (changed == true) {
      _showSnack('Stock adjusted');
      await _refresh();
    }
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: const Text('Warehouse'),
        actions: [
          IconButton(
            icon: const Icon(Icons.refresh_outlined),
            tooltip: 'Refresh',
            onPressed: _refresh,
          ),
        ],
      ),
      body: Column(
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 16, 16, 8),
            child: TextField(
              decoration: const InputDecoration(
                prefixIcon: Icon(Icons.search_outlined),
                hintText: 'Search product or warehouse',
              ),
              onChanged: (value) => setState(() => _query = value),
            ),
          ),
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
            child: SizedBox(
              width: double.infinity,
              child: OutlinedButton.icon(
                onPressed: _openScanSheet,
                icon: const Icon(Icons.qr_code_scanner_outlined),
                label: const Text('Scan barcode / adjust stock'),
              ),
            ),
          ),
          Expanded(
            child: _loading
                ? const Center(child: CircularProgressIndicator())
                : _error != null
                    ? Center(
                        child: Padding(
                          padding: const EdgeInsets.all(24),
                          child: Column(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              const Icon(Icons.cloud_off_outlined, size: 40),
                              const SizedBox(height: 12),
                              Text(
                                _error!,
                                textAlign: TextAlign.center,
                              ),
                              const SizedBox(height: 16),
                              OutlinedButton(
                                onPressed: _refresh,
                                child: const Text('Retry'),
                              ),
                            ],
                          ),
                        ),
                      )
                    : _filtered.isEmpty
                        ? const Center(
                            child: Text('No stock rows match the search.'),
                          )
                        : ListView.separated(
                            padding: const EdgeInsets.fromLTRB(16, 0, 16, 16),
                            itemCount: _filtered.length,
                            separatorBuilder: (_, _) =>
                                const SizedBox(height: 8),
                            itemBuilder: (context, index) {
                              final row = _filtered[index];
                              return Card(
                                child: ListTile(
                                  title: Text(row.productName),
                                  subtitle: Text(row.warehouseName),
                                  trailing: MonoText(
                                    fmtQty(row.balance),
                                    style: const TextStyle(fontSize: 16),
                                  ),
                                ),
                              );
                            },
                          ),
          ),
        ],
      ),
    );
  }
}

class _ScanSheet extends StatefulWidget {
  const _ScanSheet({
    required this.api,
    required this.products,
    required this.warehouses,
    required this.clients,
    required this.stock,
  });

  final ApiClient api;
  final List<Product> products;
  final List<Warehouse> warehouses;
  final List<Client> clients;
  final List<StockRow> stock;

  @override
  State<_ScanSheet> createState() => _ScanSheetState();
}

class _ScanSheetState extends State<_ScanSheet> {
  final _barcodeController = TextEditingController();
  final _qtyController = TextEditingController(text: '1');
  final _priceController = TextEditingController();
  Product? _found;
  String? _lookupMessage;
  String? _warehouseId;
  String? _supplierId;
  bool _posting = false;

  @override
  void initState() {
    super.initState();
    if (widget.warehouses.isNotEmpty) {
      _warehouseId = widget.warehouses.first.id;
    }
  }

  @override
  void dispose() {
    _barcodeController.dispose();
    _qtyController.dispose();
    _priceController.dispose();
    super.dispose();
  }

  void _lookup() {
    final found = findByBarcode(widget.products, _barcodeController.text);
    setState(() {
      _found = found;
      if (found == null) {
        _lookupMessage =
            'No product matches "${_barcodeController.text.trim()}". '
            'Try the product code (e.g. P-001).';
      } else {
        _lookupMessage = null;
        _priceController.text = found.price.toStringAsFixed(2);
      }
    });
  }

  double _onHand(Product product) {
    return widget.stock
        .where(
          (r) => r.productId == product.id && r.warehouseId == _warehouseId,
        )
        .fold<double>(0, (sum, r) => sum + r.balance);
  }

  Future<void> _adjust() async {
    final product = _found;
    if (product == null || _warehouseId == null) return;
    final qty = double.tryParse(_qtyController.text.trim());
    final price = double.tryParse(_priceController.text.trim());
    if (qty == null || qty <= 0) {
      setState(() => _lookupMessage = 'Enter a quantity greater than 0.');
      return;
    }
    if (price == null || price < 0) {
      setState(() => _lookupMessage = 'Enter a valid unit price.');
      return;
    }
    setState(() => _posting = true);
    try {
      await widget.api.createAndPostGoodsReceipt(
        warehouseId: _warehouseId!,
        supplierId: _supplierId,
        lines: [DocLine(productId: product.id, quantity: qty, price: price)],
      );
      if (!mounted) return;
      Navigator.of(context).pop(true);
    } on ApiException catch (e) {
      if (!mounted) return;
      setState(() {
        _posting = false;
        _lookupMessage = e.message;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: EdgeInsets.only(
        left: 16,
        right: 16,
        top: 16,
        bottom: MediaQuery.of(context).viewInsets.bottom + 16,
      ),
      child: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text('Scan barcode', style: Theme.of(context).textTheme.titleLarge),
            const SizedBox(height: 4),
            Text(
              'Camera scanning is not available in this build — type or '
              'paste the barcode (or product code) instead.',
              style: Theme.of(context).textTheme.bodySmall,
            ),
            const SizedBox(height: 16),
            Row(
              children: [
                Expanded(
                  child: TextField(
                    controller: _barcodeController,
                    decoration: const InputDecoration(
                      labelText: 'Barcode / product code',
                      prefixIcon: Icon(Icons.qr_code_scanner_outlined),
                    ),
                    textInputAction: TextInputAction.search,
                    onSubmitted: (_) => _lookup(),
                  ),
                ),
                const SizedBox(width: 8),
                ElevatedButton(
                  onPressed: _lookup,
                  child: const Text('Find'),
                ),
              ],
            ),
            if (_lookupMessage != null) ...[
              const SizedBox(height: 12),
              Text(
                _lookupMessage!,
                style: TextStyle(
                  color: _found == null ? AppTokens.danger : null,
                ),
              ),
            ],
            if (_found != null) ...[
              const SizedBox(height: 16),
              Card(
                child: Padding(
                  padding: const EdgeInsets.all(16),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        _found!.name,
                        style: Theme.of(context).textTheme.titleMedium,
                      ),
                      const SizedBox(height: 4),
                      MonoText(
                        'Code ${_found!.code}  ·  Price ${fmtMoney(_found!.price)}',
                      ),
                      const SizedBox(height: 4),
                      Text(
                        'On hand in selected warehouse: '
                        '${fmtQty(_onHand(_found!))}',
                      ),
                    ],
                  ),
                ),
              ),
              const SizedBox(height: 16),
              DropdownMenu<String>(
                label: const Text('Warehouse'),
                initialSelection: _warehouseId,
                width: double.infinity,
                dropdownMenuEntries: widget.warehouses
                    .map(
                      (w) => DropdownMenuEntry(value: w.id, label: w.name),
                    )
                    .toList(),
                onSelected: (value) =>
                    setState(() => _warehouseId = value),
              ),
              const SizedBox(height: 12),
              DropdownMenu<String?>(
                label: const Text('Supplier (optional)'),
                initialSelection: _supplierId,
                width: double.infinity,
                dropdownMenuEntries: [
                  const DropdownMenuEntry<String?>(
                    value: null,
                    label: 'No supplier',
                  ),
                  ...widget.clients.map(
                    (c) => DropdownMenuEntry<String?>(
                      value: c.id,
                      label: c.name,
                    ),
                  ),
                ],
                onSelected: (value) =>
                    setState(() => _supplierId = value),
              ),
              const SizedBox(height: 12),
              Row(
                children: [
                  Expanded(
                    child: TextField(
                      controller: _qtyController,
                      decoration: const InputDecoration(
                        labelText: 'Quantity to add',
                      ),
                      keyboardType: const TextInputType.numberWithOptions(
                        decimal: true,
                      ),
                    ),
                  ),
                  const SizedBox(width: 12),
                  Expanded(
                    child: TextField(
                      controller: _priceController,
                      decoration: const InputDecoration(
                        labelText: 'Unit price',
                      ),
                      keyboardType: const TextInputType.numberWithOptions(
                        decimal: true,
                      ),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 16),
              ElevatedButton.icon(
                onPressed: _posting ? null : _adjust,
                icon: _posting
                    ? const SizedBox(
                        width: 16,
                        height: 16,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      )
                    : const Icon(Icons.add_outlined),
                label: Text(_posting ? 'Posting…' : 'Add stock (receipt)'),
              ),
            ],
          ],
        ),
      ),
    );
  }
}
