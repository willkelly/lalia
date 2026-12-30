// What each window-level keyboard shortcut does, and which key presses
// are left to whatever has focus.

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart' show KeyEventResult;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/keys.dart';
import 'package:lalia/ui/model.dart';

/// A key press: where the key is, what it types, and what is held.
class Press {
  const Press(
    this.name,
    this.physical,
    this.logical, {
    this.alt = false,
    this.control = false,
    this.meta = false,
    this.shift = false,
  });

  final String name;
  final PhysicalKeyboardKey physical;
  final LogicalKeyboardKey logical;
  final bool alt;
  final bool control;
  final bool meta;
  final bool shift;

  /// The same key with nothing held.
  Press get bare => Press('$name, bare', physical, logical);

  /// The same key with each one of the held modifiers let go in turn.
  List<Press> get oneLess => [
    if (alt) _with('Alt', alt: false),
    if (control) _with('Ctrl', control: false),
    if (meta) _with('Cmd', meta: false),
    if (shift) _with('Shift', shift: false),
  ];

  Press _with(
    String gone, {
    bool? alt,
    bool? control,
    bool? meta,
    bool? shift,
  }) => Press(
    '$name without $gone',
    physical,
    logical,
    alt: alt ?? this.alt,
    control: control ?? this.control,
    meta: meta ?? this.meta,
    shift: shift ?? this.shift,
  );

  KeyDownEvent get down => KeyDownEvent(
    physicalKey: physical,
    logicalKey: logical,
    timeStamp: Duration.zero,
  );

  ({KeyEventResult result, UiEvent? action}) decide(
    UiState state,
    TargetPlatform platform,
  ) {
    final keys = KeyContext(
      platform,
      logical: {
        if (alt) LogicalKeyboardKey.altLeft,
        if (control) LogicalKeyboardKey.controlLeft,
        if (meta) LogicalKeyboardKey.metaLeft,
        if (shift) LogicalKeyboardKey.shiftLeft,
      },
    );
    return eventForKey(state, down, keys, talk: false);
  }

  /// What the press means in [state], in words.
  String? on(UiState state, [TargetPlatform platform = TargetPlatform.linux]) =>
      show(decide(state, platform).action);
}

String? show(UiEvent? e) => switch (e) {
  null => null,
  Escape() => 'escape',
  OpenPicker(:final beside) => 'picker beside=$beside',
  OpenOverview() => 'overview',
  JumpStart() => 'jump',
  JumpDigit(:final digit, :final beside) => 'digit $digit beside=$beside',
  JumpCancel() => 'cancel jump',
  Navigate(:final nav) => 'go ${nav.name}',
  GoToNumber(:final number, :final beside) => 'number $number beside=$beside',
  Consume() => 'consume',
  Expel() => 'expel',
  FocusInStack(:final delta) => 'focus in stack $delta',
  FocusColumn(:final delta) => 'focus column $delta',
  MoveDivider(:final lines, above: null) => 'divider $lines',
  SwitchSpace(:final delta) => 'space $delta',
  MoveColumn(:final delta) => 'move column $delta',
  _ => 'unexpected ${e.runtimeType}',
};

const escape = Press(
  'Escape',
  PhysicalKeyboardKey.escape,
  LogicalKeyboardKey.escape,
);

