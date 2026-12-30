import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/library.dart' show safeLibraryLabel;
import '../core/protocol.dart' show FileRow, validFolderComponent;
import 'desktop_files.dart';
import 'file_browser.dart';
import 'file_card.dart';
import 'hint.dart';
import 'ident.dart';
import 'key_fence.dart' show onDesktop, usesGtk;
import 'model.dart';
import 'pane.dart' show Glyph, lineHeight, lineScale, logStrut;
import 'path.dart';
import 'path_io.dart';
import 'room.dart' show RoomInvite;
import 'sidebar.dart' show OffButton;
import 'store.dart';
import 'theme.dart';

/// The semantics identifier of [file]'s card of the given [kind]: the
/// card's key after it, as in `file:#dev:mira:case`.
String fileIdent(String kind, FileKey file) =>
    ident(kind, file.chat, file.sender, file.id);

Color _colour(BuildContext context, FileTone tone) => switch (tone) {
  FileTone.idle || FileTone.closed => Look.of(context).soft,
  FileTone.active || FileTone.done => Look.of(context).aqua,
  FileTone.waiting || FileTone.unknown => Look.of(context).amber,
  FileTone.problem => Look.of(context).problem,
};

IconData _icon(FileTone tone) => switch (tone) {
  FileTone.idle => Icons.insert_drive_file_outlined,
  FileTone.active => Icons.downloading,
  FileTone.waiting => Icons.hourglass_empty,
  FileTone.done => Icons.task_outlined,
  FileTone.problem => Icons.error_outline,
  FileTone.closed => Icons.block,
  FileTone.unknown => Icons.help_outline,
};

/// The card of a shared file, drawn at its post in the log.  It shows
/// what [fileCard] says of the core's row, its controls and, where
/// the file can be played, a way to preview it for a room.
///
/// It is whole lines of the log high at any text size: a line each for
/// the name, each line of what is said of it, the progress and each run
/// of buttons, and one line of margin, border and padding around them.
/// Nothing in it has a height of its own, so that in a narrow window
/// at a large text size words wrap and nothing is cut.
///
/// The same card is drawn in the list of a chat's files, [listed], so
/// that a file can be seen and worked whether or not it has a post.
/// Its names in the semantics tree there begin with `shared-`.
class FileCard extends StatelessWidget {
  const FileCard({
    super.key,
    required this.store,
    required this.file,
    this.listed = false,
    this.relativePath,
  });

  final Store store;
  final FileRow file;
  final bool listed;
  final String? relativePath;

  static const double maxWidth = 480;

  /// Stops the command on disk that the card was drawn with.
  void _stop(UiState s) {
    if (s.core.filePending?.seq case final seq?) {
      store.dispatch(StopFileWork(seq));
    }
  }

  /// The margin above and below a card, and the border around it.
  static const double _margin = 3;
  static const double _border = 1;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final s = store.state;
    final key = keyOf(file);
    final view = fileCard(
      file,
      network: s.core.networkId != null,
      pending: s.core.filePending,
      busy:
          s.fileBusy(file) ||
          s.coreStopped != null ||
          file.folder && s.folderSeq != null,
      twin: s.fileTwin(file),
      stoppable: switch (s.core.filePending) {
        final pending? => s.fileStoppable(pending),
        null => false,
      },
      postReason: s.filePost(file)?.reason,
      name: (who) => s.fileParty(file, who, me: 'this device'),
    );
    final colour = _colour(context, view.tone);
    final progress = view.progress;
    final scale = lineScale(context);
    final line = lineHeight * scale;
    final kind = listed ? 'shared-file' : 'file';
    final canHost = store.canHostFile(file);
    final previewable = !listed && s.canPreviewImage(file);
    final download =
        s.core.networkId != null &&
        !file.folder &&
        (file.controls.contains('download') ||
            file.controls.contains('cancel'));
    final free = s.core.fileFreeBytes;
    final network = s.core.networkId != null && !s.core.simulated;
    final compact = network && listed && !file.folder;
    final tight = compact && MediaQuery.sizeOf(context).width < 440 * scale;
    final saved = s.savedPath(file) != null;
    final export = file.controls.contains('export');
    final quick = network && !file.folder && s.canDownload(file);
    void act(String op) => store.dispatch(
      FileAct(
        key,
        op,
        folderRevision: s.folderRevision(file),
        folderDialog: switch (s.dialog) {
          final FolderDialog d when file.folder => d,
          _ => null,
        },
      ),
    );
    final menu = <PopupMenuEntry<void>>[
      if (compact && (file.postId != null || s.filePost(file) != null))
        PopupMenuItem(
          onTap: () => store.dispatch(RevealFile(key)),
          child: const Text('Show in chat'),
        ),
      if (saved)
        PopupMenuItem(
          onTap: () => store.dispatch(ShowSavedFolder(file)),
          child: const Text('Show in folder'),
        ),
      if (network && export && !s.fileBusy(file) && !s.diskBusy)
        PopupMenuItem(
          onTap: () => act('export'),
          child: Semantics(
            identifier: fileIdent('$kind-action:export', key),
            child: const Text('Save as…'),
          ),
        ),
    ];
    void showActions(Offset point) {
      final overlay = Overlay.of(context).context.findRenderObject();
      if (overlay is! RenderBox) return;
      showMenu<void>(
        context: context,
        position: RelativeRect.fromSize(
          overlay.globalToLocal(point) & Size.zero,
          overlay.size,
        ),
        items: menu,
      );
    }

