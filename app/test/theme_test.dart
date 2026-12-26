// The colours: everything written can be read, and nothing is left at a
// toolkit default.

import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/ui/theme.dart';

import 'support/hegel.dart';

/// WCAG 2 relative luminance, from the definition and not from Flutter.
double luminance(Color c) {
  double linear(double v) =>
      v <= 0.04045 ? v / 12.92 : math.pow((v + 0.055) / 1.055, 2.4).toDouble();
  return 0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b);
}

/// WCAG 2 contrast ratio between two opaque colours.
double contrast(Color a, Color b) {
  final la = luminance(a), lb = luminance(b);
  return (math.max(la, lb) + 0.05) / (math.min(la, lb) + 0.05);
}

/// What body text must reach (WCAG AA).
const double readable = 4.5;

const surfaces = {
  'background': Lalia.background,
  'panel': Lalia.panel,
  'panelRaised': Lalia.panelRaised,
  'activePane': Lalia.activePane,
  'activeComposer': Lalia.activeComposer,
  'accentTint': Lalia.accentTint,
};

const inks = {
  'text': Lalia.text,
  'textDim': Lalia.textDim,
  'textFaint': Lalia.textFaint,
  'dmNumber': Lalia.dmNumber,
  'accent': Lalia.accent,
  'danger': Lalia.danger,
  'warning': Lalia.warning,
};

const tokens = {
  ...surfaces,
  ...inks,
  'divider': Lalia.divider,
  'track': Lalia.track,
  'accentOn': Lalia.accentOn,
};

