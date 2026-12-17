/// The simulated core's files, as `doc/sim-files.md` has them: Mira
/// offers and the local member downloads, the local member offers and
/// Mira is asked to keep a copy, and the commands of a scenario say
/// how far each transfer and each save gets.  Nothing here moves by
/// itself.
///
/// It is the part of [ReferenceMachine] that property tests compare the
/// real core's file commands against, and it is what the web build
/// shows files with.  The rules are those of the core's own offer
/// machine (`backend/core/src/files.rs`), for the events a simulator
/// can raise.
library;

import 'dart:convert';

import 'protocol.dart';

/// The peer files are shared with: who offers them here, and who keeps
/// copies of what is offered to it.
const String simulatedFilePeer = 'mira';

/// The most bytes a simulated file may have: 8 GiB.
const int simulatedFileLimit = 8 * 1024 * 1024 * 1024;

/// The lowercase hex BLAKE3 of the UTF-8 of [input], or what stands in
/// for it.
typedef FileDigest = String Function(String input);

/// Not BLAKE3: the bytes of [input] themselves in hex, which like a
/// digest name one input each.  The real core's ids are digests; an id
/// is opaque to the app, so the web build, which has no BLAKE3, shows
/// these.  A test against the real core gives its digests instead.
String standInDigest(String input) => [
  for (final byte in utf8.encode(input)) byte.toRadixString(16).padLeft(2, '0'),
].join();

/// The id of the post of the file [id] offered by [sender], given the
/// [digest] of that id.  The local member's own posts are not prefixed.
String filePostId(String sender, String digest) =>
    sender == localMember ? 'file-$digest' : '$sender:file-$digest';

/// A file command the core refuses, by its code in `doc/files.md`.
class FileRefusal implements Exception {
  const FileRefusal(this.code);
  final String code;
}

/// What Rust's `char::is_whitespace` holds, and the byte order mark:
/// a name made of nothing else is blank.
final RegExp _blank = RegExp(r'^[\t-\r \x85\xA0  -     　﻿]*$');

/// What Rust's `char::is_control` holds.
final RegExp _control = RegExp(r'[\x00-\x1f\x7f-\x9f]');

/// Marks that turn the direction of text, which a name may not carry.
final RegExp _bidi = RegExp(r'[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]');

int _utf8Length(String text) => utf8.encode(text).length;

/// The order of two strings by their UTF-8, which is the order the
/// core lists files in.
int _byBytes(String a, String b) {
  final x = utf8.encode(a), y = utf8.encode(b);
  for (var i = 0; i < x.length && i < y.length; i++) {
    if (x[i] != y[i]) return x[i] - y[i];
  }
  return x.length - y.length;
}

/// One offered file, in either direction, and how far it has come.
class _Offer {
  _Offer({
    required this.chat,
    required this.sender,
    required this.id,
    required this.filename,
    required this.size,
    required this.blob,
  });

  final String chat;
  final String sender;
  final String id;
  final String filename;
  final int size;
  final String blob;

  bool get outgoing => sender == localMember;

  /// `open`, `revoked` or `expired`.
  String access = 'open';

  /// `offered`, `waiting`, `fetching`, `verifying`, `cached` or
  /// `closed`.
  String download = 'offered';

  /// Which fetch this is: none yet is 0, and every new one is one more.
  int attempt = 0;
  int bytes = 0;

  /// Whether the sender can be reached, and whether it has refused the
  /// reader; and whether, refused, it has offered the file again, which
  /// allows one more explicit try.
  bool online = false;
  bool denied = false;
  bool readvertised = false;

  /// What the recorder has been asked and has said: `unrequested`,
  /// `saving`, `retained`, `refused`, `revoked` or `expired`; how many
  /// bytes it has while saving; why it refused; and which request this
  /// is, a late answer to an earlier one counting for nothing.
  String retention = 'unrequested';
  int saved = 0;
  String? refusal;
  int lease = 0;

  bool get _open => access == 'open';
  bool get _fetching => download == 'fetching' || download == 'verifying';

  /// The lease the next approval asks for, if one may be asked for.
  int get _approvalLease {
    // A recorder that cancelled has decided about this offer.
    if (refusal == 'cancelled') throw const FileRefusal('closed');
    return const {'refused', 'revoked', 'expired'}.contains(retention)
        ? lease + 1
        : lease;
  }

  bool get _canApprove =>
      retention != 'saving' &&
      retention != 'retained' &&
      refusal != 'cancelled';

  bool get _canRequestSender => _open && (!denied || readvertised);

