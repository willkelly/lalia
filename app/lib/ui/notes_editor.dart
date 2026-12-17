import 'package:flutter/material.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';

import '../core/protocol.dart' show Selection;
import 'ident.dart';
import 'key_fence.dart';
import 'note_figures.dart';
import 'notes_sync.dart';
import 'theme.dart';

/// The source of a shared note as a field to write in: Markdown as it
/// is typed, wrapped to the width there is.
///
/// It draws [state] and reports what the person does as [NotesEvent]s;
/// everything it shows is decided by [notesStep].  Where the other
/// editors are is drawn into the text in each one's colour.
class NotesEditor extends StatefulWidget {
  const NotesEditor({
    super.key,
    required this.state,
    required this.onEvent,
    this.focusNode,
    this.canType,
    this.passTyping,
    this.autofocus = false,
  });

  final NotesSync state;
  final void Function(NotesEvent) onEvent;

  /// The node that has the keyboard while the person writes here; the
  /// field's own unless given.
  final FocusNode? focusNode;

  /// In a browser, a report meant for the newly active item can
  /// arrive here before focus moves to it.
  final bool Function()? canType;
  final bool Function(TextEditingValue)? passTyping;
  final bool autofocus;

  @override
  State<NotesEditor> createState() => _NotesEditorState();
}

/// A text controller that also colours where other people are: what one
/// has selected, or for a caret the character it stands after.
class _Marked extends DraftController {
  List<Selection> others = const [];

  /// The run of [text] to colour for [other]: whole characters, inside
  /// the text, whatever the offsets are.
  (int, int) _run(Selection other) {
    int inside(int offset) {
      final at = offset.clamp(0, text.length);
      // Not between the parts of a character.
      return CharacterRange.at(text, at).stringBeforeLength;
    }

    final a = inside(other.anchor);
    final b = inside(other.head);
    if (a != b) return a < b ? (a, b) : (b, a);
    final before = CharacterRange.at(text, a);
    if (before.moveBack()) return (before.stringBeforeLength, a);
    final after = CharacterRange.at(text, a);
    return after.moveNext() ? (a, a + after.current.length) : (a, a);
  }

  @override
  TextSpan buildTextSpan({
    required BuildContext context,
    TextStyle? style,
    required bool withComposing,
  }) {
    final composing = withComposing && value.isComposingRangeValid
        ? value.composing
        : TextRange.empty;
    final runs = [for (final other in others) (_run(other), other.member)];
    final figures = noteFigures(text).toList();
    var next = 0;
    List<FontFeature>? features(int at) {
      while (next < figures.length && at >= figures[next].end) {
        next++;
      }
      return next < figures.length && at >= figures[next].start
          ? [figures[next].feature]
          : null;
    }

    // Where the colouring or the underline changes.
    final cuts = {
      0,
      text.length,
      for (final ((start, end), _) in runs) ...[start, end],
      for (final run in figures) ...[run.start, run.end],
      if (composing.isValid && composing.end <= text.length) ...[
        composing.start,
        composing.end,
      ],
    }.toList()..sort();
    return TextSpan(
      style: style,
      children: [
        for (var i = 0; i + 1 < cuts.length; i++)
          TextSpan(
            text: text.substring(cuts[i], cuts[i + 1]),
            style: TextStyle(
              fontFeatures: features(cuts[i]),
              backgroundColor: [
                for (final ((start, end), member) in runs)
                  if (cuts[i] >= start && cuts[i] < end)
                    Lalia.nick(member, local: false).withValues(alpha: 0.35),
              ].firstOrNull,
              decoration: cuts[i] >= composing.start && cuts[i] < composing.end
                  ? TextDecoration.underline
                  : null,
            ),
          ),
      ],
    );
  }
}

class _NotesEditorState extends State<NotesEditor> {
  final _controller = _Marked();
  FocusNode? _ownFocus;

  FocusNode get _focus =>
      widget.focusNode ?? (_ownFocus ??= FocusNode(debugLabel: 'note'));

  /// What the field held before its latest change.
  String _held = '';

  /// What an input method was composing when the person last changed
  /// the field, as a range of what the field held then.
  TextRange _composing = TextRange.empty;
  String _composedIn = '';

  /// Whether the field is being changed by [_onState], not the person.
  bool _pushing = false;
  bool _passed = false;

  /// The version of the state's text the field was last drawn with.
  int _drawn = -1;

  @override
  void initState() {
    super.initState();
    _onState();
    _controller.addListener(_onTyped);
  }

  @override
  void didUpdateWidget(NotesEditor old) {
    super.didUpdateWidget(old);
    _onState();
  }

  @override
  void dispose() {
    if (_controller.resettingPreedit) {
      // A chat can replace this note before GTK replies. Merge a confirmed
      // commit against the field the person saw, even if a peer has typed
      // since. Don't retain the editor or consult the new keyboard target.
      final report = widget.onEvent;
      final drawn = _drawn;
      final from = _held;
      _controller.onDetachedCommit = (edit) {
        final caret = edit.selection.extentOffset;
        report(Typed(edit.text, caret, caret, drawn: drawn, from: from));
      };
    }
    _controller.dispose();
    _ownFocus?.dispose();
    super.dispose();
  }

