// What a person can read about voice on the screen.
import 'dart:math' show max;

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/hint.dart';
import 'package:lalia/ui/voice_places.dart' show VoicePlaces;

import 'app.dart';

/// Without the marks that keep a name in its own direction.
String plain(String words) => words.replaceAll(RegExp('[\u2068\u2069]'), '');

/// [scrolled]: also what is scrolled away or covered.
Iterable<String> textsIn(Finder within, {bool scrolled = false}) sync* {
  // An icon with a name is read out like a word.
  String? words(Widget w) => switch (w) {
    Text(:final data) => data,
    Icon(:final semanticLabel) => semanticLabel,
    _ => null,
  };
  final all = find.byWidgetPredicate((w) => words(w) != null);
  final texts = find.descendant(of: within, matching: all);
  for (final e in (scrolled ? texts : texts.hitTestable()).evaluate()) {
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
  final back = byHint('Back');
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

/// The rooms stand above the chats, in a third of the list at most, and fade
/// where there are more of them.
void checkVoiceRooms(WidgetTester tester) {
  final rooms = byId('voice-rooms');
  if (rooms.evaluate().isEmpty) return;
  final list = find.ancestor(
    of: rooms,
    matching: find.byType(CustomScrollView),
  );
  final at = tester.getRect(rooms), all = tester.getRect(list);
  expect(at.height, lessThanOrEqualTo(all.height / 3 + .01), reason: 'a third');
  expect(at.top, greaterThanOrEqualTo(all.top), reason: 'never scrolled away');
  final inside = tester.state<ScrollableState>(
    find.descendant(of: rooms, matching: find.byType(Scrollable)),
  );
  final fades = [
    for (final e
        in find
            .descendant(
              of: rooms,
              matching: find.byWidgetPredicate(
                (w) =>
                    w is DecoratedBox &&
                    switch (w.decoration) {
                      BoxDecoration(gradient: LinearGradient()) => true,
                      _ => false,
                    },
              ),
            )
            .evaluate())
      tester.getRect(find.byElementPredicate((it) => it == e)),
  ];
  expect(
    [
      for (final fade in fades)
        if ((fade.top - at.top).abs() < .01)
          'above'
        else if ((fade.bottom - at.bottom).abs() < .01)
          'below',
    ],
    [
      if (inside.position.extentBefore >= 1) 'above',
      if (inside.position.extentAfter >= 1) 'below',
    ],
    reason: 'the rooms fade where there are more',
  );
  final hidden = max(inside.position.extentBefore, inside.position.extentAfter);
  for (final fade in fades) {
    expect(
      fade.height,
      lessThanOrEqualTo(hidden + .01),
      reason: 'the fade is no higher than what it hides',
    );
  }
  final scrolled = tester.state<ScrollableState>(
    find.descendant(of: list, matching: find.byType(Scrollable)).first,
  );
  final chats = _named('chat:');
  if (chats.evaluate().isEmpty) return;
  expect(
    tester.getTopLeft(chats.first).dy + scrolled.position.pixels,
    greaterThanOrEqualTo(at.bottom),
    reason: 'the rooms stand above the chats',
  );
}

/// Joins from the list, which scrolls by itself to the room.
Future<void> pressJoin(WidgetTester tester, String room) async {
  final join = find.descendant(of: byId(room), matching: find.text('Join'));
  await tester.ensureVisible(join);
  await tester.pumpAndSettle();
  await tester.tap(join);
  await tester.pumpAndSettle();
}

/// The words about voice that a person can see, from top to bottom.
List<String> voiceOn(WidgetTester tester, String open, {required bool wide}) {
  final buttons = find.byWidgetPredicate(
    (w) =>
        w is Hint &&
        const {
          'Mute',
          'Unmute',
          'No microphone',
          'Microphone not allowed',
          'Microphone not working',
          'Share a screen or window',
          'Stop sharing',
          'Leave',
        }.contains(w.words),
  );
  final join = byHint(RegExp('^Join voice'));
  // A film has the same button.
  final ofFilm = find
      .descendant(of: byId('film-again'), matching: find.byType(Text))
      .evaluate();
  late final ofNoise = find
      .descendant(of: _switches, matching: find.text('Try again'))
      .evaluate();
  return [
    if (!wide)
      ...textsIn(
        find.byKey(const ValueKey('action:Conversations')),
        scrolled: true,
      ),
    // The rooms scroll by themselves. [checkVoiceRooms] says where.
    ...textsIn(byId('voice-list-words'), scrolled: true),
    for (final kind in const ['voice-place:', 'film-place:'])
      for (final e in _named(kind).evaluate())
        textsIn(
          find.byElementPredicate((it) => it == e),
          scrolled: true,
        ).join(' | '),
    if (wide)
      // The open panel may cover it until a click beside closes the panel.
      for (final e
          in (panelOn(tester).isEmpty ? join.hitTestable() : join).evaluate())
        (e.widget as Hint).words,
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
    for (final e in buttons.hitTestable().evaluate()) (e.widget as Hint).words,
  ];
}