  /// Carries out [event] and then what every change is followed by: a
  /// transfer given up keeps nothing, one whose source has gone waits,
  /// and one that waits goes on as soon as it can, from the source or,
  /// with every byte here already, by measuring them.
  void _step(void Function() event) {
    final staged = attempt != 0 && (_fetching || download == 'waiting');
    event();
    if (staged && (download == 'offered' || download == 'closed')) bytes = 0;
    final reachable = _open && online && !denied;
    if (download == 'fetching' && !reachable ||
        download == 'verifying' && !(_open && bytes == size)) {
      download = 'waiting';
    }
    if (download == 'waiting') {
      if (bytes == size) {
        download = 'verifying';
      } else if (reachable) {
        download = 'fetching';
      } else {
        return;
      }
      attempt += 1;
    }
  }

  void requestDownload() => _step(() {
    if (download != 'offered' && download != 'waiting') return;
    if (readvertised) {
      readvertised = false;
      denied = false;
    }
    download = 'waiting';
  });

  void cancel() => _step(() {
    if (_fetching || download == 'waiting') download = 'offered';
  });

  void reach(bool reachable) => _step(() => online = reachable);

  /// The reader of fetch [of] has [count] bytes, all of them if that
  /// is the file's size.  A reader that is not the current one is late.
  void progress(int of, int count) {
    // Nothing is being read: nothing changes, nor follows.
    if (!_fetching || of != attempt) return;
    _step(() {
      if (count > bytes) bytes = count;
      if (count == size) download = 'cached';
    });
  }

  /// The source refused the reader of fetch [of].
  void deny(int of) {
    if (!_fetching || of != attempt) return;
    _step(() {
      if (download == 'fetching') denied = true;
    });
  }

  /// The offer ends, withdrawn or (if [expired]) run out.
  void close({required bool expired}) => _step(() {
    if (!_open) return;
    readvertised = false;
    access = expired ? 'expired' : 'revoked';
    // What has come stays; what has not never will.
    if (download != 'cached') download = 'closed';
    if (retention == 'saving' || retention == 'retained') retention = access;
  });

  void approve() {
    final next = _approvalLease;
    if (!_open) throw const FileRefusal('closed');
    if (!_canApprove) return;
    lease = next;
    retention = 'saving';
    saved = 0;
    refusal = null;
  }

  /// What the recorder says of the request numbered [of].
  void report(String report, int of, int? count) {
    final saving = retention == 'saving';
    if (saving && report == 'progress' && of == lease && count! < saved) {
      throw const FileRefusal('progress_out_of_bounds');
    }
    // Only a save that was asked for has anything to report.
    if (!saving &&
        !(retention == 'retained' &&
            const {'revoked', 'expired', 'retained'}.contains(report))) {
      throw const FileRefusal('invalid_stage');
    }
    if (!_open || of != lease) return;
    switch (report) {
      case 'progress' when saving:
        if (count! > size) throw const FileRefusal('progress_out_of_bounds');
        saved = count;
      case 'retained' when saving:
        retention = 'retained';
      case 'policy' || 'source_denied' || 'cancelled' when saving:
        retention = 'refused';
        refusal = report;
      case 'revoked' || 'expired':
        retention = report;
    }
  }

  FileRow view(FilePostView? post, {required bool reachable}) {
    final retryable =
        download == 'waiting' && readvertised && _canRequestSender;
    return FileRow(
      chat: chat,
      id: id,
      sender: sender,
      recipient: outgoing ? simulatedFilePeer : localMember,
      filename: filename,
      outgoing: outgoing,
      blob: Blob(id: blob, size: size),
      access: access,
      download: download,
      checking: false,
      bytes: bytes,
      waitingFor: download != 'waiting'
          ? null
          : denied
          ? 'source_denied'
          : 'reachability',
      retryable: retryable,
      refusal: refusal,
      senderOnline: outgoing || online,
      sourceStatus: denied ? 'denied' : 'allowed',
      retention: retention,
      savedBytes: switch (retention) {
        'saving' => saved,
        'retained' => size,
        _ => null,
      },
      recorder: outgoing ? simulatedFilePeer : localMember,
      canApprove: outgoing && _open && _canApprove,
      controls: [
        if (outgoing) ...[
          'open',
          if (_open) ...[if (_canApprove) 'approve', 'revoke', 'expire'],
        ] else if (download == 'cached') ...[
          'open',
          'export',
          'verify',
        ] else if (_open) ...[
          if (retryable || download == 'offered' && _canRequestSender)
            'download',
          if (download != 'offered' && download != 'closed') 'cancel',
        ],
      ],
      recorderOnline: !outgoing || reachable,
      postId: post?.id,
      ts: post?.ts,
      // Said only when it is so, as the core says it.
      postRejected: post?.rejected ?? false ? true : null,
    );
  }
}

/// What a card says of the row that is its file's post: its id, when
/// it was posted, and whether the other side has refused it.
typedef FilePostView = ({String id, int? ts, bool rejected});

