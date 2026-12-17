part of 'model.dart';

class BrowseLibrary extends UiEvent {
  const BrowseLibrary();
}

/// A callback belongs to a particular question, including across a
/// close/reopen or a cancel followed by a review of the same file.
class LibraryAct extends UiEvent {
  const LibraryAct(this.dialog, this.action);
  final LibraryDialog dialog;
  final LibraryAction action;
}

extension LibraryAccess on UiState {
  bool canChooseFolder(String chat) =>
      canBrowse(chat) && core.library?.controls?.contains('choose') != false;

  bool canBrowse(String chat) =>
      coreStopped == null &&
      activeChat == chat &&
      core._libraryProblem(chat) == null;
}

extension on Snapshot {
  // A paired conversation can also be named #general. Only the network
  // identity makes the channel itself the audience.
  String? _libraryRecipient(String chat) => networkId == null ? filePeer : chat;

  String? _libraryProblem(String chat, {String? recipient}) {
    if (textOnly || chat == safeChannel.id) {
      return 'File sharing is paused in safe mode.';
    }
    if (simulated || library == null) {
      return 'Folder browsing is no longer available on this device.';
    }
    final target = chats.where((c) => c.id == chat).firstOrNull;
    if (networkReadOnly != null ||
        fileOfferChats?.contains(chat) != true ||
        !safeLibraryLabel(chat) ||
        target == null) {
      return 'This conversation can no longer receive files from this device.';
    }
    if (networkId != null) {
      if (filePeer != null ||
          remoteEndpoint != null ||
          !isPublicChannel(chat) ||
          isNativeChannel(chat) && !nativeChannels ||
          target.kind != 'channel' ||
          target.encrypted != true ||
          recipient != null && recipient != chat) {
        return 'Could not verify the audience for this channel.';
      }
    } else {
      final peer = filePeer;
      if (peer == null ||
          peer == generalChannel.id ||
          !safeLibraryLabel(peer) ||
          recipient != null && recipient != peer ||
          remoteEndpoint != null && remoteEndpoint != peer) {
        return 'The paired device changed or could not be identified.';
      }
    }
    return null;
  }
}

/// The explanation outlives the close receipt, the private data does not.
class LibraryUnavailableDialog extends Dialog {
  const LibraryUnavailableDialog(this.reason);
  final String reason;

  @override
  Map<String, Object?> toJson() => {
    'dialog': 'library-closed',
    'reason': reason,
  };
}

class LibraryDialog extends Dialog {
  const LibraryDialog._(
    this.chat,
    this.recipient, {
    this.root,
    this.sent,
    this.pending,
    this.review,
    this.problem,
  });

  final String chat, recipient;
  final String? root;
  final String? problem;

  /// [sent] is cleared at the receipt. The worker, if any, must then
  /// finish before we can use the page or trust a review.
  final int? sent;
  final LibraryAction? pending;
  final LibraryReview? review;

  @override
  Map<String, Object?> toJson() => {
    'dialog': 'library',
    'chat': chat,
    'sent': ?sent,
    'working': ?pending?.op,
    'reviewing': review != null,
    'problem': ?problem,
  };

  bool allows(UiState s, LibraryAction action) {
    if (!s.canBrowse(chat) || s.core._libraryRecipient(chat) != recipient) {
      return false;
    }
    final view = s.core.library!;
    if (view.controls?.contains(action.op) == false) return false;
    if (action is LibraryCancel) {
      return pending is! LibraryConfirm &&
          pending is! LibraryCancel &&
          pending is! LibraryClose &&
          (pending != null || view.busy != null || view.review != null);
    }
    if (pending != null || view.busy != null) return false;
    final page = view.page;
    if (action is LibraryConfirm) {
      return review?.id == action.id &&
          _matches(s.core, review!) &&
          !s.diskBusy;
    }
    if (view.review != null) return false;
    if (action is LibraryChoose) {
      return page == null && pathProblem(action.path, folder: true) == null;
    }
    if (page == null || root == null) return false;
    if (action is LibraryRefresh || action is LibraryClose) return true;
    if (action is! LibraryPageAction || !page.samePage(action.page)) {
      return false;
    }
    if (action is LibraryUp) return page.breadcrumbs.isNotEmpty;
    if (page.stale) return false;
    return switch (action) {
      LibraryEnter(:final name) => page.entry(name)?.kind == 'folder',
      LibraryMeasure(:final name, chat: final target) =>
        target == chat && _eligible(s.core, name) != null,
      LibraryPageTo(:final offset) => offset >= 0 && offset <= page.total,
      LibraryUp() => false,
    };
  }

