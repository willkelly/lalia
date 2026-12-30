part of 'model.dart';

typedef Draft = ({String text, String? quote, int base, int extent});

/// One in-flight name change. Editing detaches the draft, but the command
/// still owns its receipt and blocks another rename until it settles.
final class PendingRename {
  PendingRename(this.seq, this.chat, this.name);
  final int seq;
  final String chat;
  final String name;
}

/// Keep the submission identity and opaque checkpoint extensions with the
/// actual copy, even when several copies have exactly the same text.
typedef DraftCopy = ({
  Draft draft,
  bool legacyQuote,
  String? postId,
  List<Object?> tail,
  // Session-only. Unlike the text, this identifies one particular draft
  // even when it moves behind another copy while the receipt is in flight.
  PendingRename? rename,
});

extension DraftReceipt on DraftCopy {
  DraftCopy withRename(PendingRename? request, {bool confirmed = false}) => (
    draft: confirmed
        ? (text: '', quote: draft.quote, base: 0, extent: 0)
        : draft,
    legacyQuote: legacyQuote,
    postId: postId,
    tail: tail,
    rename: request,
  );
}

enum ReplyPause {
  legacy('Choose the original message again', 'Choose'),
  readOnly('Read-only', 'Paused'),
  disabled('Replies disabled', 'Blocked'),
  missing('Original message unavailable', 'Missing');

  const ReplyPause(this.reason, this.short);
  final String reason;
  final String short;
}

/// Per-conversation session state.  It belongs to the conversation, not
/// to an item, so it survives switching, moving and closing.
class Conv {
  static const DraftCopy empty = (
    draft: (text: '', quote: null, base: 0, extent: 0),
    legacyQuote: false,
    postId: null,
    tail: [],
    rename: null,
  );
  DraftCopy _composer = empty;
  // A new directory must not retarget a command while its body is being
  // typed. A restored draft has no verified target until it is re-entered.
  String? _commandTarget;
  // Local feedback belongs to this draft, not its caret or saved copies.
  String? commandError;
  ({DraftCopy copy, String? target, int index})? _recall;

  /// Browsing history must not checkpoint a private command in this chat.
  DraftCopy get draftToSave {
    final saved = _recall?.copy;
    if (saved == null) return composer;
    // The user can select or cancel a reply while looking for a command.
    final d = saved.draft;
    return (
      draft: (text: d.text, quote: quote, base: d.base, extent: d.extent),
      legacyQuote: composer.legacyQuote,
      tail: saved.tail,
      postId: saved.postId,
      rename: saved.rename,
    );
  }

  /// The ID of a send of an earlier text of this draft that did not
  /// succeed as far as we know. The next text goes out with it, so that
  /// only one of the two can be posted. See [Snapshot.answersActions].
  String? _earlier;

  /// The message that the earlier text became, once the core has said so.
  /// The person then chooses what the new text is.
  String? sentAs;

  /// The draft with the ID that its next send must use.
  DraftCopy saved(Snapshot core) {
    final (:draft, :legacyQuote, :postId, :tail, :rename) = draftToSave;
    return (
      draft: draft,
      legacyQuote: legacyQuote,
      postId: postId ?? (core.answersActions ? _earlier : null),
      tail: tail,
      rename: rename,
    );
  }

  void _endRecall() {
    if (_recall case final saved?) {
      final earlier = _earlier;
      composer = draftToSave;
      _earlier = earlier;
      _commandTarget = saved.target;
    }
  }

  bool get awaitingName => composer.rename != null;
  DraftCopy get composer => _composer;

  /// Goes up when another message takes the place of the one in the field, as
  /// when it is sent. What is being pasted belongs to one of them.
  int message = 0;
  set composer(DraftCopy copy) {
    message++;
    _recall = null;
    _composer = copy;
    _commandTarget = null;
    commandError = null;
    _earlier = null;
    sentAs = null;
  }

  /// The text box shows this instead of the draft.
  PostEdit? editing;

  /// Ends it. A changed text goes to the other drafts, never into this one.
  void _endEdit() {
    if (editing case final e? when e.changed) {
      copies.add((
        draft: e.draft,
        legacyQuote: false,
        postId: null,
        tail: const [],
        rename: null,
      ));
    }
    editing = null;
  }

