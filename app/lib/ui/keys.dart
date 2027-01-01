import 'package:flutter/foundation.dart';
import 'package:flutter/gestures.dart'
    show kBackMouseButton, kForwardMouseButton;
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart' show KeyEventResult;

import 'key_fence.dart' show focusedController;
import 'model.dart';

const mouseHistoryButtons = kBackMouseButton | kForwardMouseButton;

// The two USB function key ranges are contiguous within each range. Use
// the physical position even if the layout calls F13 "Tools", for example.
PhysicalKeyboardKey talkKey(int number) {
  final first = number <= 12 ? PhysicalKeyboardKey.f1 : PhysicalKeyboardKey.f13;
  return PhysicalKeyboardKey(first.usbHidUsage + (number - 1) % 12);
}

/// A snapshot for one press. Only the focused editor can own a composition.
class KeyContext {
  const KeyContext(
    this.platform, {
    this.composing = false,
    this.logical = const {},
    this.physical = const {},
  });

  factory KeyContext.current() {
    final keys = HardwareKeyboard.instance;
    final platform = defaultTargetPlatform;
    return KeyContext(
      platform,
      composing:
          _protectsTyping(platform) &&
          focusedController?.value.isComposingRangeValid == true,
      logical: keys.logicalKeysPressed,
      physical: keys.physicalKeysPressed,
    );
  }

  final TargetPlatform platform;
  final bool composing;
  final Set<LogicalKeyboardKey> logical;
  final Set<PhysicalKeyboardKey> physical;

  static bool _protectsTyping(TargetPlatform platform) =>
      platform == TargetPlatform.windows || platform == TargetPlatform.macOS;

  bool get alt =>
      logical.contains(LogicalKeyboardKey.altLeft) ||
      logical.contains(LogicalKeyboardKey.altRight);
  bool get control =>
      logical.contains(LogicalKeyboardKey.controlLeft) ||
      logical.contains(LogicalKeyboardKey.controlRight);
  bool get meta =>
      logical.contains(LogicalKeyboardKey.metaLeft) ||
      logical.contains(LogicalKeyboardKey.metaRight);
  bool get shift =>
      logical.contains(LogicalKeyboardKey.shiftLeft) ||
      logical.contains(LogicalKeyboardKey.shiftRight);

  /// Null lets Lalia try its shortcuts. During composition even Flutter's
  /// editing shortcuts must stand aside. Option and AltGr can use them.
  KeyEventResult? get editor {
    if (!_protectsTyping(platform)) return null;
    if (composing) return KeyEventResult.skipRemainingHandlers;
    final right =
        logical.contains(LogicalKeyboardKey.altRight) ||
        physical.contains(PhysicalKeyboardKey.altRight);
    final option =
        alt || right || physical.contains(PhysicalKeyboardKey.altLeft);
    if (platform == TargetPlatform.macOS) {
      return option ? KeyEventResult.ignored : null;
    }
    if (right ||
        logical.contains(LogicalKeyboardKey.altGraph) ||
        control && option) {
      return KeyEventResult.ignored;
    }
    return null;
  }
}

/// Decide before Escape closes a menu or a jump takes a digit. A repeat
/// of a taken key stays consumed, without another action.
({KeyEventResult result, UiEvent? action}) eventForKey(
  UiState state,
  KeyEvent event,
  KeyContext keys, {
  required bool talk,
  bool closing = false,
  bool recovering = false,
  bool onTop = true,
}) {
  const handled = (result: KeyEventResult.handled, action: null);
  const ignored = (result: KeyEventResult.ignored, action: null);
  final key = talkKey(state.channelPrefs.talk.key);
  final talking = talk && event.physicalKey == key;
  // Even a synthesized release must close the microphone.
  if (talking && event is KeyUpEvent) {
    return (result: KeyEventResult.handled, action: LetGo(key));
  }
  // Keep the original talk-key priority on other platforms.
  if (!talking || KeyContext._protectsTyping(keys.platform)) {
    if (closing) return handled;
    if (recovering) return ignored;
  }
  if (event is KeyUpEvent) return ignored;
  if (keys.editor case final result?) return (result: result, action: null);
  if (talking) {
    if (event is! KeyDownEvent || event.synthesized) return handled;
    if (state.globalTalk || state.choosingTalk) return handled;
    return (result: KeyEventResult.handled, action: HoldTalk.key(key));
  }
  if (!onTop) return ignored;
  final action = _shortcut(state, event, keys);
  if (action == null) return ignored;
  if (event is! KeyDownEvent) return handled;
  return (result: KeyEventResult.handled, action: action);
}

