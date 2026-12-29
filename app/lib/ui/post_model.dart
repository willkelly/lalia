part of 'model.dart';

/// Asks before one of our own messages is deleted. It stays open until the
/// node has answered.
class PostDialog extends Dialog {
  const PostDialog(
    this.chat,
    this.msg, {
    required this.text,
    required this.forGood,
    this.action,
    this.sent,
    this.error,
  });
  final String chat;

  /// [UiState.messageId] of the post the person saw.
  final String msg;
  final bool forGood;

  /// What the message said when the person last saw it here.
  final String text;

  /// The ID of this change. Asking again with it cannot delete twice.
  final String? action;
  final int? sent;
  final String? error;

  PostDialog _refused(String error, {String? text}) => PostDialog(
    chat,
    msg,
    text: text ?? this.text,
    forGood: forGood,
    action: action,
    error: error,
  );

  @override
  Map<String, Object?> toJson() => {
    'dialog': 'delete-post',
    if (forGood) 'for_good': true,
    'chat': chat,
    'msg': msg,
    'text': text,
    'action': ?action,
    'sent': ?sent,
    'error': ?error,
  };
}

typedef EditKey = (String chat, String msg);

/// The changed text of a message that is not saved. [base] is a fingerprint
/// of what the message said when the person last saw it.
typedef EditDraft = ({String text, String base, String? action});

String _fingerprint(String text) =>
    sha256.convert(utf8.encode(text)).toString();

/// A new text for one of our own messages. While a chat has one, its text box
/// shows it instead of the draft: `doc/design/app-layer.md`.
final class PostEdit {
  PostEdit(
    this.msg, {
    required this.draft,
    required this.seen,
    this.action,
    this.sent,
    this.error,
  });

  /// [UiState.messageId] of the post the person saw.
  final String msg;
  final Draft draft;

  /// A fingerprint of what the message said when the person last saw it.
  final String seen;

  /// The ID of this change. Asking again with it cannot change the message
  /// twice, also with another text: see [Snapshot.answersActions].
  final String? action;
  final int? sent;
  final String? error;

  late final bool changed = _fingerprint(draft.text) != seen;

  PostEdit _typed(Draft draft) => PostEdit(
    msg,
    draft: draft,
    seen: seen,
    action: action,
    error: draft.text == this.draft.text ? error : null,
  );

  /// With a new [seen] nothing was saved, and the next attempt is a change of
  /// its own.
  PostEdit _refused(String error, {String? seen}) => PostEdit(
    msg,
    draft: draft,
    seen: seen ?? this.seen,
    action: seen == null ? action : null,
    sent: null,
    error: error,
  );

  Map<String, Object?> toJson() => {
    'msg': msg,
    'text': draft.text,
    'sel': [draft.base, draft.extent],
    'seen': seen,
    'action': ?action,
    'sent': ?sent,
    'error': ?error,
  };
}

Draft _atEnd(String text) =>
    (text: text, quote: null, base: text.length, extent: text.length);

const _editFirst = 'Save or cancel this edit first.';
const _whileSaving =
    'Nothing was taken while the edit was being saved. Try again.';

extension SavedEdits on UiState {
  /// What the message says now, also when it is outside the loaded part.
  ({String text, bool deleted})? _says(String chat, String msg) {
    final row = core.rows
        .where((r) => r.chat == chat && r.eventId == msg)
        .firstOrNull;
    if (row == null) return core.editedMessage(chat, msg);
    return (text: row.text, deleted: row.gap == 'deleted');
  }

  // The menu or question was opened on a real line. Only a complete window
  // proves that the line has gone: scrolling it off the page does not.
  bool _deleted(String chat, String msg) {
    if (_says(chat, msg) case final now?) return now.deleted;
    final part = core.loadedPart(chat);
    return part != null &&
        !part.hasOlder &&
        !part.hasNewer &&
        !part.badPlace &&
        part.failure == null &&
        part.prepared == null &&
        listed(chat) &&
        !loading(chat) &&
        !core.rows.any((r) => r.chat == chat && r.id == msg);
  }

