import 'package:flutter/material.dart' hide Row;
import 'package:flutter/material.dart' as m show Row;
import 'package:flutter/services.dart' show Clipboard, ClipboardData;

import '../core/links.dart';
import '../core/protocol.dart'
    show NoteAlternative, NoteBudget, Selection, localMember;
import 'ident.dart';
import 'markdown_view.dart';
import 'notes_editor.dart';
import 'notes_sync.dart';
import 'pane.dart' show Glyph;
import 'sidebar.dart' show Pressable;
import 'theme.dart';

/// The narrowest pane that shows a note's source and how it reads side
/// by side.  A narrower one shows either, with a button to change.
const double previewWidth = 720;

/// What a pane shows of a shared note, under its header: how the text
/// stands, who it is shared with and who else is in it, its Markdown
/// source to write in and the same text as it reads (W04, P05).
///
/// It draws [state] and reports what the person does as [NotesEvent]s;
/// everything it says of the note is decided by [notesStep].
class NoteView extends StatelessWidget {
  const NoteView({
    super.key,
    required this.state,
    required this.onEvent,
    required this.audience,
    this.draftError,
    this.online = true,
    this.budget,
    this.current,
    this.predecessor,
    this.onContinue,
    this.onHide,
    this.hidden = false,
    this.onLeave,
    this.memberName = _same,
    this.editorLabels,
    this.onLink,
    this.onNote,
    this.focusNode,
    this.canType,
    this.passTyping,
    this.autofocus = false,
  });

  final NotesSync state;
  final String? draftError;
  final bool online;
  final NoteBudget? budget;
  final String? current;
  final String? predecessor;
  final VoidCallback? onContinue;
  final VoidCallback? onHide;
  final bool hidden;
  final void Function(NotesEvent) onEvent;

  /// What the chat the note is shared with is called, if still listed.
  final String? audience;

  /// Escape from the active, unavailable note to chat.
  final VoidCallback? onLeave;

  /// What a member is called.
  final String Function(String member) memberName;
  final List<String>? editorLabels;

  /// A link in the note was chosen: to a web page, or to another note
  /// of the same chat by its id.
  final void Function(Uri)? onLink;
  final void Function(String id)? onNote;

  /// The node that has the keyboard while the person writes here.
  final FocusNode? focusNode;
  final bool Function()? canType;
  final bool Function(TextEditingValue)? passTyping;
  final bool autofocus;

  static String _same(String member) => member;

  @override
  Widget build(BuildContext context) =>
      LayoutBuilder(builder: (context, box) => _NoteLayout(this, box));
}

/// Give the pane its measured width as an input so a width change
/// reaches the same state that handles the preview button.
class _NoteLayout extends StatefulWidget {
  const _NoteLayout(this.view, this.box);

  final NoteView view;
  final BoxConstraints box;
  bool get wide => box.maxWidth >= previewWidth;

  @override
  State<_NoteLayout> createState() => _NoteLayoutState();
}

enum _Mode { write, split, preview }

/// A short save and handoff look the same as idle. Only a sustained
/// wait changes the glyph. Exact receipts remain available throughout.
class _SaveIndicator extends StatelessWidget {
  const _SaveIndicator({
    required this.label,
    required this.online,
    required this.waiting,
  });

  final String label;
  final bool online;
  final bool waiting;

  @override
  Widget build(BuildContext context) => Tooltip(
    message: label,
    excludeFromSemantics: true,
    child: TweenAnimationBuilder<double>(
      key: ValueKey(waiting),
      tween: Tween(begin: 0, end: waiting ? 1 : 0),
      duration: const Duration(seconds: 1),
      builder: (_, progress, _) => Padding(
        padding: const EdgeInsets.all(Lalia.gap),
        child: Glyph(
          !online
              ? Icons.cloud_off_outlined
              : progress == 1
              ? Icons.cloud_upload_outlined
              : Icons.cloud_outlined,
          color: progress == 1 ? Lalia.amber : Lalia.dim,
          size: 18,
        ),
      ),
    ),
  );
}

class _NoteLayoutState extends State<_NoteLayout> {
  _Mode? _choice;
  bool get previous => !note.unavailable && note.facts?.successor != null;
  _Mode get mode {
    final choice = _choice ?? (previous ? _Mode.preview : _Mode.split);
    return !widget.wide && choice == _Mode.split ? _Mode.write : choice;
  }

  // Confirm the exact copy, never whatever happens to occupy its slot
  // when the person answers.
  String? _discarding;

  NoteView get view => widget.view;
  NotesSync get note => view.state;