const _digits = [
  PhysicalKeyboardKey.digit0, PhysicalKeyboardKey.digit1, //
  PhysicalKeyboardKey.digit2, PhysicalKeyboardKey.digit3,
  PhysicalKeyboardKey.digit4, PhysicalKeyboardKey.digit5,
  PhysicalKeyboardKey.digit6, PhysicalKeyboardKey.digit7,
  PhysicalKeyboardKey.digit8, PhysicalKeyboardKey.digit9,
];

int? _digit(PhysicalKeyboardKey physical, LogicalKeyboardKey logical) {
  final at = _digits.indexOf(physical);
  if (at >= 0) return at;
  final label = logical.keyLabel;
  if (label.length == 1) {
    final d = label.codeUnitAt(0) - 0x30;
    if (d >= 0 && d <= 9) return d;
  }
  return null;
}

final Set<LogicalKeyboardKey> _modifiers = {
  LogicalKeyboardKey.shiftLeft, LogicalKeyboardKey.shiftRight, //
  LogicalKeyboardKey.altLeft, LogicalKeyboardKey.altRight,
  LogicalKeyboardKey.controlLeft, LogicalKeyboardKey.controlRight,
  LogicalKeyboardKey.metaLeft, LogicalKeyboardKey.metaRight,
  LogicalKeyboardKey.shift, LogicalKeyboardKey.alt,
  LogicalKeyboardKey.control, LogicalKeyboardKey.meta,
  LogicalKeyboardKey.altGraph, LogicalKeyboardKey.fn,
  LogicalKeyboardKey.capsLock, LogicalKeyboardKey.numLock,
  LogicalKeyboardKey.scrollLock,
};

// The window checks Command or Alt first. Keep each platform's /help hint
// with the press it describes. Alt+A and Alt+J also work with Shift.
typedef _ChatKey = ({
  String name,
  String mac,
  String alt,
  UiEvent? Function(KeyEvent event, bool mac, bool shift) press,
});

final _chatKeys = <_ChatKey>[
  (
    name: 'Next unread chat',
    mac: 'Cmd+Shift+A',
    alt: 'Alt+A',
    press: (e, mac, shift) {
      if (e.logicalKey != LogicalKeyboardKey.keyA || mac && !shift) return null;
      return const Navigate(Nav.nextUnread);
    },
  ),
  (
    name: 'Jump by number (two digits)',
    mac: 'Cmd+J',
    alt: 'Alt+J',
    press: (e, mac, shift) {
      if (e.logicalKey != LogicalKeyboardKey.keyJ || mac && shift) return null;
      return const JumpStart();
    },
  ),
  (
    name: 'Chats 1 to 10',
    mac: 'Cmd+1 to Cmd+0',
    alt: 'Alt+1 to Alt+0 (Shift to open beside)',
    press: (e, mac, shift) {
      if (mac && shift) return null;
      final d = _digit(e.physicalKey, e.logicalKey);
      return d == null ? null : GoToNumber(d == 0 ? 10 : d, beside: shift);
    },
  ),
  (
    name: 'Back in this pane',
    mac: 'Cmd+[',
    alt: 'Alt+Shift+,',
    press: (e, mac, shift) {
      final back = mac
          ? !shift && e.physicalKey == PhysicalKeyboardKey.bracketLeft
          : shift && e.physicalKey == PhysicalKeyboardKey.comma;
      return back ? const Navigate(Nav.back) : null;
    },
  ),
  (
    name: 'Forward in this pane',
    mac: 'Cmd+]',
    alt: 'Alt+Shift+.',
    press: (e, mac, shift) {
      final forward = mac
          ? !shift && e.physicalKey == PhysicalKeyboardKey.bracketRight
          : shift && e.physicalKey == PhysicalKeyboardKey.period;
      return forward ? const Navigate(Nav.forward) : null;
    },
  ),
];

String lookShortcut(TargetPlatform platform) =>
    platform == TargetPlatform.macOS ? 'Cmd+Shift+T' : 'Ctrl+Shift+T';

String chatKeyHelp(TargetPlatform platform, {SharedLayout? layout}) {
  final mac = platform == TargetPlatform.macOS;
  return [
    'Chat shortcuts',
    for (final key in _chatKeys) '${mac ? key.mac : key.alt} — ${key.name}',
    'Hold Shift on the second jump digit to open beside.',
    '${lookShortcut(platform)} — Use Lalia’s look (Go back during a theme try)',
    if (layout != null && layout.fixed.isNotEmpty) ...[
      'Side columns (Tab to the button, then Enter)',
      for (final column in layout.fixed)
        'Fold or show ${sideName(column.items.single.key)}',
    ],
  ].join('\n');
}

