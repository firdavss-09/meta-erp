import 'package:flutter_test/flutter_test.dart';
import 'package:meta_erp/barcode.dart';
import 'package:meta_erp/models.dart';

void main() {
  final products = [
    Product(id: 'p1', code: 'P-001', name: 'Laptop', price: 1200, barcode: '4780001111111'),
    Product(id: 'p2', code: 'P-002', name: 'Mouse', price: 25, barcode: '4780002222222'),
    // No barcode field on the server (main schema): code is the fallback.
    Product(id: 'p3', code: 'P-003', name: 'Keyboard', price: 45),
  ];

  group('findByBarcode', () {
    test('matches the barcode field when present', () {
      expect(findByBarcode(products, '4780002222222')?.id, 'p2');
    });

    test('ignores surrounding whitespace, like the server', () {
      expect(findByBarcode(products, '  4780001111111\n')?.id, 'p1');
    });

    test('falls back to the product code when no barcode matches', () {
      expect(findByBarcode(products, 'P-003')?.id, 'p3');
      // A barcode scan of a code-only product also resolves by code.
      expect(findByBarcode(products, 'P-001')?.id, 'p1');
    });

    test('barcode wins over code when both could match', () {
      final ambiguous = [
        Product(id: 'a', code: '4780002222222', name: 'A', price: 1),
        products[1],
      ];
      expect(findByBarcode(ambiguous, '4780002222222')?.id, 'p2');
    });

    test('unknown and empty scans match nothing', () {
      expect(findByBarcode(products, '9999999999999'), isNull);
      expect(findByBarcode(products, ''), isNull);
      expect(findByBarcode(products, '   '), isNull);
    });
  });
}
