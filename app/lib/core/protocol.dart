/// The local chat protocol spoken between the app and the Lalia core.
///
/// See `doc/contract.md`.  Commands go to the core as one JSON object per
/// line; the core answers with [Snapshot]s, full ones unless asked for
/// windows (see `history.dart`).  Decoding is tolerant:
/// unknown snapshot fields and enum strings survive copies. Unknown
/// fields within individual views are ignored unless otherwise noted.
library;

import 'dart:convert';
import 'dart:math' show Random;
import 'dart:typed_data' show Uint8List;

import 'alerts.dart';
import 'calendar.dart';
import 'catalog.dart';
import 'devices.dart';
import 'library.dart';
import 'notes.dart';
import 'setup.dart' show validAccountName;
import 'watch.dart';

export 'alerts.dart';
export 'calendar.dart';
export 'catalog.dart';
export 'library.dart';
export 'watch.dart';

part 'discord.dart';
part 'folders.dart';
part 'history_search.dart';
part 'voice.dart';

/// The local member's name in `author` and reaction `members`.
const String localMember = 'will';

/// This channel has the same audience and restrictions on every connection.
const safeChannel = Chat(id: '#safe-mode', name: 'Safe mode', kind: 'channel');

/// The ordinary network channel. A pairing or simulator can independently
/// use the same ID for a chat with different capabilities.
const generalChannel = Chat(id: '#general', name: 'General', kind: 'channel');

/// [value] as a [T], or a [FormatException] saying what it was instead.
/// A whole number written with a fraction, or too large for 64 bits, is
/// not an `int`.
T _as<T>(Object? value, [String what = 'value']) => value is T
    ? value
    : throw FormatException('$what is ${value.runtimeType}, not $T');

T _need<T extends Object>(Map<String, Object?> j, String key) =>
    _as<T>(j[key], key);

/// A field that may be null.  Leaving it out says the same as null, so
/// that a core which omits what it has nothing to say about is understood.
T? _opt<T extends Object>(Map<String, Object?> j, String key) =>
    j[key] == null ? null : _as<T>(j[key], key);

/// [text] with each half of a broken surrogate pair replaced by U+FFFD,
/// so that it can travel as JSON.
String wellFormed(String text) {
  bool high(int u) => u >= 0xD800 && u <= 0xDBFF;
  bool low(int u) => u >= 0xDC00 && u <= 0xDFFF;
  final units = text.codeUnits;
  final out = StringBuffer();
  for (var i = 0; i < units.length; i++) {
    final u = units[i];
    if (high(u) && i + 1 < units.length && low(units[i + 1])) {
      out.writeCharCode(u);
      out.writeCharCode(units[++i]);
    } else {
      out.writeCharCode(high(u) || low(u) ? 0xFFFD : u);
    }
  }
  return out.toString();
}

class Chat {
  const Chat({
    required this.id,
    required this.name,
    required this.kind,
    this.encrypted,
    this.searchKey,
    this.creationKey,
    this.person,
    this.ownAlert,
    this.alert,
    this.dimmed = false,
    this.archived = false,
    this.unread,
  });

  final String id;
  final String name;

  /// From the core, for every chat, open or not. Null while the core cannot
  /// say. See [Snapshot.opensWindows].
  final int? unread;

  /// The person's own choice of what is announced, and the level in force.
  /// That one is null while the settings are prepared, or if the core has none.
  final AlertLevel? ownAlert;
  final AlertLevel? alert;

  /// The person's own setting, the same on all their devices. See
  /// [Snapshot.keepsFlags].
  final bool dimmed;

  /// `channel` or `dm`; other values are kept so they survive display.
  final String kind;

  /// Only a boolean makes a statement about conversation encryption.
  final bool? encrypted;

  /// Optional compatibility spelling for discovery, never an address.
  final String? searchKey;

  /// The original bare name key when the driver qualified the title.
  final String? creationKey;

  /// Put away. Its messages stay readable.
  final bool archived;

  /// The account of the other person, where a chat of two has an ID of its
  /// own. See [Snapshot.startsPrivateChats].
  final String? person;

  bool get isDm => kind == 'dm';

  factory Chat.fromJson(Map<String, Object?> j) => Chat(
    id: _need<String>(j, 'id'),
    name: _need<String>(j, 'name'),
    kind: _need<String>(j, 'kind'),
    searchKey: switch (j['search_key']) {
      final String key when key.isNotEmpty => key,
      _ => null,
    },
    creationKey: switch (j['creation_key']) {
      final String key when key.isNotEmpty => key,
      _ => null,
    },
    encrypted: switch (j['encrypted']) {
      final bool value => value,
      _ => null,
    },
    unread: _opt<int>(j, 'unread'),
    person: _opt<String>(j, 'person'),
    ownAlert: alertLevelFrom(j['own_alert']),
    alert: alertLevelFrom(j['alert']),
    dimmed: j['dimmed'] == true,
    archived: j['archived'] == true,
  );

  Map<String, Object?> toJson() => {
    'id': id,
    'name': name,
    'kind': kind,
    'own_alert': ?ownAlert?.name,
    'alert': ?alert?.name,
    if (dimmed) 'dimmed': true,
    if (archived) 'archived': true,
    'encrypted': ?encrypted,
    'search_key': ?searchKey,
    'creation_key': ?creationKey,
    'person': ?person,
  };
}

class Reaction {
  const Reaction({required this.members, required this.pending});

  final List<String> members;
  final bool pending;

  bool get mine => members.contains(localMember);

  factory Reaction.fromJson(Map<String, Object?> j) => Reaction(
    members: [
      for (final m in _need<List<Object?>>(j, 'members')) _as<String>(m),
    ],
    pending: _need<bool>(j, 'pending'),
  );

  Map<String, Object?> toJson() => {'members': members, 'pending': pending};
}

class LinkPreview {
  const LinkPreview(this.url, this.title, this.description);

  final String url;
  final String title;
  final String description;

  factory LinkPreview.fromJson(Map<String, Object?> j) => LinkPreview(
    _need<String>(j, 'url'),
    _need<String>(j, 'title'),
    _need<String>(j, 'description'),
  );

  Map<String, String> toJson() => {
    'url': url,
    'title': title,
    'description': description,
  };
}

/// The author and text of the message a reply answers, which may lie
/// outside the rows a windowed snapshot carries.
class Quote {
  const Quote({required this.author, required this.text});

  final String author;
  final String text;

  factory Quote.fromJson(Map<String, Object?> j) =>
      Quote(author: _need<String>(j, 'author'), text: _need<String>(j, 'text'));

  Map<String, Object?> toJson() => {'author': author, 'text': text};
}

class CourierCopy {
  CourierCopy.fromJson(this._fields)
    : state = _need<String>(_fields, 'state'),
      count = _need<int>(_fields, 'count'),
      untilMs = _opt<int>(_fields, 'until_ms') {
    if (state == 'deposited' &&
        (count < 1 || count > 2 || untilMs == null || untilMs! <= 0)) {
      throw const FormatException('Invalid courier deposit');
    }
  }

  final String state;
  final int count;
  final int? untilMs;
  final Map<String, Object?> _fields;
}

/// An observation about the sender's earlier statements, not a placeholder
/// for the current row. Retain unknown optional detail on round trips.
class DirectGap {
  DirectGap.fromJson(this._fields);

  final Map<String, Object?> _fields;

  int? get missing => switch (_fields['missing']) {
    final int n when n >= 1 && n <= 255 => n,
    _ => null,
  };

  bool get conflict => _fields['conflict'] == true;
  bool get _known =>
      const [
            'missing',
            'conflict',
            'unavailable',
          ].where(_fields.containsKey).length ==
          1 &&
      (missing != null || conflict || _fields['unavailable'] == true);
}

/// A file as a message names it. Its part is its place in [Row.files].
class NamedFile {
  const NamedFile({
    required this.hash,
    required this.size,
    required this.name,
    this.width,
    this.height,
  });
  final String hash;
  final int size;
  final String name;

  /// The shape that the sender claims for a picture, within our limits. Null
  /// for every other file.
  final int? width, height;
}

/// What is said of a waiting picture (`doc/design/files.md` 7).
enum PlaceData { removed, kept, unknown }

enum FileUseState {
  /// Waits in the message field.
  draft,
  fetching,
  waiting,
  nobodyHasIt,
  nobodyOnline,
  mismatch,
  storeFault,
  here,
  saving,
  cannotSave,
  saved,

  /// This device may not read the chat any more.
  noAccess,

  /// The bytes are here, but reading them failed. It is tried again.
  unreadable,

  /// Every device of the chat is online, and none has it.
  nobodyLeft,

  /// It does not fit. Other files are given up for it.
  makingRoom,

  /// It does not fit, as [FileUse.reason] says.
  noRoom,
}

/// What this device does with one file of a message now. A file without
/// one is only a name.
class FileUse {
  const FileUse({
    required this.chat,
    required this.item,
    required this.part,
    required this.file,
    required this.state,
    this.done = 0,
    this.from,
    this.reason,
    this.savedPath,
    this.placeData,
    this.originalKnown = false,
  });
  final String chat;

  /// The [Row.eventId] of the message, or empty for a waiting file. Its
  /// part is then its number.
  final String item;
  final int part;
  final NamedFile file;
  final FileUseState state;
  final int done;

  /// Whose device sends it.
  final String? from;
  final String? reason;
  final String? savedPath;

  /// Null if there is nothing to say.
  final PlaceData? placeData;

  /// A waiting picture and its original can still change places.
  final bool originalKnown;
}

class Row {
  const Row({
    required this.chat,
    required this.id,
    required this.author,
    required this.text,
    this.reply,
    this.replyEvent,
    this.replyUnavailable = false,
    this.ts,
    this.edited = false,
    this.newer = false,
    this.files = const [],
    required this.status,
    this.attempt = 0,
    this.reason,
    this.undeliverable = false,
    this.peer = false,
    this.history = false,
    this.device = false,
    this.courier,
    this.viaCourier = false,
    this.reactions = const {},
    this.preview,
    this.index,
    this.quoted,
    this.file,
    this.gap,
    DirectGap? directGap,
    this.late = false,
    this.alreadyDisplayed = false,
    this.eventId,
    this.disputed = false,
    this.discord,
  }) : _directGap = directGap;

  final String chat;
  final String id;
  final String author;
  final String text;

  /// A placeholder occupies a position in the log, but is not a message.
  /// Unknown reasons remain placeholders.
  final String? gap;
  final DirectGap? _directGap;
  DirectGap? get directGap => _directGap?._known == true ? _directGap : null;
  final bool late;

  /// Present when this device's display passed the message's position.
  final bool alreadyDisplayed;

  /// Signed network event, distinct from the author's client ID. The
  /// core judges the timestamp once, when it first receives the event.
  final String? eventId;

  /// A native signing device forked at this sequence, or bridge claims
  /// disagree about the imported message.
  final bool disputed;
  final DiscordImport? discord;

  /// The file this row is the post of, if it is one: join it to
  /// [Snapshot.files] by this row's chat and these two.  The card may
  /// come in a later snapshot than the post, or never.
  final FileRef? file;

  /// Paired and simulated chats refer to a message by its row ID.
  final String? reply;

  /// Signed General replies refer only to the immutable parent event.
  /// The body remains readable even while the parent cannot be verified.
  final String? replyEvent;
  final bool replyUnavailable;

  /// The message has a part that this version cannot show.
  final bool newer;
  final List<NamedFile> files;

  /// Caller-supplied milliseconds since the epoch; display only.
  final int? ts;

  /// The author changed the text after sending it.
  final bool edited;

  /// `queued`, `sending`, `unconfirmed`, `rejected`, `sent`, `retained`,
  /// `delivered` or `received`.  Derived by the core from the facts below;
  /// kept as a string so unknown values can still be rendered from facts.
  final String status;
  final int attempt;
  final String? reason;

  /// The original grant expired before an acknowledgement was recorded.
  /// Reissuing the message could deliver a second copy.
  final bool undeliverable;

  /// Independent, permanent delivery facts.
  final bool peer;
  final bool history;
  final bool device;
  final CourierCopy? courier;
  final bool viaCourier;

  final Map<String, Reaction> reactions;
  final LinkPreview? preview;

  /// The row's place in its chat's history, counting from zero, and on a
  /// reply the message it answers.  Only windowed snapshots say; null
  /// otherwise.
  final int? index;
  final Quote? quoted;

  bool get outgoing => gap == null && author == localMember;
  bool get confirmed => peer || history || device;
  bool get hasRichContent => file != null || _otherRichContent;
  bool get _otherRichContent =>
      reply != null ||
      replyEvent != null ||
      replyUnavailable ||
      quoted != null ||
      preview != null ||
      reactions.isNotEmpty;

  /// Whether a windowed snapshot repeats this row wherever it lies, as
  /// far as the row itself says: its delivery or a reaction is
  /// unfinished.  The core also repeats a row whose preview a peer has
  /// yet to accept, which no field of the row tells.
  bool get unfinished =>
      const {'queued', 'sending', 'unconfirmed', 'rejected'}.contains(status) ||
      reactions.values.any((r) => r.pending);

  /// An [indexed] row, one of a windowed snapshot, must say its index.
  factory Row.fromJson(Map<String, Object?> j, {bool indexed = false}) => Row(
    chat: _need<String>(j, 'chat'),
    id: _need<String>(j, 'id'),
    author: _need<String>(j, 'author'),
    text: _need<String>(j, 'text'),
    gap: _opt<String>(j, 'gap'),
    directGap: switch (_opt<Map<String, Object?>>(j, 'direct_gap')) {
      final gap? => DirectGap.fromJson(gap),
      null => null,
    },
    late: _opt<bool>(j, 'late') ?? false,
    alreadyDisplayed: _opt<bool>(j, 'already_displayed') ?? false,
    eventId: switch (_opt<String>(j, 'event_id')) {
      final id? => _networkKey(id),
      null => null,
    },
    disputed: j['origin'] == null
        ? _opt<bool>(j, 'disputed') ?? false
        : _need<bool>(j, 'disputed'),
    discord: switch (_opt<Map<String, Object?>>(j, 'origin')) {
      final origin? => DiscordImport._(j, origin),
      null => null,
    },
    reply: _opt<String>(j, 'reply'),
    replyEvent: switch (_opt<String>(j, 'reply_event')) {
      final id? => _networkKey(id),
      null => null,
    },
    replyUnavailable: _opt<bool>(j, 'reply_unavailable') ?? false,
    newer: _opt<bool>(j, 'newer') ?? false,
    ts: _opt<int>(j, 'ts'),
    status: _need<String>(j, 'status'),
    attempt: _need<int>(j, 'attempt'),
    reason: _opt<String>(j, 'reason'),
    undeliverable: _opt<bool>(j, 'undeliverable') ?? false,
    peer: _need<bool>(j, 'peer'),
    history: _need<bool>(j, 'history'),
    device: _need<bool>(j, 'device'),
    courier: switch (_opt<Map<String, Object?>>(j, 'courier')) {
      final copy? => CourierCopy.fromJson(copy),
      null => null,
    },
    viaCourier: _opt<bool>(j, 'via_courier') ?? false,
    preview: j['preview'] == null
        ? null
        : LinkPreview.fromJson(_need<Map<String, Object?>>(j, 'preview')),
    reactions: {
      for (final e in _need<Map<String, Object?>>(j, 'reactions').entries)
        e.key: Reaction.fromJson(_as<Map<String, Object?>>(e.value)),
    },
    index: indexed ? _need<int>(j, 'index') : _opt<int>(j, 'index'),
    quoted: switch (_opt<Map<String, Object?>>(j, 'quoted')) {
      final quoted? => Quote.fromJson(quoted),
      null => null,
    },
    file: switch (_opt<Map<String, Object?>>(j, 'file')) {
      final file? => FileRef.fromJson(file),
      null => null,
    },
  );

