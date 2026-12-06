import 'models.dart';

/// Barcode lookup — mirrors the server's `find_by_barcode`
/// (src/receipt.rs): exact match, surrounding whitespace ignored.
///
/// The main schema has no `barcode` field on products; the
/// pos-offline config pack does. So a product matches on its `barcode`
/// when the server provides one, and otherwise on its `code` (which is
/// what a shop usually prints on the label). Unknown or empty scans
/// match nothing.
Product? findByBarcode(List<Product> products, String scanned) {
  final code = scanned.trim();
  if (code.isEmpty) return null;
  for (final product in products) {
    final barcode = product.barcode;
    if (barcode != null && barcode.isNotEmpty && barcode.trim() == code) {
      return product;
    }
  }
  for (final product in products) {
    if (product.code.trim() == code) return product;
  }
  return null;
}
