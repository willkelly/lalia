import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart' show KeyEventResult;

import 'key_fence.dart' show focusedController;
import 'model.dart';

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

/// The window-level meaning of a key press in [state], or null when the
/// key belongs to whatever has focus.  A key that maps to an event is
/// consumed, so it can never also type into a draft.
UiEvent? _shortcut(UiState state, KeyEvent event, KeyContext keys) {
  final physical = event.physicalKey, logical = event.logicalKey;
  final KeyContext(:alt, :control, :meta, :shift) = keys;
  if (state.jump != null) {
    // Waiting for jump digits: every key is ours.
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
  if (state.dialog != null) return null;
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
  if (!alt || control || meta) return null;
  if (!shift && logical == LogicalKeyboardKey.keyW && !state.narrow) {
    final chat = state.activeChat;
    if (chat != null) return CycleWidth(chat);
  }
  if (logical == LogicalKeyboardKey.keyJ) return const JumpStart();
  if (logical == LogicalKeyboardKey.keyA) {
    return const Navigate(Nav.nextUnread);
  }
  // Punctuation is matched by position, so Shift does not change it.
  if (physical == PhysicalKeyboardKey.comma && shift) {
    return const Navigate(Nav.back);
  }
  if (physical == PhysicalKeyboardKey.period && shift) {
    return const Navigate(Nav.forward);
  }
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
  final d = _digit(physical, logical);
  if (d != null) return GoToNumber(d == 0 ? 10 : d, beside: shift);
  return null;
}