  /// Brings the field in line with the state.  While the text is the
  /// same the field is left alone, selection and all, so that it is
  /// never reset under the person's hands.  When the text has changed,
  /// what an input method is composing goes on being composed if it is
  /// still there in one piece.
  void _onState() {
    final s = widget.state;
    // The field is still editing the version under the GTK preview.
    // Merge any intervening remote edits against that version on commit,
    // just as for typing before a frame catches up.
    if (_controller.beforePreedit != null && s.canType && !_passed) return;
    _controller.others = s.others;
    final was = _controller.value;
    if (s.version != _drawn) {
      // The state is told which of its texts the field holds, once the
      // frame is drawn and before anything more can be typed.
      final version = _drawn = s.version;
      SchedulerBinding.instance.addPostFrameCallback((_) {
        if (mounted && _drawn == version) widget.onEvent(Drawn(version));
      });
    }
    if (!_passed && was.text == s.text) return;
    _passed = false;
    _held = s.text;
    final composing =
        _composedIn == s.field && _composing.isValid && !_composing.isCollapsed
        ? s.whole(_composing.start, _composing.end)
        : null;
    // What is being composed is from now on a part of this text.
    _composing = composing == null
        ? TextRange.empty
        : TextRange(start: composing.$1, end: composing.$2);
    _composedIn = s.text;
    _pushing = true;
    _controller.value = TextEditingValue(
      text: s.text,
      selection: TextSelection(
        baseOffset: s.selBase,
        extentOffset: s.selExtent,
      ),
      composing: _composing,
    );
    _pushing = false;
  }

  /// Reports a change to the field.  The state may have moved on since
  /// the field was drawn, so the report says what the field held.
  void _onTyped() {
    if (_pushing) return;
    if (widget.passTyping?.call(_controller.value) ?? false) {
      // Restore the selection too, even if the text did not change.
      _passed = true;
      return;
    }
    // Losing focus can clear an IME's composing range before this
    // field is redrawn. That report still contains the other pane's
    // text; only the redraw makes this controller ours again.
    if (_passed) return;
    if (_controller.beforePreedit != null) return;
    final s = widget.state;
    final from = _held;
    _held = _controller.text;
    _composing = _controller.value.composing;
    _composedIn = _held;
    final sel = _controller.selection;
    final base = sel.isValid ? sel.baseOffset : s.selBase;
    final extent = sel.isValid ? sel.extentOffset : s.selExtent;
    // The state is told even of a change it has no other use for, so
    // that it knows what the field holds.
    if (_controller.text == s.text &&
        _controller.text == s.field &&
        base == s.selBase &&
        extent == s.selExtent) {
      return;
    }
    widget.onEvent(
      Typed(_controller.text, base, extent, drawn: _drawn, from: from),
    );
  }

  /// Enter is a line break here and nothing else: no handler further
  /// up, such as one that sends a chat message, gets to see it, and the
  /// platform, which is told the key went unhandled, adds the line.
  KeyEventResult _onKey(FocusNode node, KeyEvent event) =>
      editsPreedit(_controller, event) ||
          event.logicalKey == LogicalKeyboardKey.enter ||
          event.logicalKey == LogicalKeyboardKey.numpadEnter
      ? KeyEventResult.skipRemainingHandlers
      : KeyEventResult.ignored;

  @override
  Widget build(BuildContext context) {
    final s = widget.state;
    // Undoing is the state's to do: it takes back what the person did
    // and leaves what anybody else has done since, which the field's
    // own history of its values cannot tell apart.
    return Actions(
      actions: {
        UndoTextIntent: CallbackAction<UndoTextIntent>(
          onInvoke: (_) => widget.onEvent(const Undo()),
        ),
        RedoTextIntent: CallbackAction<RedoTextIntent>(
          onInvoke: (_) => widget.onEvent(const Redo()),
        ),
      },
      child: _field(s),
    );
  }

  Widget _field(NotesSync s) {
    return Focus(
      canRequestFocus: false,
      skipTraversal: true,
      onKeyEvent: _onKey,
      child: Semantics(
        identifier: ident('note', s.chat, s.id),
        container: true,
        child: TextField(
          controller: _controller,
          focusNode: _focus,
          onTapOutside: (_) {},
          autofocus: widget.autofocus,
          // Refusing the edit, not making the field read-only, so that
          // the text can still be selected and copied; and Flutter's
          // web engine throws when a field's read-only state changes.
          inputFormatters: [
            TextInputFormatter.withFunction(
              (before, after) =>
                  (widget.canType?.call() ?? widget.state.canType)
                  ? after
                  : before,
            ),
          ],
          expands: true,
          maxLines: null,
          textAlignVertical: TextAlignVertical.top,
          keyboardType: TextInputType.multiline,
          textInputAction: TextInputAction.newline,
          style: Lalia.document.copyWith(fontSize: 14, color: Lalia.text),
          decoration: InputDecoration(
            border: InputBorder.none,
            contentPadding: const EdgeInsets.all(Lalia.pad),
            hintText: s.canType ? 'Write a note' : null,
            hintMaxLines: 1,
          ),
        ),
      ),
    );
  }
}
