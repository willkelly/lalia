part of 'model.dart';

String? _folderRefusal(Snapshot snap) {
  final error = snap.error ?? snap.errorKind;
  if (error == null || !RegExp(r'^[a-z_]+$').hasMatch(error)) return error;
  return switch (error) {
    'stale_folder' || 'folder_unavailable' =>
      'That folder is no longer available. Check the device connection.',
    'stale_review' || 'folder_changed' || 'invalid_page' =>
      'The folder changed. Check the latest listing and review again.',
    'folder_busy' => 'Wait for the folder operation to finish or cancel it.',
    'invalid_path' || 'invalid_folder' =>
      'Check the folder name and path. Use a full path without links.',
    'not_trusted' => 'Folder sharing is no longer available here.',
    'storage' || 'destination_exists' => fileErrorText(error),
    _ =>
      'Could not complete the folder operation. Check the folder and try again.',
  };
}

String? folderPathProblem(String path, {required bool source}) {
  if (!source && path.isNotEmpty && splitPath(path).$2.isEmpty) {
    return 'End the path with a new directory name, without a trailing '
        '${isWindowsPath(path) ? r'\' : '/'}.';
  }
  if (pathProblem(path, folder: source) case final error?) return error;
  if (!safeLibraryLabel(path) || !validFolderComponent(lastName(path))) {
    return 'Use a visible folder name without control characters.';
  }
  return null;
}

extension SharedFolders on UiState {
  bool get canSetDownloads =>
      core.folders?.supportsSync == true && hasFolders(generalChannel.id);

  // A device-wide preference uses General even from a DM or a note.
  String? get folderChat => switch (dialog) {
    SettingsDialog() || FolderDialog(fromSettings: true) => generalChannel.id,
    _ => activeChat,
  };

  bool hasFolders(String id) =>
      (id == generalChannel.id ||
          core.folders?.publicChannels == true && isNative(id)) &&
      core.folders != null &&
      core.networkId != null &&
      core.localEndpoint != null &&
      core.filePeer == null &&
      coreStopped == null &&
      canAttachIn(id) &&
      chat(id)?.kind == 'channel' &&
      chat(id)?.encrypted == true;

  FolderShare? get myFolder => core.folders?.shares[core.localEndpoint];

  // Reopening the directory elsewhere cannot retarget the private review.
  // Once approved, a root belongs to the network, not the launch channel.
  String? get _reviewChat {
    final view = core.folders!;
    final chat = view.publicChannels
        ? (myFolder == null ? view.reviewChat : activeChat)
        : generalChannel.id;
    return chat != null && hasFolders(chat) ? chat : null;
  }

  FolderShare? liveFolder(String sender) {
    final share = core.folders?.shares[sender];
    return sender == core.localEndpoint || online && share?.online == true
        ? share
        : null;
  }

  FolderShare? retrySource(FolderSubscription follow) {
    if (core.folders?.supportsSync != true ||
        core.folders?.canRetry != true ||
        follow.status != FolderSync.failed ||
        follow.sender == core.localEndpoint) {
      return null;
    }
    final share = liveFolder(follow.sender);
    return share?.name == follow.name ? share : null;
  }

  FolderShare? restoreSource(FolderSubscription follow, {bool folder = false}) {
    final supported = folder
        ? core.folders?.canRestoreFolder == true
        : core.folders?.canRestore == true && follow.removed != null;
    if (!supported ||
        follow.status != FolderSync.current ||
        follow.sender == core.localEndpoint) {
      return null;
    }
    final share = liveFolder(follow.sender);
    return share?.name == follow.name ? share : null;
  }

  Iterable<FolderShare> get liveFolders => core.folders!.shares.values.where(
    (share) => liveFolder(share.sender) != null,
  );

  String? folderNotice(String id) {
    if (!hasFolders(id)) return null;
    final view = core.folders!;
    if (view.busy) return 'Scanning shared folder';
    if (view.problem != null) return 'Shared folder needs attention';
    if (view.review != null) return 'Review folder changes';
    if (view.save != null) return 'Downloading folder';
    if (view.follows.any((f) => f.status == FolderSync.failed)) {
      return 'Folder sync failed';
    }
    if (view.follows.any((f) => f.status == FolderSync.syncing)) {
      return 'Syncing folders';
    }
    return null;
  }