  Map<String, Object?> toJson() => {
    'chat': chat,
    'id': id,
    'author': author,
    'text': text,
    'gap': ?gap,
    'direct_gap': ?_directGap?._fields,
    if (late) 'late': true,
    if (alreadyDisplayed) 'already_displayed': true,
    'event_id': ?eventId,
    if (newer) 'newer': true,
    if (disputed || discord != null) 'disputed': disputed,
    ...?discord?.toJson(),
    'reply': reply,
    'reply_event': ?replyEvent,
    if (replyUnavailable) 'reply_unavailable': true,
    'ts': ts,
    'status': status,
    'attempt': attempt,
    'reason': reason,
    if (undeliverable) 'undeliverable': true,
    'peer': peer,
    'history': history,
    'device': device,
    'courier': ?courier?._fields,
    if (viaCourier) 'via_courier': true,
    'preview': ?preview?.toJson(),
    'reactions': {for (final e in reactions.entries) e.key: e.value.toJson()},
    'index': ?index,
    'quoted': ?quoted?.toJson(),
    'file': ?file?.toJson(),
  };
}

/// Which file a row is the post of: its offer's id and who offered it.
class FileRef {
  const FileRef({required this.sender, required this.id});

  final String sender;
  final String id;

  factory FileRef.fromJson(Map<String, Object?> j) =>
      FileRef(sender: _need<String>(j, 'sender'), id: _need<String>(j, 'id'));

  Map<String, Object?> toJson() => {'sender': sender, 'id': id};
}

/// The content of a file: the lowercase hex BLAKE3 of all of it, and
/// how many bytes that is.
class Blob {
  const Blob({required this.id, required this.size});

  final String id;
  final int size;

  factory Blob.fromJson(Map<String, Object?> j) =>
      Blob(id: _need<String>(j, 'id'), size: _need<int>(j, 'size'));

  Map<String, Object?> toJson() => {'id': id, 'size': size};
}

/// One offered file as the core's `files` lists it (`doc/files.md`),
/// keyed by `(chat, sender, id)`.  Every state is kept as the string
/// the core sent, so that one this app does not know can still be
/// shown as such.
class FileRow {
  const FileRow({
    required this.chat,
    required this.id,
    required this.sender,
    required this.recipient,
    required this.filename,
    required this.outgoing,
    required this.blob,
    required this.access,
    required this.download,
    this.checking,
    this.lastCheck,
    required this.bytes,
    this.waitingFor,
    this.failure,
    required this.retryable,
    this.refusal,
    required this.senderOnline,
    required this.sourceStatus,
    required this.retention,
    this.savedBytes,
    required this.recorder,
    required this.canApprove,
    required this.controls,
    required this.recorderOnline,
    this.postId,
    this.ts,
    this.postRejected,
    this.handoffErrors,
    this.folder = false,
  });

  final String chat;
  final String id;
  final String sender;
  final String recipient;
  final String filename;

  /// A General folder entry has no chat post or watch offer.
  final bool folder;

  /// Whether the local member offered it.
  final bool outgoing;
  final Blob blob;

  /// `open`, `revoked` or `expired`.
  final String access;

  /// `offered`, `waiting`, `fetching`, `verifying`, `publishing`,
  /// `cached`, `failed` or `closed`.
  final String download;

  /// Whether the copy on this device is being read again to see that
  /// it is still what was offered, and what the last such check found:
  /// `verified`, `unverifiable` or `lost`, or null if none has finished
  /// since the core started.  Both null from a core that checks nothing.
  final bool? checking;
  final String? lastCheck;

  /// The verified bytes on this device, of [Blob.size].
  final int bytes;

  /// While waiting: `reachability`, `retention`, `source_failed` or
  /// `source_denied`.
  final String? waitingFor;

  /// When failed: `integrity` or `disk`.
  final String? failure;

  /// Whether `download` may retry what failed.
  final bool retryable;

  /// Why a recorder refused to keep a copy: `policy`, `cancelled` or
  /// `source_denied`.
  final String? refusal;
  final bool senderOnline;

  /// `allowed`, `failed` or `denied`.
  final String sourceStatus;

  /// `unrequested`, `saving`, `retained`, `refused`, `revoked` or
  /// `expired`.
  final String retention;
  final int? savedBytes;
  final String recorder;
  final bool canApprove;

  /// The actions the core accepts now, by the name of their `op`.  The
  /// only thing that says what may be done; nothing is inferred.
  final List<String> controls;
  final bool recorderOnline;

  /// The id of the row that is this file's post, wherever in the
  /// chat's history it lies, and its time by the sender's clock, which
  /// is to be shown and never ordered by.  Without a [postId] the card
  /// has no place in the chat (yet): one that was offered here waits to
  /// be posted, and is not to be offered again.
  final String? postId;
  final int? ts;

  /// Whether the other side refused the chat message that is this
  /// file's post, which a file of one's own then still has.  Null from
  /// a core that does not say, which is no.  The offer does not depend
  /// on it, and the post is not sent again.
  final bool? postRejected;

  /// What the other side did not take of what was asked about this
  /// file, by what was asked: `offer` and `approve` on a file of one's
  /// own, `retention` on one received; other names are kept.  Each is
  /// the failure as the core has it, with its `reason`.  No entry means
  /// that no failure is known, not that the request arrived.
  final Map<String, Object?>? handoffErrors;

  /// Why the other side did not take the request named [op], if it is
  /// known not to have: the failure's `reason`, or `unknown`.
  String? handoffFailure(String op) => switch (handoffErrors?[op]) {
    null => null,
    {'reason': final String reason} => reason,
    _ => 'unknown',
  };

  bool sameKey(String chat, String sender, String id) =>
      this.chat == chat && this.sender == sender && this.id == id;

  factory FileRow.fromJson(Map<String, Object?> j) => FileRow(
    chat: _need<String>(j, 'chat'),
    id: _need<String>(j, 'id'),
    sender: _need<String>(j, 'sender'),
    recipient: _need<String>(j, 'recipient'),
    filename: _need<String>(j, 'filename'),
    folder: _opt<bool>(j, 'folder') ?? false,
    outgoing: _need<bool>(j, 'outgoing'),
    blob: Blob.fromJson(_need<Map<String, Object?>>(j, 'blob')),
    access: _need<String>(j, 'access'),
    download: _need<String>(j, 'download'),
    checking: _opt<bool>(j, 'checking'),
    lastCheck: _opt<String>(j, 'last_check'),
    bytes: _need<int>(j, 'bytes'),
    waitingFor: _opt<String>(j, 'waiting_for'),
    failure: _opt<String>(j, 'failure'),
    retryable: _need<bool>(j, 'retryable'),
    refusal: _opt<String>(j, 'refusal'),
    senderOnline: _need<bool>(j, 'sender_online'),
    sourceStatus: _need<String>(j, 'source_status'),
    retention: _need<String>(j, 'retention'),
    savedBytes: _opt<int>(j, 'saved_bytes'),
    recorder: _need<String>(j, 'recorder'),
    canApprove: _need<bool>(j, 'can_approve'),
    controls: [
      for (final c in _need<List<Object?>>(j, 'controls')) _as<String>(c),
    ],
    recorderOnline: _need<bool>(j, 'recorder_online'),
    postId: _opt<String>(j, 'post_id'),
    ts: _opt<int>(j, 'ts'),
    postRejected: _opt<bool>(j, 'post_rejected'),
    handoffErrors: _opt<Map<String, Object?>>(j, 'handoff_errors'),
  );

  Map<String, Object?> toJson() => {
    'chat': chat,
    'id': id,
    'sender': sender,
    'recipient': recipient,
    'filename': filename,
    if (folder) 'folder': true,
    'outgoing': outgoing,
    'blob': blob.toJson(),
    'access': access,
    'download': download,
    if (checking != null) ...{'checking': checking, 'last_check': lastCheck},
    'bytes': bytes,
    'waiting_for': waitingFor,
    'failure': failure,
    'retryable': retryable,
    'refusal': refusal,
    'sender_online': senderOnline,
    'source_status': sourceStatus,
    'retention': retention,
    'saved_bytes': savedBytes,
    'recorder': recorder,
    'can_approve': canApprove,
    'controls': controls,
    'recorder_online': recorderOnline,
    // A card with a post says when it was posted, even if nobody knows.
    'post_id': ?postId,
    if (postId != null || ts != null) 'ts': ts,
    'post_rejected': ?postRejected,
    'handoff_errors': ?handoffErrors,
  };
}

/// A file command the core is still carrying out on disk; its answer
/// comes later, under [seq].
class FilePending {
  const FilePending({
    this.seq,
    required this.op,
    required this.chat,
    this.sender,
    required this.id,
    this.filename,
    this.phase,
    this.bytes,
    this.total,
    this.cancelling = false,
  });

  final int? seq;
  final String op;
  final String chat;

  /// The sender of the card it is about, which with [chat] and [id] is
  /// the card's key.  Null from a core that does not say: the two
  /// sides may use one id, and then [chat] and [id] name two cards.
  final String? sender;
  final String id;

  /// The name to show for the file, never a path.
  final String? filename;

  /// `copying`, `verifying` or `finishing`, which is too late to
  /// cancel; other values are kept.  With it, how many [bytes] of
  /// [total] are done, the total null until it is known.
  final String? phase;
  final int? bytes;
  final int? total;

  /// Whether a `cancel_pending` for it has been acknowledged.
  final bool cancelling;

  factory FilePending.fromJson(Map<String, Object?> j) => FilePending(
    seq: _opt<int>(j, 'seq'),
    op: _need<String>(j, 'op'),
    chat: _need<String>(j, 'chat'),
    sender: _opt<String>(j, 'sender'),
    id: _need<String>(j, 'id'),
    filename: _opt<String>(j, 'filename'),
    phase: _opt<String>(j, 'phase'),
    bytes: _opt<int>(j, 'bytes'),
    total: _opt<int>(j, 'total'),
    cancelling: _opt<bool>(j, 'cancelling') ?? false,
  );

  Map<String, Object?> toJson() => {
    'seq': seq,
    'op': op,
    'chat': chat,
    'sender': ?sender,
    'id': id,
    'filename': ?filename,
    if (phase != null) ...{'phase': phase, 'bytes': bytes, 'total': total},
    if (cancelling) 'cancelling': true,
  };
}

/// Which of a chat's rows a windowed snapshot carries: those from index
/// [start] on, of [total] in the chat's history.
class Window {
  const Window({required this.start, required this.total});

  final int start;
  final int total;

  factory Window.fromJson(Map<String, Object?> j) =>
      Window(start: _need<int>(j, 'start'), total: _need<int>(j, 'total'));

  Map<String, Object?> toJson() => {'start': start, 'total': total};
}

Splice _splice(Map<String, Object?> j) => Splice(
  _need<int>(j, 'at'),
  _need<int>(j, 'delete'),
  _need<String>(j, 'insert'),
);

/// Where another editor of a note is: a caret if the two are equal,
/// else what is selected from [anchor] to [head], the end that moves.
/// Both are UTF-16 offsets into the text of the snapshot they came in.
class Selection {
  const Selection({
    required this.member,
    required this.anchor,
    required this.head,
  });

  final String member;
  final int anchor;
  final int head;

  factory Selection.fromJson(Map<String, Object?> j) => Selection(
    member: _need<String>(j, 'member'),
    anchor: _need<int>(j, 'anchor'),
    head: _need<int>(j, 'head'),
  );

  Map<String, Object?> toJson() => {
    'member': member,
    'anchor': anchor,
    'head': head,
  };
}

/// A conflicting edit, outside the shared text. Earlier edits may be
/// missing, in which case the event is known but its text is not.
class NoteAlternative {
  const NoteAlternative({
    required this.eventId,
    required this.endpoint,
    required this.text,
  });

  final String eventId;
  final String endpoint;
  final String? text;

  Map<String, Object?> toJson() => {
    'event_id': eventId,
    'endpoint': endpoint,
    'text': text,
  };
}

List<NoteAlternative> _noteAlternatives(Map<String, Object?> j) {
  if (!j.containsKey('alternatives')) return const [];
  final entries = _need<List<Object?>>(j, 'alternatives');
  if (entries.isNotEmpty && j['disputed'] != true) {
    throw const FormatException('Invalid note dispute');
  }
  final seen = <String>{};
  final alternatives = <NoteAlternative>[];
  for (final entry in entries) {
    if (entry case {
      'event_id': String id,
      'endpoint': String endpoint,
      'text': String? text,
    } when isEndpointId(id) && isEndpointId(endpoint) && seen.add(id)) {
      alternatives.add(
        NoteAlternative(eventId: id, endpoint: endpoint, text: text),
      );
    } else {
      throw const FormatException('Invalid note alternative');
    }
  }
  return alternatives;
}

/// A shared note, keyed by `(chat, id)`.
class Doc {
  const Doc({
    required this.chat,
    required this.id,
    required this.title,
    required this.text,
    required this.revision,
    required this.saved,
    required this.pending,
    required this.shared,
    required this.retained,
    required this.editable,
    required this.editors,
    this.selections = const [],
    required this.from,
    this.splices = const [],
    this.refused,
    this.editTokens,
    this.lastEdit,
    this.disputed = false,
    this.alternatives = const [],
    this.alternativesOmitted = 0,
    this.incomplete = false,
    this.recoveryText,
    this.recoveryOnly = false,
    this.successor,
  });

