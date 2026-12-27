import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart' show LogicalKeyboardKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart' show booleans, sampled;
import 'package:lalia/core/protocol.dart' show Row;
import 'package:lalia/core/search.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/message_text.dart';
import 'package:lalia/ui/model.dart';

import 'app.dart';
import 'chat_gestures.dart' show canChangeAt, changeAt;
import 'screen_devices.dart';
import 'screen_model.dart';
import 'screen_world.dart';

/// Ctrl+K finds in all chats what the person can read. See
/// `doc/design/search.md`.
class SearchGestures extends ScreenFeature {
  const SearchGestures();

  @override
  List<String>? words(Device d, Row row) => null;

  @override
  List<Gesture<Object?>> get gestures => [
    openByEnter,
    _open('open what was found by a click', (d, on) async {
      final tile = byId(_id(_hits(d)[on.hit]));
      await d.tester.scrollUntilVisible(
        tile,
        52,
        scrollable: find.descendant(
          of: byId('dialog'),
          matching: find.byWidgetPredicate(
            (w) => w is Scrollable && w.axisDirection == AxisDirection.down,
          ),
        ),
      );
      if (on.beside) {
        await d.tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      }
      await d.tap(tile);
      if (on.beside) {
        await d.tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      }
    }),
    _leave,
    _deleted,
  ];
}

final openByEnter = _open('open what was found by Enter', (d, on) async {
  // The first of all hits is chosen. But of several chats that fit, none is
  // until the first arrow: nobody opens the wrong one by accident.
  final s = d.store.state, chats = s.pickerMatches;
  final none = chats.isNotEmpty && s.pickerTarget(chats) == null;
  for (var i = chats.length + on.hit + (none ? 1 : 0); i > 0; i--) {
    await chord(d.tester, LogicalKeyboardKey.arrowDown);
  }
  await d.tester.pump();
  await chord(d.tester, LogicalKeyboardKey.enter, shift: on.beside);
});

List<FoundMessage> _hits(Device d) => d.store.state.search!.hits;
String _id(FoundMessage hit) =>
    ident('picker-message', hit.row.chat, hit.row.eventId!);

/// What a person would look for in a line. That can be an emoji, and some lines
/// have nothing else. A mark of a spoiler is no word.
List<String> _wordsIn(String text) => [
  for (final m in RegExp(r'[A-Za-z0-9]+|[^\x00-\x7F]+').allMatches(text)) m[0]!,
];

/// One or two words of a line or of the name of its file, as a part of a word
/// and in capitals too.
String _question(World w, Device d) {
  final files = d.held.found(const [], inText: false, files: w.fileNames);
  final words = _wordsIn(
    files.isNotEmpty && w.tc.draw(booleans())
        ? w.fileNames[w.pick(files)]!
        : d.held.text(w.pick(d.held.found(const [])))!,
  );
  String one() {
    final word = w.pick(words);
    return switch (w.tc.draw(sampled(const ['whole', 'part', 'capitals']))) {
      // No emoji is cut in two.
      'part' when word.runes.length > 2 => String.fromCharCodes(
        word.runes.skip(1),
      ),
      'capitals' => word.toUpperCase(),
      _ => word,
    };
  }

  return w.tc.draw(booleans()) ? one() : '${one()} ${one()}';
}

Future<void> _palette(Device d) async {
  switch (d) {
    case Windowed():
      await chord(d.tester, LogicalKeyboardKey.keyK, control: true);
      await d.tester.pumpAndSettle();
    case Headless():
      d.store.dispatch(const OpenPicker());
  }
}

Future<void> _type(Device d, String words) async {
  switch (d) {
    case Windowed():
      d.tester.testTextInput.enterText(words);
      await d.tester.pump();
    case Headless():
      d.store.dispatch(PickerQuery(words));
  }
}

/// The shared folders say on their own that they have nothing.
Future<void> _answered(World w, Device d) async {
  await w.quiet();
  await w.until(
    () => switch (d.store.state.foundFiles) {
      (answer: null, rows: _) => 'the shared folders',
      _ => null,
    },
  );
}