void main() {
  test('contrast is measured as WCAG defines it', () {
    const white = Color(0xFFFFFFFF), black = Color(0xFF000000);
    expect(contrast(white, black), closeTo(21, 1e-9));
    expect(contrast(black, white), closeTo(21, 1e-9));
    expect(contrast(white, white), 1);
    // The usual example: #767676 is the lightest grey readable on white.
    expect(contrast(const Color(0xFF767676), white), closeTo(4.54, 0.01));
    expect(contrast(const Color(0xFF777777), white), lessThan(readable));
  });

  test('every text colour can be read on every surface', () {
    for (final ink in inks.entries) {
      for (final surface in surfaces.entries) {
        expect(
          contrast(ink.value, surface.value),
          greaterThanOrEqualTo(readable),
          reason: '${ink.key} on ${surface.key}',
        );
      }
    }
  });

  test('what is written on the accent, a warning or a danger can be read', () {
    for (final fill in const [Lalia.accent, Lalia.warning, Lalia.danger]) {
      expect(
        contrast(Lalia.accentOn, fill),
        greaterThanOrEqualTo(readable),
        reason: '$fill',
      );
    }
  });

  test('the colours are opaque, the surfaces dark and the dividers faint', () {
    for (final t in tokens.entries) {
      expect(t.value.a, 1, reason: t.key);
    }
    for (final s in surfaces.entries) {
      expect(luminance(s.value), lessThan(0.05), reason: s.key);
    }
    // Lighter surfaces sit on darker ones.
    expect(luminance(Lalia.background), lessThan(luminance(Lalia.panel)));
    expect(luminance(Lalia.panel), lessThan(luminance(Lalia.panelRaised)));
    // A divider shows on what it divides, and is no louder than text.
    for (final s in const [Lalia.background, Lalia.panel, Lalia.panelRaised]) {
      expect(contrast(Lalia.divider, s), inExclusiveRange(1.1, 3.0));
    }
    // The accent is a green.
    expect(Lalia.accent.g, greaterThan(Lalia.accent.r));
    expect(Lalia.accent.g, greaterThan(Lalia.accent.b));
  });

  test('the names older widgets use are the same colours', () {
    const old = [
      Lalia.bg, Lalia.side, Lalia.titleBar, Lalia.inactivePane, //
      Lalia.line, Lalia.paneLine, Lalia.soft, Lalia.dim, Lalia.aqua,
      Lalia.amber, Lalia.chrome, Lalia.rowText, Lalia.selected,
      Lalia.problem, Lalia.online, Lalia.composer, Lalia.composerLine,
      Lalia.dialog, Lalia.dialogLine, Lalia.chip, Lalia.chipLine,
      Lalia.chipOn, Lalia.chipOnText, Lalia.pill, Lalia.pillText,
      Lalia.pillLine, Lalia.quote, Lalia.badgeText,
    ];
    for (final c in old) {
      expect(tokens.values, contains(c), reason: '$c');
    }
    // The pane with the keyboard is told from the others by being
    // lighter.
    expect(luminance(Lalia.bg), greaterThan(luminance(Lalia.inactivePane)));
    // The pairs those widgets write with.
    const pairs = [
      (Lalia.chipOnText, Lalia.chipOn),
      (Lalia.pillText, Lalia.pill),
      (Lalia.badgeText, Lalia.amber),
      (Lalia.badgeText, Lalia.aqua),
      (Lalia.dim, Lalia.selected),
      (Lalia.soft, Lalia.composer),
      (Lalia.problem, Lalia.titleBar),
      (Lalia.rowText, Lalia.side),
    ];
    for (final (ink, surface) in pairs) {
      expect(
        contrast(ink, surface),
        greaterThanOrEqualTo(readable),
        reason: '$ink on $surface',
      );
    }
  });

  group('a name colour', () {
    test('comes from a palette of six to eight distinct colours', () {
      expect(Lalia.nicks.length, inInclusiveRange(6, 8));
      expect(Lalia.nicks.toSet().length, Lalia.nicks.length);
    });

    test('can be read on every surface, whichever it is', () {
      for (final c in [...Lalia.nicks, Lalia.nick('will', local: true)]) {
        for (final s in surfaces.entries) {
          expect(
            contrast(c, s.value),
            greaterThanOrEqualTo(readable),
            reason: '$c on ${s.key}',
          );
        }
      }
    });

    property('is the same every time and readable for any name', (tc) {
      final name = tc.draw(text(maxSize: 12));
      final colour = nickColor(name);
      expect(nickColor(name), colour);
      expect(nickColor(String.fromCharCodes(name.codeUnits)), colour);
      expect(Lalia.nick(name, local: false), colour);
      expect(
        contrast(colour, Lalia.background),
        greaterThanOrEqualTo(readable),
        reason: name,
      );
    });

    test('tells the people in a room apart', () {
      const names = [
        'mira', 'noah', 'kai', 'tess', 'christy', 'ron', 'maya', 'ada', //
      ];
      expect(names.map(nickColor).toSet().length, greaterThanOrEqualTo(5));
      final ids = [
        for (final digit in '0123456789abcdef'.split('')) digit * 64,
      ];
      expect(ids.map(nickColor).toSet().length, greaterThanOrEqualTo(5));
      // The local member is not one of the crowd.
      expect(Lalia.nicks, isNot(contains(Lalia.nick('will', local: true))));
    });
  });

  group('the theme', () {
    final theme = Lalia.theme();
    final scheme = theme.colorScheme;

    test('is dark and its primary colour is the accent', () {
      expect(theme.brightness, Brightness.dark);
      expect(scheme.brightness, Brightness.dark);
      expect(scheme.primary, Lalia.accent);
      expect(scheme.onPrimary, Lalia.accentOn);
      expect(scheme.surface, Lalia.background);
      expect(scheme.onSurface, Lalia.text);
      expect(theme.scaffoldBackgroundColor, Lalia.background);
    });

    test('takes every colour from the tokens, none from the toolkit', () {
      final used = {
        'primary': scheme.primary,
        'onPrimary': scheme.onPrimary,
        'primaryContainer': scheme.primaryContainer,
        'onPrimaryContainer': scheme.onPrimaryContainer,
        'primaryFixed': scheme.primaryFixed,
        'primaryFixedDim': scheme.primaryFixedDim,
        'secondary': scheme.secondary,
        'onSecondary': scheme.onSecondary,
        'secondaryContainer': scheme.secondaryContainer,
        'onSecondaryContainer': scheme.onSecondaryContainer,
        'secondaryFixed': scheme.secondaryFixed,
        'tertiary': scheme.tertiary,
        'onTertiary': scheme.onTertiary,
        'tertiaryContainer': scheme.tertiaryContainer,
        'onTertiaryContainer': scheme.onTertiaryContainer,
        'tertiaryFixed': scheme.tertiaryFixed,
        'error': scheme.error,
        'onError': scheme.onError,
        'errorContainer': scheme.errorContainer,
        'onErrorContainer': scheme.onErrorContainer,
        'surface': scheme.surface,
        'onSurface': scheme.onSurface,
        'onSurfaceVariant': scheme.onSurfaceVariant,
        'surfaceDim': scheme.surfaceDim,
        'surfaceBright': scheme.surfaceBright,
        'surfaceContainerLowest': scheme.surfaceContainerLowest,
        'surfaceContainerLow': scheme.surfaceContainerLow,
        'surfaceContainer': scheme.surfaceContainer,
        'surfaceContainerHigh': scheme.surfaceContainerHigh,
        'surfaceContainerHighest': scheme.surfaceContainerHighest,
        'outline': scheme.outline,
        'outlineVariant': scheme.outlineVariant,
        'inverseSurface': scheme.inverseSurface,
        'onInverseSurface': scheme.onInverseSurface,
        'inversePrimary': scheme.inversePrimary,
        'canvas': theme.canvasColor,
        'card': theme.cardColor,
        'divider': theme.dividerColor,
        'cursor': theme.textSelectionTheme.cursorColor,
        'selection handle': theme.textSelectionTheme.selectionHandleColor,
        'popup menu': theme.popupMenuTheme.color,
        'dialog': theme.dialogTheme.backgroundColor,
        'input fill': theme.inputDecorationTheme.fillColor,
        'input hint': theme.inputDecorationTheme.hintStyle?.color,
        'tooltip text': theme.tooltipTheme.textStyle?.color,
        'icon': theme.iconTheme.color,
      };
      for (final e in used.entries) {
        expect(tokens.values, contains(e.value), reason: e.key);
      }
      // Elevation adds no tint of its own.
      expect(scheme.surfaceTint.a, 0);
    });

    test('keeps tooltips, menus, dialogs and inputs dark with light text', () {
      final tooltip = theme.tooltipTheme.decoration;
      final fills = {
        'tooltip': tooltip is ShapeDecoration ? tooltip.color : null,
        'popup menu': theme.popupMenuTheme.color,
        'dialog': theme.dialogTheme.backgroundColor,
        'input': theme.inputDecorationTheme.fillColor,
      };
      for (final e in fills.entries) {
        final fill = e.value;
        if (fill == null) fail('${e.key} has no colour of its own');
        expect(luminance(fill), lessThan(0.05), reason: e.key);
        expect(
          contrast(scheme.onSurface, fill),
          greaterThanOrEqualTo(readable),
          reason: e.key,
        );
      }
      final tip = theme.tooltipTheme.textStyle?.color;
      final hint = theme.inputDecorationTheme.hintStyle?.color;
      if (tip == null || hint == null) fail('tooltip or hint text is unset');
      expect(contrast(tip, fills['tooltip']!), greaterThanOrEqualTo(readable));
      expect(contrast(hint, fills['input']!), greaterThanOrEqualTo(readable));
    });

    test('shows both parts of a slider wherever it lies', () {
      final slider = theme.sliderTheme;
      for (final (done, rest) in [
        (scheme.primary, slider.inactiveTrackColor!),
        (slider.disabledActiveTrackColor!, slider.disabledInactiveTrackColor!),
      ]) {
        for (final s in const [
          Lalia.background,
          Lalia.panel,
          Lalia.activePane,
          Lalia.panelRaised,
        ]) {
          expect(contrast(rest, s), greaterThanOrEqualTo(3), reason: '$s');
        }
        expect(contrast(done, rest), greaterThan(2));
      }
    });

    testWidgets('leaves a field that asks for no border without one', (
      tester,
    ) async {
      Future<List<InputBorder?>> borders(InputDecoration decoration) async {
        final focus = FocusNode();
        addTearDown(focus.dispose);
        await tester.pumpWidget(
          MaterialApp(
            theme: theme,
            home: Material(
              child: TextField(focusNode: focus, decoration: decoration),
            ),
          ),
        );
        // What a field draws: the border named for its state, or else
        // its `border`.
        InputBorder? drawn() {
          final d = tester
              .widget<InputDecorator>(find.byType(InputDecorator))
              .decoration;
          return focus.hasFocus
              ? d.focusedBorder ?? d.border
              : d.enabledBorder ?? d.border;
        }

        final idle = drawn();
        focus.requestFocus();
        await tester.pump();
        return [idle, drawn()];
      }

      expect(
        await borders(const InputDecoration(border: InputBorder.none)),
        everyElement(InputBorder.none),
      );
      // And a plain field keeps the default line, which takes the
      // scheme's colours.
      expect(await borders(const InputDecoration()), everyElement(isNull));
    });

    test('selects text, focuses and scrolls in its own colours', () {
      Color rgb(Color c) => c.withValues(alpha: 1);
      final selection = theme.textSelectionTheme.selectionColor;
      final thumb = theme.scrollbarTheme.thumbColor?.resolve(const {});
      if (selection == null || thumb == null) {
        fail('selection or scrollbar colour is unset');
      }
      expect(rgb(selection), Lalia.accent);
      expect(rgb(theme.focusColor), Lalia.accent);
      expect(tokens.values, contains(rgb(thumb)));
      expect(tokens.values, contains(rgb(theme.hoverColor)));
      // Translucent, so what is selected or focused still shows through.
      expect(selection.a, inExclusiveRange(0, 1));
      expect(theme.focusColor.a, inExclusiveRange(0, 1));
    });
  });
}
