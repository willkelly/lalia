import 'package:flutter/material.dart';

/// Colours, spacing and type from the visual reference.  The app is dark
/// only.  Every colour on screen is one of the tokens below; the older
/// names further down are the same tokens under the names widgets
/// already use.
abstract final class Lalia {
  // The canvas shows through between tiles. Lift the focused surface
  // rather than dimming the text on the other ones.
  static const background = Color(0xFF0E1110);
  static const panel = Color(0xFF121614);
  static const panelRaised = Color(0xFF202823);
  static const activePane = Color(0xFF171C19);
  static const activeComposer = Color(0xFF25322B);
  static const divider = Color(0xFF35443B);

  /// The rest of a slider, still to come. Without it a film looks like at its
  /// end.
  static const track = Color(0xFF6B7D72);

  // Text.  Each of these reads on every surface above and on [accentTint].
  static const text = Color(0xFFEFF4EF);
  static const textDim = Color(0xFFC5D1C9);
  static const textFaint = Color(0xFFAEBFB4);
  static const dmNumber = Color(0xFF7CC4FF);

  /// The one accent: selection, presence, send and focus.
  static const accent = Color(0xFF81E7A6);

  /// Text and icons drawn on [accent], [warning] or [danger].
  static const accentOn = Color(0xFF04210F);

  /// The selected row.
  static const accentTint = Color(0xFF2B4236);
  static const danger = Color(0xFFFF8F85);
  static const warning = Color(0xFFF2B45A);

  /// What dims the window under a dialog or the drawer.
  static const scrim = Color(0xC2060A0B);

  // Spacing.
  static const double gap = 8;
  static const double pad = 16;
  static const double radius = 6;
  static const tileCorners = BorderRadius.all(Radius.circular(8));

  /// The colours a member's name can take.
  static const nicks = [
    Color(0xFFD7A6F2),
    dmNumber,
    Color(0xFFFF9EB5),
    Color(0xFFB9B4FF),
    Color(0xFFFFA97A),
    Color(0xFFA8DB73),
    Color(0xFF7FDCEB),
    Color(0xFFF08FD0),
  ];

  // The names widgets were written against.
  // The pane with the keyboard stands out from the others.
  static const bg = activePane;
  static const side = panel;
  static const titleBar = background;
  static const inactivePane = panel;
  static const line = divider;
  static const paneLine = divider;
  static const soft = textDim;
  static const dim = textFaint;
  static const aqua = accent;
  static const amber = warning;
  static const chrome = text;
  static const rowText = text;
  static const selected = accentTint;
  static const problem = danger;
  static const online = accent;
  static const composer = panelRaised;
  static const composerLine = divider;
  static const dialog = panelRaised;
  static const dialogLine = divider;
  static const chip = panelRaised;
  static const chipLine = divider;
  static const chipOn = accentTint;
  static const chipOnText = text;
  static const pill = accentTint;
  static const pillText = text;
  static const pillLine = accent;
  static const quote = panelRaised;
  static const badgeText = accentOn;

  /// A stable colour for a member's name; the local member gets the accent.
  static Color nick(String name, {required bool local}) =>
      local ? accent : nickColor(name);

  // The families bundled in pubspec.yaml.  In a browser the engine asks
  // a font server for any character the style's own families lack, so
  // every style names what it may need.  Emoji come before the symbols,
  // which would otherwise draw a red heart in the colour of the text.
  /// True once private_fonts.dart has registered the private faces. It
  /// changes at most once, before anything reads a style below.
  static bool privateFonts = false;
  static final _sans = privateFonts ? 'Concourse' : 'Roboto';
  // Concourse's tailed lowercase l distinguishes it from capital I.
  static final sansFeatures = [
    if (privateFonts) const FontFeature.enable('ss15'),
  ];
  static final capitals = [
    ...sansFeatures,
    if (privateFonts) FontFeature.enable('case'),
  ];
  static final sectionFeatures = [
    ...capitals,
    if (privateFonts) FontFeature.enable('c2sc'),
  ];
  static final _sansFallback = [
    'Noto Color Emoji',
    if (privateFonts) 'Roboto',
    'DejaVu Sans',
  ];
  static final sans = TextStyle(
    fontFamily: _sans,
    fontFamilyFallback: _sansFallback,
    fontFeatures: privateFonts ? sansFeatures : null,
  );
  // ThemeData sets the family but doesn't propagate OpenType features.
  // Merge only the feature into Material's existing sizes and weights.
  static final _alternate = TextStyle(fontFeatures: sansFeatures);
  static final _concourse = TextTheme(
    displayLarge: _alternate,
    displayMedium: _alternate,
    displaySmall: _alternate,
    headlineLarge: _alternate,
    headlineMedium: _alternate,
    headlineSmall: _alternate,
    titleLarge: _alternate,
    titleMedium: _alternate,
    titleSmall: _alternate,
    bodyLarge: _alternate,
    bodyMedium: _alternate,
    bodySmall: _alternate,
    labelLarge: _alternate,
    labelMedium: _alternate,
    labelSmall: _alternate,
  );