  /// What the text box shows.
  Draft get box => editing?.draft ?? composer.draft;

  final copies = <DraftCopy>[];
  Iterable<Draft> get otherDrafts => copies.map((copy) => copy.draft);

  String get draft => composer.draft.text;
  int get selBase => composer.draft.base;
  int get selExtent => composer.draft.extent;

  /// On a network this is the signed event, unless restored from an
  /// older draft. Only an explicit selection can replace a legacy ID.
  String? get quote => composer.draft.quote;
  set quote(String? value) => edit((
    text: draft,
    quote: value,
    base: selBase,
    extent: selExtent,
  ), selecting: true);

  bool get hasDraft => draft.isNotEmpty || quote != null;

  /// Whether it has anything that must not be lost.
  bool get keeps => hasDraft || copies.isNotEmpty || editing != null;

  void edit(Draft next, {bool selecting = false}) {
    if (next.text != draft) _recall = null;
    if (next.text.isEmpty) _commandTarget = null;
    final legacy = composer.legacyQuote && !selecting;
    final unchanged =
        draft == next.text &&
        quote == next.quote &&
        legacy == composer.legacyQuote;
    if (!unchanged) {
      commandError = null;
      _earlier ??= composer.postId;
      // Whoever clears the field begins something new. If the old text
      // was sent, it stands in the log.
      if (next.text.isEmpty) {
        _earlier = null;
        sentAs = null;
      }
    }
    // Replacing the leading slash of a recovered literal starts a fresh
    // draft. Escaping a pasted /msg here would publish it as channel text.
    final replacesSlash =
        !selecting &&
        draft != next.text &&
        selBase != selExtent &&
        min(selBase, selExtent) == 0;
    _composer = (
      draft:
          composer.postId != null &&
              draft.startsWith('/') &&
              !unchanged &&
              !replacesSlash
          ? _unsentDraft(next)
          : next,
      legacyQuote: legacy,
      postId: unchanged ? composer.postId : null,
      tail: composer.tail,
      rename: draft == next.text ? composer.rename : null,
    );
  }

  void _finishRename(PendingRename request, {required bool confirmed}) {
    if (composer.rename == request) {
      _composer = composer.withRename(null, confirmed: confirmed);
      return;
    }
    final i = copies.indexWhere((copy) => copy.rename == request);
    if (i < 0) return; // Edited or in preedit since the request.
    final copy = copies[i];
    if (confirmed && copy.draft.quote == null && copy.tail.isEmpty) {
      copies.removeAt(i);
    } else {
      copies[i] = copy.withRename(null, confirmed: confirmed);
    }
  }

  /// Whether the log is following the latest message.
  bool atEnd = true;

  /// The part of the chat to load, see [Command.openWindow].
  String? at;
  int? limit;

  /// The message to go to as soon as the rows around [at] are here.
  LogPosition? jump;

  /// Nobody has been at the latest message since the last jump.
  bool jumped = false;

  void toLatest() {
    atEnd = true;
    at = null;
    jump = null;
    jumped = false;
    restoreAnchor = null;
    catchUp = null;
  }

  PaneAnchor? restoreAnchor;
  String? catchUp;
  int unread = 0;

  // Furthest row reported in this log, by `endAt`, even before its receipt. Wait
  // for a newer view after failure instead of retrying on every frame.
  String? displayed;
  int? displayFailedAt;

  /// The arrival of the window that [displayed] was seen in. A late message
  /// can come to stand above it.
  int? displayedArrival;

  Conv copy() => Conv()
    ..composer = composer
    ..message = message
    .._commandTarget = _commandTarget
    ..commandError = commandError
    .._recall = _recall
    .._earlier = _earlier
    ..sentAs = sentAs
    ..editing = editing
    ..copies.addAll(copies)
    ..atEnd = atEnd
    ..at = at
    ..limit = limit
    ..jump = jump
    ..jumped = jumped
    ..restoreAnchor = restoreAnchor
    ..catchUp = catchUp
    ..displayed = displayed
    ..displayFailedAt = displayFailedAt
    ..displayedArrival = displayedArrival
    ..unread = unread;

