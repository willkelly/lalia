import 'package:flutter/material.dart';

/// Only ordinary message paragraphs use these settings, once book lines
/// are available. A null width lets a paragraph fill the pane.
typedef ParagraphStyle = ({
  bool straight,
  bool hyphens,
  double lines,
  double? width,
});

/// The colours of one window. A dialog or overlay can inherit them in the
/// same way as the rest of the Material theme.
@immutable
final class Look extends ThemeExtension<Look> {
  const Look._({
    this.gap = Lalia.gap,
    this.corner = 8,
    this.paragraph = (
      straight: true,
      hyphens: true,
      lines: 25 / 15,
      width: null,
    ),
    this.background = const Color(0xFF0E1110),
    this.panel = const Color(0xFF121614),
    this.panelRaised = const Color(0xFF202823),
    this.activePane = const Color(0xFF171C19),
    this.activeComposer = const Color(0xFF25322B),
    this.divider = const Color(0xFF35443B),
    this.track = const Color(0xFF6B7D72),
    this.text = const Color(0xFFEFF4EF),
    this.textDim = const Color(0xFFC5D1C9),
    this.textFaint = const Color(0xFFAEBFB4),
    this.dmNumber = const Color(0xFF7CC4FF),
    this.accent = const Color(0xFF81E7A6),
    this.accentOn = const Color(0xFF04210F),
    this.accentTint = const Color(0xFF2B4236),
    this.danger = const Color(0xFFFF8F85),
    this.warning = const Color(0xFFF2B45A),
    this.scrim = const Color(0xC2060A0B),
    this.nicks = const [
      Color(0xFFD7A6F2),
      Color(0xFF7CC4FF),
      Color(0xFFFF9EB5),
      Color(0xFFB9B4FF),
      Color(0xFFFFA97A),
      Color(0xFFA8DB73),
      Color(0xFF7FDCEB),
      Color(0xFFF08FD0),
    ],
  });

  static const standard = Look._();
  static const light = Look._(
    background: Color(0xFFE4EFE9),
    panel: Color(0xFFEDF6F1),
    panelRaised: Color(0xFFF6FBF8),
    activePane: Color(0xFFFFFFFF),
    activeComposer: Color(0xFFF8FFFB),
    divider: Color(0xFFC0D4C8),
    track: Color(0xFF77887F),
    text: Color(0xFF152921),
    textDim: Color(0xFF32483E),
    textFaint: Color(0xFF405248),
    dmNumber: Color(0xFF17568B),
    accent: Color(0xFF005838),
    accentOn: Color(0xFFFFFFFF),
    accentTint: Color(0xFFC9F0DB),
    danger: Color(0xFF9B2528),
    warning: Color(0xFF784300),
    scrim: Color(0x80091E15),
    nicks: [
      Color(0xFF713486),
      Color(0xFF17568B),
      Color(0xFF982350),
      Color(0xFF4F4298),
      Color(0xFF8D3B14),
      Color(0xFF395A13),
      Color(0xFF005E6C),
      Color(0xFF89236B),
    ],
  );
  static Look of(BuildContext context) =>
      Theme.of(context).extension<Look>() ?? standard;

  final double gap;
  final double corner;
  final ParagraphStyle paragraph;
  BorderRadius get tileCorners => BorderRadius.circular(corner);

  // Compare white's 1.05 / (L + .05) to black's (L + .05) / .05.
  static Brightness sideOf(Color surface) {
    final l = surface.computeLuminance() + .05;
    return l * l < 1.05 * .05 ? Brightness.dark : Brightness.light;
  }

  Brightness get brightness => sideOf(background);

  // The canvas shows through between tiles. Lift the focused surface
  // rather than dimming the text on the other ones.
  final Color background;
  final Color panel;
  final Color panelRaised;
  final Color activePane;
  final Color activeComposer;
  final Color divider;

