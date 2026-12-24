import 'dart:async';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart' show booleans, integers;
import 'package:lalia/core/protocol.dart' show Row;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';

import 'app.dart';
import 'profiles.dart';
import 'screen_devices.dart';
import 'screen_model.dart';
import 'screen_world.dart';

const _emoji = '👍';
const _sentBefore = 'An earlier text of this message was already sent';

/// All that people do with messages.
class ChatGestures extends ScreenFeature {
  const ChatGestures();

  @override
  Future<void> begin(World w, Device d) => _write(w, d);

  @override
  List<String> words(Device d, Row r) => [
    if (r.replyEvent case final to?)
      switch (d.store.state.replyTarget(r.chat, to)) {
        null => '↳ Original message unavailable',
        final t => '↳ ${d.store.state.memberName(t.author)}: ${short(t.text)}',
      },
    r.text,
    if (r.edited) '(edited)',
    for (final MapEntry(:key, :value) in r.reactions.entries)
      if (value.members.isNotEmpty) '$key ${value.members.length}',
  ];

  @override
  String? dialog(Device d) => switch (d) {
    Windowed(:final tester) =>
      byId('edit-post').evaluate().isNotEmpty
          ? tester.widget<TextField>(_changeBox).controller!.text
          : byId('delete-post').evaluate().isNotEmpty
          ? 'delete'
          : null,
    Headless(:final store) => switch (store.state.dialog) {
      PostDialog(:final delete, :final text) => delete ? 'delete' : text,
      _ => null,
    },
  };

  @override
  String? asked(Held held) => switch (held.dialog) {
    null => null,
    Edit(:final text) => text ?? 'delete',
  };

  @override
  bool says(Headless d, String words) =>
      words == _sentBefore && d.store.state.conv(d.chat).sentAs != null ||
      switch (d.store.state.dialog) {
        PostDialog(:final error?) => error.contains(words),
        _ => false,
      };

  /// The text of a line that is deleted now would go to the unsent ones.
  @override
  bool canRestart(Device d) => switch (d.held.dialog) {
    Edit(:final line, text: _?) => d.held.text(line) != null,
    _ => true,
  };

  @override
  List<Gesture<Object?>> get gestures => [
    Gesture.keys(
      'write',
      (w, d) => _write(w, d, faults: true),
      opens: true,
      saves: true,
    ),
    _asNew,
    _changeSent,
    _reply,
    Gesture.keys('type', (w, d) async {
      await _typeOnly(w, d);
      await (w.tc.draw(booleans()) ? w.restart(d) : w.quiet());
    }),
    Gesture.keys('close refused', _closeRefused),
    _react,
    _change,
    _delete,
    _doDelete,
    Gesture.keys('confirm', _confirm, inDialog: true, saves: true),
    _overNewer,
    _typeChange,
    _discard,
    _beside,
  ];
}

/// Lines of messages that are neither deleted nor damaged.
List<Deed> _lines(Device d) => [
  for (final l in d.held.lines(d.chat))
    if (l.words.isNotEmpty && !d.held.damaged.contains(l.first)) l.first,
];
bool _anyLine(World w, Device d) => _lines(d).isNotEmpty;

List<Deed> _own(Device d) => [
  for (final l in _lines(d))
    if (l.by == d.held.person) l,
];
bool _canEdit(World w, Device d) => _own(d).isNotEmpty && d.held.edit == null;

/// Two devices of a person rather meet at one line than at two.
Deed _pickOwn(World w, Device d) {
  final own = _own(d);
  final theirs = w.across(d).held.edit?.line;
  return own.contains(theirs) && w.tc.draw(booleans()) ? theirs! : w.pick(own);
}

String _id(Headless d, Deed line) => d.store.state.messageId(d.row(line))!;

Future<void> _menu(Windowed d, Deed line, Finder choice) async {
  await d.tap(byId(ident('actions', d.chat, d.row(line).id)));
  expect(
    find.text('Edit message').evaluate().isNotEmpty,
    line.by == d.held.person,
    reason: 'only the author can edit',
  );
  await d.tap(choice);
}

