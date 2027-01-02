/// A pure Dart implementation of the core's chat state machine, as
/// specified in `doc/contract.md`.
///
/// It is the model that property tests compare the real core against, and
/// it backs the app where no core process can run (the web build).  It
/// keeps nothing between runs.
library;

import 'dart:async';
import 'dart:convert';

import 'core.dart';
import 'links.dart';
import 'protocol.dart';
import 'reference_account.dart';
import 'reference_files.dart';
import 'reference_watch.dart';

const List<String> _channels = [
  'general', 'design', 'dev', 'music', 'photos', 'off-topic', //
];
const List<String> _dms = ['mira', 'noah'];
const List<String> _moreChannels = [
  'woodworking', 'announcements', 'introductions', 'books', 'film', 'games',
  'bikes', 'cooking', 'gardening', 'travel', 'pets', 'linux', 'retro',
  '3d-printing', 'electronics', 'mechanical-keys', 'weekend', 'trading', //
];

/// A message of September 2020, so these are quiet channels.
const longAgo = 1600000000000;

/// The directory in wireframe order, without rooms.
final List<Chat> wireframeDirectory = List.unmodifiable([
  for (final c in _channels) Chat(id: '#$c', name: '#$c', kind: 'channel'),
  for (final d in _dms) Chat(id: '@$d', name: '@$d', kind: 'dm'),
  for (final c in _moreChannels)
    Chat(id: '#$c', name: '#$c', kind: 'channel', newestMessage: longAgo),
]);

class _Emoji {
  /// Every member who ever reacted, in first-seen order.
  final List<String> order = [];
  final Set<String> current = {};

  /// The local membership as of the last time the core was online.
  bool settled = false;

  bool get pending => current.contains(localMember) != settled;
}

class _Row {
  _Row({
    required this.chat,
    required this.id,
    required this.author,
    required this.text,
    required this.reply,
    required this.ts,
    required this.base,
    this.file,
  });

  final String chat;
  final String id;
  final String author;
  final String text;
  final String? reply;
  final int? ts;

  /// The id of the offer this row is the post of, if it is one.
  final String? file;

  /// `queued`, `sending`, `unconfirmed`, `rejected` or `received`.
  String base;
  int attempt = 0;
  String? reason;
  bool peer = false;
  bool history = false;
  bool device = false;
  LinkPreview? preview;
  final Map<String, _Emoji> emoji = {};
  int reactionSpace = 1024 * 1024;
  final Map<String, Set<String>> opids = {};

  bool get outgoing => author == localMember;
  bool get confirmed => peer || history || device;

  String get status => device
      ? 'delivered'
      : history
      ? 'retained'
      : peer
      ? 'sent'
      : base;

  /// Whether a message of this id with these contents, the post of the
  /// offer [file] if of any, is this row over again.
  bool samePayload(
    String author,
    String text,
    String? reply,
    int? ts, {
    String? file,
  }) =>
      this.author == author &&
      this.text == text &&
      this.reply == reply &&
      this.ts == ts &&
      this.file == file;

  /// The same as before, if nothing of it has changed.
  Row get view {
    final now = _view, next = _draw();
    return now != null && alike(now.toJson(), next.toJson())
        ? now
        : _view = next;
  }

  Row? _view;
  Row _draw() => Row(
    chat: chat,
    id: id,
    author: author,
    text: text,
    reply: reply,
    ts: ts,
    status: status,
    attempt: attempt,
    reason: confirmed ? null : reason,
    peer: peer,
    history: history,
    device: device,
    preview: preview,
    reactions: {
      for (final e in emoji.entries)
        if (e.value.current.isNotEmpty || e.value.pending)
          e.key: Reaction(
            members: [
              for (final m in e.value.order)
                if (e.value.current.contains(m)) m,
            ],
            pending: e.value.pending,
          ),
    },
    file: switch (file) {
      final id? => FileRef(sender: author, id: id),
      null => null,
    },
  );
}

int _bytes(String text) => utf8.encode(text).length;

class _Rejected implements Exception {
  _Rejected(this.message, [this.kind]) : file = null;

  /// What a file command is refused with: its code is all three.
  _Rejected.file(String code) : message = code, kind = code, file = code;

  final String message;

  /// The `error_kind`, for the failures that have one.
  final String? kind;

  /// The `file_error`, for the failures about files.
  final String? file;
}