/// Shared and Alt shortcuts except Escape and the digits.
const shortcuts = <(Press, String)>[
  (
    Press(
      'Ctrl+K',
      PhysicalKeyboardKey.keyK,
      LogicalKeyboardKey.keyK,
      control: true,
    ),
    'picker beside=false',
  ),
  (
    Press(
      'Cmd+K',
      PhysicalKeyboardKey.keyK,
      LogicalKeyboardKey.keyK,
      meta: true,
    ),
    'picker beside=false',
  ),
  (
    Press(
      'Ctrl+Space',
      PhysicalKeyboardKey.space,
      LogicalKeyboardKey.space,
      control: true,
    ),
    'overview',
  ),
  (
    Press(
      'Alt+J',
      PhysicalKeyboardKey.keyJ,
      LogicalKeyboardKey.keyJ,
      alt: true,
    ),
    'jump',
  ),
  (
    Press(
      'Alt+A',
      PhysicalKeyboardKey.keyA,
      LogicalKeyboardKey.keyA,
      alt: true,
    ),
    'go nextUnread',
  ),
  (
    Press(
      'Alt+Shift+,',
      PhysicalKeyboardKey.comma,
      LogicalKeyboardKey.less,
      alt: true,
      shift: true,
    ),
    'go back',
  ),
  (
    Press(
      'Alt+Shift+.',
      PhysicalKeyboardKey.period,
      LogicalKeyboardKey.greater,
      alt: true,
      shift: true,
    ),
    'go forward',
  ),
  (
    Press(
      'Alt+/',
      PhysicalKeyboardKey.slash,
      LogicalKeyboardKey.slash,
      alt: true,
    ),
    'go lastBuffer',
  ),
  (
    Press(
      'Alt+-',
      PhysicalKeyboardKey.minus,
      LogicalKeyboardKey.minus,
      alt: true,
    ),
    'go previousChannel',
  ),
  (
    Press(
      'Alt+=',
      PhysicalKeyboardKey.equal,
      LogicalKeyboardKey.equal,
      alt: true,
    ),
    'go nextChannel',
  ),
  (
    Press(
      'Alt+[',
      PhysicalKeyboardKey.bracketLeft,
      LogicalKeyboardKey.bracketLeft,
      alt: true,
    ),
    'consume',
  ),
  (
    Press(
      'Alt+]',
      PhysicalKeyboardKey.bracketRight,
      LogicalKeyboardKey.bracketRight,
      alt: true,
    ),
    'expel',
  ),
  (
    Press(
      'Alt+Left',
      PhysicalKeyboardKey.arrowLeft,
      LogicalKeyboardKey.arrowLeft,
      alt: true,
    ),
    'focus column -1',
  ),
  (
    Press(
      'Alt+Right',
      PhysicalKeyboardKey.arrowRight,
      LogicalKeyboardKey.arrowRight,
      alt: true,
    ),
    'focus column 1',
  ),
  (
    Press(
      'Alt+Up',
      PhysicalKeyboardKey.arrowUp,
      LogicalKeyboardKey.arrowUp,
      alt: true,
    ),
    'focus in stack -1',
  ),
  (
    Press(
      'Alt+Down',
      PhysicalKeyboardKey.arrowDown,
      LogicalKeyboardKey.arrowDown,
      alt: true,
    ),
    'focus in stack 1',
  ),
  (
    Press(
      'Alt+Shift+Up',
      PhysicalKeyboardKey.arrowUp,
      LogicalKeyboardKey.arrowUp,
      alt: true,
      shift: true,
    ),
    'divider -1',
  ),
  (
    Press(
      'Alt+Shift+Down',
      PhysicalKeyboardKey.arrowDown,
      LogicalKeyboardKey.arrowDown,
      alt: true,
      shift: true,
    ),
    'divider 1',
  ),
  (
    Press(
      'Alt+Page Up',
      PhysicalKeyboardKey.pageUp,
      LogicalKeyboardKey.pageUp,
      alt: true,
    ),
    'space -1',
  ),
  (
    Press(
      'Alt+Page Down',
      PhysicalKeyboardKey.pageDown,
      LogicalKeyboardKey.pageDown,
      alt: true,
    ),
    'space 1',
  ),
  (
    Press(
      'Alt+Shift+Page Up',
      PhysicalKeyboardKey.pageUp,
      LogicalKeyboardKey.pageUp,
      alt: true,
      shift: true,
    ),
    'move column -1',
  ),
  (
    Press(
      'Alt+Shift+Page Down',
      PhysicalKeyboardKey.pageDown,
      LogicalKeyboardKey.pageDown,
      alt: true,
      shift: true,
    ),
    'move column 1',
  ),
];

