import 'package:flutter/services.dart';

import 'model.dart';

/// Hold it to talk. It types nothing and is in no shortcut, so the microphone
/// never opens by accident.
const talkKey = LogicalKeyboardKey.f9;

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
UiEvent? eventForKey(
  UiState state, {
  required PhysicalKeyboardKey physical,
  required LogicalKeyboardKey logical,
  bool alt = false,
  bool control = false,
  bool meta = false,
  bool shift = false,
}) {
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
