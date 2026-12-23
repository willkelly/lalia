part of 'model.dart';

/// Downloads are explicit, session-local requests. The peer downloads to
/// its cache first; only a successful export creates a user-visible copy.
class DownloadFiles extends UiEvent {
  DownloadFiles(List<FileRow> files) : files = List.unmodifiable(files);
  final List<FileRow> files;
}

class CancelDownloads extends UiEvent {
  const CancelDownloads();
}

/// The destination of a completed save, never the peer's private file path.
class DownloadReceipt {
  DownloadReceipt(this.path, {this.file, this.count = 1});
  final String path;
  final FileKey? file;
  final int count;
  String get directory => _parent(path);
}

class FinishDownload extends UiEvent {
  const FinishDownload(this.receipt, {this.reveal = false});
  final DownloadReceipt receipt;
  final bool reveal;
}

class OpenFolderCopy extends UiEvent {
  const OpenFolderCopy(this.dialog, this.entry, {this.reveal = false});
  final FolderDialog dialog;
  final FolderEntry entry;
  final bool reveal;
}

String _parent(String path) => path.substring(0, path.lastIndexOf('/') + 1);

class PrepareDownload extends Effect {
  PrepareDownload(this.destination, this.filename);
  final String? destination;
  final String filename;
}

class DownloadReady extends UiEvent {
  const DownloadReady(this.request, this.path);
  final PrepareDownload request;
  final String? path;
}

typedef _Copy = ({FileRow file, String path, String? revision});

class DownloadQueue {
  DownloadQueue(this.request, this.destination);
  final DownloadFiles request;
  final String? destination;
  List<FileRow> get files => request.files;
  int index = 0;
  FileRow get current => files[index];
  String? path;
  int? sent;
  bool fetching = false;
  bool cancelling = false;
  PrepareDownload? preparing;

  DownloadQueue copy() => DownloadQueue(request, destination)
    ..index = index
    ..path = path
    ..sent = sent
    ..fetching = fetching
    ..cancelling = cancelling
    ..preparing = preparing;
}

FileKey keyOf(FileRow file) =>
    (chat: file.chat, sender: file.sender, id: file.id);

extension Downloads on UiState {
  String? folderCopy(FolderShare share, FolderEntry entry) =>
      _folderCopies[(share.sender, share.revision, entry)];

  bool canDownload(FileRow file) =>
      coreStopped == null &&
      core.networkId != null &&
      !core.simulated &&
      !file.folder &&
      validFolderComponent(file.filename) &&
      !fileBusy(file) &&
      (file.controls.contains('download') && canTransferIn(file.chat) ||
          file.controls.contains('export') && _fileChat(file.chat));

  String? savedPath(FileRow file) {
    final saved = _copies[keyOf(file)];
    return saved != null &&
            UiState._sameFile(saved.file, file) &&
            saved.file.filename == file.filename &&
            saved.revision == folderRevision(file) &&
            _fileChat(file.chat)
        ? saved.path
        : null;
  }
}

void _downloads(UiState s, UiEvent event, _Wiring w) {
  final q = s.downloads;
  if (q == null) return;
  if (event is! CoreSnapshot &&
      event is! DownloadFiles &&
      event is! DownloadReady &&
      event is! CancelDownloads &&
      event is! FileAct &&
      event is! StopFileWork) {
    return;
  }
  void fail(String reason) {
    s.downloads = null;
    s.downloadError = reason;
    s.lastError = reason;
  }

  final key = keyOf(q.current);
  final liveFiles = {for (final f in s.searchableFiles) keyOf(f): f};
  final file = liveFiles[key];
  if (s.coreStopped != null ||
      s.core.folders?.destination != q.destination ||
      q.files.skip(q.index).any((f) {
        final live = liveFiles[keyOf(f)];
        return live == null ||
            !UiState._sameFile(f, live) ||
            live.filename != f.filename;
      }) ||
      file == null) {
    fail('Download stopped. Check the files and destination and try again.');
    return;
  }
  if (event is FileAct &&
          event.file == key &&
          event.op == 'cancel' &&
          s.filing.values.any((a) => a.file == key && a.op == 'cancel') ||
      event is StopFileWork &&
          event.seq == q.sent &&
          s.stopping.containsValue(q.sent)) {
    s.downloads = null;
    return;
  }
  if (event is CancelDownloads) q.cancelling = true;
  if (q.cancelling) {
    // Download can be acknowledged before the first cancellable snapshot.
    // Never advance to an export or the next file after a stop request.
    if (q.sent != null && s.filing.containsKey(q.sent)) {
      if (s.core.filePending case final pending?
          when pending.seq == q.sent && s.fileStoppable(pending)) {
        _apply(s, StopFileWork(q.sent!), w);
      } else {
        return;
      }
    } else if (q.fetching && file.controls.contains('cancel')) {
      _apply(s, FileAct(key, 'cancel'), w);
    }
    s.downloads = null;
    return;
  }
  if (q.sent != null) {
    if (event is! CoreSnapshot || event.snapshot.seq != q.sent) return;
    final reply = event.snapshot;
    if (reply.error != null ||
        reply.fileError != null ||
        reply.rev != s.core.rev ||
        !q.fetching && !file.controls.contains('export')) {
      fail(s.lastError ?? 'Could not save this file. Try Save as…');
      return;
    }
    q.sent = null;
    if (!q.fetching) {
      s._copies[key] = (file: file, path: q.path!, revision: null);
      if (++q.index == q.files.length) {
        s.completedDownload = DownloadReceipt(
          q.path!,
          file: key,
          count: q.files.length,
        );
        s.downloads = null;
        return;
      }
      q.path = null;
      _downloads(s, event, w);
      return;
    }
  }
  if (s.fileBusy(file)) return;
  if (!file.controls.contains('export')) {
    if (q.fetching) {
      if (!const {
        'waiting',
        'fetching',
        'verifying',
        'publishing',
      }.contains(file.download)) {
        fail('Download stopped. Check the file and try again.');
      }
      return;
    }
    if (!s.canDownload(file)) {
      fail('This file is no longer available.');
      return;
    }
    q.fetching = true;
    q.sent = s.nextSeq;
    _askFile(s, w.effects, key, 'download');
    return;
  }
  q.fetching = false;
  final path = q.path;
  if (path == null) {
    if (q.preparing == null) {
      w.effects.add(
        q.preparing = PrepareDownload(q.destination, file.filename),
      );
    }
    return;
  }
  if (s.diskBusy) return;
  if (pathProblem(path) != null) {
    fail('Choose a destination with Save as…');
    return;
  }
  q.sent = s.nextSeq;
  _askFile(s, w.effects, key, 'export', path: path);
}