/// How a new offer is posted: in [chat] by [sender], for the offer [id],
/// saying [filename] at the time [ts].  Throws if the chat cannot take
/// that post.
typedef FilePost =
    void Function(
      String chat,
      String sender,
      String id,
      String filename,
      int ts,
    );

/// The files offered in both directions and how far each has come.
class SimulatedFiles {
  SimulatedFiles({required this.allows, this.digest = standInDigest});

  /// Whether files may be offered in the chat of that id.
  final bool Function(String chat) allows;
  final FileDigest digest;

  /// The local member's offers and then Mira's, each in the order of
  /// their chat and then id, by bytes.
  final List<_Offer> _outgoing = [];
  final List<_Offer> _incoming = [];
  bool _reachable = true;

  /// The cards; [post] gives what a card says of the row that is the
  /// post of a file, if there is one.
  List<FileRow> view({
    required FilePostView? Function(String chat, String sender, String id) post,
  }) => [
    for (final o in [..._outgoing, ..._incoming])
      o.view(post(o.chat, o.sender, o.id), reachable: _reachable),
  ];

  static _Offer? _find(List<_Offer> book, String chat, String id) {
    for (final o in book) {
      if (o.chat == chat && o.id == id) return o;
    }
    return null;
  }

  static _Offer _known(List<_Offer> book, String chat, String id) =>
      _find(book, chat, id) ?? (throw const FileRefusal('unknown_offer'));

  /// A field that may be left out, and then is [otherwise], but not
  /// said to be anything but a [T].
  static T _field<T>(Map<String, Object?> c, String name, T otherwise) {
    if (!c.containsKey(name)) return otherwise;
    final v = c[name];
    return v is T ? v : throw const FileRefusal('invalid_command');
  }

  /// A count the command gives, or [otherwise] if it may leave it out.
  static int _count(Map<String, Object?> c, String name, [int? otherwise]) {
    if (otherwise != null && !c.containsKey(name)) return otherwise;
    final v = c[name];
    return v is int && v >= 0 ? v : throw const FileRefusal('invalid_command');
  }

  /// Whether [op] is a command about files, which [apply] answers.
  static bool handles(Object? op) => const {
    'file_offer',
    'file_source',
    'file_progress',
    'file_deny',
    'file_revoke',
    'file_expire',
    'file_recorder',
    'file',
  }.contains(op);

  /// Carries out the command [c] or throws the [FileRefusal] that says
  /// why not, having changed nothing.  A new offer is posted with
  /// [post].
  void apply(Map<String, Object?> c, {required FilePost post}) {
    final op = c['op'];
    if (op == 'file') return _act(c['action']);
    // Whose file it is: Mira's, but a recorder reports on the local
    // member's, and either may offer.
    final expected = op == 'file_recorder' ? localMember : simulatedFilePeer;
    final sender = _field<String>(c, 'sender', expected);
    if (sender != expected && !(op == 'file_offer' && sender == localMember)) {
      throw const FileRefusal('wrong_peer');
    }
    // Every command may name a file, and must then name it in words.
    final chat = _field<String>(c, 'chat', '#dev');
    final id = _field<String>(c, 'id', 'case');
    switch (op) {
      case 'file_offer':
        final filename = _field<String>(c, 'filename', 'case.zip');
        final size = _count(c, 'size', 24 << 20);
        final ts = _field<int>(c, 'ts', 0);
        _offer(chat, sender, id, filename, size, ts, post);
      case 'file_source':
        final reachable = c['reachable'];
        if (reachable is! bool) throw const FileRefusal('invalid_command');
        _reachable = reachable;
        for (final o in _incoming) {
          o.reach(reachable);
        }
      case 'file_revoke':
        _known(_incoming, chat, id).close(expired: false);
      case 'file_expire':
        _known(_incoming, chat, id).close(expired: true);
      case 'file_recorder':
        _record(_known(_outgoing, chat, id), c);
      case 'file_deny' || 'file_progress':
        final o = _known(_incoming, chat, id);
        final attempt = _count(c, 'attempt', o.attempt);
        if (op == 'file_deny') {
          if (o.download != 'fetching') {
            throw const FileRefusal('invalid_stage');
          }
          return o.deny(attempt);
        }
        final bytes = _count(c, 'bytes');
        if (attempt == o.attempt && bytes < o.bytes || bytes > o.size) {
          throw const FileRefusal('progress_out_of_bounds');
        }
        if (!o._fetching) throw const FileRefusal('invalid_stage');
        o.progress(attempt, bytes);
    }
  }