/// The state machine itself: one JSON command in, one snapshot out.
class ReferenceMachine {
  /// [digest] gives the ids of files and of their posts; the real
  /// core's are BLAKE3, which only a test that has them can give.
  ReferenceMachine({
    List<Chat>? chats,
    FileDigest digest = standInDigest,
    bool deferWatchRetry = false,
  }) : chats = List.unmodifiable(chats ?? wireframeDirectory) {
    _watch = ReferenceWatch(this.chats, deferRetry: deferWatchRetry);
    _files = SimulatedFiles(
      // Files are shared with Mira, who is in every chat but one.
      allows: (id) => id != '@noah' && this.chats.any((c) => c.id == id),
      digest: digest,
    );
  }

  final List<Chat> chats;

  /// The simulated account (`doc/sim-account.md`): the peer's
  /// registration client on a registration service that answers at once.
  final ReferenceAccount _account = ReferenceAccount(
    origin: simulatedOrigin,
    endpoint: simulatedEndpoint,
  );
  final SimulatedRegistry _registry = SimulatedRegistry();
  late final ReferenceWatch _watch;

  /// A paired peer's unsolicited probe result, separate from the
  /// simulator's command vocabulary and from the answer to `retry`.
  Snapshot failWatchRetry(String code) {
    _watch.failRetry(code);
    return _answered(null, () {}, retryNotice: code);
  }

  /// What the command being handled adds to the account it is shown.
  AccountReply? _answer;
  late final SimulatedFiles _files;
  final List<_Row> _rows = [];
  bool _online = false;
  int _rev = 0;

  /// Applies one decoded command.  Never throws: anything unacceptable
  /// becomes a snapshot with `error` set and the state unchanged.
  Snapshot handle(Object? command) {
    int? seq;
    if (command is Map) {
      final s = command['seq'];
      if (s is int && s >= 0) seq = s;
    }
    return _answered(seq, () {
      if (command is! Map) throw _Rejected('command is not an object');
      final s = command['seq'];
      if (s != null && seq == null) {
        // The account's commands say in the account, too, why they failed.
        if (_accountOps.contains(command['op'])) _refuse(null, 'invalid seq');
        // A watch command is refused in the watch driver's own words.
        if (command['op'] == 'watch') {
          throw _Rejected('invalid_command', 'invalid_command');
        }
        throw _Rejected('invalid seq');
      }
      return _apply(command.cast<String, Object?>());
    });
  }

  /// The answer to a command that says it is number [seq] and that
  /// [apply] carries out.
  Snapshot _answered(int? seq, void Function() apply, {String? retryNotice}) {
    _Rejected? error;
    _answer = null;
    try {
      apply();
    } on _Rejected catch (e) {
      error = e;
    }
    _rev += 1;
    return Snapshot(
      rev: _rev,
      seq: seq,
      error: retryNotice ?? error?.message,
      errorKind: retryNotice ?? error?.kind,
      online: _online,
      simulated: true,
      chats: chats,
      rows: [for (final r in _rows) r.view],
      account: _accountView,
      answer: _answer?.answer,
      filePeer: simulatedFilePeer,
      fileMaxBytes: simulatedFileLimit,
      files: _files.view(
        // A card says where its post is, in whatever chat's history.
        post: (chat, sender, id) => switch (_filePostOf(chat, sender, id)) {
          final row? => (
            id: row.id,
            ts: row.ts,
            rejected: row.status == 'rejected',
          ),
          null => null,
        },
      ),
      fileError: error?.file,
      watches: true,
      watchStream: _watch.stream,
      watchChats: _watch.chats,
      watchAvailable: _watch.available,
      watchCanRetry: _watch.canRetry,
      watchRetryError: _watch.retryError,
      watchRetryNotice: retryNotice,
      watch: _watch.view,
    );
  }

  static const Set<String> _accountOps = {
    'register_begin',
    'register_status',
    'register_finish',
    'register_cancel',
    'account_confirm',
    'account_error',
    'account_expire',
    'account_hold',
    'account_release',
  };

  /// The account, and the request being held back if one is.
  Account? get _accountView {
    final view = _account.view;
    final held = _account.outstanding;
    if (view == null || held == null) return view;
    return Account(
      origin: view.origin,
      endpoint: view.endpoint,
      state: view.state,
      accountId: view.accountId,
      cached: view.cached,
      inFlight: held,
    );
  }

  /// Refuses a command about the account with the code [error].
  Never _refuse(int? seq, String error) {
    _answer = AccountReply(seq, error: error);
    throw _Rejected(error, error);
  }