    // A line high, and as many as the words take on a narrow card.
    Widget button(
      String id,
      String label,
      VoidCallback? press, {
      bool watch = false,
    }) {
      final look = Look.of(context);
      final symbol = switch (id.split(':').last) {
        'download' => Icons.download_outlined,
        'open' => Icons.open_in_new,
        'cancel' => Icons.close,
        'verify' => Icons.fact_check_outlined,
        _ when watch => Icons.live_tv_outlined,
        _ => null,
      };
      if (compact && symbol != null) {
        return Semantics(
          identifier: fileIdent(id, key),
          container: true,
          child: OffButton(
            off: press == null,
            label: label,
            child: Hint.button(
              label,
              Glyph(symbol, size: 18, color: watch ? look.accent : null),
              press,
            ),
          ),
        );
      }
      return Semantics(
        identifier: fileIdent(id, key),
        container: true,
        child: ConstrainedBox(
          constraints: BoxConstraints(minHeight: line),
          child: OffButton(
            off: press == null,
            label: label,
            child: TextButton(
              style: TextButton.styleFrom(
                padding: const EdgeInsets.symmetric(horizontal: 8),
                minimumSize: Size.zero,
                tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                textStyle: Theme.of(
                  context,
                ).textTheme.labelMedium?.copyWith(fontSize: 13),
                shape: watch
                    ? RoundedRectangleBorder(
                        side: BorderSide(
                          color: press == null ? look.line : look.accent,
                        ),
                        borderRadius: BorderRadius.circular(Lalia.radius),
                      )
                    : null,
              ),
              onPressed: press,
              child: watch
                  ? Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        const Glyph(Icons.play_arrow, size: 16),
                        const SizedBox(width: 4),
                        Flexible(child: Text(label, strutStyle: logStrut)),
                      ],
                    )
                  : Text(label, strutStyle: logStrut),
            ),
          ),
        ),
      );
    }

    final details = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        // The size beside the name where both fit, and under it
        // where they do not.
        Wrap(
          spacing: tight ? 5 : 8,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                if (!tight) ...[
                  Glyph(
                    compact ? fileSymbol(file.filename) : _icon(view.tone),
                    size: 16,
                    color: colour,
                  ),
                  const SizedBox(width: 6),
                ],
                Flexible(
                  child: Text(
                    file.folder
                        ? '\u2068${relativePath ?? view.title}\u2069'
                        : view.title,
                    maxLines: file.folder ? null : 1,
                    strutStyle: logStrut,
                    overflow: file.folder
                        ? TextOverflow.visible
                        : TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: tight ? 14 : 15,
                      fontWeight: FontWeight.w600,
                      color: look.chrome,
                    ),
                  ),
                ),
              ],
            ),
            Text(
              view.size,
              strutStyle: logStrut,
              style: Lalia.tabular.copyWith(fontSize: 12, color: look.dim),
            ),
            if (compact)
              Text(
                s.fileParty(file, file.sender),
                style: TextStyle(fontSize: 13, color: look.soft),
              ),
            if (download &&
                free != null &&
                free >= 0 &&
                free < file.blob.size - file.bytes)
              Text(
                'Only ${byteSize(free)} free for downloads',
                strutStyle: logStrut,
                style: TextStyle(fontSize: 12, color: look.amber),
              ),
          ],
        ),
        if (!compact ||
            file.download != 'offered' ||
            !file.senderOnline ||
            file.access != 'open' ||
            view.tone != FileTone.idle)
          Text(
            view.status,
            strutStyle: logStrut,
            style: TextStyle(fontSize: 13, color: colour),
          ),
        if (progress != null)
          Semantics(
            identifier: fileIdent('$kind-progress', key),
            container: true,
            label: 'Transferred',
            value: '${(progress * 100).floor()}%',
            child: SizedBox(
              height: line,
              child: Center(
                child: ExcludeSemantics(
                  child: LinearProgressIndicator(
                    value: progress,
                    minHeight: 4 * scale,
                    color: colour,
                    backgroundColor: look.line,
                  ),
                ),
              ),
            ),
          ),
      ],
    );
    final actions = Wrap(
      spacing: tight ? 0 : 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        if (previewable)
          button(
            'file-action:preview',
            'Show image',
            s.fileBusy(file) || s.diskBusy || !s.imageSlotFree
                ? null
                : () => store.dispatch(ShowFileImage(file)),
          ),
        if (network && saved && file.controls.contains('open'))
          button(
            '$kind-action:open',
            'Open',
            s.fileBusy(file) || s.diskBusy ? null : () => act('open'),
          )
        else if (network &&
            export &&
            !file.folder &&
            validFolderComponent(file.filename))
          button(
            '$kind-action:download',
            'Save to Downloads',
            !quick || s.downloads != null
                ? null
                : () => store.dispatch(DownloadFiles([file])),
          ),
        for (final action in view.actions)
          if (!network || action.op != 'open' && action.op != 'export')
            button(
              '$kind-action:${action.op}',
              action.label,
              !action.enabled || !s.fileActionAllowed(key.chat, action.op)
                  ? null
                  : action.op == stopWork
                  ? () => _stop(s)
                  : action.op == 'download' && quick
                  ? (s.downloads != null
                        ? null
                        : () => store.dispatch(DownloadFiles([file])))
                  : () => act(action.op),
            ),
        if (canHost)
          button(
            listed ? 'shared-watch' : 'file-watch',
            s.core.watchStreaming ? 'Stream together' : 'Watch together',
            s.fileBusy(file) || s.diskBusy ? null : () => store.hostFile(key),
            watch: true,
          ),
        if (menu.isNotEmpty)
          Semantics(
            identifier: fileIdent('$kind-actions', key),
            container: true,
            child: Hint.menu(
              'More actions for ${file.filename}',
              const Glyph(Icons.more_horiz, size: 17),
              (icon) => PopupMenuButton<void>(
                tooltip: '',
                itemBuilder: (_) => menu,
                child: SizedBox(width: 36, height: line, child: icon),
              ),
              customChild: true,
            ),
          ),
      ],
    );
    final card = Semantics(
      identifier: fileIdent(kind, key),
      container: true,
      explicitChildNodes: true,
      child: Container(
        constraints: listed ? null : BoxConstraints(maxWidth: maxWidth * scale),
        margin: EdgeInsets.symmetric(vertical: _margin * scale),
        padding: EdgeInsets.symmetric(
          horizontal: compact ? 0 : 10,
          vertical: compact ? 2 : line / 2 - _margin * scale - _border,
        ),
        decoration: BoxDecoration(
          color: compact ? null : look.quote,
          border: compact
              ? Border(bottom: BorderSide(color: look.line))
              : Border.all(color: look.line, width: _border),
          borderRadius: compact ? null : BorderRadius.circular(8),
        ),
        child: compact
            ? LayoutBuilder(
                builder: (context, box) => Row(
                  children: [
                    Expanded(child: details),
                    ConstrainedBox(
                      constraints: BoxConstraints(maxWidth: box.maxWidth * .45),
                      child: actions,
                    ),
                  ],
                ),
              )
            : Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  details,
                  actions,
                  if (!listed && !file.folder && store.inviteFile == key)
                    RoomInvite(store: store, chat: file.chat),
                ],
              ),
      ),
    );
    if (menu.isEmpty) return card;
    return GestureDetector(
      excludeFromSemantics: true,
      onSecondaryTapUp: (event) => showActions(event.globalPosition),
      onLongPressStart: (event) => showActions(event.globalPosition),
      onTap: network && saved && file.controls.contains('open')
          ? () => act('open')
          : null,
      child: card,
    );
  }
}

