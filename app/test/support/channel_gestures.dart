import 'dart:async';

import 'package:flutter/gestures.dart' show kDoubleTapMinTime;
import 'package:flutter/material.dart' hide Row, Title;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart' show booleans, integers, sampled;
import 'package:lalia/core/frb_core.dart' show offline;
import 'package:lalia/core/protocol.dart' show AlertLevel, Row, generalChannel;
import 'package:lalia/ui/model.dart'
    show ChannelRenamed, Escape, SaveTitle, StopChannel;
import 'package:lalia/ui/sidebar.dart'
    show alertLevelNames, alertOptions, alertUseDefault, channelOptions;

import 'app.dart';
import 'note_gestures.dart' show typeInArchived;
import 'app_service.dart' show ServiceFault;
import 'screen_devices.dart';
import 'screen_model.dart';
import 'screen_world.dart';

/// All that people do with channels. Everybody renames them. Only the founder
/// makes and archives them, and does it at the window here.
class ChannelGestures extends ScreenFeature {
  const ChannelGestures();

  /// Half of the histories have a channel from the start.
  @override
  Future<void> opened(World w) async {
    expect(w.other.store.state.canCreateChannel, !w.two);
    if (w.tc.draw(booleans())) await makeChannel(w, 'tea');
  }

  /// A channel has no line in a chat.
  @override
  List<String>? words(Device d, Row row) => null;

  @override
  String? dialog(Device d) {
    if (d is! Windowed) return null;
    final box = _inDialog(TextField);
    return box.evaluate().isEmpty
        ? _choice(d)
        : d.tester.widget<TextField>(box).controller!.text;
  }

  @override
  String? asked(Held held) => held.ask?.text ?? held.ask?.button;

  @override
  Map<String, Object?> shown(Device d) => {
    'title': d.title(),
    // Nothing to say is no line at all.
    'empty line': find
        .descendant(of: byId('title-words'), matching: find.text(''))
        .evaluate()
        .isNotEmpty,
  };
  @override
  Map<String, Object?> expected(Device d) => {
    'title': d.held.title?.text,
    'empty line': false,
  };

  @override
  bool says(Headless d, String words) =>
      d.store.state.title?.error?.contains(words) ?? false;

  @override
  List<String> get ends => const [_offline, _stopped, _old];

  @override
  List<Gesture<Object?>> get gestures => [
    _stop,
    _choose,
    _create,
    _archive,
    _nameBox,
    _do,
    _beside,
    _rename,
    _titleBox,
    _oldName,
    _save,
    _leave,
    _renamedThere,
  ];
}

typedef _Choice = ({String? chat, String choice});

Finder _inDialog(Type type) =>
    find.descendant(of: byId('dialog'), matching: find.byType(type));

/// What the button says that does it.
String? _choice(Windowed d) {
  final words = find.descendant(
    of: _inDialog(FilledButton),
    matching: find.byType(Text),
  );
  return words.evaluate().isEmpty
      ? null
      : d.tester.widget<Text>(words.first).data;
}

Iterable<String> _own(Device d) => d.held.choices(d.held.channels);
bool _hasOwn(World w, Device d) => _own(d).isNotEmpty;

/// Private chats have fewer choices.
Iterable<String> _public(Device d) =>
    d.held.choices([generalChannel.id, ...d.held.channels]);
bool _hasPublic(World w, Device d) => _public(d).isNotEmpty;
bool _asks(World w, Device d) => d.held.ask != null;
bool _named(World w, Device d) => d.held.ask?.text != null;

/// The button for a new channel, or a line in the menu of a chat.
Future<void> _press(Windowed d, _Choice on) async {
  if (on.chat == null) return d.tap(byId('new-channel'));
  await menuChoice(d, on.chat!, find.text(on.choice));
}

const _button = Gesture<_Choice>('open the channel dialog', window: _press);

final _create = Gesture<_Choice>(
  'create a channel',
  leadsTo: const {
    'type a name',
    'confirm the channel',
    'click beside the channel',
    'archive or restore',
    'rename a channel',
    typeInArchived,
  },
  saves: true,
  window: _press,
  deed: (w, d, press) => _ask(w, d, press, null, 'Create channel'),
);