  /// A registration command, answered at once by the simulated service,
  /// or with the failure asked for if the command is a well-formed one.
  /// A cancel is this side's alone: it reaches no service and meets no
  /// failure, and ends the request held back if one is.
  void _register(Map<String, Object?> c) {
    final AccountReply reply;
    if (c['op'] == 'register_cancel') {
      final replies = _account.cancel(c);
      reply = replies.length == 1
          ? replies.single
          : AccountReply(replies.last.seq, completed: replies.first);
      _held = null;
    } else {
      reply = switch (_account.line(c)) {
        Respond(:final reply) => reply,
        final Request request => _deliver(request),
        null => throw _Rejected('unknown op'),
      };
    }
    _answer = reply;
    final error = reply.error;
    if (error != null) throw _Rejected(error, error);
  }

  /// What the service, or the failure asked for, answers [request].
  AccountReply _deliver(Request request) => _account.complete(
    _registry.takeFault() ?? _registry.answer(simulatedOrigin, request),
  );

  /// The request an `account_hold` is holding back from the service.
  Request? _held;

  /// Sends the request inside an `account_hold` and holds it back.
  void _hold(Map<String, Object?> c, int? seq) {
    if (_account.busy) _refuse(seq, 'registration_busy');
    final request = c['request'];
    if (request is! Map<String, Object?>) _refuse(seq, 'invalid_request');
    final inner = request['seq'];
    if (inner is! int || inner < 0) _refuse(seq, 'invalid_request');
    switch (_account.line(request)) {
      case Respond(:final reply):
        _refuse(seq, reply.error ?? 'invalid_request');
      case final Request held:
        _held = held;
      case null:
        _refuse(seq, 'invalid_request');
    }
  }

  /// Lets the request held back reach the service; its answer is said
  /// with this command's.
  void _release(int? seq) {
    final held = _held;
    if (held == null) _refuse(seq, 'invalid_request');
    _held = null;
    _answer = AccountReply(seq, completed: _deliver(held));
  }

  /// Arms the failure an `account_error` names for the next
  /// registration command.
  void _arm(Map<String, Object?> c, int? seq) {
    final kind = c['error_kind'];
    final delay = c['retry_after'];
    if (kind is! String || !simulatedErrors.contains(kind)) {
      _refuse(seq, 'invalid_request');
    }
    if (!c.containsKey('retry_after')) {
      _registry.failNext(Failed(kind));
    } else if (kind == 'rate_limited' &&
        delay is int &&
        delay >= 0 &&
        delay <= 0xFFFFFFFF) {
      _registry.failNext(Failed(kind, retryAfter: delay));
    } else {
      _refuse(seq, 'invalid_request');
    }
  }

  /// Applies one protocol line.  One with half a surrogate pair in it
  /// is no more JSON to the core than one that does not parse, but is
  /// still answered by number if it says once, at the top and readably,
  /// which number it is.
  Snapshot handleLine(String line) {
    Object? json;
    try {
      json = jsonDecode(line);
    } on FormatException {
      return handle(null);
    }
    if (_sound(json)) return handle(json);
    final keys = json is Map ? _topKeys(line) : const <String>[];
    final seq = json is Map ? json['seq'] : null;
    return _answered(
      keys.every(_sound) &&
              keys.where((k) => k == 'seq').length == 1 &&
              seq is int &&
              seq >= 0
          ? seq
          : null,
      () => throw _Rejected('not text'),
    );
  }

  /// The keys of the object that [line] is, each as often as it is
  /// written there; decoding keeps only the last of several.
  static List<String> _topKeys(String line) {
    final keys = <String>[];
    var depth = 0;
    for (var i = 0; i < line.length; i++) {
      switch (line[i]) {
        case '{' || '[':
          depth++;
        case '}' || ']':
          depth--;
        case '"':
          final start = i++;
          while (line[i] != '"') {
            i += line[i] == r'\' ? 2 : 1;
          }
          // A string straight inside the object and before a colon.
          var next = i + 1;
          while (next < line.length && ' \t\n\r'.contains(line[next])) {
            next++;
          }
          if (depth == 1 && next < line.length && line[next] == ':') {
            final key = jsonDecode(line.substring(start, i + 1));
            if (key is String) keys.add(key);
          }
      }
    }
    return keys;
  }

  static bool _sound(Object? json) => switch (json) {
    String() => wellFormed(json) == json,
    List() => json.every(_sound),
    Map() => json.keys.every(_sound) && json.values.every(_sound),
    _ => true,
  };

  T _arg<T>(Map<String, Object?> c, String name) {
    final v = c[name];
    if (v is T) return v;
    throw _Rejected('invalid $name');
  }

