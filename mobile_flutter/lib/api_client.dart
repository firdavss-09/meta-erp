import 'dart:convert';

import 'package:http/http.dart' as http;

import 'models.dart';

/// Error from the meta-erp API.
///
/// The server answers errors as `{"error": "..."}` with the HTTP
/// status (see src/error.rs). `statusCode` is null when the request
/// never reached the server (no network / server down) — callers use
/// that to decide "offline, queue it" instead of "bad data, show it".
class ApiException implements Exception {
  ApiException(this.message, {this.statusCode});

  factory ApiException.fromResponse(http.Response response) {
    String message = 'HTTP ${response.statusCode}';
    try {
      final body = jsonDecode(response.body);
      if (body is Map<String, dynamic> && body['error'] is String) {
        message = body['error'] as String;
      }
    } catch (_) {
      if (response.body.isNotEmpty) message = response.body;
    }
    return ApiException(message, statusCode: response.statusCode);
  }

  factory ApiException.network(Object error) =>
      ApiException('Network error: $error');

  final String message;
  final int? statusCode;

  /// True when the server was never reached (as opposed to a 4xx/5xx).
  bool get isNetworkError => statusCode == null;

  @override
  String toString() => 'ApiException($statusCode): $message';
}

/// Thin typed client for the meta-erp REST API (see AGENTS.md §2-3).
///
/// Auth: `Authorization: Bearer <token>` when a token is set. The
/// main schema runs in open mode (no `roles:` in schema.yaml), so no
/// token is needed there; a server with roles requires a login first
/// (POST /api/login).
class ApiClient {
  ApiClient({required this.baseUrl, this.token, http.Client? httpClient})
      : _http = httpClient ?? http.Client();

  /// Base URL of the server, e.g. `http://localhost:3000`.
  /// Trailing slashes are stripped.
  final String baseUrl;
  final String? token;
  final http.Client _http;

  Uri _uri(String path) {
    final base = baseUrl.endsWith('/') ? baseUrl.substring(0, baseUrl.length - 1) : baseUrl;
    return Uri.parse('$base$path');
  }

  Map<String, String> get _headers => {
        'Content-Type': 'application/json',
        if (token != null && token!.isNotEmpty)
          'Authorization': 'Bearer $token',
      };

  Future<dynamic> _getJson(String path) async {
    late http.Response response;
    try {
      response = await _http.get(_uri(path), headers: _headers);
    } catch (e) {
      throw ApiException.network(e);
    }
    if (response.statusCode < 200 || response.statusCode >= 300) {
      throw ApiException.fromResponse(response);
    }
    return jsonDecode(response.body);
  }

  Future<Map<String, dynamic>> _postJson(
    String path,
    Map<String, dynamic> body,
  ) async {
    late http.Response response;
    try {
      response = await _http.post(
        _uri(path),
        headers: _headers,
        body: jsonEncode(body),
      );
    } catch (e) {
      throw ApiException.network(e);
    }
    if (response.statusCode < 200 || response.statusCode >= 300) {
      throw ApiException.fromResponse(response);
    }
    final decoded = jsonDecode(response.body);
    if (decoded is Map<String, dynamic>) return decoded;
    throw ApiException('Unexpected response from $path');
  }

  /// GET /health — public; used to test the server URL.
  Future<bool> checkHealth() async {
    final body = await _getJson('/health');
    return body is Map<String, dynamic> && body['status'] == 'ok';
  }

  /// POST /api/login -> the Bearer token for later calls.
  Future<String> login(String username, String password) async {
    final body = await _postJson('/api/login', {
      'username': username,
      'password': password,
    });
    final token = body['token'];
    if (token is! String || token.isEmpty) {
      throw ApiException('Login succeeded but returned no token');
    }
    return token;
  }

  /// GET /api/products — the full product list (JSON array).
  Future<List<Product>> listProducts() async {
    final body = await _getJson('/api/products');
    if (body is! List) throw ApiException('Unexpected /api/products response');
    return body.whereType<Map<String, dynamic>>().map(Product.fromJson).toList();
  }