  final String chat;
  final String id;
  final String title;
  final String text;

  /// How many edits, by anyone, this device has integrated.
  final int revision;

  /// Whether the core has committed this copy.
  final bool saved;

  /// Whether some local edit has no receipt yet.
  final bool pending;

  /// The highest local edit revision acknowledged by a peer and by a
  /// history recorder, or zero.  Independent facts.
  final int shared;
  final int retained;

  /// Whether the local member may edit.
  final bool editable;
  final List<String> editors;

  /// Where the other editors are in [text]; never the local one.
  final List<Selection> selections;

  /// An explicit capability, even before the first edit. Older cores
  /// may only demonstrate support by returning a token.
  final bool? editTokens;
  bool get supportsEditTokens => editTokens == true || lastEdit != null;

  /// The `edit_token` of the last local edit the core committed, if it
  /// had one, even if it left the text as it was.  After a lost answer
  /// it tells whether the draft sent with that token went in.
  final String? lastEdit;

  /// The revision the previous snapshot showed, and what turns its text
  /// into [text], in order.  Not necessarily the fewest splices.
  final int from;
  final List<Splice> splices;

  /// Why the peer refused the oldest local edit not yet handed over, if
  /// it did; the edit stays [pending].
  final String? refused;

  /// Conflicting edits by one author at the same sequence are excluded
  /// from [text]. Only [editable] says whether this member may edit it.
  final bool disputed;
  final List<NoteAlternative> alternatives;
  final int alternativesOmitted;

  /// Some edits could not be applied to [text].
  final bool incomplete;

  /// The last locally authored text when an edit is blocked. Never a
  /// draft or a base for editing the shared note.
  final String? recoveryText;
  final bool recoveryOnly;
  final String? successor;

  /// What turns the text of [previous], an earlier view of this note,
  /// into [text], in order; null if [previous] is another note or
  /// [splices] lead from another revision, when only [text] says what
  /// the note is now.
  List<Splice>? since(Doc previous) =>
      chat == previous.chat && id == previous.id && from == previous.revision
      ? splices
      : null;

  factory Doc.fromJson(Map<String, Object?> j) => Doc(
    chat: _need<String>(j, 'chat'),
    id: _need<String>(j, 'id'),
    title: _need<String>(j, 'title'),
    text: _need<String>(j, 'text'),
    revision: _need<int>(j, 'revision'),
    saved: _need<bool>(j, 'saved'),
    pending: _need<bool>(j, 'pending'),
    shared: _need<int>(j, 'shared'),
    retained: _need<int>(j, 'retained'),
    editable: _need<bool>(j, 'editable'),
    editors: [
      for (final e in _need<List<Object?>>(j, 'editors')) _as<String>(e),
    ],
    selections: [
      // An older core says nothing of them, which is not saying null.
      if (j.containsKey('selections'))
        for (final s in _need<List<Object?>>(j, 'selections'))
          Selection.fromJson(_as<Map<String, Object?>>(s)),
    ],
    from: _need<int>(j, 'from'),
    splices: [
      for (final s in _need<List<Object?>>(j, 'splices'))
        _splice(_as<Map<String, Object?>>(s)),
    ],
    refused: _opt<String>(j, 'refused'),
    editTokens: switch (j['edit_tokens']) {
      final bool value => value,
      _ => null,
    },
    lastEdit: _opt<String>(j, 'last_edit'),
    disputed: _opt<bool>(j, 'disputed') ?? false,
    alternatives: _noteAlternatives(j),
    alternativesOmitted: switch (j['alternatives_omitted']) {
      null when !j.containsKey('alternatives_omitted') => 0,
      final int count when count > 0 && j['disputed'] == true => count,
      _ => throw const FormatException('Invalid omitted note alternatives'),
    },
    incomplete: _opt<bool>(j, 'incomplete') ?? false,
    recoveryText: _opt<String>(j, 'recovery_text'),
    successor: switch (j['successor']) {
      null => null,
      final String id
          when isNamedNote(id) && id != j['id'] && j['editable'] == false =>
        id,
      _ => throw const FormatException('Invalid note continuation'),
    },
    recoveryOnly: switch (j) {
      _ when j['recovery_only'] == null || j['recovery_only'] == false => false,
      {
        'recovery_only': true,
        'recovery_text': String _,
        'editable': false,
        'editors': [],
        'text': '',
        'pending': false,
        'shared': 0,
      }
          when j['last_edit'] == null =>
        true,
      _ => throw const FormatException('Invalid local note copy'),
    },
  );

  Map<String, Object?> toJson() => {
    'chat': chat,
    'id': id,
    'title': title,
    'text': text,
    'revision': revision,
    'saved': saved,
    'pending': pending,
    'shared': shared,
    'retained': retained,
    'editable': editable,
    'editors': editors,
    'selections': [for (final s in selections) s.toJson()],
    'from': from,
    'splices': [for (final s in splices) s.toJson()],
    'refused': ?refused,
    'edit_tokens': ?editTokens,
    'last_edit': ?lastEdit,
    if (disputed) 'disputed': true,
    if (alternatives.isNotEmpty)
      'alternatives': [
        for (final alternative in alternatives) alternative.toJson(),
      ],
    if (alternativesOmitted > 0) 'alternatives_omitted': alternativesOmitted,
    if (incomplete) 'incomplete': true,
    'recovery_text': ?recoveryText,
    if (recoveryOnly) 'recovery_only': true,
    'successor': ?successor,
  };
}

/// This device's registration with the trusted origin; see "Profile
/// registration" in the contract.  What one answer alone says of it is
/// an [AccountAnswer].
class Account {
  const Account({
    required this.origin,
    required this.endpoint,
    required this.state,
    this.accountId,
    this.cached = false,
    this.inFlight,
  });

  /// The registration service, an HTTPS origin the peer was configured
  /// with, and this device's public key.
  final String origin;
  final String endpoint;

  /// `unknown`, `unregistered`, `pending`, `code_required`, `retry` or
  /// `registered`; other values are kept.
  final String state;

  /// Who this device is registered as, and whether that is only what
  /// the last run knew.
  final String? accountId;
  final bool cached;

  /// The `seq` of a registration request a simulated core is holding
  /// back, until it is released or cancelled.
  final int? inFlight;

  factory Account.fromJson(Map<String, Object?> j) => Account(
    origin: _need<String>(j, 'origin'),
    endpoint: _need<String>(j, 'endpoint'),
    state: _need<String>(j, 'state'),
    accountId: _opt<String>(j, 'account_id'),
    cached: _opt<bool>(j, 'cached') ?? false,
    inFlight: _opt<int>(j, 'in_flight'),
  );

  Map<String, Object?> toJson() => {
    'origin': origin,
    'endpoint': endpoint,
    'state': state,
    'account_id': ?accountId,
    if (cached) 'cached': true,
    'in_flight': ?inFlight,
  };
}

/// What the answer to one registration command says in `account` and
/// no other snapshot repeats.
class AccountAnswer {
  const AccountAnswer({
    this.error,
    this.retryAfter,
    this.browserUrl,
    this.completion,
  });

  /// Why the command failed, and on `rate_limited` how many seconds to
  /// wait at least.  Other codes than the contract's are kept.
  final String? error;
  final int? retryAfter;

  /// The private page that confirms a registration, in answer to
  /// `register_begin`.  Not to be shown, logged or kept.
  final String? browserUrl;

  /// From a simulated core: how the request it was holding back ended,
  /// in the answer to the command that released or cancelled it.
  final AccountCompletion? completion;

  /// Null when [j], an `account`, says none of this.
  static AccountAnswer? fromJson(Map<String, Object?> j) {
    final completion = _opt<Map<String, Object?>>(j, 'completion');
    final answer = AccountAnswer(
      error: _opt<String>(j, 'error'),
      retryAfter: _opt<int>(j, 'retry_after'),
      browserUrl: _opt<String>(j, 'browser_url'),
      completion: completion == null
          ? null
          : AccountCompletion.fromJson(completion),
    );
    return answer.toJson().isEmpty ? null : answer;
  }

  Map<String, Object?> toJson() => {
    'error': ?error,
    'retry_after': ?retryAfter,
    'browser_url': ?browserUrl,
    'completion': ?completion?.toJson(),
  };
}

/// The answer to the registration request numbered [seq], which a
/// simulated core held back: what an [AccountAnswer] says, of it.
class AccountCompletion {
  const AccountCompletion({
    required this.seq,
    this.error,
    this.retryAfter,
    this.browserUrl,
  });

  final int seq;
  final String? error;
  final int? retryAfter;
  final String? browserUrl;

  factory AccountCompletion.fromJson(Map<String, Object?> j) =>
      AccountCompletion(
        seq: _need<int>(j, 'seq'),
        error: _opt<String>(j, 'error'),
        retryAfter: _opt<int>(j, 'retry_after'),
        browserUrl: _opt<String>(j, 'browser_url'),
      );

  Map<String, Object?> toJson() => {
    'seq': seq,
    'error': ?error,
    'retry_after': ?retryAfter,
    'browser_url': ?browserUrl,
  };
}

final _hexId = RegExp(r'^[0-9a-f]{64}$');

bool isEndpointId(String value) => _hexId.hasMatch(value);

final _messageId = RegExp(r'^[0-9a-f]{64}(?:[0-9a-f]{32})?$');

/// A message is named by its device and event. The older core sends one
/// 32-byte event ID instead.
bool isMessageId(String value) => _messageId.hasMatch(value);

/// On a network, a direct chat is addressed to the other stable account.
bool isDirectChat(String id) =>
    id.startsWith('@') && _hexId.hasMatch(id.substring(1));

const _nativePrefix = '#native-';

/// A network channel's creation event, independent of its display name.
/// A paired chat can use the same spelling without being a native channel.
bool isNativeChannel(String id) =>
    id.startsWith(_nativePrefix) &&
    _hexId.hasMatch(id.substring(_nativePrefix.length));

String nativeChannelId(String key) => '$_nativePrefix$key';

/// The part after the prefix, or null for any other chat.
String? nativeChannelKey(String id) =>
    isNativeChannel(id) ? id.substring(_nativePrefix.length) : null;

bool isPublicChannel(String id) =>
    id == generalChannel.id || isNativeChannel(id);

final _channelControls = RegExp(
  r'[\x00-\x1f\x7f-\x9f\u00ad\u061c\u200b\u200e\u200f'
  r'\u2028-\u202e\u2060\u2066-\u2069\ufeff]',
);

bool singleLineChannelName(String text) =>
    !_channelControls.hasMatch(text) && wellFormed(text) == text;

bool _nativeTitle(Chat chat) {
  final name = chat.name;
  // A name can have a leading # and a distinguishing " (event prefix)".
  if (!name.startsWith('#') || name.length > 1 + 128 + 3 + 64) return false;
  final bare = name.substring(1);
  if (bare.trim().isEmpty ||
      bare.trim() != bare ||
      !singleLineChannelName(bare)) {
    return false;
  }
  if (utf8.encode(bare).length <= 128) return true;
  final suffix = RegExp(r' \(([0-9a-f]{8,64})\)$').firstMatch(bare);
  return suffix != null &&
      chat.id.startsWith('$_nativePrefix${suffix[1]}') &&
      utf8.encode(bare.substring(0, suffix.start)).length <= 128;
}

String _networkKey(String id) {
  if (!isEndpointId(id)) throw const FormatException('Invalid network key');
  return id;
}

/// Display hints from the local profile. An unrecognised or unsafe name
/// must not hide a post or replace its certified author.
class NetworkName {
  NetworkName.fromJson(Map<String, Object?> wire)
    : localLabel = _visible(wire['local_label']),
      selfName = _visible(wire['self_name']),
      account = switch (wire['account']) {
        final String id when isEndpointId(id) => id,
        _ => null,
      },
      _wire = wire;

  static String? _visible(Object? name) =>
      name is String && validAccountName(name) ? name : null;

  static Map<String, NetworkName> _decode(Object? hints) {
    if (hints is! Map<String, Object?>) return const {};
    final names = <String, NetworkName>{};
    for (final MapEntry(:key, :value) in hints.entries) {
      if (!isEndpointId(key) || value is! Map<String, Object?>) continue;
      final name = NetworkName.fromJson(value);
      if (name.account != null ||
          name.localLabel != null ||
          name.selfName != null) {
        names[key] = name;
      }
    }
    return names;
  }

  final String? localLabel;
  final String? selfName;
  final String? account;
  final Map<String, Object?> _wire;

  /// A local comparison hint, never a name to display or an address.
  String get collisionKey {
    final name = localLabel ?? selfName;
    if (name == null) return '';
    final key = _wire['collision_key'];
    return key is String && key.isNotEmpty ? key : name.toLowerCase();
  }

  Map<String, Object?> toJson() => _wire;
}

/// Compatibility is a property of a single link, independent of the
/// channel and of other links. Preserve additional route fields on copies.
class PeerRoute {
  PeerRoute.fromJson(Map<String, Object?> wire)
    : status = _need<String>(wire, 'status'),
      safeMode = _opt<String>(wire, 'safe_mode'),
      updateNeeded = _opt<String>(wire, 'update_needed'),
      _wire = wire;

  final String status;
  final String? safeMode;
  final String? updateNeeded;
  final Map<String, Object?> _wire;

  /// Path reported for this snapshot, not the configured connection mode.
  /// Preserve unknown path descriptions for a newer client.
  String? get path => switch (_wire['path']) {
    'direct' => 'direct',
    'relay' => 'relay',
    _ => null,
  };

  Map<String, Object?> toJson() => _wire;
}

sealed class ReplacementNotice {
  const ReplacementNotice({required this.liveStatusLost});
  final bool liveStatusLost;
}

class ReplacementUnavailable extends ReplacementNotice {
  const ReplacementUnavailable({required super.liveStatusLost});
}

enum ReplacementPhase { pending, cancelled, superseded, finalized }

/// Only the peer's verified result can identify an attempt to stop. Never
/// interpret the service JSON on the clipboard as one of these results.
class ReplacementAlert extends ReplacementNotice {
  ReplacementAlert._({
    required super.liveStatusLost,
    required this.phase,
    required this.knownInitiator,
    required this.thisDevice,
    required this.started,
    required this.eligible,
    required this.attempt,
    required this.binding,
    required this.device,
  });

  final ReplacementPhase phase;
  final bool knownInitiator, thisDevice;
  final DateTime started, eligible;
  final int attempt;
  final String binding, device;