  static final _fixed = privateFonts ? 'Triplicate' : 'DejaVu Sans Mono';
  static final _fixedFallback = [
    'Noto Color Emoji',
    if (privateFonts) 'DejaVu Sans Mono',
    'DejaVu Sans',
  ];
  static final mono = TextStyle(
    fontFamily: _fixed,
    fontFamilyFallback: _fixedFallback,
    fontFeatures: privateFonts ? [] : null,
  );
  static final _poly = TextStyle(
    fontFamily: _fixed,
    fontFamilyFallback: _fixedFallback,
    fontFeatures: [FontFeature.enable('ss01')],
  );
  // Use the OT family's Code glyphs without changing the underlying text.
  static final code = TextStyle(
    fontFamily: _fixed,
    fontFamilyFallback: _fixedFallback,
    fontFeatures: [
      if (privateFonts) FontFeature.enable('ss02'),
      FontFeature.disable('liga'),
      FontFeature.disable('calt'),
    ],
  );
  static final document = TextStyle(
    fontFamily: privateFonts ? 'Heliotrope' : 'Roboto',
    fontFamilyFallback: _sansFallback,
    fontFeatures: [if (privateFonts) FontFeature.oldstyleFigures()],
  );
  static final documentBold = privateFonts ? FontWeight.w600 : FontWeight.bold;

  // Triplicate has fixed digits and raises the colon between them.
  static final clockFeatures = [
    if (privateFonts)
      FontFeature.enable('calt')
    else ...[
      FontFeature.tabularFigures(),
      FontFeature.disable('calt'),
    ],
  ];
  static final tabular = privateFonts
      ? sans.copyWith(
          fontFeatures: [
            ...sansFeatures,
            FontFeature.tabularFigures(),
            FontFeature.disable('calt'),
          ],
        )
      : mono.copyWith(fontFeatures: clockFeatures);
  static final time = privateFonts
      ? sans.copyWith(
          fontFeatures: [
            ...sansFeatures,
            FontFeature.tabularFigures(),
            FontFeature.enable('calt'),
          ],
        )
      : tabular;

  static TextStyle chat(bool variableWidth) => !variableWidth
      ? mono
      : privateFonts
      ? _poly
      : sans;

  static final _capital = RegExp(r'\p{Lu}', unicode: true);
  static final _lower = RegExp(r'[\p{Ll}\p{Lt}]', unicode: true);

  static TextStyle caseFor(TextStyle style, String text) =>
      privateFonts && _capital.hasMatch(text) && !_lower.hasMatch(text)
      ? style.copyWith(
          fontFeatures: [
            ...?style.fontFeatures,
            const FontFeature.enable('case'),
          ],
        )
      : style;