  /// A string argument that is not blank.
  String _name(Map<String, Object?> c, String name) {
    final v = _arg<String>(c, name);
    if (v.trim().isEmpty) throw _Rejected('blank $name');
    return v;
  }

  int _attempt(Map<String, Object?> c) {
    final v = _arg<int>(c, 'attempt');
    if (v < 0) throw _Rejected('invalid attempt');
    return v;
  }

  /// The outgoing row a delivery event names.
  _Row _outgoing(Map<String, Object?> c) {
    final row = _row(c);
    if (!row.outgoing) throw _Rejected('not an outgoing message');
    return row;
  }

  Chat _chat(Map<String, Object?> c) {
    final id = _arg<String>(c, 'chat');
    for (final chat in chats) {
      if (chat.id == id) return chat;
    }
    throw _Rejected('unknown chat');
  }

  _Row? _find(String chat, String id) {
    for (final r in _rows) {
      if (r.chat == chat && r.id == id) return r;
    }
    return null;
  }

  _Row _row(Map<String, Object?> c, [String key = 'id']) {
    final chat = _chat(c);
    final row = _find(chat.id, _name(c, key));
    if (row == null) throw _Rejected('unknown message');
    return row;
  }

  void _send(_Row r) {
    if (_online) {
      r.base = 'sending';
      r.attempt += 1;
    } else {
      r.base = 'queued';
    }
  }

  void _add(Map<String, Object?> c, String author, String base) {
    final text = _arg<String>(c, 'text');
    final id = _name(c, 'id');
    final reply = _arg<String?>(c, 'reply');
    final ts = _arg<int?>(c, 'ts');
    final chat = _chat(c);
    if (text.trim().isEmpty) {
      // A blank submission is nothing to send; a blank arrival is a fault.
      if (base == 'received') throw _Rejected('blank text');
      return;
    }
    final existing = _find(chat.id, id);
    if (existing != null) {
      if (existing.samePayload(author, text, reply, ts)) return;
      throw _Rejected('conflicting message');
    }
    if (reply != null && _find(chat.id, reply) == null) {
      throw _Rejected('unknown reply');
    }
    final row = _Row(
      chat: chat.id,
      id: id,
      author: author,
      text: text,
      reply: reply,
      ts: ts,
      base: base,
    );
    if (base != 'received') _send(row);
    _rows.add(row);
  }

  void _react(Map<String, Object?> c, String member) {
    final row = _row(c, 'msg');
    final emoji = _name(c, 'emoji');
    final want = _arg<bool>(c, 'want');
    final opid = _name(c, 'opid');
    if (row.opids[member]?.contains(opid) ?? false) return;
    final fresh = !row.emoji.containsKey(emoji);
    // Like the Rust core, keep first-add order even for removed keys.
    // Refuse growth before recording the operation as applied.
    if (fresh && want) {
      final cost = 128 + _bytes(emoji);
      if (cost > row.reactionSpace) {
        throw _Rejected(
          'This message has too much reaction data to add a new reaction',
        );
      }
      row.reactionSpace -= cost;
    }
    row.opids.putIfAbsent(member, () => {}).add(opid);
    if (fresh && !want) return;
    final e = row.emoji.putIfAbsent(emoji, _Emoji.new);
    if (want) {
      if (!e.order.contains(member)) e.order.add(member);
      e.current.add(member);
    } else {
      e.current.remove(member);
    }
    if (_online) e.settled = e.current.contains(localMember);
  }

  _Row? _filePostOf(String chat, String sender, String id) {
    for (final r in _rows) {
      if (r.chat == chat && r.author == sender && r.file == id) return r;
    }
    return null;
  }

  /// Adds the post of [sender]'s offer [id] to [chat].  Anything
  /// already under the post's id is in its way.  The local member's
  /// post is sent as any message of theirs is.
  void _filePost(
    String chat,
    String sender,
    String id,
    String filename,
    int ts,
  ) {
    final post = filePostId(sender, _files.digest(id));
    if (_find(chat, post) != null) {
      throw const FileRefusal('file_post_failed');
    }
    final row = _Row(
      chat: chat,
      id: post,
      author: sender,
      text: filename,
      reply: null,
      ts: ts,
      base: 'received',
      file: id,
    );
    if (sender == localMember) _send(row);
    _rows.add(row);
  }

