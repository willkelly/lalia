part of 'model.dart';

const _commandLimit = 1000;

bool _fitsHistory(RecalledCommand entry) =>
    utf8.encode(entry.text).length <= 32 * 1024 &&
    (entry.target == null || utf8.encode(entry.target!).length <= 256);

List<RecalledCommand> _restoreCommands(List<RecalledCommand> history) {
  final entries = <RecalledCommand>[];
  for (final entry in history.reversed) {
    if (entries.lastOrNull == entry || !_fitsHistory(entry)) continue;
    final command = parseCommand(entry.text);
    if (command is PlainText || command is InvalidCommand) continue;
    entries.add(entry);
    if (entries.length == _commandLimit) break;
  }
  return List.unmodifiable(entries.reversed);
}

String _commandHelp(
  String? topic, {
  required bool nick,
  required bool polls,
  required Iterable<CommandRecipient> commands,
}) {
  final descriptions = {
    'reply': 'Reply to the selected message.',
    'msg':
        'Send a direct message. Quote names with spaces: '
        '/msg "Sam Lee" hello',
    'join': 'Open a listed channel.',
    'query': 'Open a direct chat by name or account ID.',
    'nick': !nick
        ? 'Not in this version yet.'
        : 'Change your public name across this network from the device '
              'holding your account root. Previous names remain in signed history.',
    'help': 'Show all commands or help for one command.',
    'me': 'Post an action as plain text, like * waves.',
    'poll': !polls
        ? 'Not in this version yet.'
        : 'Ask a question with choices to pick from.',
  };
  return [
    for (final MapEntry(:key, :value) in commandUsage.entries)
      if (topic == key || topic == null && (polls || key != 'poll'))
        '$value — ${descriptions[key]}',
    for (final c in commands)
      if (topic == null || topic == c.copy.command)
        '/${c.copy.command} TEXT — ${c.post ? 'Posts as you' : 'Private result'} from ${c.copy.name} (${c.copy.publisher}).',
    if (topic == null) 'Start with // to send a literal slash.',
  ].join('\n\n');
}

// Only the current directory can supply a destination. A whole name and
// a whole ID have equal standing: a collision must never pick a recipient.
Iterable<Chat> _commandMatches(UiState s, String target, {required bool dm}) {
  final prefix = dm ? '@' : '#';
  String key(String text) =>
      (text.startsWith(prefix) ? text.substring(1) : text).toLowerCase();

  final wanted = key(target);
  if (dm && s.core.directMessages) {
    if (wanted.isEmpty) return const [];
    // Account IDs and the names shown in Members have equal standing.
    // An actual leading @ in a name can also collide with a prefix.
    final literal = target.toLowerCase();
    bool matches(String endpoint) {
      final lower = s.networkName(endpoint)?.toLowerCase();
      return lower == wanted || lower == literal;
    }

    return [
      for (final MapEntry(key: account, value: endpoint)
          in s._activeAccounts.entries)
        if (account == wanted || matches(endpoint)) s._directChat('@$account'),
    ];
  }
  return s.core.chats.where(
    (c) =>
        c.kind == (dm ? 'dm' : 'channel') &&
        wanted.isNotEmpty &&
        (key(c.id) == wanted || key(c.name) == wanted),
  );
}

String? _commandChat(
  UiState s,
  Conv source,
  String target, {
  required bool dm,
}) {
  final matches = _commandMatches(s, target, dm: dm);
  final chat = matches.singleOrNull;
  final member = dm && s.core.directMessages;
  if (chat != null &&
      (member
          ? s.canMessage(chat.id.substring(1))
          : s.core.chats.where((c) => c.id == chat.id).singleOrNull != null)) {
    if (chat.id != source._commandTarget) {
      source.commandError =
          'Check the destination. Re-enter the name or use its ID.';
      return null;
    }
    return chat.id;
  }
  if (member && chat != null) {
    source.commandError = s.core.dmBlocked(chat.id.substring(1))
        ? '${s.blockLabel(chat.id.substring(1))}. Check Members.'
        : 'Choose another member to message.';
    return null;
  }
  final kind = member
      ? 'member'
      : dm
      ? 'direct chat'
      : 'channel';
  source.commandError = matches.isEmpty
      ? 'No listed $kind matches that name or ID.'
      : 'That $kind is ambiguous. Use a unique name or ID.';
  return null;
}