/// What the table says [press] means: a shortcut less one modifier may
/// be another shortcut, as Alt+Shift+Up without Shift is Alt+Up.
String? listed(Press press) {
  for (final (other, meaning) in shortcuts) {
    if (other.physical == press.physical &&
        other.alt == press.alt &&
        other.control == press.control &&
        other.meta == press.meta &&
        other.shift == press.shift) {
      return meaning;
    }
  }
  return null;
}

const digitKeys =
    <(PhysicalKeyboardKey, LogicalKeyboardKey, LogicalKeyboardKey)>[
      (
        PhysicalKeyboardKey.digit0,
        LogicalKeyboardKey.digit0,
        LogicalKeyboardKey.parenthesisRight,
      ),
      (
        PhysicalKeyboardKey.digit1,
        LogicalKeyboardKey.digit1,
        LogicalKeyboardKey.exclamation,
      ),
      (
        PhysicalKeyboardKey.digit2,
        LogicalKeyboardKey.digit2,
        LogicalKeyboardKey.at,
      ),
      (
        PhysicalKeyboardKey.digit3,
        LogicalKeyboardKey.digit3,
        LogicalKeyboardKey.numberSign,
      ),
      (
        PhysicalKeyboardKey.digit4,
        LogicalKeyboardKey.digit4,
        LogicalKeyboardKey.dollar,
      ),
      (
        PhysicalKeyboardKey.digit5,
        LogicalKeyboardKey.digit5,
        LogicalKeyboardKey.percent,
      ),
      (
        PhysicalKeyboardKey.digit6,
        LogicalKeyboardKey.digit6,
        LogicalKeyboardKey.caret,
      ),
      (
        PhysicalKeyboardKey.digit7,
        LogicalKeyboardKey.digit7,
        LogicalKeyboardKey.ampersand,
      ),
      (
        PhysicalKeyboardKey.digit8,
        LogicalKeyboardKey.digit8,
        LogicalKeyboardKey.asterisk,
      ),
      (
        PhysicalKeyboardKey.digit9,
        LogicalKeyboardKey.digit9,
        LogicalKeyboardKey.parenthesisLeft,
      ),
    ];

/// A digit key as a press: Shift changes what it types, not where it is.
Press digit(int d, {bool alt = false, bool meta = false, bool shift = false}) {
  final (physical, plain, shifted) = digitKeys[d];
  final modifier = meta ? 'Cmd+' : (alt ? 'Alt+' : '');
  return Press(
    '$modifier${shift ? 'Shift+' : ''}$d',
    physical,
    shift ? shifted : plain,
    alt: alt,
    meta: meta,
    shift: shift,
  );
}

const cmdJ = Press(
  'Cmd+J',
  PhysicalKeyboardKey.keyJ,
  LogicalKeyboardKey.keyJ,
  meta: true,
);

final macChats = <(Press, String)>[
  (
    const Press(
      'Cmd+Shift+A',
      PhysicalKeyboardKey.keyA,
      LogicalKeyboardKey.keyA,
      meta: true,
      shift: true,
    ),
    'go nextUnread',
  ),
  (cmdJ, 'jump'),
  (
    const Press(
      'Cmd+[',
      PhysicalKeyboardKey.bracketLeft,
      LogicalKeyboardKey.bracketLeft,
      meta: true,
    ),
    'go back',
  ),
  (
    const Press(
      'Cmd+]',
      PhysicalKeyboardKey.bracketRight,
      LogicalKeyboardKey.bracketRight,
      meta: true,
    ),
    'go forward',
  ),
  for (var d = 0; d < 10; d++)
    (digit(d, meta: true), 'number ${d == 0 ? 10 : d} beside=false'),
];

