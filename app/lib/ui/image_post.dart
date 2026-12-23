part of 'pane.dart';

/// The log builds only a window of rows. Release each reply as its row
/// leaves that window, without treating scrolling as an explicit Hide.
class _ImagePost extends StatefulWidget {
  const _ImagePost({
    required super.key,
    required this.store,
    required this.file,
    required this.row,
  });

  final Store store;
  final FileRow file;
  final Row row;

  @override
  State<_ImagePost> createState() => _ImagePostState();
}

class _ImagePostState extends State<_ImagePost> {
  Store get store => widget.store;
  FileRow get file => widget.file;
  int? _decoded;

  Future<void> _copy(int seq) async {
    final hex = store.state.imageFor(file)?.hex;
    if (_decoded != seq || hex == null) return;
    bool current() => mounted && store.state.imageFor(file)?.seq == seq;
    ui.Image? image;
    try {
      // Copy at source resolution, subject to the same verified-image limits.
      image = await decodeInlineImage(hex, current, original: true);
      if (image == null || !current()) return;
      final data = await image.toByteData(
        format: ui.ImageByteFormat.rawStraightRgba,
      );
      if (!current()) return;
      if (data != null) {
        await desktopPaths.invokeMethod<void>('copyImage', [
          image.width,
          image.height,
          data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes),
        ]);
        return;
      }
    } on Exception {
      // Older GTK runners have no image clipboard method.
    } finally {
      image?.dispose();
    }
    if (mounted) store.dispatch(const ShowStatus('Could not copy the image.'));
  }

  @override
  void dispose() {
    final owner = store;
    final image = owner.state.imageFor(file);
    if (image != null) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        owner.dispatch(HideFileImage(image.seq, remember: false));
      });
    }
    super.dispose();
  }

  bool get _ready {
    final s = store.state;
    return s.dialog == null &&
        !s.drawerOpen &&
        s.visible(file.chat) &&
        s.imageSlotFree &&
        !s.diskBusy &&
        !s.fileBusy(file) &&
        !s.imageHidden(file);
  }

  Future<void> _menu(Offset point, int seq) async {
    final s = store.state;
    final row = widget.row;
    final msg = s.messageId(row);
    final canSave =
        !s.fileBusy(file) && !s.diskBusy && file.controls.contains('export');
    final overlay = Overlay.of(context).context.findRenderObject();
    if (overlay is! RenderBox) return;
    final choice = await showMenu<String>(
      context: context,
      position: RelativeRect.fromSize(
        overlay.globalToLocal(point) & Size.zero,
        overlay.size,
      ),
      items: [
        if (s.canReact(row)) const _Palette(),
        if (canSave &&
            file.controls.contains('open') &&
            s.savedPath(file) != null)
          const PopupMenuItem(value: 'open', child: Text('Open'))
        else if (s.canDownload(file) && s.downloads == null)
          const PopupMenuItem(value: 'download', child: Text('Download')),
        if (s.savedPath(file) != null)
          const PopupMenuItem(value: 'folder', child: Text('Show in folder')),
        if (canSave)
          const PopupMenuItem(value: 'export', child: Text('Save as…')),
        if (usesGtk && _decoded == seq)
          const PopupMenuItem(value: 'copy', child: Text('Copy image'))
        else
          const PopupMenuItem(value: 'name', child: Text('Copy filename')),
        if (s.canReply(row))
          const PopupMenuItem(value: 'reply', child: Text('Reply')),
        const PopupMenuItem(value: 'hide', child: Text('Hide image')),
      ],
    );
    if (!mounted || choice == null || store.state.imageFor(file)?.seq != seq) {
      return;
    }
    switch (choice) {
      case 'download':
        store.dispatch(DownloadFiles([file]));
      case 'open' || 'export':
        store.dispatch(FileAct(keyOf(file), choice));
      case 'folder':
        store.dispatch(ShowSavedFolder(file));
      case 'copy':
        await _copy(seq);
      case 'name':
        await Clipboard.setData(ClipboardData(text: file.filename));
      case 'reply':
        if (msg != null) store.dispatch(Reply(row.chat, msg));
      case 'hide':
        store.dispatch(HideFileImage(seq));
      default:
        if (msg != null) store.dispatch(ToggleReaction(row.chat, msg, choice));
    }
  }

  @override
  Widget build(BuildContext context) {
    final image = store.state.imageFor(file);
    if (image == null && _ready) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && _ready && store.state.imageFor(file) == null) {
          store.dispatch(ShowFileImage(file));
        }
      });
    }
    if (image == null && !store.state.imageSlotFree) {
      return FileCard(store: store, file: file);
    }
    final key = keyOf(file);
    return Semantics(
      identifier: fileIdent('file', key),
      container: true,
      child: Container(
        constraints: const BoxConstraints(maxWidth: FileCard.maxWidth),
        margin: const EdgeInsets.symmetric(vertical: 4),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (image case (seq: final seq, hex: final hex?))
              GestureDetector(
                onLongPressStart: (e) => _menu(e.globalPosition, seq),
                onSecondaryTapUp: (e) => _menu(e.globalPosition, seq),
                child: InlineImage(
                  key: ValueKey(seq),
                  identifier: fileIdent('file-image', key),
                  hex: hex,
                  name: file.filename,
                  height: 240,
                  onReady: () => _decoded = seq,
                ),
              )
            else
              const SizedBox(
                height: 240,
                child: Center(child: Text('Loading image…')),
              ),
            m.Row(
              children: [
                const Tooltip(
                  message: 'On this device',
                  child: Glyph(
                    Icons.check_circle_outline,
                    size: 16,
                    color: Lalia.dim,
                  ),
                ),
                const SizedBox(width: 6),
                Flexible(
                  child: Text(
                    file.filename,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(fontSize: 12, color: Lalia.dim),
                  ),
                ),
                if (image != null)
                  Builder(
                    builder: (context) => Pressable(
                      identifier: fileIdent('image-actions', key),
                      label: 'Image actions',
                      tooltip: true,
                      radius: Lalia.radius,
                      onTap: () {
                        final box = context.findRenderObject();
                        if (box is RenderBox) {
                          _menu(box.localToGlobal(Offset.zero), image.seq);
                        }
                      },
                      child: SizedBox.square(
                        dimension: buttonSize(context, 32),
                        child: const Center(
                          child: Glyph(Icons.more_horiz, size: 18),
                        ),
                      ),
                    ),
                  ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}