final _archive = Gesture<_Choice>(
  'archive or restore',
  leadsTo: const {'confirm the channel', 'click beside the channel'},
  saves: true,
  menu: AtMenu.also,
  when: _hasOwn,
  window: _press,
  deed: (w, d, press) {
    final chat = w.pick([..._own(d)]);
    final choice = d.held.archived(chat) ? 'Restore' : 'Archive';
    return _ask(w, d, press, chat, '$choice channel');
  },
);

/// It is made at once, with nothing between.
Future<void> makeChannel(World w, String name) async {
  w.pass(const Duration(minutes: 1));
  w.note('window: make the channel $name');
  final d = w.window;
  await _button.press(d, (chat: null, choice: 'Create channel'));
  await _nameBox.press(d, name);
  await _do.press(d, false);
  _asked(w, d, Ask('Create', null, name));
  await w.quiet();
}

/// The channels where one can write, and which [d] can archive now.
List<String> live(Device d) => [
  if (!d.held.busy && d.held.menu == null)
    for (final chat in _own(d))
      if (!d.held.archived(chat)) chat,
];

/// It is archived at once, with nothing between.
Future<void> archive(World w, Windowed d, String chat) async {
  w.note('${d.name}: archive $chat');
  await _archive.press(d, (chat: chat, choice: 'Archive channel'));
  final ask = d.held.ask = Ask('Archive', chat, null);
  await _do.press(d, false);
  _asked(w, d, ask);
  await w.quiet();
}

/// The dialog opens. It is done at once, or other things happen meanwhile.
Future<void> _ask(
  World w,
  Device d,
  Future<void> Function(_Choice) press,
  String? chat,
  String choice,
) async {
  w.note('${d.name}: $choice${chat == null ? '' : ' $chat'}');
  await press((chat: chat, choice: choice));
  final ask = d.held.ask = Ask(choice.split(' ').first, chat, switch (choice) {
    'Create channel' => d.held.newName,
    _ => null,
  });
  if (ask.text != null && w.goesOn()) await _type(w, d);
  await (w.goesOn() ? _confirm(w, d) : w.quiet());
}

final _nameBox = Gesture<String>(
  'type a name',
  inDialog: true,
  when: _named,
  window: (d, name) => d.tester.enterText(_inDialog(TextField), name),
  deed: (w, d, _) async {
    await _type(w, d);
    await w.quiet();
  },
);

Future<void> _type(World w, Device d) => _typeName(w, d, _drawName(w, d));

/// Two channels of one name are only wanted for what follows from them.
String _drawName(World w, Device d) =>
    w.wants(d, _oldName.name) && w.tc.draw(booleans())
    ? d.held.name(w.pick([..._public(d)]))
    : w.tc.draw(_names);

Future<void> _typeName(World w, Device d, String name) async {
  w.note('  and type the name "$name"');
  await _nameBox.press(d, name);
  final ask = d.held.ask!..text = name;
  if (ask.chat == null) d.held.newName = name;
  await _saysTaken(d, name, null);
}

/// Its button, or Enter in a field of one line: the system makes that of the
/// key.
final _do = Gesture<bool>(
  'confirm the channel',
  leadsTo: const {_offline, _stopped},
  saves: true,
  inDialog: true,
  when: _asks,
  window: (d, enter) async {
    if (!enter) return d.tap(_inDialog(FilledButton));
    await d.tester.testTextInput.receiveAction(TextInputAction.done);
    await d.tester.pumpAndSettle();
  },
  deed: (w, d, _) async {
    if (_bad.containsKey(d.held.ask!.text) && w.goesOn()) await _type(w, d);
    await _confirm(w, d);
  },
);

final _beside = Gesture<void>(
  'click beside the channel',
  inDialog: true,
  when: _asks,
  window: (d, _) => d.leave(),
  deed: (w, d, press) async {
    w.note('${d.name}: click beside the dialog');
    await press(null);
    d.held.ask = null;
    await w.quiet();
  },
);

Future<void> _confirm(World w, Device d) async {
  final held = d.held, ask = held.ask!;
  final enter = ask.text != null && w.tc.draw(booleans());
  w.note('${d.name}: ${enter ? 'press Enter' : ask.button}');
  Future<void> press() => _do.press(d, enter);
  if (_bad.containsKey(ask.text)) return _refusedName(w, d, press, ask.text!);
  await _unanswered(w, d, press);
  final before = (held.chat, [...held.panes], {...held.opened});
  // Only an open dialog brings its new channel to the screen.
  void unseen() {
    held.chat = before.$1;
    held.panes
      ..clear()
      ..addAll(before.$2);
    // The chat was there all the time, so its spoilers stay open.
    held.opened.addAll(before.$3);
  }

  await w.save(
    d,
    press,
    () => _asked(w, d, ask),
    repeat: press,
    closed: unseen,
    refusal: _unsure,
    meanwhile: {
      'beside': () async {
        await _beside.press(d, null);
        unseen();
      },
    },
    other: ask.text == null
        ? null
        : () {
            unseen();
            return _otherName(w, d, ask);
          },
  );
}