  /// The rest of a slider, still to come. Without it a film looks like at its
  /// end. Also the edge of fields and buttons outside selected rows.
  final Color track;
  List<Color> get trackSurfaces => [
    background,
    panel,
    activePane,
    panelRaised,
    activeComposer,
  ];
  List<Color> get surfaces => [...trackSurfaces, accentTint];

  // Text.  Each of these reads on every surface above and on [accentTint].
  final Color text;
  final Color textDim;
  final Color textFaint;
  final Color dmNumber;

  /// The one accent: selection, presence, send and focus.
  final Color accent;

  /// Text and icons drawn on [accent], [warning] or [danger].
  final Color accentOn;

  /// The selected row.
  final Color accentTint;
  final Color danger;
  final Color warning;

  /// What dims the window under a dialog or the drawer.
  final Color scrim;

  /// The colours a member's name can take.
  final List<Color> nicks;

  @override
  Look copyWith({
    double? gap,
    double? corner,
    ParagraphStyle? paragraph,
    Color? background,
    Color? panel,
    Color? panelRaised,
    Color? activePane,
    Color? activeComposer,
    Color? divider,
    Color? track,
    Color? text,
    Color? textDim,
    Color? textFaint,
    Color? dmNumber,
    Color? accent,
    Color? accentOn,
    Color? accentTint,
    Color? danger,
    Color? warning,
    Color? scrim,
    List<Color>? nicks,
  }) {
    if (nicks != null && nicks.isEmpty) {
      throw ArgumentError('A look needs at least one name colour.');
    }
    return Look._(
      gap: gap ?? this.gap,
      corner: corner ?? this.corner,
      paragraph: paragraph ?? this.paragraph,
      background: background ?? this.background,
      panel: panel ?? this.panel,
      panelRaised: panelRaised ?? this.panelRaised,
      activePane: activePane ?? this.activePane,
      activeComposer: activeComposer ?? this.activeComposer,
      divider: divider ?? this.divider,
      track: track ?? this.track,
      text: text ?? this.text,
      textDim: textDim ?? this.textDim,
      textFaint: textFaint ?? this.textFaint,
      dmNumber: dmNumber ?? this.dmNumber,
      accent: accent ?? this.accent,
      accentOn: accentOn ?? this.accentOn,
      accentTint: accentTint ?? this.accentTint,
      danger: danger ?? this.danger,
      warning: warning ?? this.warning,
      scrim: scrim ?? this.scrim,
      nicks: nicks == null ? this.nicks : List.unmodifiable(nicks),
    );
  }

  // Intermediate colours need not have enough contrast. Switch at once.
  @override
  Look lerp(Look? other, double t) => other == null || t < .5 ? this : other;

  // The names widgets were written against.
  // The pane with the keyboard stands out from the others.
  Color get bg => activePane;
  Color get side => panel;
  Color get titleBar => background;
  Color get inactivePane => panel;
  Color get line => divider;
  Color get paneLine => divider;
  Color get soft => textDim;
  Color get dim => textFaint;
  Color get aqua => accent;
  Color get amber => warning;
  Color get chrome => text;
  Color get rowText => text;
  Color get selected => accentTint;
  Color get problem => danger;
  Color get online => accent;
  Color get composer => panelRaised;
  Color get composerLine => divider;
  Color get dialog => panelRaised;
  Color get dialogLine => divider;
  Color get chip => panelRaised;
  Color get chipLine => divider;
  Color get chipOn => accentTint;
  Color get chipOnText => text;
  Color get pill => accentTint;
  Color get pillText => text;
  Color get pillLine => accent;
  Color get quote => panelRaised;
  Color get badgeText => accentOn;

  TextStyle get detail => TextStyle(fontSize: 13, color: textDim);
  TextStyle get small => TextStyle(fontSize: 13, color: textFaint);
  TextStyle get problemDetail => TextStyle(fontSize: 13, color: danger);
  TextStyle get warningStyle => TextStyle(fontSize: 14, color: warning);
  TextStyle get heading => TextStyle(color: text, fontWeight: FontWeight.w600);