  String? folderRevision(FileRow f) =>
      f.folder ? core.folders?.shares[f.sender]?.revision : null;

  /// Do not weaken the signed post join for ordinary General offers.
  /// A folder card is independently addressed by its sender and file ID.
  FileRow? folderFile(FileKey key) {
    if (key.chat != generalChannel.id || !hasFolders(key.chat)) return null;
    final view = core.folders!;
    final share = liveFolder(key.sender);
    if (share == null) return null;
    FileRow? card;
    for (final row in core.files ?? const <FileRow>[]) {
      if (!row.sameKey(key.chat, key.sender, key.id)) continue;
      if (card != null ||
          !row.folder ||
          row.postId != null ||
          row.recipient != key.chat ||
          row.outgoing != (key.sender == core.localEndpoint) ||
          !isEndpointId(row.id) ||
          !validFolderComponent(row.filename)) {
        return null;
      }
      card = row;
    }
    if (card == null) return null;
    final page = view.page;
    if (page != null &&
        page.sender == key.sender &&
        page.revision == share.revision) {
      for (final entry in page.entries) {
        if (entry.id == key.id) {
          return entry.size == card.blob.size &&
                  entry.path.split('/').last == card.filename
              ? card
              : null;
        }
      }
    }
    // Transfers and saved copies can outlive the selected page.
    return card.folderDownload ? card : null;
  }
}

extension FolderTransfer on FileRow {
  bool get folderDownload =>
      folder &&
      !outgoing &&
      const {
        'waiting',
        'fetching',
        'verifying',
        'publishing',
        'cached',
        'failed',
      }.contains(download);
}

enum FolderPanel {
  home,
  choose,
  scan,
  review,
  stop,
  rebind,
  browse,
  destination,
  save,
  downloads,
}

const removedPageSize = 5;

extension Removals on FolderSubscription {
  (String, String, String) get _key => (sender, name, prefix);

  int get removedCount => removedFolders.length + (removed?.length ?? 0);

  bool get canRestoreAll =>
      removed?.where((file) => file.available).skip(1).isNotEmpty ?? false;
}

/// A breadcrumb remembers which page opened the next directory. It never
/// keeps the listing, or the browser history that led to this place.
class FolderPlace {
  const FolderPlace({this.directory, this.offset = 0, this.parent});
  final FolderEntry? directory;
  final int offset;
  final FolderPlace? parent;
  String get prefix => directory?.path ?? '';
}

class FolderTrail {
  const FolderTrail(this.place, this.rest);
  final FolderPlace place;
  final FolderTrail? rest;
}

class FolderDialog extends Dialog {
  FolderDialog(
    this.panel, {
    this.fromSettings = false,
    this.path = '',
    this.target,
    this.rebind,
    this.replacementEmpty,
    this.autoPublish = false,
    this.place = const FolderPlace(),
    this.back,
    this.forward,
    this.removedOffsets = const {},
  });
  @override
  Object get form => (FolderDialog, panel, target?.sender, fromSettings);
  @override
  bool holds(UiState s) => switch (panel) {
    FolderPanel.choose || FolderPanel.destination => path.isNotEmpty,
    FolderPanel.downloads => path != (s.core.folders?.destination ?? ''),
    _ => false,
  };
  final FolderPanel panel;
  @override
  final bool fromSettings;
  final String path;
  final FolderShare? target;
  final FolderRebind? rebind;
  final bool? replacementEmpty;
  final bool autoPublish;
  final FolderPlace place;
  final FolderTrail? back, forward;
  String get prefix => place.prefix;
  int get offset => place.offset;
  final Map<(String, String, String), int> removedOffsets;

  int removedOffset(FolderSubscription follow) {
    final start = removedOffsets[follow._key] ?? 0;
    return start < follow.removedCount ? start : 0;
  }

  // Folders come first, even when none of their files are currently offered.
  Iterable<String> removedFolderPage(FolderSubscription follow) =>
      follow.removedFolders.skip(removedOffset(follow)).take(removedPageSize);

  Iterable<FolderRemoval> removedFilePage(FolderSubscription follow) {
    final start = removedOffset(follow) - follow.removedFolders.length;
    return (follow.removed ?? const [])
        .skip(start < 0 ? 0 : start)
        .take(removedPageSize - removedFolderPage(follow).length);
  }