/// It is done: the channel is made, has its name, or is archived.
void _asked(World w, Device d, Ask ask) {
  d.held
    ..ask = null
    ..renew(w.across(d).held);
  if (ask.chat == null) d.held.newName = '';
  final chat = ask.chat ?? newChannel;
  w.did(d, switch (ask.text) {
    null => (archived: ask.button == 'Archive'),
    final text => (name: text.trim()),
  }, chat: chat);
  if (ask.chat == null) d.held.open(chat);
}

/// Another name is typed after the answer to the first one was lost.
Future<void> _otherName(World w, Device d, Ask ask) async {
  final first = ask.text!.trim();
  final last = first == 'books' ? 'films' : 'books';
  final next = d.held.ask = Ask(ask.button, ask.chat, last);
  await _typeName(w, d, last);
  await _do.press(d, false);
  await w.tester.idle();
  d.core.release();
  await w.quiet();
  // The person has not seen that the first name was saved.
  // Without the marks it would be found in the list of chats.
  expect(d.says('“$first”'), isTrue, reason: 'the first name is said');
  w.pass(const Duration(seconds: 1));
  w.note('  and do it');
  await _do.press(d, false);
  _asked(w, d, next);
  await w.quiet();
}

const _offline = 'a channel without the internet';
const _stopped = 'a channel, and stop waiting';
const _old = 'a new name for an old one';

const _stop = Gesture<void>(
  'stop waiting',
  window: _tapStop,
  headless: _doStop,
);
Future<void> _tapStop(Windowed d, void _) => d.tap(find.text('Stop'));
void _doStop(Headless d, void _) => d.store.dispatch(const StopChannel());

/// It can fail first, because the service is not reached or says nothing until
/// the person stops it. The person is told, and what was typed stays.
Future<void> _unanswered(
  World w,
  Device d,
  Future<void> Function() press,
) async {
  final how = w.pickWanted(d, const ['', _offline, _stopped], (name) => name);
  if (how.isEmpty) return;
  w.note('  and ${how == _offline ? 'there is no internet' : 'stop waiting'}');
  d.service.fault = how == _offline ? ServiceFault.before : ServiceFault.silent;
  d.core.real.run(() {
    d.service.waits = Completer()..future.whenComplete(w.news.tell);
  });
  await press();
  await w.quiet();
  if (how == _stopped) {
    expect(d.service.waiting, isTrue, reason: 'nobody has answered');
    await _stop.press(d, null);
    await w.quiet();
  }
  expect(
    d.says(how == _offline ? 'synthetic: offline.' : 'Stopped.'),
    isTrue,
    reason: 'why it did not work',
  );
  expect(
    d.says(how == _offline ? offline : _unsure),
    isTrue,
    reason: 'whether it can have been done',
  );
  expect(d.asks, isTrue, reason: 'what was typed stays');
  d.held.title?.tried = true;
  w.ended(d, how);
  w.pass(const Duration(seconds: 1));
}

PopupMenuItem<void> _option(Headless d, String chat, String label) =>
    channelOptions(d.store, chat).firstWhere(
      (o) => switch (o.child) {
        Text(:final data) => data == label,
        _ => false,
      },
    );

const _unsure = 'Lalia could not tell whether this worked. Try again.';

/// Two channels may have one name, and it is taken as it is typed.
final _names = sampled([
  ...['tea', ' soup ', '#1 fans', 'General', '@native-🙂', 'é' * 100],
  ..._bad.keys,
]);

/// What a name is refused with.
final _bad = {
  '': 'Enter a channel name.',
  'é' * 201: 'Use one line of up to 400 bytes for the name of the channel.',
};

