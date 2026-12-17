/// What a file's card says and offers, worked out from the core's row
/// alone (`doc/files.md`).  Nothing here is a widget and nothing is
/// remembered: the same row always gives the same card.
library;

import '../core/protocol.dart';

/// How a card is coloured: by what the person can expect of the file.
enum FileTone {
  /// Nothing has been asked of it.
  idle,

  /// Bytes are moving or being checked.
  active,

  /// It will go on by itself when something outside changes.
  waiting,

  /// The file is on this device.
  done,

  /// It stopped and needs the person.
  problem,

  /// It was withdrawn or its time is over.
  closed,

  /// The core said something this app does not know.
  unknown,
}

/// Something a card offers to do, named by the core's control.
class FileAction {
  const FileAction(this.op, this.label, {this.enabled = true});

  /// The control, and the `op` of the command that carries it out.
  final String op;
  final String label;

  /// False while another action on the same file has no answer yet.
  final bool enabled;
}

class FileCardView {
  const FileCardView({
    required this.title,
    required this.size,
    required this.status,
    required this.progress,
    required this.actions,
    required this.tone,
  });

  /// The file's name as the card has it.
  final String title;

  /// How large the whole file is, as in `24 MB`.
  final String size;

  /// What is going on, in words; never empty.
  final String status;

  /// How much of the file is here, from 0 to 1, where a bar says
  /// something; else null.
  final double? progress;

  /// One for each control the core allows and this app knows, in the
  /// core's order, and none for anything else.
  final List<FileAction> actions;
  final FileTone tone;
}

const _units = ['B', 'KB', 'MB', 'GB', 'TB', 'PB', 'EB'];

/// The largest unit of which [bytes] is at least one.
int _unit(int bytes) {
  var unit = 0;
  for (var n = bytes; n >= 1024 && unit < _units.length - 1; n ~/= 1024) {
    unit++;
  }
  return unit;
}

/// [bytes] in the [unit]: whole where it is whole or large, else with
/// one decimal, rounded down so that it never says more than is there.
String _in(int bytes, int unit) {
  var whole = bytes, one = 1;
  for (var i = 0; i < unit; i++) {
    one *= 1024;
  }
  whole = bytes ~/ one;
  // Cancel a factor of two before multiplying: ten times the remainder
  // in EB can overflow a native signed integer.
  final tenths = unit == 0 ? 0 : (bytes % one) * 5 ~/ (one ~/ 2);
  return tenths == 0 || whole >= 100 ? '$whole' : '$whole.$tenths';
}

/// A count of bytes in the largest unit that fits, as in `24 MB`,
/// `1.5 KB` and `0 B`.  Units go by 1024.  A count below zero, which
/// nothing has, is shown as none.
String byteSize(int bytes) {
  final n = bytes < 0 ? 0 : bytes;
  final unit = _unit(n);
  return '${_in(n, unit)} ${_units[unit]}';
}

/// How far a transfer is, both counts in the unit of the whole, as in
/// `8 of 24 MB`.  Never more than the whole.
String byteProgress(int bytes, int size) {
  final whole = size < 0 ? 0 : size;
  final unit = _unit(whole);
  return '${_in(bytes.clamp(0, whole), unit)} of ${_in(whole, unit)} '
      '${_units[unit]}';
}

/// The part of [size] that [bytes] is, from 0 to 1.  All of nothing is
/// all of it.
double _fraction(int bytes, int size) =>
    size <= 0 ? 1 : bytes.clamp(0, size) / size;

/// General has no paired recorder, lease or withdrawal controls.
const networkFileControls = {'download', 'cancel', 'open', 'export', 'verify'};

/// The label of each control this app knows.
String? _label(String op, FileRow f) => switch (op) {
  'download' =>
    f.download == 'failed' || f.retryable ? 'Try again' : 'Download',
  // What a recorder stops is the saving of a copy for the sender, and
  // with it every later request to keep one of this file.
  'cancel' => _keeping(f) ? 'Stop, and never keep a copy' : 'Cancel',
  'open' => 'Open a copy…',
  'verify' => 'Check the copy',
  'export' => 'Save a copy…',
  'approve' => 'Keep a copy available',
  'revoke' => 'Withdraw',
  'expire' => 'End sharing',
  _ => null,
};

const _update = 'Update Lalia';

/// Whether what is coming to this device is a copy it was asked to keep
/// for the file's sender.
bool _keeping(FileRow f) => !f.outgoing && f.retention == 'saving';

