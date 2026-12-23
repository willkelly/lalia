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

/// Runs in the same worker as the private notes codec. A network archive
/// cannot be rebound, even to the same keys in a different profile.
class NetworkDraftStorage implements DraftWriter {
  NetworkDraftStorage(this.file);
  final DraftFile file;
  _Fields? _scope;
  late int _changed;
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
    final (path, changed) = file.open(profile);
    _changed = changed;
    _scope = {'profile': path, 'genesis': network, 'local': local};
    final contents = file.read();
    if (contents == null) {
      _extra = {};
      return DraftBook._({});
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
    // Older windows preserve these optional fields when saving posts.
    // A replaced marker cannot prove continuity of an edit's base.
    var notes = <String, _Draft>{};
    if (fields.containsKey('notes') || fields.containsKey('notes_changed')) {
      notes = _readNotes(_take<List<Object?>>(fields, 'notes'));
      if (_take<int>(fields, 'notes_changed') != _changed) {
        notes = notes.map((key, value) => MapEntry(key, value.displaced()));
      }
    }
    return (DraftBook._(notes, chats), fields);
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
          if (chat == generalChannel.id && id == quote && isMessageId(id)) {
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
    if (checkpoint.chats.isNotEmpty ||
        checkpoint.notes.isNotEmpty ||
        extra.isNotEmpty) {
      try {
        Uint8List encode(_Fields fields, DraftCheckpoint entries) => _pack({
          ...fields,
          ...scope,
          'chats': entries.chats,
          if (entries.notes.isNotEmpty) ...{
            'notes_changed': _changed,
            'notes': entries.notes,
          },
        });
        contents = encode(extra, checkpoint);
        final (check, fields) = _read(contents);
        final rebuilt = DraftCheckpoint(
          notes: _entries(check._notes),
          chats: _chatEntries(check._chats),
        );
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

class NetworkDrafts extends SessionDrafts {
  NetworkDrafts(super.writer);
  final _chats = <String, _ChatDrafts>{};
  final _waiting = <String>{};
  bool _editsRestored = false;
  Set<String> _ids = const {};

  @override
  bool get network => true;

  @override
  bool _hasDraft(_Target target) => target.$2.isEmpty
      ? _chats.containsKey(target.$1)
      : super._hasDraft(target);

  @override
  void _install(DraftBook book) {
    super._install(book);
    _chats.addAll(book._chats);
    _waiting.addAll(_chats.keys);
    _ids = Set.unmodifiable(_chats.values.expand((chat) => chat.readIds));
  }

  @override
  UiState restore(
    UiState state,
    List<Effect> effects,
    String Function() token,
  ) {
    state = super.restore(state, effects, token);
    if (!_editsRestored) {
      _editsRestored = true;
      if (_edits.isNotEmpty) {
        state = state.copy()
          ..edits.addAll(_edits)
          ..resumeEdits();
      }
    }
    if (_waiting.isEmpty || state.coreStopped != null) return state;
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
    }
    next.numberChats();
    return next;
  }

  @override
  void capture(UiState state) {
    if (state.core.identity != _opened) throw DraftFailure.identity;
    super.capture(state);
    if (_editsRestored && !mapEquals(_edits, state.unsavedEdits)) {
      _edits = state.unsavedEdits;
      _generation++;
    }
    for (final MapEntry(key: chat, value: c) in state.convs.entries) {
      if (_waiting.contains(chat)) continue;
      final copies = [
        for (final copy in [c.saved(state.core), ...c.copies])
          if (copy.rename == null) copy else copy.withRename(null),
        for (final sent in state.pending.values)
          if (sent.chat == chat) sent.copy,
      ];
      final draft = copies.first.draft;
      final empty =
          copies.length == 1 && draft.text.isEmpty && draft.quote == null;
      if (empty && !_chats.containsKey(chat)) continue;
      final saved = _chats[chat];
      if (listEquals(saved?.copies, copies)) continue;
      final extra = saved?.extra ?? {};
      // An empty composer is also the on-disk anchor for extensions.
      if (empty && extra.isEmpty && copies.single.tail.isEmpty) {
        _chats.remove(chat);
      } else {
        _chats[chat] = _ChatDrafts(extra, copies);
      }
      _generation++;
    }
  }

  @override
  List<_Fields> get _chatDrafts => _chatEntries(_chats);
}