  factory ReplacementAlert.fromJson(Object? row) {
    // Dart DateTime supports at most 100 million days from the epoch.
    const latest = 100000000 * Duration.millisecondsPerDay;
    if (row
        case {
          'phase': String phase,
          'known_initiator': bool known,
          'this_device': bool here,
          'started': int started,
          'eligible': int eligible,
          'attempt': int attempt,
          'binding': String binding,
          'device': String device,
        }
        when started >= 0 &&
            started < eligible &&
            eligible <= latest &&
            attempt > 0 &&
            (!here || known)) {
      return ReplacementAlert._(
        liveStatusLost: row['live_status_lost'] == true,
        phase: switch (phase) {
          'pending' => ReplacementPhase.pending,
          'cancelled' => ReplacementPhase.cancelled,
          'superseded' => ReplacementPhase.superseded,
          'finalized' => ReplacementPhase.finalized,
          _ => throw const FormatException(),
        },
        knownInitiator: known,
        thisDevice: here,
        started: DateTime.fromMillisecondsSinceEpoch(started, isUtc: true),
        eligible: DateTime.fromMillisecondsSinceEpoch(eligible, isUtc: true),
        attempt: attempt,
        binding: _networkKey(binding),
        device: _networkKey(device),
      );
    }
    throw const FormatException();
  }
}

/// Within a local profile, a pairing and a network are separate histories
/// even when the remote endpoint and the network have identical bytes.
typedef HistoryIdentity = ({
  bool simulated,
  String? localEndpoint,
  String? remoteEndpoint,
  String? networkId,
});

typedef RecalledCommand = ({String text, String? target});

typedef RecoveredText = ({String chat, String text, String? note});

typedef NoteBudget = ({
  String? prefix,
  int documents,
  int? accountDocuments,
  int events,
  int bytes,
  int operations,
  bool full,
  bool omitted,
});

final _namedNote = RegExp(r'^note-[0-9a-f]{32}$');
bool isNamedNote(String id) => _namedNote.hasMatch(id);

/// The local audio link, independent of device permission and call state.
enum VoiceLink { connecting, connected, unavailable }

class AlwaysOnStore {
  AlwaysOnStore._(Map<String, Object?> row)
    : device = _need<String>(row, 'device'),
      status = _need<String>(row, 'status'),
      used = _opt<int>(row, 'used'),
      limit = _opt<int>(row, 'limit') {
    if (!isEndpointId(device) ||
        (used == null) != (limit == null) ||
        (used ?? 0) < 0 ||
        (limit ?? 1) < 1) {
      throw const FormatException('Invalid always-on store');
    }
  }

  final String device;
  final String status;
  final int? used;
  final int? limit;
}

typedef PaneAnchor = ({String id, int top});
typedef SavedPane = ({
  String chat,
  int column,
  int weight,
  bool selected,
  PaneAnchor? anchor,
});

class PaneLayout {
  const PaneLayout(this.focus, this.panes);
  final String focus;
  final List<SavedPane> panes;

  // A future layout must not make the chat unusable or be overwritten.
  static PaneLayout? read(Object? value) {
    if (value case {
      'focus': String focus,
      'panes': List<Object?> rows,
    } when value.length == 2 && rows.length <= 32) {
      final panes = <SavedPane>[];
      final seen = <String>{};
      var last = -1, height = 0, selectedCount = 0;
      for (final row in rows) {
        if (row case {
          'chat': String chat,
          'column': int column,
          'weight': int weight,
          'selected': bool selected,
        } when row is Map<String, Object?>) {
          if (chat.isEmpty ||
              chat.length > 255 ||
              !seen.add(chat) ||
              weight < 1 ||
              weight > 65535 ||
              (chat == focus && !selected)) {
            return null;
          }
          if (column != last) {
            if (column != last + 1 || (last >= 0 && selectedCount != 1)) {
              return null;
            }
            last = column;
            height = selectedCount = 0;
          }
          if (++height > 3) return null;
          if (selected) selectedCount++;
          PaneAnchor? anchor;
          final fields = row['anchor'];
          if (fields case {'id': String id, 'top': int top}
              when fields.length == 2 &&
                  id.isNotEmpty &&
                  id.length <= 255 &&
                  top.abs() <= 1000000) {
            anchor = (id: id, top: top);
          }
          if (row.length != (anchor == null ? 4 : 5)) return null;
          panes.add((
            chat: chat,
            column: column,
            weight: weight,
            selected: selected,
            anchor: anchor,
          ));
        } else {
          return null;
        }
      }
      if (seen.contains(focus) && selectedCount == 1) {
        return PaneLayout(focus, List.unmodifiable(panes));
      }
    }
    return null;
  }

  Map<String, Object?> toJson() => {
    'focus': focus,
    'panes': [
      for (final p in panes)
        {
          'chat': p.chat,
          'column': p.column,
          'weight': p.weight,
          'selected': p.selected,
          if (p.anchor case final a?) 'anchor': {'id': a.id, 'top': a.top},
        },
    ],
  };
}

class Snapshot {
  const Snapshot({
    required this.rev,
    this.seq,
    this.error,
    this.errorKind,
    this.storageError,
    required this.online,
    this.safeMode,
    this.updateNeeded,
    this.commandHistory,
    Map<String, Object?> extensions = const {},
    this.simulated = false,
    this.reactions,
    required this.chats,
    required this.rows,
    this.windows,
    this.extra,
    this.docs,
    this.calendar,
    this.calendarError,
    Map<String, Object?>? calendarWire,
    this.account,
    this.answer,
    this.localEndpoint,
    this.remoteEndpoint,
    this.networkId,
    this.defaultChat,
    this.networkReadOnly,
    this.networkWarning,
    this.networkNames = const {},
    this.networkMembers,
    this.devices = const [],
    this.discordChannels,
    this.routes = const {},
    this.fileUses,
    this.filePeer,
    this.fileMaxBytes,
    this.fileFreeBytes,
    this.fileOfferChats,
    this.library,
    this.folders,
    this.files,
    this.fileError,
    this.filePending,
    this.filePath,
    this.filePreview,
    this.fileStamp,
    this.fileStampBad = false,
    this.catalog,
    this.catalogError,
    this.watches = false,
    this.watchStream,
    this.watchChats,
    this.watchAvailable = false,
    this.watchCanRetry,
    this.watchRetryError,
    this.watchRetryNotice,
    this.watch,
  }) : _calendarWire = calendarWire,
       _extensions = extensions;

  static const Snapshot empty = Snapshot(
    rev: 0,
    online: false,
    chats: [],
    rows: [],
  );

  final int rev;
  final int? seq;
  final String? error;

  /// Why a command about a note failed, when the core can say:
  /// `unknown_document`, `base`, `permission`, `size`, `edit_token` or
  /// `offset`.  Other values
  /// are kept.
  final String? errorKind;
  final String? storageError;
  final bool online;

  /// Null or absence means normal operation. Treat unfamiliar restrictions
  /// at least as conservatively as `text_only`.
  final String? safeMode;
  bool get textOnly => safeMode != null;

  /// `local`, `remote`, or unknown. This is not itself a mode signal.
  final String? updateNeeded;

  /// A pending record is not a chat row or a restriction on this route.
  bool get safePending => switch (_extensions['safe_pending']) {
    int count => count > 0,
    _ => false,
  };

  bool get safePendingError => _extensions['safe_pending_error'] == true;

  /// Null for a core that announces no messages.
  Alerts? get alerts => alertsFrom(_extensions['alerts']);

  // Never retain the enclosing wire object: account answers, paths and
  // private folder pages have shorter lifetimes than the snapshot.
  final Map<String, Object?> _extensions;
  // Keep network_names and discord_channels in the extensions so unknown
  // hints and per-source fields survive a snapshot copy.
  static const _networkFields = {
    'routes',
    'default_chat',
    'network_read_only',
    'network_warning',
  };
  static const _fields = {
    'command_history',
    // Only the setup reader may retain these, even after a late reply.
    'setup',
    'invite_created',
    'rev',
    'seq',
    'error',
    'error_kind',
    'storage_error',
    'online',
    'safe_mode',
    'update_needed',
    'simulated',
    'reactions',
    'chats',
    'rows',
    'windows',
    'extra',
    'docs',
    'calendar',
    'calendar_error',
    'account',
    'local_endpoint',
    'remote_endpoint',
    'network_id',
    'file_peer',
    'file_max_bytes',
    'file_free_bytes',
    'file_offer_chats',
    'library',
    'folders',
    'files',
    'file_error',
    'file_pending',
    'file_path',
    'file_preview',
    'file_stamp',
    'catalog',
    'catalog_error',
    'watch_stream',
    'watch_chats',
    'watch_available',
    'watch_can_retry',
    'watch_retry_error',
    'watch_retry_notice',
    'watch',
  };

  /// Whether this core accepts simulated network events (`incoming`,
  /// `receipt`, `timeout` and so on) and a settable `online`.
  final bool simulated;

  /// Whether a peer accepts `react`. Older peers and simulators omit it.
  final bool? reactions;

  /// Oldest first. Only an initial network view can grant persistence;
  /// an empty history is distinct from a driver without that capability.
  final List<RecalledCommand>? commandHistory;

  /// Only an explicit network grant enables composing signed replies.
  bool get replies => networkId != null && _extensions['replies'] == true;

  /// The author can edit and delete a sent message.
  bool get changesPosts =>
      networkId != null && _extensions['changes_posts'] == true;

  /// The answer to an action is certain: saved or not. Asking again with
  /// the same ID and another text is refused if the first was saved, and
  /// [alreadySent] then names its message, or is empty if that is gone.
  bool get answersActions =>
      networkId != null && _extensions['answers_actions'] == true;
  String? get alreadySent => switch (_extensions['already_sent']) {
    final String item => item,
    _ => null,
  };

  /// Place and camera data could not be removed, so [Command.addFile] took
  /// nothing. The person sends the original or leaves it out.
  bool get placeDataStays => _extensions['place_data_stays'] == true;

  /// The [FileUse.part] of the file that [Command.addFile] or
  /// [Command.addPicture] has put into the message field.
  int? get waitingFile => switch (_extensions['waiting_file']) {
    final int number => number,
    _ => null,
  };

  /// Devices and recovery are managed by the service of the old network.
  bool get accountSetup =>
      networkId != null && _extensions['account_setup'] != false;

  /// False also covers a readable directory with a paused local writer.
  bool get nativeChannels =>
      networkId != null && _extensions['native_channels'] == true;

  /// The person's choice for channels without one of their own. Null while
  /// the settings are prepared.
  AlertLevel? get channelAlert => alertLevelFrom(_extensions['channel_alert']);

  /// Whether the core keeps [Chat.alert] and [Chat.dimmed]. Else nothing is
  /// announced, and the app has the other one in a file of its own.
  bool get keepsFlags => _extensions['chat_flags'] == true;

  /// Whether the core reads only the messages of the chats it was asked for,
  /// each once with [Command.openWindow]. Others send the rows of every chat.
  bool get opensWindows => _extensions['chat_windows'] == true;
  Map? get _bounds => _opt<Map>(_extensions, 'timeline_bounds');
  bool hasWindow(String chat) => _bounds?.containsKey(chat) ?? false;

  /// See [Command.displayed].
  int? arrivalOf(String chat) => switch (_bounds?[chat]) {
    {'arrival': final int arrival} => arrival,
    _ => null,
  };

  /// Whether this device may make and archive channels. A core that says
  /// nothing about it can only make them.
  bool get createsChannels =>
      nativeChannels && _extensions['manages_channels'] != false;
  bool get changesChannels =>
      nativeChannels && _extensions['manages_channels'] == true;
  bool get renamesChannels =>
      nativeChannels && _extensions['renames_channels'] == true;

  bool get directMessages =>
      networkId != null && _extensions['direct_messages'] == true;

  /// Whether a private chat must be made before it can be opened, with
  /// [Command.startPrivateChat]. It then has an ID of its own.
  bool get startsPrivateChats => _extensions['private_chats'] == true;
  bool get messagesPeople => directMessages || startsPrivateChats;

  bool get directFiles =>
      directMessages &&
      _extensions['direct_files'] == true &&
      !checkingBlocks &&
      !textOnly &&
      networkReadOnly == null;

  String? get blockReview => _opt<String>(_extensions, 'block_review');
  bool get checkingBlocks => _extensions['direct_state'] == 'checking_blocks';
  bool get partialRecovery => _extensions['block_recovery'] == 'partial';
  bool get baselineBlocks => _extensions['block_coverage'] == 'baseline';
  bool get homeRecovered =>
      networkId != null &&
      !baselineBlocks &&
      _extensions['home_recovered'] == true;
  String? get homeNoticeDatabase => homeRecovered && !recoveryHold
      ? _opt<String>(_extensions, 'draft_database')
      : null;
  String? get layoutDatabase {
    final id = _extensions['draft_database'];
    if (networkId == null ||
        recoveryHold ||
        id is! String ||
        !isEndpointId(id) ||
        !_extensions.containsKey('pane_layout')) {
      return null;
    }
    if (_extensions['pane_layout'] != null &&
        PaneLayout.read(_extensions['pane_layout']) == null) {
      return null;
    }
    return id;
  }

  PaneLayout? get paneLayout => layoutDatabase == null
      ? null
      : PaneLayout.read(_extensions['pane_layout']);
  String? get blockSync => _opt<String>(_extensions, 'block_sync');

  // A route to a sibling says nothing about its ability to supply a
  // baseline. Missing and future statuses must not enable recovery.
  Map<String, String?> get blockSources {
    final members = networkMembers;
    final owner = members?[localEndpoint];
    if (!checkingBlocks || members == null || owner == null) return const {};
    final sources = _opt<Map<String, Object?>>(_extensions, 'block_sources');
    return {
      for (final e in members.entries)
        if (e.key != localEndpoint && e.value == owner)
          e.key: sources == null ? null : _opt<String>(sources, e.key),
    };
  }

  bool get canContinueBlocks =>
      checkingBlocks &&
      networkMembers?[localEndpoint] != null &&
      blockSources.values.every(
        (status) =>
            const {'unavailable', 'unsupported', 'incomplete'}.contains(status),
      );

  String? blockWait(String endpoint) {
    final waits = _opt<Map<String, Object?>>(_extensions, 'block_waits');
    return waits == null ? null : _opt<String>(waits, endpoint);
  }

  bool pendingBlock(String account) =>
      _opt<List<Object?>>(_extensions, 'pending_blocks')?.contains(account) ??
      false;
  bool blockedAfterReset(String account) =>
      _opt<List<Object?>>(
        _extensions,
        'blocked_after_reset',
      )?.contains(account) ??
      false;

