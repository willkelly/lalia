part of 'model.dart';

/// Edit or delete one of our own messages. It stays open until the node has
/// answered, so a refusal loses no text.
class PostDialog extends Dialog {
  const PostDialog(
    this.chat,
    this.msg, {
    required this.delete,
    required this.text,
    required this.base,
    this.action,
    this.sent,
    this.error,
  });
  final String chat;

  /// [UiState.messageId] of the post the person saw.
  final String msg;
  final bool delete;
  final String text;

  /// What the message said when the person last saw it here.
  final String base;

  /// The ID of this change. Asking again with it cannot change the message
  /// twice, also with another text: see [Snapshot.answersActions].
  final String? action;
  final int? sent;
  final String? error;

  bool get changed => !delete && text != base;

  PostDialog _next({
    String? text,
    String? base,
    String? action,
    int? sent,
    String? error,
  }) => PostDialog(
    chat,
    msg,
    delete: delete,
    text: text ?? this.text,
    base: base ?? this.base,
    action: action,
    sent: sent,
    error: error,
  );

  PostDialog _refused(String error) => _next(action: action, error: error);

  @override
  Map<String, Object?> toJson() => {
    'dialog': delete ? 'delete-post' : 'edit-post',
    'chat': chat,
    'msg': msg,
    'text': text,
    'base': base,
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

extension SavedEdits on UiState {
  /// The message, also when it is deleted.
  Row? _held(String chat, String msg) =>
      core.rows.where((r) => r.chat == chat && r.eventId == msg).firstOrNull;

  bool _deleted(String chat, String msg) => _held(chat, msg)?.gap == 'deleted';

  /// Why a choice for a message can do nothing now. A menu stays open while
  /// its message changes, so the person can choose what was possible before.
  String? _refuses(String chat, String msg, bool Function(Row) can) {
    if (_message(chat, msg) case final row? when can(row)) return null;
    return _deleted(chat, msg)
        ? 'This message was deleted.'
        : 'This is no longer possible for this message.';
  }

  Map<EditKey, EditDraft> get unsavedEdits => {
    ...edits,
    if (dialog case final PostDialog d when d.changed)
      (d.chat, d.msg): (
        text: d.text,
        base: _fingerprint(d.base),
        action: d.action,
      ),
  };

  /// Go on with an edit from before the restart when its message is on the
  /// screen.
  void resumeEdits() {
    for (final MapEntry(:key, value: edit) in edits.entries.toList()) {
      final (chat, msg) = key;
      final row = _held(chat, msg);
      if (row == null) continue;
      if (row.gap == 'deleted') {
        // There is nothing left to change, but the text is not lost.
        final end = edit.text.length;
        conv(chat).copies.add((
          draft: (text: edit.text, quote: null, base: end, extent: end),
          legacyQuote: false,
          postId: null,
          tail: const [],
          rename: null,
        ));
        edits.remove(key);
      } else if (row.text == edit.text) {
        edits.remove(key);
      } else if (dialog == null && canChange(row)) {
        // Another text than the one that the person saw is shown first.
        dialog = PostDialog(
          chat,
          msg,
          delete: false,
          text: edit.text,
          base: _fingerprint(row.text) == edit.base ? row.text : '',
          action: edit.action,
        );
        edits.remove(key);
      }
    }
  }
}

sealed class PostEvent extends UiEvent {
  const PostEvent();
}

class OpenPost extends PostEvent {
  const OpenPost(this.chat, this.msg, {required this.delete});
  final String chat;
  final String msg;
  final bool delete;
}

class PostTextChanged extends PostEvent {
  const PostTextChanged(this.text);
  final String text;
}

class SavePost extends PostEvent {
  const SavePost();
}

/// Give up the changed text. Nothing else does: see [_closePost].
class DiscardPost extends PostEvent {
  const DiscardPost();
}

/// Escape, the close button or a click beside the dialog. None of them may
/// take a text that the person has changed, or hide an answer to come.
void _closePost(UiState s, PostDialog d) {
  if (d.sent != null) return;
  s.dialog = d.changed ? d._refused('Save this text or discard it.') : null;
}

void _postEvent(UiState s, PostEvent event, List<Effect> effects) {
  final d = s.dialog;
  switch (event) {
    case OpenPost(:final chat, :final msg, :final delete):
      if (d != null || delete && s._deleted(chat, msg)) return;
      if (s._refuses(chat, msg, s.canChange) case final reason?) {
        s.lastError = reason;
        return;
      }
      final text = s._message(chat, msg)!.text;
      s.dialog = PostDialog(chat, msg, delete: delete, text: text, base: text);
    case PostTextChanged(:final text):
      if (d is! PostDialog || d.sent != null || text == d.text) return;
      s.dialog = d._next(text: text, action: d.action);
    case DiscardPost():
      if (d is PostDialog && d.sent == null) s.dialog = null;
    case SavePost():
      if (d is! PostDialog || d.sent != null) return;
      if (d.delete && s._deleted(d.chat, d.msg)) {
        // Done before, for example by a request whose answer was lost.
        s.dialog = null;
        return;
      }
      if (s._refuses(d.chat, d.msg, s.canChange) case final reason?) {
        s.dialog = d._refused(reason);
        return;
      }
      final row = s._message(d.chat, d.msg)!;
      // Like a new message, an edit goes out as it was typed.
      final text = d.text;
      if (!d.delete && text.trim().isEmpty) {
        s.dialog = d._refused('Write something, or delete the message.');
        return;
      }
      // Another device can have edited it since. After an answer that was
      // lost, the message can also have our own text already.
      if (row.text != d.base && (d.delete || row.text != text)) {
        s.dialog = d._next(
          text: d.delete ? row.text : null,
          base: row.text,
          action: d.action,
          error: d.delete
              ? 'This message was edited in the meantime. Delete it anyway?'
              : 'This message was edited in the meantime. Saving replaces '
                    'its new text:\n\n${row.text}',
        );
        return;
      }
      if (!d.delete && d.action == null && text == row.text) {
        s.dialog = null;
        return;
      }
      final action = d.action ?? _newId(s);
      s.dialog = d._next(action: action, sent: s.nextSeq);
      _send(
        s,
        effects,
        d.delete
            ? Command.withdrawPost(chat: d.chat, msg: d.msg, opid: action)
            : Command.editPost(
                chat: d.chat,
                msg: d.msg,
                text: text,
                opid: action,
              ),
      );
  }
}