  /// The local member gets the accent.
  Color nick(String name, {required bool local}) =>
      local ? accent : nickColor(name);

  Color nameColour(int index) => nicks[index % nicks.length];

  /// A badge or file icon on a wash of its own colour.
  Color wash(Color ink, double strength) =>
      _mix(ink, strength, surfaces, [(ink, 4.5)]);

  Color get fieldSelection => _mix(accent, .32, surfaces, [(text, 3)]);

  /// The time is normally half as strong as the message. A mention or
  /// an edit can put it on a different background.
  Color stamp({required bool called, bool edited = false}) {
    final fills = called
        ? [accentTint]
        : edited
        ? [panelRaised]
        : [panel, activePane];
    final dark = brightness == Brightness.dark;
    final paper = [for (final c in fills) c.computeLuminance() + .05];
    for (var a = 128; a < 255; a++) {
      final ink = a == 128 ? text.withValues(alpha: .5) : text.withAlpha(a);
      bool reads(int i) {
        final mixed = Color(Color.alphaBlend(ink, fills[i]).toARGB32());
        final l = mixed.computeLuminance() + .05;
        return (dark ? l / paper[i] : paper[i] / l) >= 4.5;
      }

      if (reads(0) && (fills.length == 1 || reads(1))) return ink;
    }
    return text;
  }

  /// Unlike a field, the log paints the selection over the letters too.
  /// Replies and mentions already have a tint under them.
  Color transcriptSelection({required bool called}) => _mix(
    accent,
    .22,
    [panel, activePane, panelRaised, if (called) accentTint],
    _inks,
    foreground: true,
  );

  // A copy of either built-in palette keeps its stronger guarantee,
  // including when a file has changed just the shape or name colours.
  List<(Color, double)> get _inks {
    final stock = brightness == Brightness.dark ? standard : light;
    final own = _logColours == stock._logColours;
    return [
      for (final ink in [text, textDim, textFaint]) (ink, own ? 4.5 : 3.0),
      for (final ink in [dmNumber, accent, danger, warning, ...nicks])
        (ink, 3.0),
    ];
  }

  (Color, Color, Color, Color, Color, Color, Color, Color) get _logColours => (
    panel,
    activePane,
    panelRaised,
    accentTint,
    accent,
    text,
    textDim,
    textFaint,
  );

  // Rounding can reverse a small change in contrast. Try strengths from
  // the requested one down, one step per possible alpha byte. Compare
  // each ink just once against the worst of the mixed surfaces.
  Color _mix(
    Color colour,
    double strength,
    List<Color> fills,
    List<(Color, double)> inks, {
    bool foreground = false,
  }) {
    final dark = brightness == Brightness.dark;
    for (var a = (strength * 255).round(); a > 0; a--) {
      final tint = colour.withAlpha(a);
      double mixed(Color c) =>
          Color(Color.alphaBlend(tint, c).toARGB32()).computeLuminance() + .05;
      final paper = fills
          .map(mixed)
          .reduce((a, b) => (dark ? a > b : a < b) ? a : b);
      if (inks.every((pair) {
        final (ink, minimum) = pair;
        final l = foreground ? mixed(ink) : ink.computeLuminance() + .05;
        return (dark ? l / paper : paper / l) >= minimum;
      })) {
        return tint;
      }
    }
    return Colors.transparent;
  }

  /// A stable colour for [author]'s name, from [nicks].  The same
  /// name always gets the same colour, in every session.
  Color nickColor(String author) {
    var h = 0;
    for (final c in author.codeUnits) {
      h = (h * 31 + c) & 0x7fffffff;
    }
    // The default palette uses only three bits. Fold in the other bytes so IDs
    // with repeating pairs of digits don't all select the same colour.
    h ^= h >> 16;
    h ^= h >> 8;
    return nameColour(h);
  }

