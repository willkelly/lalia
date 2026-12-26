part of 'drafts.dart';

class _ChatDrafts {
  _ChatDrafts(this.extra, this.copies, {this.readIds = const {}});

  final _Fields extra;
  final List<DraftCopy> copies;
  // Even a stale or ambiguous marker rules out allocating that ID anew.
  final Set<String> readIds;
}

// Older readers retain the tail even while editing. Bind the client ID to
// the payload, not the selection, without saving a second copy of the text.
const _post = 'lalia.post';
// A legacy row ID can itself be 64 hex digits. Keep the distinction
// through older readers, which preserve the tail but may clear the quote.
const _replyEvent = 'lalia.reply_event';
// The names of files that were chosen and not read to the end.
const _unread = 'unread_files';
List<String> _unreadIn(_Fields extra) => [
  if (extra[_unread] case final List<Object?> names)
    for (final name in names)
      if (name is String) name,
];
String _binding(String chat, String id, Draft d) =>
    _digest(jsonEncode([chat, id, d.text, d.quote]));

// The first entry is the composer (possibly empty). All others are local
// copies. No sequence number or command survives a restart.
List<_Fields> _chatEntries(Map<String, _ChatDrafts> chats) => [
  for (final MapEntry(:key, :value) in chats.entries)
    {
      ...value.extra,
      'chat': key,
      'drafts': [
        for (final (draft: d, :legacyQuote, :postId, :tail, rename: _)
            in value.copies)
          [
            d.text,
            d.base,
            d.extent,
            d.quote,
            ...tail,
            if (d.quote != null && !legacyQuote) [_replyEvent, d.quote],
            if (postId != null) [_post, postId, _binding(key, postId, d)],
          ],
      ],
    },
];

/// Runs in a worker of its own. A network archive
/// cannot be rebound, even to the same keys in a different profile.
class NetworkDraftStorage implements DraftWriter {
  NetworkDraftStorage(this.file);
  final DraftFile file;
  _Fields? _scope;
  // Only a successful read or an explicit set-aside permits replacement.
  _Fields? _extra;

  @override
  DraftBook open(DraftProfile profile) {
    _extra = null;
    final network = profile.networkId;
    final local = profile.localEndpoint;
    if (network == null ||
        local == null ||
        !isEndpointId(network) ||
        !isEndpointId(local) ||
        profile.simulated ||
        profile.remoteEndpoint != null) {
      throw DraftFailure.identity;
    }
    final (path, _) = file.open(profile);
    _scope = {'profile': path, 'genesis': network, 'local': local};
    final contents = file.read();
    if (contents == null) {
      _extra = {};
      return DraftBook._();
    }
    try {
      final (book, extra) = _read(contents);
      _extra = extra;
      return book;
    } on FormatException {
      throw DraftFailure.corrupt;
    }
  }

  (DraftBook, _Fields) _read(Uint8List contents) {
    final fields = _unpack(contents);
    for (final entry in _scope!.entries) {
      if (fields.remove(entry.key) != entry.value) throw DraftFailure.foreign;
    }
    final chats = <String, _ChatDrafts>{};
    for (final entry in _take<List<Object?>>(fields, 'chats')) {
      final data = _require<_Fields>(entry);
      final chat = _text(data.remove('chat'));
      if (chats.containsKey(chat)) throw const FormatException();
      chats[chat] = _readChat(chat, data);
    }
    return (DraftBook._(chats), fields);
  }

  static _ChatDrafts _readChat(
    String chat,
    _Fields data, {
    bool linked = false,
  }) {
    final drafts = _take<List<Object?>>(data, 'drafts');
    if (chat.isEmpty || drafts.isEmpty) throw const FormatException();
    final ids = <String>{};
    final ambiguous = <String>{};
    final copies = [
      for (final draft in drafts) _readCopy(chat, draft, ids, ambiguous),
    ];
    // One post cannot acknowledge two independent copies, even when
    // their text is identical. Keep both as ordinary drafts.
    for (final (i, copy) in copies.indexed) {
      if (linked || ambiguous.contains(copy.postId)) {
        copies[i] = (
          draft: copy.draft,
          legacyQuote: copy.legacyQuote,
          postId: null,
          tail: copy.tail,
          rename: null,
        );
      }
    }
    return _ChatDrafts(data, copies, readIds: ids);
  }