  Map<String, Object?> toJson() => {
    'draft': draftToSave.draft.text,
    'earlier': ?_earlier,
    'sentAs': ?sentAs,
    'editing': ?editing?.toJson(),
    'commandTarget': ?(_recall == null ? _commandTarget : _recall?.target),
    'nickSeq': ?composer.rename?.seq,
    for (final (index, copy) in copies.indexed)
      if (copy.rename case final r?) 'nickCopy': [index, r.seq],
    'sel': [draftToSave.draft.base, draftToSave.draft.extent],
    'quote': quote,
    'otherDrafts': [
      for (final d in otherDrafts) [d.text, d.quote, d.base, d.extent],
    ],
    'atEnd': atEnd,
    'at': ?at,
    'limit': ?limit,
    if (jump case final to?) 'jump': [to.event, to.id],
    if (jumped) 'jumped': true,
    'unread': unread,
    'displayed': ?displayed,
    'displayFailedAt': ?displayFailedAt,
  };
}

sealed class ComposerEvent extends UiEvent {
  const ComposerEvent();
}

/// The answers to "an earlier text was already sent" ([Conv.sentAs]).
class ChangeSent extends ComposerEvent {
  const ChangeSent(this.chat);
  final String chat;
}

class SendAsNew extends ComposerEvent {
  const SendAsNew(this.chat, {this.nowMs, this.warned});
  final String chat;
  final int? nowMs;
  final Set<int>? warned;
}

/// The input method has begun a replacement, but has not committed any
/// text. Protect that editor from an outstanding command's receipt.
class DraftPreedit extends ComposerEvent {
  const DraftPreedit(this.chat);
  final String chat;
}

class DraftChanged extends ComposerEvent {
  const DraftChanged(
    this.chat,
    this.text,
    this.selBase,
    this.selExtent, {
    this.edit,
    this.replaying = false,
  });

  /// The message whose new text was typed, or null for the draft.
  final String? edit;
  final bool replaying;
  final String chat;
  final String text;
  final int selBase;
  final int selExtent;
}

class RecallCommand extends ComposerEvent {
  const RecallCommand(this.chat, {required this.older});
  final String chat;
  final bool older;
}

class Submit extends ComposerEvent {
  const Submit(this.chat, {this.nowMs, this.warned, this.offer});
  final String chat;
  final CommandOffer? offer;

  /// The composer frame at the click. A headless sender sees the current state.
  final Set<int>? warned;

  /// The wall-clock time to stamp the message with.
  final int? nowMs;
}

class NextDraft extends ComposerEvent {
  const NextDraft(this.chat);
  final String chat;
}

class RetrySend extends ComposerEvent {
  const RetrySend(this.chat, this.id, {this.eventId});
  final String chat;
  final String id;
  final String? eventId;
}

class ToggleReaction extends ComposerEvent {
  const ToggleReaction(this.chat, this.msg, this.emoji);
  final String chat;

  /// [UiState.messageId] of the post the person saw.
  final String msg;
  final String emoji;
}

class Reply extends ComposerEvent {
  const Reply(this.chat, this.msg);
  final String chat;

  /// [UiState.messageId] of the post the person saw.
  final String msg;
}

class CancelQuote extends ComposerEvent {
  const CancelQuote(this.chat);
  final String chat;
}