final _changeBox = find.descendant(
  of: byId('edit-post'),
  matching: find.byType(TextField),
);

final _reply = Gesture<Deed>(
  'reply',
  saves: true,
  when: _anyLine,
  window: (d, line) => _menu(d, line, find.textContaining('Reply in')),
  headless: (d, line) => d.store.dispatch(Reply(d.chat, _id(d, line))),
  deed: (w, d, press) async {
    final line = w.pick(_lines(d));
    await press(line);
    await _write(w, d, to: line, faults: true);
  },
);

/// A text is typed and sent, perhaps as an answer [to] a line that was chosen.
Future<void> _write(World w, Device d, {Deed? to, bool faults = false}) async {
  final text = _drawText(w);
  final control = faults && to == null && w.tc.draw(booleans());
  w.note(
    '${d.name}: ${to == null ? '' : 'as an answer '}type "$text" in ${d.chat}'
    ' and press ${control ? 'Ctrl+' : ''}Enter',
  );
  await d.type(text);
  d.held.drafts[d.chat] = text;
  late Deed sent;
  await w.save(
    d,
    () => d.send(control: control),
    () {
      d.held.drafts.remove(d.chat);
      sent = w.did(d, (text: text, to: to));
    },
    faults: faults,
    meanwhile: {'type': () => _typeOnly(w, d), 'send': () => _write(w, d)},
    other: () => _otherText(w, d, sent),
  );
}

/// People say the same thing twice.
String _drawText(World w) =>
    w.tc.draw(integers(min: 0, max: 4)) == 0 ? 'yes' : w.newText();

Future<void> _typeOnly(World w, Device d) async {
  final text = _drawText(w);
  w.note('${d.name}: type "$text" in ${d.chat}');
  await d.type(text);
  d.held.drafts[d.chat] = text;
  if (d is Windowed && w.tc.draw(booleans())) {
    w.note('  and press Shift+Enter');
    await chord(w.tester, LogicalKeyboardKey.enter, shift: true);
  }
}

/// The person closes the app while the disk refuses what they just sent.
Future<void> _closeRefused(World w, Device d) async {
  final text = w.newText();
  w.note('${d.name}: type "$text", press Enter and close; the disk refuses');
  storeSql(d.dir, refuse);
  await d.type(text);
  d.held.drafts[d.chat] = text;
  await d.send();
  bool? closed;
  unawaited(d.close().then((ok) => closed = ok));
  await w.until(() => closed == null ? 'the answer to the close' : null);
  expect(closed, isFalse, reason: 'the window stays');
  await w.quiet();
  expect(d.says('Not saved yet'), isTrue, reason: 'it says why');
  storeSql(d.dir, 'DROP TRIGGER fault');
}

final _asNew = Gesture<void>(
  'send as new',
  window: (d, _) => d.tap(find.text('Send as a new message')),
  headless: (d, _) => d.store.dispatch(SendAsNew(d.chat, nowMs: d.world.now)),
);
final _changeSent = Gesture<void>(
  'change what was sent',
  window: (d, _) => d.tap(find.text('Change that message')),
  headless: (d, _) => d.store.dispatch(ChangeSent(d.chat)),
);

/// The text of [sent] is changed and sent again, by a person who does not
/// know that it was sent.
Future<void> _otherText(World w, Device d, Deed sent) async {
  final text = w.newText();
  w.note('${d.name}: type "$text" instead and press Enter');
  await d.type(text);
  await d.send();
  await w.quiet();
  d.core.release();
  await w.quiet();
  expect(
    {'page': d.page(d.chat), 'box': d.box(), 'asked': d.says(_sentBefore)},
    {
      'page': [for (final l in d.held.page(d.chat, now: w.now)) d.painted(l)],
      'box': text,
      'asked': true,
    },
    reason: 'only the earlier text is posted, and the person is asked',
  );
  w.pass(const Duration(seconds: 1));
  final asNew = w.tc.draw(booleans());
  w.note('  and ${asNew ? 'send it as a new message' : 'change that message'}');
  await (asNew ? _asNew : _changeSent).press(d, null);
  if (asNew) {
    w.did(d, (text: text, to: (sent.what as Wrote).to));
  } else {
    await d.send();
    w.did(d, (changed: text), on: sent);
  }
  await w.quiet();
}

