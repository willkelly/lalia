import 'dart:math';

import 'package:flutter/material.dart';

import '../core/protocol.dart' hide Row;
import 'file_card.dart';
import 'desktop_files.dart' show PathChoice;
import 'file_view.dart';
import 'model.dart';
import 'pane.dart' show Glyph;
import 'path.dart';
import 'sidebar.dart' show OffButton, Pressable;
import 'store.dart';
import 'theme.dart';

String _recipient(UiState s, String id) {
  // A paired directory names its peer via the sole DM, not by using
  // the endpoint as a chat id. Only use a DM shared with this file peer.
  final dms = s.dms;
  if (s.core.filePeer != id ||
      dms.length != 1 ||
      s.core.fileOfferChats?.contains(dms.single.id) != true) {
    return 'Paired device';
  }
  final name = dms.single.name;
  final label = name.startsWith('@') ? name.substring(1) : name;
  return safeLibraryLabel(label) && !isEndpointId(label)
      ? label
      : 'Paired device';
}

String _order(String key) => switch (key) {
  'name' => 'by name',
  'size' => 'largest first',
  'kind' => 'by kind',
  'modified' => 'newest first',
  _ => 'other order',
};

Widget _notice(BuildContext context, String text, {bool problem = false}) =>
    Semantics(
      liveRegion: true,
      child: Text(
        text,
        style: TextStyle(
          color: problem ? Look.of(context).amber : Look.of(context).aqua,
        ),
      ),
    );

/// Choosing and measuring are local. The only way out to an offer is
/// the explicit button below the complete review.
class LibraryScreen extends StatelessWidget {
  const LibraryScreen({super.key, required this.store, required this.dialog});

  final Store store;
  final LibraryDialog dialog;

  VoidCallback? _press(LibraryAction action) =>
      dialog.allows(store.state, action)
      ? () => store.dispatch(LibraryAct(dialog, action))
      : null;