/// The service refuses a name that is too long. A device that is out of date
/// has got the newest channels before that. An empty name is not even sent.
Future<void> _refusedName(
  World w,
  Device d,
  Future<void> Function() press,
  String name,
) async {
  await press();
  if (name.isNotEmpty) d.held.renew(w.across(d).held);
  await w.quiet();
  expect(d.says(_bad[name]!), isTrue, reason: 'why the name is refused');
}

/// By the menu of the channel, or by a double click on its title.
final _rename = Gesture<({String chat, bool menu})>(
  'rename a channel',
  leadsTo: const {
    'type a new name',
    'save the new name',
    'leave the new name',
    'the other device renames it',
    'type the old name, which another channel has',
  },
  saves: true,
  menu: AtMenu.also,
  when: _hasPublic,
  headless: (d, on) => _option(d, on.chat, 'Rename channel').onTap!(),
  window: (d, on) async {
    if (on.menu) return _press(d, (chat: on.chat, choice: 'Rename channel'));
    // The painted name can be shortened, its label is not.
    final name = d.store.state.labelName(on.chat);
    final title = find.descendant(
      of: pane(on.chat),
      matching: find.byWidgetPredicate(
        (w) => w is Text && (w.semanticsLabel ?? '').startsWith('$name, '),
      ),
    );
    await d.tester.tap(title);
    await d.tester.pump(kDoubleTapMinTime);
    await d.tap(title);
  },
  deed: (w, d, press) async {
    final all = [..._public(d)];
    List<String> outOfDate() => [
      for (final chat in all)
        if (_nameNow(w, d, chat) != d.held.name(chat)) chat,
    ];
    var old = w.wants(d, _old) ? outOfDate() : const <String>[];
    if (old.isEmpty && w.wants(d, _old) && !w.linked) {
      final there = w.across(d);
      final can = [
        for (final chat in all)
          if (_canRename(w, there, chat)) chat,
      ];
      if (can.isNotEmpty) await _renameAt(w, there, w.pick(can));
      old = outOfDate();
    }
    // By itself it seldom happens that two have one name and that then the
    // answer to a new one is lost.
    final aims =
        old.isEmpty &&
        w.wants(d, _oldName.name) &&
        d.held.menu == null &&
        w.tc.draw(integers(min: 0, max: 3)) != 0;
    if (aims && _twins(w, d).isEmpty) await _createTwin(w, d);
    final better = aims ? _twins(w, d) : old;
    final chat = w.pick(better.isEmpty ? all : better);
    final menu = d.held.menu != null || chat != d.chat || w.tc.draw(booleans());
    w.note('${d.name}: rename $chat by ${menu ? 'its menu' : 'its title'}');
    await press((chat: chat, menu: menu));
    if (chat != d.chat) d.held.open(chat);
    final title = d.held.title = Title(chat, d.held.name(chat));
    if (aims) {
      await _typeTitle(w, d, title.seen == 'books' ? 'films' : 'books');
      return _saveTitle(w, d, met: Fault.lost);
    }
    if (old.isNotEmpty || w.goesOn()) await _retitle(w, d);
    await (old.isNotEmpty || w.goesOn() ? _saveTitle(w, d) : w.quiet());
  },
);

/// Whether [there] can rename [chat] now, with nothing else open.
bool _canRename(World w, Device there, String chat) =>
    !there.held.busy &&
    there.held.menu == null &&
    there.chats.contains(chat) &&
    _nameNow(w, there, chat) == there.held.name(chat);

Future<void> _renameAt(World w, Device there, String chat) async {
  final seen = there.held.name(chat);
  w.note('${there.name}: rename $chat');
  await _rename.press(there, (chat: chat, menu: true));
  if (chat != there.chat) there.held.open(chat);
  final title = there.held.title = Title(chat, seen);
  await _typeTitle(w, there, seen == 'books' ? 'films' : 'books');
  await _save.press(there, false);
  _renamed(w, there, title);
  await w.quiet();
}

/// The other device renames the channel while its title is open here. Who has
/// typed nothing yet just finds the new name in the field.
final _renamedThere = Gesture.keys(
  'the other device renames it',
  inDialog: true,
  when: (w, d) =>
      _titled(w, d) &&
      w.linked &&
      _canRename(w, w.across(d), d.held.title!.chat),
  (w, d) async {
    final title = d.held.title!;
    if (title.text != title.seen && w.tc.draw(booleans())) {
      await _typeTitle(w, d, title.seen);
      await w.quiet();
    }
    final typed = title.text != title.seen || title.tried;
    await _renameAt(w, w.across(d), title.chat);
    if (typed && d.held.title != null) {
      expect(d.says('“${title.seen}”'), isTrue, reason: 'the news is said');
    }
  },
);

