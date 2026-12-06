/// meta-erp Dart client — zero-dependency (dart:io HttpClient).
///
/// Works in Dart CLI and in Flutter (HttpClient is available there too).
///
/// ```dart
/// import 'package:meta_erp/meta_erp.dart';
///
/// final client = MetaErpClient('http://localhost:3000', token: '...');
/// final products = await client.list('products');
/// ```
///
/// Auth: pass the Bearer token from POST /api/login, or no token in
/// open mode (no `roles:` in schema.yaml). Every HTTP failure throws
/// [MetaErpError] with [MetaErpError.status] and [MetaErpError.body].
library;

export 'src/client.dart';
export 'src/error.dart';