  Widget _button(String label, LibraryAction action, {String? id}) {
    final press = _press(action);
    return Semantics(
      identifier: 'library-${id ?? action.op}',
      container: true,
      child: OffButton(
        off: press == null,
        label: label,
        child: TextButton(onPressed: press, child: Text(label)),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final view = s.core.library!;
    final page = view.page;
    final pending = dialog.pending;
    if (pending is LibraryConfirm) {
      final work = s.core.filePending;
      final progress = work != null && work.seq == dialog.sent
          ? fileWork(work, stoppable: s.fileStoppable(work))
          : null;
      return SingleChildScrollView(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            _notice(context, progress?.status ?? 'Saving the shared copy…'),
            if (progress?.stop case final seq?)
              TextButton(
                onPressed: () => store.dispatch(StopFileWork(seq)),
                child: const Text('Stop'),
              ),
            Text(
              'Closing this window does not stop the offer.',
              style: Look.of(context).detail,
            ),
          ],
        ),
      );
    }
    final working = switch (pending) {
      LibraryCancel() => 'Cancelling…',
      LibraryClose() => 'Forgetting the folder…',
      LibraryMeasure() => 'Checking the file for review…',
      null when view.busy == null => null,
      _ => 'Reading the folder…',
    };
    if (page == null && (pending == null || pending is LibraryChoose)) {
      return _Folder(
        store: store,
        dialog: dialog,
        working: working,
        cancel: _press(const LibraryCancel()),
      );
    }
    if (working != null) {
      return SingleChildScrollView(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            _notice(context, working),
            if (_press(const LibraryCancel()) != null)
              _button('Cancel', const LibraryCancel()),
          ],
        ),
      );
    }
    final review = dialog.review;
    return SingleChildScrollView(
      // A new page or a review starts at the top even when the person
      // selected the last entry of a long page.
      key: ValueKey((page?.revision, page?.offset, page?.sort, review?.id)),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          if (dialog.problem case final problem?)
            _notice(context, problem, problem: true),
          if (review != null)
            ..._review(context, s, review)
          else if (view.review != null) ...[
            if (dialog.problem == null)
              _notice(
                context,
                'Cancel this review and select the file again.',
                problem: true,
              ),
            _button('Cancel review', const LibraryCancel()),
          ] else if (page != null)
            ..._page(
              context,
              page,
              min(view.maxBytes, s.core.fileMaxBytes ?? view.maxBytes),
            ),
        ],
      ),
    );
  }

  List<Widget> _review(BuildContext context, UiState s, LibraryReview r) {
    final look = Look.of(context);
    final network = s.core.networkId != null;
    final title = s.name(r.chat);
    return [
      Semantics(header: true, child: Text(quotedPath(r.filename))),
      Text(byteSize(r.blob.size)),
      const SizedBox(height: 8),
      Text(
        'Conversation: ${title != null && safeLibraryLabel(title) ? title : 'unavailable'}',
      ),
      if (network)
        const Text(publicFileAudience)
      else
        Text('Recipient: ${_recipient(s, r.recipient)}'),
      const SizedBox(height: 8),
      Text(
        network
            ? 'Private BLAKE3 fingerprint of the original file'
            : 'BLAKE3 fingerprint',
        style: look.detail,
      ),
      SelectableText(r.blob.id, style: Lalia.mono),
      const SizedBox(height: 12),
      Text(
        network
            ? 'Lalia will save a copy on this device. $publicOfferDetails '
                  'The folder and its other files stay private.'
            : 'Lalia will save a copy of this file and offer it only to the '
                  'paired device. The recipient can download and keep it, even '
                  'if you later withdraw the offer. Keeping a copy on a recorder '
                  'requires separate approval. The folder and its other files '
                  'stay private.',
        style: look.detail,
      ),
      if (s.attachBlocked(dialog.chat) case final reason?)
        _notice(context, reason, problem: true),
      Wrap(
        alignment: WrapAlignment.end,
        spacing: 12,
        children: [
          _button('Cancel review', const LibraryCancel()),
          _button(
            network ? 'Share in channel' : 'Confirm share',
            LibraryConfirm(r.id),
          ),
        ],
      ),
    ];
  }

  List<Widget> _page(BuildContext context, LibraryPage page, int limit) {
    final look = Look.of(context);
    final end = page.offset + page.entries.length;
    return [
      Semantics(
        header: true,
        child: Text([dialog.root!, ...page.breadcrumbs].join(' › ')),
      ),
      if (page.stale)
        _notice(
          context,
          'This list is out of date. Refresh or go up.',
          problem: true,
        ),
      Wrap(
        spacing: 8,
        children: [
          if (page.breadcrumbs.isNotEmpty) _button('Up', LibraryUp(page)),
          _button('Refresh', const LibraryRefresh()),
          _button('Change folder', const LibraryClose()),
        ],
      ),
      Wrap(
        spacing: 4,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          Text('Sort by', style: look.detail),
          for (final sort in LibrarySort.values)
            Semantics(
              selected: page.sort == sort.name,
              child: _button(
                switch (sort) {
                  LibrarySort.name => 'Name',
                  LibrarySort.kind => 'Kind',
                  LibrarySort.size => 'Largest',
                  LibrarySort.modified => 'Newest',
                },
                LibraryPageTo(page, 0, sort: sort),
                id: 'sort-${sort.name}',
              ),
            ),
        ],
      ),
      Wrap(
        spacing: 8,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          Text(switch (page.entries) {
            [] when page.total == 0 => 'No entries here',
            [] when end == page.total => 'End of folder · ${page.total} total',
            [] =>
              'Page unavailable · ${page.total} total. Refresh to start over.',
            _ =>
              '${page.offset + 1}–$end of ${page.total} · ${_order(page.sort)}',
          }),
          if (page.skipped > 0)
            Text('${page.skipped} skipped', style: look.detail),
          if (page.offset > 0)
            _button(
              'Previous',
              LibraryPageTo(page, max(0, page.offset - page.displayLimit)),
              id: 'previous',
            ),
          if (page.entries.isNotEmpty && end < page.total)
            _button('Next', LibraryPageTo(page, end), id: 'next'),
        ],
      ),
      const SizedBox(height: 8),
      Text(
        'Private · Select one file to review for ${dialog.chat}.'
        '${store.state.core.networkId == null ? ' Limit: ${byteSize(limit)}.' : ''}',
        style: look.detail,
      ),
      for (final (i, entry) in page.entries.indexed) ...[
        const Divider(),
        if (entry == null)
          Text('Entry ${page.offset + i + 1} unavailable', style: look.detail)
        else
          _entry(context, page, i, entry, limit),
      ],
    ];
  }

  Widget _entry(
    BuildContext context,
    LibraryPage page,
    int index,
    LibraryEntry entry,
    int limit,
  ) {
    final look = Look.of(context);
    final folder = entry.kind == 'folder';
    final press = _press(
      folder
          ? LibraryEnter(page, entry.name)
          : LibraryMeasure(page, entry.name, dialog.chat),
    );
    final details = [
      if (folder || entry.isFile) entry.kind else 'Unknown type',
      if (!folder) byteSize(entry.size),
      if (entry.modified >= -8640000000000 && entry.modified <= 8640000000000)
        'Modified ${DateTime.fromMillisecondsSinceEpoch(entry.modified * 1000).toString().split('.').first}',
      if (!folder && entry.size > limit)
        'Too large to share'
      else if (press != null)
        folder ? 'Open folder' : 'Review share',
    ].join(' · ');
    return Pressable(
      identifier: 'library-entry-$index',
      label: '${entry.name}, $details',
      enabled: press != null,
      onTap: press,
      radius: Lalia.radius,
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 8),
        child: Row(
          children: [
            Glyph(
              folder ? Icons.folder_outlined : Icons.insert_drive_file_outlined,
              size: 24,
              color: press == null ? look.dim : look.aqua,
            ),
            const SizedBox(width: 12),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(entry.name),
                  Text(details, style: look.detail),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _Folder extends StatefulWidget {
  const _Folder({
    required this.store,
    required this.dialog,
    this.working,
    this.cancel,
  });
  final Store store;
  final LibraryDialog dialog;
  final String? working;
  final VoidCallback? cancel;

  @override
  State<_Folder> createState() => _FolderState();
}

class _FolderState extends State<_Folder> {
  String path = '';

  @override
  void didUpdateWidget(_Folder oldWidget) {
    super.didUpdateWidget(oldWidget);
    // Keep a refused path editable, but not across a close and reopen
    // between frames, even for the same chat.
    final next = widget.dialog;
    if (oldWidget.dialog != next &&
        next.pending == null &&
        next.problem == null) {
      path = '';
    }
  }

  @override
  Widget build(BuildContext context) => PathAsk(
    store: widget.store,
    choice: PathChoice.folder,
    kind: 'library',
    about:
        'Browse a folder on this device. Only you see the list. '
        'Selecting a file checks its contents locally. Nothing is shared '
        'until you review and confirm that file for ${widget.dialog.chat}.',
    path: path,
    hint: pathHint('folder'),
    shown: 'Browse',
    go: 'Choose folder',
    working: widget.working,
    blocked: widget.store.state.canChooseFolder(widget.dialog.chat)
        ? null
        : 'This device cannot browse another folder right now.',
    onStop: widget.cancel,
    refused: widget.dialog.problem,
    onChanged: (text) => setState(() => path = text),
    onConfirm: () =>
        widget.store.dispatch(LibraryAct(widget.dialog, LibraryChoose(path))),
  );
}