/// Opens the palette and asks. Another question can take the place of the
/// first before that has its answer.
Future<List<Deed>> _search(World w, Device d) async {
  final question = _question(w, d);
  await _palette(d);
  if (w.tc.draw(booleans())) {
    final first = _question(w, d);
    w.note('${d.name}: search "$first", and before the answer:');
    d.core.hold();
    await _type(d, first);
    await _type(d, question);
    d.core.release();
  } else {
    await _type(d, question);
  }
  w.note('${d.name}: search "$question"');
  await _answered(w, d);
  _compare(w, d, question);
  final filter = w.tc.draw(
    sampled([PickerFilter.all, PickerFilter.messages, PickerFilter.files]),
  );
  // What is not found there leaves nothing to open.
  if (filter != PickerFilter.all && _found(w, d, question, filter).isNotEmpty) {
    w.note('${d.name}: only ${filter.name}');
    switch (d) {
      case Windowed():
        await d.tap(byId(ident('filter', filter.name)));
        await d.tester.pumpAndSettle();
      case Headless():
        d.store.dispatch(PickerQuery(question, filter: filter));
    }
    await _answered(w, d);
  }
  return _compare(w, d, question);
}

List<Deed> _found(World w, Device d, String question, PickerFilter filter) =>
    d.held.found(
      question.toLowerCase().split(' '),
      inText: filter != PickerFilter.files,
      files: filter == PickerFilter.messages ? const {} : w.fileNames,
    );

/// The list has what the person can read, and nothing else.
List<Deed> _compare(World w, Device d, String question) {
  final words = question.toLowerCase().split(' ');
  final search = d.store.state.search!, hits = _hits(d);
  expect((search.asking, search.answer!.failure), (false, null));
  // The app asks on by itself until there is enough to scroll.
  final more = search.answer!.more;
  if (more) expect(hits.length, greaterThanOrEqualTo(50));
  final filter = (d.store.state.dialog! as PickerDialog).filter;
  final all = _found(w, d, question, filter);
  final found = more ? all.take(hits.length).toList() : all;
  expect(
    [for (final hit in hits) '${hit.row.chat} ${hit.row.text}'],
    [for (final line in found) '${line.chat} ${d.held.text(line)}'],
    reason: 'what "$question" finds on ${d.name}',
  );
  for (final (n, line) in found.indexed) {
    // By its text it is found as a message, whatever its file is called.
    final inText = words.every(d.held.text(line)!.toLowerCase().contains);
    if (filter == PickerFilter.files || !inText) {
      final name = w.fileNames[line]!;
      expect(hits[n].isByFile, isTrue, reason: name);
      final marked = markedName(name, hits[n].files.single.marks);
      expect([for (final p in marked) p.text].join(), name);
      final parts = {
        for (final p in marked)
          if (p.marked) p.text.toLowerCase(),
      };
      expect(parts, isNotEmpty);
      expect(parts.every((m) => words.any(m.contains)), isTrue);
      if (d is! Windowed) continue;
      final tile = byId(_id(hits[n]));
      if (tile.evaluate().isEmpty) continue;
      final label = d.tester.getSemantics(tile).label.replaceAll(unseen, '');
      expect(label, startsWith('$name, '));
      w.seen.count('found by a file');
      continue;
    }
    final pieces = snippet(d.store.messageText(hits[n].row), hits[n].marks);
    final excerpt = d.held.excerpt(line);
    expect(
      excerpt,
      endsWith([for (final p in pieces) p.text].join().replaceFirst('…', '')),
    );
    final marked = {
      for (final p in pieces)
        if (p.marked) p.text.toLowerCase(),
    };
    final open = excerpt.replaceAll('(spoiler)', '').toLowerCase();
    expect(marked.isNotEmpty, words.any(open.contains), reason: excerpt);
    // One word can stand in the other one.
    expect(marked.every((m) => words.any(m.contains)), isTrue);
    if (d is! Windowed) continue;
    final tile = byId(_id(hits[n]));
    // The list builds only what is near.
    if (tile.evaluate().isEmpty) continue;
    final label = d.tester.getSemantics(tile).label.replaceAll(unseen, '');
    expect(label, contains(line.by == d.held.person ? ' · You · ' : line.by));
    if (!w.isPrivate(line.chat)) {
      expect(label, contains(', ${d.held.name(line.chat)} · '));
    }
  }
  return found;
}