  FolderDialog _visit(FolderPlace next) => FolderDialog(
    FolderPanel.browse,
    target: target,
    place: next,
    back: next.prefix == prefix ? back : FolderTrail(place, back),
    forward: next.prefix == prefix ? forward : null,
  );

  FolderDialog? _step(bool ahead) {
    final trail = ahead ? forward : back;
    if (trail == null) return null;
    return FolderDialog(
      FolderPanel.browse,
      target: target,
      place: trail.place,
      back: ahead ? FolderTrail(place, back) : trail.rest,
      forward: ahead ? trail.rest : FolderTrail(place, forward),
    );
  }

  FolderPage? pageIn(FolderView view) {
    final page = view.page;
    return panel == FolderPanel.browse &&
            page != null &&
            page.sender == target!.sender &&
            page.revision == target!.revision &&
            page.prefix == prefix &&
            page.offset == offset &&
            page.total <= (place.directory?.count ?? target!.count)
        ? page
        : null;
  }

  @override
  Map<String, Object?> toJson() => {'dialog': 'folders', 'panel': panel.name};
}

sealed class FolderEvent extends UiEvent {
  const FolderEvent();
}

/// Enter from a public channel's header, attachment picker or shared files.
class ShowFolders extends FolderEvent {
  const ShowFolders([this.from]) : choose = false, chat = null;
  const ShowFolders.header(this.chat, {this.choose = false}) : from = null;
  final Dialog? from;
  final String? chat;
  final bool choose;
}

class OpenDownloads extends UiEvent {
  const OpenDownloads();
}

class FolderPath extends FolderEvent {
  const FolderPath(this.path);
  final String path;
}

class FolderNavigate extends FolderEvent {
  const FolderNavigate(this.dialog, this.panel);
  final FolderDialog dialog;
  final FolderPanel panel;
}

class FolderHistory extends FolderEvent {
  const FolderHistory({required this.forward});
  final bool forward;
}

class FolderReviewChoice extends FolderEvent {
  const FolderReviewChoice(this.dialog, this.enabled);
  final FolderDialog dialog;
  final bool enabled;
}

class FolderReviewReplacement extends FolderEvent {
  const FolderReviewReplacement(this.dialog, this.view, this.follow);
  final FolderDialog dialog;
  final FolderView view;
  final FolderSubscription follow;
}

class FolderRemovedPage extends FolderEvent {
  const FolderRemovedPage(this.dialog, this.follow, this.offset);
  final FolderDialog dialog;
  final FolderSubscription follow;
  final int offset;
}

/// Bind even an unaddressed cancel or rescan to what was on the screen.
class FolderAct extends FolderEvent {
  const FolderAct(this.dialog, this.view, this.action);
  final Dialog dialog;
  final FolderView view;
  final FolderAction action;
}

class DownloadSelection extends FolderEvent {
  const DownloadSelection(this.dialog, this.view, this.files);
  final FolderDialog dialog;
  final FolderView view;
  final List<FolderEntry> files;
}

class CancelSelection extends FolderEvent {
  const CancelSelection();
}

/// A folder save starts with a receipt and finishes on a later snapshot.
/// Capture the authorized entries once. Browsing another page does not
/// change the source, revision, paths or destination of queued downloads.
typedef FolderBatch = ({
  String chat,
  FolderDialog listing,
  FolderShare share,
  String name,
  List<FolderEntry> files,
  int index,
  String? destination,
  String? previousSave,
  int sent,
  bool cancelling,
});