/// What a post says under its text when it is the post of a file whose
/// card the core has not listed.
class FileMissing extends StatelessWidget {
  const FileMissing({super.key});

  @override
  Widget build(BuildContext context) => Text(
    'File unavailable',
    strutStyle: logStrut,
    style: TextStyle(fontSize: 12, color: Look.of(context).dim),
  );
}

/// The files shared in a chat, each with the way to its post.
class FileList extends StatelessWidget {
  const FileList({super.key, required this.store, required this.chat});

  final Store store;
  final String chat;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final s = store.state;
    final files = s.filesOf(chat);
    // A room may refer to a card without a post, or one whose post
    // has left the history window. Show that card first either way.
    if (s.dialog case FilesDialog(first: final first?)) {
      final index = files.indexWhere((f) => keyOf(f) == first);
      if (index > 0) files.insert(0, files.removeAt(index));
    }
    final name = s.chat(chat)?.name ?? chat;
    final notice = s.fileNotice;
    return FileBrowser<FileRow>(
      key: ValueKey((chat, s.core.identity)),
      entries: files,
      id: (file) => fileIdent('file', keyOf(file)),
      identity: (file) =>
          (keyOf(file), file.blob.id, file.blob.size, file.filename),
      name: (file) => file.filename,
      row: (file) => s.core.networkId != null && !s.core.simulated
          ? FileCard(store: store, file: file, listed: true)
          : _entry(context, s, file, name),
      selectable: (file) =>
          s.downloads == null &&
          s.canDownload(file) &&
          s.savedPath(file) == null,
      download: (chosen) => store.dispatch(DownloadFiles(chosen)),
      header: [
        if (s.downloadError case final error?)
          Text(error, style: TextStyle(color: look.amber)),
        if (s.hasFolders(chat))
          Align(
            alignment: Alignment.centerLeft,
            child: Semantics(
              identifier: 'folders-open',
              container: true,
              child: TextButton.icon(
                icon: const Glyph(Icons.folder_shared_outlined, size: 18),
                label: Text(
                  'Shared folders · ${s.folderNotice(chat) ?? s.liveFolders.length}',
                ),
                onPressed: () => store.dispatch(ShowFolders(s.dialog)),
              ),
            ),
          ),
        if (s.catalogWaiting case final pending? when pending.chat != chat)
          Text('Waiting for the catalog in ${pending.chat}…')
        else if (s.hasCatalog && s.coreStopped == null)
          Align(
            alignment: Alignment.centerLeft,
            child: Semantics(
              identifier: ident('catalog', chat),
              container: true,
              child: TextButton(
                onPressed: () => store.dispatch(ShowCatalog(chat)),
                child: Text(
                  s.catalogDrafts.containsKey(chat)
                      ? 'Catalog · Unpublished draft'
                      : 'Browse catalog',
                ),
              ),
            ),
          )
        else if (s.core.catalogError case final code?
            when s.core.networkId == null)
          Text(catalogErrorText(code), style: TextStyle(color: look.amber)),
        if (notice != null)
          Semantics(
            identifier: 'file-notice',
            container: true,
            child: Padding(
              padding: const EdgeInsets.only(bottom: 8),
              child: Text(
                notice,
                style: TextStyle(fontSize: 13, color: look.amber),
              ),
            ),
          ),
        if (files.isEmpty)
          Padding(
            padding: const EdgeInsets.all(12),
            child: Text(
              // With storage that cannot be read, none listed is not none.
              s.core.fileError == 'storage'
                  ? 'The files shared in $name cannot be listed just now.'
                  : s.hasFolders(chat)
                  ? 'No individual files in $name.'
                  : 'No files have been shared in $name.',
              style: TextStyle(color: look.soft),
            ),
          ),
      ],
    );
  }

  /// A file's card, with all it offers, and under it whose it is and
  /// the way to its post, or that it has none: a file without a post
  /// is still shared, and only here can it be fetched or withdrawn.
  Widget _entry(BuildContext context, UiState s, FileRow f, String name) {
    final key = keyOf(f);
    // A card says whether it has a post; one from a core that does not
    // say has one if a row names it.
    final posted = f.postId != null || s.filePost(f) != null;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        FileCard(store: store, file: f, listed: true),
        // The way to the post beside whose it is where both fit, and
        // under it where they do not.
        Wrap(
          alignment: WrapAlignment.spaceBetween,
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: 8,
          children: [
            Semantics(
              identifier: fileIdent('shared-file-from', key),
              container: true,
              child: Text(
                posted
                    ? s.fileParty(f, f.sender)
                    : f.outgoing
                    ? '${s.fileParty(f, f.sender)} · Not yet in $name'
                    : '${s.fileParty(f, f.sender)} · No post in $name',
                style: TextStyle(fontSize: 13, color: Look.of(context).soft),
              ),
            ),
            if (posted)
              Semantics(
                identifier: fileIdent('file-view', key),
                container: true,
                child: TextButton(
                  onPressed: () => store.dispatch(RevealFile(key)),
                  child: Text('View in $name'),
                ),
              ),
          ],
        ),
        const SizedBox(height: 8),
      ],
    );
  }
}

