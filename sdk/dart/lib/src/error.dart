/// An HTTP error from the meta-erp server.
class MetaErpError implements Exception {
  /// HTTP status code (0 when the server was unreachable).
  final int status;

  /// Parsed `{"error": ...}` body, or raw text when it is not JSON.
  final dynamic body;

  /// Human-readable summary.
  final String message;

  MetaErpError(this.status, {this.body, String? message})
      : message = message ??
            ((body is Map && body['error'] != null)
                ? '${body['error']} (HTTP $status)'
                : 'meta-erp request failed (HTTP $status)');

  @override
  String toString() => message;
}