  /// Why a choice for a message can do nothing now. A menu stays open while
  /// its message changes, so the person can choose what was possible before.
  String? _refuses(String chat, String msg, bool Function(Row) can) {
    if (_message(chat, msg) case final row? when can(row)) return null;
    return _deleted(chat, msg)
        ? 'This message was deleted.'
        : 'This is no longer possible for this message.';
  }

  String? _refusesEdit(String chat, String msg) {
    final row = _message(chat, msg);
    return row != null && canChange(row) && !canEdit(row)
        ? 'Update Lalia to edit this message.'
        : _refuses(chat, msg, canEdit);
  }

  Map<EditKey, EditDraft> get unsavedEdits => {
    ...edits,
    for (final MapEntry(key: chat, value: c) in convs.entries)
      if (c.editing case final e? when e.changed)
        (chat, e.msg): (text: e.draft.text, base: e.seen, action: e.action),
  };

  /// Whether an open edit keeps files out of the text box of [chat], and
  /// says so. They would go with the next message, not with the edited one.
  bool _editHolds(String chat) {
    final c = convs[chat];
    final e = c?.editing;
    if (e == null) return false;
    if (e.sent == null) {
      c!.editing = e._refused(_editFirst);
    } else {
      _forgetRefusals(chat);
      notTaken.add((chat: chat, text: _whileSaving, unread: null));
    }
    return true;
  }

  /// A message with files needs no words.
  bool needsText(String chat, String msg) =>
      _message(chat, msg)?.files.isEmpty ?? true;

  /// Whether the text box of [chat] is free for something else now. An
  /// unchanged edit ends for it, any other stays.
  bool _leaveEdit(String chat) {
    final c = convs[chat];
    final e = c?.editing;
    if (e == null) return true;
    if (e.sent == null && !e.changed) {
      c!.editing = null;
      return true;
    }
    if (e.sent == null) c!.editing = e._refused(_editFirst);
    return false;
  }

  /// Go on with the edits from before a restart, and end those that have
  /// nothing left to change.
  void settleEdits() {
    for (final MapEntry(key: (chat, msg), value: edit)
        in edits.entries.toList()) {
      if (!listed(chat)) continue;
      final c = convs.putIfAbsent(chat, Conv.new);
      if (c.editing != null) continue;
      c.editing = PostEdit(
        msg,
        draft: _atEnd(edit.text),
        seen: edit.base,
        action: edit.action,
      );
      edits.remove((chat, msg));
    }
    for (final MapEntry(key: chat, value: c) in convs.entries) {
      final e = c.editing;
      if (e == null || e.sent != null) continue;
      final now = _says(chat, e.msg);
      if (!listed(chat)) {
        c._endEdit();
      } else if (now?.deleted ?? false) {
        c._endEdit();
        c.commandError = e.changed
            ? 'This message was deleted. Your text is with the unsent drafts.'
            : 'This message was deleted.';
      }
    }
  }
}

sealed class PostEvent extends UiEvent {
  const PostEvent();
}

class EditPost extends PostEvent {
  const EditPost(this.chat, this.msg);
  final String chat;
  final String msg;
}

class CancelEdit extends PostEvent {
  const CancelEdit(this.chat);
  final String chat;
}

/// Asks whether the message shall be deleted.
class DeletePost extends PostEvent {
  const DeletePost(this.chat, this.msg, {required this.forGood});
  final String chat;
  final String msg;
  final bool forGood;
}

class ConfirmDelete extends PostEvent {
  const ConfirmDelete(this.question);
  final PostDialog question;
}

const _deleteChanged = 'This changed just now. Look again.';