/// Once a submission loses its post ID, Submit will parse the draft again.
/// Escape literal slashes at that boundary, never in a signed post's text.
Draft _unsentDraft(Draft draft) => draft.text.startsWith('/')
    ? (
        text: '/${draft.text}',
        quote: draft.quote,
        base: draft.base + 1,
        extent: draft.extent + 1,
      )
    : draft;

void _retrySend(UiState s, List<Effect> effects, RetrySend retry) {
  final row = s.row(retry.chat, retry.id);
  if (row == null ||
      !s.canRetry(row) ||
      s.core.networkId != null && retry.eventId != row.eventId) {
    return;
  }
  if (s.isDirect(row.chat)) {
    if (s.coreStopped != null || s.dialog != null || s.savingCouriers) return;
    if (s._needsDisclosure) {
      s.courierError = null;
      s.dialog = CourierDialog(s.memberScope, retry: retry);
      return;
    }
  }
  _send(s, effects, Command.retry(chat: row.chat, id: row.id));
}

/// Asks for a file at [name], a path, or for the [bytes] of what is no file.
void _addFile(
  UiState s,
  List<Effect> effects,
  String chat,
  String name, {
  Uint8List? bytes,
  bool original = false,
}) {
  s.adding[s.nextSeq] = (chat: chat, path: name);
  _send(
    s,
    effects,
    bytes == null
        ? Command.addFile(chat, name, original: original)
        : Command.addPicture(chat, name, bytes),
  );
}