/// The window-level meaning of a key press in [state], or null when the
/// key belongs to whatever has focus.  A key that maps to an event is
/// consumed, so it can never also type into a draft.
UiEvent? _shortcut(UiState state, KeyEvent event, KeyContext keys) {
  final physical = event.physicalKey, logical = event.logicalKey;
  final KeyContext(:alt, :control, :meta, :shift) = keys;
  final mac = keys.platform == TargetPlatform.macOS;
  if (mac && meta) {
    // Leave screenshots to macOS, even between jump digits.
    if (shift && _digit(physical, logical) != null) return null;
    if (!shift && !control) {
      // Check the logical command before trying a bracket or digit by
      // position. Editing keys cancel a jump without changing the draft.
      switch (logical) {
        case LogicalKeyboardKey.keyW ||
            LogicalKeyboardKey.keyQ ||
            LogicalKeyboardKey.keyH ||
            LogicalKeyboardKey.keyM:
          return null;
        case LogicalKeyboardKey.keyA ||
            LogicalKeyboardKey.keyC ||
            LogicalKeyboardKey.keyV ||
            LogicalKeyboardKey.keyX ||
            LogicalKeyboardKey.keyZ:
          return state.jump == null ? null : const JumpCancel();
      }
    }
  }
  if (state.jump != null) {
    if (_modifiers.contains(logical)) return null;
    final d = _digit(physical, logical);
    if (logical == LogicalKeyboardKey.escape || d == null) {
      return const JumpCancel();
    }
    return JumpDigit(d, beside: shift);
  }
  if (logical == LogicalKeyboardKey.escape) {
    // Only the key ends a press. A click on Cancel closes while I talk.
    final talking = state.talking;
    return talking == null ? const Escape() : LetGo(talking);
  }
  final command = shift && !alt && (mac ? meta && !control : control && !meta);
  if (command && logical == LogicalKeyboardKey.keyT) {
    return const UseLaliaLook();
  }
  if (state.dialog != null) return null;
  if (command && logical == LogicalKeyboardKey.keyL && state.canUndoLayout) {
    return const UndoLayout();
  }
  if ((control || meta) && !alt && logical == LogicalKeyboardKey.keyK) {
    return const OpenPicker();
  }
  if ((control || meta) && !alt && logical == LogicalKeyboardKey.keyF) {
    final chat = state.activeChat;
    if (chat != null && state.chat(chat) != null) return FindInChat(chat);
    if (chat != null && isFilesPane(chat)) return TypeInFiles(chat, on: true);
  }
  if (control && !alt && logical == LogicalKeyboardKey.space) {
    return const OpenOverview();
  }
  if (mac) {
    if (!meta || control || alt) return null;
  } else {
    if (!alt || control || meta) return null;
    if (!shift && logical == LogicalKeyboardKey.keyW && !state.narrow) {
      final chat = state.activeChat;
      if (chat != null) return CycleWidth(chat);
    }
  }
  // A logical digit on another key is a fallback. Its physical position
  // may already have a meaning, including one of the Alt-only keys below.
  GoToNumber? number;
  for (final key in _chatKeys) {
    final action = key.press(event, mac, shift);
    if (action is GoToNumber) {
      number = action;
    } else if (action != null) {
      return action;
    }
  }
  if (mac) return number;
  if (physical == PhysicalKeyboardKey.slash) {
    return const Navigate(Nav.lastBuffer);
  }
  if (physical == PhysicalKeyboardKey.minus) {
    return const Navigate(Nav.previousChannel);
  }
  if (physical == PhysicalKeyboardKey.equal) {
    return const Navigate(Nav.nextChannel);
  }
  if (physical == PhysicalKeyboardKey.bracketLeft && !shift) {
    return const Consume();
  }
  if (physical == PhysicalKeyboardKey.bracketRight && !shift) {
    return const Expel();
  }
  // Left and Right are for the strip, Up and Down for the stack, Page Up
  // and Page Down for the spaces; with Shift the last two move what has
  // focus, not the focus.
  if (logical == LogicalKeyboardKey.arrowLeft && !shift) {
    return const FocusColumn(-1);
  }
  if (logical == LogicalKeyboardKey.arrowRight && !shift) {
    return const FocusColumn(1);
  }
  final vertical = logical == LogicalKeyboardKey.arrowUp
      ? -1
      : logical == LogicalKeyboardKey.arrowDown
      ? 1
      : null;
  if (vertical != null) {
    return shift ? MoveDivider(vertical) : FocusInStack(vertical);
  }
  final page = logical == LogicalKeyboardKey.pageUp
      ? -1
      : logical == LogicalKeyboardKey.pageDown
      ? 1
      : null;
  if (page != null) return shift ? MoveColumn(page) : SwitchSpace(page);
  return number;
}
