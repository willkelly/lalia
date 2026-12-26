import 'package:flutter/material.dart' hide Row;
import 'package:flutter/material.dart' as m show Row;
import 'package:flutter/services.dart' show Clipboard, ClipboardData;

import '../core/frb/api.dart' show ItemRowDto, RowStatusDto;
import '../core/note_desk.dart';
import '../core/note_model.dart';
import 'calendar_time.dart';
import 'ident.dart';
import 'key_fence.dart' show movingKeyboard, preeditReset, resetPreedit;
import 'note_field.dart';
import 'pane.dart' show Glyph, clock;
import 'sidebar.dart' show Pressable;
import 'theme.dart';

const _detail = TextStyle(fontSize: 13, color: Lalia.soft);

/// The notes of one chat: the list, or one note to write in.
class NotesScreen extends StatefulWidget {
  const NotesScreen({
    super.key,
    required this.core,
    required this.chat,
    this.archived = false,
  });

  final NotesCore core;
  final String chat;
  final bool archived;

  @override
  State<NotesScreen> createState() => _NotesScreenState();
}

class _NotesScreenState extends State<NotesScreen> {
  late final NoteDesk desk = widget.core.notes;

  @override
  void initState() {
    super.initState();
    desk.openChat(widget.core.noteChat(widget.chat));
  }

  @override
  void didUpdateWidget(NotesScreen old) {
    super.didUpdateWidget(old);
    // Every change in the app builds this again. Only another chat may
    // interrupt an input method.
    final chat = widget.core.noteChat(widget.chat);
    if (chat != desk.chat) desk.openChat(chat, words: resetPreedit());
  }

  @override
  void dispose() {
    // The field has asked the input method for its last word, if it had one.
    desk.closeChat(words: preeditReset);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: desk,
    builder: (context, _) => switch (desk.open) {
      null => _NoteList(desk, archived: widget.archived),
      final note => _OpenNote(
        desk,
        note,
        archived: widget.archived,
        key: ObjectKey(note),
      ),
    },
  );
}

/// "Ana, 14:32", with the day unless it is today. Without a time if theirs
/// is outside of what a date can hold.
String noteAct(String author, int sentMs, DateTime now) {
  final at = transcriptTime(sentMs, deviceOffset);
  if (at == null) return author;
  final today = calendarWall(now.millisecondsSinceEpoch, deviceOffset);
  return [
    author,
    if (eventDate(at) != eventDate(today)) calendarDateLabel(at, today),
    clock(sentMs),
  ].join(', ');
}

class _NoteList extends StatelessWidget {
  const _NoteList(this.desk, {required this.archived});
  final NoteDesk desk;
  final bool archived;

  @override
  Widget build(BuildContext context) {
    final list = desk.list;
    // The core gives the oldest first, as for messages.
    final rows = [...?list?.rows.reversed];
    final deleted = rows.where((r) => r.status == RowStatusDto.deleted);
    return ListView(
      children: [
        Align(
          alignment: Alignment.centerLeft,
          child: Semantics(
            identifier: 'new-note',
            container: true,
            child: FilledButton.icon(
              onPressed: list == null || list.closed ? null : desk.newNote,
              icon: const Glyph(Icons.add, size: 18),
              label: const Text('New note'),
            ),
          ),
        ),
        if (archived) _archived(unsaved: false),
        if (desk.notice ?? list?.problem case final line?) _Line(line),
        for (final note in desk.unsavedNew)
          _Entry(
            id: note.draftId,
            title: 'New note',
            detail: 'Words not saved yet',
            onTap: () => desk.newNote(note),
          ),
        for (final row in rows)
          if (row.status != RowStatusDto.deleted) _entry(row),
        if (list != null &&
            list.problem == null &&
            rows.isEmpty &&
            desk.unsavedNew.isEmpty)
          const Padding(
            padding: EdgeInsets.all(Lalia.pad),
            child: Text('No notes yet.', style: _detail),
          ),
        if (list?.more ?? false)
          TextButton(onPressed: desk.more, child: const Text('Older notes')),
        if (deleted.isNotEmpty)
          ExpansionTile(
            title: const Text('Deleted notes', style: _detail),
            children: [for (final row in deleted) _entry(row)],
          ),
      ],
    );
  }

  Widget _entry(ItemRowDto row) {
    final body = row.body.note;
    if (body == null) {
      return row.status == RowStatusDto.unsupported
          ? _Entry(
              id: row.id,
              title: 'Unsupported note',
              detail: 'Update Lalia',
            )
          : _Entry(id: row.id, title: 'Damaged entry', detail: 'Not readable');
    }
    final last = body.deleted ?? body.changed ?? body.begun;
    final begun = body.begun;
    final now = DateTime.now();
    return _Entry(
      id: row.id,
      title: begun == null
          ? 'Part of a note'
          : body.title.trim().isEmpty
          ? 'Untitled note'
          : body.title,
      detail: [
        if (desk.unsaved(row.id)) 'Words not saved yet',
        if (last != null)
          '${body.deleted == null ? '' : 'Deleted by '}'
              '${noteAct(last.author, last.sentMs, now)}',
        if (begun != null && begun != last)
          'begun by ${noteAct(begun.author, begun.sentMs, now)}',
      ].join(' · '),
      onTap: () => desk.openNote(row.id),
    );
  }
}