void _submitChat(
  UiState s,
  List<Effect> effects,
  String chat,
  int? nowMs,
  Set<int> warned, {
  CommandOffer? offer,
}) {
  final c = s.convs[chat];
  if (c == null || !s.canSubmit(chat)) return;
  s._forgetRefusals(chat);
  c.commandError = null;
  // An overtaken refusal can return the draft after the push that
  // already showed its signed post. Never retry that as a new post.
  final match = s.core.matchPost(chat, c.composer);
  if (match == _PostMatch.undeliverable) {
    c.commandError = 'Delivery uncertain. This message cannot be retried.';
    return;
  }
  if (match == _PostMatch.confirmed) {
    c.composer = Conv.empty;
    return;
  }

  final command = c.composer.postId == null
      ? s._parseHere(chat, c.draft)
      : PlainText(c.draft);
  if (s.hasCommand(chat) && command is! PrivateCommand) s.privateCard = null;

  // Record once on local acceptance, never on a later receipt or retry.
  void remember() {
    if (command is PlainText) return;
    c._recall = null;
    final entry = (text: wellFormed(c.draft), target: c._commandTarget);
    if (s._commands.lastOrNull == entry || !_fitsHistory(entry)) return;
    s._commands = List.unmodifiable([
      ...s._commands.skip(s._commands.length == _commandLimit ? 1 : 0),
      entry,
    ]);
    if (s._saveCommands == true) {
      s._savingCommands.add(s.nextSeq);
      _send(s, effects, Command.rememberCommand(entry));
    }
  }

  var destination = chat;
  final String body;
  switch (command) {
    case PrivateCommand():
      s._submitPrivate(chat, c, command, offer);
      return;
    case InvalidCommand(:final message):
      c.commandError = message;
      return;
    case NickCommand(:final name):
      if (s._renaming case final pending?) {
        if (pending.chat != chat || pending.name != name) {
          c.commandError = 'A name change is already pending.';
        }
        return;
      }
      if (!s.core.canSetSelfName || !s.canSendText(chat)) {
        c.commandError =
            s.core.networkReadOnly ??
            (s.core.networkId == null
                ? 'Changing your name requires a network.'
                : !s.core.accountSetup
                ? 'Changing your name is not in this version yet.'
                : !s.canSendText(chat)
                ? 'Change your name from a writable conversation.'
                : 'Use the device holding your account root to change your name.');
      } else if (!validAccountName(name)) {
        c.commandError =
            'Use up to 128 UTF-8 bytes and single spaces between words.';
      } else {
        s._renaming = PendingRename(s.nextSeq, chat, name);
        c._composer = c.composer.withRename(s._renaming);
        _send(s, effects, Command.setSelfName(name));
        remember();
      }
      return;
    case HelpCommand(command: final topic):
      remember();
      s.dialog = StatusDialog(
        _commandHelp(
          topic,
          nick: s.core.accountSetup || s.core.networkId == null,
          polls: s.core.polls,
          commands: s.commandsIn(chat),
        ),
        commandHelp: true,
        showChatKeys: topic == null,
      );
      c.edit((text: '', quote: c.quote, base: 0, extent: 0));
      return;
    case PollCommand(:final question):
      if (!s.canAsk(chat)) {
        c.commandError =
            s.core.networkReadOnly ?? 'You cannot create a poll in this chat.';
        return;
      }
      if (s.dialog != null) return;
      final poll = PollDialog(chat, question: question);
      if (question.isNotEmpty && s.aside.containsKey(poll.form)) {
        c.commandError =
            'Another poll waits here. Open it with /poll, '
            'and create or discard it first.';
        return;
      }
      remember();
      s.dialog = poll;
      c.edit((text: '', quote: c.quote, base: 0, extent: 0));
      return;
    case JoinCommand(channel: final name) || QueryCommand(target: final name):
      final id = _commandChat(s, c, name, dm: command is QueryCommand);
      if (id == null) return;
      remember();
      c.edit((text: '', quote: c.quote, base: 0, extent: 0));
      _select(s, id, beside: false);
      return;
    case MsgCommand(:final target, :final text):
      if (c.quote != null) {
        c.commandError = 'Cancel the selected reply before /msg.';
        return;
      }
      final id = _commandChat(s, c, target, dm: true);
      if (id == null) return;
      if (!s.canSendText(id)) {
        c.commandError = 'That direct chat is read-only.';
        return;
      }
      destination = id;
      body = text;
    case ReplyCommand(:final text):
      if (s.replyTarget(chat, c.quote) == null) {
        c.commandError = 'Select a message to reply to first.';
        return;
      }
      body = text;
    case MeCommand(:final text):
      body = '* $text';
    case PlainText(:final text):
      body = text;
  }

  // Check the source too, even when /msg names a writable conversation.
  if (!s.canPostDraft(chat)) {
    c.commandError = s.isDiscord(chat)
        ? 'Discord channels are incoming only.'
        : s.core.networkReadOnly ??
              s.replyPause(chat, c.composer)?.reason ??
              s.filesPause(chat) ??
              (s.overTextLimit(chat)
                  ? networkTextTooLong
                  : 'This conversation is read-only.');
    return;
  }

  if (s.isDirect(destination)) {
    if (s.savingCouriers) {
      c.commandError = 'Wait for the courier settings to finish saving.';
      return;
    }
    if (s._needsDisclosure) {
      s.courierError = null;
      s.dialog = CourierDialog(
        s.memberScope,
        post: (
          source: chat,
          draft: c.composer,
          destination: destination,
          nowMs: nowMs,
          warned: warned,
        ),
      );
      return;
    }
  }

  // Keep the submission with its destination, independent of whatever
  // draft or reply is already there. A refusal goes back to that chat.
  if (command is MsgCommand) {
    _select(s, destination, beside: false);
  }
  final known = s.core.answersActions && destination == chat
      ? c.composer.postId ?? c._earlier
      : null;
  // The person has not chosen yet what this text is.
  if (known != null && c.sentAs != null) return;
  final retry = known ?? (match.retryable ? c.composer.postId : null);
  final id = retry ?? _newPostId(s, destination);
  final end = body.length;
  final draft = (text: body, quote: c.quote, base: end, extent: end);
  final paired = s.core.networkId == null;
  final files = destination == chat ? s.waitingFiles(chat) : const <FileUse>[];
  final reading = destination == chat
      ? s.readingFiles(chat)
      : const <MapEntry<int, AddingFile>>[];
  s.pending[s.nextSeq] = PendingSubmit(
    destination,
    id,
    (
      draft: paired ? _unsentDraft(draft) : draft,
      legacyQuote: false,
      postId: paired ? null : id,
      tail: c.composer.tail,
      rename: null,
    ),
    retry: retry != null,
    files: [
      for (final use in files)
        (name: use.file.name, number: use.part, asked: null),
      for (final MapEntry(:key, value: file) in reading)
        (name: splitPath(file.path).$2, number: null, asked: key),
    ],
  );
  _send(
    s,
    effects,
    Command.submit(
      chat: destination,
      id: id,
      text: wellFormed(body),
      reply: c.quote,
      ts: nowMs,
      files: {for (final use in files) use.part: use.file},
      reading: [for (final file in reading) file.key],
      warned: destination == chat ? warned : const {},
    ),
  );
  remember();
  c.composer = Conv.empty;
  // Whoever sends sees it, however far back they were reading.
  s.conv(destination).toLatest();
}