/// What a name is shown as where nothing better is known: the start of
/// an endpoint's id of 64 hex digits, and anything else as it is.
String shortEndpoint(String who) =>
    RegExp(r'^[0-9a-f]{64}$').hasMatch(who) ? '${who.substring(0, 8)}…' : who;

/// What each side of a file is called.
typedef FileNames = String Function(String who);

/// What stands in the way of a transfer that waits.
String _waiting(FileRow f, String progress) => switch (f.waitingFor) {
  'reachability' => 'Waiting for a source · $progress',
  'retention' => 'Waiting for a saved copy to be ready · $progress',
  'source_failed' =>
    'The source stopped answering · $progress'
        '${f.retryable ? ' · try again when ready' : ''}',
  'source_denied' =>
    f.retryable
        ? 'The source refused, and has offered the file again · $progress'
        : 'The source refused access · $progress',
  null => 'Waiting · $progress',
  final other => 'Waiting ($other) · $progress · $_update to see why',
};

/// The end of an offer, by how it ended.
String _closed(FileRow f, FileNames name, {required bool here}) =>
    switch (f.access) {
      'revoked' =>
        f.outgoing
            ? 'You withdrew this file'
            : here
            ? 'On this device · ${name(f.sender)} has withdrawn the offer'
            : '${name(f.sender)} withdrew this file',
      'expired' =>
        f.outgoing
            ? 'You ended sharing of this file'
            : here
            ? 'On this device · sharing has ended'
            : 'Sharing of this file has ended',
      'open' => here ? 'On this device' : 'No longer available',
      'too_large' => 'This file exceeds the download limit',
      'unavailable' => here ? 'On this device' : 'Sharing is unavailable',
      final other =>
        '${here ? 'On this device · ' : ''}Sharing is "$other" · $_update',
    };

/// What the other side did not take of what was asked about [f], in
/// words, one sentence for each request; empty if nothing is known to
/// have failed.  A request that was not taken is sent again when the
/// peers next connect, and never by offering the file anew.
List<String> _undelivered(FileRow f, FileNames name) => [
  for (final op in f.handoffErrors?.keys ?? const <String>[])
    switch ((op, f.handoffFailure(op))) {
      ('approve', 'unsupported') =>
        'Approval not delivered. Check both peers support lease renewal, '
            'then reconnect.',
      ('approve', final why) =>
        'Approval not delivered ($why). Reconnect to send it again.',
      ('offer', final why) =>
        'The offer was not delivered ($why). Reconnect to send it again.',
      ('retention', final why) =>
        '${name(f.sender)} was not told of the copy kept here ($why). '
            'Reconnect to say it again.',
      (final other, final why) =>
        'A request about this file was not delivered ($other: $why) · '
            '$_update',
    },
];

/// What became of the copy on this device, if it is gone or never came
/// whole; null while nothing says so.
String? _lost(FileRow f) => switch ((f.failure, f.lastCheck, f.download)) {
  ('disk', _, _) => 'the copy on this device was lost',
  (_, 'lost', _) => 'the last check did not find the copy',
  ('integrity', _, _) => 'what came was not what was offered',
  (_, _, 'failed') => 'the download failed',
  _ => null,
};

/// What is known of the copy on this device from reading it again.
String _checked(FileRow f) => f.checking == true
    ? ' · checking the copy…'
    : switch (f.lastCheck) {
        null => '',
        'verified' => ' · checked',
        'unverifiable' => ' · the copy could not be read to check it',
        'lost' => ' · the last check did not find the copy',
        final other => ' · check: "$other" · $_update',
      };