Future<void> _escape(Device d) async {
  switch (d) {
    case Windowed():
      await d.world.escape(d);
      await d.tester.pumpAndSettle();
    case Headless():
      d.store.dispatch(const Escape());
  }
}

/// The chat of a hit is open at it, with "Find" on the same words.
Future<void> _opened(World w, Device d, Deed line, FoundMessage hit) async {
  await w.quiet();
  final s = d.store.state;
  expect(s.dialog, isNull);
  expect(s.finding?.target, s.positionOf(hit.row));
  switch (d) {
    case Windowed():
      final Row(:chat, :id) = d.row(line);
      expect(
        d.tester
            .getRect(pane(chat))
            .contains(d.tester.getTopLeft(byId(ident('msg', chat, id)))),
        isTrue,
        reason: 'the message that was opened is on the screen',
      );
    case Headless():
      // Only the list of messages in a window knows that this is the end.
      d.store.dispatch(Scrolled(line.chat, atEnd: true));
  }
  await _escape(d);
  expect(d.store.state.finding, isNull);
  await w.quiet();
}

bool _canSearch(World w, Device d) => d.held.found(const []).isNotEmpty;

typedef _Press = ({int hit, bool beside});

Gesture<_Press> _open(
  String name,
  Future<void> Function(Windowed, _Press) window,
) => Gesture<_Press>(
  name,
  when: _canSearch,
  window: window,
  headless: (d, on) =>
      d.store.dispatch(OpenFound(_hits(d)[on.hit].row, beside: on.beside)),
  deed: (w, d, press) async {
    final found = await _search(w, d);
    final line = w.pick(found), n = found.indexOf(line);
    final hit = _hits(d)[n];
    final beside = w.tc.draw(booleans());
    w.note(
      '${d.name}: open the hit "${d.held.text(line)}"'
      '${beside ? ' beside it' : ''}',
    );
    await press((hit: n, beside: beside));
    // It stands beside the chat in use, and is in use then.
    if (beside) d.held.open(line.chat, beside: true);
    d.held.open(line.chat);
    await _opened(w, d, line, hit);
  },
);

final _leave = Gesture<void>(
  'search and leave',
  when: _canSearch,
  window: (d, _) => _escape(d),
  headless: (d, _) => _escape(d),
  deed: (w, d, press) async {
    await _search(w, d);
    await press(null);
    expect(d.store.state.search, isNull);
    await w.quiet();
  },
);

/// Lines that the other device can delete meanwhile.
List<Deed> _canGo(World w, Device d) => [
  for (final line in d.held.found(const []))
    if (canChangeAt(w, w.across(d), line)) line,
];

/// A hit in an open chat goes from the list with its message.
final _deleted = Gesture<void>(
  'a hit is deleted',
  when: (w, d) => _canGo(w, d).any((l) => d.held.onScreen.contains(l.chat)),
  window: (d, _) => _escape(d),
  headless: (d, _) => _escape(d),
  deed: (w, d, press) async {
    final line = w.pick([
      for (final l in _canGo(w, d))
        if (d.held.onScreen.contains(l.chat)) l,
    ]);
    final text = d.held.text(line)!, file = w.fileNames[line];
    final word = _wordsIn(
      file != null && w.tc.draw(booleans()) ? file : text,
    ).first;
    await _palette(d);
    w.note('${d.name}: search "$word"');
    await _type(d, word);
    await w.quiet();
    expect(_compare(w, d, word), contains(line));
    await changeAt(w.across(d), line, text, null);
    await w.quiet();
    expect(_compare(w, d, word), isNot(contains(line)));
    await press(null);
    await w.quiet();
  },
);
