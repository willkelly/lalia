import 'dart:async';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart' show booleans, integers;
import 'package:lalia/core/protocol.dart' show Row, wellFormed;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';

import 'app.dart';
import 'note_gestures.dart' show noteBesideEdit;
import 'screen_devices.dart';
import 'screen_model.dart';
import 'screen_world.dart';
import 'spoiler_gestures.dart' show opensSpoiler;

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
  String? dialog(Device d) =>
      switch (d) {
        Windowed() => byId('delete-post').evaluate().isNotEmpty,
        Headless(:final store) => store.state.dialog is PostDialog,
      }
      ? 'delete'
      : null;

  @override
  String? asked(Held held) => held.deleting == null ? null : 'delete';

  @override
  bool says(Headless d, String words) =>
      words == _sentBefore && d.store.state.conv(d.chat).sentAs != null ||
      switch (d.store.state.dialog) {
        PostDialog(:final error?) => error.contains(words),
        _ => [
          d.store.state.conv(d.chat).editing?.error,
          d.store.state.conv(d.chat).commandError,
        ].nonNulls.any((e) => e.contains(words)),
      };

  @override
  List<String> get ends => [_gone, _newer, _already, ..._askedEnds];

  @override
  List<Gesture<Object?>> get gestures => [
    Gesture.keys(
      'write',
      (w, d) => _write(w, d, faults: true),
      when: _writes,
      leadsTo: {
        ...opensSpoiler,
        'change',
        'delete',
        'send as new',
        'change what was sent',
        'answer another line instead',
      },
      arrives: true,
      saves: true,
    ),
    _asNew,
    _changeSent,
    _elsewhere,
    Gesture.keys(
      'call back a command',
      _callBack,
      leadsTo: const {'an older command', 'a newer command'},
      when: writable,
    ),
    _older,
    _newerCommand,
    _reply,
    Gesture.keys('type', when: _writes, (w, d) async {
      await _typeOnly(w, d);
      await (w.tc.draw(booleans()) ? w.restart(d) : w.quiet());
    }),
    Gesture.keys('close refused', _closeRefused, when: writable),
    _nextDraft,
    _react,
    _change,
    _delete,
    _doDelete,
    Gesture.keys(
      'confirm',
      _confirm,
      inDialog: true,
      arrives: true,
      saves: true,
      when: _deleting,
    ),
    _underQuestion,
    _beside,
    Gesture.keys(
      'save the edit',
      _save,
      arrives: true,
      saves: true,
      when: _edits,
    ),
    _overOther,
    _emojiInEdit,
    Gesture.keys(
      'change the text',
      _typeChange,
      leadsTo: const {_afterOther, 'next draft'},
      when: _edits,
    ),
    _cancel,
    _tooLate,
    _underMenu,
  ];
}

/// Lines of messages that are neither deleted nor damaged.
List<Deed> textLines(Device d) => [
  if (!d.held.archived(d.chat))
    ...d.held.choices([
      for (final l in d.held.lines(d.chat))
        if (l.words.isNotEmpty && !d.held.damaged.contains(l.first)) l.first,
    ]),
];
bool _anyLine(World w, Device d) => textLines(d).isNotEmpty;

List<Deed> ownLines(Device d) => [
  for (final l in textLines(d))
    if (l.by == d.held.person) l,
];
bool _canEdit(World w, Device d) => ownLines(d).isNotEmpty;
bool _deleting(World w, Device d) => d.held.deleting != null;
bool _edits(World w, Device d) => d.held.edit != null;
bool _writes(World w, Device d) => !_edits(w, d);

/// Whether the box takes a new message, or a file for one.
bool writable(World w, Device d) => _writes(w, d) && !d.held.archived(d.chat);

/// Two devices of a person rather meet at one line than at two.
Deed _pickOwn(World w, Device d) {
  final own = ownLines(d);
  final theirs = w.across(d).held.edit?.line;
  return own.contains(theirs) && w.tc.draw(booleans()) ? theirs! : w.pick(own);
}

String sentId(Headless d, Deed line) => d.store.state.messageId(d.row(line))!;

