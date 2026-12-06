import 'dart:convert';
import 'dart:io';

import 'error.dart';

/// One raw HTTP response, as seen by the transport layer.
class MetaErpResponse {
  final int statusCode;
  final String body;

  const MetaErpResponse(this.statusCode, this.body);
}

/// Transport function: method + uri + headers + optional JSON body
/// string -> raw response. The default transport uses dart:io
/// HttpClient; tests inject a fake one (no server needed).
typedef MetaErpTransport = Future<MetaErpResponse> Function(
  String method,
  Uri uri,
  Map<String, String> headers,
  String? body,
);

Future<MetaErpResponse> _httpClientTransport(
  String method,
  Uri uri,
  Map<String, String> headers,
  String? body,
) async {
  final http = HttpClient();
  try {
    final request = await http.openUrl(method, uri);
    headers.forEach(request.headers.set);
    if (body != null) request.write(body);
    final response = await request.close();
    final text = await response.transform(utf8.decoder).join();
    return MetaErpResponse(response.statusCode, text);
  } finally {
    http.close();
  }
}

/// Client for a meta-erp server.
///
/// ```dart
/// final client = MetaErpClient('http://localhost:3000', token: '...');
/// final products = await client.list('products');
/// ```
class MetaErpClient {
  /// Base URL, e.g. `http://localhost:3000` (trailing slash is ignored).
  final String baseUrl;

  /// Bearer token from POST /api/login, or null in open mode.
  final String? token;

  final MetaErpTransport _transport;

  MetaErpClient(this.baseUrl, {this.token, MetaErpTransport? transport})
      : _transport = transport ?? _httpClientTransport;

  String get _base => baseUrl.replaceAll(RegExp(r'/+$'), '');

  Future<dynamic> _request(
    String method,
    String path, {
    Map<String, dynamic>? body,
    Map<String, String?>? params,
  }) async {
    var url = '$_base$path';
    if (params != null) {
      final query = <String, String>{};
      params.forEach((k, v) {
        if (v != null) query[k] = v;
      });
      if (query.isNotEmpty) url += '?${Uri(queryParameters: query).query}';
    }
    final headers = <String, String>{'Accept': 'application/json'};
    if (token != null) headers['Authorization'] = 'Bearer $token';
    String? encoded;
    if (body != null) {
      encoded = jsonEncode(body);
      headers['Content-Type'] = 'application/json';
    }
    MetaErpResponse response;
    try {
      response = await _transport(method, Uri.parse(url), headers, encoded);
    } on MetaErpError {
      rethrow;
    } catch (e) {
      throw MetaErpError(0, message: 'cannot reach $url: $e');
    }
    dynamic parsed = response.body;
    if (response.body.isNotEmpty) {
      try {
        parsed = jsonDecode(response.body);
      } on FormatException {
        parsed = response.body;
      }
    }
    if (response.statusCode < 200 || response.statusCode >= 300) {
      throw MetaErpError(response.statusCode, body: parsed);
    }
    return parsed;
  }

  // -- meta ----------------------------------------------------------

  /// GET /health — liveness probe (public, no auth).
  Future<Map<String, dynamic>> health() async =>
      Map<String, dynamic>.from(await _request('GET', '/health'));

  /// GET /api/schema — the whole business model as JSON.
  Future<Map<String, dynamic>> schema() async =>
      Map<String, dynamic>.from(await _request('GET', '/api/schema'));

  /// GET /api/openapi.json — the OpenAPI 3.0.3 document.
  Future<Map<String, dynamic>> openapi() async =>
      Map<String, dynamic>.from(await _request('GET', '/api/openapi.json'));

  // -- generic CRUD (catalogs, documents, registers) -----------------

  /// GET /api/{entity} — all rows of one entity.
  Future<List<dynamic>> list(String entity) async =>
      List<dynamic>.from(await _request('GET', '/api/${Uri.encodeComponent(entity)}'));

  /// GET /api/{entity}/{id} — one row by id.
  Future<Map<String, dynamic>> get(String entity, String id) async =>
      Map<String, dynamic>.from(await _request(
          'GET', '/api/${Uri.encodeComponent(entity)}/${Uri.encodeComponent(id)}'));

  /// POST /api/{entity} — create one row (fields + lines for documents).
  Future<Map<String, dynamic>> create(
          String entity, Map<String, dynamic> data) async =>
      Map<String, dynamic>.from(await _request(
          'POST', '/api/${Uri.encodeComponent(entity)}',
          body: data));

