import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart' show LogicalKeyboardKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb_core.dart' show FrbAdapterState;
import 'package:lalia/core/protocol.dart' show FileUse, Row;
import 'package:lalia/ui/ident.dart';

import 'app.dart';
import 'chat_gestures.dart';
import 'screen_devices.dart';
import 'screen_model.dart';
import 'screen_world.dart';

/// `||like this||` is covered until the person opens it, in this window only.
class SpoilerGestures extends ScreenFeature {
  const SpoilerGestures();

  @override
  List<String>? words(Device d, Row row) => null;

  @override
  List<Gesture<Object?>> get gestures => [
    for (final by in _ways)
      for (final open in [true, false]) _turn(by, open: open),
    _changed,
  ];
}

const _ways = [null, LogicalKeyboardKey.enter, LogicalKeyboardKey.space];

String _name(LogicalKeyboardKey? key, {required bool open}) =>
    '${open ? 'open' : 'hide'} a spoiler by '
    '${switch (key) {
      null => 'a click',
      LogicalKeyboardKey.space => 'Space',
      _ => key.keyLabel,
    }}';

const _change = 'change a text with an open spoiler';

/// What needs a covered text in the chat before anything else.
final opensSpoiler = {for (final by in _ways) _name(by, open: true)};

typedef _Spoiler = ({Deed line, int which});

List<_Spoiler> _spoilers(Device d, {required bool open}) => [
  for (final line in textLines(d))
    for (final (which, _) in d.held.spoilers(line).indexed)
      if ((d.held.opened[line]?.which.contains(which) ?? false) == open)
        (line: line, which: which),
];

Gesture<_Spoiler> _turn(LogicalKeyboardKey? key, {required bool open}) {
  Finder button(Windowed d, _Spoiler on) => byId(
    ident(
      'spoiler',
      d.chat,
      d.row(on.line).id,
      '${d.held.spoilers(on.line)[on.which]}',
    ),
  );
  return Gesture<_Spoiler>(
    _name(key, open: open),
    leadsTo: {
      if (open) ...[for (final by in _ways) _name(by, open: false), _change],
    },
    when: (w, d) => _spoilers(d, open: !open).isNotEmpty,
    window: (d, on) async {
      if (key == null) return d.tap(button(d, on));
      final from = FocusManager.instance.primaryFocus;
      await _tab(d, () => _keyboardAt(d, button(d, on)), back: true);
      await chord(d.tester, key);
      await d.tester.pumpAndSettle();
      // Enter would press the spoiler again. Who writes goes back to that.
      final field = from?.context
          ?.findAncestorWidgetOfExactType<EditableText>();
      if (field != null) {
        await _tab(d, () => from!.hasPrimaryFocus, back: false);
      }
    },
    deed: (w, d, press) async {
      final on = w.pick(_spoilers(d, open: !open));
      final text = d.held.text(on.line)!, asked = d.core.asked.length;
      final frame = d.core.inner.adapterState;
      w.note(
        '${d.name}: ${open ? 'open' : 'hide'} spoiler ${on.which + 1} of '
        '"$text"${key == null ? '' : ' by ${key.debugName}'}',
      );
      await press(on);
      final before = d.held.opened[on.line]?.which ?? const <int>{};
      d.held.opened[on.line] = (
        text: text,
        which: open ? {...before, on.which} : before.difference({on.which}),
      );
      await w.quiet();
      final extra = d.core.asked.skip(asked);
      final after = d.core.inner.adapterState;
      if (!_onlyRecounts(
        extra,
        frame.lastSnapshot.mentionRevision,
        after.lastSnapshot.mentionRevision,
      )) {
        fail(
          'nobody else hears that a spoiler is turned; '
          'extra calls: ${extra.join(', ')}${_changes(frame, after)}',
        );
      }
      expect(
        w.tester.getSemantics(button(d as Windowed, on)).label,
        open ? 'Hide spoiler' : 'Spoiler, hidden',
      );
    },
  );
}

/// A background commit can arrive during the press. CountMentions reads
/// at most once per new store revision, even when the chat looks the same.
bool _onlyRecounts(Iterable<(String, int?)> calls, int? before, int? after) {
  var last = before;
  for (final (name, revision) in calls) {
    if (name != 'unreadMentions' ||
        revision == null ||
        last == null ||
        after == null ||
        revision <= last ||
        revision > after) {
      return false;
    }
    last = revision;
  }
  return true;
}

/// Compare only on failure. The wire form omits unread counts and file uses.
String _changes(FrbAdapterState before, FrbAdapterState after) {
  Map<String, Object?> fields(FrbAdapterState frame) {
    final s = frame.lastSnapshot;
    return {
      ...(s.toJson()..remove('rows')),
      'unread': {for (final c in s.chats) c.id: c.unread},
      'file uses': [
        for (final f in s.fileUses ?? const <FileUse>[])
          (f.chat, f.item, f.part, f.state, f.done, f.reason),
      ],
      // Report placement and delivery without repeating the message bodies.
      for (final w in frame.windows.entries)
        for (final item in w.value.items)
          '${w.key} ${item.head.id}': (
            place: item.head.place,
            changed: item.head.changed,
            unread: item.head.unread,
            delivered: item.head.delivered,
          ),
    };
  }

  final a = fields(before), b = fields(after);
  final changes = [
    for (final k in {...a.keys, ...b.keys})
      if (a.containsKey(k) != b.containsKey(k) ||
          !equals(a[k]).matches(b[k], {}))
        '$k: ${a[k]} → ${b[k]}',
  ];
  return changes.isEmpty ? '\nNo frame change' : '\n${changes.join('\n')}';
}

/// The app leaves the keyboard on a button only if a key moved it there.
bool _keyboardAt(Windowed d, Finder button) => Focus.of(
  d.tester.element(find.descendant(of: button, matching: find.byType(Text))),
).hasPrimaryFocus;

/// Tab, or Shift+Tab to go [back], until the keyboard is [there].
Future<void> _tab(
  Windowed d,
  bool Function() there, {
  required bool back,
}) async {
  final passed = <FocusNode?>{};
  while (!there()) {
    if (!passed.add(FocusManager.instance.primaryFocus)) {
      fail('the keyboard does not get there');
    }
    await chord(d.tester, LogicalKeyboardKey.tab, shift: back);
    await d.tester.pumpAndSettle();
  }
}

/// The spoiler stays at its place in the new text, but nobody here has chosen
/// to read that one.
final _changed = Gesture<void>(
  _change,
  when: (w, d) => _changeable(w, d).isNotEmpty,
  window: (_, _) async {},
  deed: (w, d, _) async {
    final line = w.pick(_changeable(w, d)), old = d.held.text(line)!;
    await changeAt(w.across(d), line, old, '$old, and more');
    await w.quiet();
  },
);

List<Deed> _changeable(World w, Device d) => [
  for (final (:line, which: _) in _spoilers(d, open: true))
    if (canChangeAt(w, w.across(d), line)) line,
];