/// What is said when a simulated core accepts opening or saving a file
/// it does not have.
class FileDemo extends StatelessWidget {
  const FileDemo({super.key, required this.filename, required this.op});

  final String filename;
  final String op;

  @override
  Widget build(BuildContext context) => Text(switch (op) {
    'offer' =>
      'This is a demo: there is no other device to share a file with. '
          'With a paired peer, you type the full path of a file on this '
          'device and it is offered in this conversation. Here, “Share '
          'file” under Simulate stands in for that.',
    'export' =>
      'This is a demo: $filename is a sample with no contents, so no '
          'copy was saved. With a paired peer, the verified file is '
          'saved where you choose.',
    'verify' =>
      'This is a demo: $filename is a sample with no contents, so '
          'there is no copy to check. With a paired peer, the copy on '
          'this device is read again and compared with what was offered.',
    _ =>
      'This is a demo: $filename is a sample with no contents, so '
          'there is nothing to open. With a paired peer, a copy is '
          'saved where you choose, and that copy is opened.',
  }, style: TextStyle(fontSize: 13, color: Look.of(context).soft));
}

/// Asks for the full path of a file on this device: what it is for in
/// [about], the path typed so far in [path], and the button that goes
/// ahead, which is off, with the reason said, until the path is one
/// that can be sent ([pathProblem]).  The path is shown back between
/// quotation marks, as a space at its end is part of it.  [kind] names
/// the parts: `KIND-path`, `KIND-problem`, `KIND-shown`, `KIND-save`.
class PathAsk extends StatefulWidget {
  const PathAsk({
    super.key,
    required this.store,
    required this.choice,
    required this.kind,
    required this.about,
    required this.path,
    required this.hint,
    required this.shown,
    required this.go,
    required this.onChanged,
    required this.onConfirm,
    this.alternative,
    this.validate,
    this.blocked,
    this.refused,
    this.working,
    this.onStop,
  });