final _react = Gesture<(Deed, bool)>(
  'react',
  saves: true,
  when: _anyLine,
  window: (d, on) => switch (on) {
    (final line, true) => _menu(
      d,
      line,
      find.bySemanticsLabel('React $_emoji'),
    ),
    (final line, false) => d.tap(
      byId(ident('reaction', d.chat, d.row(line).id, _emoji)),
    ),
  },
  headless: (d, on) =>
      d.store.dispatch(ToggleReaction(d.chat, _id(d, on.$1), _emoji)),
  deed: (w, d, press) async {
    final line = w.pick(_lines(d));
    final on = !d.held.reacted(line, _emoji);
    w.note(
      '${d.name}: ${on ? '' : 'take back '}$_emoji on "${d.row(line).text}"',
    );
    // A second click on a reaction is a second deed.
    await w.save(
      d,
      () => press((line, on)),
      () => w.did(d, (emoji: _emoji, on: on), on: line),
      anew: () => press((line, on)),
    );
  },
);

final _change = Gesture<Deed>(
  'change',
  saves: true,
  leadsTo: const {'confirm over a newer text'},
  opens: true,
  when: _canEdit,
  window: (d, line) => _menu(d, line, find.text('Edit message')),
  headless: (d, line) =>
      d.store.dispatch(OpenPost(d.chat, _id(d, line), delete: false)),
  deed: (w, d, press) async {
    final line = _pickOwn(w, d);
    final old = d.held.text(line)!;
    final text = w.goesOn() ? w.newText() : old;
    w.note('${d.name}: change "$old" to "$text"');
    await press(line);
    if (text != old) await _typeChange.press(d, text);
    await _opened(w, d, Edit(line, text, old));
  },
);

final _delete = Gesture<Deed>(
  'delete',
  saves: true,
  opens: true,
  when: _canEdit,
  window: (d, line) => _menu(d, line, find.text('Delete message')),
  headless: (d, line) =>
      d.store.dispatch(OpenPost(d.chat, _id(d, line), delete: true)),
  deed: (w, d, press) async {
    final line = _pickOwn(w, d);
    final old = d.held.text(line)!;
    w.note('${d.name}: ask to delete "$old"');
    await press(line);
    await _opened(w, d, Edit(line, null, old));
  },
);

/// The button of the dialog that asks whether to delete. It says something else
/// while it waits for the answer, and can be pressed then too.
final _doDelete = Gesture<void>(
  'confirm the delete',
  window: (d, _) => d.tap(
    find.descendant(of: byId('dialog'), matching: find.byType(FilledButton)),
  ),
  headless: (d, _) => d.store.dispatch(const SavePost()),
);

/// It is confirmed at once, or other things happen while the dialog is open.
Future<void> _opened(World w, Device d, Edit edit) async {
  d.held.edit = edit;
  await (w.goesOn() ? _confirm(w, d) : w.quiet());
}

