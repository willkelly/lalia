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
    this.budget,
    this.current,
    this.onContinue,
    this.onHide,
    this.hidden = false,
    this.onLeave,
    this.memberName = _same,
    this.onLink,
    this.onNote,
    this.focusNode,
    this.canType,
    this.passTyping,
    this.autofocus = false,
  });

  final NotesSync state;
  final String? draftError;
  final NoteBudget? budget;
  final String? current;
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

class _NoteLayoutState extends State<_NoteLayout> {
  /// Which of the two a narrow pane shows.
  bool _reading = false;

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
    if (!oldWidget.wide && widget.wide && _reading) _showSource();
    final before = oldWidget.view.state;
    if (before.chat != note.chat ||
        before.id != note.id ||
        !note.kept.contains(_discarding)) {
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
  void _showSource() {
    _reading = false;
    final node = view.focusNode;
    if (node == null || !node.hasPrimaryFocus) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !node.hasPrimaryFocus) return;
      node.context
          ?.findAncestorStateOfType<EditableTextState>()
          ?.requestKeyboard();
    });
  }

  void _toggle() {
    if (_reading) {
      setState(_showSource);
    } else {
      setState(() => _reading = true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final wide = widget.wide;
    final local = note.unavailable || note.facts?.saved == false;
    final doc = note.unavailable ? null : note.facts;
    final recovery = doc?.recoveryText;
    final recoveryOnly = doc?.recoveryOnly == true;
    final moved = doc?.successor != null;
    final copySource = recoveryOnly ? recovery : note.text;
    final supplied = doc?.alternatives ?? const <NoteAlternative>[];
    final alternatives = supplied.length > 8
        ? supplied.sublist(0, 8)
        : supplied;
    final omitted =
        (doc?.alternativesOmitted ?? 0) + supplied.length - alternatives.length;
    final hasCopies = recovery != null || alternatives.isNotEmpty;
    final warnings = [
      if (view.budget?.omitted == true)
        'Some notes are not shown because a note limit was reached.',
      if (moved)
        note.conflict || recovery != null
            ? 'This note moved; reapply your changes.'
            : 'This is a previous version. It is read only.'
      else if (view.onContinue != null)
        'Continue all General notes with their current shared text. Offline edits will need to be reapplied.'
      else if (view.budget?.full == true)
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
    final problem =
        note.unavailable ||
        view.draftError != null ||
        note.label.startsWith('Not shared') ||
        note.label.startsWith('Too long');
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
      padding: const EdgeInsets.all(Lalia.pad),
      child: SelectableText(
        text,
        style: Lalia.document.copyWith(fontSize: 14, color: Lalia.text),
      ),
    );
    const divider = BoxDecoration(
      border: Border(top: BorderSide(color: Lalia.line)),
    );
    // The core retains these copies. They are never drafts to retry or
    // discard. Keep their text literal, even when it contains Markdown.
    Widget readOnlyCopy({
      String? eventId,
      required String title,
      required String description,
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
                Expanded(child: Text(title, style: detail)),
                if (text != null)
                  IconButton(
                    tooltip: tooltip,
                    onPressed: () =>
                        Clipboard.setData(ClipboardData(text: text)),
                    icon: const Glyph(Icons.copy, size: 18),
                  ),
              ],
            ),
          ),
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
        title: moved ? 'Unsaved draft' : 'Local recovery text',
        description: moved
            ? 'Your last edit was not included. This copy stays on this device.'
            : recoveryOnly
            ? 'Read only. This copy stays on this device.'
            : 'This edit isn’t in the shared text. This copy stays on this '
                  'device and won’t be sent.',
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
                          note.canType
                              ? 'Unsent copy. Copy what you need into the note.'
                              : 'Unsent copy. This note is read only.',
                          style: detail,
                        ),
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
    final here = {
      for (final other in note.facts?.selections ?? const <Selection>[])
        other.member,
    };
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
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              m.Row(
                children: [
                  Expanded(
                    child: Wrap(
                      spacing: 16,
                      runSpacing: 2,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: [
                        Semantics(
                          identifier: ident('note-status', note.chat, note.id),
                          container: true,
                          liveRegion: true,
                          child: Text(
                            local && view.draftError != null
                                ? '${note.label}\n${view.draftError}'
                                : view.draftError ?? note.label,
                            maxLines: local ? null : 1,
                            overflow: local
                                ? TextOverflow.clip
                                : TextOverflow.ellipsis,
                            style: TextStyle(
                              fontSize: 13,
                              color: problem ? Lalia.problem : Lalia.soft,
                            ),
                          ),
                        ),
                        if (!note.unavailable && !recoveryOnly)
                          Wrap(
                            spacing: 8,
                            children: [
                              Text(
                                'Shared with ${view.audience ?? note.chat} · Editors:',
                                style: detail,
                              ),
                              for (final editor in note.editors)
                                named(
                                  'note-editor',
                                  Text(
                                    view.memberName(editor),
                                    semanticsLabel: here.contains(editor)
                                        ? '${view.memberName(editor)}, here now'
                                        : null,
                                    style: detail.copyWith(
                                      color: Lalia.nick(
                                        editor,
                                        local: editor == localMember,
                                      ),
                                      fontWeight: here.contains(editor)
                                          ? FontWeight.bold
                                          : null,
                                    ),
                                  ),
                                  editor,
                                ),
                            ],
                          ),
                      ],
                    ),
                  ),
                  // The text is kept until it is shared: sent again when
                  // the person says so, and never on its own.
                  if (note.stuck && view.draftError == null)
                    named(
                      'note-retry',
                      TextButton(
                        onPressed: () => _choose(const SendAgain()),
                        child: const Text('Retry'),
                      ),
                    ),
                  if (!wide && !recoveryOnly)
                    named(
                      'note-toggle',
                      IconButton(
                        tooltip: _reading ? 'Show source' : 'Show preview',
                        color: Lalia.soft,
                        onPressed: _toggle,
                        icon: Glyph(
                          _reading ? Icons.edit_note : Icons.visibility,
                          size: 18,
                        ),
                      ),
                    ),
                  if (view.onHide case final hide?)
                    named(
                      'note-hide',
                      IconButton(
                        tooltip: view.hidden
                            ? 'Show in sidebar'
                            : 'Hide from sidebar on this device',
                        onPressed: hide,
                        icon: Glyph(
                          view.hidden
                              ? Icons.visibility
                              : Icons.visibility_off_outlined,
                          size: 16,
                        ),
                      ),
                    ),
                ],
              ),
              if (copySource != null &&
                  (!note.editable || note.stopped || note.paused))
                named(
                  'note-copy',
                  TextButton(
                    onPressed: () =>
                        Clipboard.setData(ClipboardData(text: copySource)),
                    child: const Text('Copy text'),
                  ),
                ),
              if (view.current case final current?)
                TextButton(
                  onPressed: () => view.onNote?.call(current),
                  child: const Text('Open current note'),
                ),
              if (view.budget case final budget?
                  when !note.unavailable && !recoveryOnly && !moved)
                Tooltip(
                  message: [
                    'Remaining across General: ${budget.documents} new notes · '
                        '${budget.events} edits · ${budget.bytes} bytes · ${budget.operations} operations',
                    if (budget.accountDocuments case final left?)
                      'Your account: $left new notes left',
                  ].join('\n'),
                  child: Text(
                    '${budget.documents == 0
                        ? 'Note list full'
                        : budget.accountDocuments == 0
                        ? 'Account note limit reached'
                        : 'General'} · '
                    '${budget.full ? 'Edit limit reached' : 'Up to ${budget.events} edits left across all notes'}',
                    style: detail,
                  ),
                ),
              for (final warning in warnings)
                Semantics(
                  liveRegion: true,
                  child: Text(
                    warning,
                    style: detail.copyWith(color: Lalia.amber),
                  ),
                ),
              if (view.onContinue case final proceed?)
                TextButton(
                  onPressed: proceed,
                  child: const Text('Continue notes'),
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
        if (!recoveryOnly)
          Expanded(
            flex: 2,
            child: _reading
                ? Focus(focusNode: view.focusNode, child: reading)
                : m.Row(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      Expanded(child: source),
                      if (wide) ...[
                        const VerticalDivider(width: 1, color: Lalia.line),
                        Expanded(child: reading),
                      ],
                    ],
                  ),
          ),
        if (note.conflict || hasCopies)
          Flexible(
            flex: hasCopies ? 2 : 1,
            child: ListView.builder(
              itemCount:
                  note.kept.length +
                  alternatives.length +
                  (recovery == null ? 0 : 1),
              itemBuilder: (context, index) {
                if (recovery != null) {
                  if (index == 0) return recoveryCopy(recovery);
                  index--;
                }
                if (index < note.kept.length) {
                  return copy(note.kept[index], index);
                }
                index -= note.kept.length;
                return alternativeCopy(alternatives[index], index + 1);
              },
            ),
          ),
      ],
    );
  }
}