class _Entry extends StatelessWidget {
  const _Entry({
    required this.id,
    required this.title,
    required this.detail,
    this.onTap,
  });
  final String id;
  final String title;
  final String detail;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) => Pressable(
    identifier: ident('note-entry', id),
    label: '$title, $detail',
    radius: Lalia.radius,
    onTap: onTap,
    child: Padding(
      padding: const EdgeInsets.all(Lalia.gap),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(
            title,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: const TextStyle(fontSize: 15, color: Lalia.text),
          ),
          Text(detail, style: _detail),
        ],
      ),
    ),
  );
}

/// The words of the message box.
Widget _archived({required bool unsaved}) => _Line(
  'This channel is archived.${unsaved ? ' Your text stays here.' : ''}',
);

class _Line extends StatelessWidget {
  const _Line(this.text);
  final String text;

  @override
  Widget build(BuildContext context) => Semantics(
    liveRegion: true,
    child: Padding(
      padding: const EdgeInsets.all(Lalia.gap),
      child: Text(text, style: _detail.copyWith(color: Lalia.amber)),
    ),
  );
}

class _OpenNote extends StatelessWidget {
  const _OpenNote(this.desk, this.note, {super.key, required this.archived});
  final NoteDesk desk;
  final NoteModel note;
  final bool archived;

  void _do(void Function() change) {
    change();
    desk.changed();
  }

  @override
  Widget build(BuildContext context) {
    final chat = desk.chat!;
    final body = note.row?.body.note;
    final deleted = body?.deleted;
    final key = note.note;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        m.Row(
          children: [
            IconButton(
              tooltip: 'All notes',
              onPressed: () {
                // The input method finishes its word while the field is here.
                movingKeyboard();
                desk.closeNote(words: resetPreedit());
              },
              icon: const Glyph(Icons.arrow_back, size: 18),
            ),
            Expanded(
              child: Text(switch (body?.changed ?? body?.begun) {
                final last? => noteAct(
                  last.author,
                  last.sentMs,
                  DateTime.now(),
                ),
                null => '',
              }, style: _detail),
            ),
            if (!note.canType) _copy(note.text, 'Copy text'),
            if (key != null && body != null && !note.deleted && !note.closed)
              IconButton(
                tooltip: 'Delete note',
                onPressed: () =>
                    desk.setDeleted(key, deleted: true, words: resetPreedit()),
                icon: const Glyph(Icons.delete_outline, size: 18),
              ),
          ],
        ),
        if (note.deleted)
          Wrap(
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              _Line('${deleted?.author ?? 'Somebody'} deleted this note.'),
              if (!note.closed)
                TextButton(
                  onPressed: () => desk.setDeleted(key!, deleted: false),
                  child: const Text('Restore'),
                ),
            ],
          ),
        if (archived) _archived(unsaved: note.unsaved),
        if (desk.line case final line?) _Line(line),
        Expanded(
          child: NoteField(note: note, onChanged: () => desk.wrote(chat, note)),
        ),
        if (note.kept.isNotEmpty ||
            note.waiting.isNotEmpty ||
            (body?.pieces.isNotEmpty ?? false))
          ConstrainedBox(
            constraints: BoxConstraints(
              maxHeight: MediaQuery.sizeOf(context).height / 4,
            ),
            child: ListView(
              shrinkWrap: true,
              children: [
                for (final words in note.waiting)
                  _Piece(
                    title: 'These words of yours are not in the note yet.',
                    text: words,
                  ),
                for (final (index, words) in note.kept.indexed)
                  _Piece(
                    title: 'These words of yours are not in the note.',
                    text: words,
                    actions: [
                      if (note.canType)
                        TextButton(
                          onPressed: () => _do(() => note.putBack(index)),
                          child: const Text('Put into the note'),
                        ),
                      TextButton(
                        onPressed: () => _do(() => note.discard(index)),
                        child: const Text('Discard'),
                      ),
                    ],
                  ),
                for (final piece in [...?body?.pieces])
                  _Piece(
                    title:
                        '${piece.author} wrote this, but the text around it '
                        'has not arrived yet.',
                    text: piece.text,
                  ),
              ],
            ),
          ),
      ],
    );
  }
}

Widget _copy(String text, String tooltip) => IconButton(
  tooltip: tooltip,
  onPressed: () => Clipboard.setData(ClipboardData(text: text)),
  icon: const Glyph(Icons.copy, size: 18),
);

/// Text that belongs to the note but has no place in it.
class _Piece extends StatelessWidget {
  const _Piece({
    required this.title,
    required this.text,
    this.actions = const [],
  });
  final String title;
  final String text;
  final List<Widget> actions;

  @override
  Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.fromLTRB(Lalia.pad, 0, Lalia.pad, Lalia.gap),
    decoration: const BoxDecoration(
      color: Lalia.panelRaised,
      border: Border(left: BorderSide(color: Lalia.amber, width: 3)),
    ),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Wrap(
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            Text(title, style: _detail),
            _copy(text, 'Copy'),
            ...actions,
          ],
        ),
        SelectableText(text, style: Lalia.document.copyWith(fontSize: 14)),
      ],
    ),
  );
}