  /// PUT /api/{entity}/{id} — partial update.
  ///
  /// [data] must include the current `_version`; a stale version is a
  /// 409. Posted documents cannot be edited — unpost them first.
  Future<Map<String, dynamic>> update(
          String entity, String id, Map<String, dynamic> data) async =>
      Map<String, dynamic>.from(await _request(
          'PUT',
          '/api/${Uri.encodeComponent(entity)}/${Uri.encodeComponent(id)}',
          body: data));

  /// DELETE /api/{entity}/{id} — delete a row (draft documents only).
  Future<Map<String, dynamic>> delete(String entity, String id) async =>
      Map<String, dynamic>.from(await _request(
          'DELETE',
          '/api/${Uri.encodeComponent(entity)}/${Uri.encodeComponent(id)}'));

  // -- documents -----------------------------------------------------

  /// POST /api/documents/{doc}/{id}/post — post a document.
  Future<Map<String, dynamic>> postDocument(String doc, String id) async =>
      Map<String, dynamic>.from(await _request(
          'POST',
          '/api/documents/${Uri.encodeComponent(doc)}/${Uri.encodeComponent(id)}/post'));

  /// POST /api/documents/{doc}/{id}/unpost — unpost a document.
  Future<Map<String, dynamic>> unpostDocument(String doc, String id) async =>
      Map<String, dynamic>.from(await _request(
          'POST',
          '/api/documents/${Uri.encodeComponent(doc)}/${Uri.encodeComponent(id)}/unpost'));

  /// POST /api/documents/{doc}/{id}/create-based-on/{target}.
  Future<Map<String, dynamic>> createBasedOn(
          String doc, String id, String target) async =>
      Map<String, dynamic>.from(await _request(
          'POST',
          '/api/documents/${Uri.encodeComponent(doc)}/${Uri.encodeComponent(id)}/create-based-on/${Uri.encodeComponent(target)}'));

  // -- reports -------------------------------------------------------

  /// GET /api/reports/stock — balances by product + warehouse.
  Future<List<dynamic>> stockReport({String? asOf}) async =>
      List<dynamic>.from(await _request('GET', '/api/reports/stock',
          params: {'as_of': asOf}));

  /// GET /api/reports/trial-balance — per-account debit/credit/balance.
  Future<Map<String, dynamic>> trialBalance({String? asOf}) async =>
      Map<String, dynamic>.from(await _request('GET', '/api/reports/trial-balance',
          params: {'as_of': asOf}));

  /// GET /api/reports/cogs — revenue, FIFO COGS and profit per sale.
  Future<Map<String, dynamic>> cogsReport() async =>
      Map<String, dynamic>.from(await _request('GET', '/api/reports/cogs'));

  /// GET /api/reports/custom/{name} — a declarative report.
  Future<Map<String, dynamic>> customReport(String name) async =>
      Map<String, dynamic>.from(await _request(
          'GET', '/api/reports/custom/${Uri.encodeComponent(name)}'));

  // -- approval queue + anomalies ------------------------------------

  /// POST /api/documents/{doc}/propose — validate + queue for approval.
  ///
  /// Writes nothing; [approve] writes the document as a draft.
  Future<Map<String, dynamic>> propose(
          String doc, Map<String, dynamic> data) async =>
      Map<String, dynamic>.from(await _request(
          'POST', '/api/documents/${Uri.encodeComponent(doc)}/propose',
          body: data));

  /// GET /api/approval/queue — pending proposed documents.
  Future<List<dynamic>> approvalQueue() async =>
      List<dynamic>.from(await _request('GET', '/api/approval/queue'));

  /// POST /api/approval/{id}/approve — approve (writes a draft).
  Future<Map<String, dynamic>> approve(String queueId) async =>
      Map<String, dynamic>.from(await _request(
          'POST', '/api/approval/${Uri.encodeComponent(queueId)}/approve'));

  /// POST /api/approval/{id}/reject — reject with an optional reason.
  Future<Map<String, dynamic>> reject(String queueId, {String? reason}) async =>
      Map<String, dynamic>.from(await _request(
          'POST', '/api/approval/${Uri.encodeComponent(queueId)}/reject',
          body: reason != null ? {'reason': reason} : <String, dynamic>{}));

  /// GET /api/system/anomalies — heuristic anomaly flags.
  Future<Map<String, dynamic>> anomalies() async =>
      Map<String, dynamic>.from(
          await _request('GET', '/api/system/anomalies'));

  /// GET /api/system/verify-integrity — hash-chain verdict.
  Future<Map<String, dynamic>> verifyIntegrity() async =>
      Map<String, dynamic>.from(
          await _request('GET', '/api/system/verify-integrity'));
}
