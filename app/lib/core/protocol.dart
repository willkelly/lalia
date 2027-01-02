/// The local chat protocol spoken between the app and the Lalia core.
///
/// See `doc/contract.md`.  Commands go to the core as one JSON object per
/// line; the core answers with [Snapshot]s.  Decoding is tolerant:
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
import 'outside.dart';
import 'setup.dart' show validAccountName;
import 'watch.dart';

export 'alerts.dart';
export 'calendar.dart';
export 'catalog.dart';
export 'library.dart';
export 'watch.dart';

part 'discord.dart';
part 'folders.dart';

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
    this.person,
    this.ownAlert,
    this.alert,
    this.dimmed = false,
    this.needsNewer = false,
    this.newestMessage,
    this.empty = false,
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

  /// It has something that only a later version can show.
  final bool needsNewer;

  /// When the newest message was written, in milliseconds since 1970. Null
  /// without one, and while the core cannot say.
  final int? newestMessage;

  /// Nobody has written here yet, as far as this computer can know.
  final bool empty;

  /// `channel` or `dm`; other values are kept so they survive display.
  final String kind;

  /// Only a boolean makes a statement about conversation encryption.
  final bool? encrypted;

  /// Optional compatibility spelling for discovery, never an address.
  final String? searchKey;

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
    encrypted: switch (j['encrypted']) {
      final bool value => value,
      _ => null,
    },
    unread: _opt<int>(j, 'unread'),
    person: _opt<String>(j, 'person'),
    ownAlert: alertLevelFrom(j['own_alert']),
    alert: alertLevelFrom(j['alert']),
    dimmed: j['dimmed'] == true,
    needsNewer: j['needs_newer'] == true,
    newestMessage: _opt<int>(j, 'newest_message'),
    empty: j['empty'] == true,
    archived: j['archived'] == true,
  );

  Map<String, Object?> toJson() => {
    'id': id,
    'name': name,
    'kind': kind,
    'own_alert': ?ownAlert?.name,
    'alert': ?alert?.name,
    if (dimmed) 'dimmed': true,
    if (needsNewer) 'needs_newer': true,
    'newest_message': ?newestMessage,
    if (empty) 'empty': true,
    if (archived) 'archived': true,
    'encrypted': ?encrypted,
    'search_key': ?searchKey,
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

/// The poll in a message, whose text is the question.
class Poll {
  const Poll({
    required this.choices,
    this.most = 1,
    this.votes = const {},
    this.closed = false,
    this.seen,
    this.newer = false,
  });

  final List<String> choices;

  /// How many choices one person may take.
  final int most;

  /// The numbers of the choices of everybody who has a vote.
  final Map<String, List<int>> votes;
  final bool closed;

  /// The votes for each choice that the creator saw when closing.
  final List<int>? seen;

  /// This version does not understand all of the poll: its numbers could be
  /// wrong, and nobody can vote here.
  final bool newer;

  factory Poll.fromJson(Map<String, Object?> j) => Poll(
    choices: [
      for (final c in _need<List<Object?>>(j, 'choices')) _as<String>(c),
    ],
    most: _need<int>(j, 'most'),
    votes: {
      for (final e in _need<Map<String, Object?>>(j, 'votes').entries)
        e.key: [for (final n in _as<List<Object?>>(e.value)) _as<int>(n)],
    },
    closed: _need<bool>(j, 'closed'),
    seen: switch (_opt<List<Object?>>(j, 'seen')) {
      final seen? => [for (final n in seen) _as<int>(n)],
      null => null,
    },
    newer: _opt<bool>(j, 'newer') ?? false,
  );

  Map<String, Object?> toJson() => {
    'choices': choices,
    'most': most,
    'votes': votes,
    'closed': closed,
    'seen': ?seen,
    if (newer) 'newer': true,
  };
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

  List<Object?> get _all => [hash, size, name, width, height];

  @override
  bool operator ==(Object other) =>
      other is NamedFile && alike(_all, other._all);

  @override
  int get hashCode => Object.hashAll(_all);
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

  /// The folder that the person chose, [FileUse.reason], is not there. It
  /// waits for a click.
  notThere,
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

  /// The disk of [FileUse.from] has not answered that device yet.
  waitingForDisk,

  /// Here, where the person has it, and nobody else has got it yet.
  onlyHere,

  /// It is not any more where the person had it.
  moved,

  /// The disk where the person has it does not answer.
  diskAway;

  /// Whether this device has all of it.
  bool get isHere => switch (this) {
    here ||
    onlyHere ||
    saving ||
    cannotSave ||
    notThere ||
    saved ||
    unreadable => true,
    _ => false,
  };

  /// The person's own file is not where it was. Nothing is done by itself.
  bool get isLeft => this == moved || this == diskAway;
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

  List<Object?> get _all => [
    ...[chat, item, part, file, state, done, from, reason],
    ...[savedPath, placeData, originalKnown],
  ];

  @override
  bool operator ==(Object other) => other is FileUse && alike(_all, other._all);

  @override
  int get hashCode => Object.hashAll(_all);
}

class Row {
  const Row({
    required this.chat,
    required this.id,
    required this.author,
    required this.text,
    this.reply,
    this.replyEvent,
    this.namesMe = false,
    this.mentionedMemberIds,
    this.mentionVersion,
    this.answersMe = false,
    this.replyUnavailable = false,
    this.ts,
    this.edited = false,
    this.newer = false,
    this.textNewer = false,
    this.canErase = false,
    this.commandPackage,
    this.files = const [],
    this.outside,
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
    this.poll,
    this.preview,
    this.file,
    this.gap,
    DirectGap? directGap,
    this.late = false,
    this.place,
    this.alreadyDisplayed = false,
    this.eventId,
    this.disputed = false,
    this.discord,
    this.channels = const {},
  }) : _directGap = directGap;

  final String chat;
  final String id;
  final String author;
  final String text;

  /// The chat for each channel's sign in [text], such as `<#123>`.
  final Map<String, String> channels;

  /// A placeholder occupies a position in the log, but is not a message.
  /// Unknown reasons remain placeholders.
  final String? gap;
  final DirectGap? _directGap;
  DirectGap? get directGap => _directGap?._known == true ? _directGap : null;
  final bool late;

  /// Its place in the chat, for [Command.openWindow]. Opaque, and good also
  /// when the message is gone.
  final String? place;

  /// Present when this device's display passed the message's position.
  final bool alreadyDisplayed;

  /// Signed network event, distinct from the author's client ID. The
  /// core judges the timestamp once, when it first receives the event.
  final String? eventId;

  /// A native signing device forked at this sequence, or bridge claims
  /// disagree about the imported message.
  final bool disputed;
  final DiscordImport? discord;

  /// Set only if a bridge's device wrote the row; the core has checked that.
  final Outside? outside;

  /// The file this row is the post of, if it is one: join it to
  /// [Snapshot.files] by this row's chat and these two.  The card may
  /// come in a later snapshot than the post, or never.
  final FileRef? file;

  /// Paired and simulated chats refer to a message by its row ID.
  final String? reply;

  /// Signed General replies refer only to the immutable parent event.
  /// The body remains readable even while the parent cannot be verified.
  final String? replyEvent;
  final bool namesMe;

  /// Signed with the displayed text. Absent on older posts and edits.
  final List<String>? mentionedMemberIds;

  /// Local number of the edit that names me, for display reports only.
  final int? mentionVersion;
  final bool answersMe;
  final bool replyUnavailable;

  /// The message has a part that this version cannot show.
  final bool newer;
  final List<NamedFile> files;

  /// That part belongs to the text, so an edit here would drop it.
  final bool textNewer;

  /// The local writer verified this member's signed, unprotected Chat post.
  final bool canErase;
  final ({String name, String publisher})? commandPackage;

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
  final Poll? poll;
  final LinkPreview? preview;

  bool get outgoing => gap == null && author == localMember;
  bool get confirmed => peer || history || device;
  bool get hasRichContent => file != null || _otherRichContent;
  bool get _otherRichContent =>
      reply != null ||
      replyEvent != null ||
      replyUnavailable ||
      preview != null ||
      poll != null ||
      reactions.isNotEmpty;

  /// Whether its delivery or a reaction is unfinished, as far as the row
  /// itself says.
  bool get unfinished =>
      const {'queued', 'sending', 'unconfirmed', 'rejected'}.contains(status) ||
      reactions.values.any((r) => r.pending);

  factory Row.fromJson(Map<String, Object?> j) => Row(
    chat: _need<String>(j, 'chat'),
    id: _need<String>(j, 'id'),
    author: _need<String>(j, 'author'),
    text: _need<String>(j, 'text'),
    channels: {
      for (final e in (_opt<Map<String, Object?>>(j, 'channels') ?? {}).entries)
        e.key: _as<String>(e.value),
    },
    gap: _opt<String>(j, 'gap'),
    directGap: switch (_opt<Map<String, Object?>>(j, 'direct_gap')) {
      final gap? => DirectGap.fromJson(gap),
      null => null,
    },
    late: _opt<bool>(j, 'late') ?? false,
    alreadyDisplayed: _opt<bool>(j, 'already_displayed') ?? false,
    place: _opt<String>(j, 'place'),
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
    textNewer: _opt<bool>(j, 'text_newer') ?? false,
    canErase: _opt<bool>(j, 'can_erase') ?? false,
    outside: switch (_opt<Map<String, Object?>>(j, 'outside')) {
      final outside? => Outside.fromJson(outside),
      null => null,
    },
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
    poll: switch (_opt<Map<String, Object?>>(j, 'poll')) {
      final poll? => Poll.fromJson(poll),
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
    if (channels.isNotEmpty) 'channels': channels,
    'gap': ?gap,
    'direct_gap': ?_directGap?._fields,
    if (late) 'late': true,
    if (alreadyDisplayed) 'already_displayed': true,
    'place': ?place,
    'event_id': ?eventId,
    if (newer) 'newer': true,
    if (textNewer) 'text_newer': true,
    if (canErase) 'can_erase': true,
    'outside': ?outside?.toJson(),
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
    'poll': ?poll?.toJson(),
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

/// The rows around [at], or the latest ones without it. [at] and [limit] are
/// those of the [Command.openWindow] that this answers.
class LoadedPart {
  LoadedPart._(Map<String, Object?> j)
    : at = _opt<String>(j, 'at'),
      limit = _opt<int>(j, 'limit') ?? 0,
      older = _opt<int>(j, 'older') ?? 0,
      hasOlder = _opt<bool>(j, 'has_older') ?? false,
      hasNewer = _opt<bool>(j, 'has_newer') ?? false,
      badPlace = _opt<bool>(j, 'bad_place') ?? false,
      failure = _opt<String>(j, 'failure'),
      prepared = _opt<double>(j, 'prepared'),
      stopped = _opt<String>(j, 'stopped');

  final String? at;
  final int limit;

  /// How many of the rows stand before [at].
  final int older;
  final bool hasOlder;
  final bool hasNewer;

  /// Whether it has at least as many rows on each side as are on screen, and
  /// as many again to scroll through while the next ones load.
  bool fits(int count) => limit >= 4 * count;

  /// How much of the chat is prepared, from 0 to 1, or null if all of it is.
  /// Until then the core has only the newest rows, for no other place.
  final double? prepared;

  /// Why preparing does not go on at the moment.
  final String? stopped;

  /// Another version of Lalia has written [at].
  final bool badPlace;

  /// Why it could not be read. The rows are those from before.
  final String? failure;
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
    this.chosenFiles = const {},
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

  /// Why a command failed, when the core can say.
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

  /// A missing writer is being looked up. A null name is a final answer.
  Map<String, String?> get writerNames => switch (_extensions['writer_names']) {
    final Map<String, String?> names => names,
    final Map<String, Object?> names => {
      for (final e in names.entries)
        if (e.value case final String? name) e.key: name,
    },
    _ => const {},
  };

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

  /// It is a [SearchingCore].
  bool get findsMessages =>
      networkId != null && _extensions['finds_messages'] == true;

  /// The store revision behind this frame, independent of window requests.
  int? get mentionRevision => switch (_extensions['mention_revision']) {
    final int rev when networkId != null => rev,
    _ => null,
  };

  Object? get mentionHistory =>
      _extensions['mention_history'] ?? mentionRevision;
  Object? get mentionMarks => _extensions['mention_marks'] ?? mentionRevision;
  bool get canChooseWriter =>
      mentionRevision != null && _extensions.containsKey('discord_me');
  String? get discordMe => _extensions['discord_me'] as String?;
  bool denied(String chat) => switch (_extensions['denied_chats']) {
    final List ids => ids.contains(chat),
    _ => false,
  };

  /// The chats that cannot be shown or searched yet.
  Iterable<String> get preparingChats =>
      (_extensions['preparing_chats'] as Map? ?? const {}).keys.cast();

  /// Everybody can ask, vote and close their own polls.
  bool get polls => networkId != null && _extensions['polls'] == true;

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

  /// Outstanding adds at the last frame, by request.
  final Map<int, ChosenFile> chosenFiles;

  /// What a message says that is being edited in a chat on the screen.
  ({String text, bool deleted})? editedMessage(String chat, String msg) =>
      switch (_opt<Map>(_extensions, 'edited_messages')?[chat]) {
        {
          'msg': final String id,
          'text': final String text,
          'deleted': final bool deleted,
        }
            when id == msg =>
          (text: text, deleted: deleted),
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

  bool get waitingForMarks => _extensions['waiting_for_marks'] == true;

  (int, int, bool)? get firstSync => switch (_extensions['first_sync']) {
    [int done, int total, bool waiting] when 0 <= done && done < total => (
      done,
      total,
      waiting,
    ),
    _ => null,
  };

  /// The core said no to the command. An [error] without this can also mean
  /// that nobody knows whether it was done.
  bool get refused => _extensions['refused'] == true;

  /// Whether the core keeps [Chat.alert] and [Chat.dimmed]. Else nothing is
  /// announced, and the app has the other one in a file of its own.
  bool get keepsFlags => _extensions['chat_flags'] == true;

  /// Whether the core reads only the messages of the chats it was asked for,
  /// each once with [Command.openWindow]. Others send the rows of every chat.
  bool get opensWindows => _extensions['chat_windows'] == true;
  Map? get _bounds => _opt<Map>(_extensions, 'timeline_bounds');
  bool hasWindow(String chat) => _bounds?.containsKey(chat) ?? false;

  /// Which part of a chat its rows are, if the core opens windows.
  LoadedPart? loadedPart(String chat) => switch (_bounds?[chat]) {
    final Map j => LoadedPart._(j.cast()),
    _ => null,
  };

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

  /// How often our relays have refused this device since one admitted it.
  int get relayRefusals => switch (_extensions['relay_refusals']) {
    final int n => n,
    _ => 0,
  };

  /// Private chats that are missing until another device sends them again.
  int get damagedChats => _opt<int>(_extensions, 'damaged_chats') ?? 0;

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

  /// Null for aggregate General imports. Even an empty directory signals
  /// that the network has switched to per-source windows.
  final Map<String, DiscordChannelWindow>? discordChannels;

  bool get discordPreparing =>
      networkId != null && _extensions['discord_preparing'] == true;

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
      for (final r in rows)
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
  /// `account` and everything about files, which then are null.
  factory Snapshot.fromJson(Map<String, Object?> j) {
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
          Row.fromJson(_as<Map<String, Object?>>(r)),
    ];
    final snapshot = Snapshot(
      rev: _need<int>(j, 'rev'),
      chosenFiles: {
        for (final chosen in _opt<List>(j, 'chosen_files') ?? const [])
          if (chosen case [
            final int seq,
            final int number,
            final int? percent,
            ...final more,
          ])
            seq: (
              number: number,
              percent: percent,
              mayHavePlace: more.firstOrNull == true,
            ),
      },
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
    for (final row in rows) {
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
    chosenFiles: chosenFiles,
    extensions: !answered && (createdChannel != null || selfNameSet != null)
        ? (Map.of(_extensions)
            ..remove('created_channel')
            ..remove('self_name_set'))
        : _extensions,
    simulated: simulated,
    reactions: reactions,
    chats: chats,
    rows: rows,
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

  /// The chats that say something else of themselves, or in their messages,
  /// than in [before]. Null if anything differs that is not one chat's alone.
  ///
  /// A core that goes on with the messages that it has shown passes on the same
  /// [Row]s. One that makes new ones has changed the chat.
  Set<String>? changedChats(Snapshot before) {
    if (identical(this, before)) return {};
    Map<String, Object?> shared(Snapshot s) => {
      for (final MapEntry(:key, :value) in s._json(chats: false).entries)
        if (!_ofOneChat.contains(key) && !_notShown.contains(key)) key: value,
      'devices': s.devices,
      'chats': [
        for (final Chat(
              :id,
              :name,
              :kind,
              :encrypted,
              :searchKey,
              :person,
              :ownAlert,
              :alert,
              :dimmed,
              :needsNewer,
              :archived,
            )
            in s.chats)
          [
            (id, name, kind, encrypted, searchKey, person),
            (ownAlert, alert, dimmed, needsNewer, archived),
          ],
      ],
    };
    if (!alike(shared(before), shared(this))) return null;
    Map<String, List<Object?>> alone(Snapshot s) {
      final said = <String, List<Object?>>{};
      List<Object?> of(String chat) => said[chat] ??= [];
      for (final c in s.chats) {
        of(c.id).add((c.unread, c.newestMessage));
      }
      for (final key in _ofOneChat) {
        for (final MapEntry(key: chat, :value)
            in (_opt<Map>(s._extensions, key) ?? const {}).entries) {
          of(chat as String).add(key);
          of(chat).add(value);
        }
      }
      for (final use in s.fileUses ?? const <FileUse>[]) {
        of(use.chat).add(use);
      }
      for (final row in s.rows) {
        of(row.chat).add(row);
      }
      return said;
    }

    final was = alone(before), now = alone(this);
    return {
      for (final chat in {...was.keys, ...now.keys})
        if (!alike(was[chat], now[chat])) chat,
    };
  }

  /// Each of these has one entry for each chat that it says something of.
  static const _ofOneChat = {
    'timeline_bounds',
    'edited_messages',
    'unconfirmed',
  };

  /// No chat shows these. Most are new with every message.
  static const _notShown = {
    'rev',
    'seq',
    'alerts',
    'mention_revision',
    'mention_history',
    'mention_marks',
  };

  Map<String, Object?> toJson() => _json(chats: true);

  Map<String, Object?> _json({required bool chats}) => {
    ..._extensions,
    if (chosenFiles.isNotEmpty && !_extensions.containsKey('chosen_files'))
      'chosen_files': [
        for (final MapEntry(:key, :value) in chosenFiles.entries)
          [key, value.number, value.percent, if (value.mayHavePlace) true],
      ],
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
    if (chats) ...{
      'chats': [for (final c in this.chats) c.toJson()],
      'rows': [for (final r in rows) r.toJson()],
    },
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

/// Whether two values are equal, lists, sets and maps by what is in them.
bool alike(Object? a, Object? b) =>
    identical(a, b) ||
    switch ((a, b)) {
      (final List a, final List b) =>
        a.length == b.length &&
            a.indexed.every((entry) => alike(entry.$2, b[entry.$1])),
      (final Set a, final Set b) => a.length == b.length && a.containsAll(b),
      (final Map a, final Map b) =>
        a.length == b.length &&
            a.entries.every(
              (e) => b.containsKey(e.key) && alike(e.value, b[e.key]),
            ),
      _ => a == b,
    };

/// The message says something else than the person saw when they edited it.
const editedMeanwhile = 'edited_meanwhile';

/// The answer to a message that the person took back before it went, or that a
/// file has held back, which has its own answer.
const takenBack = 'Taken back.';

/// The answer to a message that could not wait any longer for its files.
const stillReading = 'Its files were still being read.';

/// The [FileUse.part] that a chosen file has or will have, and how much of it
/// is read, while that is known.
typedef ChosenFile = ({int number, int? percent, bool mayHavePlace});

/// A command for the core.  [seq] is filled in by the sender.
class Command {
  const Command(this.op, [this.args = const {}]);

  /// Asks for a snapshot.
  const Command.snapshot() : this('snapshot');

  /// The chats on screen in a focused window. The core announces nothing
  /// that arrives in them.
  /// It keeps the messages of [editing] in view, also outside the loaded part
  /// of their chats: see [Snapshot.editedMessage].
  Command.looking(List<String> chats, {Map<String, String> editing = const {}})
    : this('looking', {
        'chats': chats,
        if (editing.isNotEmpty) 'editing': editing,
      });

  /// Asks for the latest rows of [chat], or for those around the place [at]
  /// of a row, in this answer and in every one after it.
  Command.openWindow(String chat, {String? at, int? limit})
    : this('snapshot', {'chat': chat, 'at': ?at, 'limit': ?limit});

  Command.submit({
    required String chat,
    required String id,
    required String text,
    String? reply,
    int? ts,
    Map<int, NamedFile> files = const {},
    List<int> reading = const [],
    Set<int> warned = const {},
  }) : this('submit', {
         'chat': chat,
         'id': id,
         'text': text,
         'reply': reply,
         'ts': ts,
         if (files.isNotEmpty) 'files': files,
         if (reading.isNotEmpty) 'reading': reading,
         if (warned.isNotEmpty) 'warned': warned.toList(),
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

  /// The person does not want the file any more that [asked], the `seq` of
  /// [Command.addFile] or [Command.addPicture], is still reading.
  Command.leaveOut(int asked) : this('leave_out', {'asked': asked});

  /// The message [id] shall not go, if it still waits. Its own request is then
  /// answered with [takenBack].
  Command.takeBack(String id) : this('take_back', {'id': id});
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

  /// The person saw the chat down to this message, for a core that opens no
  /// windows.
  Command.displayed(String chat, String eventId)
    : this('displayed', {'chat': chat, 'event_id': eventId});

  /// The person saw the chat down to the row at [place], also if it cannot be
  /// shown. [arrival] is what the core gave with these rows: what came later
  /// was not on screen, wherever it stands.
  Command.displayedTo(String chat, String place, {required int arrival})
    : this('displayed', {'chat': chat, 'at': place, 'arrival': arrival});

  /// See [Chat.dimmed].
  Command.setDim(String chat, {required bool on})
    : this('set_dim', {'chat': chat, 'on': on});

  /// See [Chat.ownAlert]. Without a [chat] it is [Snapshot.channelAlert].
  /// Without a [level] the choice is taken back.
  Command.setAlert(String? chat, AlertLevel? level)
    : this('set_alert', {'chat': ?chat, 'level': ?level?.name});

  Command.setDiscordMe(String? writer)
    : this('set_discord_me', {'writer': ?writer});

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

  /// A message with [question] as its text. The same [msg] is one poll.
  Command.newPoll({
    required String chat,
    required String msg,
    required String question,
    required List<String> choices,
    required bool several,
  }) : this('new_poll', {
         'chat': chat,
         'msg': msg,
         'question': question,
         'choices': choices,
         'several': several,
       });

  /// Our whole vote. It replaces the one before, and none takes it back.
  Command.vote({
    required String chat,
    required String msg,
    required List<int> choices,
    required String opid,
  }) : this('vote', {
         'chat': chat,
         'msg': msg,
         'choices': choices,
         'opid': opid,
       });

  /// Closes our own poll, or opens it again.
  Command.closePoll({
    required String chat,
    required String msg,
    required bool closed,
    required String opid,
  }) : this('close_poll', {
         'chat': chat,
         'msg': msg,
         'closed': closed,
         'opid': opid,
       });

  /// Replaces the text of our own message. The same [opid] is one change.
  /// [base] is the SHA-256 of the text that the person saw. If it is another
  /// one by now, the answer is [editedMeanwhile].
  Command.editPost({
    required String chat,
    required String msg,
    required String text,
    required String base,
    required String opid,
  }) : this('edit_post', {
         'chat': chat,
         'msg': msg,
         'text': text,
         'base': base,
         'opid': opid,
       });

  Command.withdrawPost({
    required String chat,
    required String msg,
    required String opid,
    bool forGood = false,
  }) : this('withdraw_post', {
         'chat': chat,
         'msg': msg,
         'opid': opid,
         if (forGood) 'for_good': true,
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