void _postEvent(UiState s, PostEvent event, List<Effect> effects) {
  final d = s.dialog;
  switch (event) {
    case EditPost(:final chat, :final msg):
      if (d != null) return;
      final now = s.convs[chat]?.editing;
      if (now?.sent != null) return;
      if (now?.msg != msg) {
        if (s._refusesEdit(chat, msg) case final reason?) {
          s.lastError = reason;
          return;
        }
        if (s._leaveEdit(chat)) {
          final text = s._message(chat, msg)!.text;
          final c = s.convs.putIfAbsent(chat, Conv.new).._endRecall();
          c.editing = PostEdit(
            msg,
            draft: _atEnd(text),
            seen: _fingerprint(text),
          );
        }
      }
      _focus(s, chat);
    case CancelEdit(:final chat):
      final c = s.convs[chat];
      if (c?.editing?.sent == null) c?._endEdit();
    case DeletePost(:final chat, :final msg, :final forGood):
      if (d != null || s._deleted(chat, msg)) return;
      if (s._refuses(chat, msg, s.canChange) case final reason?) {
        s.lastError = reason;
        return;
      }
      final row = s._message(chat, msg)!;
      if (row.canErase != forGood) {
        s.lastError = _deleteChanged;
        return;
      }
      s.dialog = PostDialog(chat, msg, text: row.text, forGood: forGood);
    case ConfirmDelete(:final question):
      if (d is! PostDialog || d != question || d.sent != null) return;
      if (s._deleted(d.chat, d.msg)) {
        // Done before, for example by a request whose answer was lost.
        s.dialog = null;
        return;
      }
      if (s._refuses(d.chat, d.msg, s.canChange) case final reason?) {
        s.dialog = d._refused(reason);
        return;
      }
      final row = s._message(d.chat, d.msg)!;
      if (row.canErase != d.forGood) {
        s.dialog = null;
        s.lastError = _deleteChanged;
        return;
      }
      final text = row.text;
      if (text != d.text) {
        s.dialog = d._refused(
          'This message was edited in the meantime. Delete it anyway?',
          text: text,
        );
        return;
      }
      if (s.convs[d.chat] case final c? when c.editing?.msg == d.msg) {
        c._endEdit();
      }
      final action = d.action ?? _newId(s);
      s.dialog = PostDialog(
        d.chat,
        d.msg,
        text: d.text,
        forGood: d.forGood,
        action: action,
        sent: s.nextSeq,
      );
      _send(
        s,
        effects,
        Command.withdrawPost(
          chat: d.chat,
          msg: d.msg,
          opid: action,
          forGood: d.forGood,
        ),
      );
  }
}

/// Enter or Save while the text box shows an edit.
void _saveEdit(UiState s, List<Effect> effects, String chat) {
  final c = s.convs[chat];
  final e = c?.editing;
  if (e == null || !s.canSubmit(chat)) return;
  final text = e.draft.text;
  final now = s._says(chat, e.msg)?.text;
  if (text.trim().isEmpty && s.needsText(chat, e.msg)) {
    c!.editing = e._refused('Write something, or delete the message.');
  } else if (e.action == null &&
      (!e.changed || now != null && _fingerprint(now) == _fingerprint(text))) {
    c!.editing = null;
  } else {
    _sendEdit(s, effects, chat, e, e.action ?? _newId(s));
  }
}

/// Like a new message, an edit goes out as it was typed. The core says
/// whether the message still is what the person saw.
void _sendEdit(
  UiState s,
  List<Effect> effects,
  String chat,
  PostEdit e,
  String action,
) {
  s.convs[chat]!.editing = PostEdit(
    e.msg,
    draft: e.draft,
    seen: e.seen,
    action: action,
    sent: s.nextSeq,
  );
  _send(
    s,
    effects,
    Command.editPost(
      chat: chat,
      msg: e.msg,
      text: e.draft.text,
      base: e.seen,
      opid: action,
    ),
  );
}

/// Whether [snap] answers an edit.
bool _editAnswered(UiState s, int seq, Snapshot snap, List<Effect> effects) {
  for (final MapEntry(key: chat, value: c) in s.convs.entries) {
    final e = c.editing;
    if (e == null || e.sent != seq) continue;
    if (snap.alreadySent != null) {
      // An earlier text of this edit was saved. If the person has not seen
      // it, the core says so.
      _sendEdit(s, effects, chat, e, _newId(s));
    } else if (snap.errorKind == editedMeanwhile) {
      final text = s._says(chat, e.msg)?.text;
      c.editing = text == null
          ? e._refused('This message was edited in the meantime.')
          : e._refused(
              'This message was edited in the meantime. Saving replaces '
              'its new text:\n$text',
              seen: _fingerprint(text),
            );
    } else {
      c.editing = snap.error == null ? null : e._refused(snap.error!);
    }
    return true;
  }
  return false;
}
