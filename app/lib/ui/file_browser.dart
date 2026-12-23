import 'package:flutter/material.dart';

import '../core/protocol.dart' show folderPageSize;
import 'ident.dart';
import 'model.dart';
import 'pane.dart' show Glyph;
import 'path_web.dart' if (dart.library.io) 'path_io.dart' show displayPath;
import 'store.dart';
import 'theme.dart';

IconData fileSymbol(String filename) =>
    switch (filename.split('.').last.toLowerCase()) {
      'mp4' || 'mkv' || 'mov' || 'webm' => Icons.movie_outlined,
      'jpg' || 'jpeg' || 'gif' || 'png' || 'webp' => Icons.image_outlined,
      'ogg' || 'mp3' || 'flac' || 'wav' => Icons.music_note_outlined,
      'zip' || 'tar' || 'gz' => Icons.folder_zip_outlined,
      _ => Icons.description_outlined,
    };

class DownloadProgress extends StatelessWidget {
  const DownloadProgress({super.key, required this.store});
  final Store store;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final q = s.downloads;
    final file = q == null ? null : s.file(keyOf(q.current));
    final batch = s.folderBatch;
    final save = s.core.folders?.save;
    final tree = batch != null && batch.files.isEmpty;
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        if (s.completedDownload case final receipt?) _saved(context, receipt),
        if (q != null)
          _bar(
            q.current.filename,
            q.index + 1,
            q.files.length,
            q.index +
                (file != null && file.blob.size > 0
                    ? file.bytes / file.blob.size
                    : 0.0),
            q.cancelling ? null : () => store.dispatch(const CancelDownloads()),
          ),
        if (batch != null)
          _bar(
            batch.name,
            tree ? save?.done ?? 0 : batch.index + 1,
            tree ? save?.count ?? 0 : batch.files.length,
            (tree ? save?.done ?? 0 : batch.index).toDouble(),
            batch.cancelling
                ? null
                : () => store.dispatch(const CancelSelection()),
          ),
      ],
    );
  }

  Widget _saved(BuildContext context, DownloadReceipt receipt) {
    final width =
        MediaQuery.sizeOf(context).width /
        MediaQuery.textScalerOf(context).scale(15);
    final label = receipt.count > 1 ? 'Saved ${receipt.count} files' : 'Saved';
    final path = displayPath(
      receipt.count > 1 ? receipt.directory : receipt.path,
    );
    void reveal() => store.dispatch(FinishDownload(receipt, reveal: true));
    return Semantics(
      liveRegion: true,
      child: Row(
        children: [
          const SizedBox(width: 12),
          Expanded(
            child: Tooltip(
              message: path,
              child: Text(
                width < 36 ? label : '$label to \u2068$path\u2069',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
          ),
          if (width < 17)
            IconButton(
              tooltip: 'Show in folder',
              onPressed: reveal,
              icon: const Glyph(Icons.folder_open_outlined, size: 18),
            )
          else
            TextButton(onPressed: reveal, child: const Text('Show in folder')),
          IconButton(
            tooltip: 'Dismiss download',
            onPressed: () => store.dispatch(FinishDownload(receipt)),
            icon: const Glyph(Icons.close, size: 18),
          ),
        ],
      ),
    );
  }

  Widget _bar(
    String name,
    int current,
    int count,
    double done,
    VoidCallback? cancel,
  ) => Column(
    mainAxisSize: MainAxisSize.min,
    children: [
      LinearProgressIndicator(
        value: count == 0 ? 0 : (done / count).clamp(0, 1),
      ),
      Row(
        children: [
          const SizedBox(width: 12),
          const Glyph(
            Icons.downloading_outlined,
            size: 18,
            color: Lalia.accent,
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              '${count > 0 ? '$current of $count' : 'Downloading'} · \u2068$name\u2069',
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(
                color: Lalia.chrome,
                fontWeight: FontWeight.w600,
              ),
            ),
          ),
          if (cancel != null)
            IconButton(
              tooltip: 'Cancel download queue',
              onPressed: cancel,
              icon: const Glyph(Icons.close, size: 18),
            )
          else
            const Padding(
              padding: EdgeInsets.all(10),
              child: Text('Cancelling…'),
            ),
        ],
      ),
    ],
  );
}