  Iterable<String> get verifiedBlocks => _blockIds(
    _extensions,
    'blocked_accounts',
  ).where((id) => !pendingBlock(id) && !blockedAfterReset(id));

  static List<String> _blockIds(Map<String, Object?> fields, String key) => [
    for (final id in _opt<List<Object?>>(fields, key) ?? const [])
      _as<String>(id, key),
  ];

  ({String view, List<String> unblock, List<String> keep})? get blockReturn {
    final fields = _opt<Map<String, Object?>>(_extensions, 'block_return');
    if (fields == null) return null;
    return (
      view: _need<String>(fields, 'view'),
      unblock: _blockIds(fields, 'unblock'),
      keep: _blockIds(fields, 'keep'),
    );
  }

  bool get hasCouriers => directMessages && _extensions['use_couriers'] is bool;
  bool get useCouriers => hasCouriers && _extensions['use_couriers'] == true;
  bool get couriersDisclosed => _extensions['couriers_disclosed'] == true;
  int? get courierBytes => _opt<int>(_extensions, 'courier_bytes');
  int? get courierUsed => _opt<int>(_extensions, 'courier_used');
  bool get courierWarning => _extensions['courier_warning'] == true;
  int? get sharingBytes => _opt<int>(_extensions, 'history_sharing_bytes');
  int? get sharingUsed => _opt<int>(_extensions, 'history_sharing_used');
  int get sharingUnreadable =>
      _opt<int>(_extensions, 'history_sharing_unreadable') ?? 0;
  String? get sharingReview =>
      _opt<String>(_extensions, 'history_sharing_review');
  bool get hasStorageSettings => hasCouriers || sharingBytes != null;
  bool get privateHistoryPartial =>
      _extensions['private_history_partial'] == true;
  ({String state, bool conflict, List<AlwaysOnStore> stores})? get alwaysOn {
    final data = _opt<Map<String, Object?>>(_extensions, 'always_on');
    if (data == null) return null;
    final stores = [
      for (final row in _need<List<Object?>>(data, 'stores'))
        AlwaysOnStore._(_as<Map<String, Object?>>(row)),
    ];
    if (stores.length > 64 ||
        stores.map((s) => s.device).toSet().length != stores.length) {
      throw const FormatException('Invalid always-on selections');
    }
    return (
      state: _need<String>(data, 'state'),
      conflict: _need<bool>(data, 'conflict'),
      stores: stores,
    );
  }

  VoiceLink? get voiceLink => networkId == null
      ? null
      : switch (_extensions['voice_runner']) {
          'connecting' => VoiceLink.connecting,
          'connected' => VoiceLink.connected,
          'unavailable' => VoiceLink.unavailable,
          _ => null,
        };

  bool dmBlocked(String account) => switch (_extensions['blocked_accounts']) {
    List<Object?> accounts => accounts.contains(account),
    _ => false,
  };

  void _checkBlocks() {
    const invalid = FormatException('Invalid block settings');
    final self = networkMembers?[localEndpoint];
    Set<String> ids(String field) {
      if (!_extensions.containsKey(field)) return const {};
      final list = _need<List<Object?>>(_extensions, field);
      final result = <String>{};
      for (final id in list) {
        if (id is! String ||
            !isEndpointId(id) ||
            id == self ||
            !result.add(id)) {
          throw invalid;
        }
      }
      return result;
    }

    final blocked = ids('blocked_accounts');
    final pending = ids('pending_blocks');
    final fenced = ids('blocked_after_reset');
    if (_extensions.containsKey('block_sources')) {
      final sources = _need<Map<String, Object?>>(_extensions, 'block_sources');
      if (!checkingBlocks ||
          self == null ||
          sources.entries.any(
            (e) =>
                e.key == localEndpoint ||
                networkMembers?[e.key] != self ||
                e.value is! String,
          )) {
        throw invalid;
      }
    }
    if (_extensions.containsKey('block_waits')) {
      final waits = _need<Map<String, Object?>>(_extensions, 'block_waits');
      final sources = blockSources;
      for (final MapEntry(key: endpoint, value: token) in waits.entries) {
        if (sources[endpoint] != 'checking' ||
            token is! String ||
            !isEndpointId(token)) {
          throw invalid;
        }
      }
    }
    if (!blocked.containsAll(pending) ||
        !blocked.containsAll(fenced) ||
        (blockReview != null && !isEndpointId(blockReview!)) ||
        (checkingBlocks && (directMessages || partialRecovery)) ||
        (partialRecovery && (!directMessages || blockReview == null)) ||
        (_extensions.containsKey('block_sync') && blockSync == null)) {
      throw invalid;
    }
    if (blockReturn case final offer?) {
      final fields = _need<Map<String, Object?>>(_extensions, 'block_return');
      final members = networkMembers?.values.toSet() ?? <String>{};
      final reviewed = {...offer.unblock, ...offer.keep};
      if (!partialRecovery ||
          !isEndpointId(offer.view) ||
          fields['unblock'] == null ||
          fields['keep'] == null ||
          pending.isNotEmpty ||
          reviewed.length != offer.unblock.length + offer.keep.length ||
          !members.containsAll(reviewed) ||
          !blocked.containsAll(reviewed) ||
          !fenced.containsAll(offer.unblock) ||
          offer.keep.any(fenced.contains) ||
          !offer.unblock.toSet().containsAll(fenced.intersection(members))) {
        throw invalid;
      }
    }
  }

  bool get canSetSelfName =>
      networkId != null &&
      networkReadOnly == null &&
      _extensions['can_set_self_name'] == true;

  /// Exact input, before the account root normalizes it for signing.
  String? get selfNameSet =>
      networkId == null ? null : _opt<String>(_extensions, 'self_name_set');

  /// The chat ID returned by a successful `create_channel` command.
  String? get createdChannel =>
      networkId == null ? null : _opt<String>(_extensions, 'created_channel');

  String? get createdNote =>
      networkId == null ? null : _opt<String>(_extensions, 'created_note');

  bool get notesUnavailable =>
      networkId != null && _extensions['notes_unavailable'] == true;

  bool get notesPaused =>
      notesUnavailable ||
      (networkId != null && _extensions['notes_continuing'] == true);

  bool get canCreateNote =>
      networkId != null &&
      !notesPaused &&
      _extensions['can_create_note'] == true;

  NoteBudget? get noteBudget => switch (_extensions['note_budget']) {
    {
      'documents': int documents,
      'events': int events,
      'bytes': int bytes,
      'operations': int operations,
      'full': bool full,
      'omitted': bool omitted,
    }
        when networkId != null &&
            documents >= 0 &&
            events >= 0 &&
            bytes >= 0 &&
            operations >= 0 =>
      (
        prefix: switch (_extensions['note_budget']) {
          {'continue': String digest} when _hexId.hasMatch(digest) => digest,
          _ => null,
        },
        documents: documents,
        accountDocuments: switch (_extensions['note_budget']) {
          {'account_documents': int left} when left >= 0 => left,
          _ => null,
        },
        events: events,
        bytes: bytes,
        operations: operations,
        full: full,
        omitted: omitted,
      ),
    _ => null,
  };

  /// Null for aggregate General imports. Even an empty directory signals
  /// that the network has switched to per-source windows.
  final Map<String, DiscordChannelWindow>? discordChannels;

  bool get discordPreparing =>
      networkId != null && _extensions['discord_preparing'] == true;

  /// The current page only. Absence withdraws all earlier results.
  HistorySearchPage? get historySearch => networkId == null
      ? null
      : HistorySearchPage._read(_extensions['history_search']);

  /// An absent or unreadable history view leaves the current rows readable.
  DiscordHistory? get discordHistory =>
      switch (_extensions['discord_history']) {
        {'older': String? older, 'newer': String? newer}
            when networkId != null &&
                discordChannels == null &&
                rows.any((r) => r.discord != null) =>
          (older: older, newer: newer),
        _ => null,
      };

  final List<Chat> chats;
  final List<Row> rows;

  /// By chat id, which rows [rows] holds; null in a full snapshot, which
  /// holds them all.  See "History scaling" in the contract.
  final Map<String, Window>? windows;

  /// In a windowed snapshot, the rows outside the windows that changed
  /// since the last snapshot or are [Row.unfinished]; null in a full one.
  final List<Row>? extra;

  /// The shared notes, or null from a core that has none.
  final List<Doc>? docs;

  /// An empty list advertises a calendar. Networks expose it only in
  /// General and can be read-only. Null means no calendar, with
  /// [calendarError] when the paired driver could not open its storage.
  /// An unreadable occurrence does not disable the others.
  final List<CalendarRow>? calendar;
  final String? calendarError;

  // Only the two calendar fields, never the enclosing snapshot (which
  // can also contain a private account answer). Keep wire presence, order
  // and unreadable values separate from our local diagnostic.
  final Map<String, Object?>? _calendarWire;

  bool get calendarUsable =>
      calendar != null &&
      (calendarError == null || calendarError == 'invalid_calendar');

  /// Null when no registration service is configured.  A failed
  /// registration command says why here and in [error] alike.
  final Account? account;

  /// What this snapshot alone says of [account], as the answer to a
  /// registration command.  It is the account screen's and nothing
  /// else's: see [settled].
  final AccountAnswer? answer;

  /// A pairing names its remote endpoint. A network names the network
  /// instead; the set of direct links can change without changing identity.
  final String? localEndpoint;
  final String? remoteEndpoint;
  final String? networkId;
  final Map<String, PeerRoute> routes;

  /// The files that this device keeps, fetches or is about to send in the
  /// shown chats. Null if messages of this core carry no files.
  final List<FileUse>? fileUses;
  final Map<String, NetworkName> networkNames;

  /// Distinct active accounts in the verified roster, including our own
  /// while active. Neither direct links nor historical names can supply it.
  int? get networkMemberCount => switch (_extensions['network_member_count']) {
    int count when networkId != null && count >= 0 => count,
    _ => null,
  };

  /// Active endpoint → stable account. Historical names outlive membership.
  /// Older drivers only report a count; don't infer a roster from routes.
  final Map<String, String>? networkMembers;

  /// Every device of the roster, also removed ones. Only the native core
  /// has them.
  final List<NetworkDevice> devices;

  /// An invitation's suggested starting conversation, not a selection.
  final String? defaultChat;

  /// Standing notices about this device, independent of individual links.
  /// Only a read-only reason prevents sending.
  final String? networkReadOnly;
  final String? networkWarning;

  bool get needsAccountReplacement =>
      networkId != null && _extensions['network_replace_account_key'] == true;

  bool get hasSignInNotice =>
      networkId != null && _extensions['network_sign_in'] != null;

  ({String grant, String endpoint, int issued})? get signInNotice {
    if (!hasSignInNotice) return null;
    final row = _extensions['network_sign_in'];
    if (row
        case {
          'grant': final String grant,
          'endpoint': final String endpoint,
          'issued_ms': final int issued,
        }
        when isEndpointId(grant) &&
            isEndpointId(endpoint) &&
            issued >= 0 &&
            issued <= 9007199254740991) {
      return (grant: grant, endpoint: endpoint, issued: issued);
    }
    return null;
  }

  /// Preserve the complete row in extensions. An unreadable notice must
  /// warn without disabling chat or looking like an absent alert.
  ReplacementNotice? get networkReplacement {
    final row = _extensions['network_replacement'];
    if (networkId == null || row == null) return null;
    final lost = row is Map<String, Object?> && row['live_status_lost'] == true;
    if (row case {'phase': 'unavailable'}) {
      return ReplacementUnavailable(liveStatusLost: lost);
    }
    try {
      return ReplacementAlert.fromJson(row);
    } on FormatException {
      return ReplacementUnavailable(liveStatusLost: lost);
    }
  }

  /// An upgrade pause explains a read-only network. The hint alone
  /// neither grants nor removes permission to send.
  bool get networkReceiveOnly =>
      networkReadOnly != null && _extensions['network_receive_only'] == true;

  bool get recoveryHold =>
      networkId != null && _extensions['recovery_hold'] == true;

  bool get recoverySignIn =>
      recoveryHold && _extensions['recovery_sign_in'] == true;

  bool get recoveryReady =>
      recoveryHold && !recoverySignIn && _extensions['recovery_ready'] == true;

  bool get recoveryUnreadable =>
      networkId != null && _extensions['recovery_unreadable'] == true;

  bool get recoveryMissed =>
      networkId != null && _extensions['recovery_missed'] == true;

  String? get recoveryReview {
    final token = _opt<String>(_extensions, 'recovery_review');
    final rows = _extensions['recovered_work'];
    if (rows != null &&
        (rows is! List || rows.length != recoveredWork.length)) {
      return null;
    }
    return networkId != null &&
            !recoveryHold &&
            token != null &&
            isEndpointId(token)
        ? token
        : null;
  }

  Iterable<String> get recoveredDevices sync* {
    if (networkId == null) return;
    if (_extensions['recovered_devices'] case List devices) {
      yield* devices.whereType<String>().where(isEndpointId);
    }
  }

  Iterable<RecoveredText> get recoveredWork sync* {
    if (networkId == null) return;
    if (_extensions['recovered_work'] case List rows) {
      for (final row in rows) {
        if (row
            case {
              'chat': String chat,
              'text': String text,
              'note': String? note,
            }
            when chat == generalChannel.id ||
                chat == safeChannel.id ||
                isNativeChannel(chat) ||
                isDirectChat(chat)) {
          yield (chat: chat, text: text, note: note);
        }
      }
    }
  }

  bool get networkSafeSend =>
      networkId != null &&
      !recoveryHold &&
      networkReceiveOnly &&
      _extensions['network_safe_send'] == true;

  HistoryIdentity get identity => (
    simulated: simulated,
    localEndpoint: localEndpoint,
    remoteEndpoint: remoteEndpoint,
    networkId: networkId,
  );

  /// Who files are shared with, the most bytes one may have, and the
  /// offered files; all null from a core that shares none.
  final String? filePeer;
  final int? fileMaxBytes;

  /// Space available on the local profile's volume for cached downloads.
  final int? fileFreeBytes;

  /// Public destinations in a network. Private offers use [directFiles].
  /// Paired cores and the simulator can omit this list.
  final List<String>? fileOfferChats;

  /// The private, one-file browser; absent from simulators and older peers.
  /// An unusable optional view disables browsing for this snapshot.
  final LibraryView? library;

  /// Live per-device network shares and the local, unapproved review.
  final FolderView? folders;
  final List<FileRow>? files;

