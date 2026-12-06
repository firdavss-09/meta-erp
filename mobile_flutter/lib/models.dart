/// Data models for the meta-erp REST API.
///
/// Wire shapes (see src/api.rs / src/db.rs / src/fifo.rs):
/// - `GET /api/{entity}` returns a JSON array of rows; money and
///   quantities arrive as JSON numbers (the server's `decimal_json`).
/// - `GET /api/reports/stock` returns
///   `[{product, product_name, warehouse, warehouse_name, balance}]`.
/// - `GET /api/reports/trial-balance` returns
///   `{accounts: [{account, name, debit, credit, balance}],
///    total_debit, total_credit, total_balance}`.
/// - `GET /api/reports/cogs` returns
///   `{rows: [...], total_revenue, total_cogs, total_profit}`.
/// - `GET /api/system/verify-integrity` returns
///   `{ok, checked, legacy, broken: [{table, id, reason, ...}]}`.
/// - Errors are `{"error": "..."}` with the HTTP status code.
library;

double _asDouble(dynamic value, [double fallback = 0]) {
  if (value is num) return value.toDouble();
  if (value is String) return double.tryParse(value) ?? fallback;
  return fallback;
}

String _asString(dynamic value, [String fallback = '']) {
  if (value is String) return value;
  if (value == null) return fallback;
  return value.toString();
}

class Product {
  Product({
    required this.id,
    required this.code,
    required this.name,
    required this.price,
    this.unit,
    this.unitsInPackage,
    this.barcode,
  });

  factory Product.fromJson(Map<String, dynamic> json) => Product(
        id: _asString(json['id']),
        code: _asString(json['code']),
        name: _asString(json['name']),
        price: _asDouble(json['price']),
        unit: json['unit'] as String?,
        unitsInPackage: json['units_in_package'] == null
            ? null
            : _asDouble(json['units_in_package']),
        // The main schema has no barcode field; the pos-offline config
        // pack does. Null here means "this server has no barcodes".
        barcode: json['barcode'] as String?,
      );

  Map<String, dynamic> toJson() => {
        'id': id,
        'code': code,
        'name': name,
        'price': price,
        if (unit != null) 'unit': unit,
        if (unitsInPackage != null) 'units_in_package': unitsInPackage,
        if (barcode != null) 'barcode': barcode,
      };

  final String id;
  final String code;
  final String name;
  final double price;
  final String? unit;
  final double? unitsInPackage;
  final String? barcode;
}

class Client {
  Client({required this.id, required this.name, this.phone});

  factory Client.fromJson(Map<String, dynamic> json) => Client(
        id: _asString(json['id']),
        name: _asString(json['name']),
        phone: json['phone'] as String?,
      );

  Map<String, dynamic> toJson() => {
        'id': id,
        'name': name,
        if (phone != null) 'phone': phone,
      };

  final String id;
  final String name;
  final String? phone;
}

class Warehouse {
  Warehouse({required this.id, required this.name});

  factory Warehouse.fromJson(Map<String, dynamic> json) => Warehouse(
        id: _asString(json['id']),
        name: _asString(json['name']),
      );

  Map<String, dynamic> toJson() => {'id': id, 'name': name};

  final String id;
  final String name;
}

class StockRow {
  StockRow({
    required this.productId,
    required this.productName,
    required this.warehouseId,
    required this.warehouseName,
    required this.balance,
  });

  factory StockRow.fromJson(Map<String, dynamic> json) => StockRow(
        productId: _asString(json['product']),
        productName: _asString(json['product_name']),
        warehouseId: _asString(json['warehouse']),
        warehouseName: _asString(json['warehouse_name']),
        balance: _asDouble(json['balance']),
      );

  final String productId;
  final String productName;
  final String warehouseId;
  final String warehouseName;
  final double balance;
}

class TrialAccount {
  TrialAccount({
    required this.account,
    required this.name,
    required this.debit,
    required this.credit,
    required this.balance,
  });

  factory TrialAccount.fromJson(Map<String, dynamic> json) => TrialAccount(
        account: _asString(json['account']),
        name: _asString(json['name']),
        debit: _asDouble(json['debit']),
        credit: _asDouble(json['credit']),
        balance: _asDouble(json['balance']),
      );

  final String account;
  final String name;
  final double debit;
  final double credit;
  final double balance;
}

class TrialBalance {
  TrialBalance({
    required this.accounts,
    required this.totalDebit,
    required this.totalCredit,
    required this.totalBalance,
  });

  factory TrialBalance.fromJson(Map<String, dynamic> json) {
    final accountsJson = json['accounts'];
    final accounts = accountsJson is List
        ? accountsJson
            .whereType<Map<String, dynamic>>()
            .map(TrialAccount.fromJson)
            .toList()
        : <TrialAccount>[];
    return TrialBalance(
      accounts: accounts,
      totalDebit: _asDouble(json['total_debit']),
      totalCredit: _asDouble(json['total_credit']),
      totalBalance: _asDouble(json['total_balance']),
    );
  }

  final List<TrialAccount> accounts;
  final double totalDebit;
  final double totalCredit;
  final double totalBalance;
}

class CogsReport {
  CogsReport({
    required this.totalRevenue,
    required this.totalCogs,
    required this.totalProfit,
    required this.rows,
  });