  final Store store;
  final PathChoice choice;
  final String kind;
  final String about;
  final String path;
  final String hint;
  final Widget? alternative;
  final String? Function(String path)? validate;

  /// What stands before the quoted path once it can be sent.
  final String shown;

  /// The words of the button.
  final String go;
  final ValueChanged<String> onChanged;
  final VoidCallback onConfirm;

  /// Why nothing can be sent whatever the path is, if so.
  final String? blocked;

  /// Why the core refused the path as it stands, if it did
  /// (`KIND-refused`): said until the path is changed.
  final String? refused;

  /// What the core is doing with the path that was sent, while it has
  /// not answered (`KIND-working`).  The path cannot be changed then,
  /// and the button is "Stop" (`KIND-stop`): off unless [onStop].
  final String? working;
  final VoidCallback? onStop;

  @override
  State<PathAsk> createState() => _PathAskState();
}

class _PathAskState extends State<PathAsk> {
  static const _unavailable =
      'The chooser is unavailable. Type the full path below.';
  static const _exists = 'That destination already exists. Choose a new name.';
  late final _path = TextEditingController(text: widget.path);
  final _focus = FocusNode(debugLabel: 'path');
  bool get _choosing => widget.store.state.choosing;

  /// Why nothing came from the dialog of the system. It says nothing against
  /// the path in the field.
  String? _pickerError;

  /// Why the path in the field cannot be taken now: what was typed, or what
  /// was chosen after it, is no good. It stands until there is something new.
  String? _notNow;

  @override
  void didUpdateWidget(PathAsk oldWidget) {
    super.didUpdateWidget(oldWidget);
    // Close and reopen can occur within one frame. Don't leave the
    // previous question's private path in a reused editor.
    if (widget.path != _path.text) {
      _path.text = widget.path;
      _pickerError = null;
      _notNow = null;
    }
  }

  // GTK checks its own choices, so only edits by the person need a lookup;
  // rebuilding for an incoming snapshot must not touch the filesystem.
  Future<void> _typed(String value) async {
    _pickerError = null;
    _notNow = null;
    widget.onChanged(value);
    if (!onDesktop ||
        widget.choice != PathChoice.save ||
        _problem(value) != null) {
      return;
    }
    final question = widget.store.state.dialog;
    _notNow = 'Checking destination…';
    String? note;
    try {
      if (await destinationExists(value)) note = _exists;
    } on Exception {
      note = 'Cannot check that destination. Choose another path.';
    }
    // Each edit replaces the dialog, even if the same name is typed again.
    if (!mounted || question != widget.store.state.dialog) return;
    setState(() => _notNow = note);
  }

  String? _problem(String path) => switch (widget.validate) {
    final validate? => validate(path),
    null => pathProblem(path, folder: widget.choice == PathChoice.folder),
  };

  // Enter or a click can arrive before the next frame disables the button.
  void _confirm() {
    if (!_choosing && _notNow == null) widget.onConfirm();
  }