  /// Applies [c].
  void _apply(Map<String, Object?> c) {
    final seq = switch (c['seq']) {
      final int seq when seq >= 0 => seq,
      _ => null,
    };
    if (SimulatedFiles.handles(c['op'])) {
      try {
        _files.apply(c, post: _filePost);
      } on FileRefusal catch (e) {
        throw _Rejected.file(e.code);
      }
      return;
    }
    switch (c['op']) {
      case 'snapshot':
        break;
      case 'submit':
        _add(c, localMember, 'queued');
      case 'preview':
        final row = _row(c);
        final url = _name(c, 'url');
        final title = _name(c, 'title');
        final description = _arg<String>(c, 'description');
        if (!previewLinks(row.text).any((link) => link.text == url) ||
            utf8.encode(url).length > 4096 ||
            utf8.encode(title).length > 1024 ||
            utf8.encode(description).length > 2048) {
          throw _Rejected('invalid preview');
        }
        final old = row.preview;
        if (old != null &&
            (old.url != url ||
                old.title != title ||
                old.description != description)) {
          throw _Rejected('conflicting preview');
        }
        row.preview = LinkPreview(url, title, description);
      case 'incoming':
        final author = _name(c, 'author');
        if (author == localMember) throw _Rejected('invalid author');
        _add(c, author, 'received');
      case 'online':
        final value = _arg<bool>(c, 'value');
        if (value && !_online) {
          _online = true;
          for (final r in _rows) {
            // A row already confirmed by a receipt needs no sending.
            if (r.base == 'queued' && !r.confirmed) _send(r);
            for (final e in r.emoji.values) {
              e.settled = e.current.contains(localMember);
            }
          }
        }
        _online = value;
      case 'timeout':
        final row = _outgoing(c);
        final attempt = _attempt(c);
        if (row.base == 'sending' && row.attempt == attempt) {
          row.base = 'unconfirmed';
        }
      case 'retry':
        final row = _outgoing(c);
        if (row.base == 'unconfirmed' && !row.confirmed) _send(row);
      case 'reject':
        final row = _outgoing(c);
        final attempt = _attempt(c);
        final reason = _arg<String>(c, 'reason');
        if ((row.base == 'sending' || row.base == 'unconfirmed') &&
            !row.confirmed &&
            row.attempt == attempt) {
          row.base = 'rejected';
          row.reason = reason;
        }
      case 'receipt':
        final row = _outgoing(c);
        final kind = _arg<String>(c, 'kind');
        if (!const {'peer', 'history', 'device'}.contains(kind)) {
          throw _Rejected('invalid kind');
        }
        switch (kind) {
          case 'peer':
            row.peer = true;
          case 'history':
            row.history = true;
          case 'device':
            if (!chats.firstWhere((x) => x.id == row.chat).isDm) {
              throw _Rejected('device receipt outside a direct message');
            }
            row.device = true;
        }
      case 'react':
        _react(c, localMember);
      case 'reacted':
        final member = _name(c, 'member');
        if (member == localMember) throw _Rejected('invalid member');
        _react(c, member);
      case final String op when ReferenceWatch.ops.contains(op):
        try {
          _watch.handle(c);
        } on WatchRefusal catch (e) {
          throw _Rejected(e.code, e.code);
        }
      case 'register_begin' ||
          'register_status' ||
          'register_finish' ||
          'register_cancel':
        _register(c);
      case 'account_confirm':
        if (!_registry.confirm()) _refuse(seq, 'invalid_request');
        _account.confirmed();
      case 'account_expire':
        if (!_registry.expire()) _refuse(seq, 'invalid_request');
      case 'account_hold':
        _hold(c, seq);
      case 'account_release':
        _release(seq);
      case 'account_error':
        _arm(c, seq);
      default:
        throw _Rejected('unknown op');
    }
  }
}

/// [ReferenceMachine] as a [Core].  Snapshots are delivered
/// synchronously, during [send].
class ReferenceCore implements Core {
  ReferenceCore({List<Chat>? chats}) : machine = ReferenceMachine(chats: chats);

  final ReferenceMachine machine;
  final StreamController<Snapshot> _out = StreamController.broadcast(
    sync: true,
  );

  @override
  Stream<Snapshot> get snapshots => _out.stream;

  /// Commands not yet answered: one sent from a listener, while its
  /// snapshot is being delivered, waits its turn as it would in a pipe.
  final List<String> _lines = [];
  bool _answering = false;

  @override
  void send(Command command, int seq) {
    // Round-trip through text so the model sees what a real core would.
    _lines.add(command.encode(seq));
    if (_answering) return;
    _answering = true;
    while (_lines.isNotEmpty) {
      _out.add(machine.handleLine(_lines.removeAt(0)));
    }
    _answering = false;
  }

  @override
  Future<void> close() => _out.close();
}
