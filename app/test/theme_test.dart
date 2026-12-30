// The colours: everything written can be read, and nothing is left at a
// toolkit default.

import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/model.dart' show OpenPicker;
import 'package:lalia/ui/theme.dart';

import 'support/app.dart';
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

final surfaces = {
  'background': Look.standard.background,
  'panel': Look.standard.panel,
  'panelRaised': Look.standard.panelRaised,
  'activePane': Look.standard.activePane,
  'activeComposer': Look.standard.activeComposer,
  'accentTint': Look.standard.accentTint,
};

final inks = {
  'text': Look.standard.text,
  'textDim': Look.standard.textDim,
  'textFaint': Look.standard.textFaint,
  'dmNumber': Look.standard.dmNumber,
  'accent': Look.standard.accent,
  'danger': Look.standard.danger,
  'warning': Look.standard.warning,
};

final tokens = {
  ...surfaces,
  ...inks,
  'divider': Look.standard.divider,
  'track': Look.standard.track,
  'accentOn': Look.standard.accentOn,
};

void main() {
  test('a look owns its name colours, even with just one', () {
    final supplied = [Colors.pink];
    final look = Look.standard.copyWith(nicks: supplied);
    supplied.clear();
    expect(look.nickColor('Ada'), Colors.pink);
    expect(look.nameColour(5), Colors.pink);
    expect(() => look.nicks.clear(), throwsUnsupportedError);
    expect(() => look.copyWith(nicks: []), throwsArgumentError);
  });

  testWidgets(
    'a change of colours keeps the draft, selection and open dialog',
    (tester) async {
      final store = await pumpApp(tester);
      final input = composer('#general');
      final field = tester.widget<TextField>(input);
      final current = find.byWidgetPredicate(
        (widget) =>
            widget is TextField && widget.controller == field.controller,
      );
      final original = tester.widget<LaliaApp>(find.byType(LaliaApp));
      Future<void> change(Look look) async {
        await tester.pumpWidget(
          LaliaApp(key: original.key, store: store, look: look),
        );
        expect(Look.of(tester.element(current)), same(look));
        expect(tester.widget<TextField>(current).style!.color, look.text);
      }

      const draft = TextEditingValue(
        text: 'one two three',
        selection: TextSelection(baseOffset: 7, extentOffset: 4),
      );
      await tester.showKeyboard(input);
      tester.testTextInput.updateEditingValue(draft);
      await tester.pump();
      final other = Look.standard.copyWith(
        text: Colors.yellow,
        scrim: const Color(0xB0000022),
      );
      await change(other);
      expect(tester.widget<TextField>(input).focusNode, same(field.focusNode));
      expect(field.focusNode!.hasPrimaryFocus, isTrue);
      expect(field.controller!.value, draft);
      expect(store.state.conv('#general').draft, draft.text);

      store.dispatch(const OpenPicker());
      await tester.pumpAndSettle();
      final dialog = tester.element(byId('dialog'));
      final focus = FocusManager.instance.primaryFocus;
      final barrier = find.byType(ModalBarrier).last;
      expect(tester.widget<ModalBarrier>(barrier).color, other.scrim);
      await change(Look.standard);
      expect(tester.element(byId('dialog')), same(dialog));
      expect(FocusManager.instance.primaryFocus, same(focus));
      expect(tester.widget<ModalBarrier>(barrier).color, Look.standard.scrim);
      expect(store.state.conv('#general').draft, draft.text);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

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
    for (final fill in [
      Look.standard.accent,
      Look.standard.warning,
      Look.standard.danger,
    ]) {
      expect(
        contrast(Look.standard.accentOn, fill),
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
    expect(
      luminance(Look.standard.background),
      lessThan(luminance(Look.standard.panel)),
    );
    expect(
      luminance(Look.standard.panel),
      lessThan(luminance(Look.standard.panelRaised)),
    );
    // A divider shows on what it divides, and is no louder than text.
    for (final s in [
      Look.standard.background,
      Look.standard.panel,
      Look.standard.panelRaised,
    ]) {
      expect(contrast(Look.standard.divider, s), inExclusiveRange(1.1, 3.0));
    }
    // The accent is a green.
    expect(Look.standard.accent.g, greaterThan(Look.standard.accent.r));
    expect(Look.standard.accent.g, greaterThan(Look.standard.accent.b));
  });

  test('the names older widgets use are the same colours', () {
    final old = [
      Look.standard.bg,
      Look.standard.side,
      Look.standard.titleBar,
      Look.standard.inactivePane, //
      Look.standard.line,
      Look.standard.paneLine,
      Look.standard.soft,
      Look.standard.dim,
      Look.standard.aqua,
      Look.standard.amber,
      Look.standard.chrome,
      Look.standard.rowText,
      Look.standard.selected,
      Look.standard.problem,
      Look.standard.online,
      Look.standard.composer,
      Look.standard.composerLine,
      Look.standard.dialog,
      Look.standard.dialogLine,
      Look.standard.chip,
      Look.standard.chipLine,
      Look.standard.chipOn,
      Look.standard.chipOnText,
      Look.standard.pill,
      Look.standard.pillText,
      Look.standard.pillLine, Look.standard.quote, Look.standard.badgeText,
    ];
    for (final c in old) {
      expect(tokens.values, contains(c), reason: '$c');
    }
    // The pane with the keyboard is told from the others by being
    // lighter.
    expect(
      luminance(Look.standard.bg),
      greaterThan(luminance(Look.standard.inactivePane)),
    );
    // The pairs those widgets write with.
    final pairs = [
      (Look.standard.chipOnText, Look.standard.chipOn),
      (Look.standard.pillText, Look.standard.pill),
      (Look.standard.badgeText, Look.standard.amber),
      (Look.standard.badgeText, Look.standard.aqua),
      (Look.standard.dim, Look.standard.selected),
      (Look.standard.soft, Look.standard.composer),
      (Look.standard.problem, Look.standard.titleBar),
      (Look.standard.rowText, Look.standard.side),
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
      expect(Look.standard.nicks.length, inInclusiveRange(6, 8));
      expect(Look.standard.nicks.toSet().length, Look.standard.nicks.length);
    });

    test('can be read on every surface, whichever it is', () {
      for (final c in [
        ...Look.standard.nicks,
        Look.standard.nick('will', local: true),
      ]) {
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
      final colour = Look.standard.nickColor(name);
      expect(Look.standard.nickColor(name), colour);
      expect(
        Look.standard.nickColor(String.fromCharCodes(name.codeUnits)),
        colour,
      );
      expect(Look.standard.nick(name, local: false), colour);
      expect(
        contrast(colour, Look.standard.background),
        greaterThanOrEqualTo(readable),
        reason: name,
      );
    });

    test('tells the people in a room apart', () {
      const names = [
        'mira', 'noah', 'kai', 'tess', 'christy', 'ron', 'maya', 'ada', //
      ];
      expect(
        names.map(Look.standard.nickColor).toSet().length,
        greaterThanOrEqualTo(5),
      );
      final ids = [
        for (final digit in '0123456789abcdef'.split('')) digit * 64,
      ];
      expect(
        ids.map(Look.standard.nickColor).toSet().length,
        greaterThanOrEqualTo(5),
      );
      // The local member is not one of the crowd.
      expect(
        Look.standard.nicks,
        isNot(contains(Look.standard.nick('will', local: true))),
      );
    });
  });

  group('the theme', () {
    final theme = Look.standard.theme();
    final scheme = theme.colorScheme;

    test('is dark and its primary colour is the accent', () {
      expect(theme.brightness, Brightness.dark);
      expect(scheme.brightness, Brightness.dark);
      expect(scheme.primary, Look.standard.accent);
      expect(scheme.onPrimary, Look.standard.accentOn);
      expect(scheme.surface, Look.standard.background);
      expect(scheme.onSurface, Look.standard.text);
      expect(theme.scaffoldBackgroundColor, Look.standard.background);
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
        for (final s in [
          Look.standard.background,
          Look.standard.panel,
          Look.standard.activePane,
          Look.standard.panelRaised,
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
      expect(rgb(selection), Look.standard.accent);
      expect(rgb(theme.focusColor), Look.standard.accent);
      expect(tokens.values, contains(rgb(thumb)));
      expect(tokens.values, contains(rgb(theme.hoverColor)));
      // Translucent, so what is selected or focused still shows through.
      expect(selection.a, inExclusiveRange(0, 1));
      expect(theme.focusColor.a, inExclusiveRange(0, 1));
    });
  });
}
