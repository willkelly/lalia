import 'package:flutter/services.dart' show LogicalKeyboardKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart' show booleans;
import 'package:lalia/core/protocol.dart' show Row;

import 'app.dart';
import 'chat_gestures.dart';
import 'screen_devices.dart';
import 'screen_model.dart';
import 'screen_world.dart';

/// A menu stays open while other things happen, but goes with its line. What it
/// offers are gestures of the other features: they open it themselves if it is
/// not open yet.
class MenuGestures extends ScreenFeature {
  const MenuGestures();

  @override
  List<String>? words(Device d, Row row) => null;

  @override
  Map<String, Object?> shown(Device d) => {'menu': d.menu()};
  @override
  Map<String, Object?> expected(Device d) => {
    'menu': d.held.menu == null ? null : menuWithKeyboard,
  };

  @override
  List<Gesture<Object?>> get gestures => [_open, _type, _escape, _beside];
}

final _open = Gesture<Object>(
  'open a menu',
  leadsTo: const {
    'type at a menu',
    'Escape from a menu',
    'click beside a menu',
    tooLate,
    underMenu,
    atMenu,
  },
  window: (d, of) => d.openMenu(of),
  deed: (w, d, press) async {
    // The other person can delete one of theirs while its menu is open.
    final late = w.wants(d, tooLate) || w.wants(d, underMenu),
        there = w.across(d).held.person;
    final lines = [
      for (final l in d.held.lines(d.chat))
        if (l.words.isNotEmpty && !d.held.damaged.contains(l.first))
          if (!late || l.first.by == there) l.first,
    ];
    final of = lines.isNotEmpty && w.tc.draw(booleans())
        ? w.pick(lines)
        : w.pick(d.chats);
    w.note(
      '${d.name}: open the menu of '
      '${of is Deed ? '"${d.held.text(of)}"' : of}',
    );
    await press(of);
    d.held.menu = switch (of) {
      Deed() => Menu(
        of,
        closed: switch (d.held.ballot(of)) {
          final poll? => poll.closed != null,
          null => null,
        },
      ),
      final chat => Menu(chat, level: d.held.level(chat as String)),
    };
    await w.quiet();
  },
);

/// The keyboard belongs to the menu: no chat gets the letter.
/// Only that is asked here: a key that does nothing at all is right too.
final _type = Gesture<void>(
  'type at a menu',
  menu: AtMenu.only,
  window: (d, _) => chord(d.tester, LogicalKeyboardKey.keyX),
  deed: (w, d, press) async {
    w.note('${d.name}: type a letter');
    await press(null);
    await w.quiet();
  },
);

Future<void> _close(
  World w,
  Device d,
  Future<void> Function(void) press,
  String how,
) async {
  w.note('${d.name}: $how the menu');
  await press(null);
  d.held.menu = null;
  await w.quiet();
}

final _escape = Gesture<void>(
  'Escape from a menu',
  menu: AtMenu.only,
  window: (d, _) => d.world.escape(d),
  deed: (w, d, press) => _close(w, d, press, 'press Escape in'),
);

final _beside = Gesture<void>(
  'click beside a menu',
  menu: AtMenu.only,
  window: (d, _) => d.leave(),
  deed: (w, d, press) => _close(w, d, press, 'click beside'),
);