/// Selection belongs to one listing. Only visible rows in the latest
/// listing are offered to the download command.
class FileBrowser<T extends Object> extends StatefulWidget {
  const FileBrowser({
    super.key,
    required this.entries,
    required this.name,
    required this.id,
    required this.identity,
    required this.row,
    required this.selectable,
    required this.download,
    this.header = const [],
    this.footer = const [],
    this.paged = false,
  });

  final List<T> entries;
  final String Function(T) name;
  final String Function(T) id;
  final Object Function(T) identity;
  final Widget Function(T) row;
  final bool Function(T) selectable;
  final void Function(List<T>) download;
  final List<Widget> header, footer;
  final bool paged;

  @override
  State<FileBrowser<T>> createState() => _FileBrowserState<T>();
}

class _FileBrowserState<T extends Object> extends State<FileBrowser<T>> {
  final _selected = <Object>{};
  String _filter = '';

  @override
  void didUpdateWidget(FileBrowser<T> oldWidget) {
    super.didUpdateWidget(oldWidget);
    _selected.retainAll(
      widget.entries.where(widget.selectable).map(widget.identity),
    );
  }

  @override
  Widget build(BuildContext context) {
    final rows = widget.entries
        .where((e) => widget.name(e).toLowerCase().contains(_filter))
        .toList();
    final chosen = rows
        .where((e) => _selected.contains(widget.identity(e)))
        .toList();
    final selectionColumn = rows.any(widget.selectable);
    Widget entry(T e) => ConstrainedBox(
      key: ValueKey(widget.identity(e)),
      constraints: const BoxConstraints(minHeight: 44),
      child: Row(
        children: [
          if (widget.selectable(e))
            Semantics(
              identifier: ident('select', widget.id(e)),
              container: true,
              child: Checkbox(
                semanticLabel: 'Select ${widget.name(e)}',
                value: _selected.contains(widget.identity(e)),
                onChanged: (value) => setState(() {
                  if (value == true) {
                    _selected.add(widget.identity(e));
                  } else {
                    _selected.remove(widget.identity(e));
                  }
                }),
              ),
            )
          else if (selectionColumn)
            const SizedBox(width: 40),
          Expanded(child: widget.row(e)),
        ],
      ),
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Expanded(
          child: CustomScrollView(
            slivers: [
              SliverToBoxAdapter(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    ...widget.header,
                    if (widget.entries.isNotEmpty)
                      Padding(
                        padding: const EdgeInsets.symmetric(vertical: 10),
                        child: TextField(
                          decoration: InputDecoration(
                            isDense: true,
                            hintText: widget.paged
                                ? 'Filter this page'
                                : 'Filter files',
                            prefixIcon: const Glyph(Icons.search, size: 18),
                          ),
                          onChanged: (text) => setState(() {
                            _filter = text.trim().toLowerCase();
                            _selected.clear();
                          }),
                        ),
                      ),
                    if (rows.isEmpty && _filter.isNotEmpty)
                      const Text(
                        'No matches',
                        style: TextStyle(color: Lalia.soft),
                      ),
                    // Keep a folder page together for keyboard navigation,
                    // including when its header fills the viewport.
                    if (rows.length <= folderPageSize) ...[
                      ...rows.map(entry),
                      ...widget.footer,
                    ],
                  ],
                ),
              ),
              if (rows.length > folderPageSize) ...[
                SliverList.builder(
                  itemCount: rows.length,
                  itemBuilder: (_, i) => entry(rows[i]),
                ),
                SliverToBoxAdapter(child: Column(children: widget.footer)),
              ],
            ],
          ),
        ),
        if (chosen.isNotEmpty)
          Wrap(
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(
                '${chosen.length} selected ·',
                style: const TextStyle(color: Lalia.soft, fontSize: 13),
              ),
              TextButton(
                onPressed: () => setState(_selected.clear),
                child: const Text('Clear'),
              ),
              FilledButton.icon(
                icon: const Glyph(Icons.download, size: 18),
                label: Text(
                  'Download ${chosen.length} ${chosen.length == 1 ? 'file' : 'files'}',
                ),
                onPressed: () {
                  setState(_selected.clear);
                  widget.download(chosen);
                },
              ),
            ],
          ),
      ],
    );
  }
}