const modifierKeys = <(PhysicalKeyboardKey, LogicalKeyboardKey)>[
  (PhysicalKeyboardKey.shiftLeft, LogicalKeyboardKey.shiftLeft),
  (PhysicalKeyboardKey.shiftRight, LogicalKeyboardKey.shiftRight),
  (PhysicalKeyboardKey.altLeft, LogicalKeyboardKey.altLeft),
  (PhysicalKeyboardKey.altRight, LogicalKeyboardKey.altRight),
  (PhysicalKeyboardKey.controlLeft, LogicalKeyboardKey.controlLeft),
  (PhysicalKeyboardKey.controlRight, LogicalKeyboardKey.controlRight),
  (PhysicalKeyboardKey.metaLeft, LogicalKeyboardKey.metaLeft),
  (PhysicalKeyboardKey.metaRight, LogicalKeyboardKey.metaRight),
];

void main() {
  UiState idle() => UiState(clientId: 'k');
  UiState jumping([String typed = '']) => idle()..jump = typed;
  UiState inDialog(Dialog dialog) => idle()..dialog = dialog;

  test('Hold follows the chosen physical key, even under another name', () {
    const keys = KeyContext(TargetPlatform.linux);
    for (var n = 0; n <= 25; n++) {
      expect(availableTalkKey(n), n >= 2 && n <= 24 && n != 10);
    }
    for (final (number, physical) in [
      (2, PhysicalKeyboardKey.f2),
      (9, PhysicalKeyboardKey.f9),
      (12, PhysicalKeyboardKey.f12),
      (13, PhysicalKeyboardKey.f13),
      (19, PhysicalKeyboardKey.f19),
      (24, PhysicalKeyboardKey.f24),
    ]) {
      final state = idle()
        ..channelPrefs = ChannelPreferences(talk: (key: number, trigger: null));
      expect(state.talkLabel, 'F$number');
      final alias = Press('alias', physical, LogicalKeyboardKey.f1);
      UiEvent? action(KeyEvent event, {bool talk = true}) =>
          eventForKey(state, event, keys, talk: talk).action;
      expect(
        action(alias.down),
        isA<HoldTalk>().having((e) => e.by, 'key', physical),
      );
      expect(action(alias.down, talk: false), isNull);
      expect(
        action(
          KeyDownEvent(
            physicalKey: physical,
            logicalKey: alias.logical,
            timeStamp: Duration.zero,
            synthesized: true,
          ),
        ),
        isNull,
      );
      expect(
        action(
          KeyRepeatEvent(
            physicalKey: physical,
            logicalKey: alias.logical,
            timeStamp: Duration.zero,
          ),
        ),
        isNull,
      );
      expect(
        action(
          KeyUpEvent(
            physicalKey: physical,
            logicalKey: LogicalKeyboardKey.f9,
            timeStamp: Duration.zero,
            synthesized: true,
          ),
        ),
        isA<LetGo>().having((e) => e.by, 'key', physical),
      );
      if (number != 9) {
        const old = Press('old', PhysicalKeyboardKey.f9, LogicalKeyboardKey.f9);
        expect(action(old.down), isNull);
      }
    }
  });

  for (final platform in [TargetPlatform.windows, TargetPlatform.macOS]) {
    final mac = platform == TargetPlatform.macOS;
    test('$platform leaves typing alone, even between jump digits', () {
      for (final state in [idle(), jumping(), jumping('1')]) {
        for (final shift in [false, true]) {
          final modifiers = {if (shift) LogicalKeyboardKey.shiftRight};
          final inputs = [
            KeyContext(platform, composing: true, logical: modifiers),
            KeyContext(
              platform,
              composing: true,
              logical: {
                ...modifiers,
                if (mac)
                  LogicalKeyboardKey.metaLeft
                else
                  LogicalKeyboardKey.controlRight,
              },
            ),
            KeyContext(
              platform,
              logical: {...modifiers, LogicalKeyboardKey.altRight},
            ),
            KeyContext(
              platform,
              logical: {...modifiers, LogicalKeyboardKey.altLeft},
              physical: {PhysicalKeyboardKey.altRight},
            ),
            if (mac)
              KeyContext(
                platform,
                logical: {...modifiers, LogicalKeyboardKey.altLeft},
              )
            else
              KeyContext(
                platform,
                logical: {...modifiers, LogicalKeyboardKey.altGraph},
              ),
            for (final control in [
              LogicalKeyboardKey.controlLeft,
              LogicalKeyboardKey.controlRight,
            ])
              KeyContext(
                platform,
                logical: {...modifiers, control, LogicalKeyboardKey.altLeft},
              ),
            KeyContext(
              platform,
              logical: {
                ...modifiers,
                LogicalKeyboardKey.metaLeft,
                LogicalKeyboardKey.altRight,
              },
            ),
          ];
          for (final keys in inputs) {
            for (final press in [
              escape,
              for (final (press, _) in shortcuts) press,
              if (mac)
                for (final (press, _) in macChats) press,
              for (var d = 0; d < 10; d++) digit(d, shift: shift),
              const Press(
                '2 as Q',
                PhysicalKeyboardKey.digit2,
                LogicalKeyboardKey.keyQ,
              ),
              const Press(
                'Q as 2',
                PhysicalKeyboardKey.keyQ,
                LogicalKeyboardKey.digit2,
              ),
              const Press(
                'talk',
                PhysicalKeyboardKey.f9,
                LogicalKeyboardKey.f9,
              ),
            ]) {
              final decision = eventForKey(state, press.down, keys, talk: true);
              expect(decision.action, isNull, reason: press.name);
              expect(
                decision.result,
                keys.composing
                    ? KeyEventResult.skipRemainingHandlers
                    : KeyEventResult.ignored,
                reason: press.name,
              );
            }
          }
        }
      }
    });

    test('$platform keeps ordinary commands and releases a held talk key', () {
      for (final (press, meaning) in shortcuts) {
        expect(press.on(idle(), platform), mac && press.alt ? null : meaning);
      }
      expect(escape.on(idle(), platform), 'escape');
      expect(digit(2).on(jumping('1'), platform), 'digit 2 beside=false');
      const talk = Press('talk', PhysicalKeyboardKey.f9, LogicalKeyboardKey.f9);
      final plain = KeyContext(platform);
      final preview = KeyContext(platform, composing: true);
      final down = eventForKey(idle(), talk.down, plain, talk: true);
      expect(down.action, isA<HoldTalk>());
      for (final synthesized in [true, false]) {
        final release = KeyUpEvent(
          physicalKey: talk.physical,
          logicalKey: talk.logical,
          timeStamp: Duration.zero,
          synthesized: synthesized,
        );
        final result = eventForKey(
          idle(),
          release,
          preview,
          talk: true,
          closing: true,
          recovering: true,
          onTop: false,
        );
        expect(
          result.action,
          isA<LetGo>().having((e) => e.by, 'key', talk.physical),
        );
        expect(result.result, KeyEventResult.handled);
      }
      for (final press in [escape, talk]) {
        final repeat = KeyRepeatEvent(
          physicalKey: press.physical,
          logicalKey: press.logical,
          timeStamp: Duration.zero,
        );
        final taken = eventForKey(idle(), repeat, plain, talk: true);
        expect(taken.action, isNull);
        expect(taken.result, KeyEventResult.handled);
        final left = eventForKey(idle(), repeat, preview, talk: true);
        expect(left.action, isNull);
        expect(left.result, KeyEventResult.skipRemainingHandlers);
      }
    });
  }

  group('Mac chat shortcuts', () {
    const mac = TargetPlatform.macOS;
    const ignored = (result: KeyEventResult.ignored, action: null);

    test('only on Mac, with exactly the listed modifiers', () {
      for (final (press, meaning) in macChats) {
        final decision = press.decide(idle(), mac);
        expect(decision.result, KeyEventResult.handled, reason: press.name);
        expect(show(decision.action), meaning, reason: press.name);
        for (final platform in [TargetPlatform.linux, TargetPlatform.windows]) {
          expect(press.decide(idle(), platform), ignored, reason: press.name);
        }
        for (final other in [
          ...press.oneLess,
          Press(
            'Ctrl+${press.name}',
            press.physical,
            press.logical,
            control: true,
            meta: true,
            shift: press.shift,
          ),
          if (!press.shift)
            Press(
              'Shift+${press.name}',
              press.physical,
              press.logical,
              meta: true,
              shift: true,
            ),
        ]) {
          expect(other.decide(idle(), mac), ignored, reason: other.name);
        }
        final dialog = inDialog(const PickerDialog());
        expect(press.decide(dialog, mac), ignored, reason: press.name);
      }
    });

    test('history follows bracket positions even with other labels', () {
      for (final (position, meaning) in [
        (PhysicalKeyboardKey.bracketLeft, 'go back'),
        (PhysicalKeyboardKey.bracketRight, 'go forward'),
      ]) {
        final press = Press(
          'alias',
          position,
          LogicalKeyboardKey.slash,
          meta: true,
        );
        expect(press.on(idle(), mac), meaning);
      }
      const elsewhere = Press(
        'Cmd+[ elsewhere',
        PhysicalKeyboardKey.slash,
        LogicalKeyboardKey.bracketLeft,
        meta: true,
      );
      expect(elsewhere.decide(idle(), mac), ignored);
    });

    test('only editing commands cancel a jump among reserved keys', () {
      for (final (physical, logical) in [
        (PhysicalKeyboardKey.keyA, LogicalKeyboardKey.keyA),
        (PhysicalKeyboardKey.keyC, LogicalKeyboardKey.keyC),
        (PhysicalKeyboardKey.keyV, LogicalKeyboardKey.keyV),
        (PhysicalKeyboardKey.keyX, LogicalKeyboardKey.keyX),
        (PhysicalKeyboardKey.keyZ, LogicalKeyboardKey.keyZ),
        (PhysicalKeyboardKey.digit2, LogicalKeyboardKey.keyX),
      ]) {
        final name = 'Cmd+${logical.keyLabel}';
        final press = Press(name, physical, logical, meta: true);
        expect(press.decide(idle(), mac), ignored, reason: name);
        for (final state in [jumping(), jumping('1')]) {
          final decision = press.decide(state, mac);
          expect(decision.result, KeyEventResult.handled, reason: name);
          expect(decision.action, isA<JumpCancel>(), reason: name);
        }
      }
      for (final (physical, logical) in [
        (PhysicalKeyboardKey.keyW, LogicalKeyboardKey.keyW),
        (PhysicalKeyboardKey.keyQ, LogicalKeyboardKey.keyQ),
        (PhysicalKeyboardKey.keyH, LogicalKeyboardKey.keyH),
        (PhysicalKeyboardKey.keyM, LogicalKeyboardKey.keyM),
        (PhysicalKeyboardKey.digit2, LogicalKeyboardKey.keyQ),
      ]) {
        final name = 'Cmd+${logical.keyLabel}';
        final press = Press(name, physical, logical, meta: true);
        for (final state in [idle(), jumping(), jumping('1')]) {
          expect(press.decide(state, mac), ignored, reason: name);
        }
      }
    });

    test('Cmd+J takes both jump digits with Cmd held', () {
      var state = idle();
      for (final (press, meaning) in [
        (cmdJ, 'jump'),
        (digit(0, meta: true), 'digit 0 beside=false'),
        (digit(7, meta: true), 'digit 7 beside=false'),
      ]) {
        final decision = press.decide(state, mac);
        expect(decision.result, KeyEventResult.handled, reason: press.name);
        expect(show(decision.action), meaning, reason: press.name);
        state = step(state, decision.action!).state;
      }
      expect(state.jump, isNull);
    });

    test('Shift opens beside in a jump; Cmd+Shift leaves digits alone', () {
      for (var d = 0; d < 10; d++) {
        final screenshot = digit(d, meta: true, shift: true);
        for (final state in [idle(), jumping(), jumping('1')]) {
          expect(
            screenshot.decide(state, mac),
            ignored,
            reason: screenshot.name,
          );
        }
        expect(
          digit(d, shift: true).on(jumping('0'), mac),
          'digit $d beside=true',
        );
      }
    });

    test('help names the shortcuts for this platform', () {
      final help = chatKeyHelp(mac);
      for (final hint in [
        'Cmd+Shift+A',
        'Cmd+Shift+T',
        'Cmd+J',
        'Cmd+1 to Cmd+0',
        'Cmd+[',
        'Cmd+]',
      ]) {
        expect(help, contains(hint));
      }
      expect(help, isNot(contains('Alt+')));
      for (final platform in [TargetPlatform.linux, TargetPlatform.windows]) {
        final other = chatKeyHelp(platform);
        expect(other, contains('Alt+A'));
        expect(other, contains('Ctrl+Shift+T'));
        expect(other, contains('Alt+J'));
        expect(other, isNot(contains('Cmd+')));
      }
    });
  });

  test('GTK keeps its own composition and jump handling', () {
    final keys = KeyContext(
      TargetPlatform.linux,
      composing: true,
      logical: {LogicalKeyboardKey.controlLeft, LogicalKeyboardKey.altRight},
    );
    final result = eventForKey(jumping(), digit(3).down, keys, talk: false);
    expect(show(result.action), 'digit 3 beside=false');
  });

  group('with nothing in the way', () {
    test('Escape is always the window\'s', () {
      expect(escape.on(idle()), 'escape');
    });

    for (final (press, meaning) in shortcuts) {
      test('${press.name} means "$meaning"', () {
        expect(press.on(idle()), meaning);
      });

      test('${press.name} needs every one of its modifiers', () {
        for (final less in [press.bare, ...press.oneLess]) {
          expect(less.on(idle()), isNot(meaning), reason: less.name);
          expect(less.on(idle()), listed(less), reason: less.name);
        }
      });
    }

    test('Alt+digit goes to that number, and 0 means ten', () {
      for (var d = 0; d <= 9; d++) {
        final number = d == 0 ? 10 : d;
        expect(digit(d, alt: true).on(idle()), 'number $number beside=false');
        expect(
          digit(d, alt: true, shift: true).on(idle()),
          'number $number beside=true',
          reason: 'Alt+Shift+$d',
        );
        // Without Alt a digit is just typing.
        expect(digit(d).on(idle()), isNull, reason: '$d');
        expect(digit(d, shift: true).on(idle()), isNull, reason: 'Shift+$d');
      }
    });

    test('Alt+digit also works where digits are not on the digit row', () {
      const press = Press(
        'Alt+numpad 3 typing 3',
        PhysicalKeyboardKey.numpad3,
        LogicalKeyboardKey.digit3,
        alt: true,
      );
      expect(press.on(idle()), 'number 3 beside=false');
    });

    test('a shortcut with a further modifier held is not that shortcut', () {
      for (final (press, _) in shortcuts) {
        if (!press.alt) {
          final more = Press(
            'Alt+${press.name}',
            press.physical,
            press.logical,
            alt: true,
            control: press.control,
            meta: press.meta,
          );
          expect(more.on(idle()), isNull, reason: more.name);
          continue;
        }
        for (final held in const ['Ctrl', 'Cmd']) {
          final more = Press(
            '$held+${press.name}',
            press.physical,
            press.logical,
            alt: true,
            shift: press.shift,
            control: held == 'Ctrl',
            meta: held == 'Cmd',
          );
          expect(more.on(idle()), isNull, reason: more.name);
        }
      }
    });

    test('Shift makes the stacking and column keys mean nothing', () {
      for (final (press, meaning) in shortcuts) {
        if (meaning != 'consume' &&
            meaning != 'expel' &&
            !meaning.startsWith('focus column')) {
          continue;
        }
        final shifted = Press(
          'Alt+Shift+${press.name.substring(4)}',
          press.physical,
          press.logical,
          alt: true,
          shift: true,
        );
        expect(shifted.on(idle()), isNull, reason: shifted.name);
      }
    });

    test('the arrows of a numeric keypad work as arrows', () {
      const press = Press(
        'Alt+numpad 8 as Up',
        PhysicalKeyboardKey.numpad8,
        LogicalKeyboardKey.arrowUp,
        alt: true,
      );
      expect(press.on(idle()), 'focus in stack -1');
      // With Num Lock on it types 8, which is a number to go to.
      const digit = Press(
        'Alt+numpad 8 as 8',
        PhysicalKeyboardKey.numpad8,
        LogicalKeyboardKey.digit8,
        alt: true,
      );
      expect(digit.on(idle()), 'number 8 beside=false');
    });

    test('modifiers on their own mean nothing', () {
      for (final (physical, logical) in modifierKeys) {
        final press = Press(
          logical.debugName!,
          physical,
          logical,
          alt: true,
          control: true,
          meta: true,
          shift: true,
        );
        expect(press.on(idle()), isNull, reason: press.name);
        expect(press.bare.on(idle()), isNull, reason: press.name);
      }
    });
  });

  group('under a dialog', () {
    const dialogs = <Dialog>[
      OverviewDialog(),
      PickerDialog(),
      LinkDialog('https://example.org/'),
    ];

    test('Escape still reaches the window', () {
      for (final d in dialogs) {
        expect(escape.on(inDialog(d)), 'escape');
      }
    });

    test('every other shortcut is left to the dialog', () {
      for (final d in dialogs) {
        for (final (press, _) in shortcuts) {
          expect(press.on(inDialog(d)), isNull, reason: press.name);
        }
        for (var n = 0; n <= 9; n++) {
          expect(digit(n, alt: true).on(inDialog(d)), isNull);
          expect(digit(n, alt: true, shift: true).on(inDialog(d)), isNull);
        }
      }
    });
  });

  group('while a jump waits for digits', () {
    test('a digit is taken for the jump, with or without modifiers', () {
      for (final state in [jumping(), jumping('1')]) {
        for (var d = 0; d <= 9; d++) {
          expect(digit(d).on(state), 'digit $d beside=false');
          expect(digit(d, alt: true).on(state), 'digit $d beside=false');
          expect(digit(d, shift: true).on(state), 'digit $d beside=true');
          expect(
            digit(d, alt: true, shift: true).on(state),
            'digit $d beside=true',
          );
        }
      }
    });

    test('any other key cancels the jump and is not typed', () {
      const typing = [
        Press('a', PhysicalKeyboardKey.keyA, LogicalKeyboardKey.keyA),
        Press('space', PhysicalKeyboardKey.space, LogicalKeyboardKey.space),
        Press('Enter', PhysicalKeyboardKey.enter, LogicalKeyboardKey.enter),
        Press('/', PhysicalKeyboardKey.slash, LogicalKeyboardKey.slash),
      ];
      final presses = [
        escape,
        ...typing,
        for (final (press, _) in shortcuts) ...[press, press.bare],
      ];
      for (final press in presses) {
        expect(press.on(jumping()), 'cancel jump', reason: press.name);
        expect(press.on(jumping('2')), 'cancel jump', reason: press.name);
      }
      // A dialog that appeared meanwhile changes nothing about that.
      final covered = jumping()..dialog = const LinkDialog('https://x.example');
      expect(escape.on(covered), 'cancel jump');
      expect(typing.first.on(covered), 'cancel jump');
    });

    test('pressing a modifier on its own does not cancel the jump', () {
      for (final (physical, logical) in modifierKeys) {
        final name = logical.debugName!;
        for (final press in [
          Press(name, physical, logical),
          Press(name, physical, logical, shift: true),
          Press(name, physical, logical, alt: true),
          Press(name, physical, logical, control: true),
          Press(name, physical, logical, meta: true),
        ]) {
          expect(press.on(jumping()), isNull, reason: name);
        }
      }
    });
  });
}