  /// The code of what went wrong with a file (`doc/files.md`, "Errors
  /// and notices"); other values are kept.  When it matches [error] it
  /// says why a command failed; otherwise it is a standing notice.
  final String? fileError;

  /// The file command being carried out on disk, if one is.
  final FilePending? filePending;

  /// The private path from `open` or the ephemeral player capability
  /// from `stream`, in the answer to that command alone.
  final String? filePath;

  /// Verified image bytes in hex. Only the requesting card may consume
  /// these; omit them from settled views and serialized snapshots.
  final String? filePreview;

  /// What the core knows the file at [filePath] by, to be handed with
  /// it to whatever opens it, so that the file cannot be changed for
  /// another in between.  Opaque, and from a core that gives one.
  final String? fileStamp;

  /// Whether the answer carried a stamp that is none: null, empty, or
  /// no string.  Only an answer without the key is a core that gives no
  /// stamps; one that gives a broken one has not said what the file is,
  /// and the file is not to be opened as if it had given none.
  final bool fileStampBad;

  // Don't serialize a capability even on an unexpected reply, before
  // the store has matched it to a request and discarded it.
  bool get _streamReply =>
      watchStreaming ||
      (filePath?.startsWith('lalia-stream:') ?? false) ||
      (fileStamp?.startsWith('stream:') ?? false);

  /// The paired peer's selected page, independent of file sharing.
  final CatalogPage? catalog;
  final String? catalogError;

  // A network offer belongs to a signed event, not just a client
  // ID. Never bind a card to another author, an ID reuse or a gap.
  bool _matchesPost(FileRow f, Row row) =>
      !f.folder &&
      (isPublicChannel(row.chat) || _matchesDirectFile(f, row)) &&
      f.chat == row.chat &&
      row.gap == null &&
      row.eventId == f.id &&
      row.id == f.postId &&
      row.outgoing == f.outgoing &&
      f.sender == (row.outgoing ? localEndpoint : row.author) &&
      f.recipient == row.chat &&
      row.file?.sender == f.sender &&
      row.file?.id == f.id;

  bool _matchesDirectFile(FileRow file, Row row) {
    if (!directFiles ||
        !isDirectChat(row.chat) ||
        row.status == 'rejected' ||
        file.postRejected == true ||
        file.access != 'open' ||
        file.filename != row.text) {
      return false;
    }
    final peer = row.chat.substring(1);
    final members = networkMembers;
    final owner = members?[localEndpoint];
    // A mirror can name another device of this account. A historical
    // author may have retired, but must never resolve to a third account.
    final author = members?[file.sender] ?? networkNames[file.sender]?.account;
    return owner != null &&
        owner != peer &&
        (author == null || author == owner || author == peer) &&
        !dmBlocked(peer) &&
        members!.containsValue(peer) &&
        chats.any((c) => c.id == row.chat && c.isDm && c.encrypted == true);
  }

  /// A paired offer can precede its post. Network offers instead live
  /// only as long as the corresponding signed posts are visible.
  Iterable<FileRow> get sharedFiles {
    final cards = (files ?? const <FileRow>[]).where((f) => !f.folder);
    if (networkId == null || cards.isEmpty) return cards;
    final posts = {
      for (final r in rows.followedBy(extra ?? const []))
        if (r.file != null) r.eventId: r,
    };
    return [
      for (final f in cards)
        if (posts[f.id] case final row? when _matchesPost(f, row)) f,
    ];
  }

  /// The card of the file that [row] is the post of, if it has come.
  FileRow? fileOf(Row row) {
    final ref = row.file;
    if (ref == null) return null;
    for (final f in files ?? const <FileRow>[]) {
      if (!f.folder &&
          f.sameKey(row.chat, ref.sender, ref.id) &&
          (networkId == null || _matchesPost(f, row))) {
        return f;
      }
    }
    return null;
  }

  /// Whether this core says anything of watching together (`watch` in
  /// its snapshots, `doc/watch.md`).  An older one does not.
  final bool watches;

  /// The watch stream to the other side: `offline`, `negotiating`
  /// (waiting for the other side's first word) or `ready`; other values
  /// are kept.  Null from a core that does not say, which then says all
  /// it knows with [watchAvailable] and [watchCanRetry].
  final String? watchStream;

  /// On-demand General media reads, independent of the room control link.
  bool get watchStreaming =>
      networkId != null && _extensions['watch_streaming'] == true;

  /// The chats the pair may watch in, in the directory's order; null
  /// from a core that does not say, and then any chat may be tried.
  final List<String>? watchChats;

  /// Whether a room can be hosted or joined now: the watch stream to
  /// the other side is ready.
  final bool watchAvailable;

  /// Whether `retry` would be taken, from a core that says; one that
  /// does not is asked only where a room's own `controls` list it.
  final bool? watchCanRetry;

  /// Why this connection cannot retry watch independently (`unsupported`).
  /// Absent on older cores. Other codes are kept.
  final String? watchRetryError;

  /// Only on the snapshot reporting the probe failure, after the
  /// `retry` command was answered. Older drivers omit it.
  final String? watchRetryNotice;

  /// Only an explicitly marked, unsolicited error belongs to the probe.
  /// A standing [watchRetryError] can accompany any other failure.
  String? get watchProbeFailure =>
      seq == null &&
          watchRetryNotice == errorKind &&
          error == errorKind &&
          error != fileError
      ? watchRetryNotice
      : null;

  /// The room, the stub of a dismissed one, a failed view, or null.
  final WatchRoom? watch;

  /// Except for the optional [library], [folders] and [networkNames] views,
  /// every promised field must be there and of its type. Those that may
  /// be null (`seq`,
  /// `error`, and a row's `reply`, `ts` and `reason`) may also be absent,
  /// which means null, and so may `simulated`, which then is false, and
  /// `docs`, `account` and everything about files, which then are null.
  /// `windows` may be absent too, which
  /// makes the snapshot a full one; with it, `extra` and every row's
  /// `index` are promised as well.
  factory Snapshot.fromJson(Map<String, Object?> j) {
    final windows = _opt<Map<String, Object?>>(j, 'windows');
    final account = _opt<Map<String, Object?>>(j, 'account');
    final catalog = CatalogPage.decode(j['catalog']);
    final network = _opt<String>(j, 'network_id');
    final (calendar, calendarError) = decodeCalendar(
      j,
      networkChat: network == null ? null : generalChannel.id,
    );
    List<Row> rows(String key) => [
      for (final r in _need<List<Object?>>(j, key))
        if (r case {'origin': Object()} when network == null)
          throw const FormatException('Import outside a network')
        else
          Row.fromJson(_as<Map<String, Object?>>(r), indexed: windows != null),
    ];
    final snapshot = Snapshot(
      rev: _need<int>(j, 'rev'),
      seq: _opt<int>(j, 'seq'),
      error: _opt<String>(j, 'error'),
      errorKind: _opt<String>(j, 'error_kind'),
      storageError: _opt<String>(j, 'storage_error'),
      online: _need<bool>(j, 'online'),
      safeMode: _opt<String>(j, 'safe_mode'),
      updateNeeded: _opt<String>(j, 'update_needed'),
      commandHistory: j.containsKey('command_history')
          ? List<RecalledCommand>.unmodifiable([
              for (final item in _need<List<Object?>>(j, 'command_history'))
                if (item case [String text, String? target])
                  (text: text, target: target)
                else
                  throw const FormatException('Invalid command history'),
            ])
          : null,
      extensions: {
        for (final entry in j.entries)
          if (!_fields.contains(entry.key) &&
              (network == null || !_networkFields.contains(entry.key)))
            entry.key: entry.value,
      },
      simulated: _opt<bool>(j, 'simulated') ?? false,
      reactions: j.containsKey('reactions')
          ? _need<bool>(j, 'reactions')
          : null,
      localEndpoint: network == null
          ? _opt<String>(j, 'local_endpoint')
          : _networkKey(_need<String>(j, 'local_endpoint')),
      remoteEndpoint: _opt<String>(j, 'remote_endpoint'),
      networkId: network == null ? null : _networkKey(network),
      defaultChat: network == null ? null : _opt<String>(j, 'default_chat'),
      networkReadOnly: network == null
          ? null
          : _opt<String>(j, 'network_read_only'),
      networkWarning: network == null
          ? null
          : _opt<String>(j, 'network_warning'),
      networkNames: network == null
          ? const {}
          : NetworkName._decode(j['network_names']),
      networkMembers: network == null || !j.containsKey('network_members')
          ? null
          : Map.unmodifiable({
              for (final e in _need<Map<String, Object?>>(
                j,
                'network_members',
              ).entries)
                _networkKey(e.key): _networkKey(_as<String>(e.value)),
            }),
      discordChannels: network == null || !j.containsKey('discord_channels')
          ? null
          : Map.unmodifiable({
              for (final entry in _need<Map<String, Object?>>(
                j,
                'discord_channels',
              ).entries)
                entry.key: _discordWindow(entry.key, entry.value),
            }),
      routes: network == null
          ? const {}
          : _need<Map<String, Object?>>(j, 'routes').map(
              (id, value) => MapEntry(
                _networkKey(id),
                PeerRoute.fromJson(_as<Map<String, Object?>>(value)),
              ),
            ),
      filePeer: _opt<String>(j, 'file_peer'),
      fileMaxBytes: _opt<int>(j, 'file_max_bytes'),
      fileFreeBytes: _opt<int>(j, 'file_free_bytes'),
      fileOfferChats: _opt<List<Object?>>(
        j,
        'file_offer_chats',
      )?.map(_as<String>).toList(),
      library: LibraryView.decode(j['library']),
      folders: network == null ? null : FolderView.decode(j['folders']),
      files: _opt<List<Object?>>(
        j,
        'files',
      )?.map((f) => FileRow.fromJson(_as<Map<String, Object?>>(f))).toList(),
      fileError: _opt<String>(j, 'file_error'),
      catalog: catalog,
      catalogError: switch (j['catalog_error']) {
        final String code => code,
        null when catalog != null || j['catalog'] == null => null,
        _ => 'invalid_snapshot',
      },
      filePending: switch (_opt<Map<String, Object?>>(j, 'file_pending')) {
        final pending? => FilePending.fromJson(pending),
        null => null,
      },
      filePath: _opt<String>(j, 'file_path'),
      filePreview: switch (j['file_preview']) {
        final String data when data.length <= 4 * 1024 * 1024 => data,
        _ => null,
      },
      fileStamp: switch (j['file_stamp']) {
        final String stamp when stamp.isNotEmpty => stamp,
        _ => null,
      },
      fileStampBad: switch (j['file_stamp']) {
        final String stamp => stamp.isEmpty,
        _ => j.containsKey('file_stamp'),
      },
      chats: [
        for (final c in _need<List<Object?>>(j, 'chats'))
          Chat.fromJson(_as<Map<String, Object?>>(c)),
      ],
      rows: rows('rows'),
      windows: windows?.map(
        (chat, w) =>
            MapEntry(chat, Window.fromJson(_as<Map<String, Object?>>(w))),
      ),
      extra: windows == null && j['extra'] == null ? null : rows('extra'),
      docs: _opt<List<Object?>>(
        j,
        'docs',
      )?.map((d) => Doc.fromJson(_as<Map<String, Object?>>(d))).toList(),
      calendar: calendar,
      calendarError: calendarError,
      calendarWire:
          calendarError != null ||
              j.containsKey('calendar_error') ||
              calendar == null && j.containsKey('calendar')
          ? {
              if (j.containsKey('calendar')) 'calendar': j['calendar'],
              if (j.containsKey('calendar_error'))
                'calendar_error': j['calendar_error'],
            }
          : null,
      account: account == null ? null : Account.fromJson(account),
      answer: account == null ? null : AccountAnswer.fromJson(account),
      watches: j.containsKey('watch') || j.containsKey('watch_available'),
      watchStream: _opt<String>(j, 'watch_stream'),
      watchChats: _opt<List<Object?>>(
        j,
        'watch_chats',
      )?.map(_as<String>).toList(),
      watchAvailable: _opt<bool>(j, 'watch_available') ?? false,
      watchCanRetry: _opt<bool>(j, 'watch_can_retry'),
      watchRetryError: _opt<String>(j, 'watch_retry_error'),
      watchRetryNotice: _opt<String>(j, 'watch_retry_notice'),
      watch: switch (_opt<Map<String, Object?>>(j, 'watch')) {
        final watch? => WatchRoom.fromJson(watch),
        null => null,
      },
    );
    if (network != null) snapshot._checkNetwork();
    return snapshot;
  }