/// What the service calls [chat], also if [d] has not heard of it yet.
String _nameNow(World w, Device d, String chat) =>
    (Held(d.held.person)
          ..renew(d.held)
          ..renew(w.across(d).held))
        .name(chat);

/// The channels whose name another one has too, and which [d] knows.
List<String> _twins(World w, Device d) => [
  for (final c in _public(d))
    if (_nameNow(w, d, c) == d.held.name(c) &&
        _isTaken(d, d.held.name(c), except: c))
      c,
];

Future<void> _createTwin(World w, Device d) async {
  w.note('${d.name}: create a channel with a name that there is');
  await _create.press(d, (chat: null, choice: 'Create channel'));
  final ask = d.held.ask = Ask('Create', null, d.held.newName);
  await _typeName(w, d, _nameNow(w, d, generalChannel.id));
  await _do.press(d, false);
  _asked(w, d, ask);
  await w.quiet();
}

bool _titled(World w, Device d) => d.held.title != null;

final _titleBox = Gesture<String>(
  'type a new name',
  inDialog: true,
  when: _titled,
  window: (d, name) {
    expect(d.title(), isNotNull, reason: 'the title can be typed');
    return d.tester.enterText(d.titleField, name);
  },
  headless: (d, name) => d.store.dispatch(ChannelRenamed(name)),
  deed: (w, d, _) async {
    await _retitle(w, d);
    await w.quiet();
  },
);

/// After an attempt without an answer the old name is typed again, and it is
/// also the name of another channel.
final _oldName = Gesture<String>(
  'type the old name, which another channel has',
  window: _titleBox.window,
);

Future<void> _retitle(World w, Device d) {
  // Spaces around a name do not make it another one.
  final same = ' ${d.held.title!.seen} ';
  return _typeTitle(
    w,
    d,
    w.tc.draw(integers(min: 0, max: 3)) == 0 ? same : _drawName(w, d),
  );
}

Future<void> _typeTitle(
  World w,
  Device d,
  String name, {
  Gesture<String>? by,
}) async {
  w.note('  and type the new name "$name"');
  await (by ?? _titleBox).press(d, name);
  final title = d.held.title!;
  // The same text again changes nothing: what went wrong before still stands
  // in the place of the words about the name.
  if (name == title.text) return;
  title.text = name;
  await _saysTaken(d, name, title.chat);
}

/// Two channels may have one name, but the person is told. While the answers
/// are held back the app has not heard of a new channel and its name.
Future<void> _saysTaken(Device d, String name, String? of) async {
  if (d is! Windowed || of == null && d.core.holds) return;
  await d.tester.pump();
  final title = of == null ? null : d.held.title!;
  final own = title != null && !title.tried && name.trim() == title.seen;
  expect(
    d.says('A channel already has this name.'),
    !own && _isTaken(d, name, except: of),
    reason: 'whether the name is taken',
  );
}

bool _isTaken(Device d, String name, {String? except}) => {
  generalChannel.id,
  ...d.held.channels,
}.difference({except}).any((c) => d.held.name(c) == name.trim());

final _save = Gesture<bool>(
  'save the new name',
  leadsTo: const {_offline, _stopped, _old},
  saves: true,
  headless: (d, _) => d.store.dispatch(const SaveTitle()),
  inDialog: true,
  when: _titled,
  window: (d, enter) async {
    if (!enter) return d.tap(find.byTooltip('Save name'));
    await d.tester.testTextInput.receiveAction(TextInputAction.done);
    await d.tester.pumpAndSettle();
  },
  deed: (w, d, _) async {
    final title = d.held.title!;
    final same = {..._bad.keys, title.seen}.contains(title.text.trim());
    if (same && w.goesOn()) await _retitle(w, d);
    await _saveTitle(w, d);
  },
);

final _leave = Gesture<bool>(
  'leave the new name',
  inDialog: true,
  when: _titled,
  window: (d, key) =>
      key ? d.world.escape(d) : d.tap(find.byTooltip('Keep the old name')),
  headless: (d, _) => d.store.dispatch(const Escape()),
  deed: (w, d, press) async {
    final key = w.tc.draw(booleans());
    w.note('${d.name}: ${key ? 'press Escape' : 'keep the old name'}');
    await press(key);
    d.held.title = null;
    await w.quiet();
  },
);

