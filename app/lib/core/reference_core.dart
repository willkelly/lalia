/// A pure Dart implementation of the core's chat state machine, as
/// specified in `doc/contract.md`, history windows included.
///
/// It is the model that property tests compare the real core against, and
/// it backs the app where no core process can run (the web build).  It
/// keeps nothing between runs.
library;

import 'dart:async';
import 'dart:convert';

import 'core.dart';
import 'links.dart';
import 'note_text.dart';
import 'notes.dart';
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

/// The directory in wireframe order, without rooms.
final List<Chat> wireframeDirectory = List.unmodifiable([
  for (final c in _channels) Chat(id: '#$c', name: '#$c', kind: 'channel'),
  for (final d in _dms) Chat(id: '@$d', name: '@$d', kind: 'dm'),
  for (final c in _moreChannels) Chat(id: '#$c', name: '#$c', kind: 'channel'),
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

  bool get unfinished =>
      outgoing && !confirmed || emoji.values.any((e) => e.pending);

  /// What the row shows and which operations it has applied: all that a
  /// command can change in it and a later one can tell.
  String get state => jsonEncode([
    view(),
    opids.map((member, ids) => MapEntry(member, ids.toList())),
  ]);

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

  Row view({int? index, Quote? quoted}) => Row(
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
    index: index,
    quoted: quoted,
    file: switch (file) {
      final id? => FileRef(sender: author, id: id),
      null => null,
    },
  );
}

/// The other editor of every simulated note.
const String _otherEditor = 'mira';

/// The most UTF-8 bytes a local draft may have.
const int _draftLimit = 16 * 1024;

int _bytes(String text) => utf8.encode(text).length;

/// What a local edit may call itself.
final RegExp _token = RegExp(r'^[A-Za-z0-9_-]{1,128}$');

/// Whether [i] lies in [text] between two characters.
bool _between(String text, int i) =>
    i <= text.length &&
    (i == text.length || text.codeUnitAt(i) & 0xFC00 != 0xDC00);

/// What Rust's `str::trim` removes, which is not quite what Dart's does.
const String _space =
    r'[\t-\r \x85\xA0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]';
final RegExp _margins = RegExp('^$_space+|$_space+\$');

/// A note's display title: what its first line that is not blank says
/// after `# `, if it says anything.
String _title(String text) {
  final line = text
      .split('\n')
      .where((line) => line.replaceAll(_margins, '').isNotEmpty)
      .firstOrNull;
  final title = line != null && line.startsWith('# ')
      ? line.substring(2).replaceAll(_margins, '')
      : '';
  return title.isEmpty ? 'Meetup notes' : title;
}

/// A chat's shared note.  Every revision is kept, so an edit may name
/// any of them as its base.
class _Doc {
  _Doc(this.chat);

  final String chat;
  final NoteText note = NoteText();
  String text = '';

  /// Who made each revision.
  final List<String> authors = [];

  /// The local revisions that no receipt has named.
  final Set<int> pending = {};
  int shared = 0;
  int retained = 0;
  bool readOnly = false;

  /// The token of the last local edit, if it had one.
  String? lastEdit;

  /// The revision the last answer showed, if there has been one.
  int? shown;

  /// Has [author] make [splices] to the text as it stood at [base], and
  /// says whether that made a revision.
  bool change(String author, int base, List<Splice> splices) {
    if (!note.change(base, splices)) return false;
    authors.add(author);
    text = note.at(note.revision);
    return true;
  }

  /// The note as the next answer shows it.
  Doc view() {
    final from = shown ?? note.revision;
    shown = note.revision;
    return Doc(
      chat: chat,
      id: 'notes',
      title: _title(text),
      text: text,
      revision: note.revision,
      saved: true,
      pending: pending.isNotEmpty,
      shared: shared,
      retained: retained,
      editable: !readOnly,
      editors: [if (!readOnly) localMember, _otherEditor],
      from: from,
      splices: from == note.revision ? const [] : note.since(from),
      editTokens: true,
      lastEdit: lastEdit,
    );
  }
}

/// A request, answered once, for the rows of [chat] from index [start]
/// to before index [end].
typedef _Page = ({String chat, int start, int end});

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
    return _answered(null, () => null, retryNotice: code);
  }

  /// What the command being handled adds to the account it is shown.
  AccountReply? _answer;
  late final SimulatedFiles _files;
  final List<_Row> _rows = [];
  late final Map<String, _Doc> _docs = {
    for (final chat in chats) chat.id: _Doc(chat.id),
  };
  bool _online = false;
  int _rev = 0;

  /// How many of each chat's latest rows every answer carries, or null
  /// while answers are full.
  int? _limit;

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
  /// [apply] carries out, giving the page it asks for if it asks for one.
  Snapshot _answered(int? seq, _Page? Function() apply, {String? retryNotice}) {
    _Rejected? error;
    _Page? page;
    _answer = null;
    // While answers are windowed, each says which rows the command changed.
    final was = _limit == null ? null : [for (final r in _rows) r.state];
    try {
      page = apply();
    } on _Rejected catch (e) {
      error = e;
    }
    _rev += 1;
    final limit = _limit;
    final cut = limit == null && page == null
        ? null
        : _cut(limit, page, {
            if (was != null)
              for (final (i, r) in _rows.indexed)
                if (i >= was.length || was[i] != r.state) r,
          });
    return Snapshot(
      rev: _rev,
      seq: seq,
      error: retryNotice ?? error?.message,
      errorKind: retryNotice ?? error?.kind,
      online: _online,
      simulated: true,
      chats: chats,
      rows: cut?.rows ?? [for (final r in _rows) r.view()],
      windows: cut?.windows,
      extra: cut?.extra,
      docs: [for (final d in _docs.values) d.view()],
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

  /// A windowed answer: the rows of the one chat of [page] that the
  /// page asks for, or else of each chat the [limit] rows before the
  /// end of its history; and as `extra` the rows outside that [changed]
  /// or are unfinished.
  ({Map<String, Window> windows, List<Row> rows, List<Row> extra}) _cut(
    int? limit,
    _Page? page,
    Set<_Row> changed,
  ) {
    final totals = {for (final c in chats) c.id: 0};
    final indexed = [
      for (final r in _rows) (r, totals.update(r.chat, (n) => n + 1) - 1),
    ];
    final byId = {for (final r in _rows) (r.chat, r.id): r};
    final windows = <String, Window>{};
    final ends = <String, int>{};
    for (final MapEntry(key: chat, value: total) in totals.entries) {
      final int start, end;
      if (page != null) {
        if (page.chat != chat) continue;
        (start, end) = (page.start, page.end);
      } else if (limit != null) {
        (start, end) = (total > limit ? total - limit : 0, total);
      } else {
        continue;
      }
      ends[chat] = end;
      windows[chat] = Window(start: start, total: total);
    }
    final rows = <Row>[], extra = <Row>[];
    for (final (r, index) in indexed) {
      final start = windows[r.chat]?.start, end = ends[r.chat];
      final inside =
          start != null && end != null && index >= start && index < end;
      if (!inside && !changed.contains(r) && !r.unfinished) continue;
      final parent = byId[(r.chat, r.reply)];
      (inside ? rows : extra).add(
        r.view(
          index: index,
          quoted: parent == null
              ? null
              : Quote(author: parent.author, text: parent.text),
        ),
      );
    }
    return (windows: windows, rows: rows, extra: extra);
  }

  /// Has the last revision of [chat]'s note have come to [text].  Only
  /// for a test that follows a core whose text it could not predict.
  ///
  /// The text is then the core's, but which of its characters are the
  /// ones typed before is not known: a later draft from a base before
  /// this revision is merged with identities of this machine's choosing,
  /// so the test must take the core's text for those steps as well.
  void adopt(String chat, String text) {
    final doc = _docs[chat] ?? (throw ArgumentError.value(chat, 'chat'));
    doc.note.redo(text);
    doc.text = text;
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

  /// The note a command names.  Take the command's other arguments
  /// first: a malformed command is refused as such, whatever it names.
  _Doc _doc(Map<String, Object?> c) {
    final chat = _arg<String>(c, 'chat');
    final doc = _arg<String>(c, 'id') == 'notes' ? _docs[chat] : null;
    return doc ?? (throw _Rejected('unknown document', 'unknown_document'));
  }

  /// An argument that counts something.
  int _count(Map<String, Object?> c, String name) {
    final v = _arg<int>(c, name);
    if (v < 0) throw _Rejected('invalid $name');
    return v;
  }

  /// What a `snapshot` command asks for: full answers from now on,
  /// windowed ones, or, as the result, one page of one chat: the rows
  /// `before` one, up to and including (`through`) one, or `after` one.
  _Page? _subscribe(Map<String, Object?> c) {
    _Rejected invalid() => _Rejected('invalid history page', 'invalid_page');
    int? limit;
    if (c.containsKey('limit')) {
      final v = c['limit'];
      if (v is! int || v < 1) throw invalid();
      limit = v;
    }
    final cursors = [
      for (final name in const ['before', 'through', 'after'])
        if (c.containsKey(name)) name,
    ];
    if (cursors.isEmpty && !c.containsKey('chat')) {
      _limit = limit;
      return null;
    }
    if (cursors.length != 1) throw invalid();
    final id = c[cursors.single], chat = c['chat'];
    if (id is! String || limit == null || chat is! String) throw invalid();
    final history = _rows.where((r) => r.chat == chat).toList();
    final index = history.indexWhere((r) => r.id == id);
    if (index < 0) {
      throw _Rejected('unknown history cursor', 'unknown_cursor');
    }
    // No more than there are, so that no sum can pass what a count holds.
    final span = limit < history.length ? limit : history.length;
    if (cursors.single == 'after') {
      return (chat: chat, start: index + 1, end: index + 1 + span);
    }
    final end = cursors.single == 'through' ? index + 1 : index;
    return (chat: chat, start: end > span ? end - span : 0, end: end);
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

  /// Applies [c]; the result is the page it asks for, if it asks for one.
  _Page? _apply(Map<String, Object?> c) {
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
      return null;
    }
    switch (c['op']) {
      case 'snapshot':
        return _subscribe(c);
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
      case 'edit':
        final base = _count(c, 'base');
        final text = _arg<String>(c, 'text');
        final token = _arg<String?>(c, 'edit_token');
        final doc = _doc(c);
        if (token != null && !_token.hasMatch(token)) {
          throw _Rejected('invalid edit token', 'edit_token');
        }
        // A retry could otherwise merge the same draft twice, and a
        // different draft is never taken under a name already used.
        if (token != null && token == doc.lastEdit) {
          throw _Rejected('edit token already used', 'edit_token');
        }
        if (doc.readOnly) throw _Rejected('not an editor', 'permission');
        final size = _bytes(text);
        if (size > _draftLimit && size >= _bytes(doc.text)) {
          throw _Rejected('draft too large', 'size');
        }
        if (base > doc.note.revision) {
          throw _Rejected('unavailable base', 'base');
        }
        final splices = draftSplices(doc.note.at(base), text);
        if (doc.change(localMember, base, splices)) {
          doc.pending.add(doc.note.revision);
        }
        doc.lastEdit = token;
      case 'doc_selection':
        // Checked and forgotten: there is nobody to show it to.
        final base = _count(c, 'base');
        if (!c.containsKey('anchor') || !c.containsKey('head')) {
          throw _Rejected('missing offset');
        }
        final anchor = _arg<int?>(c, 'anchor'), head = _arg<int?>(c, 'head');
        if ((anchor ?? 0) < 0 || (head ?? 0) < 0) {
          throw _Rejected('invalid offset');
        }
        final doc = _doc(c);
        if (doc.readOnly) throw _Rejected('not an editor', 'permission');
        if (base > doc.note.revision) {
          throw _Rejected('unavailable base', 'base');
        }
        final text = doc.note.at(base);
        if ((anchor == null) != (head == null) ||
            anchor != null && !_between(text, anchor) ||
            head != null && !_between(text, head)) {
          throw _Rejected('invalid offset', 'offset');
        }
      case 'edited':
        final author = _arg<String>(c, 'author');
        final at = _count(c, 'at');
        final delete = _count(c, 'delete');
        final insert = _arg<String>(c, 'insert');
        final doc = _doc(c);
        if (author != _otherEditor) {
          throw _Rejected('not an editor', 'permission');
        }
        final added = _bytes(insert);
        if (added > _draftLimit) throw _Rejected('edit too large', 'size');
        // Compared before any sum, which a count from outside could wrap.
        final length = doc.text.length;
        if (at > length || delete > length - at) {
          throw _Rejected('invalid range');
        }
        final end = at + delete;
        if (!_between(doc.text, at) || !_between(doc.text, end)) {
          throw _Rejected('invalid range');
        }
        final grown = added - _bytes(doc.text.substring(at, end));
        if (grown >= 0 &&
            (end > at || added > 0) &&
            _bytes(doc.text) + grown > _draftLimit) {
          throw _Rejected('note too large', 'size');
        }
        doc.change(author, doc.note.revision, [Splice(at, end - at, insert)]);
      case 'doc_access':
        final editable = _arg<bool>(c, 'editable');
        _doc(c).readOnly = !editable;
      case 'doc_receipt':
        final revision = _count(c, 'revision');
        final kind = _arg<String>(c, 'kind');
        if (!const {'peer', 'history', 'device'}.contains(kind)) {
          throw _Rejected('invalid kind');
        }
        final doc = _doc(c);
        if (revision < 1 ||
            revision > doc.note.revision ||
            doc.authors[revision - 1] != localMember) {
          throw _Rejected('not a local edit');
        }
        switch (kind) {
          case 'peer':
            if (revision > doc.shared) doc.shared = revision;
          case 'history':
            if (revision > doc.retained) doc.retained = revision;
          default:
            throw _Rejected('no such receipt for a note');
        }
        doc.pending.remove(revision);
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
    return null;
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
