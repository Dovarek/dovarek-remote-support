import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter_hbb/desktop/widgets/dovarek_home_theme.dart';
import 'package:flutter_test/flutter_test.dart';

double contrast(Color foreground, Color background) {
  final a = foreground.computeLuminance();
  final b = background.computeLuminance();
  return (math.max(a, b) + .05) / (math.min(a, b) + .05);
}

void main() {
  test('Desktop text palette meets the AA contrast threshold', () {
    for (final surface in [
      DovarekHomeTheme.background,
      DovarekHomeTheme.panel
    ]) {
      expect(
          contrast(DovarekHomeTheme.text, surface), greaterThanOrEqualTo(4.5));
      expect(
          contrast(DovarekHomeTheme.muted, surface), greaterThanOrEqualTo(4.5));
    }
    expect(contrast(Colors.white, DovarekHomeTheme.primary),
        greaterThanOrEqualTo(4.5));
  });

  test('Desktop icon controls have a visible focus outline', () {
    final side = DovarekHomeTheme.data.iconButtonTheme.style!.side!;
    expect(side.resolve({WidgetState.focused}), DovarekHomeTheme.focusSide);
    expect(contrast(DovarekHomeTheme.focusSide.color, DovarekHomeTheme.panel),
        greaterThanOrEqualTo(3));
  });
}