  ThemeData theme() {
    final scheme = ColorScheme(
      brightness: brightness,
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
      outline: track,
      outlineVariant: divider,
      inverseSurface: text,
      onInverseSurface: background,
      inversePrimary: accentTint,
      surfaceTint: Colors.transparent,
      shadow: Colors.black,
      scrim: scrim,
    );
    final outline = RoundedRectangleBorder(
      side: BorderSide(color: divider),
      borderRadius: BorderRadius.all(Radius.circular(Lalia.radius)),
    );
    final button = RoundedRectangleBorder(borderRadius: tileCorners);
    final hover = text.withValues(alpha: .06);
    // Draw the keyboard mark on the inside of the button. Filled buttons
    // have the accent under it; all others have an ordinary surface.
    ButtonStyle edges({bool filled = false, bool outlined = false}) =>
        ButtonStyle(
          overlayColor: WidgetStateProperty.resolveWith(
            (states) =>
                states.contains(WidgetState.hovered) ||
                    states.contains(WidgetState.pressed)
                ? hover
                : Colors.transparent,
          ),
          side: WidgetStateProperty.resolveWith((states) {
            if (states.contains(WidgetState.focused)) {
              return BorderSide(color: filled ? accentOn : accent, width: 2);
            }
            return outlined || filled && states.contains(WidgetState.disabled)
                ? BorderSide(color: track)
                : BorderSide.none;
          }),
        );
    return ThemeData(
      extensions: [this],
      brightness: brightness,
      fontFamily: Lalia._sans,
      fontFamilyFallback: Lalia._sansFallback,
      colorScheme: scheme,
      scaffoldBackgroundColor: background,
      canvasColor: panel,
      cardColor: panelRaised,
      dividerColor: divider,
      focusColor: Colors.transparent,
      hoverColor: hover,
      highlightColor: hover,
      splashColor: _mix(accent, .24, surfaces, _inks),
      iconButtonTheme: IconButtonThemeData(style: edges()),
      filledButtonTheme: FilledButtonThemeData(
        style: edges(filled: true).merge(
          FilledButton.styleFrom(
            shape: button,
            disabledBackgroundColor: panelRaised,
            disabledForegroundColor: textFaint,
          ),
        ),
      ),
      outlinedButtonTheme: OutlinedButtonThemeData(
        style: edges(outlined: true).merge(
          OutlinedButton.styleFrom(
            shape: button,
            foregroundColor: text,
            disabledForegroundColor: textFaint,
          ),
        ),
      ),
      textButtonTheme: TextButtonThemeData(
        style: edges().merge(
          TextButton.styleFrom(
            shape: button,
            foregroundColor: textDim,
            disabledForegroundColor: textFaint,
          ),
        ),
      ),
      primaryTextTheme: Lalia.privateFonts ? Lalia._concourse : null,
      textTheme: (Lalia.privateFonts ? Lalia._concourse : const TextTheme())
          .copyWith(
            bodyMedium: Lalia.sans.copyWith(
              fontSize: 15,
              height: 1.45,
              color: text,
            ),
          ),
      iconTheme: IconThemeData(color: textDim),
      dividerTheme: DividerThemeData(color: divider, thickness: 1),
      textSelectionTheme: TextSelectionThemeData(
        cursorColor: accent,
        selectionColor: fieldSelection,
        selectionHandleColor: accent,
      ),
      // No borders here: one named per state would win over a field's
      // own `border`, and a field that asks for none would get a line.
      // The default line is drawn in the scheme's colours.
      inputDecorationTheme: InputDecorationTheme(
        fillColor: panelRaised,
        hintStyle: TextStyle(color: textFaint),
      ),
      tooltipTheme: TooltipThemeData(
        decoration: ShapeDecoration(color: panelRaised, shape: outline),
        // The overlay doesn't inherit the text theme of the widget below.
        textStyle: TextStyle(
          fontFamily: Lalia._sans,
          fontFamilyFallback: Lalia._sansFallback,
          fontFeatures: Lalia.privateFonts ? Lalia.sansFeatures : null,
          fontSize: 12,
          color: text,
        ),
      ),
      popupMenuTheme: PopupMenuThemeData(
        color: panelRaised,
        surfaceTintColor: Colors.transparent,
        shape: outline,
      ),
      dialogTheme: DialogThemeData(
        backgroundColor: panelRaised,
        surfaceTintColor: Colors.transparent,
        shape: outline,
        titleTextStyle: Lalia.sans.copyWith(fontSize: 17, color: text),
        contentTextStyle: Lalia.sans.copyWith(fontSize: 15, color: textDim),
      ),
      sliderTheme: SliderThemeData(
        // The played part is two pixels thicker, even when the two
        // corrected colours are identical.
        trackShape: const RoundedRectSliderTrackShape(),
        activeTrackColor: accent,
        secondaryActiveTrackColor: textDim,
        disabledSecondaryActiveTrackColor: textDim,
        inactiveTrackColor: track,
        disabledInactiveTrackColor: track,
        disabledActiveTrackColor: textFaint,
        disabledThumbColor: textFaint,
      ),
      scrollbarTheme: ScrollbarThemeData(
        thumbColor: WidgetStatePropertyAll(track),
        trackColor: const WidgetStatePropertyAll(Colors.transparent),
        thickness: const WidgetStatePropertyAll(6),
        radius: const Radius.circular(3),
      ),
    );
  }
}