  factory CogsReport.fromJson(Map<String, dynamic> json) => CogsReport(
        totalRevenue: _asDouble(json['total_revenue']),
        totalCogs: _asDouble(json['total_cogs']),
        totalProfit: _asDouble(json['total_profit']),
        rows: json['rows'] is List
            ? List<Map<String, dynamic>>.from(
                (json['rows'] as List).whereType<Map<String, dynamic>>(),
              )
            : const [],
      );

  final double totalRevenue;
  final double totalCogs;
  final double totalProfit;
  final List<Map<String, dynamic>> rows;
}

class IntegrityBreak {
  IntegrityBreak({
    required this.table,
    required this.id,
    required this.reason,
  });

  factory IntegrityBreak.fromJson(Map<String, dynamic> json) =>
      IntegrityBreak(
        table: _asString(json['table']),
        id: _asString(json['id']),
        reason: _asString(json['reason']),
      );

  final String table;
  final String id;
  final String reason;
}

class IntegrityReport {
  IntegrityReport({
    required this.ok,
    required this.checked,
    required this.legacy,
    required this.broken,
  });

  factory IntegrityReport.fromJson(Map<String, dynamic> json) {
    final brokenJson = json['broken'];
    return IntegrityReport(
      ok: json['ok'] == true,
      checked: json['checked'] is num ? (json['checked'] as num).toInt() : 0,
      legacy: json['legacy'] is num ? (json['legacy'] as num).toInt() : 0,
      broken: brokenJson is List
          ? brokenJson
              .whereType<Map<String, dynamic>>()
              .map(IntegrityBreak.fromJson)
              .toList()
          : const [],
    );
  }

  final bool ok;
  final int checked;
  final int legacy;
  final List<IntegrityBreak> broken;
}

/// One line of a sales invoice / goods receipt.
class DocLine {
  DocLine({
    required this.productId,
    required this.quantity,
    required this.price,
  });

  factory DocLine.fromJson(Map<String, dynamic> json) => DocLine(
        productId: _asString(json['product']),
        quantity: _asDouble(json['quantity']),
        price: _asDouble(json['price']),
      );

  Map<String, dynamic> toJson() => {
        'product': productId,
        'quantity': quantity,
        'price': price,
      };

  double get total => quantity * price;

  final String productId;
  final double quantity;
  final double price;
}

enum QueueStatus { pending, synced, failed }

/// A sales invoice created while offline (or while the create call
/// failed with a network error), waiting to be synced to the server.
/// Syncing creates the document via `POST /api/sales_invoice` and
/// then posts it via `POST /api/documents/sales_invoice/{id}/post`.
class QueuedInvoice {
  QueuedInvoice({
    required this.localId,
    required this.createdAt,
    required this.warehouseId,
    this.clientId,
    this.paymentMethod,
    required this.lines,
    this.status = QueueStatus.pending,
    this.serverId,
    this.error,
  });

  factory QueuedInvoice.fromJson(Map<String, dynamic> json) {
    final linesJson = json['lines'];
    return QueuedInvoice(
      localId: _asString(json['local_id']),
      createdAt: DateTime.tryParse(_asString(json['created_at'])) ??
          DateTime.fromMillisecondsSinceEpoch(0),
      warehouseId: _asString(json['warehouse']),
      clientId: json['client'] as String?,
      paymentMethod: json['payment_method'] as String?,
      lines: linesJson is List
          ? linesJson
              .whereType<Map<String, dynamic>>()
              .map(DocLine.fromJson)
              .toList()
          : const [],
      status: QueueStatus.values.firstWhere(
        (s) => s.name == json['status'],
        orElse: () => QueueStatus.pending,
      ),
      serverId: json['server_id'] as String?,
      error: json['error'] as String?,
    );
  }

  Map<String, dynamic> toJson() => {
        'local_id': localId,
        'created_at': createdAt.toIso8601String(),
        'warehouse': warehouseId,
        if (clientId != null) 'client': clientId,
        if (paymentMethod != null) 'payment_method': paymentMethod,
        'lines': lines.map((l) => l.toJson()).toList(),
        'status': status.name,
        if (serverId != null) 'server_id': serverId,
        if (error != null) 'error': error,
      };

  /// The exact JSON body the server's create endpoint expects.
  Map<String, dynamic> toCreateBody() => {
        'warehouse': warehouseId,
        if (clientId != null) 'client': clientId,
        if (paymentMethod != null) 'payment_method': paymentMethod,
        'lines': lines.map((l) => l.toJson()).toList(),
      };

  double get total => lines.fold(0, (sum, line) => sum + line.total);

  QueuedInvoice copyWith({
    QueueStatus? status,
    String? serverId,
    String? error,
  }) =>
      QueuedInvoice(
        localId: localId,
        createdAt: createdAt,
        warehouseId: warehouseId,
        clientId: clientId,
        paymentMethod: paymentMethod,
        lines: lines,
        status: status ?? this.status,
        serverId: serverId ?? this.serverId,
        error: error ?? this.error,
      );

  final String localId;
  final DateTime createdAt;
  final String warehouseId;
  final String? clientId;
  final String? paymentMethod;
  final List<DocLine> lines;
  final QueueStatus status;
  final String? serverId;
  final String? error;
}