  /// GET /api/clients.
  Future<List<Client>> listClients() async {
    final body = await _getJson('/api/clients');
    if (body is! List) throw ApiException('Unexpected /api/clients response');
    return body.whereType<Map<String, dynamic>>().map(Client.fromJson).toList();
  }

  /// GET /api/warehouses.
  Future<List<Warehouse>> listWarehouses() async {
    final body = await _getJson('/api/warehouses');
    if (body is! List) {
      throw ApiException('Unexpected /api/warehouses response');
    }
    return body
        .whereType<Map<String, dynamic>>()
        .map(Warehouse.fromJson)
        .toList();
  }

  /// GET /api/reports/stock.
  Future<List<StockRow>> stockReport() async {
    final body = await _getJson('/api/reports/stock');
    if (body is! List) {
      throw ApiException('Unexpected /api/reports/stock response');
    }
    return body
        .whereType<Map<String, dynamic>>()
        .map(StockRow.fromJson)
        .toList();
  }

  /// GET /api/reports/trial-balance.
  Future<TrialBalance> trialBalance() async {
    final body = await _getJson('/api/reports/trial-balance');
    if (body is! Map<String, dynamic>) {
      throw ApiException('Unexpected /api/reports/trial-balance response');
    }
    return TrialBalance.fromJson(body);
  }

  /// GET /api/reports/cogs.
  Future<CogsReport> cogsReport() async {
    final body = await _getJson('/api/reports/cogs');
    if (body is! Map<String, dynamic>) {
      throw ApiException('Unexpected /api/reports/cogs response');
    }
    return CogsReport.fromJson(body);
  }

  /// GET /api/system/verify-integrity.
  Future<IntegrityReport> verifyIntegrity() async {
    final body = await _getJson('/api/system/verify-integrity');
    if (body is! Map<String, dynamic>) {
      throw ApiException('Unexpected /api/system/verify-integrity response');
    }
    return IntegrityReport.fromJson(body);
  }

  /// POST /api/{entity} — create a row; returns the created row's id.
  /// For documents the body may carry `lines: [...]`.
  Future<String> createEntity(
    String entity,
    Map<String, dynamic> body,
  ) async {
    final created = await _postJson('/api/$entity', body);
    final id = created['id'];
    if (id is! String || id.isEmpty) {
      throw ApiException('Create $entity succeeded but returned no id');
    }
    return id;
  }

  /// POST /api/documents/{doc}/{id}/post — returns the post summary.
  Future<Map<String, dynamic>> postDocument(String doc, String id) async {
    return _postJson('/api/documents/$doc/$id/post', {});
  }

  /// Create + post a goods receipt (stock adjust): one call pair.
  /// `supplierId` is optional — a receipt without a supplier posts
  /// fine (the script only uses warehouse + lines).
  Future<String> createAndPostGoodsReceipt({
    required String warehouseId,
    String? supplierId,
    required List<DocLine> lines,
  }) async {
    final body = <String, dynamic>{
      'warehouse': warehouseId,
      'supplier': ?supplierId,
      'lines': lines.map((l) => l.toJson()).toList(),
    };
    final id = await createEntity('goods_receipt', body);
    await postDocument('goods_receipt', id);
    return id;
  }

  /// Create + post a sales invoice: one call pair.
  Future<String> createAndPostSalesInvoice({
    required String warehouseId,
    String? clientId,
    String? paymentMethod,
    required List<DocLine> lines,
  }) async {
    final body = <String, dynamic>{
      'warehouse': warehouseId,
      'client': ?clientId,
      'payment_method': ?paymentMethod,
      'lines': lines.map((l) => l.toJson()).toList(),
    };
    final id = await createEntity('sales_invoice', body);
    await postDocument('sales_invoice', id);
    return id;
  }

  /// Sync one queued offline invoice: create + post, returning the
  /// server document id. Throws [ApiException] on failure; the caller
  /// marks the queue item synced or failed.
  Future<String> syncQueuedInvoice(QueuedInvoice invoice) {
    return createAndPostSalesInvoice(
      warehouseId: invoice.warehouseId,
      clientId: invoice.clientId,
      paymentMethod: invoice.paymentMethod,
      lines: invoice.lines,
    );
  }
}
