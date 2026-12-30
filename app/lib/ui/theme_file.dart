import 'dart:math' show max, min;

import 'package:flutter/material.dart';

import 'appearance_file.dart';
import 'theme.dart';

/// The original file is what gets saved. Only the window sees corrections.
class SharedTheme {
  SharedTheme._(this.file, this.look, this.corrected);

  final AppearanceFile file;
  final Look look;
  final List<String> corrected;

  factory SharedTheme.read(AppearanceFile file) {
    if (file.kind != AppearanceKind.theme) {
      throw const FormatException('Choose a .lalia-theme file.');
    }
    Map<String, Object?> object(String key) {
      final value = file.fields[key];
      return value is Map<String, Object?> ? value : const {};
    }

    final colours = object('colours');
    final shape = object('shape');
    final text = object('text');
    final corrected = <String>[];
    final background = _rgb(colours['background']) ?? Look.standard.background;
    final dark = Look.sideOf(background) == Brightness.dark;
    final stock = dark ? Look.standard : Look.light;

    Color surface(String key, Color fallback) {
      final colour = _rgb(colours[key]);
      if (colour == null) return fallback;
      if (Look.sideOf(colour) == stock.brightness) return colour;
      corrected.add(key);
      return fallback;
    }

    final base = stock.copyWith(
      background: background,
      panel: surface('panel', stock.panel),
      panelRaised: surface('panelRaised', stock.panelRaised),
      activePane: surface('activePane', stock.activePane),
      activeComposer: surface('activeComposer', stock.activeComposer),
      accentTint: surface('accentTint', stock.accentTint),
      divider: _rgb(colours['divider']),
      gap: _bound(shape['gap'], 4, 12),
      corner: _bound(shape['corner'], 0, 16),
      paragraph: (
        straight: text['edge'] != 'ragged',
        hyphens: text['hyphens'] != false,
        lines: _bound(text['lines'], 1.3, 1.8) ?? stock.paragraph.lines,
        width: _bound(text['width'], 45, 120),
      ),
    );

    double worst(List<Color> surfaces) =>
        surfaces.map((c) => c.computeLuminance()).reduce(dark ? max : min);
    final paper = worst(base.surfaces);
    Color adjust(
      String key,
      Color colour,
      double other,
      bool lighter,
      double ratio,
    ) {
      final result = _adjust(colour, other, lighter, ratio);
      if (result != colour) corrected.add(key);
      return result;
    }

    Color ink(String key, Color fallback) =>
        adjust(key, _rgb(colours[key]) ?? fallback, paper, dark, 4.5);
    final accent = ink('accent', stock.accent);
    final warning = ink('warning', stock.warning);
    final danger = ink('danger', stock.danger);
    final signal = [
      accent,
      warning,
      danger,
    ].map((c) => c.computeLuminance()).reduce(dark ? min : max);
    final names = file.fields['names'];
    final palette = <(int, Color)>[];
    if (names is List<Object?>) {
      for (final (index, value) in names.indexed) {
        if (_rgb(value) case final colour?) palette.add((index, colour));
        if (palette.length == 16) break;
      }
    }
    final look = base.copyWith(
      text: ink('text', stock.text),
      textDim: ink('textDim', stock.textDim),
      textFaint: ink('textFaint', stock.textFaint),
      dmNumber: ink('dmNumber', stock.dmNumber),
      accent: accent,
      danger: danger,
      warning: warning,
      accentOn: adjust(
        'accentOn',
        _rgb(colours['accentOn']) ?? stock.accentOn,
        signal,
        !dark,
        4.5,
      ),
      track: adjust(
        'track',
        _rgb(colours['track']) ?? stock.track,
        worst(base.trackSurfaces),
        dark,
        3,
      ),
      nicks: [
        for (final (index, colour)
            in palette.isEmpty ? stock.nicks.indexed : palette)
          adjust('names[${index + 1}]', colour, paper, dark, 4.5),
      ],
    );
    return SharedTheme._(file, look, List.unmodifiable(corrected));
  }
}

Color? _rgb(Object? value) {
  if (value is! String ||
      value.length != 7 ||
      !RegExp(r'^#[a-fA-F0-9]{6}$').hasMatch(value)) {
    return null;
  }
  return Color(0xff000000 | int.parse(value.substring(1), radix: 16));
}

double? _bound(Object? value, double low, double high) =>
    value is num ? value.clamp(low, high).toDouble() : null;

/// Every channel moves monotonically. Find the first of 256 steps that
/// reads on the worst surface, measuring the *rounded* sRGB at each step.
/// White on dark and black on light reach at least sqrt(21). A signal
/// that passes on its surface also passes against the opposite endpoint.
Color _adjust(Color colour, double other, bool lighter, double ratio) {
  bool reads(Color c) {
    final l = c.computeLuminance() + .05;
    return lighter ? l / (other + .05) >= ratio : (other + .05) / l >= ratio;
  }

  if (reads(colour)) return colour;
  final end = lighter ? Colors.white : Colors.black;
  Color at(int step) => Color(Color.lerp(colour, end, step / 255)!.toARGB32());
  var low = 0, high = 255;
  while (low + 1 < high) {
    final step = (low + high) ~/ 2;
    if (reads(at(step))) {
      high = step;
    } else {
      low = step;
    }
  }
  return at(high);
}

String colourHex(Color c) =>
    '#${c.toARGB32().toRadixString(16).substring(2).toUpperCase()}';

/// A complete example for a person starting from a built-in look.
Map<String, Object?> themeFields(Look look) {
  const hex = colourHex;
  return {
    'colours': {
      'background': hex(look.background),
      'panel': hex(look.panel),
      'panelRaised': hex(look.panelRaised),
      'activePane': hex(look.activePane),
      'activeComposer': hex(look.activeComposer),
      'accentTint': hex(look.accentTint),
      'divider': hex(look.divider),
      'track': hex(look.track),
      'text': hex(look.text),
      'textDim': hex(look.textDim),
      'textFaint': hex(look.textFaint),
      'dmNumber': hex(look.dmNumber),
      'accent': hex(look.accent),
      'accentOn': hex(look.accentOn),
      'danger': hex(look.danger),
      'warning': hex(look.warning),
    },
    'names': look.nicks.map(hex).toList(),
    'shape': {'gap': look.gap, 'corner': look.corner},
    'text': {
      'edge': look.paragraph.straight ? 'straight' : 'ragged',
      'hyphens': look.paragraph.hyphens,
      'lines': look.paragraph.lines,
      'width': ?look.paragraph.width,
    },
  };
}