/// What is chosen for the message box while a changed text stands in it is
/// refused. An unchanged one ends.
Future<bool> _leavesEdit(World w, Device d) async {
  if (d.held.edit?.changed ?? false) {
    await w.quiet();
    expect(d.says('Save or cancel this edit first.'), isTrue);
    return false;
  }
  d.held.endEdit(d.chat);
  return true;
}

Future<void> _replyInWindow(Windowed d, Deed line) =>
    menuChoice(d, line, find.textContaining('Reply in'));
void _replyWithout(Headless d, Deed line) =>
    d.store.dispatch(Reply(d.chat, sentId(d, line)));

final _reply = Gesture<Deed>(
  'reply',
  menu: AtMenu.also,
  saves: true,
  when: _anyLine,
  window: _replyInWindow,
  headless: _replyWithout,
  deed: (w, d, press) async {
    final line = w.pick(textLines(d));
    if (_edits(w, d)) w.note('${d.name}: reply to "${d.row(line).text}"');
    await press(line);
    if (await _leavesEdit(w, d)) await _write(w, d, to: line, faults: true);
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
  if (d.held.archived(d.chat)) {
    await d.send(control: control);
    return w.quiet();
  }
  late Deed sent;
  await w.save(
    d,
    () => d.send(control: control),
    () {
      d.held.sent(d.chat);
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
  refuse(d);
  await d.type(text);
  d.held.drafts[d.chat] = text;
  await d.send();
  bool? closed;
  unawaited(d.close().then((ok) => closed = ok));
  await w.until(() => closed == null ? 'the answer to the close' : null);
  expect(closed, isFalse, reason: 'the window stays');
  await w.quiet();
  expect(d.says('Not saved yet'), isTrue, reason: 'it says why');
  d.held.failed.add(d.chat);
  accept(d);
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

/// The same text is to answer another line than the one chosen before.
const _elsewhere = Gesture<Deed>(
  'answer another line instead',
  window: _replyInWindow,
  headless: _replyWithout,
);

final _older = Gesture<void>(
  'an older command',
  window: (d, _) => chord(d.tester, LogicalKeyboardKey.arrowUp),
  headless: (d, _) => d.store.dispatch(RecallCommand(d.chat, older: true)),
);
final _newerCommand = Gesture<void>(
  'a newer command',
  window: (d, _) => chord(d.tester, LogicalKeyboardKey.arrowDown),
  headless: (d, _) => d.store.dispatch(RecallCommand(d.chat, older: false)),
);

/// A command that was used before is called back into the box. That must not
/// cost what was being typed, whether the person returns to it or closes.
Future<void> _callBack(World w, Device d) async {
  const command = '/help msg';
  final text = 'text for later ${w.tc.draw(integers(min: 1, max: 9))}';
  w.note('${d.name}: use $command, type "$text" and call $command back');
  await d.type(command);
  await d.send();
  // It took the place of what stood in the box, also of a refused message.
  d.held.sent(d.chat);
  await d.leave();
  await d.type(text);
  d.held.drafts[d.chat] = text;
  await _older.press(d, null);
  expect(d.box(), command, reason: 'the arrow calls the command back');
  // What was typed is saved after a moment, and not the command.
  await w.quiet();
  if (w.tc.draw(booleans())) return w.restart(d);
  await _newerCommand.press(d, null);
  await w.quiet();
}

/// Something else is sent instead of [sent], another text or the same one as
/// an answer to another line, by a person who does not know that it was sent.
Future<void> _otherText(World w, Device d, Deed sent) async {
  var (:text, :to) = sent.what as Wrote;
  final others = [
    for (final line in textLines(d))
      if (line != sent && line != to) line,
  ];
  if (others.isNotEmpty && (w.wants(d, _elsewhere.name) || w.goesOn())) {
    final line = w.pick(others);
    to = line;
    w.note('${d.name}: answer "${d.held.text(line)}" instead and press Enter');
    await _elsewhere.press(d, line);
  } else {
    text = w.newText();
    w.note('${d.name}: type "$text" instead and press Enter');
    await d.type(text);
  }
  await d.send();
  await w.quiet();
  d.core.release();
  await w.quiet();
  expect(
    {'page': d.page(d.chat), 'box': d.box(), 'asked': d.says(_sentBefore)},
    {'page': d.readable(d.chat), 'box': text, 'asked': true},
    reason: 'only the earlier text is posted, and the person is asked',
  );
  w.pass(const Duration(seconds: 1));
  final asNew = w.tc.draw(booleans());
  w.note('  and ${asNew ? 'send it as a new message' : 'change that message'}');
  await (asNew ? _asNew : _changeSent).press(d, null);
  if (asNew) {
    w.did(d, (text: text, to: to));
  } else {
    await d.send();
    // An answer stays with its line: then there is nothing to change.
    if (text != d.held.text(sent)) w.did(d, (changed: text), on: sent);
  }
  await w.quiet();
}

final _react = Gesture<(Deed, bool)>(
  'react',
  menu: AtMenu.also,
  arrives: true,
  saves: true,
  when: _anyLine,
  // Under an open menu the reaction itself cannot be clicked.
  window: (d, on) => on.$2 || d.held.menu != null
      ? menuChoice(d, on.$1, find.bySemanticsLabel('React $_emoji'))
      : d.tap(byId(ident('reaction', d.chat, d.row(on.$1).id, _emoji))),
  headless: (d, on) =>
      d.store.dispatch(ToggleReaction(d.chat, sentId(d, on.$1), _emoji)),
  deed: (w, d, press) async {
    final line = w.pick(textLines(d));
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
  menu: AtMenu.also,
  saves: true,
  leadsTo: const {
    'save the edit',
    _afterOther,
    'change the text',
    'cancel the edit',
    'next draft',
    'emoji in the edit',
    noteBesideEdit,
  },
  when: _canEdit,
  window: (d, line) => menuChoice(d, line, find.text('Edit message')),
  headless: (d, line) => d.store.dispatch(EditPost(d.chat, sentId(d, line))),
  deed: (w, d, press) async {
    final line = _pickOwn(w, d);
    final old = d.held.text(line)!;
    w.note('${d.name}: edit "$old"');
    await press(line);
    if (d.held.edit?.line != line) {
      if (!await _leavesEdit(w, d)) return;
      d.held.editing[d.chat] = Edit(line, old, old);
    }
    if (w.goesOn()) await _typeChange(w, d);
    await (w.goesOn() ? _save(w, d) : w.quiet());
  },
);

final _delete = Gesture<Deed>(
  'delete',
  leadsTo: const {
    'confirm',
    'confirm the delete',
    'click beside',
    _askedAfterOther,
  },
  menu: AtMenu.also,
  saves: true,
  when: _canEdit,
  window: (d, line) => menuChoice(d, line, find.text('Delete for good')),
  headless: (d, line) =>
      d.store.dispatch(DeletePost(d.chat, sentId(d, line), forGood: true)),
  deed: (w, d, press) async {
    final line = _pickOwn(w, d);
    final old = d.held.text(line)!;
    w.note('${d.name}: ask to delete "$old"');
    await press(line);
    d.held.deleting = line;
    d.held.deletingSeen = d.held.text(line);
    await (w.goesOn() ? _confirm(w, d) : w.quiet());
  },
);

/// The button of the dialog that asks whether to delete. It says something else
/// while it waits for the answer, and can be pressed then too.
final _doDelete = Gesture<void>(
  'confirm the delete',
  window: (d, _) => d.tap(
    find.descendant(of: byId('dialog'), matching: find.byType(FilledButton)),
  ),
  headless: (d, _) {
    if (d.store.state.dialog case final PostDialog question) {
      d.store.dispatch(ConfirmDelete(question));
    }
  },
);

const _edit = 'edit';
const _wasDeleted = 'This message was deleted.';
const _gone = '$_edit: the line is gone';
const _newer = '$_edit: a newer text is there';
const _already = '$_edit: it says so already';

/// The button of the dialog. Enter presses it as well.
Future<void> _confirm(World w, Device d) async {
  final line = d.held.deleting!;
  w.note('${d.name}: confirm it');
  Future<void> press() => _doDelete.press(d, null);
  final now = d.held.text(line);
  if (now == null) {
    // It is done already.
    w.ended(d, _askedGone);
    await press();
    d.held.deleting = null;
    return w.quiet();
  }
  if (d.held.archived(line.chat)) {
    await press();
    await w.quiet();
    return expect(d.says('no longer possible'), isTrue, reason: 'it says why');
  }
  if (now != d.held.deletingSeen) {
    // The person must see what they are about to delete.
    w.ended(d, _askedNewer);
    await press();
    d.held.deletingSeen = now;
    await w.quiet();
    return _seesNewer(d, now);
  }
  if (d.held.edit?.line == line) d.held.endEdit(d.chat);
  await w.save(d, press, () {
    d.held.deleting = null;
    w.did(d, Took.back, on: line);
  }, repeat: press);
}

/// Before the person replaces or deletes it, the [text] that another device
/// gave the message stands beside the button, not only somewhere in the chat.
void _seesNewer(Device d, String text) {
  final asked = switch (d) {
    Windowed(:final tester) =>
      tester
          .widgetList<Text>(
            find.descendant(
              of: byId(
                d.held.deleting == null
                    ? ident('edit-error', d.chat)
                    : 'dialog',
              ),
              matching: find.byType(Text),
            ),
          )
          .map((t) => t.data)
          .join('\n'),
    Headless(:final store) => switch (store.state.dialog) {
      PostDialog(:final error, :final text) => '$text\n$error',
      _ => store.state.conv(d.chat).editing?.error ?? '',
    },
  };
  expect(asked, contains('edited in the meantime'));
  expect(asked, contains(wellFormed(text)));
}

/// Enter in the message box while it shows an edit.
Future<void> _save(World w, Device d) async {
  final edit = d.held.edit!;
  final Edit(:line, :text, :seen) = edit;
  final now = d.held.text(line);
  final control = w.tc.draw(booleans());
  w.note('${d.name}: save the edit${control ? ' with Ctrl+Enter' : ''}');
  Future<void> press() => d.send(control: control);
  if (d.held.archived(line.chat)) {
    // The text stays in the box until the channel is back.
    await press();
    return w.quiet();
  }
  if (text == seen || text == now) {
    // There is nothing to save.
    if (text != seen) w.ended(d, _already);
    await press();
    d.held.editing.remove(d.chat);
    return w.quiet();
  }
  if (now != seen) {
    // The person must see what they are about to replace.
    w.ended(d, _newer);
    await press();
    edit.seen = now!;
    await w.quiet();
    return _seesNewer(d, now);
  }
  await w.save(
    d,
    press,
    () {
      d.held.editing.remove(d.chat);
      w.did(d, (changed: text), on: line);
    },
    edits: true,
    meanwhile: {
      'cancel': () async {
        await _cancel.press(d, null);
        await w.tester.idle();
        expect(d.box(), text, reason: 'its answer is still to come');
      },
    },
    other: () => _otherChange(w, d, line),
  );
}

/// On [there] the author changes [line] to [text], or deletes it.
Future<void> changeAt(Device there, Deed line, String old, String? text) async {
  final w = there.world;
  if (there.chat != line.chat) await there.open(line.chat);
  await w.quiet();
  w.note(
    '${there.name}: '
    '${text == null ? 'delete "$old"' : 'change "$old" to "$text"'}',
  );
  await (text == null ? _delete : _change).press(there, line);
  if (text == null) {
    await _doDelete.press(there, null);
  } else {
    await there.type(text);
    await there.send();
  }
  w.did(there, text == null ? Took.back : (changed: text), on: line);
}

/// Whether the author can change [line] now on [there], with nothing else open.
bool canChangeAt(World w, Device there, Deed line) =>
    w.linked &&
    !there.held.busy &&
    !there.held.editing.containsKey(line.chat) &&
    there.held.menu == null &&
    line.by == there.held.person &&
    !there.held.archived(line.chat) &&
    !there.held.damaged.contains(line) &&
    there.held.text(line) != null;

const _afterOther = 'save after the other device';

/// A changed text stands in the box while the other device of the person
/// changes the same line, perhaps to the same words, or deletes it. That
/// seldom meets by itself.
final _overOther = Gesture.keys(
  _afterOther,
  samePerson: true,
  leadsTo: const {_gone, _newer, _already},
  when: (w, d) {
    final edit = d.held.edit;
    return edit != null &&
        edit.changed &&
        canChangeAt(w, w.across(d), edit.line);
  },
  (w, d) async {
    final there = w.across(d);
    final Edit(:line, :text) = d.held.edit!;
    final old = there.held.text(line)!;
    final ends = [_gone, _newer, if (old != text) _already];
    final end = w.pickWanted(d, ends, (end) => end);
    await changeAt(there, line, old, switch (end) {
      _gone => null,
      _already => text,
      _ => w.newText(),
    });
    await w.quiet();
    if (end != _gone) return _save(w, d);
    // The words are kept.
    w.ended(d, _gone);
    expect(d.held.aside[line.chat], contains((text: text, failed: false)));
    expect(
      d.says('$_wasDeleted Your text is with the unsent drafts.'),
      isTrue,
      reason: 'the line is gone, and it says so',
    );
  },
);

const _askedAfterOther = 'confirm after the other device';
const _askedGone = 'confirm: the line is gone';
const _askedNewer = 'confirm: a newer text is there';
const _askedEnds = [_askedGone, _askedNewer];

/// The same while a question is open whether to delete the line.
final _underQuestion = Gesture.keys(
  _askedAfterOther,
  samePerson: true,
  inDialog: true,
  leadsTo: {..._askedEnds},
  when: (w, d) => switch (d.held.deleting) {
    final line? => canChangeAt(w, w.across(d), line),
    null => false,
  },
  (w, d) async {
    final there = w.across(d), line = d.held.deleting!;
    final end = w.pickWanted(d, _askedEnds, (end) => end);
    await changeAt(
      there,
      line,
      there.held.text(line)!,
      end == _askedGone ? null : w.newText(),
    );
    await w.quiet();
    await _confirm(w, d);
  },
);

/// The button for emoji puts one at the cursor. Only words that the person
/// selected make room for it; opening an edit selects none.
final _emojiInEdit = Gesture.keys(
  'emoji in the edit',
  leadsTo: const {_afterOther},
  when: (w, d) =>
      _edits(w, d) &&
      (d is! Windowed || byId(ident('emoji', d.chat)).evaluate().isNotEmpty),
  (w, d) async {
    final edit = d.held.edit!, all = w.tc.draw(booleans());
    w.note('${d.name}: ${all ? 'select all, ' : ''}put $_emoji into the edit');
    edit.text = all ? _emoji : '${edit.text}$_emoji';
    if (d is Windowed) {
      if (all) {
        await chord(w.tester, LogicalKeyboardKey.keyA, control: true);
        await w.tester.pumpAndSettle();
      }
      await d.tap(byId(ident('emoji', d.chat)));
      await d.tap(find.bySemanticsLabel('Insert $_emoji'));
    } else {
      await d.type(edit.text);
    }
    await w.quiet();
  },
);

/// Another text is typed after the answer to the first one was lost.
Future<void> _otherChange(World w, Device d, Deed line) async {
  final last = w.newText();
  w.note('${d.name}: change it to "$last" instead and press Enter');
  await d.type(last);
  await d.send();
  await w.tester.idle();
  d.core.release();
  d.held.editing[d.chat] = Edit(line, last, d.held.text(line)!);
  await w.quiet();
  // The person has not seen that the first change was saved.
  _seesNewer(d, d.held.text(line)!);
  w.pass(const Duration(seconds: 1));
  await d.send();
  d.held.editing.remove(d.chat);
  w.did(d, (changed: last), on: line);
  await w.quiet();
}

Future<void> _typeChange(World w, Device d) async {
  final text = d.held.edit!.text = w.newText();
  w.note('${d.name}: change it to "$text"');
  await d.type(text);
  await w.quiet();
}

/// Escape, or the button beside "Editing a message".
final _cancel = Gesture<void>(
  'cancel the edit',
  leadsTo: const {'next draft'},
  when: _edits,
  window: (d, _) async {
    if (!d.world.tc.draw(booleans())) {
      return d.world.escape(d);
    }
    // It cannot be pressed while the answer is still to come.
    await d.tester.tap(byHint('Cancel editing'), warnIfMissed: false);
    await d.tester.pumpAndSettle();
  },
  headless: (d, _) => d.store.dispatch(
    d.world.tc.draw(booleans()) ? const Escape() : CancelEdit(d.chat),
  ),
  deed: (w, d, press) async {
    w.note('${d.name}: cancel the edit');
    await press(null);
    d.held.endEdit(d.chat);
    await w.quiet();
  },
);

const tooLate = 'choose for a deleted line';

/// The author can delete the line of the open menu on the other device.
bool _canGo(World w, Device d) {
  final line = d.held.menu!.of;
  return line is Deed &&
      !d.held.archived(line.chat) &&
      canChangeAt(w, w.across(d), line);
}

/// Something that the open menu of a line still offers in the moment when the
/// line is deleted: the app knows it, and the next frame closes the menu.
final _tooLate = Gesture<String>(
  tooLate,
  menu: AtMenu.only,
  when: _canGo,
  window: (d, choice) => menuChoice(
    d,
    d.held.menu!.of,
    choice == _emoji
        ? find.bySemanticsLabel('React $_emoji')
        : find.textContaining(choice),
  ),
  deed: (w, d, press) async {
    final line = d.held.menu!.of as Deed;
    final id = d.row(line).eventId;
    // An edit of this line ends as well, and the next frame says why.
    final edited = d.held.editing[line.chat]?.line == line;
    await changeAt(w.across(d), line, d.held.text(line)!, null);
    // Nothing is drawn while this waits.
    await w.until(
      () => !d.store.state.core.rows.any((r) => r.eventId == id)
          ? null
          : 'the deletion on the screen of ${d.name}',
    );
    final choice = w.pick([
      'Reply in',
      _emoji,
      if (line.by == d.held.person) ...[
        'Edit message',
        'Delete for good',
        if (d.held.menu!.closed case final closed?)
          closed ? 'Reopen poll' : 'Close poll',
      ],
    ]);
    final before = d.says(_wasDeleted);
    w.note('${d.name}: choose "$choice" for the deleted line');
    await press(choice);
    await w.quiet();
    // To delete what is gone is done already.
    expect(
      d.says(_wasDeleted),
      before || edited || choice != 'Delete for good',
      reason: '"$choice" for a deleted line',
    );
  },
);

const underMenu = 'delete the line of a menu';

/// The menu closes with its line. The comparison sees that it is gone.
final _underMenu = Gesture<void>(
  underMenu,
  menu: AtMenu.only,
  when: _canGo,
  window: (_, _) async {},
  deed: (w, d, _) async {
    final line = d.held.menu!.of as Deed;
    await changeAt(w.across(d), line, d.held.text(line)!, null);
    await w.quiet();
  },
);

final _nextDraft = Gesture<void>(
  'next draft',
  when: (w, d) => _writes(w, d) && (d.held.aside[d.chat]?.isNotEmpty ?? false),
  window: (d, _) => d.tap(byId(ident('next-draft', d.chat))),
  headless: (d, _) => d.store.dispatch(NextDraft(d.chat)),
  deed: (w, d, press) async {
    w.note('${d.name}: take the next draft');
    await press(null);
    d.held.nextDraft();
    await w.quiet();
  },
);

final _beside = Gesture<void>(
  'click beside',
  inDialog: true,
  when: _deleting,
  window: (d, _) => d.leave(),
  headless: (d, _) => d.leave(),
  deed: (w, d, press) async {
    w.note('${d.name}: click beside the dialog');
    await press(null);
    d.held.deleting = null;
    await w.quiet();
  },
);