/// Keep the way back readable, including text inherited from the scaffold.
class LaliaColours extends StatelessWidget {
  const LaliaColours({super.key, required this.child});
  final Widget child;
  static final _theme = Look.standard.theme();

  @override
  Widget build(BuildContext context) => Theme(
    data: _theme,
    child: DefaultTextStyle(style: _theme.textTheme.bodyMedium!, child: child),
  );
}

/// Over a black picture the controls always use Lalia's own dark colours.
class OnPicture extends StatelessWidget {
  const OnPicture({super.key, this.color, required this.child});
  // Fonts are registered before runApp. A tick of the player clock
  // must not give every control a new theme.
  final Color? color;
  final Widget child;

  @override
  Widget build(BuildContext context) => Theme(
    data: LaliaColours._theme,
    child: color == null ? child : Material(color: color, child: child),
  );
}

/// A tint alone can disappear against the selected row. Keep the mark
/// inside the tap target, above any decoration on the child, without
/// changing its dimensions or moving focus when the mark comes and goes.
InkWell inkTarget({
  Key? key,
  FocusNode? focusNode,
  required VoidCallback? onTap,
  VoidCallback? onLongPress,
  GestureTapUpCallback? onTapUp,
  GestureTapUpCallback? onSecondaryTapUp,
  bool autofocus = false,
  bool excludeFromSemantics = false,
  bool overPicture = false,
  BorderRadius? borderRadius,
  Widget? child,
}) => InkWell(
  key: key,
  focusNode: focusNode,
  onTap: onTap,
  onLongPress: onLongPress,
  onTapUp: onTapUp,
  onSecondaryTapUp: onSecondaryTapUp,
  autofocus: autofocus,
  excludeFromSemantics: excludeFromSemantics,
  overlayColor: overPicture
      ? const WidgetStatePropertyAll(Colors.transparent)
      : null,
  borderRadius: borderRadius,
  child: Builder(
    builder: (context) => DecoratedBox(
      position: DecorationPosition.foreground,
      decoration: BoxDecoration(
        borderRadius: borderRadius,
        border: Focus.of(context).hasPrimaryFocus
            ? Border.all(color: Look.of(context).accent, width: 2)
            : null,
      ),
      child: child,
    ),
  ),
);

/// Spacing and type are independent of the window's colours.
abstract final class Lalia {
  // Spacing.
  static const double gap = 8;
  static const double pad = 16;
  static const double radius = 6;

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
}
