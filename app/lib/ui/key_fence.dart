import 'package:flutter/foundation.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

/// Where a desktop runner asks whether the app has caught up with it.
const keyFence = BasicMessageChannel<String>('lalia/key-fence', StringCodec());

Future<void>? _moving;
Future<void>? _reset;
Future<void>? _paste;
_Ending? _ending;

// The view has one GTK context. Only its last restored selection can
// receive an empty change between preedit-empty and preedit-applied.
enum _Hide { waiting, applying }

class _Ending {
  _Ending(this.owner, this.selection);
  final DraftController owner;
  final TextSelection selection;
  _Hide phase = _Hide.waiting;
}

class _Reset {
  _Reset(this.before, this.preview);
  final TextEditingValue? before;
  final TextEditingValue preview;
}

/// The three systems whose runner hands over files and pictures.
bool get onDesktop => const {
  TargetPlatform.linux,
  TargetPlatform.macOS,
  TargetPlatform.windows,
}.contains(defaultTargetPlatform);

bool get usesGtk => defaultTargetPlatform == TargetPlatform.linux;

/// A GTK preedit temporarily replaces the selection. Only a platform
/// commit should replace it for good. In particular, Flutter calls
/// clearComposing on blur, which would otherwise keep the preview text.
class DraftController extends TextEditingController {
  /// Flutter's undo stack restores text and selection, not a verified
  /// command destination. An address restored this way wasn't typed.
  bool replaying = false;
  TextEditingValue? _before;
  _Reset? _pending;
  Future<void>? _asked;
  _Ending? get _restore => _ending?.owner == this ? _ending : null;
  bool get resettingPreedit => _pending != null;
  TextEditingValue? get beforePreedit => _before;

  /// A field that owns its controller may disappear during reset.
  /// Report only a confirmed edit that its listeners never received.
  ValueChanged<TextEditingValue>? onDetachedCommit;

  @override
  set value(TextEditingValue next) {
    // A late empty change can repeat the temporary deletion. Don't put
    // the controller back into composition: the very next edit could be
    // a real cut of exactly that selection, even without preedit-end.
    if (_restore?.phase == _Hide.applying && _emptyPreedit(next, value)) {
      return;
    }
    // Blur can restore the original selection, and GTK can send an
    // intermediate deletion. An intervening edit, even if later undone,
    // permanently disowns the outstanding reply.
    if (_pending case final reset?) {
      if (next != reset.preview &&
          next != reset.before &&
          !_emptyPreedit(next, _before)) {
        _pending = null;
      }
    }
    if (next.text != text || next.isComposingRangeValid) {
      _finishReset();
    }
    if (usesGtk && next.isComposingRangeValid && !next.composing.isCollapsed) {
      _before ??= value;
    } else if (!_emptyPreedit(next, _before)) {
      _before = null;
    }
    super.value = next;
  }

  // GTK simple empties the preedit before committing its replacement.
  // With text selected this looks like a deletion. It is part of the
  // same composition, not an edit to send to a peer.
  bool _emptyPreedit(TextEditingValue next, TextEditingValue? before) {
    if (before == null || before.selection.isCollapsed) return false;
    final range = before.selection;
    return next.selection.isCollapsed &&
        next.selection.start == range.start &&
        next.text == before.text.replaceRange(range.start, range.end, '');
  }

  @override
  void clearComposing() {
    _finishReset();
    if (_before case final before?) {
      value = before;
    } else {
      super.clearComposing();
    }
  }

  @override
  void dispose() {
    _finishReset();
    super.dispose();
  }

  void _finishReset() {
    if (_restore != null) _ending = null;
  }

  // GTK simple resets the cursor to the start of the selection. IBus
  // first sends an empty preedit with the preview's old cursor offset.
  // Undo either move before releasing the next key.
  Future<void> _resetGtk() => _pending == null ? _asked = _askGtk() : _asked!;

  Future<void> _askGtk() async {
    final preview = value;
    final before = _before;
    // Sending the old draft to GTK now can overwrite the commit when
    // IBus hides the preedit. Keep the composing range until reset.
    final reset = _pending = _Reset(before, preview);
    final String? result;
    try {
      result = await keyFence.send('reset');
      if (_pending != reset) return;
    } finally {
      if (_pending == reset) _pending = null;
    }
    if (before == null) return;
    if (result == 'committed' && preview.isComposingRangeValid) {
      // Flutter may have detached the client before the final edit.
      // A chat keeps its draft controller; a note owns and disposes it.
      final committed = TextEditingValue(
        text: preview.text,
        selection: TextSelection.collapsed(offset: preview.composing.end),
      );
      if (hasListeners) {
        value = committed;
      } else {
        onDetachedCommit?.call(committed);
      }
    } else if (hasListeners) {
      value = before;
      if (result == 'ending' &&
          !selection.isCollapsed &&
          _focusedDraft == this) {
        _ending = _Ending(this, selection);
      }
    }
  }