  static DraftCopy _readCopy(
    String chat,
    Object? value,
    Set<String> ids,
    Set<String> ambiguous,
  ) {
    if (value
        case [
          final String text,
          final int base,
          final int extent,
          final String? quote,
          ...final tail,
        ]
        when base >= 0 &&
            base <= text.length &&
            extent >= 0 &&
            extent <= text.length) {
      final draft = (text: text, base: base, extent: extent, quote: quote);
      String? postId;
      var legacyQuote = quote != null;
      final extra = <Object?>[];
      for (final field in tail) {
        if (field case [_replyEvent, final String id]) {
          if (id == quote && isMessageId(id)) {
            legacyQuote = false;
          }
        } else if (field case [_post, final String id, final String digest]) {
          if (!ids.add(id)) ambiguous.add(id);
          if (id.trim().isEmpty ||
              id.contains(':') ||
              utf8.encode(id).length > 256 ||
              wellFormed(id) != id ||
              _binding(chat, id, draft) != digest) {
            continue;
          }
          if (postId != null) throw const FormatException();
          postId = id;
        } else {
          extra.add(field);
        }
      }
      return (
        draft: draft,
        legacyQuote: legacyQuote,
        postId: postId,
        tail: extra,
        rename: null,
      );
    }
    throw const FormatException();
  }

  @override
  void replace(DraftCheckpoint checkpoint) {
    final scope = _scope;
    final extra = _extra;
    if (scope == null || extra == null) throw DraftFailure.identity;
    Uint8List? contents;
    if (checkpoint.chats.isNotEmpty || extra.isNotEmpty) {
      try {
        Uint8List encode(_Fields fields, DraftCheckpoint entries) =>
            _pack({...fields, ...scope, 'chats': entries.chats});
        contents = encode(extra, checkpoint);
        final (check, fields) = _read(contents);
        final rebuilt = DraftCheckpoint(chats: _chatEntries(check._chats));
        if (!listEquals(contents, encode(fields, rebuilt))) {
          throw const FormatException();
        }
      } on Object {
        throw DraftFailure.invalid;
      }
    }
    file.replace(contents);
  }

  @override
  String setAside() {
    final path = file.setAside();
    _extra = {};
    return path;
  }

  @override
  void close() => file.close();
}

/// Only text still at risk belongs here. Chats temporarily absent from the
/// directory must survive a save of another one.
class SessionDrafts {
  SessionDrafts(this.writer);
  final DraftWriter writer;
  int _generation = 0;
  int get generation => _generation;
  FutureOr<void> close() => writer.close();

  DraftProfile? _opened;
  final _damaged = <_Target>{};
  Set<_Target> _protected = const {};
  bool get damaged => _damaged.isNotEmpty;
  bool get newer => _protected.isNotEmpty;
  bool _hasDraft(_Target target) =>
      target.$2.isEmpty && _chats.containsKey(target.$1);
  Iterable<String> get unsaved =>
      _protected.where(_hasDraft).map((target) => target.$1);

  Map<EditKey, EditDraft> _edits = const {};
  final _chats = <String, _ChatDrafts>{};
  final _waiting = <String>{};
  bool _editsRestored = false;
  Set<String> _ids = const {};

  FutureOr<void> open(Snapshot core) {
    final profile = core.identity;
    if (_opened != null || profile.networkId == null) {
      throw DraftFailure.identity;
    }
    _opened = profile;
    final result = writer.open(profile);
    if (result is Future<DraftBook>) return result.then(_install);
    _install(result);
  }