  Future<void> _choose() async {
    if (_choosing || widget.working != null || widget.blocked != null) return;
    final question = widget.store.state.dialog;
    final before = _path.text;
    setState(() => _pickerError = null);
    String? picked;
    String? error;
    String? refused;
    try {
      picked = await choosePath(
        context,
        widget.store.state,
        widget.store.dispatch,
        widget.choice,
      );
    } on PlatformException catch (e) {
      switch (e.code) {
        case 'exists':
          refused = _exists;
        case 'path':
          refused = 'Cannot use that path. Choose another or type it below.';
        default:
          error = _unavailable;
      }
    } on MissingPluginException {
      error = _unavailable;
    }
    if (!mounted) return;
    // The peer can withdraw an action or replace the dialog while the
    // native picker is open. Never fill in a different question.
    if (question != widget.store.state.dialog ||
        widget.working != null ||
        widget.blocked != null ||
        _path.text != before) {
      return;
    }
    if (picked != null) {
      if (!safeLibraryLabel(picked)) {
        refused = 'Choose a path without control or direction characters.';
      } else {
        _notNow = null;
        _path.value = TextEditingValue(
          text: picked,
          selection: TextSelection.collapsed(offset: picked.length),
        );
        if (usesGtk) {
          widget.onChanged(picked);
        } else {
          await _typed(picked);
          if (!mounted) return;
        }
      }
    }
    setState(() {
      _pickerError = error;
      _notNow = refused ?? _notNow;
    });
    _focus.requestFocus();
  }

  /// Presses a button of the dialog that leaves it open: the keyboard
  /// goes back to the path, which is what there is to type in here.
  void _press(VoidCallback act) {
    act();
    _focus.requestFocus();
  }

  @override
  void dispose() {
    _focus.dispose();
    _path.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final working = widget.working;
    final blocked = working != null
        ? null
        : widget.blocked ??
              (_choosing ? stillChoosing : null) ??
              _notNow ??
              _problem(widget.path);
    final problem = widget.blocked ?? _pickerError ?? blocked;
    final ready = blocked == null && working == null;
    final (note, said, colour) = working != null
        ? ('working', working, look.aqua)
        : problem != null
        ? ('problem', problem, look.amber)
        : widget.refused != null
        ? ('refused', '${widget.refused}', look.amber)
        : ('shown', '${widget.shown} ${quotedPath(widget.path)}', look.soft);
    final stop = widget.onStop;
    // What does not fit the window at the person's text size scrolls.
    return SingleChildScrollView(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          ?widget.alternative,
          Text(widget.about, style: TextStyle(fontSize: 13, color: look.soft)),
          if (onDesktop && working == null)
            Align(
              alignment: Alignment.centerLeft,
              child: OutlinedButton.icon(
                onPressed: _choosing || widget.blocked != null ? null : _choose,
                icon: const Glyph(Icons.folder_open_outlined, size: 18),
                label: Text(widget.choice.label),
              ),
            ),
          const SizedBox(height: 8),
          Semantics(
            identifier: '${widget.kind}-path',
            container: true,
            child: TextField(
              controller: _path,
              focusNode: _focus,
              autofocus: true,
              decoration: InputDecoration(hintText: widget.hint),
              // What has been sent stays as it is until it is answered.
              // Refusing the edit, not making the field read-only: the
              // web engine throws when a field's read-only state changes.
              inputFormatters: [
                TextInputFormatter.withFunction(
                  (before, after) => widget.working != null ? before : after,
                ),
              ],
              onChanged: _typed,
              // Enter goes ahead and the keyboard stays: the dialog may
              // stay open, with a refusal to answer by typing.
              onEditingComplete: () {},
              onSubmitted: (_) => _confirm(),
            ),
          ),
          const SizedBox(height: 8),
          Semantics(
            identifier: '${widget.kind}-$note',
            container: true,
            child: Text(said, style: TextStyle(fontSize: 13, color: colour)),
          ),
          const SizedBox(height: 8),
          Align(
            alignment: Alignment.centerRight,
            child: working != null
                ? Semantics(
                    identifier: '${widget.kind}-stop',
                    container: true,
                    child: OffButton(
                      off: stop == null,
                      label: 'Stop',
                      child: TextButton(
                        onPressed: stop == null ? null : () => _press(stop),
                        child: const Text('Stop'),
                      ),
                    ),
                  )
                : Semantics(
                    identifier: '${widget.kind}-save',
                    container: true,
                    child: OffButton(
                      off: !ready,
                      label: widget.go,
                      child: TextButton(
                        onPressed: ready ? () => _press(_confirm) : null,
                        child: Text(widget.go),
                      ),
                    ),
                  ),
          ),
        ],
      ),
    );
  }
}

const publicOfferDetails =
    'The post includes the file name, size and ID of the encrypted copy.';
const publicFileAudience =
    'Everyone in this network, including future members, can download and keep the file.';

/// Asks for the file to offer in a chat, and says what offering does
/// (`doc/files.md`).
class FileOffer extends StatelessWidget {
  const FileOffer({super.key, required this.store});