/// What a sender sees of the copy being kept for the recipient.
(String, FileTone, double?) _kept(
  FileRow f,
  FileNames name,
) => switch (f.retention) {
  'unrequested' => (
    f.recorderOnline
        ? 'Shared from this device'
        : 'Shared from this device · ${name(f.recipient)} is not connected',
    FileTone.idle,
    null,
  ),
  'saving' => (
    'Saving a copy with ${name(f.recorder)} · '
        '${byteProgress(f.savedBytes ?? 0, f.blob.size)}'
        '${f.recorderOnline ? '' : ' · ${name(f.recorder)} is not connected'}',
    FileTone.active,
    _fraction(f.savedBytes ?? 0, f.blob.size),
  ),
  'retained' => (
    '${name(f.recorder)} keeps a copy available',
    FileTone.done,
    null,
  ),
  'refused' => (
    switch (f.refusal) {
      // Its policy, which may be that it keeps none, that it is full
      // or that it is busy with an earlier copy: the sender is not told
      // which.  While the offer is open it may be asked again, and
      // decides anew (`doc/files.md`).
      'policy' =>
        '${name(f.recorder)}\'s device declined to keep this copy, and does '
            'not say why.'
            '${f.controls.contains('approve') ? ' Ask them, then choose "${_label('approve', f)}" to ask again.' : ''}',
      'cancelled' =>
        '${name(f.recorder)} stopped saving the copy and will not keep one',
      'source_denied' => '${name(f.recorder)} was refused the file',
      null => '${name(f.recorder)} refused to keep a copy',
      final other => '${name(f.recorder)} refused to keep a copy ($other)',
    },
    FileTone.problem,
    null,
  ),
  'revoked' => (
    '${name(f.recorder)} no longer keeps a copy',
    FileTone.problem,
    null,
  ),
  'expired' => (
    'The copy kept by ${name(f.recorder)} has expired',
    FileTone.problem,
    null,
  ),
  final other => ('Keeping is "$other" · $_update', FileTone.unknown, null),
};

/// Whether the command the core is carrying out on disk is about the
/// card [f].  It is if it names the card's chat, sender and id.  A core
/// that names no sender leaves that to what the command is: a file is
/// read to be offered by its sender alone, and a copy saved by its
/// recipient alone, but either side may open its copy, and where both
/// have a card of that chat and id, [twin], it is not known whose is
/// meant: then it is neither's, rather than a guess.
bool filePendingIs(FilePending pending, FileRow f, {required bool twin}) =>
    pending.chat == f.chat &&
    pending.id == f.id &&
    switch ((pending.sender, pending.op)) {
      (final sender?, _) => sender == f.sender,
      (null, 'offer') => f.outgoing,
      (null, 'export') => !f.outgoing,
      (null, _) => !twin,
    };

/// The `op` of the action that stops the command the core is carrying
/// out on disk for a card: `cancel_pending`, which is no control of the
/// card's and takes the command's `seq`, not the card's key.
const stopWork = 'cancel_pending';

/// What the core is doing on disk in [pending], in words, and how far
/// it is, from 0 to 1, once the core knows how much there is.  [what]
/// is the file where no card beside the words names it.
(String, double?) _doing(FilePending pending, {String? what}) {
  final file = what == null ? '' : ' $what';
  var doing = switch (pending.op) {
    'open' => 'Opening$file…',
    'preview' => 'Checking image…',
    'stream' => 'Streaming$file…',
    'export' => what == null ? 'Saving a copy…' : 'Saving a copy of$file…',
    'offer' => what == null ? 'Reading the file…' : 'Reading$file…',
    final other => 'Working$file ($other)…',
  };
  double? bar;
  if ((pending.bytes, pending.total) case (final done?, final total?)) {
    doing = '$doing ${byteProgress(done, total)}';
    bar = _fraction(done, total);
  }
  if (pending.phase == 'finishing') doing = '$doing · finishing';
  if (pending.cancelling) doing = '$doing · stopping';
  return (doing, bar);
}

/// What is shown of a command the core is carrying out on disk for a
/// file that has no card yet, as a file being read to be offered.
class FileWorkView {
  const FileWorkView({
    required this.status,
    required this.progress,
    required this.stop,
  });
  final String status;
  final double? progress;

  /// The `seq` to stop it by, where it can be stopped by this window;
  /// null where it cannot be named.
  final int? stop;

  /// Whether stopping can be asked for now: not once it is finishing,
  /// nor while it is being stopped.
  bool get stoppable => stop != null;
}

/// The view of [pending].  [stoppable] is whether this window may ask
/// to stop it now.
FileWorkView fileWork(FilePending pending, {required bool stoppable}) {
  final (status, bar) = _doing(pending, what: pending.filename ?? 'a file');
  return FileWorkView(
    status: status,
    progress: bar,
    stop: stoppable ? pending.seq : null,
  );
}