  void _install(DraftBook book) {
    _damaged.addAll(book._damaged);
    _protected = book._protected;
    _edits = book._edits;
    _chats.addAll(book._chats);
    _waiting.addAll(_chats.keys);
    _ids = Set.unmodifiable(_chats.values.expand((chat) => chat.readIds));
  }

  UiState restore(UiState state) {
    if (state.coreStopped != null) return state;
    if (_opened != state.core.identity) throw DraftFailure.identity;
    if (!_editsRestored) {
      _editsRestored = true;
      if (_edits.isNotEmpty) {
        state = state.copy()
          ..edits.addAll(_edits)
          ..settleEdits();
      }
    }
    if (_waiting.isEmpty) return state;
    final next = state.copy()..recoveredPostIds = _ids;
    final listed = {for (final chat in state.core.chats) chat.id};
    for (final id in _waiting.toList()) {
      if (!listed.contains(id)) {
        // A revoked source may never return. Restore only the local composer,
        // not a directory entry or subscription.
        if (!state.isNative(id) &&
            !state.isDirect(id) &&
            (!state.isDiscord(id) || discordSource(id) == null)) {
          continue;
        }
      }
      _waiting.remove(id);
      final drafts = _chats[id]!.copies;
      final conv = next.convs.putIfAbsent(id, Conv.new);
      conv.composer = drafts.first;
      conv.copies.addAll(drafts.skip(1));
      next.reconcilePosts(id);
      next.sayUnread(id, _unreadIn(_chats[id]!.extra));
    }
    next.numberChats();
    return next;
  }

  FutureOr<void> write() {
    if (_opened == null) throw DraftFailure.identity;
    final replacing = _damaged.where(_hasDraft).toList();
    final result = writer.replace(
      DraftCheckpoint(chats: _chatEntries(_chats), edits: _edits),
    );
    if (result is Future<void>) {
      return result.then((_) => _damaged.removeAll(replacing));
    }
    _damaged.removeAll(replacing);
  }

  void capture(UiState state) {
    if (state.core.identity != _opened) throw DraftFailure.identity;
    if (_editsRestored && !mapEquals(_edits, state.unsavedEdits)) {
      _edits = state.unsavedEdits;
      _generation++;
    }
    for (final MapEntry(key: chat, value: c) in state.convs.entries) {
      if (_waiting.contains(chat)) continue;
      final sent = [
        for (final post in state.pending.values)
          if (post.chat == chat) post.copy,
      ];
      final box = c.saved(state.core);
      // A text without an answer belongs in the box if that is empty.
      final back =
          sent.isNotEmpty &&
          box.draft.text.isEmpty &&
          box.draft.quote == null &&
          box.tail.isEmpty;
      final copies = [
        for (final copy in [back ? sent.removeAt(0) : box, ...c.copies])
          if (copy.rename == null) copy else copy.withRename(null),
        ...sent,
      ];
      final draft = copies.first.draft;
      final saved = _chats[chat];
      final had = _unreadIn(saved?.extra ?? const {});
      // A core that has stopped forgets what it was reading.
      final unread = state.coreStopped == null ? state.unreadFiles(chat) : had;
      final empty =
          copies.length == 1 &&
          draft.text.isEmpty &&
          draft.quote == null &&
          unread.isEmpty;
      if (empty && saved == null) continue;
      if (listEquals(saved?.copies, copies) && listEquals(had, unread)) {
        continue;
      }
      // Nothing is written after the core has stopped. A text that it left
      // without an answer now stands beside the box, but it is saved.
      final known = {Conv.empty, ...?saved?.copies};
      if (state.coreStopped != null && known.containsAll(copies)) continue;
      final extra = {...?saved?.extra}..remove(_unread);
      if (unread.isNotEmpty) extra[_unread] = unread;
      // An empty composer is also the on-disk anchor for extensions.
      if (empty && extra.isEmpty && copies.single.tail.isEmpty) {
        _chats.remove(chat);
      } else {
        _chats[chat] = _ChatDrafts(extra, copies);
      }
      _generation++;
    }
  }
}
