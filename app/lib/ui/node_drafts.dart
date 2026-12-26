part of 'drafts.dart';

// The core wants one ID for every draft. A text that was never sent has
// none, and must not look as if it had been sent.
const _unsent = 'unsent-';

/// A separator before the texts that were put aside. The box was
/// empty if nothing comes before it, also when the core has just removed
/// what stood there because its message is saved. Its own text is no draft: it
/// names the files of the chat that were still being read, if there are any.
/// bd0c2e06a and 048abe7f4 skip the names; 0264c7482 may show them as text but must open and keep every draft.
const _putAside = '${_unsent}aside';

/// The drafts of the new node, in the core's own store. The core removes a
/// draft together with saving its message, so none is sent twice.
class NodeDraftStorage implements DraftWriter {
  NodeDraftStorage(this.store);
  final DraftStore store;
  final _written = <String, List<SavedDraft>>{};

  @override
  Future<DraftBook> open(DraftProfile profile) async {
    final chats = <String, _ChatDrafts>{};
    final edits = <EditKey, EditDraft>{};
    for (final d in await _io(store.loadDrafts)) {
      (_written[d.chat] ??= []).add(d);
      if (d.action == _putAside) {
        final chat = chats[d.chat] ??= _ChatDrafts({}, [
          Conv.empty,
        ], readIds: {});
        if (d.text.isNotEmpty) chat.extra[_unread] = _decoded(d.text);
        continue;
      }
      final action = d.action.startsWith(_unsent) ? null : d.action;
      if (d.base case final base?) {
        edits[(d.chat, d.item!)] = (text: d.text, base: base, action: action);
        continue;
      }
      final end = d.text.length;
      (chats[d.chat] ??= _ChatDrafts({}, [], readIds: {})).copies.add((
        draft: (text: d.text, quote: d.item, base: end, extent: end),
        legacyQuote: false,
        postId: action,
        tail: const [],
        rename: null,
      ));
      if (action != null) chats[d.chat]!.readIds.add(action);
    }
    return DraftBook._(chats, const {}, const {}, edits);
  }

  @override
  Future<void> replace(DraftCheckpoint checkpoint) async {
    final lists = <String, List<SavedDraft>>{};
    void add(String chat, String? item, String? id, String text, String? base) {
      final list = lists[chat] ??= [];
      final action = id ?? '$_unsent${list.length}';
      list.add((
        chat: chat,
        item: item,
        action: action,
        text: text,
        base: base,
      ));
    }

    for (final entry in checkpoint.chats) {
      final data = {...entry};
      final chat = _text(data.remove('chat'));
      final names = _unreadIn(data);
      final unread = names.isEmpty ? '' : jsonEncode(names);
      final copies = NetworkDraftStorage._readChat(chat, data).copies;
      for (final (i, copy) in copies.indexed) {
        if (i == 1) add(chat, null, _putAside, unread, null);
        final d = copy.draft;
        if (d.text.isEmpty && d.quote == null) continue;
        add(chat, d.quote, copy.postId, d.text, null);
      }
      if (copies.length == 1 && unread.isNotEmpty) {
        add(chat, null, _putAside, unread, null);
      }
    }
    for (final MapEntry(key: (chat, msg), value: edit)
        in checkpoint.edits.entries) {
      add(chat, msg, edit.action, edit.text, edit.base);
    }
    for (final chat in {..._written.keys, ...lists.keys}) {
      final list = lists[chat] ?? const [];
      if (listEquals(_written[chat] ?? const [], list)) continue;
      await _io(() => store.saveDrafts(chat, list));
      _written[chat] = list;
    }
  }

  /// Another version may have written something else there.
  static Object? _decoded(String text) {
    try {
      return jsonDecode(text);
    } on FormatException {
      return null;
    }
  }

  static Future<T> _io<T>(Future<T> Function() action) async {
    try {
      return await action();
    } on Object {
      throw DraftFailure.storage;
    }
  }

  @override
  String setAside() => throw DraftFailure.storage;

  @override
  void close() {}
}
