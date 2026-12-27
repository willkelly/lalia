// What a person can read about voice on the screen.
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/voice_places.dart' show VoicePlaces;

import 'app.dart';

/// Without the marks that keep a name in its own direction.
String plain(String words) => words.replaceAll(RegExp('[\u2068\u2069]'), '');

Iterable<String> textsIn(Finder within) sync* {
  // An icon with a name is read out like a word.
  String? words(Widget w) => switch (w) {
    Text(:final data) => data,
    Icon(:final semanticLabel) => semanticLabel,
    _ => null,
  };
  final all = find.byWidgetPredicate((w) => words(w) != null);
  final texts = find.descendant(of: within, matching: all);
  for (final e in texts.hitTestable().evaluate()) {
    yield plain(words(e.widget)!);
  }
}

Finder _named(String prefix) => find.byWidgetPredicate(
  (w) => w is Semantics && (w.properties.identifier ?? '').startsWith(prefix),
);

List<String> menuOn(WidgetTester tester) => [
  for (final e in find.text('Nobody else is here.').hitTestable().evaluate())
    (e.widget as Text).data!,
  ...textsIn(_named('voice-person:')),
];

Finder get _switches => find.ancestor(
  of: find.byType(SwitchListTile),
  matching: find.byType(SingleChildScrollView),
);

Finder get tryStrong => find.descendant(
  of: _switches.first,
  matching: find.widgetWithText(TextButton, 'Try again'),
);

/// All of the panel, also what is scrolled away.
List<String> panelOn(WidgetTester tester) {
  final back = find.byTooltip('Back');
  final menu = back.evaluate().isEmpty
      ? _switches
      : find.ancestor(of: back, matching: find.byType(SingleChildScrollView));
  if (menu.evaluate().isEmpty) return const [];
  final spots = find.byType(VoicePlaces);
  bool inPicture(Element e) => find
      .ancestor(of: find.byElementPredicate((it) => it == e), matching: spots)
      .evaluate()
      .isNotEmpty;
  return [
    for (final e
        in find
            .descendant(of: menu.first, matching: find.byType(Text))
            .evaluate())
      if (!inPicture(e))
        switch ((
          e.findAncestorWidgetOfExactType<SwitchListTile>(),
          e.findAncestorWidgetOfExactType<ChoiceChip>(),
        )) {
          (final tile?, _) when identical(tile.title, e.widget) =>
            '${(e.widget as Text).data} ${tile.value ? 'on' : 'off'}',
          (_, final chip?) =>
            '${(e.widget as Text).data}${chip.selected ? ' chosen' : ''}'
                '${chip.onSelected == null ? ' disabled' : ''}',
          _ => (e.widget as Text).data!,
        },
  ];
}

/// A sentence above the state. In a narrow window the bar can be short of room
/// and show its end, where the state says the same in short. What is above its
/// edge then is a scroll away, and what something else covers is not here.
Iterable<String> _sentence(
  WidgetTester tester,
  String id, {
  required bool wide,
}) {
  final seen = textsIn(byId(id));
  final all = find.descendant(of: byId(id), matching: find.byType(Text));
  if (wide || seen.isNotEmpty || all.evaluate().isEmpty) return seen;
  final bar = find.ancestor(of: all, matching: find.byType(Scrollable));
  final isAbove = tester.getCenter(all).dy < tester.getRect(bar.first).top;
  return [if (isAbove) plain(tester.widget<Text>(all).data!)];
}

/// The words about voice that a person can see, from top to bottom.
List<String> voiceOn(WidgetTester tester, String open, {required bool wide}) {
  final buttons = find.byWidgetPredicate(
    (w) =>
        w is Tooltip &&
        const {
          'Mute',
          'Unmute',
          'No microphone',
          'Microphone not allowed',
          'Microphone not working',
          'Share a screen or window',
          'Stop sharing',
          'Leave',
        }.contains(w.message),
  );
  final join = find.byWidgetPredicate(
    (w) => w is IconButton && (w.tooltip?.startsWith('Join voice') ?? false),
  );
  // A film has the same button.
  final ofFilm = find
      .descendant(of: byId('film-again'), matching: find.byType(Text))
      .evaluate();
  late final ofNoise = find
      .descendant(of: _switches, matching: find.text('Try again'))
      .evaluate();
  return [
    ...textsIn(byId('voice-list-words')),
    for (final kind in const ['voice-place:', 'film-place:'])
      for (final e in _named(kind).evaluate())
        textsIn(find.byElementPredicate((it) => it == e)).join(' | '),
    if (wide)
      // The open panel may cover it until a click beside closes the panel.
      for (final e
          in (panelOn(tester).isEmpty ? join.hitTestable() : join).evaluate())
        (e.widget as IconButton).tooltip!,
    for (final e
        in find
            .descendant(of: byId('voice:screens'), matching: find.byType(Text))
            .evaluate())
      (e.widget as Text).data!.replaceAll(RegExp(r' \d+ s$'), ' N s'),
    ...textsIn(byId('voice-notice')),
    for (final way in const ['Try again', 'Dismiss'])
      for (final e in find.text(way).hitTestable().evaluate())
        if (!ofFilm.contains(e) && !ofNoise.contains(e)) way,
    ..._sentence(tester, 'voice-speaker', wide: wide),
    ..._sentence(tester, 'voice-unheard', wide: wide),
    ...textsIn(byId('voice-status')),
    ...textsIn(byId('voice:people')),
    ...textsIn(byId('voice:ptt')),
    for (final e in buttons.hitTestable().evaluate())
      (e.widget as Tooltip).message!,
  ];
}