/// The card of [f].  [pending] is the file command the core is still
/// carrying out, if it is one for this file: until it is answered the
/// card says so and offers only to stop it, which [stoppable] says
/// this window may ask for now.  [twin] says that the other side has a
/// card of the same chat and id.  [busy] says that a command this
/// window has sent about the file has no answer yet.  [postReason] is
/// why the file's post was refused, as its row says, where the card
/// says it was.  [name] says what the other side of the file is
/// called; without it, what the row calls it, an endpoint's id cut
/// short.
FileCardView fileCard(
  FileRow f, {
  FilePending? pending,
  bool network = false,
  bool busy = false,
  bool twin = false,
  bool stoppable = true,
  FileNames name = shortEndpoint,
  String? postReason,
}) {
  final size = f.blob.size;
  final progress = byteProgress(f.bytes, size);
  final mine = pending != null && filePendingIs(pending, f, twin: twin);
  final open = f.access == 'open';
  var (String status, FileTone tone, double? bar) = switch (f.download) {
    _ when network && f.outgoing && open => (
      'Shared from this device${_checked(f)}',
      FileTone.idle,
      null,
    ),
    _ when f.outgoing && open => _kept(f, name),
    _ when f.outgoing => (_closed(f, name, here: false), FileTone.closed, null),
    'offered' when !open => (
      _closed(f, name, here: false),
      FileTone.closed,
      null,
    ),
    'offered' => (
      f.senderOnline
          ? 'Not downloaded'
          : 'Not downloaded · ${name(f.sender)} is not reachable',
      FileTone.idle,
      null,
    ),
    'waiting' => (
      network && isDirectChat(f.chat) && !f.senderOnline
          ? 'Waiting for \u2068${name(f.sender)}\u2069 to come online · $progress'
          : _waiting(f, progress),
      f.waitingFor == 'source_denied' || f.waitingFor == 'source_failed'
          ? FileTone.problem
          : f.waitingFor == null ||
                f.waitingFor == 'reachability' ||
                f.waitingFor == 'retention'
          ? FileTone.waiting
          : FileTone.unknown,
      _fraction(f.bytes, size),
    ),
    'fetching' => (
      'Downloading · $progress',
      FileTone.active,
      _fraction(f.bytes, size),
    ),
    'verifying' => (
      'Checking the file · $progress',
      FileTone.active,
      _fraction(f.bytes, size),
    ),
    'publishing' => (
      'Saving to this device · $progress',
      FileTone.active,
      _fraction(f.bytes, size),
    ),
    'cached' => (
      '${_closed(f, name, here: true)}${_checked(f)}',
      (open || f.access == 'revoked' || f.access == 'expired') &&
              const {
                null,
                'verified',
                'unverifiable',
                'lost',
              }.contains(f.lastCheck)
          ? f.lastCheck == 'lost' || f.lastCheck == 'unverifiable'
                ? FileTone.problem
                : FileTone.done
          : FileTone.unknown,
      null,
    ),
    'failed' => (
      switch (f.failure) {
        'integrity' =>
          'The file was not what was offered, and has been discarded',
        'disk' when f.bytes >= size && size > 0 =>
          'Downloaded, but it could not be saved to this device',
        'disk' => 'The copy on this device was lost',
        'unavailable' =>
          'No peer could supply a verified copy. Try again when more peers are online.',
        null => 'The download failed',
        final other => 'The download failed ($other) · $_update to see why',
      },
      const {null, 'integrity', 'disk', 'unavailable'}.contains(f.failure)
          ? FileTone.problem
          : FileTone.unknown,
      null,
    ),
    'closed' => (_closed(f, name, here: false), FileTone.closed, null),
    final other => (
      'This file is "$other" · $_update to use it',
      FileTone.unknown,
      null,
    ),
  };
  if (_keeping(f) && bar != null) {
    status = '$status · keeping a copy for ${name(f.sender)}';
  }
  // A file that is gone from this device and no longer shared cannot
  // be had again: neither fact may hide the other.
  if (_lost(f) case final lost? when !f.outgoing && !open) {
    status =
        '${_closed(f, name, here: false)} · $lost'
        '${tone == FileTone.unknown ? ' · $_update' : ''}';
    if (tone != FileTone.unknown) tone = FileTone.problem;
    bar = null;
  }
  // What is wrong with a card is so whatever else is: each is said by
  // itself, and none stands in for another.  What was asked and did
  // not arrive is said first, and an approval that did not arrive is
  // not shown as a copy being saved: nothing is, until the approval
  // has been taken.
  final undelivered = _undelivered(f, name);
  final unapproved =
      f.handoffErrors?.containsKey('approve') == true &&
      f.outgoing &&
      open &&
      f.retention == 'saving';
  if (undelivered.isNotEmpty) {
    if (unapproved) bar = null;
    if (tone != FileTone.unknown) tone = FileTone.problem;
  }
  // The post is one thing and the offer another: the card goes on
  // offering what the core lists.
  final post = f.postRejected == true
      ? 'The other device refused the chat message for this file'
            '${postReason == null ? '' : ' ($postReason)'}'
      : null;
  // To open a file is to save a copy and open that, so it is offered
  // with `export` alone; without, it is known and not offered.
  final controls = network
      ? f.controls.where(networkFileControls.contains)
      : f.controls;
  final unopenable = controls.contains('open') && !controls.contains('export');
  final known = [
    for (final op in controls)
      if (!(unopenable && op == 'open'))
        if (_label(op, f) case final label?)
          FileAction(op, label, enabled: !mine && !busy),
  ];
  if (mine) {
    final (doing, done) = _doing(pending);
    bar = done;
    // The work can be stopped while the core can be told which it is.
    if (pending.seq != null) {
      known.add(
        FileAction(
          stopWork,
          'Stop',
          enabled:
              stoppable && !pending.cancelling && pending.phase != 'finishing',
        ),
      );
    }
    // The work takes the place of what the card says of the file as
    // it stands, and of nothing that is wrong with it.
    status = [
      doing,
      if (!open) _closed(f, name, here: false),
      if (!f.outgoing) ?_lost(f),
    ].join(' · ');
    tone = FileTone.active;
  }
  status = [
    ...undelivered,
    if (mine || !unapproved) status,
    ?post,
    // The core allows something this app cannot ask for.
    if (!mine &&
        known.length + (unopenable ? 1 : 0) < controls.length &&
        tone != FileTone.unknown)
      '$_update to do more',
  ].join(' · ');
  return FileCardView(
    title: f.filename,
    size: byteSize(size),
    status: status,
    progress: bar,
    actions: known,
    tone: tone,
  );
}