  LibraryEntry? _eligible(Snapshot snap, String name) {
    final view = snap.library!;
    final page = view.page;
    if (page == null || page.stale) return null;
    final e = page.entry(name);
    return e != null &&
            e.isFile &&
            e.size <= view.maxBytes &&
            e.size <= (snap.fileMaxBytes ?? view.maxBytes)
        ? e
        : null;
  }

  bool _matches(Snapshot snap, LibraryReview r) =>
      snap.library?.review?.matches(r) == true &&
      snap._libraryProblem(chat, recipient: recipient) == null &&
      snap.library?.controls?.contains('confirm') != false &&
      r.chat == chat &&
      r.recipient == recipient &&
      r.retention == 'separate_approval' &&
      _eligible(snap, r.filename)?.size == r.blob.size;
}

void _askLibrary(UiState s, List<Effect> effects, LibraryAction action) {
  if (s.coreStopped != null) return;
  s.browsing.add(s.nextSeq);
  if (action is LibraryConfirm) s.offering.add(s.nextSeq);
  _send(s, effects, Command.library(action));
}

void _settleLibrary(UiState before, UiState s, List<Effect> effects) {
  if (s.dialog case final LibraryDialog d) {
    if (s.coreStopped != null || s.activeChat != d.chat) {
      s.dialog = null;
    } else if (s.core._libraryProblem(d.chat, recipient: d.recipient)
        case final reason?) {
      s.dialog = LibraryUnavailableDialog(reason);
    }
  }
  if (s.dialog is! LibraryDialog) {
    if (before.dialog is LibraryDialog) {
      _askLibrary(s, effects, const LibraryClose());
    }
    s.core = s.core.forgetFolder;
  } else if (s.dialog case LibraryDialog(root: null)) {
    // A snapshot in flight from the last browser cannot reopen its folder.
    s.core = s.core.forgetFolder;
  }
}

/// Disk replies normally have their own seq. In a combined push, leave
/// shared error codes with files if the scan installed a new page or a
/// disk job also finished. Never infer a successful measurement this way.
bool _workerFailure(Snapshot before, Snapshot after, bool malformed) {
  switch (after.error) {
    case 'folder_changed' || 'folder_too_large':
      return true;
    case 'file_changed' ||
        'invalid_path' ||
        'unavailable' ||
        'unsupported' ||
        'cancelled':
      break;
    default:
      if (!malformed) return false;
  }
  if (before.library?.busy != 'scanning' ||
      after.library?.page?.stale != false) {
    return true;
  }
  final job = before.filePending;
  return _sameLibraryPage(before, after) &&
      (job == null || job.seq == after.filePending?.seq);
}