  static ThemeData theme() {
    const scheme = ColorScheme(
      brightness: Brightness.dark,
      primary: accent,
      onPrimary: accentOn,
      primaryContainer: accentTint,
      onPrimaryContainer: text,
      secondary: accent,
      onSecondary: accentOn,
      secondaryContainer: accentTint,
      onSecondaryContainer: text,
      tertiary: warning,
      onTertiary: accentOn,
      tertiaryContainer: panelRaised,
      onTertiaryContainer: warning,
      error: danger,
      onError: accentOn,
      errorContainer: panelRaised,
      onErrorContainer: danger,
      surface: background,
      onSurface: text,
      onSurfaceVariant: textDim,
      surfaceDim: background,
      surfaceBright: panelRaised,
      surfaceContainerLowest: background,
      surfaceContainerLow: panel,
      surfaceContainer: panel,
      surfaceContainerHigh: panelRaised,
      surfaceContainerHighest: panelRaised,
      outline: textFaint,
      outlineVariant: divider,
      inverseSurface: text,
      onInverseSurface: background,
      inversePrimary: accentTint,
      surfaceTint: Colors.transparent,
      shadow: Colors.black,
      scrim: scrim,
    );
    final focus = accent.withValues(alpha: 0.24);
    final hover = text.withValues(alpha: 0.06);
    const outline = RoundedRectangleBorder(
      side: BorderSide(color: divider),
      borderRadius: BorderRadius.all(Radius.circular(radius)),
    );
    const button = RoundedRectangleBorder(borderRadius: tileCorners);
    return ThemeData(
      brightness: Brightness.dark,
      fontFamily: _sans,
      fontFamilyFallback: _sansFallback,
      colorScheme: scheme,
      scaffoldBackgroundColor: background,
      canvasColor: panel,
      cardColor: panelRaised,
      dividerColor: divider,
      focusColor: focus,
      hoverColor: hover,
      highlightColor: hover,
      splashColor: focus,
      filledButtonTheme: FilledButtonThemeData(
        style: FilledButton.styleFrom(shape: button),
      ),
      outlinedButtonTheme: OutlinedButtonThemeData(
        style: OutlinedButton.styleFrom(shape: button, foregroundColor: text),
      ),
      textButtonTheme: TextButtonThemeData(
        style: TextButton.styleFrom(shape: button, foregroundColor: textDim),
      ),
      primaryTextTheme: privateFonts ? _concourse : null,
      textTheme: (privateFonts ? _concourse : const TextTheme()).copyWith(
        bodyMedium: sans.copyWith(fontSize: 15, height: 1.45, color: text),
      ),
      iconTheme: const IconThemeData(color: textDim),
      dividerTheme: const DividerThemeData(color: divider, thickness: 1),
      textSelectionTheme: TextSelectionThemeData(
        cursorColor: accent,
        selectionColor: accent.withValues(alpha: 0.32),
        selectionHandleColor: accent,
      ),
      // No borders here: one named per state would win over a field's
      // own `border`, and a field that asks for none would get a line.
      // The default line is drawn in the scheme's colours.
      inputDecorationTheme: const InputDecorationTheme(
        fillColor: panelRaised,
        hintStyle: TextStyle(color: textFaint),
      ),
      tooltipTheme: TooltipThemeData(
        decoration: const ShapeDecoration(color: panelRaised, shape: outline),
        // The overlay doesn't inherit the text theme of the widget below.
        textStyle: TextStyle(
          fontFamily: _sans,
          fontFamilyFallback: _sansFallback,
          fontFeatures: privateFonts ? sansFeatures : null,
          fontSize: 12,
          color: text,
        ),
      ),
      popupMenuTheme: const PopupMenuThemeData(
        color: panelRaised,
        surfaceTintColor: Colors.transparent,
        shape: outline,
      ),
      dialogTheme: DialogThemeData(
        backgroundColor: panelRaised,
        surfaceTintColor: Colors.transparent,
        shape: outline,
        titleTextStyle: sans.copyWith(fontSize: 17, color: text),
        contentTextStyle: sans.copyWith(fontSize: 15, color: textDim),
      ),
      sliderTheme: const SliderThemeData(
        inactiveTrackColor: track,
        disabledInactiveTrackColor: track,
        disabledActiveTrackColor: textFaint,
        disabledThumbColor: textFaint,
      ),
      scrollbarTheme: ScrollbarThemeData(
        thumbColor: WidgetStatePropertyAll(textFaint.withValues(alpha: 0.5)),
        trackColor: const WidgetStatePropertyAll(Colors.transparent),
        thickness: const WidgetStatePropertyAll(6),
        radius: const Radius.circular(3),
      ),
    );
  }
}

/// A stable colour for [author]'s name, from [Lalia.nicks].  The same
/// name always gets the same colour, in every session.
Color nickColor(String author) {
  var h = 0;
  for (final c in author.codeUnits) {
    h = (h * 31 + c) & 0x7fffffff;
  }
  // The palette uses only three bits. Fold in the other bytes so IDs
  // with repeating pairs of digits don't all select the same colour.
  h ^= h >> 16;
  h ^= h >> 8;
  return Lalia.nicks[h % Lalia.nicks.length];
}
