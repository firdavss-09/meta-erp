import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:meta_erp/main.dart';
import 'package:meta_erp/offline_cache.dart';
import 'package:meta_erp/settings_store.dart';
import 'package:shared_preferences/shared_preferences.dart';

void main() {
  testWidgets('app shell renders all four tabs', (tester) async {
    SharedPreferences.setMockInitialValues({});
    final prefs = await SharedPreferences.getInstance();
    final settings = SettingsStore(prefs);
    final cache = OfflineCache(prefs);

    await tester.pumpWidget(
      MetaErpApp(settings: settings, cache: cache),
    );
    await tester.pump();

    // Dashboard is the first tab; the server is not running in tests,
    // so it shows the offline error view — the shell itself must hold.
    expect(find.text('Director'), findsWidgets);
    expect(find.text('Warehouse'), findsOneWidget);
    expect(find.text('Sales'), findsOneWidget);
    expect(find.text('Settings'), findsOneWidget);

    await tester.tap(find.text('Sales'));
    await tester.pump();
    expect(find.text('New invoice'), findsOneWidget);

    await tester.tap(find.text('Settings'));
    await tester.pump();
    expect(find.text('Server URL'), findsOneWidget);
    // The default URL is the TextField's value (the hint shows the
    // same string, so a plain text finder matches twice).
    expect(
      find.byWidgetPredicate(
        (w) =>
            w is TextField &&
            w.controller?.text == 'http://localhost:3000',
      ),
      findsOneWidget,
    );
  });
}