  @override
  void didUpdateWidget(_NoteLayout oldWidget) {
    super.didUpdateWidget(oldWidget);
    // Widening ends preview-only mode. Do not hide the editor again
    // under someone typing when the pane narrows.
    final before = oldWidget.view.state;
    final changed = before.chat != note.chat || before.id != note.id;
    final wasPrevious = !before.unavailable && before.facts?.successor != null;
    if (changed || wasPrevious != previous) {
      _choice = null;
    } else if (!previous &&
        !oldWidget.wide &&
        widget.wide &&
        mode == _Mode.preview) {
      _show(_Mode.split);
    }
    if (changed || !note.kept.contains(_discarding)) {
      _discarding = null;
    }
  }

  /// Does what a button that then goes away was pressed for, and gives
  /// the keyboard back to the note, so that it is not left nowhere.
  void _choose(NotesEvent event) {
    view.onEvent(event);
    view.focusNode?.requestFocus();
  }

  /// The preview and the source share a focus node. If the preview
  /// already had focus, mounting the field gives it no focus change
  /// to open its input connection. Ask the new field directly, only
  /// while this note still has the keyboard. A focused descendant
  /// (e.g. a checkbox) leaving the tree gives a normal focus change.
  void _show(_Mode next) {
    final reading = mode == _Mode.preview;
    _choice = next;
    if (!reading || next == _Mode.preview) return;
    final node = view.focusNode;
    if (node == null || !node.hasPrimaryFocus) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !node.hasPrimaryFocus) return;
      node.context
          ?.findAncestorStateOfType<EditableTextState>()
          ?.requestKeyboard();
    });
  }

  Widget _modes() => Container(
    padding: const EdgeInsets.all(2),
    decoration: BoxDecoration(
      color: Lalia.panel,
      border: Border.all(color: Lalia.line),
      borderRadius: BorderRadius.circular(Lalia.radius + 2),
    ),
    child: Wrap(
      children: [
        for (final (value, name, hint) in [
          (_Mode.write, note.canType ? 'Write' : 'Source', 'Show source'),
          if (widget.wide) (_Mode.split, 'Split', 'Show source and preview'),
          (_Mode.preview, 'Preview', 'Show preview'),
        ])
          Pressable(
            identifier: ident(
              value == _Mode.preview ? 'note-toggle' : 'note-${value.name}',
              note.chat,
              note.id,
            ),
            label: hint,
            tooltip: true,
            selected: mode == value,
            radius: Lalia.radius,
            onTap: () => setState(() => _show(value)),
            child: Container(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
              decoration: BoxDecoration(
                color: mode == value ? Lalia.accentTint : null,
                borderRadius: BorderRadius.circular(Lalia.radius),
              ),
              child: Text(
                name,
                style: TextStyle(
                  fontSize: 14,
                  fontWeight: FontWeight.w600,
                  color: mode == value ? Lalia.accent : Lalia.soft,
                ),
              ),
            ),
          ),
      ],
    ),
  );

  Widget _editors() {
    final here = {
      for (final other in note.facts?.selections ?? const <Selection>[])
        other.member,
    };
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Tooltip(
        message: 'Editors · ${view.audience ?? note.chat}',
        child: Wrap(
          spacing: Lalia.gap,
          children: [
            for (final editor in view.editorLabels ?? note.editors)
              Semantics(
                identifier: ident('note-editor', note.chat, note.id, editor),
                container: true,
                child: Text(
                  view.editorLabels == null ? view.memberName(editor) : editor,
                  semanticsLabel: here.contains(editor)
                      ? '${view.memberName(editor)}, here now'
                      : null,
                  style: TextStyle(
                    fontSize: 13,
                    color: Lalia.nick(
                      editor,
                      local: view.editorLabels == null && editor == localMember,
                    ),
                    fontWeight: here.contains(editor) ? FontWeight.bold : null,
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final local = note.unavailable || note.facts?.saved == false;
    final doc = note.unavailable ? null : note.facts;
    final recovery = doc?.recoveryText;
    final recoveryOnly = doc?.recoveryOnly == true;
    final supplied = doc?.alternatives ?? const <NoteAlternative>[];
    final alternatives = supplied.length > 8
        ? supplied.sublist(0, 8)
        : supplied;
    final omitted =
        (doc?.alternativesOmitted ?? 0) + supplied.length - alternatives.length;
    final hasCopies =
        recovery != null || alternatives.isNotEmpty || note.conflict;
    final warnings = [
      if (view.budget?.omitted == true)
        'Some notes are not shown because a note limit was reached.',
      if (previous && (note.conflict || recovery != null))
        'This note moved; reapply your changes.',
      if (!previous &&
          !recoveryOnly &&
          view.onContinue == null &&
          view.budget?.full == true)
        'General’s note history is full. All notes are read only. Copy the text to keep working elsewhere.',
      if (doc?.disputed == true)
        'Disputed note. '
            '${note.canType ? 'You can edit the shared text.' : 'The shared text is read only.'} '
            'Conflicting edits with the same author and sequence number '
            'are kept separate${alternatives.isEmpty ? '' : ' below'}.',
      if (omitted > 0)
        '$omitted more ${omitted == 1 ? 'alternative' : 'alternatives'} not shown.',
      if (recoveryOnly)
        'This note is no longer in the shared list. Your last edit is available on this device.'
      else if (doc?.incomplete == true)
        'This note may be incomplete. Some edits could not be applied '
            'because earlier edits are missing or a limit was reached.',
    ];
    final (statusKind, message) = note.status;
    final label = local && view.draftError != null
        ? '$message\n${view.draftError}'
        : view.draftError ?? message;
    final kind = view.draftError == null ? statusKind : NoteStatus.notice;
    final quiet = kind != NoteStatus.notice && kind != NoteStatus.readOnly;
    Widget named(String kind, Widget child, [String? more]) => Semantics(
      identifier: ident(kind, note.chat, note.id, more),
      container: true,
      child: child,
    );
    final source = NotesEditor(
      state: note,
      onEvent: view.onEvent,
      focusNode: view.focusNode,
      canType: view.canType,
      passTyping: view.passTyping,
      autofocus: view.autofocus,
    );
    final reading = named(
      'note-preview',
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: Lalia.pad),
        child: MarkdownView(
          source: note.text,
          id: noteLink(note.chat, note.id),
          // A box ticked where the note reads is a character typed
          // where it is written.
          onEdit: note.canType
              ? (change) => view.onEvent(
                  Typed(
                    change.apply(note.text),
                    note.selBase,
                    note.selExtent,
                    drawn: note.version,
                    from: note.text,
                  ),
                )
              : null,
          onLink: view.onLink,
          onDoc: view.onNote,
        ),
      ),
    );
    const detail = TextStyle(fontSize: 13, color: Lalia.soft);
    Widget copyText(String text) => Padding(
      padding: const EdgeInsets.fromLTRB(Lalia.pad, 0, Lalia.pad, Lalia.pad),
      child: SelectableText(
        text,
        style: Lalia.document.copyWith(fontSize: 14, color: Lalia.text),
      ),
    );
    const divider = BoxDecoration(
      color: Lalia.panelRaised,
      border: Border(left: BorderSide(color: Lalia.amber, width: 3)),
    );
    Widget copyButton(String text, String tooltip) => IconButton(
      tooltip: tooltip,
      onPressed: () => Clipboard.setData(ClipboardData(text: text)),
      icon: const Glyph(Icons.copy, size: 18),
    );
    // The core retains these copies. They are never drafts to retry or
    // discard. Keep their text literal, even when it contains Markdown.
    Widget readOnlyCopy({
      String? eventId,
      required String title,
      String? description,
      required String? text,
      required String tooltip,
    }) => Container(
      key: ValueKey(eventId),
      decoration: divider,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: Lalia.pad),
            child: m.Row(
              children: [
                Expanded(
                  child: Text(
                    title,
                    style: detail.copyWith(color: Lalia.amber),
                  ),
                ),
                if (text != null)
                  if (recoveryOnly && eventId == null)
                    named('note-copy', copyButton(text, tooltip))
                  else
                    copyButton(text, tooltip),
              ],
            ),
          ),
          if (description != null)
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: Lalia.pad),
              child: Text(description, style: detail),
            ),
          if (text != null)
            copyText(text)
          else
            const Padding(
              padding: EdgeInsets.all(Lalia.pad),
              child: Text(
                'Text unavailable. Earlier edits are missing.',
                style: detail,
              ),
            ),
        ],
      ),
    );
    Widget recoveryCopy(String text) => named(
      'note-recovery',
      readOnlyCopy(
        title: 'Unmerged local edit',
        text: text,
        tooltip: 'Copy recovery text',
      ),
    );
    Widget alternativeCopy(NoteAlternative entry, int number) => named(
      'note-alternative',
      readOnlyCopy(
        eventId: entry.eventId,
        title: 'Disputed alternative $number · Read only',
        description:
            'Author: ${view.memberName(entry.endpoint)}\nEvent ID: ${entry.eventId}',
        text: entry.text,
        tooltip: 'Copy disputed alternative $number',
      ),
      entry.eventId,
    );
    // Text of the person's that could not be made a change to the
    // note: never sent, shown whole to copy from until they let it go.
    Widget copy(String text, int index) => named(
      'note-kept',
      Container(
        decoration: divider,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(Lalia.pad, 4, Lalia.pad, 0),
              child: _discarding == text && view.draftError == null
                  ? Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        const Text(
                          'Discard this unsent copy? This cannot be undone.',
                          style: detail,
                        ),
                        Wrap(
                          children: [
                            named(
                              'note-cancel-discard',
                              TextButton(
                                onPressed: () =>
                                    setState(() => _discarding = null),
                                child: const Text('Keep copy'),
                              ),
                            ),
                            named(
                              'note-confirm-discard',
                              TextButton(
                                onPressed: () => _choose(Discard(text)),
                                child: const Text('Discard copy'),
                              ),
                            ),
                          ],
                        ),
                      ],
                    )
                  : Wrap(
                      alignment: WrapAlignment.spaceBetween,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: [
                        Text(
                          'Unsent copy',
                          style: detail.copyWith(color: Lalia.amber),
                        ),
                        copyButton(text, 'Copy unsent text'),
                        named(
                          'note-discard',
                          TextButton(
                            onPressed: view.draftError == null
                                ? () => setState(() => _discarding = text)
                                : null,
                            child: const Text('Discard'),
                          ),
                          index == 0 ? null : '$index',
                        ),
                      ],
                    ),
            ),
            copyText(text),
          ],
        ),
      ),
      index == 0 ? null : '$index',
    );
    Widget copies() => ListView.builder(
      shrinkWrap: !recoveryOnly,
      itemCount:
          note.kept.length + alternatives.length + (recovery == null ? 0 : 1),
      itemBuilder: (context, index) {
        if (recovery != null) {
          if (index == 0) return recoveryCopy(recovery);
          index--;
        }
        if (index < note.kept.length) return copy(note.kept[index], index);
        index -= note.kept.length;
        return alternativeCopy(alternatives[index], index + 1);
      },
    );
    final showEditors =
        doc != null && !recoveryOnly && !previous && note.editors.isNotEmpty;
    final receipt = Semantics(
      identifier: ident('note-status', note.chat, note.id),
      container: true,
      liveRegion: !quiet,
      label: quiet ? label : null,
      child: quiet
          ? _SaveIndicator(
              label: label,
              online: view.online,
              waiting: kind != NoteStatus.saved,
            )
          : Text(
              previous && kind == NoteStatus.readOnly
                  ? 'Previous version · $label'
                  : label,
              style: kind == NoteStatus.readOnly
                  ? detail
                  : detail.copyWith(color: Lalia.problem),
            ),
    );
    // A wrapped warning must leave room to type, even with large text
    // and the keyboard up. Keep all of it reachable.
    Widget status({required Widget child}) => ConstrainedBox(
      constraints: BoxConstraints(
        maxHeight: widget.box.maxHeight * (hasCopies ? .5 : .6),
      ),
      child: SingleChildScrollView(
        child: Container(
          constraints: const BoxConstraints(minHeight: 34),
          padding: const EdgeInsets.symmetric(horizontal: Lalia.pad),
          decoration: const BoxDecoration(
            border: Border(bottom: BorderSide(color: Lalia.line)),
          ),
          child: child,
        ),
      ),
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        status(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Wrap(
                spacing: Lalia.gap,
                alignment: WrapAlignment.spaceBetween,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  if (previous || recoveryOnly)
                    receipt
                  else
                    Padding(
                      padding: const EdgeInsets.symmetric(vertical: 4),
                      child: _modes(),
                    ),
                  Wrap(
                    spacing: 4,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      if (showEditors && widget.wide) _editors(),
                      if (!previous && !recoveryOnly) receipt,
                      if (previous)
                        named(
                          'note-toggle',
                          IconButton(
                            tooltip: mode == _Mode.preview
                                ? 'Show source'
                                : 'Show preview',
                            onPressed: () => setState(() {
                              _choice = mode == _Mode.preview
                                  ? _Mode.write
                                  : _Mode.preview;
                            }),
                            icon: Glyph(
                              mode == _Mode.preview
                                  ? Icons.code
                                  : Icons.visibility_outlined,
                              size: 18,
                            ),
                          ),
                        ),
                      if (!recoveryOnly &&
                          (!note.editable || note.stopped || note.paused))
                        named('note-copy', copyButton(note.text, 'Copy text')),
                      if (view.current case final current?)
                        OutlinedButton(
                          onPressed: () => view.onNote?.call(current),
                          child: const Text('Open current'),
                        ),
                      if (note.stuck && view.draftError == null)
                        named(
                          'note-retry',
                          OutlinedButton(
                            onPressed: () => _choose(const SendAgain()),
                            child: const Text('Retry'),
                          ),
                        ),
                      if (view.onHide case final hide?)
                        PopupMenuButton<void>(
                          tooltip: 'Note options',
                          icon: const Glyph(Icons.more_vert, size: 18),
                          itemBuilder: (_) => [
                            if (!recoveryOnly)
                              PopupMenuItem(
                                onTap: () => Clipboard.setData(
                                  ClipboardData(
                                    text: noteLink(note.chat, note.id),
                                  ),
                                ),
                                child: const Text('Copy note link'),
                              ),
                            if (view.predecessor case final id?
                                when !recoveryOnly)
                              PopupMenuItem(
                                onTap: () => view.onNote?.call(id),
                                child: const Text('Previous version'),
                              ),
                            if (!previous)
                              PopupMenuItem(
                                onTap: hide,
                                child: named(
                                  'note-hide',
                                  Text(
                                    view.hidden
                                        ? 'Show in sidebar'
                                        : 'Hide from sidebar on this device',
                                  ),
                                ),
                              ),
                          ],
                        ),
                    ],
                  ),
                ],
              ),
              if (showEditors && !widget.wide) _editors(),
              if (view.budget case final budget?
                  when !note.unavailable && !recoveryOnly && !previous) ...[
                if (budget.documents == 0)
                  const Text('Note list full', style: detail)
                else if (budget.accountDocuments == 0)
                  const Text('Account note limit reached', style: detail),
                if (view.onContinue case final proceed?)
                  Container(
                    decoration: divider,
                    padding: const EdgeInsets.symmetric(
                      horizontal: Lalia.gap,
                      vertical: 4,
                    ),
                    child: Wrap(
                      spacing: Lalia.gap,
                      alignment: WrapAlignment.spaceBetween,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: [
                        Tooltip(
                          message: budget.full
                              ? 'Note history full'
                              : 'Up to ${budget.events} edits left across all notes',
                          child: Text(
                            'General’s note history is ${budget.full ? 'full' : 'almost full'}. '
                            'Continuing all notes leaves offline edits behind.',
                            style: detail.copyWith(color: Lalia.amber),
                          ),
                        ),
                        FilledButton(
                          onPressed: proceed,
                          child: const Text('Continue notes'),
                        ),
                      ],
                    ),
                  ),
              ],
              for (final warning in warnings)
                Semantics(
                  liveRegion: true,
                  child: Text(
                    warning,
                    style: detail.copyWith(color: Lalia.amber),
                  ),
                ),
              if (note.sharingNotice case final notice?)
                Semantics(liveRegion: true, child: Text(notice, style: detail)),
              if (view.onLeave case final leave?)
                named(
                  'note-leave',
                  TextButton(
                    onPressed: leave,
                    child: Text(
                      view.audience == null
                          ? 'Esc · Find a chat'
                          : 'Esc · Go to ${view.audience}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                ),
            ],
          ),
        ),
        // Keep the source in the same slot when a move or resize adds
        // or removes the preview. Recreating a focused field leaves
        // its focus node in place but closes its text input connection.
        if (recoveryOnly)
          Expanded(child: copies())
        else ...[
          Expanded(
            child: previous || mode == _Mode.preview
                ? Focus(
                    focusNode: view.focusNode,
                    child: mode == _Mode.preview
                        ? reading
                        : SingleChildScrollView(
                            padding: const EdgeInsets.all(Lalia.pad),
                            child: SelectableText(
                              note.text,
                              style: Lalia.document,
                            ),
                          ),
                  )
                : m.Row(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      Expanded(child: source),
                      if (mode == _Mode.split) ...[
                        const VerticalDivider(width: 1, color: Lalia.line),
                        Expanded(child: reading),
                      ],
                    ],
                  ),
          ),
          if (hasCopies)
            ConstrainedBox(
              // Leave the editor at least a quarter of the pane even when
              // the warnings above use half. Short copies hug the bottom.
              constraints: BoxConstraints(maxHeight: widget.box.maxHeight / 4),
              child: copies(),
            ),
        ],
      ],
    );
  }
}