/// Return true only when the ordinary error handler should skip this reply.
bool _libraryReply(UiState s, Snapshot snap, {required bool late}) {
  final seq = snap.seq;
  if (late && !s.browsing.contains(seq)) return false;
  final current = late ? s.core : snap;
  final view = current.library;
  // Even an unrelated command can reveal that a worker finished. Release
  // the wait, but only an unsolicited completion can attest to a review.
  final idle = !late && s.core.library?.busy != null && view?.busy == null;
  final completed = idle && seq == null;
  final receipt = seq != null && s.browsing.remove(seq);
  final code = snap.error;
  final fileFailure = completed && code != null && code == snap.fileError;
  final malformed = fileFailure && !RegExp(r'^[a-z][a-z0-9_]*$').hasMatch(code);
  final owned =
      receipt || fileFailure && _workerFailure(s.core, snap, malformed);
  // An unrecognized diagnostic may contain a private path. Report the
  // failure without passing the raw string to the ordinary error handler.
  if (malformed && !owned) {
    s._problem('Could not complete a file operation.', _Problem.unprompted);
  }
  final confirming = receipt && s.offering.remove(seq);
  final d = s.dialog;
  if (d is! LibraryDialog ||
      d.pending == null ||
      !(receipt && d.sent == seq || idle && d.sent == null)) {
    if (confirming && snap.error != null) {
      // This offer outlived the browser. Its failure belongs to the chat.
      s.lastError = _libraryError(snap.error!, snap);
    }
    if (d is LibraryDialog &&
        d.pending == null &&
        d.review != null &&
        (!d._matches(current, d.review!) ||
            !_sameLibraryPage(s.core, current) ||
            view?.busy != null)) {
      s.dialog = LibraryDialog._(
        d.chat,
        d.recipient,
        root: d.root,
        problem: _reviewAgain,
      );
    }
    return owned || malformed;
  }
  final action = d.pending;
  final error = owned ? snap.error : null;
  if (confirming && error == null) {
    s.dialog = null;
    return true;
  }
  if (error == null && view?.busy != null) {
    s.dialog = LibraryDialog._(
      d.chat,
      d.recipient,
      root: d.root,
      pending: action,
    );
    return true;
  }
  String? problem = error == null ? null : _libraryError(error, snap);
  LibraryReview? review;
  if (action is LibraryMeasure && error == null) {
    final r = view?.review;
    // The worker's transition, not a review echoed on a receipt, binds
    // the result to this measurement. Accept the two views in either
    // order. With a gap after a late receipt we cannot reconstruct what
    // completed or failed between it and the current review.
    final measuring = late ? snap : s.core;
    final measured =
        (completed ||
            late && current.rev == snap.rev + 1 && s._cleanReviewPush) &&
        measuring.library?.busy == 'measuring' &&
        measuring.library?.review == null &&
        measuring._libraryProblem(d.chat, recipient: d.recipient) == null &&
        _sameLibraryPage(measuring, current) &&
        d._eligible(measuring, action.name) != null;
    if (measured &&
        r != null &&
        r.filename == action.name &&
        view?.page?.samePage(action.page) == true &&
        d._matches(current, r)) {
      review = r;
    } else {
      problem = r == null ? _reviewAgain : null;
    }
  } else if (confirming &&
      error == 'file_busy' &&
      d.review != null &&
      _sameLibraryPage(s.core, current) &&
      (!late ||
          _sameLibraryPage(snap, current) && d._matches(snap, d.review!)) &&
      d._matches(current, d.review!)) {
    review = d.review;
  }
  if (review == null && view?.review != null) {
    problem =
        '${problem == null ? '' : '$problem '}Cancel this review and select the file again.';
  }
  s.dialog = LibraryDialog._(
    d.chat,
    d.recipient,
    root: view?.page == null ? null : d.root,
    review: review,
    problem: problem,
  );
  return owned || malformed;
}

bool _sameLibraryPage(Snapshot previous, Snapshot next) {
  final page = next.library?.page;
  return page != null && previous.library?.page?.samePage(page) == true;
}

const _reviewAgain = 'This review is no longer valid. Select the file again.';

/// Never repeat a driver diagnostic (which could contain a local path).
String _libraryError(String code, Snapshot snap) => switch (code) {
  'folder_changed' || 'file_changed' =>
    'The folder or file changed. Refresh and select again, or go up.',
  'stale_page' || 'unknown_entry' || 'invalid_page' =>
    'The selection is out of date. Use the current page or refresh.',
  'stale_review' => _reviewAgain,
  'at_root' => 'This is the chosen folder. Choose another to go further up.',
  'no_folder' || 'invalid_path' || 'unavailable' =>
    'Check access to the folder and file. Use a full path without links, or go up.',
  'folder_too_large' => 'Too many entries. Choose a smaller folder.',
  'unsupported' => 'Folder browsing is unavailable on this device.',
  'busy' => 'Wait for the folder operation to finish or cancel it.',
  'invalid_chat' => 'This conversation cannot receive the file.',
  'file_busy' ||
  'file_cancelled' ||
  'too_large' ||
  'invalid_filename' ||
  'storage' ||
  'invalid_offer' ||
  'file_post_failed' => fileErrorText(
    code,
    op: 'offer',
    limit: snap.networkId == null ? snap.library?.maxBytes : null,
  ),
  _ => 'Could not complete the request. Check the folder and try again.',
};