  void _offer(
    String chat,
    String sender,
    String id,
    String filename,
    int size,
    int ts,
    FilePost post,
  ) {
    if (size > simulatedFileLimit) throw const FileRefusal('too_large');
    if (_utf8Length(id) > 1024 ||
        _control.hasMatch(id) ||
        _blank.hasMatch(chat) ||
        _blank.hasMatch(id)) {
      throw const FileRefusal('invalid_offer');
    }
    if (_blank.hasMatch(filename) ||
        _utf8Length(filename) > 255 ||
        filename == '.' ||
        filename == '..' ||
        filename.contains(RegExp(r'[/\\:]')) ||
        _control.hasMatch(filename) ||
        _bidi.hasMatch(filename)) {
      throw const FileRefusal('invalid_filename');
    }
    if (!allows(chat)) throw const FileRefusal('invalid_offer');
    final book = sender == localMember ? _outgoing : _incoming;
    final old = _find(book, chat, id);
    if (old != null) {
      if (old.size != size || old.filename != filename) {
        throw const FileRefusal('conflicting_offer');
      }
      // The same offer again, whenever it says it was made: a source
      // that refused may be asked once more.
      if (old._open && old.denied) old.readvertised = true;
      return;
    }
    // The post first: an offer whose post fails is not made.
    post(chat, sender, id, filename, ts);
    final offer = _Offer(
      chat: chat,
      sender: sender,
      id: id,
      filename: filename,
      size: size,
      blob: digest('$size:$filename'),
    );
    if (!offer.outgoing) offer.reach(_reachable);
    final at = book.indexWhere(
      (o) => switch (_byBytes(o.chat, chat)) {
        0 => _byBytes(o.id, id) > 0,
        final order => order > 0,
      },
    );
    book.insert(at < 0 ? book.length : at, offer);
  }

  /// What Mira, keeping copies, says of the local member's offer [o].
  void _record(_Offer o, Map<String, Object?> c) {
    if (!_reachable) throw const FileRefusal('unavailable');
    final lease = _count(c, 'lease', o.lease);
    final report = c['report'];
    if (report is! String ||
        !const {
          'progress',
          'retained',
          'policy',
          'source_denied',
          'cancelled',
          'revoked',
          'expired',
        }.contains(report)) {
      throw const FileRefusal('invalid_command');
    }
    o.report(report, lease, report == 'progress' ? _count(c, 'bytes') : null);
  }

  /// A card's action.  Which card follows from what is asked, but for
  /// opening, which either side can do with its own copy.
  void _act(Object? action) {
    if (action is! Map) throw const FileRefusal('invalid_command');
    final fields = {...action.cast<String, Object?>()};
    final op = fields['op'];
    // The card's sender may be said, and is checked before the rest.
    if (op != 'open' &&
        op != 'cancel_pending' &&
        fields.containsKey('sender')) {
      final expected =
          const {'download', 'verify', 'cancel', 'export'}.contains(op)
          ? simulatedFilePeer
          : localMember;
      if (fields.remove('sender') != expected) {
        throw const FileRefusal('wrong_peer');
      }
    }
    if (op == 'cancel_pending') {
      final seq = fields['seq'];
      if (fields.length != 2 || seq is! int || seq < 0) {
        throw const FileRefusal('invalid_command');
      }
      // Nothing here takes long enough to be cancelled.
      throw const FileRefusal('stale_pending');
    }
    final wanted = switch (op) {
      'download' ||
      'verify' ||
      'cancel' ||
      'approve' ||
      'revoke' ||
      'expire' => const {'op', 'chat', 'id'},
      'offer' || 'export' => const {'op', 'chat', 'id', 'path'},
      'open' => const {'op', 'chat', 'id', 'sender'},
      _ => throw const FileRefusal('invalid_command'),
    };
    if (fields.length != wanted.length ||
        !wanted.every((name) => fields[name] is String)) {
      throw const FileRefusal('invalid_command');
    }
    final chat = fields['chat'], id = fields['id'];
    if (chat is! String || id is! String) {
      throw const FileRefusal('invalid_command');
    }
    switch (op) {
      case 'download':
        _known(_incoming, chat, id).requestDownload();
      case 'cancel':
        _known(_incoming, chat, id).cancel();
      case 'open' when fields['sender'] == localMember:
        // The original is here whatever became of the offer.
        _known(_outgoing, chat, id);
      case 'open' when fields['sender'] != simulatedFilePeer:
        throw const FileRefusal('wrong_peer');
      case 'open' || 'export' || 'verify':
        if (_known(_incoming, chat, id).download != 'cached') {
          throw const FileRefusal('unavailable');
        }
      case 'approve':
        _known(_outgoing, chat, id).approve();
      case 'revoke':
        _known(_outgoing, chat, id).close(expired: false);
      case 'expire':
        _known(_outgoing, chat, id).close(expired: true);
      case 'offer':
        throw const FileRefusal('unavailable');
    }
  }
}
