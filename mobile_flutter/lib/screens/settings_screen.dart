import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../settings_store.dart';

/// Settings: server URL + login, and the theme choice.
///
/// The main schema runs in open mode (no `roles:` in schema.yaml),
/// so login is optional there — the app works with no token. On a
/// server with roles enabled, log in here to get a Bearer token
/// (POST /api/login); the token is stored locally.
class SettingsScreen extends StatefulWidget {
  const SettingsScreen({
    super.key,
    required this.settings,
    required this.onSettingsChanged,
  });

  final SettingsStore settings;
  final VoidCallback onSettingsChanged;

  @override
  State<SettingsScreen> createState() => _SettingsScreenState();
}

class _SettingsScreenState extends State<SettingsScreen> {
  late final TextEditingController _urlController;
  final _usernameController = TextEditingController();
  final _passwordController = TextEditingController();
  String? _healthMessage;
  String? _loginMessage;
  bool _testing = false;
  bool _loggingIn = false;

  @override
  void initState() {
    super.initState();
    _urlController = TextEditingController(text: widget.settings.baseUrl);
  }

  @override
  void dispose() {
    _urlController.dispose();
    _usernameController.dispose();
    _passwordController.dispose();
    super.dispose();
  }

  ApiClient get _api => ApiClient(
        baseUrl: widget.settings.baseUrl,
        token: widget.settings.token,
      );

  Future<void> _saveUrl() async {
    final url = _urlController.text.trim();
    if (url.isEmpty) {
      setState(() => _healthMessage = 'Server URL cannot be empty.');
      return;
    }
    await widget.settings.setBaseUrl(url);
    widget.onSettingsChanged();
    setState(() => _healthMessage = 'Server URL saved.');
  }

  Future<void> _testConnection() async {
    setState(() {
      _testing = true;
      _healthMessage = null;
    });
    try {
      final ok = await _api.checkHealth();
      if (!mounted) return;
      setState(() {
        _healthMessage = ok
            ? 'Server reachable (GET /health returned ok).'
            : 'Server answered, but /health did not return ok.';
      });
    } on ApiException catch (e) {
      if (!mounted) return;
      setState(() => _healthMessage = 'Unreachable: ${e.message}');
    } finally {
      if (mounted) setState(() => _testing = false);
    }
  }

  Future<void> _login() async {
    final username = _usernameController.text.trim();
    final password = _passwordController.text;
    if (username.isEmpty || password.isEmpty) {
      setState(() => _loginMessage = 'Enter username and password.');
      return;
    }
    setState(() {
      _loggingIn = true;
      _loginMessage = null;
    });
    try {
      final token = await _api.login(username, password);
      await widget.settings.setLogin(token: token, username: username);
      widget.onSettingsChanged();
      if (!mounted) return;
      setState(() => _loginMessage = 'Logged in as $username.');
      _passwordController.clear();
    } on ApiException catch (e) {
      if (!mounted) return;
      setState(() => _loginMessage = 'Login failed: ${e.message}');
    } finally {
      if (mounted) setState(() => _loggingIn = false);
    }
  }

  Future<void> _logout() async {
    await widget.settings.clearLogin();
    widget.onSettingsChanged();
    setState(() => _loginMessage = 'Logged out.');
  }

  @override
  Widget build(BuildContext context) {
    final settings = widget.settings;
    return Scaffold(
      appBar: AppBar(title: const Text('Settings')),
      body: ListView(
        padding: const EdgeInsets.all(16),
        children: [
          Text('Server', style: Theme.of(context).textTheme.titleMedium),
          const SizedBox(height: 8),
          TextField(
            controller: _urlController,
            decoration: const InputDecoration(
              labelText: 'Server URL',
              hintText: 'http://localhost:3000',
              prefixIcon: Icon(Icons.dns_outlined),
            ),
            keyboardType: TextInputType.url,
            textInputAction: TextInputAction.done,
            onSubmitted: (_) => _saveUrl(),
          ),
          const SizedBox(height: 12),
          Row(
            children: [
              Expanded(
                child: ElevatedButton(
                  onPressed: _saveUrl,
                  child: const Text('Save URL'),
                ),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: OutlinedButton.icon(
                  onPressed: _testing ? null : _testConnection,
                  icon: const Icon(Icons.wifi_find_outlined),
                  label: Text(_testing ? 'Testing…' : 'Test connection'),
                ),
              ),
            ],
          ),
          if (_healthMessage != null) ...[
            const SizedBox(height: 12),
            Text(_healthMessage!),
          ],
          const SizedBox(height: 24),
          Text('Account', style: Theme.of(context).textTheme.titleMedium),
          const SizedBox(height: 8),
          if (settings.hasToken)
            Card(
              child: ListTile(
                leading: const Icon(Icons.account_circle_outlined),
                title: Text('Logged in as ${settings.username ?? ''}'),
                subtitle: const Text(
                  'Bearer token stored locally. Log out to clear it.',
                ),
                trailing: OutlinedButton(
                  onPressed: _logout,
                  child: const Text('Log out'),
                ),
              ),
            )
          else
            Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                const Text(
                  'Optional in open mode (no roles on the server). '
                  'Required when the server has roles enabled.',
                ),
                const SizedBox(height: 12),
                TextField(
                  controller: _usernameController,
                  decoration: const InputDecoration(
                    labelText: 'Username',
                    prefixIcon: Icon(Icons.person_outline),
                  ),
                  textInputAction: TextInputAction.next,
                ),
                const SizedBox(height: 12),
                TextField(
                  controller: _passwordController,
                  decoration: const InputDecoration(
                    labelText: 'Password',
                    prefixIcon: Icon(Icons.lock_outline),
                  ),
                  obscureText: true,
                  textInputAction: TextInputAction.done,
                  onSubmitted: (_) => _login(),
                ),
                const SizedBox(height: 12),
                ElevatedButton.icon(
                  onPressed: _loggingIn ? null : _login,
                  icon: const Icon(Icons.login_outlined),
                  label: Text(_loggingIn ? 'Logging in…' : 'Log in'),
                ),
              ],
            ),
          if (_loginMessage != null) ...[
            const SizedBox(height: 12),
            Text(_loginMessage!),
          ],
          const SizedBox(height: 24),
          Text('Appearance', style: Theme.of(context).textTheme.titleMedium),
          const SizedBox(height: 8),
          DropdownMenu<String>(
            label: const Text('Theme'),
            initialSelection: settings.themeMode,
            width: double.infinity,
            dropdownMenuEntries: const [
              DropdownMenuEntry(value: 'system', label: 'System'),
              DropdownMenuEntry(value: 'light', label: 'Light'),
              DropdownMenuEntry(value: 'dark', label: 'Dark'),
            ],
            onSelected: (value) async {
              if (value == null) return;
              await settings.setThemeMode(value);
              widget.onSettingsChanged();
            },
          ),
          const SizedBox(height: 24),
          Text('About', style: Theme.of(context).textTheme.titleMedium),
          const SizedBox(height: 8),
          const Text(
            'Meta-ERP mobile client v1.0.0 (Block 4, part 1).\n'
            'Package: com.metaerp.app.\n'
            'Works against the meta-erp REST API: dashboard, stock, '
            'barcode lookup, offline sales with a sync queue.',
          ),
        ],
      ),
    );
  }
}