/// What a file command's refusal or a file notice means, in words for
/// the person and with what they can do about it, by its code in
/// `doc/files.md`.  [op] is the command that was refused, where one
/// was, and [limit] the most bytes the core shares in one file.
String fileErrorText(String code, {String? op, int? limit}) => switch (code) {
  'file_busy' =>
    'Another file is being read or saved. Wait for it to finish, then '
        'try again.',
  'file_post_failed' => 'A shared file has no post in its chat yet.',
  'file_cancelled' => switch (op) {
    'offer' => 'Stopped. The file was not shared.',
    'export' => 'Stopped. No copy was saved.',
    _ => 'Stopped.',
  },
  'stale_pending' => 'It was too late to stop that. It was not stopped.',
  'invalid_path' when op == 'offer' =>
    'There is no file at that path that Lalia can read. It must be one '
        'ordinary file, not a folder or a link. Check the path and attach '
        'it again.',
  'invalid_path' =>
    'A copy cannot be saved at that path. Check that its folder exists '
        'and can be written to, and choose again.',
  'invalid_filename' =>
    'That file\'s name cannot be shared. Copy the file under a plain '
        'name and attach the copy.',
  'too_large' =>
    'That file is too large to share'
        '${limit == null ? '' : ': the most is ${byteSize(limit)}'}. '
        'Nothing was shared.',
  'file_changed' =>
    'The file changed while it was being read, and was not shared. '
        'Attach it again once nothing is writing to it.',
  'destination_exists' => 'There is already a file there. Choose another.',
  'unavailable' => 'The file is not on this device.',
  'unknown_offer' => 'That file is no longer offered.',
  'closed' => 'That file is no longer shared.',
  'not_trusted' => 'This peer is not trusted to keep copies.',
  'wrong_peer' ||
  'not_sender' ||
  'not_recipient' => 'That is not for this side of the file to do.',
  'invalid_offer' when op == 'offer' =>
    'This conversation does not take files from this device. Share the '
        'file in another conversation.',
  'conflicting_offer' when op == 'offer' =>
    'Another file was already shared under the id made for this one. '
        'Attach it again.',
  'invalid_offer' ||
  'conflicting_offer' ||
  'invalid_recorder' => 'That file cannot be offered here as it is.',
  'file_handoff_failed' => 'The peer did not take the request. Reconnect.',
  'storage' || 'reopen' || 'invalid_stage' || 'invalid_snapshot' =>
    'File storage on this device needs attention. Check that the disk '
        'has room and Lalia may write to its folder, then restart Lalia '
        'before trying again.',
  _ => 'File problem: $code',
};