Future<void> _saveTitle(World w, Device d, {Fault? met}) async {
  final title = d.held.title!;
  final enter = w.tc.draw(booleans());
  w.note('${d.name}: ${enter ? 'press Enter' : 'save the name'}');
  Future<void> press() => _save.press(d, enter);
  if (title.text.trim() == title.seen) {
    int renames() => d.core.commands.where((c) => c == 'rename_channel').length;
    final before = renames();
    await press();
    d.held.title = null;
    await w.quiet();
    return expect(renames(), before, reason: 'the name is the same');
  }
  if (_bad.containsKey(title.text)) {
    return _refusedName(w, d, press, title.text);
  }
  await _unanswered(w, d, press);
  final now = _nameNow(w, d, title.chat);
  if (now != title.seen && now != title.text.trim()) {
    await press();
    d.held.renew(w.across(d).held);
    await w.quiet();
    w.ended(d, _old);
    return expect(d.says('“$now”'), isTrue, reason: 'the new name is said');
  }
  // The service has the first name and the person does not know that. So the
  // other one is not saved before they have seen the first.
  Future<void> another(String name) async {
    final first = title.text.trim();
    final next = d.held.title = Title(title.chat, title.seen)
      ..text = first
      ..tried = true;
    final twin =
        d is Windowed &&
        name == title.seen &&
        _isTaken(d, name, except: title.chat);
    await _typeTitle(w, d, name, by: twin ? _oldName : null);
    next
      ..seen = first
      ..tried = false;
    await press();
    await w.tester.idle();
    if (d.core.holds) d.core.release();
    await w.quiet();
    expect(d.says('“$first”'), isTrue, reason: 'the first name is said');
    expect(d.says('Somebody has'), isFalse, reason: 'it was their own name');
    w.pass(const Duration(seconds: 1));
    w.note('  and save it');
    await press();
    _renamed(w, d, next);
    await w.quiet();
  }

  await w.save(
    d,
    press,
    () => _renamed(w, d, title),
    met: met,
    repeat: press,
    refusal: _unsure,
    settles: true,
    back: () async {
      if (d.service.old) {
        // The newer roster had to be saved first, so nobody was asked for the
        // new name, and the old one still holds.
        title.tried = true;
        await _typeTitle(w, d, title.seen);
        await press();
        d.held
          ..title = null
          ..renew(w.across(d).held);
        return;
      }
      // Only this computer did not save it.
      _renamed(w, d, title);
      return another(title.seen);
    },
    meanwhile: {'leave it': () => _leave.press(d, true)},
    // The old name is another one too, as the first one was saved.
    other: () {
      final old = title.seen;
      final last = title.text.trim() == 'books' ? 'films' : 'books';
      final twin = _isTaken(d, old, except: title.chat);
      return another(
        twin && w.wants(d, _oldName.name) ? old : w.pick([last, old]),
      );
    },
  );
}

void _renamed(World w, Device d, Title title) {
  d.held
    ..title = null
    ..renew(w.across(d).held);
  w.did(d, (name: title.text.trim()), chat: title.chat);
}

/// What a chat may announce, or what holds for all channels again.
final _choose = Gesture<({String chat, AlertLevel? level})>(
  'choose',
  menu: AtMenu.also,
  when: (_, d) => d.held.choices(d.chats).isNotEmpty,
  window: (d, to) => menuChoice(
    d,
    to.chat,
    find.text(alertLevelNames[to.level] ?? alertUseDefault),
  ),
  // Its name, the levels, and the way back.
  headless: (d, to) =>
      alertOptions(d.store, to.chat)[1 + (to.level?.index ?? 3)].onTap!(),
  deed: (w, d, press) async {
    final chat = w.pick([...d.held.choices(d.chats)]);
    // The menu offers what was so when it was opened.
    final own = switch (d.held.menu) {
      final menu? => menu.level,
      null => d.held.level(chat),
    };
    final level = w.pick([
      ...AlertLevel.values,
      if (!w.isPrivate(chat) && own != null) null,
    ]);
    w.note('${d.name}: ${level?.name ?? 'no choice'} in $chat');
    await press((chat: chat, level: level));
    w.did(d, (level: level?.name), chat: chat);
    await w.quiet();
  },
);