  void _checkNetwork() {
    if (networkMembers case final members?) {
      for (final e in members.entries) {
        final owner = networkNames[e.key]?.account;
        if (owner != null && owner != e.value) {
          throw const FormatException('Inconsistent network membership');
        }
      }
      if (networkMemberCount != null &&
          networkMemberCount != members.values.toSet().length) {
        throw const FormatException('Inconsistent network member count');
      }
    }
    if (remoteEndpoint != null || simulated) {
      throw const FormatException('Ambiguous network identity');
    }
    if (_extensions.containsKey('can_set_self_name') &&
        _extensions['can_set_self_name'] is! bool) {
      throw const FormatException('Invalid name permission');
    }
    if (selfNameSet case final name?
        when !canSetSelfName ||
            error != null ||
            seq == null ||
            !validAccountName(name)) {
      throw const FormatException('Invalid name change receipt');
    }
    final channels = discordChannels;
    if (_extensions.containsKey('direct_messages') &&
        _extensions['direct_messages'] is! bool) {
      throw const FormatException('Invalid direct message permission');
    }
    _checkBlocks();
    for (final field in [
      'direct_files',
      'use_couriers',
      'couriers_disclosed',
      'courier_warning',
      'private_history_partial',
    ]) {
      if (_extensions.containsKey(field) && _extensions[field] is! bool) {
        throw FormatException('Invalid $field');
      }
    }
    if ((courierBytes ?? 0) < 0 || (courierUsed ?? 0) < 0) {
      throw const FormatException('Invalid courier storage');
    }
    final limit = sharingBytes;
    final used = sharingUsed;
    final review = sharingReview;
    if ((limit ?? 0) < 0 ||
        (used ?? 0) < 0 ||
        alwaysOn != null && limit == null ||
        sharingUnreadable < 0 ||
        used != null && limit == null ||
        review != null &&
            (limit == null ||
                used == null ||
                used <= limit ||
                !isEndpointId(review))) {
      throw const FormatException('Invalid history sharing settings');
    }
    if (_extensions.containsKey('native_channels') &&
        _extensions['native_channels'] is! bool) {
      throw const FormatException('Invalid channel permission');
    }
    final chatIds = <String>{};
    for (final chat in chats) {
      if (!chatIds.add(chat.id)) {
        throw const FormatException('Duplicate network chat');
      }
      if ((chat.isDm || isDirectChat(chat.id)) &&
          (!chat.isDm ||
              !isDirectChat(chat.id) ||
              chat.encrypted != true ||
              chat.id == '@${networkMembers?[localEndpoint]}')) {
        throw const FormatException('Invalid network direct chat');
      }
      if (chat.id.startsWith(_nativePrefix) &&
          (_extensions['native_channels'] is! bool ||
              !isNativeChannel(chat.id) ||
              chat.kind != 'channel' ||
              chat.encrypted != true ||
              !_nativeTitle(chat))) {
        throw const FormatException('Invalid native channel');
      }
      if (chat.id.startsWith('#discord-') &&
          (channels?[chat.id] == null ||
              chat.kind != 'channel' ||
              chat.encrypted != true)) {
        throw const FormatException('Invalid Discord chat');
      }
    }
    if (createdChannel case final id?
        when !nativeChannels ||
            error != null ||
            !isNativeChannel(id) ||
            !chatIds.contains(id)) {
      throw const FormatException('Invalid created channel');
    }
    if (channels != null &&
        (!chatIds.containsAll(channels.keys) ||
            channels.values.where((w) => w.loaded).length >
                _maxDiscordChannels)) {
      throw const FormatException('Invalid Discord channel directory');
    }
    // Event IDs anchor the log even when a gap replaces a message.
    // Neither they nor row IDs may refer to two positions in one view.
    final ids = <(String, String)>{};
    final events = <String>{};
    final imports = <String, int>{};
    for (final row in rows.followedBy(extra ?? const [])) {
      final event = row.eventId;
      if (!ids.add((row.chat, row.id)) || event != null && !events.add(event)) {
        throw const FormatException('Duplicate network row or event');
      }
      final native = row.chat.startsWith(_nativePrefix);
      if (row._directGap != null &&
          (!isDirectChat(row.chat) || row.gap != null || event == null)) {
        throw const FormatException('Misplaced direct message gap');
      }
      if (native && !chatIds.contains(row.chat)) {
        throw const FormatException('Unlisted native channel');
      }
      if (row.file case final ref? when native || isDirectChat(row.chat)) {
        if (!isEndpointId(ref.id) ||
            ref.id != event ||
            !isEndpointId(ref.sender) ||
            ref.sender != (row.outgoing ? localEndpoint : row.author)) {
          throw const FormatException('Mismatched network file');
        }
      }
      if (native && row._otherRichContent ||
          (row.chat == safeChannel.id || row.gap != null) &&
              row.hasRichContent) {
        throw const FormatException('Unexpected rich content in network row');
      }
      if (row.discord case final discord?) {
        discord._check(row, scoped: channels != null);
        if (channels != null) {
          final window = channels[row.chat];
          final count = imports[row.chat] = (imports[row.chat] ?? 0) + 1;
          if (window == null ||
              !window.loaded ||
              count > window.count ||
              count > 100) {
            throw const FormatException('Discord row outside loaded window');
          }
        }
        // A legacy ID must also reserve its scoped spelling.
        final scoped = discord.scopedId;
        if (row.id != scoped && !ids.add((row.chat, scoped))) {
          throw const FormatException('Duplicate Discord import');
        }
      } else if (row.id.startsWith('discord:') ||
          row.chat.startsWith('#discord-')) {
        throw const FormatException('Missing Discord origin');
      } else if (row.gap == null) {
        if (!row.outgoing && !isEndpointId(row.author)) {
          throw const FormatException('Invalid network author');
        }
      } else if (row.author.isNotEmpty ||
          row.text.isNotEmpty ||
          row.confirmed ||
          row.unfinished) {
        throw const FormatException('Invalid network gap');
      }
    }
  }

  /// Keep neither the account's private page nor a network reply's
  /// private cache location in the window's last snapshot.
  Snapshot get settled =>
      answer == null &&
          filePreview == null &&
          (filePath == null && fileStamp == null ||
              networkId == null && !_streamReply)
      ? this
      : _without(answered: true);

  /// This snapshot as one that answers no command and reports no
  /// failure: what the answer to a registration command is to the chat,
  /// whose errors are the account's alone.
  Snapshot get unprompted => _without(answered: false);

  Snapshot get forgetFolder => library?.page == null && library?.review == null
      ? this
      : _without(answered: true, clear: true);

  Snapshot get withoutCommandHistory => commandHistory == null
      ? this
      : _without(answered: true, dropHistory: true);

  Snapshot _without({
    required bool answered,
    bool clear = false,
    bool dropHistory = false,
  }) => Snapshot(
    rev: rev,
    seq: answered ? seq : null,
    error: answered ? error : null,
    errorKind: answered ? errorKind : null,
    storageError: storageError,
    online: online,
    safeMode: safeMode,
    updateNeeded: updateNeeded,
    commandHistory: dropHistory ? null : commandHistory,
    extensions:
        !answered &&
            (createdChannel != null ||
                createdNote != null ||
                selfNameSet != null)
        ? (Map.of(_extensions)
            ..remove('created_channel')
            ..remove('created_note')
            ..remove('self_name_set'))
        : _extensions,
    simulated: simulated,
    reactions: reactions,
    chats: chats,
    rows: rows,
    windows: windows,
    extra: extra,
    docs: docs,
    calendar: calendar,
    calendarError: calendarError,
    calendarWire: _calendarWire,
    account: account,
    localEndpoint: localEndpoint,
    remoteEndpoint: remoteEndpoint,
    networkId: networkId,
    defaultChat: defaultChat,
    networkReadOnly: networkReadOnly,
    networkWarning: networkWarning,
    networkNames: networkNames,
    networkMembers: networkMembers,
    devices: devices,
    discordChannels: discordChannels,
    routes: routes,
    fileUses: fileUses,
    filePeer: filePeer,
    fileMaxBytes: fileMaxBytes,
    fileFreeBytes: fileFreeBytes,
    fileOfferChats: fileOfferChats,
    library: clear ? library?.cleared : library,
    folders: folders,
    files: files,
    catalog: catalog,
    catalogError: catalogError,
    // A notice stands whoever asked; a refusal went with its command.
    fileError: answered || error != fileError ? fileError : null,
    filePending: filePending,
    filePath: answered && networkId == null && !_streamReply ? filePath : null,
    fileStamp: answered && networkId == null && !_streamReply
        ? fileStamp
        : null,
    fileStampBad: answered && fileStampBad,
    watches: watches,
    watchStream: watchStream,
    watchChats: watchChats,
    watchAvailable: watchAvailable,
    watchCanRetry: watchCanRetry,
    watchRetryError: watchRetryError,
    watchRetryNotice: answered ? watchRetryNotice : null,
    watch: watch,
  );

  /// Decodes one protocol line.  Throws [FormatException] on anything
  /// that is not a complete snapshot.
  factory Snapshot.decode(String line) =>
      Snapshot.fromJson(_as<Map<String, Object?>>(jsonDecode(line)));

  Map<String, Object?> toJson() => {
    ..._extensions,
    if (commandHistory case final history?)
      'command_history': [
        for (final entry in history) [entry.text, entry.target],
      ],
    'rev': rev,
    'seq': seq,
    'error': error,
    'error_kind': ?errorKind,
    'storage_error': ?storageError,
    'online': online,
    'safe_mode': ?safeMode,
    'update_needed': ?updateNeeded,
    'simulated': simulated,
    'reactions': ?reactions,
    'chats': [for (final c in chats) c.toJson()],
    'rows': [for (final r in rows) r.toJson()],
    'windows': ?windows?.map((chat, w) => MapEntry(chat, w.toJson())),
    'extra': ?extra?.map((r) => r.toJson()).toList(),
    'docs': ?docs?.map((d) => d.toJson()).toList(),
    if (_calendarWire case final wire?) ...{
      if (wire.containsKey('calendar')) 'calendar': wire['calendar'],
      if (wire.containsKey('calendar_error'))
        'calendar_error': wire['calendar_error'],
    } else ...{
      if (calendar != null || calendarError != null)
        'calendar': calendar?.map((r) => r.toJson()).toList(),
      'calendar_error': ?calendarError,
    },
    if (account case final account?)
      'account': {...account.toJson(), ...?answer?.toJson()},
    'local_endpoint': ?localEndpoint,
    'remote_endpoint': ?remoteEndpoint,
    'network_id': ?networkId,
    'default_chat': ?defaultChat,
    'network_read_only': ?networkReadOnly,
    'network_warning': ?networkWarning,
    'network_members': ?networkMembers,
    if (discordChannels case final channels?
        when !_extensions.containsKey('discord_channels'))
      'discord_channels': {
        for (final MapEntry(:key, :value) in channels.entries)
          key: {
            'count': value.count,
            'older': value.older,
            'newer': value.newer,
            'loaded': value.loaded,
          },
      },
    if (networkId != null &&
        networkNames.isNotEmpty &&
        !_extensions.containsKey('network_names'))
      'network_names': networkNames.map(
        (id, name) => MapEntry(id, name.toJson()),
      ),
    if (networkId != null)
      'routes': routes.map((id, route) => MapEntry(id, route.toJson())),
    'file_peer': ?filePeer,
    'file_max_bytes': ?fileMaxBytes,
    'file_free_bytes': ?fileFreeBytes,
    'file_offer_chats': ?fileOfferChats,
    'library': ?library?.toJson(),
    'folders': ?folders?.toJson(),
    'files': ?files?.map((f) => f.toJson()).toList(),
    if (catalog != null || catalogError != null) 'catalog': catalog?.toJson(),
    'catalog_error': ?catalogError,
    'file_error': ?fileError,
    'file_pending': ?filePending?.toJson(),
    if (!_streamReply) ...{
      'file_path': ?filePath,
      // A broken stamp stays one, though not the same one.
      if (fileStampBad) 'file_stamp': null else 'file_stamp': ?fileStamp,
    },
    'watch_stream': ?watchStream,
    'watch_chats': ?watchChats,
    'watch_retry_error': ?watchRetryError,
    'watch_retry_notice': ?watchRetryNotice,
    if (watches) ...{
      'watch_available': watchAvailable,
      'watch_can_retry': ?watchCanRetry,
      'watch': watch?.toJson(),
    },
  };
}

/// A command for the core.  [seq] is filled in by the sender.
class Command {
  const Command(this.op, [this.args = const {}]);

  /// Asks for a full snapshot, and for full ones from then on.
  const Command.snapshot() : this('snapshot');

  /// Asks for the latest [limit] rows of every chat, in this answer and
  /// in every one after it.
  Command.subscribe({required int limit}) : this('snapshot', {'limit': limit});

  /// The chats on screen in a focused window. The core announces nothing
  /// that arrives in them.
  Command.looking(List<String> chats) : this('looking', {'chats': chats});

  /// Asks for the latest rows of [chat] in this answer and in every one
  /// after it.
  Command.openWindow(String chat) : this('snapshot', {'chat': chat});

  /// Asks once for up to [limit] rows of [chat] before the row [before],
  /// leaving the subscription as it is.
  Command.page({
    required String chat,
    required int limit,
    required String before,
  }) : this('snapshot', {'chat': chat, 'limit': limit, 'before': before});

  /// Asks once for up to [limit] rows of [chat] ending with the row
  /// [through], as for the post of a file's card.
  Command.pageThrough({
    required String chat,
    required int limit,
    required String through,
  }) : this('snapshot', {'chat': chat, 'limit': limit, 'through': through});

  /// Asks once for up to [limit] rows of [chat] after the row [after].
  Command.pageAfter({
    required String chat,
    required int limit,
    required String after,
  }) : this('snapshot', {'chat': chat, 'limit': limit, 'after': after});

  Command.submit({
    required String chat,
    required String id,
    required String text,
    String? reply,
    int? ts,
    List<NamedFile> files = const [],
  }) : this('submit', {
         'chat': chat,
         'id': id,
         'text': text,
         'reply': reply,
         'ts': ts,
         if (files.isNotEmpty) 'files': files,
       });

  /// Take a copy of the file at [path] for the next message in [chat].
  /// [original] keeps the place and camera data of a picture.
  Command.addFile(String chat, String path, {bool original = false})
    : this('add_file', {'chat': chat, 'path': path, 'original': original});

  /// The waiting picture [number] shall be the one with its place and camera
  /// data, or the one without.
  Command.useOriginal(int number, {required bool original})
    : this('use_original', {'number': number, 'original': original});

  /// What is no file, from the clipboard or another window.
  Command.addPicture(String chat, String name, Uint8List bytes)
    : this('add_picture', {'chat': chat, 'name': name, 'bytes': bytes});
  Command.removeFile(int number) : this('remove_file', {'number': number});

  /// Fetch a file of the message [item] and save it for the person, in
  /// [folder] if the usual one cannot be used.
  Command.saveFile(String chat, String item, int part, {String? folder})
    : this('save_file', {
        'chat': chat,
        'item': item,
        'part': part,
        'folder': ?folder,
      });

  /// Fetch it to be shown. Nothing is saved for the person.
  Command.showFile(String chat, String item, int part)
    : this('show_file', {'chat': chat, 'item': item, 'part': part});
  Command.cancelFile(String chat, String item, int part)
    : this('cancel_file', {'chat': chat, 'item': item, 'part': part});

  Command.online(bool value) : this('online', {'value': value});

  /// The person saw the chat down to this message. [arrival] is what the core
  /// gave with these rows: what came later was not on screen, wherever it
  /// stands. Only a core that opens no windows has none.
  Command.displayed(String chat, String eventId, {required int? arrival})
    : this('displayed', {
        'chat': chat,
        'event_id': eventId,
        'arrival': ?arrival,
      });

  /// See [Chat.dimmed].
  Command.setDim(String chat, {required bool on})
    : this('set_dim', {'chat': chat, 'on': on});

  /// See [Chat.ownAlert]. Without a [chat] it is [Snapshot.channelAlert].
  /// Without a [level] the choice is taken back.
  Command.setAlert(String? chat, AlertLevel? level)
    : this('set_alert', {'chat': ?chat, 'level': ?level?.name});

  /// Two people have one private chat. Asking again gives the same one.
  Command.startPrivateChat(String account)
    : this('create_dm', {
        'members': [account],
      });

  /// [id] identifies this request; [name] is the bare label without `#`.
  factory Command.createChannel(String id, String name) =>
      Command('create_channel', {'id': id, 'name': name});

