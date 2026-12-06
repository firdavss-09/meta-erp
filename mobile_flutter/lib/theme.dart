import 'package:material_ui/material_ui.dart';

/// Design tokens — the same strict "no AI slop" system as the web UI
/// (see static/app.css): light is white + #F8FAFC + 1px #E2E8F0 borders
/// with one blue accent #2563EB; dark is zinc #09090B/#111113 + #27272A.
/// Zero emoji; outlined icons only.
abstract final class AppTokens {
  // Light.
  static const Color lightBackground = Color(0xFFFFFFFF);
  static const Color lightSurface = Color(0xFFF8FAFC);
  static const Color lightBorder = Color(0xFFE2E8F0);
  static const Color lightText = Color(0xFF09090B);
  static const Color lightMuted = Color(0xFF64748B);

  // Dark.
  static const Color darkBackground = Color(0xFF09090B);
  static const Color darkSurface = Color(0xFF111113);
  static const Color darkBorder = Color(0xFF27272A);
  static const Color darkText = Color(0xFFFAFAFA);
  static const Color darkMuted = Color(0xFFA1A1AA);

  // Accent + status (same in both themes).
  static const Color accent = Color(0xFF2563EB);
  static const Color accentDark = Color(0xFF3B82F6);
  static const Color ok = Color(0xFF15803D);
  static const Color okBackground = Color(0xFFF0FDF4);
  static const Color danger = Color(0xFFB91C1C);
  static const Color dangerBackground = Color(0xFFFEF2F2);
  static const Color warn = Color(0xFFB45309);
  static const Color warnBackground = Color(0xFFFFFBEB);

  static const double radius = 8;
  static const double borderWidth = 1;
}

/// Numbers, prices, balances and hashes render in tabular figures,
/// exactly like the web UI's `.num` / `.hash` classes.
class MonoText extends StatelessWidget {
  const MonoText(
    this.text, {
    super.key,
    this.style,
    this.textAlign,
    this.maxLines,
    this.overflow,
  });

  final String text;
  final TextStyle? style;
  final TextAlign? textAlign;
  final int? maxLines;
  final TextOverflow? overflow;

  @override
  Widget build(BuildContext context) {
    return Text(
      text,
      textAlign: textAlign,
      maxLines: maxLines,
      overflow: overflow,
      style: (style ?? const TextStyle()).copyWith(
        fontFeatures: const [FontFeature.tabularFigures()],
        fontFamily: 'monospace',
        fontFamilyFallback: const ['monospace'],
      ),
    );
  }
}

/// Format a money amount with two decimals; quantities drop trailing
/// zeros (12.50 -> 12.5, 8.00 -> 8).
String fmtMoney(num value) => value.toDouble().toStringAsFixed(2);

String fmtQty(num value) {
  final text = value.toDouble().toStringAsFixed(3);
  return text.replaceFirst(RegExp(r'\.?0+$'), '');
}

ThemeData buildTheme(Brightness brightness) {
  final isDark = brightness == Brightness.dark;
  final background =
      isDark ? AppTokens.darkBackground : AppTokens.lightBackground;
  final surface = isDark ? AppTokens.darkSurface : AppTokens.lightSurface;
  final border = isDark ? AppTokens.darkBorder : AppTokens.lightBorder;
  final text = isDark ? AppTokens.darkText : AppTokens.lightText;
  final muted = isDark ? AppTokens.darkMuted : AppTokens.lightMuted;
  final accent = isDark ? AppTokens.accentDark : AppTokens.accent;

  final colorScheme = ColorScheme(
    brightness: brightness,
    primary: accent,
    onPrimary: Colors.white,
    secondary: accent,
    onSecondary: Colors.white,
    error: AppTokens.danger,
    onError: Colors.white,
    surface: surface,
    onSurface: text,
    surfaceContainerHighest: surface,
  );

  return ThemeData(
    brightness: brightness,
    colorScheme: colorScheme,
    scaffoldBackgroundColor: background,
    appBarTheme: AppBarTheme(
      backgroundColor: background,
      foregroundColor: text,
      elevation: 0,
      surfaceTintColor: Colors.transparent,
      titleTextStyle: TextStyle(
        color: text,
        fontSize: 18,
        fontWeight: FontWeight.w600,
      ),
    ),
    cardTheme: CardThemeData(
      color: surface,
      elevation: 0,
      margin: EdgeInsets.zero,
      shape: RoundedRectangleBorder(
        side: BorderSide(color: border, width: AppTokens.borderWidth),
        borderRadius: BorderRadius.circular(AppTokens.radius),
      ),
    ),
    inputDecorationTheme: InputDecorationTheme(
      filled: true,
      fillColor: surface,
      border: OutlineInputBorder(
        borderRadius: BorderRadius.circular(AppTokens.radius),
        borderSide: BorderSide(color: border, width: AppTokens.borderWidth),
      ),
      enabledBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(AppTokens.radius),
        borderSide: BorderSide(color: border, width: AppTokens.borderWidth),
      ),
      focusedBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(AppTokens.radius),
        borderSide: const BorderSide(color: AppTokens.accent, width: 1.5),
      ),
      contentPadding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
      labelStyle: TextStyle(color: muted),
      hintStyle: TextStyle(color: muted),
    ),
    dropdownMenuTheme: DropdownMenuThemeData(
      inputDecorationTheme: InputDecorationTheme(
        filled: true,
        fillColor: surface,
        border: OutlineInputBorder(
          borderRadius: BorderRadius.circular(AppTokens.radius),
          borderSide: BorderSide(color: border, width: AppTokens.borderWidth),
        ),
      ),
    ),
    elevatedButtonTheme: ElevatedButtonThemeData(
      style: ElevatedButton.styleFrom(
        backgroundColor: AppTokens.accent,
        foregroundColor: Colors.white,
        elevation: 0,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(AppTokens.radius),
        ),
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
      ),
    ),
    outlinedButtonTheme: OutlinedButtonThemeData(
      style: OutlinedButton.styleFrom(
        foregroundColor: text,
        side: BorderSide(color: border, width: AppTokens.borderWidth),
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(AppTokens.radius),
        ),
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
      ),
    ),
    textButtonTheme: TextButtonThemeData(
      style: TextButton.styleFrom(foregroundColor: accent),
    ),
    bottomNavigationBarTheme: BottomNavigationBarThemeData(
      backgroundColor: surface,
      selectedItemColor: accent,
      unselectedItemColor: muted,
      type: BottomNavigationBarType.fixed,
      elevation: 0,
    ),
    dividerTheme: DividerThemeData(color: border, thickness: 1, space: 1),
    chipTheme: ChipThemeData(
      backgroundColor: surface,
      side: BorderSide(color: border, width: AppTokens.borderWidth),
      labelStyle: TextStyle(color: text),
    ),
    textTheme: TextTheme(
      bodyMedium: TextStyle(color: text),
      bodyLarge: TextStyle(color: text),
      bodySmall: TextStyle(color: muted),
      titleMedium: TextStyle(color: text, fontWeight: FontWeight.w600),
      titleLarge: TextStyle(color: text, fontWeight: FontWeight.w600),
      labelMedium: TextStyle(color: muted),
    ),
  );
}
