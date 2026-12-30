import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/note_model.dart';
import 'key_fence.dart';
import 'theme.dart';

/// The text of a note as a field. [NoteModel] decides what it holds.
class NoteField extends StatefulWidget {
  const NoteField({super.key, required this.note, required this.onChanged});

  final NoteModel note;
  final VoidCallback onChanged;

  @override
  State<NoteField> createState() => _NoteFieldState();
}

class _NoteFieldState extends State<NoteField> {
  final _controller = DraftController();
  final _focus = FocusNode(debugLabel: 'note');
  NoteModel get _note => widget.note;
  int _drawn = -1;
  bool _pushing = false;

  @override
  void initState() {
    super.initState();
    _draw();
    _controller.addListener(_typed);
    _focus.addListener(_left);
  }

  @override
  void didUpdateWidget(NoteField old) {
    super.didUpdateWidget(old);
    _draw();
  }

  /// The field can go without a word from the person, with the keyboard in it.
  @override
  void deactivate() {
    if (_focus.hasFocus) resetPreedit();
    super.deactivate();
  }

  @override
  void dispose() {
    if (_controller.resettingPreedit) {
      // The note is closed before GTK has answered. Its last word still
      // belongs to this note.
      final note = _note, changed = widget.onChanged;
      _controller.onDetachedCommit = (edit) {
        final caret = edit.selection.extentOffset;
        note.typed(edit.text, caret, caret);
        note.end();
        changed();
      };
    }
    _focus.dispose();
    _controller.dispose();
    super.dispose();
  }

  void _draw() {
    if (_note.version == _drawn) return;
    _drawn = _note.version;
    _pushing = true;
    _controller.value = TextEditingValue(
      text: _note.text,
      selection: TextSelection(
        baseOffset: _note.selBase,
        extentOffset: _note.selExtent,
      ),
    );
    _pushing = false;
  }

  void _typed() {
    if (_pushing) return;
    final now = _controller.value;
    final at = now.selection.isValid
        ? now.selection
        : TextSelection(
            baseOffset: _note.selBase,
            extentOffset: _note.selExtent,
          );
    if (_controller.beforePreedit != null) {
      // GTK shows a word that it has not given to the app yet.
      _note.typed(_note.text, _note.selBase, _note.selExtent, composing: true);
    } else {
      _note.typed(
        now.text,
        at.baseOffset,
        at.extentOffset,
        composing: now.isComposingRangeValid && !now.composing.isCollapsed,
      );
      // The input method can finish a word after the keyboard has left.
      if (!_focus.hasFocus) _note.end();
    }
    _changed();
  }

  void _left() {
    if (_focus.hasFocus || _controller.beforePreedit != null) return;
    _note.end();
    _changed();
  }

  void _changed() {
    _draw();
    widget.onChanged();
  }

  void _step(void Function() step) {
    step();
    _changed();
  }

  /// Enter is a line here, and nobody further up sees it.
  KeyEventResult _onKey(FocusNode node, KeyEvent event) =>
      editsPreedit(_controller, event) ||
          event.logicalKey == LogicalKeyboardKey.enter ||
          event.logicalKey == LogicalKeyboardKey.numpadEnter
      ? KeyEventResult.skipRemainingHandlers
      : KeyEventResult.ignored;

  @override
  Widget build(BuildContext context) => Actions(
    // The field's own history would also take back what others wrote.
    actions: {
      UndoTextIntent: CallbackAction<UndoTextIntent>(
        onInvoke: (_) => _step(_note.undo),
      ),
      RedoTextIntent: CallbackAction<RedoTextIntent>(
        onInvoke: (_) => _step(_note.redo),
      ),
    },
    child: Focus(
      canRequestFocus: false,
      skipTraversal: true,
      onKeyEvent: _onKey,
      child: Semantics(
        identifier: 'note-text',
        container: true,
        child: TextField(
          controller: _controller,
          focusNode: _focus,
          autofocus: true,
          onTapOutside: (_) {},
          // The text of a closed field can still be selected and copied.
          inputFormatters: [
            TextInputFormatter.withFunction(
              (before, after) => _note.canType ? after : before,
            ),
          ],
          expands: true,
          maxLines: null,
          textAlignVertical: TextAlignVertical.top,
          keyboardType: TextInputType.multiline,
          textInputAction: TextInputAction.newline,
          style: Lalia.document.copyWith(
            fontSize: 14,
            color: Look.of(context).text,
          ),
          decoration: InputDecoration(
            border: InputBorder.none,
            contentPadding: const EdgeInsets.all(Lalia.pad),
            hintText: _note.canType ? 'Write a note' : null,
          ),
        ),
      ),
    ),
  );
}