void _composerEvent(UiState s, ComposerEvent event, List<Effect> effects) {
  switch (event) {
    case DraftPreedit(:final chat):
      final c = s.convs[chat];
      if (c != null && c.awaitingName) {
        c._composer = c.composer.withRename(null);
      }
    case DraftChanged(
      :final chat,
      :final text,
      :final selBase,
      :final selExtent,
      :final edit,
      :final replaying,
    ):
      final c = s.convs[chat];
      if (c == null || c.editing?.msg != edit) return;
      if (c.editing case final e?) {
        if (e.sent != null) return;
        c.editing = e._typed((
          text: text,
          quote: null,
          base: selBase.clamp(0, text.length),
          extent: selExtent.clamp(0, text.length),
        ));
        return;
      }
      final previous = c.draft;
      c.edit((
        text: text,
        quote: c.quote,
        base: selBase.clamp(0, text.length),
        extent: selExtent.clamp(0, text.length),
      ));
      if (previous != c.draft) {
        final address = commandAddress(c.draft);
        if (address == null) {
          c._commandTarget = null;
        } else if (address != commandAddress(previous)) {
          c._commandTarget = replaying
              ? null
              : _commandMatches(
                  s,
                  address.name,
                  dm: address.dm,
                ).singleOrNull?.id;
        }
      }
    case RecallCommand(:final chat, :final older):
      if (!s.canRecall(chat, older: older)) return;
      final c = s.conv(chat);
      final saved =
          c._recall ?? (copy: c.composer, target: c._commandTarget, index: -1);
      final index = saved.index + (older ? 1 : -1);
      if (index < 0) return c._endRecall();
      if (index >= s._commands.length) return;
      final entry = s._commands[s._commands.length - 1 - index];
      final end = entry.text.length;
      c.edit((text: entry.text, quote: c.quote, base: end, extent: end));
      c._commandTarget = entry.target;
      c._recall = (copy: saved.copy, target: saved.target, index: index);
    case NextDraft(:final chat):
      final c = s.convs[chat];
      if (c == null ||
          c.otherDrafts.isEmpty ||
          c.editing != null ||
          !s.isOpen(chat) ||
          s.drawerOpen ||
          s.dialog != null ||
          s.jump != null) {
        return;
      }
      c._endRecall();
      if (c.hasDraft || c.composer.tail.isNotEmpty) {
        c.copies.add(c.saved(s.core));
      }
      c.composer = c.copies.removeAt(0);
      _focus(s, chat);
    case Submit(:final chat, :final nowMs, :final warned):
      if (event.offer != null && event.offer != s.offerFor(chat)) {
        s.convs[chat]?.commandError = _changedCommand;
        return;
      }
      if (s.convs[chat]?.editing != null) {
        return _saveEdit(s, effects, chat);
      }
      _submitChat(
        s,
        effects,
        chat,
        nowMs,
        warned ?? s.placeWarnings(chat),
        offer: event.offer,
      );
    case ChangeSent(:final chat):
      final c = s.convs[chat];
      final sent = c?.sentAs;
      if (s.dialog != null || sent == null || c?.editing != null) return;
      if (s._refusesEdit(chat, sent) case final reason?) {
        s.lastError = reason;
        return;
      }
      // The text moves from the draft into the edit.
      c!.editing = PostEdit(
        sent,
        draft: _atEnd(c.draft),
        seen: _fingerprint(s._message(chat, sent)!.text),
      );
      c.composer = Conv.empty;
      _focus(s, chat);
    case SendAsNew(:final chat, :final nowMs, :final warned):
      final c = s.convs[chat];
      if (c == null || c.sentAs == null) return;
      final (:draft, :legacyQuote, postId: _, :tail, :rename) = c.composer;
      c.composer = (
        draft: c.composer.postId == null ? draft : _unsentDraft(draft),
        legacyQuote: legacyQuote,
        postId: null,
        tail: tail,
        rename: rename,
      );
      _submitChat(s, effects, chat, nowMs, warned ?? s.placeWarnings(chat));
    case RetrySend():
      _retrySend(s, effects, event);
    case ToggleReaction(:final chat, :final msg, :final emoji):
      if (s._refuses(chat, msg, s.canReact) case final reason?) {
        s.lastError = reason;
        return;
      }
      final want = !s.reacted(chat, msg, emoji);
      s.reacting[s.nextSeq] = PendingReact(chat, msg, emoji, want);
      _send(
        s,
        effects,
        Command.react(
          chat: chat,
          msg: msg,
          emoji: emoji,
          want: want,
          opid: _newId(s),
        ),
      );
    case Reply(:final chat, :final msg):
      bool can(Row row) => s.canReply(row) && s.place(chat) != null;
      if (s._refuses(chat, msg, can) case final reason?) {
        s.lastError = reason;
        return;
      }
      _focus(s, chat);
      if (s._leaveEdit(chat)) s.convs[chat]?.quote = msg;
    case CancelQuote(:final chat):
      s.convs[chat]?.quote = null;
  }
}