  final Store store;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final s = store.state;
    final d = s.dialog;
    final path = d is FileOfferDialog ? d.path : '';
    final sent = d is FileOfferDialog ? d.sent : null;
    // The core's own account of the offer, once it has begun on it.
    final pending = switch (s.core.filePending) {
      final p? when sent != null && p.seq == sent => p,
      _ => null,
    };
    final chat = d is FileOfferDialog ? s.chat(d.chat)?.name : null;
    final limit = s.core.networkId == null ? s.core.fileMaxBytes : null;
    final instruction = onDesktop
        ? 'Choose a file on this device or enter its full path'
        : 'Type the full path of one file on this device';
    final audience = d is FileOfferDialog && s.isDirect(d.chat)
        ? 'Sharing privately with \u2068${s.networkAccountName(d.chat.substring(1))}\u2069. '
              'Devices on both accounts can download and keep a copy. '
              'The path stays on this device.'
        : s.core.networkId != null
        ? 'Sharing in ${chat ?? 'this channel'}. $publicFileAudience '
              '$publicOfferDetails The path stays on this device.'
        : 'Its name, its size and a fingerprint of its contents are shared '
              'in ${chat ?? 'the conversation'} now. The file itself goes '
              'only to the other device of this pairing, '
              'when it downloads it. If you withdraw it later, copies '
              'already saved stay saved.';
    // The name the file is shared under is the last part of its path.
    final name = splitPath(path).$2;
    final working = sent == null
        ? null
        : pending == null
        ? 'Reading “$name”…'
        : fileWork(pending, stoppable: false).status;
    final stop = sent != null && pending != null && s.fileStoppable(pending)
        ? () => store.dispatch(StopFileWork(sent))
        : null;
    if (d is FileOfferDialog && d.selection != null) {
      final paths = d.selection!;
      final blocked = s.attachBlocked(d.chat);
      final share = paths.length == 1
          ? 'Share the file'
          : 'Share ${paths.length} files';
      return SingleChildScrollView(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 8,
          children: [
            Focus(
              autofocus: true,
              child: Text(
                '$audience${limit == null ? '' : ' Up to ${byteSize(limit)} per file.'}'
                '${paths.length > 1 ? ' Files are shared one at a time. Closing skips the remaining files.' : ''}',
                style: TextStyle(fontSize: 13, color: look.soft),
              ),
            ),
            for (final path in paths)
              Row(
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          quotedPath(splitPath(path).$2),
                          style: const TextStyle(fontWeight: FontWeight.bold),
                        ),
                        Text(
                          quotedPath(path),
                          style: TextStyle(fontSize: 13, color: look.soft),
                        ),
                      ],
                    ),
                  ),
                  if (sent == null && paths.length > 1)
                    Hint.button(
                      'Remove ${splitPath(path).$2}',
                      const Glyph(Icons.close, size: 18),
                      () => store.dispatch(RemoveOffer(d, path)),
                    ),
                ],
              ),
            for (final (notice, color) in [
              if (working != null)
                (working, look.aqua)
              else if (blocked != null)
                (blocked, look.amber),
              if (d.refused case final refused?
                  when sent != null || blocked == null)
                (refused, look.amber),
            ])
              Semantics(
                liveRegion: true,
                child: Text(notice, style: TextStyle(color: color)),
              ),
            Wrap(
              alignment: WrapAlignment.end,
              spacing: 8,
              children: [
                TextButton(
                  onPressed: () => store.dispatch(const Escape()),
                  child: Text(sent == null ? 'Cancel' : 'Close'),
                ),
                if (working != null)
                  TextButton(onPressed: stop, child: const Text('Stop'))
                else
                  Semantics(
                    identifier: 'file-offer-save',
                    container: true,
                    child: FilledButton(
                      onPressed: blocked == null
                          ? () => store.dispatch(ConfirmOffer(d))
                          : null,
                      child: Text(share),
                    ),
                  ),
              ],
            ),
          ],
        ),
      );
    }
    // Enter can follow the last keystroke before the next build. Follow
    // only edits made by this field, never a replacement dialog.
    var review = d;
    return PathAsk(
      store: store,
      choice: PathChoice.open,
      kind: 'file-offer',
      about:
          '$instruction${limit == null ? '' : ', of up to ${byteSize(limit)}'}. '
          '$audience Lalia reads the file into its own storage: what you '
          'change in it afterwards is not shared.',
      alternative:
          d is FileOfferDialog && sent == null && s.canChooseFolder(d.chat)
          ? Align(
              alignment: Alignment.centerLeft,
              child: Semantics(
                identifier: 'library-open',
                container: true,
                child: TextButton(
                  onPressed: () => store.dispatch(const BrowseLibrary()),
                  child: const Text('Browse a private folder…'),
                ),
              ),
            )
          : null,
      path: path,
      hint: pathHint('file'),
      shown: 'Shares “$name”, read from',
      go: 'Share the file',
      blocked: d is FileOfferDialog ? s.attachBlocked(d.chat) : null,
      refused: d is FileOfferDialog ? d.refused : null,
      working: working,
      onStop: stop,
      onChanged: (text) {
        if (store.state.dialog != review) return;
        store.dispatch(OfferPath(text));
        review = store.state.dialog;
      },
      onConfirm: () {
        if (review case final FileOfferDialog offer) {
          store.dispatch(ConfirmOffer(offer));
        }
      },
    );
  }
}

