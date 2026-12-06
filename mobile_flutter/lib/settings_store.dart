import 'package:shared_preferences/shared_preferences.dart';

/// Locally stored connection settings (SharedPreferences).
///
/// - `baseUrl`: server URL, default `http://localhost:3000`.
/// - `token`: Bearer token from POST /api/login, null in open mode
///   (the main schema has no `roles:`, so no login is needed there).
/// - `username`: shown on the Settings screen after login.
/// - `themeMode`: `system` | `light` | `dark`.
class SettingsStore {
  SettingsStore(this._prefs);

  static const String defaultBaseUrl = 'http://localhost:3000';

  static const String _keyBaseUrl = 'meta_erp_base_url';
  static const String _keyToken = 'meta_erp_token';
  static const String _keyUsername = 'meta_erp_username';
  static const String _keyThemeMode = 'meta_erp_theme_mode';

  static Future<SettingsStore> load() async {
    final prefs = await SharedPreferences.getInstance();
    return SettingsStore(prefs);
  }

  final SharedPreferences _prefs;

  String get baseUrl => _prefs.getString(_keyBaseUrl) ?? defaultBaseUrl;
  String? get token => _prefs.getString(_keyToken);
  String? get username => _prefs.getString(_keyUsername);
  String get themeMode => _prefs.getString(_keyThemeMode) ?? 'system';

  bool get hasToken => token != null && token!.isNotEmpty;

  Future<void> setBaseUrl(String url) async {
    await _prefs.setString(_keyBaseUrl, url.trim());
  }

  Future<void> setLogin({required String token, required String username}) async {
    await _prefs.setString(_keyToken, token);
    await _prefs.setString(_keyUsername, username);
  }

  Future<void> clearLogin() async {
    await _prefs.remove(_keyToken);
    await _prefs.remove(_keyUsername);
  }

  Future<void> setThemeMode(String mode) async {
    await _prefs.setString(_keyThemeMode, mode);
  }
}
