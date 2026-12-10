import 'package:flutter/material.dart';
import 'package:flutter_hbb/common.dart';

bool get useDovarekHomeStyle =>
    isDesktop && appName == 'Dovarek-Remote-Support';

class DovarekHomeTheme {
  static const background = Color(0xFF050810);
  static const panel = Color(0xFF0B1220);
  static const border = Color(0xFF1C2636);
  static const text = Color(0xFFC9D3DF);
  static const muted = Color(0xFF7A8794);
  static const primary = Color(0xFFD91A1A);

  static const heading =
      TextStyle(color: text, fontSize: 20, fontWeight: FontWeight.w600);
  static const focusSide = BorderSide(color: text, width: 2);

  static ThemeData get data {
    final base = ThemeData.dark();
    return base.copyWith(
      scaffoldBackgroundColor: background,
      cardColor: panel,
      dividerColor: border,
      dividerTheme: const DividerThemeData(color: border, thickness: 1),
      focusColor: const Color(0xFF53657A),
      hoverColor: text.withOpacity(.10),
      colorScheme: const ColorScheme.dark(
        primary: primary,
        onPrimary: Colors.white,
        secondary: text,
        surface: panel,
        onSurface: text,
        background: background,
        onBackground: text,
        outline: muted,
        outlineVariant: border,
      ),
      textTheme: base.textTheme.apply(bodyColor: text, displayColor: text),
      tabBarTheme: base.tabBarTheme.copyWith(
        labelColor: text,
        unselectedLabelColor: muted,
      ),
      textButtonTheme: TextButtonThemeData(
        style: ButtonStyle(
          foregroundColor: const MaterialStatePropertyAll(text),
          side: MaterialStateProperty.resolveWith(
            (states) =>
                states.contains(MaterialState.focused) ? focusSide : null,
          ),
        ),
      ),
      iconButtonTheme: IconButtonThemeData(
        style: ButtonStyle(
          foregroundColor: const MaterialStatePropertyAll(text),
          shape: MaterialStatePropertyAll(
            RoundedRectangleBorder(borderRadius: BorderRadius.circular(8)),
          ),
          side: MaterialStateProperty.resolveWith(
            (states) =>
                states.contains(MaterialState.focused) ? focusSide : null,
          ),
        ),
      ),
    );
  }
}
