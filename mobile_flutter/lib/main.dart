import 'package:material_ui/material_ui.dart';

import 'api_client.dart';
import 'offline_cache.dart';
import 'screens/dashboard_screen.dart';
import 'screens/sales_screen.dart';
import 'screens/settings_screen.dart';
import 'screens/warehouse_screen.dart';
import 'settings_store.dart';
import 'theme.dart';

void main() async {
  WidgetsFlutterBinding.ensureInitialized();
  final settings = await SettingsStore.load();
  final cache = await OfflineCache.load();
  runApp(MetaErpApp(settings: settings, cache: cache));
}

class MetaErpApp extends StatefulWidget {
  const MetaErpApp({super.key, required this.settings, required this.cache});

  final SettingsStore settings;
  final OfflineCache cache;

  @override
  State<MetaErpApp> createState() => _MetaErpAppState();
}

class _MetaErpAppState extends State<MetaErpApp> {
  int _tab = 0;
  late ApiClient _api;
  String _apiKey = '';

  @override
  void initState() {
    super.initState();
    _rebuildApi();
  }

  /// Rebuild the client only when the server URL or token changed —
  /// a fresh `http.Client` per build would leak sockets.
  void _rebuildApi() {
    final key = '${widget.settings.baseUrl}|${widget.settings.token}';
    if (key == _apiKey) return;
    _apiKey = key;
    _api = ApiClient(
      baseUrl: widget.settings.baseUrl,
      token: widget.settings.token,
    );
  }

  ThemeMode get _themeMode {
    return switch (widget.settings.themeMode) {
      'light' => ThemeMode.light,
      'dark' => ThemeMode.dark,
      _ => ThemeMode.system,
    };
  }

  @override
  Widget build(BuildContext context) {
    _rebuildApi();
    final api = _api;
    return MaterialApp(
      title: 'Meta-ERP',
      theme: buildTheme(Brightness.light),
      darkTheme: buildTheme(Brightness.dark),
      themeMode: _themeMode,
      home: Scaffold(
        body: IndexedStack(
          index: _tab,
          children: [
            DashboardScreen(api: api),
            WarehouseScreen(api: api),
            SalesScreen(api: api, cache: widget.cache),
            SettingsScreen(
              settings: widget.settings,
              onSettingsChanged: () => setState(() {}),
            ),
          ],
        ),
        bottomNavigationBar: BottomNavigationBar(
          currentIndex: _tab,
          onTap: (index) => setState(() => _tab = index),
          items: const [
            BottomNavigationBarItem(
              icon: Icon(Icons.dashboard_outlined),
              activeIcon: Icon(Icons.dashboard),
              label: 'Director',
            ),
            BottomNavigationBarItem(
              icon: Icon(Icons.warehouse_outlined),
              activeIcon: Icon(Icons.warehouse),
              label: 'Warehouse',
            ),
            BottomNavigationBarItem(
              icon: Icon(Icons.receipt_long_outlined),
              activeIcon: Icon(Icons.receipt_long),
              label: 'Sales',
            ),
            BottomNavigationBarItem(
              icon: Icon(Icons.settings_outlined),
              activeIcon: Icon(Icons.settings),
              label: 'Settings',
            ),
          ],
        ),
      ),
    );
  }
}
