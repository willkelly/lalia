part of 'drafts.dart';

typedef _Target = (String, String);

/// The peer owns the lock, encryption and commit. Keep the last acknowledged
/// bodies in the codec worker so only changed targets cross the pipe.
class PeerDraftStorage implements DraftWriter {
  PeerDraftStorage(this._exchange);
  final Future<_Fields> Function(Object) _exchange;
  final _protected = <_Target>{};
  final _uncertain = <_Target>{};
  Map<_Target, String> _saved = {};
  String? _generation;

  String _token(_Fields reply) {
    if (reply['failed'] == true && reply['io'] == true) throw DraftFailure.io;
    final token = reply['generation'];
    if (reply.containsKey('failed') ||
        token is! String ||
        !isEndpointId(token) ||
        token == _generation) {
      throw DraftFailure.stale;
    }
    return token;
  }

  // Reuse the exact chat and Notes codecs. Keep the key inside the body
  // too: a misplaced copy must never settle a different editor.
  static _Fields _decodeEntry(
    _Target target,
    _Fields fields,
    Map<String, _ChatDrafts> chats,
    Map<String, _Draft> notes, {
    bool linked = false,
  }) {
    final (chat, document) = target;
    if (fields['chat'] != chat) throw const FormatException();
    if (document.isEmpty) {
      fields.remove('chat');
      final drafts = NetworkDraftStorage._readChat(
        chat,
        fields,
        linked: linked,
      );
      chats[chat] = drafts;
      return _chatEntries({chat: drafts}).single;
    }
    if (fields['id'] != document) throw const FormatException();
    final draft = _readDraft(fields);
    notes[noteLink(chat, document)] = draft;
    return draft.encode();
  }

  @override
  Future<DraftBook> open(DraftProfile profile) async {
    if (profile.simulated ||
        profile.remoteEndpoint != null ||
        !isEndpointId(profile.networkId ?? '') ||
        !isEndpointId(profile.localEndpoint ?? '') ||
        _generation != null) {
      throw DraftFailure.identity;
    }
    final reply = await _exchange('read');
    final generation = _token(reply);
    final seen = <_Target>{};
    final chats = <String, _ChatDrafts>{};
    final notes = <String, _Draft>{};
    final damaged = <_Target>{};
    for (final entry in _take<List<Object?>>(reply, 'entries')) {
      if (entry case [
        final String chat,
        final String document,
        final String body,
      ]) {
        final target = (chat, document);
        if (chat.isEmpty || !seen.add(target)) throw DraftFailure.invalid;
        // Malformed transport fails the read. A bad body in a valid batch
        // is local to that target and is never implicitly removed.
        final bytes = base64Decode(body);
        try {
          var fields = _require<_Fields>(_json(utf8.decode(bytes)));
          var linked = false;
          if (fields case {'required': [String kind], 'copy': String copy}
              when fields.length == 2 &&
                  (kind == 'linkedDraft' ||
                      kind == 'linkedNote' && document.isNotEmpty)) {
            fields = _require<_Fields>(_json(utf8.decode(base64Decode(copy))));
            linked = true;
          }
          final required = fields['required'];
          if (fields.containsKey('required') &&
              (required is! List<Object?> || required.isNotEmpty)) {
            _protected.add(target);
            continue;
          }
          final restored = _decodeEntry(
            target,
            fields,
            chats,
            notes,
            linked: linked,
          );
          if (linked && document.isNotEmpty) {
            final key = noteLink(chat, document);
            final original = notes[key]!;
            final local = original.apart();
            if (original.note.sent case final pending?
                when !local.note.kept.contains(pending.text)) {
              local.note.kept.insert(0, pending.text);
            }
            notes[key] = local;
          }
          _saved[target] = linked ? utf8.decode(bytes) : jsonEncode(restored);
        } on FormatException {
          damaged.add(target);
        }
      } else {
        throw DraftFailure.invalid;
      }
    }
    _generation = generation;
    return DraftBook._(notes, chats, damaged, _protected);
  }

  @override
  Future<void> replace(DraftCheckpoint checkpoint) async {
    final generation = _generation;
    if (generation == null) throw DraftFailure.identity;
    final next = <_Target, String>{};
    final changes = <List<String?>>[];
    void put(_Fields entry, String document) {
      final chat = _text(entry['chat']);
      final target = (chat, document);
      if (_protected.contains(target)) return;
      if (next.containsKey(target)) {
        throw DraftFailure.invalid;
      }
      final body = jsonEncode(entry);
      if (!_uncertain.contains(target) && _saved[target] == body) {
        next[target] = body;
        return;
      }
      final check = _decodeEntry(
        target,
        _require<_Fields>(_json(body)),
        {},
        {},
      );
      // The codec places extension keys first. Compare every value before
      // normalising that order, including the distinction between absent
      // fields and explicit nulls.
      if (check.length != entry.length ||
          !entry.keys.every(check.containsKey) ||
          jsonEncode({for (final key in entry.keys) key: check[key]}) != body) {
        throw DraftFailure.invalid;
      }
      final encoded = next[target] = jsonEncode(check);
      if (_uncertain.contains(target) || _saved[target] != encoded) {
        changes.add([chat, document, base64Encode(utf8.encode(encoded))]);
      }
    }

    try {
      for (final chat in checkpoint.chats) {
        put(chat, '');
      }
      for (final note in checkpoint.notes) {
        final document = _text(note['id']);
        if (document.isEmpty) throw DraftFailure.invalid;
        put(note, document);
      }
    } on Object {
      throw DraftFailure.invalid;
    }
    for (final target in {..._saved.keys, ..._uncertain}) {
      if (!next.containsKey(target)) changes.add([target.$1, target.$2, null]);
    }
    if (changes.isEmpty) return;
    final reply = await _exchange({
      'save': {'generation': generation, 'changes': changes},
    });
    if (reply['failed'] == true && reply['full'] == true) {
      // Either side of commit can fail. Even an edit reverted to the
      // acknowledged text may need to overwrite the interrupted save.
      _generation = _token({'generation': reply['generation']});
      for (final change in changes) {
        _uncertain.add((change[0]!, change[1]!));
      }
      throw DraftFailure.full;
    }
    _generation = _token(reply);
    _uncertain.clear();
    _saved = next;
  }

  @override
  String setAside() => throw DraftFailure.invalid;

  @override
  void close() => _generation = null;
}