void _advanceFolderBatch(UiState before, UiState s, List<Effect> effects) {
  final batch = s.folderBatch;
  if (batch == null ||
      s.core == before.core &&
          s.folderSeq == before.folderSeq &&
          batch == before.folderBatch) {
    return;
  }
  final view = s.core.folders;
  final share = batch.share;
  final page = view == null ? null : batch.listing.pageIn(view);
  final save = view?.save;
  if (view == null ||
      !view.supportsSync && batch.listing.panel != FolderPanel.save ||
      !s.hasFolders(batch.chat) ||
      s.liveFolder(share.sender)?.revision != share.revision ||
      view.destination != batch.destination ||
      page != null &&
          !batch.files.skip(batch.index).every(page.entries.contains) ||
      save != null &&
          (save.sender != share.sender || save.revision != share.revision) ||
      view.problem != null) {
    s.folderBatch = null;
    s.lastError =
        view?.problem ??
        'Download stopped. Check the folder and select the files again.';
    if (s.dialog is FolderDialog) s.folderError ??= s.lastError;
    return;
  }
  if (s.folderSeq != null) return;
  if (batch.cancelling) {
    s.folderBatch = null;
    if (save != null) {
      s.folderSeq = s.nextSeq;
      _send(s, effects, Command.folder(batch.chat, const FolderCancelSave()));
    }
    return;
  }
  if (save != null) return;
  s.folderBatch = null;
  final path = view.saved;
  if (path == null ||
      path == batch.previousSave ||
      pathProblem(path) != null ||
      !safeLibraryLabel(path) ||
      batch.listing.panel == FolderPanel.save && path != batch.listing.path) {
    s.lastError = 'Download not confirmed.';
    if (s.dialog is FolderDialog) s.folderError = s.lastError;
    return;
  }
  if (batch.files.isNotEmpty) {
    s._folderCopies[(share.sender, share.revision, batch.files[batch.index])] =
        path;
  }
  final next = batch.index + 1;
  if (next >= batch.files.length) {
    s.completedDownload = DownloadReceipt(path, count: next);
    return;
  }
  _startFolderFile(s, effects, batch.chat, batch.listing, batch.files, next);
}

void _startFolderFile(
  UiState s,
  List<Effect> effects,
  String chat,
  FolderDialog listing,
  List<FolderEntry> files,
  int index,
) {
  final share = listing.target!;
  final entry = files[index];
  _startFolderSave(
    s,
    effects,
    chat,
    listing,
    share,
    FolderDownload(share.sender, share.revision, entry.path, file: true),
    entry.path.split('/').last,
    files: files,
    index: index,
  );
}

void _startFolderSave(
  UiState s,
  List<Effect> effects,
  String chat,
  FolderDialog listing,
  FolderShare share,
  FolderAction action,
  String name, {
  List<FolderEntry> files = const [],
  int index = 0,
}) {
  s.completedDownload = null;
  s.folderError = null;
  s.folderBatch = (
    chat: chat,
    listing: listing,
    share: share,
    name: name,
    files: files,
    index: index,
    destination: s.core.folders!.destination,
    previousSave: s.core.folders!.saved,
    sent: s.nextSeq,
    cancelling: false,
  );
  s.folderSeq = s.nextSeq;
  _send(s, effects, Command.folder(chat, action));
}

bool _validOffset(int offset, int total) =>
    offset >= 0 &&
    offset % folderPageSize == 0 &&
    (offset == 0 || offset < total);

FolderDialog? _browseTarget(
  FolderDialog dialog,
  FolderView view,
  FolderShare share,
  FolderBrowse action,
) {
  final prefix = action.prefix;
  final offset = action.offset;
  if (prefix == null || !view.supportsSync && prefix.isNotEmpty) return null;
  if (dialog.panel == FolderPanel.home && prefix.isEmpty && offset == 0) {
    return FolderDialog(FolderPanel.browse, target: share);
  }
  final page = dialog.pageIn(view);
  if (page == null || dialog.target != share) return null;
  if (prefix == page.prefix && _validOffset(offset, page.total)) {
    return dialog._visit(
      FolderPlace(
        directory: dialog.place.directory,
        offset: offset,
        parent: dialog.place.parent,
      ),
    );
  }
  for (final entry in page.entries) {
    if (offset == 0 && entry.directory && entry.path == prefix) {
      return dialog._visit(FolderPlace(directory: entry, parent: dialog.place));
    }
  }
  for (var up = dialog.place.parent; up != null; up = up.parent) {
    if (up.prefix == prefix && up.offset == offset) return dialog._visit(up);
  }
  return null;
}

bool _listedTarget(
  FolderDialog d,
  FolderView view,
  FolderShare share,
  String prefix, {
  required bool file,
}) {
  if (d.panel == FolderPanel.home) return !file && prefix.isEmpty;
  final page = d.pageIn(view);
  return d.target == share &&
      page != null &&
      (!file && page.prefix == prefix ||
          page.entries.any((e) => e.path == prefix && e.directory != file));
}