  void _endPreedit({bool applied = false}) {
    // IBus can collapse the selection a second time when its daemon
    // hides the preedit, even after gtk_im_context_reset has returned.
    final restored = _restore?.selection;
    if (applied) {
      _restore?.phase = _Hide.waiting;
    } else {
      _finishReset();
    }
    if (restored != null &&
        selection.isCollapsed &&
        selection.start == restored.start) {
      selection = restored;
    } else if (_before != null && value.composing.isCollapsed) {
      clearComposing();
    }
  }
}

TextEditingController? get focusedController => primaryFocus?.context
    ?.findAncestorWidgetOfExactType<EditableText>()
    ?.controller;

DraftController? get _focusedDraft {
  final c = focusedController;
  return c is DraftController ? c : null;
}

/// Leave Backspace to the IM. Flutter's delete action would edit the
/// preview in the field while GTK kept composing the original candidate.
bool editsPreedit(TextEditingController controller, KeyEvent event) =>
    event.logicalKey == LogicalKeyboardKey.backspace &&
    controller is DraftController &&
    controller.beforePreedit != null;

/// Enter in a text that is not being composed by an input method.
bool isEnter(TextEditingController controller, KeyEvent event) =>
    event is! KeyUpEvent &&
    (event.logicalKey == LogicalKeyboardKey.enter ||
        event.logicalKey == LogicalKeyboardKey.numpadEnter) &&
    !controller.value.composing.isValid;

/// Enter sends and Shift+Enter makes a line, in every text that is sent.
/// A held Enter sends once; its repeats must not add line breaks.
KeyEventResult enterSends(KeyEvent event, void Function() send) {
  if (HardwareKeyboard.instance.isShiftPressed) return KeyEventResult.ignored;
  if (event is KeyDownEvent) send();
  return KeyEventResult.handled;
}

/// GTK shares one input context between all the view's text clients.
/// Send this even for changes not triggered by keys, such as a click.
/// Completes when the last word is in the draft that it belongs to.
Future<void> resetPreedit() {
  if (!usesGtk) return Future.value();
  // An IM can keep the same preedit open indefinitely. A new reset
  // supersedes any outstanding selection restore, even on an idle reply.
  _ending = null;
  // Focus can change again while the first reset is still committing
  // into the old draft. An idle reply must not release the next key.
  final previous = _reset;
  final Future<void> reset =
      _focusedDraft?._resetGtk() ?? keyFence.send('reset');
  return _reset = previous == null
      ? reset
      : Future.wait<void>([previous, reset]);
}

/// The answer that GTK still owes, if any. Unlike [resetPreedit] this can be
/// asked while the field with the keyboard leaves the screen.
Future<void>? get preeditReset => _reset;

/// The destination may not exist until the next build. Wait for its
/// focus request, including any made in a post-frame callback, before
/// the engine is asked to edit the new field.
void movingKeyboard() {
  resetPreedit();
  _moving = SchedulerBinding.instance.endOfFrame;
}

/// Don't let the next GTK key (in particular Return) overtake the
/// clipboard reply or a text paste that replaces the selection.
void pasting(Future<void> paste) {
  _paste = paste;
}

/// Each Linux key press is followed by a fence. Ordinary typing and
/// submission need only message ordering, not one frame per keystroke.
void answerKeyFence() => keyFence.setMessageHandler((message) async {
  if (message == 'focus-out') resetPreedit();
  if (message == 'preedit-empty') {
    final ending = _ending;
    if (ending != null && ending.owner.selection == ending.selection) {
      ending.phase = _Hide.applying;
    }
    return 'ok';
  }
  if (message == 'preedit-applied') {
    _ending?.owner._endPreedit(applied: true);
    return 'ok';
  }
  if (message == 'preedit-end') {
    // An empty preedit not followed by a commit cancelled the replacement.
    (_ending?.owner ?? _focusedDraft)?._endPreedit();
    return 'ok';
  }
  while (_moving != null || _reset != null || _paste != null) {
    final paste = _paste;
    _paste = null;
    if (paste != null) await paste;
    final frame = _moving;
    _moving = null;
    if (frame != null) {
      await frame;
      FocusManager.instance.applyFocusChangesIfNeeded();
    }
    final reset = _reset;
    _reset = null;
    if (reset != null) await reset;
  }
  return 'ok';
});