/// Enter in the dialog, or its button.
Future<void> _confirm(World w, Device d) async {
  final Edit(:line, :text, :seen) = d.held.dialog!;
  final now = d.held.text(line);
  final control = text != null && w.tc.draw(booleans());
  w.note('${d.name}: confirm it${control ? ' with Ctrl+Enter' : ''}');
  Future<void> press() =>
      text == null ? _doDelete.press(d, null) : d.send(control: control);
  if (now == null && text != null) {
    await press();
    await w.quiet();
    return expect(d.says('This message was deleted'), isTrue);
  }
  if (now != null && now != seen && now != text) {
    // The person must see what they are about to replace.
    await press();
    d.held.dialog!.seen = now;
    await w.quiet();
    return expect(d.says('edited in the meantime'), isTrue);
  }
  if (now == text) {
    // It is done already.
    await press();
    d.held.edit = null;
    return w.quiet();
  }
  await w.save(
    d,
    press,
    () {
      d.held.edit = null;
      w.did(d, text == null ? Took.back : (changed: text), on: line);
    },
    repeat: press,
    meanwhile: {
      if (text != null)
        'discard': () async {
          await _discard.press(d, null);
          expect(d.asks, isTrue, reason: 'its answer is still to come');
        },
    },
    other: text == null ? null : () => _otherChange(w, d, line),
  );
}

/// The dialog is open here while the other device of the person changes the
/// same line. That seldom meets by itself.
final _overNewer = Gesture.keys(
  'confirm over a newer text',
  inDialog: true,
  when: (w, d) {
    final there = w.across(d).held, edit = d.held.dialog!;
    return edit.text != null &&
        !w.two &&
        w.linked &&
        there.edit == null &&
        !there.damaged.contains(edit.line) &&
        there.text(edit.line) != null;
  },
  (w, d) async {
    final there = w.across(d), line = d.held.dialog!.line;
    final old = there.held.text(line)!, text = w.newText();
    if (there.chat != line.chat) await there.open(line.chat);
    await w.quiet();
    w.note('${there.name}: change "$old" to "$text" and press Enter');
    await _change.press(there, line);
    await _typeChange.press(there, text);
    await there.send();
    w.did(there, (changed: text), on: line);
    await w.quiet();
    await _confirm(w, d);
  },
);

/// Another text is typed after the answer to the first one was lost.
Future<void> _otherChange(World w, Device d, Deed line) async {
  final last = w.newText();
  w.note('${d.name}: change it to "$last" instead and press Enter');
  await _typeChange.press(d, last);
  await d.send();
  await w.tester.idle();
  d.core.release();
  d.held.edit = Edit(line, last, d.held.text(line)!);
  await w.quiet();
  // The person has not seen that the first change was saved.
  expect(d.says('edited in the meantime'), isTrue);
  w.pass(const Duration(seconds: 1));
  await d.send();
  d.held.edit = null;
  w.did(d, (changed: last), on: line);
  await w.quiet();
}

final _typeChange = Gesture<String>(
  'change the text',
  inDialog: true,
  when: (w, d) => d.held.dialog!.text != null,
  window: (d, text) => d.tester.enterText(_changeBox, text),
  headless: (d, text) => d.store.dispatch(PostTextChanged(text)),
  deed: (w, d, press) async {
    final text = d.held.dialog!.text = w.newText();
    w.note('${d.name}: change it to "$text"');
    await press(text);
    await w.quiet();
  },
);

bool _changed(Edit edit) => edit.text != null && edit.text != edit.seen;

final _discard = Gesture<void>(
  'discard',
  inDialog: true,
  when: (w, d) => _changed(d.held.dialog!),
  window: (d, _) async {
    // It is not there while the dialog waits for its answer.
    final button = find.text('Discard changes');
    if (button.evaluate().isNotEmpty) await d.tap(button);
  },
  headless: (d, _) => d.store.dispatch(const DiscardPost()),
  deed: (w, d, press) async {
    w.note('${d.name}: discard the changes');
    await press(null);
    d.held.edit = null;
    await w.quiet();
  },
);

final _beside = Gesture<void>(
  'click beside',
  inDialog: true,
  window: (d, _) async {
    await d.tester.tapAt(const Offset(5, 5));
    await d.tester.pumpAndSettle();
  },
  headless: (d, _) => d.store.dispatch(const Escape()),
  deed: (w, d, press) async {
    w.note('${d.name}: click beside the dialog');
    await press(null);
    // A changed text is not dropped by that.
    if (!_changed(d.held.dialog!)) d.held.edit = null;
    await w.quiet();
  },
);