// A refreshed snapshot may keep the confirmation open, but never change
// which local directory or source revision the person is approving.
bool _currentReplacement(UiState s, FolderDialog dialog) {
  final action = dialog.rebind!;
  final follow = s.core.folders!.following(dialog.target!, action.prefix);
  return follow != null &&
      follow.path == dialog.path &&
      follow.replacement == action.replacement &&
      follow.replacementEmpty == dialog.replacementEmpty &&
      s.retrySource(follow)?.revision == action.revision;
}

void _folderEvent(UiState s, FolderEvent event, List<Effect> effects) {
  if (s.folderBatch case final batch?) {
    if (event is CancelSelection ||
        event is FolderAct &&
            event.action is FolderCancelSave &&
            event.dialog == s.dialog &&
            event.view == s.core.folders) {
      s.folderBatch = (
        chat: batch.chat,
        listing: batch.listing,
        share: batch.share,
        name: batch.name,
        files: batch.files,
        index: batch.index,
        destination: batch.destination,
        previousSave: batch.previousSave,
        sent: batch.sent,
        cancelling: true,
      );
      return;
    }
    if (event is! ShowFolders &&
        event is! FolderHistory &&
        !(event is FolderNavigate && event.panel == FolderPanel.home) &&
        !(event is FolderAct && event.action is FolderBrowse)) {
      return;
    }
  }
  final chat = s.folderChat;
  if (chat == null || !s.hasFolders(chat) || s.folderSeq != null) {
    return;
  }
  final view = s.core.folders!;
  final mine = s.myFolder;
  final autoPublish = view.supportsSync && mine != null && view.autoPublish;
  final d = s.dialog;
  final canChoose = mine == null && !view.busy && view.review == null;
  if (event is ShowFolders) {
    if (event.chat != null && event.chat != chat ||
        d != event.from ||
        !(d == null ||
            d is FileOfferDialog && d.chat == chat && d.sent == null ||
            d is FilesDialog && d.chat == chat)) {
      return;
    }
    s.dialog = FolderDialog(
      (event.choose || d is FileOfferDialog) && canChoose
          ? FolderPanel.choose
          : d == null && view.review != null && !view.busy
          ? FolderPanel.review
          : FolderPanel.home,
      autoPublish: autoPublish,
    );
    s.folderError = null;
    return;
  }
  if (d is SettingsDialog &&
      event is FolderAct &&
      event.dialog == d &&
      event.view == view &&
      view.supportsSync &&
      event.action is FolderReshare) {
    final action = event.action;
    if (action is FolderReshare && action.enabled != view.reshare) {
      s.folderSeq = s.nextSeq;
      s.folderError = null;
      _send(s, effects, Command.folder(chat, action));
    }
    return;
  }
  if (d is! FolderDialog) return;
  if (d.fromSettings && event is! FolderPath && event is! FolderAct) return;
  switch (event) {
    case ShowFolders():
      return;
    case CancelSelection():
      return;
    case FolderHistory(:final forward):
      final share = d.target;
      if (share == null ||
          !view.supportsSync ||
          d.pageIn(view) == null ||
          s.liveFolder(share.sender) != share) {
        return;
      }
      final next = d._step(forward);
      if (next == null) return;
      final browse = FolderBrowse(
        share.sender,
        share.revision,
        next.offset,
        prefix: next.prefix,
      );
      s.dialog = next;
      s.folderSeq = s.nextSeq;
      _send(s, effects, Command.folder(chat, browse));
    case DownloadSelection(:final dialog, view: final seen, :final files):
      final page = d.pageIn(view);
      if (dialog != d ||
          seen != view ||
          !view.supportsSync ||
          view.save != null ||
          view.problem != null ||
          page == null ||
          page.sender == s.core.localEndpoint ||
          s.liveFolder(page.sender) != d.target ||
          files.isEmpty ||
          files.length > page.entries.length ||
          files.toSet().length != files.length ||
          files.any((e) => e.directory || !page.entries.contains(e))) {
        return;
      }
      _startFolderFile(s, effects, chat, d, List.unmodifiable(files), 0);
    case FolderReviewReplacement(
      :final dialog,
      view: final seen,
      :final follow,
    ):
      final share = s.retrySource(follow);
      final token = follow.replacement;
      if (dialog != d ||
          d.panel != FolderPanel.home ||
          seen != view ||
          !view.follows.contains(follow) ||
          share == null ||
          token == null) {
        return;
      }
      s.dialog = FolderDialog(
        FolderPanel.rebind,
        target: share,
        path: follow.path,
        replacementEmpty: follow.replacementEmpty,
        rebind: FolderRebind(
          share.sender,
          share.revision,
          follow.prefix,
          token,
        ),
      );
    case FolderRemovedPage(:final dialog, :final follow, :final offset):
      if (dialog != d ||
          d.panel != FolderPanel.home ||
          !view.follows.contains(follow) ||
          offset < 0 ||
          offset % removedPageSize != 0 ||
          offset >= follow.removedCount) {
        return;
      }
      s.dialog = FolderDialog(
        FolderPanel.home,
        removedOffsets: {...d.removedOffsets, follow._key: offset},
      );
      return;
    case FolderReviewChoice(:final dialog, :final enabled):
      if (!view.supportsSync ||
          dialog != d ||
          d.panel != FolderPanel.review ||
          view.review == null) {
        return;
      }
      s.dialog = FolderDialog(FolderPanel.review, autoPublish: enabled);
    case FolderPath(:final path):
      if (d.panel != FolderPanel.destination &&
          d.panel != FolderPanel.downloads &&
          !(d.panel == FolderPanel.choose && canChoose)) {
        return;
      }
      s.dialog = FolderDialog(
        d.panel,
        path: path,
        target: d.target,
        fromSettings: d.fromSettings,
      );
    case FolderNavigate(:final dialog, :final panel):
      if (dialog != d) return;
      switch (panel) {
        case FolderPanel.home:
          break;
        case FolderPanel.downloads:
          if (!view.supportsSync || d.panel != FolderPanel.home) return;
          s.dialog = FolderDialog(panel, path: view.destination ?? '');
          s.folderError = null;
          return;
        case FolderPanel.choose:
          if (!canChoose) return;
        case FolderPanel.review:
          if (view.busy || view.review == null) return;
        case FolderPanel.stop:
          if (mine == null || view.busy) return;
        case FolderPanel.destination || FolderPanel.save:
          final target = d.target;
          if (target == null ||
              target.sender == s.core.localEndpoint ||
              !target.online ||
              view.save != null ||
              s.liveFolder(target.sender) != target) {
            return;
          }
          if (panel == FolderPanel.save &&
              (d.panel != FolderPanel.destination ||
                  folderPathProblem(d.path, source: false) != null)) {
            return;
          }
          if (panel == FolderPanel.destination &&
              !(d.panel == FolderPanel.browse && d.prefix.isEmpty) &&
              d.panel != FolderPanel.save) {
            return;
          }
          s.dialog = FolderDialog(panel, target: target, path: d.path);
          s.folderError = null;
          return;
        case FolderPanel.scan || FolderPanel.browse || FolderPanel.rebind:
          return;
      }
      s.dialog = FolderDialog(
        panel,
        target: panel == FolderPanel.stop ? mine : null,
        autoPublish: panel == FolderPanel.review && autoPublish,
      );
    case FolderAct(:final dialog, view: final seen, :var action):
      if (dialog != d || view != seen) return;
      if (d.fromSettings && action is! FolderDestination) return;
      final review = view.review;
      final target = action is FolderReviewPage || action is FolderConfirm
          ? s._reviewChat
          : chat;
      if (target == null) return;
      switch (action) {
        case FolderDownload() ||
                FolderFollow() ||
                FolderCheck() ||
                FolderRestore() ||
                FolderRestoreSubfolder() ||
                FolderRetry() ||
                FolderRebind() ||
                FolderUnfollow() ||
                FolderDestination() ||
                FolderReshare() ||
                FolderAutoPublish() ||
                FolderConfirm(autoPublish: true)
            when !view.supportsSync:
          return;
        case FolderChoose(:final path):
          if (d.panel != FolderPanel.choose ||
              !canChoose ||
              path != d.path ||
              folderPathProblem(path, source: true) != null) {
            return;
          }
          s.dialog = FolderDialog(FolderPanel.scan, path: path);
        case FolderRescan():
          if (d.panel != FolderPanel.home ||
              mine == null ||
              review != null ||
              view.busy) {
            return;
          }
          s.dialog = FolderDialog(FolderPanel.scan);
        case FolderCancel():
          if (!view.busy && review == null) return;
          s.dialog = FolderDialog(FolderPanel.home);
        case FolderReviewPage(:final id, :final offset):
          if (d.panel != FolderPanel.review ||
              view.busy ||
              review == null ||
              review.id != id ||
              !_validOffset(offset, review.total)) {
            return;
          }
        case FolderConfirm(:final id, :final autoPublish):
          if (d.panel != FolderPanel.review ||
              view.busy ||
              review?.id != id ||
              autoPublish != d.autoPublish) {
            return;
          }
          s.dialog = FolderDialog(FolderPanel.home);
        case FolderStop(:final revision):
          if (d.panel != FolderPanel.stop ||
              view.busy ||
              mine?.revision != revision ||
              d.target?.revision != revision) {
            return;
          }
          s.dialog = FolderDialog(FolderPanel.home);
        case FolderBrowse(:final sender, :final revision):
          final share = s.liveFolder(sender);
          if (share == null || share.revision != revision) return;
          final next = _browseTarget(d, view, share, action);
          if (next == null) return;
          s.dialog = next;
          if (!view.supportsSync) {
            // Older cores reject unknown command fields, even an empty prefix.
            action = FolderBrowse(
              sender,
              revision,
              action.offset,
              prefix: null,
            );
          }
        case FolderDownload(:final sender, :final revision, :final prefix) ||
            FolderFollow(:final sender, :final revision, :final prefix):
          final share = s.liveFolder(sender);
          if (share == null ||
              sender == s.core.localEndpoint ||
              share.revision != revision ||
              !_listedTarget(
                d,
                view,
                share,
                prefix,
                file: action is FolderDownload && action.file,
              )) {
            return;
          }
          if (action is FolderDownload) {
            if (view.save != null) return;
            if (action.file) {
              final entry = d
                  .pageIn(view)!
                  .entries
                  .singleWhere((e) => e.path == prefix);
              _startFolderFile(s, effects, chat, d, [entry], 0);
            } else {
              _startFolderSave(
                s,
                effects,
                chat,
                d,
                share,
                action,
                prefix.isEmpty
                    ? share.name ?? 'Shared folder'
                    : prefix.split('/').last,
              );
            }
            return;
          }
          if (action is FolderFollow &&
              (share.name == null || view.following(share, prefix) != null)) {
            return;
          }
        case FolderRetry(:final sender, :final revision, :final prefix):
          final share = view.shares[sender];
          if (d.panel != FolderPanel.home || share == null) return;
          final follow = view.following(share, prefix);
          if (follow == null || s.retrySource(follow)?.revision != revision) {
            return;
          }
        case FolderRebind():
          if (d.panel != FolderPanel.rebind ||
              action != d.rebind ||
              !_currentReplacement(s, d)) {
            return;
          }
          s.dialog = FolderDialog(FolderPanel.home);
        case FolderCheck(:final sender, :final revision, :final prefix) ||
            FolderRestore(:final sender, :final revision, :final prefix) ||
            FolderRestoreSubfolder(
              :final sender,
              :final revision,
              :final prefix,
            ):
          final share = view.shares[sender];
          if (d.panel != FolderPanel.home ||
              share == null ||
              share.revision != revision) {
            return;
          }
          final follow = view.following(share, prefix);
          final folder = action is FolderRestoreSubfolder;
          if (follow == null ||
              s.restoreSource(follow, folder: folder) == null) {
            return;
          }
          if (action is FolderRestoreSubfolder) {
            if (!d.removedFolderPage(follow).contains(action.path)) return;
          } else if (action is FolderRestore) {
            final path = action.path;
            if (path == null) {
              if (!follow.canRestoreAll) return;
            } else if (!d
                .removedFilePage(follow)
                .any((file) => file.path == path && file.available)) {
              return;
            }
          }
        case FolderUnfollow(:final sender, :final name, :final prefix):
          if (!view.follows.any(
            (f) => f.sender == sender && f.name == name && f.prefix == prefix,
          )) {
            return;
          }
          if (d.panel != FolderPanel.home &&
              (d.target?.sender != sender ||
                  d.target?.name != name ||
                  !_listedTarget(d, view, d.target!, prefix, file: false))) {
            return;
          }
        case FolderDestination(:final path):
          if (d.panel != FolderPanel.downloads ||
              d.path != path ||
              pathProblem(path, folder: true) != null) {
            return;
          }
        case FolderReshare(:final enabled):
          if (d.panel != FolderPanel.home || view.reshare == enabled) return;
        case FolderAutoPublish(:final revision, :final enabled):
          if (d.panel != FolderPanel.home ||
              mine?.revision != revision ||
              view.autoPublish == enabled ||
              enabled && (review != null || view.busy)) {
            return;
          }
        case FolderSave(:final sender, :final revision, :final path):
          final share = s.liveFolder(sender);
          if (d.panel != FolderPanel.save ||
              view.save != null ||
              sender == s.core.localEndpoint ||
              share == null ||
              !share.online ||
              share != d.target ||
              share.revision != revision ||
              path != d.path ||
              folderPathProblem(path, source: false) != null) {
            return;
          }
          s.dialog = FolderDialog(FolderPanel.home);
          _startFolderSave(
            s,
            effects,
            chat,
            d,
            share,
            action,
            splitPath(path).$2,
          );
          return;
        case FolderCancelSave():
          if (view.save == null) return;
          s.dialog = FolderDialog(FolderPanel.home);
      }
      s.folderSeq = s.nextSeq;
      _send(s, effects, Command.folder(target, action));
  }
  s.folderError = null;
}