  Command.renameChannel(String chat, {required String from, required String to})
    : this('rename_channel', {'chat': chat, 'from': from, 'to': to});

  Command.archiveChannel(String chat, {required bool archived})
    : this('archive_channel', {'chat': chat, 'archived': archived});

  /// Ends the wait of command [seq], one of the three above. The network may
  /// have made the change already.
  Command.stopChannel(int seq) : this('stop_channel', {'seq': seq});

  Command.createNote(String title, String token)
    : this('create_note', {
        'chat': generalChannel.id,
        'title': title,
        'edit_token': token,
      });

  Command.continueNotes(String prefix)
    : this('continue_notes', {'chat': generalChannel.id, 'prefix': prefix});

  Command.setSelfName(String name) : this('set_self_name', {'name': name});

  Command.recognizeSignIn(String grant)
    : this('recognize_sign_in', {'grant': grant});

  Command.dismissHomeNotice(String database)
    : this('dismiss_home_notice', {'database': database});

  Command.discardRecovered(String review)
    : this('discard_recovered', {'review': review});

  Command.setDmBlock(String account, {required bool blocked, String? review})
    : this('set_dm_block', {
        'account': account,
        'blocked': blocked,
        'review': ?review,
      });

  Command.continueDmRecovery(String review)
    : this('continue_dm_recovery', {'review': review});

  Command.stopBlockWait(String endpoint, String wait)
    : this('stop_block_wait', {'endpoint': endpoint, 'wait': wait});

  Command.applyDmBaseline(String review, String view)
    : this('apply_dm_baseline', {'review': review, 'view': view});

  Command.useCouriers(bool enabled)
    : this('use_couriers', {'enabled': enabled, 'disclosed': true});

  Command.courierStorage(int bytes) : this('set_courier', {'bytes': bytes});

  Command.historySharing(int bytes)
    : this('set_history_sharing', {'bytes': bytes});

  Command.freeHistoryCopies(String review)
    : this('free_history_copies', {'review': review});

  Command.discardDamagedCouriers() : this('discard_damaged_couriers', {});

  Command.rememberCommand(RecalledCommand entry)
    : this('remember_command', {'text': entry.text, 'target': entry.target});

  factory Command.historySearch(String chat, String literal) {
    if (!isPublicChannel(chat) && discordSource(chat) == null) {
      throw const FormatException('Invalid history search chat');
    }
    if (literal.isEmpty ||
        wellFormed(literal) != literal ||
        utf8.encode(literal).length > 256) {
      throw const FormatException('Invalid history search literal');
    }
    return Command('history-search', {'chat': chat, 'literal': literal});
  }

  /// Opt in to source-specific windows, loading only the visible chats.
  factory Command.discordChannels(List<String> visible) {
    RangeError.checkValueInInterval(
      visible.length,
      0,
      _maxDiscordChannels,
      'visible.length',
    );
    for (final chat in visible) {
      _discordSource(chat);
    }
    return Command('snapshot', {
      'discord_channels': List<String>.unmodifiable(visible),
    });
  }

  Command.discordHistory(
    DiscordDirection direction,
    String? cursor, {
    String chat = '#general',
  }) : this('discord-history', {
         'chat': chat,
         'direction': direction.name,
         'cursor': ?cursor,
       });

  Command.preview(String chat, String id, LinkPreview preview)
    : this('preview', {'chat': chat, 'id': id, ...preview.toJson()});

  Command.retry({required String chat, required String id})
    : this('retry', {'chat': chat, 'id': id});

  Command.react({
    required String chat,
    required String msg,
    required String emoji,
    required bool want,
    required String opid,
  }) : this('react', {
         'chat': chat,
         'msg': msg,
         'emoji': emoji,
         'want': want,
         'opid': opid,
       });

  /// Replaces the text of our own message. The same [opid] is one change.
  Command.editPost({
    required String chat,
    required String msg,
    required String text,
    required String opid,
  }) : this('edit_post', {
         'chat': chat,
         'msg': msg,
         'text': text,
         'opid': opid,
       });

  Command.withdrawPost({
    required String chat,
    required String msg,
    required String opid,
  }) : this('withdraw_post', {'chat': chat, 'msg': msg, 'opid': opid});

  /// Replaces a note's text as it stood at revision [base].  With an
  /// [editToken], 1 to 128 ASCII letters, digits, `_` or `-` and new
  /// for each edit, [Doc.lastEdit] says once it has gone in.
  Command.edit({
    required String chat,
    required String id,
    required int base,
    required String text,
    String? editToken,
  }) : this('edit', {
         'chat': chat,
         'id': id,
         'base': base,
         'text': text,
         'edit_token': ?editToken,
       });

  /// Shares where the local editor is in a note's text as it stood at
  /// revision [base]: both offsets, or neither to say nowhere.
  Command.docSelection({
    required String chat,
    required String id,
    required int base,
    required int? anchor,
    required int? head,
  }) : this('doc_selection', {
         'chat': chat,
         'id': id,
         'base': base,
         'anchor': anchor,
         'head': head,
       });

  Command.calendar(CalendarAction action)
    : this('calendar', {'action': action.toJson()});

  // Registration.  One of the first three at a time; see "Profile
  // registration" in the contract.

  const Command.registerBegin() : this('register_begin');

  const Command.registerStatus() : this('register_status');

  /// [code] is the eight digits the browser showed.
  Command.registerFinish(String code) : this('register_finish', {'code': code});

  /// Abandons the request under way, which answers
  /// `registration_cancelled`.  Undoes nothing the service has done.
  const Command.registerCancel() : this('register_cancel');

  // Simulated network events, used by the scenario controls and tests.

  /// The person confirmed the registration in the browser, which shows
  /// them a code.
  const Command.accountConfirm() : this('account_confirm');

  /// Makes the next registration command fail with [kind]:
  /// `transport_error`, `account_disabled` or `rate_limited`, the last
  /// with or without a delay in seconds.
  Command.accountError(String kind, {int? retryAfter})
    : this('account_error', {'error_kind': kind, 'retry_after': ?retryAfter});

  /// The registration service forgets the attempt under way, which the
  /// next check or code finds out.
  const Command.accountExpire() : this('account_expire');

  /// Sends [request], a begin, status or finish, and holds it back as
  /// number [seq] until an [Command.accountRelease] or a cancel.
  Command.accountHold(Command request, int seq)
    : this('account_hold', {
        'request': {'op': request.op, ...request.args, 'seq': seq},
      });

  /// Lets the request held back reach the service.
  const Command.accountRelease() : this('account_release');

  Command.catalogBrowse(String chat, {int offset = 0, int limit = 25})
    : this('catalog', {
        'action': {
          'op': 'browse',
          'chat': chat,
          'offset': offset,
          'limit': limit,
        },
      });

  Command.catalogPublish(String chat, String id, CatalogMetadata metadata)
    : this('catalog', {
        'action': {
          'op': 'publish',
          'chat': chat,
          'id': id,
          ...metadata.toJson(),
        },
      });

  Command.catalogUnlist(String chat, String id)
    : this('catalog', {
        'action': {'op': 'unlist', 'chat': chat, 'id': id},
      });

  // Files.

  Command.library(LibraryAction action)
    : this('library', {'action': action.toJson()});

  Command.folder(String chat, FolderAction action)
    : this('folder', {'action': action.toJson(chat)});

  /// Something to do with the file of a card: `download`, `cancel`,
  /// `open`, `export`, or as its sender `approve`, `revoke` or
  /// `expire`; [chat], [id] and [sender] are the card's.  `export`
  /// needs a [path] chosen on this device.
  Command.file({
    required String op,
    required String chat,
    required String id,
    String? sender,
    String? path,
  }) : this('file', {
         'action': {
           'op': op,
           'chat': chat,
           'id': id,
           'sender': ?sender,
           'path': ?path,
         },
       });

  /// Stops the file command sent as [target] while the core is still
  /// carrying it out on disk (`doc/files.md`).
  Command.fileCancelPending(int target)
    : this('file', {
        'action': {'op': 'cancel_pending', 'seq': target},
      });

  // Simulated file events.

  /// Mira offers a file (`doc/sim-files.md`); what is left out is the
  /// core's sample, a 24 MB `case.zip` in `#dev`.  With [sender] the
  /// local member, it is the local member who offers it to Mira.
  /// Offered again it is the same post and card.
  Command.fileOffer({
    String? chat,
    String? id,
    String? filename,
    int? size,
    int? ts,
    String? sender,
  }) : this('file_offer', {
         'sender': ?sender,
         'chat': ?chat,
         'id': ?id,
         'filename': ?filename,
         'size': ?size,
         'ts': ?ts,
       });

  /// Whether Mira, the one source of her files, can be reached.
  Command.fileSource({required bool reachable})
    : this('file_source', {'reachable': reachable});

  /// How many bytes of a file being fetched have come, in all; all of
  /// them completes it.  A count for an earlier [attempt] than the
  /// fetch under way comes too late to matter.
  Command.fileProgress({
    required int bytes,
    String? chat,
    String? id,
    int? attempt,
  }) : this('file_progress', {
         'bytes': bytes,
         'chat': ?chat,
         'id': ?id,
         'attempt': ?attempt,
       });

  /// Mira withdraws an offer.
  Command.fileRevoke({String? chat, String? id})
    : this('file_revoke', {'chat': ?chat, 'id': ?id});

  /// Mira's offer runs out.
  Command.fileExpire({String? chat, String? id})
    : this('file_expire', {'chat': ?chat, 'id': ?id});

  /// Mira refuses the reader of a file being fetched.  Offered again,
  /// the file may be asked for once more.
  Command.fileDeny({String? chat, String? id, int? attempt})
    : this('file_deny', {'chat': ?chat, 'id': ?id, 'attempt': ?attempt});

  /// What Mira, asked to keep a copy of a file the local member
  /// offered, says of it: `progress` with [bytes], `retained`, a
  /// refusal (`policy`, `source_denied`, `cancelled`), or that the kept
  /// copy is `revoked` or `expired`.
  Command.fileRecorder(
    String report, {
    int? bytes,
    int? lease,
    String? chat,
    String? id,
  }) : this('file_recorder', {
         'report': report,
         'bytes': ?bytes,
         'lease': ?lease,
         'chat': ?chat,
         'id': ?id,
       });

  Command.timeout({
    required String chat,
    required String id,
    required int attempt,
  }) : this('timeout', {'chat': chat, 'id': id, 'attempt': attempt});

  Command.receipt({
    required String chat,
    required String id,
    required String kind,
  }) : this('receipt', {'chat': chat, 'id': id, 'kind': kind});

  Command.reject({
    required String chat,
    required String id,
    required int attempt,
    required String reason,
  }) : this('reject', {
         'chat': chat,
         'id': id,
         'attempt': attempt,
         'reason': reason,
       });

  Command.incoming({
    required String chat,
    required String id,
    required String author,
    required String text,
    String? reply,
    int? ts,
  }) : this('incoming', {
         'chat': chat,
         'id': id,
         'author': author,
         'text': text,
         'reply': reply,
         'ts': ts,
       });

  Command.reacted({
    required String chat,
    required String msg,
    required String emoji,
    required String member,
    required bool want,
    required String opid,
  }) : this('reacted', {
         'chat': chat,
         'msg': msg,
         'emoji': emoji,
         'member': member,
         'want': want,
         'opid': opid,
       });

  /// Another member's change to a note's current text.
  Command.edited({
    required String chat,
    required String id,
    required String author,
    required int at,
    required int delete,
    required String insert,
  }) : this('edited', {
         'chat': chat,
         'id': id,
         'author': author,
         'at': at,
         'delete': delete,
         'insert': insert,
       });

  /// [kind] is `peer` or `history`; [revision] names a local edit.
  Command.docReceipt({
    required String chat,
    required String id,
    required int revision,
    required String kind,
  }) : this('doc_receipt', {
         'chat': chat,
         'id': id,
         'revision': revision,
         'kind': kind,
       });

  /// Whether the local member may edit a note.
  Command.docAccess({
    required String chat,
    required String id,
    required bool editable,
  }) : this('doc_access', {'chat': chat, 'id': id, 'editable': editable});

  // Watching together; see `doc/watch.md`.

  /// Hosts [title] in [chat] and offers the other side a preview.
  Command.watchHost({
    required String chat,
    required String mediaId,
    required String title,
    required int durationMs,
  }) : this('watch', {
         'action': {
           'op': 'host',
           'chat': chat,
           'media_id': mediaId,
           'title': title,
           'duration_ms': durationMs,
         },
       });

  /// Stops waiting for a watch stream that is being set up.  Belongs
  /// to no room.
  const Command.watchAbandon()
    : this('watch', const {
        'action': {'op': 'abandon'},
      });

  /// Asks for the watch stream again.  Belongs to no room.
  const Command.watchRetry()
    : this('watch', const {
        'action': {'op': 'retry'},
      });

  /// The action [op] of [room]'s `controls`, with its [arguments], on
  /// the room as that view showed it: its session and revision go along,
  /// so that the core can refuse what was decided on an older one.
  Command.watchAction(
    WatchRoom room,
    String op, [
    Map<String, Object?> arguments = const {},
  ]) : this('watch', {
         'session': ?room.session,
         'revision': ?room.revision,
         'action': {'op': op, ...arguments},
       });

  // What the other viewer and the stream do, in a simulator
  // (`doc/sim-watch.md`).

  /// Mira hosts a film in [chat], `#dev` unless given, and plays it.
  Command.watchOffer([String? chat]) : this('watch_offer', {'chat': ?chat});

  /// `watch_join`, `watch_leave`, `watch_request`, `watch_grant`,
  /// `watch_end`, `watch_finish` or `watch_disconnect`.
  const Command.watchEvent(String op) : this(op);

  /// Moves the simulator's clock, the only thing that does.
  Command.watchAdvance(int ms) : this('watch_advance', {'ms': ms});

  final String op;
  final Map<String, Object?> args;

  Map<String, Object?> toJson([int? seq]) => {'op': op, ...args, 'seq': ?seq};

  String encode([int? seq]) => jsonEncode(toJson(seq));

  @override
  String toString() => encode();
}

/// The ID of one user action: 128 random bits in hexadecimal. The core
/// remembers it, restarts included, and takes no other action with the
/// same ID. So it must never come again, which nothing counted from the
/// start of a run can promise.
String newActionId() {
  final random = Random.secure();
  return [
    for (var i = 0; i < 16; i++)
      random.nextInt(256).toRadixString(16).padLeft(2, '0'),
  ].join();
}
