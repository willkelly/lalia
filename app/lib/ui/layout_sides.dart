import 'package:flutter/material.dart';

import 'file_card.dart' show byteSize;
import 'mentions.dart';
import 'message_file.dart' show FileName;
import 'model.dart';
import 'store.dart';
import 'theme.dart';

class _Side extends StatelessWidget {
  const _Side(this.name, this.body, {this.open});
  final String name;
  final Widget body;
  final VoidCallback? open;

  @override
  Widget build(BuildContext context) => Semantics(
    identifier: 'layout-${name.toLowerCase()}',
    container: true,
    explicitChildNodes: true,
    child: Material(
      color: Lalia.side,
      clipBehavior: Clip.antiAlias,
      borderRadius: Lalia.tileCorners,
      child: Padding(
        padding: const EdgeInsets.all(Lalia.gap),
        child: Column(
          children: [
            TextButton(onPressed: open, child: Text(name)),
            Expanded(child: body),
          ],
        ),
      ),
    ),
  );
}

class MentionsColumn extends StatelessWidget {
  const MentionsColumn(this.store, {super.key});
  final Store store;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final d = s.mentionsView;
    return _Side(
      'Mentions',
      d != null
          ? Mentions(store: store, dialog: d, fixed: true)
          : s.core.mentionRevision == null || s.coreStopped != null
          ? const Text('Mentions are unavailable.')
          : const Text('Looking through older messages…'),
      open: d == null ? null : () => store.dispatch(const OpenMentions()),
    );
  }
}

/// The list follows current-chat, even when a numbered place has focus.
/// Use just the loaded posts and file cards. A click goes to the controls
/// on the actual post; no second picture request or download is started.
class FilesColumn extends StatelessWidget {
  const FilesColumn(this.store, {super.key});
  final Store store;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final id = s.activeSpace.currentSlot?.chat;
    if (id == null || !s.layoutChat(id) || s.coreStopped != null) {
      return const _Side('Files', Text('Choose a chat to see its files.'));
    }
    final cards = s.hasSharedFiles(id);
    final entries = [
      if (!s.loading(id))
        for (final row in s.rowsOf(id).reversed)
          if (row.gap == null)
            for (final file in row.files)
              (file.name, file.size, VisitFilePost(row)),
      if (cards)
        for (final file in s.filesOf(id))
          (file.filename, file.blob.size, ShowFiles(id, first: keyOf(file))),
    ];
    return _Side(
      'Files',
      ListView.builder(
        key: ValueKey(id),
        primary: false,
        itemCount: entries.length + 1,
        itemBuilder: (context, i) {
          if (i == 0) {
            return Text(
              [
                s.labelName(id),
                if (s.loading(id))
                  'Loading messages…'
                else if (entries.isEmpty)
                  'No files in these messages.',
              ].join('\n'),
              textAlign: TextAlign.center,
            );
          }
          final (name, size, event) = entries[i - 1];
          return ListTile(
            dense: true,
            contentPadding: const EdgeInsets.symmetric(horizontal: Lalia.gap),
            title: FileName(name),
            subtitle: Text(byteSize(size)),
            onTap: () => store.dispatch(event),
          );
        },
      ),
      open: cards ? () => store.dispatch(ShowFiles(id)) : null,
    );
  }
}