/// Closing the dialog never answers a review. A fresh snapshot can carry
/// a review even if no dialog is open, including on the first view.
void _settleFolders(UiState before, UiState s) {
  final d = s.dialog;
  if (d is SettingsDialog) return;
  if (d is! FolderDialog) {
    s.folderError = null;
    return;
  }
  final chat = s.folderChat;
  if (chat == null ||
      before.activeChat != s.activeChat ||
      !s.hasFolders(chat) ||
      !d.fromSettings &&
          s.core.folders?.review != null &&
          s._reviewChat == null) {
    s.dialog = null;
    s.folderError = null;
    return;
  }
  final view = s.core.folders!;
  final review = view.review;
  final waiting = s.folderSeq != null;
  switch (d.panel) {
    case FolderPanel.home:
      return;
    case FolderPanel.downloads:
      if (!view.supportsSync ||
          before.folderSeq != null && !waiting && s.folderError == null) {
        s.dialog = d.fromSettings
            ? const SettingsDialog()
            : FolderDialog(FolderPanel.home);
      }
      return;
    case FolderPanel.choose:
      if (s.myFolder == null && review == null && !view.busy) return;
    case FolderPanel.scan:
      if (waiting || view.busy) return;
      s.dialog = review != null && s.folderError == null
          ? FolderDialog(
              FolderPanel.review,
              autoPublish:
                  view.supportsSync && s.myFolder != null && view.autoPublish,
            )
          : d.path.isNotEmpty && s.myFolder == null && review == null
          ? FolderDialog(FolderPanel.choose, path: d.path)
          : FolderDialog(FolderPanel.home);
      return;
    case FolderPanel.review:
      if (!view.busy &&
          review != null &&
          before._reviewChat == s._reviewChat &&
          before.core.folders?.review?.id == review.id &&
          before.myFolder?.revision == s.myFolder?.revision) {
        if (!view.supportsSync && d.autoPublish) {
          s.dialog = FolderDialog(FolderPanel.review);
        }
        return;
      }
    case FolderPanel.stop:
      if (!view.busy &&
          d.target?.revision == s.myFolder?.revision &&
          before.core.folders?.review?.id == review?.id) {
        return;
      }
    case FolderPanel.rebind:
      if (_currentReplacement(s, d)) return;
    case FolderPanel.browse:
      final target = d.target!;
      final share = s.liveFolder(target.sender);
      // A change to the publisher's review policy need not change the tree.
      if (share != null &&
          share.revision == target.revision &&
          share.name == target.name &&
          share.count == target.count &&
          share.bytes == target.bytes &&
          share.online == target.online &&
          (view.supportsSync || d.prefix.isEmpty) &&
          (waiting || d.pageIn(view) != null)) {
        if (share != target) {
          s.dialog = FolderDialog(
            FolderPanel.browse,
            target: share,
            place: d.place,
            back: d.back,
            forward: d.forward,
          );
        }
        return;
      }
    case FolderPanel.destination || FolderPanel.save:
      final target = d.target!;
      if (s.liveFolder(target.sender) == target && view.save == null) return;
  }
  s.dialog = FolderDialog(FolderPanel.home);
  s.folderError ??=
      view.problem ?? 'The folder changed. Check the latest listing.';
}