/// What the core is doing on disk for a file of [chat] that has no card
/// yet, over the chat's composer: a file being read to be offered, how
/// far it is, and the way to stop it.
class FileWork extends StatelessWidget {
  const FileWork({super.key, required this.store, required this.chat});

  final Store store;
  final String chat;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final s = store.state;
    final pending = s.fileWork(chat);
    if (pending == null) return const SizedBox.shrink();
    final view = fileWork(pending, stoppable: s.fileStoppable(pending));
    final scale = lineScale(context);
    final line = lineHeight * scale;
    final progress = view.progress;
    final stop = view.stop;
    return Semantics(
      identifier: ident('file-work', chat),
      container: true,
      explicitChildNodes: true,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(16, 0, 16, 0),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          children: [
            Wrap(
              spacing: 8,
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  view.status,
                  strutStyle: logStrut,
                  style: TextStyle(fontSize: 13, color: look.aqua),
                ),
                if (pending.seq != null)
                  Semantics(
                    identifier: ident('file-work-stop', chat),
                    container: true,
                    child: ConstrainedBox(
                      constraints: BoxConstraints(minHeight: line),
                      child: OffButton(
                        off: stop == null,
                        label: 'Stop',
                        child: TextButton(
                          style: TextButton.styleFrom(
                            padding: const EdgeInsets.symmetric(horizontal: 8),
                            minimumSize: Size.zero,
                            tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                            textStyle: const TextStyle(fontSize: 13),
                          ),
                          onPressed: stop == null
                              ? null
                              : () => store.dispatch(StopFileWork(stop)),
                          child: const Text('Stop', strutStyle: logStrut),
                        ),
                      ),
                    ),
                  ),
              ],
            ),
            if (progress != null)
              Semantics(
                identifier: ident('file-work-progress', chat),
                container: true,
                label: 'Read',
                value: '${(progress * 100).floor()}%',
                child: SizedBox(
                  height: line / 2,
                  child: Center(
                    child: ExcludeSemantics(
                      child: LinearProgressIndicator(
                        value: progress,
                        minHeight: 4 * scale,
                        color: look.aqua,
                        backgroundColor: look.line,
                      ),
                    ),
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }
}

/// Asks for the place to save a copy at.
class FileExport extends StatelessWidget {
  const FileExport({super.key, required this.store});

  final Store store;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final d = s.dialog;
    final open = d is FileExportDialog && d.open;
    final sent = d is FileExportDialog ? d.sent : null;
    // The core's own account of the saving, once it has begun on it.
    final pending = switch (s.core.filePending) {
      final p? when sent != null && p.seq == sent => p,
      _ => null,
    };
    final saving = pending == null
        ? 'Saving a copy…'
        : fileWork(pending, stoppable: false).status;
    final instruction = onDesktop
        ? 'Choose where to save the new file or enter its full path.'
        : 'Type the full path of a new file on this device.';
    return PathAsk(
      store: store,
      choice: PathChoice.save,
      kind: 'file-export',
      about:
          '$instruction Nothing that is already there is replaced.'
          '${open ? ' The copy is opened once it is saved; the file '
                    'Lalia keeps is never handed to another program.' : ''}',
      path: d is FileExportDialog ? d.path : '',
      hint: pathHint('copy'),
      shown: open ? 'Will be saved and opened as' : 'Will be saved as',
      go: open ? 'Save a copy and open it' : 'Save a copy',
      blocked: s.diskNotice,
      refused: d is FileExportDialog ? d.refused : null,
      // Closed before the copy is saved, the dialog takes the path
      // with it, and nothing is left to open the copy from.
      working: sent == null
          ? null
          : open
          ? '$saving It is opened when it is saved, if this is still open.'
          : saving,
      onStop: sent != null && pending != null && s.fileStoppable(pending)
          ? () => store.dispatch(StopFileWork(sent))
          : null,
      onChanged: (text) => store.dispatch(ExportPath(text)),
      onConfirm: () => store.dispatch(const ConfirmExport()),
    );
  }
}
