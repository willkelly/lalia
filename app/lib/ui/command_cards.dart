part of 'model.dart';

typedef CommandRecipient = ({
  BigInt session,
  BigInt grant,
  bool post,
  String channel,
  String chat,
  ExtensionCopy copy,
});

typedef CommandOffer = ({CommandRecipient recipient, String text, int epoch});
typedef CardAnswer = ({String title, List<String> lines});
const _changedCommand = 'This changed just now. Look again.';

/// Identity is local to this submission, even for the same draft twice.
class PrivateQuestion {
  const PrivateQuestion(
    this.recipient,
    this.draft,
    this.argument, {
    this.retry = false,
  });
  final bool retry;
  final CommandRecipient recipient;
  final Draft draft;
  final String argument;
}

class PrivateCard {
  const PrivateCard(
    this.question, {
    this.answer,
    this.changed = false,
    this.refused = false,
  });
  final PrivateQuestion question;
  final CardAnswer? answer;
  final bool changed;
  // A guest can answer the first question privately even with posting on.
  final bool refused;
  bool get posting => answer == null ? question.recipient.post : refused;
}

sealed class CommandCardEvent extends UiEvent {
  const CommandCardEvent();
}

class ChooseCommand extends CommandCardEvent {
  const ChooseCommand(this.offer);
  final CommandOffer offer;
}

class CardAnswered extends CommandCardEvent {
  const CardAnswered(this.question, this.answer, {this.posted});
  final bool? posted;
  final PrivateQuestion question;
  final CardAnswer? answer;
}

class CloseCommand extends CommandCardEvent {
  const CloseCommand(this.card, this.epoch, {this.use = false});
  final PrivateCard card;
  final int epoch;
  final bool use;
}

extension ChatCommands on UiState {
  // An accepted frame may have changed the choices since the event was
  // drawn. Invalidate an old offer before handling the press itself.
  void _acceptCommands(List<CommandRecipient> next) {
    final choice = commandChoice;
    if (choice != null &&
        (!next.contains(choice) ||
            next.any(
              (c) =>
                  c.chat == choice.chat &&
                  c.copy.command == choice.copy.command &&
                  !_recipients!.contains(c),
            ))) {
      commandChoice = null;
      commandEpoch++;
    }
    _recipients = next;
  }

  Iterable<CommandRecipient> commandsIn(String chat) =>
      (_recipients ?? const <CommandRecipient>[]).where(
        (c) =>
            c.chat == chat &&
            c.copy.command != null &&
            !commandUsage.containsKey(c.copy.command),
      );

  ComposerCommand _parseHere(String chat, String draft) => parseCommand(
    draft,
    extensions: _recipients == null
        ? null
        : commandsIn(chat).map((c) => c.copy.command!),
  );

  Iterable<CommandRecipient> candidates(String chat) {
    if (_recipients == null || !hasCommand(chat)) return const [];
    final parsed = _parseHere(chat, conv(chat).draft);
    if (parsed is! PrivateCommand) return const [];
    return commandsIn(chat).where((c) => c.copy.command == parsed.word);
  }

  CommandOffer? offerFor(String chat) {
    final choice = commandChoice;
    if (choice == null || !candidates(chat).contains(choice)) return null;
    return (recipient: choice, text: conv(chat).draft, epoch: commandEpoch);
  }

  bool _focusedCommand(String chat) =>
      activeChat == chat &&
      composeChat == chat &&
      windowFocused &&
      !windowHidden &&
      canCompose(chat) &&
      !core.recoveryHold &&
      !isDirect(chat) &&
      !isDiscord(chat) &&
      listed(chat);

  bool _clearComposer(String chat) {
    final c = conv(chat);
    return c.editing == null &&
        c.quote == null &&
        c._earlier == null &&
        c.composer.postId == null &&
        c.composer.tail.isEmpty &&
        c.sentAs == null &&
        !c.awaitingName &&
        waitingFiles(chat).isEmpty &&
        readingFiles(chat).isEmpty &&
        filesPause(chat) == null &&
        !pending.values.any((p) => p.chat == chat);
  }

  void _submitPrivate(
    String chat,
    Conv c,
    PrivateCommand command,
    CommandOffer? offer,
  ) {
    if (privateCard?.posting == true &&
        privateCard!.question.draft.text == c.draft) {
      c.commandError = 'Dismiss the current answer before submitting again.';
    } else if (!_focusedCommand(chat) || !_clearComposer(chat)) {
      c.commandError =
          'Use the focused channel composer without a reply, file or pending message.';
    } else if (offer == null) {
      c.commandError = 'Choose the extension for this command.';
    } else if (offer.recipient.post && !canSendText(chat)) {
      c.commandError = 'You cannot post in this channel right now.';
    } else if (wellFormed(command.argument) != command.argument ||
        utf8.encode(command.argument).length > 1024) {
      c.commandError = 'Use up to 1,024 UTF-8 bytes after the command.';
    } else {
      privateCard = PrivateCard(
        PrivateQuestion(offer.recipient, c.composer.draft, command.argument),
      );
      commandEpoch++;
    }
  }

  bool canUseCard(PrivateCard card) {
    final q = card.question;
    final chat = q.recipient.chat;
    return card == privateCard &&
        (!card.changed || card.refused) &&
        card.answer != null &&
        _focusedCommand(chat) &&
        _clearComposer(chat) &&
        (!card.refused || canSendText(chat)) &&
        commandsIn(chat).contains(q.recipient) &&
        (card.refused || conv(chat).composer.draft == q.draft);
  }
}

void _cardEvent(UiState s, CommandCardEvent event) {
  switch (event) {
    case ChooseCommand(:final offer):
      final chat = offer.recipient.chat;
      if (offer.epoch != s.commandEpoch ||
          !s._focusedCommand(chat) ||
          s.conv(chat).draft != offer.text ||
          !s.candidates(chat).contains(offer.recipient)) {
        return;
      }
      s.commandChoice = offer.recipient;
      s.conv(chat).commandError = null;
      s.commandEpoch++;
    case CardAnswered(:final question, :final answer, :final posted):
      final card = s.privateCard;
      if (card == null || card.question != question) return;
      if (posted == true && question.recipient.post) {
        final c = s.conv(question.recipient.chat);
        // Moving the caret does not start a new draft. An edit, a reply
        // or a replacement (even with the same text) sets card.changed.
        if (!card.changed && c.draft == question.draft.text) {
          c.composer = Conv.empty;
          c.commandError = null;
        }
        s.privateCard = null;
      } else if (answer == null || posted != null && !question.recipient.post) {
        s.privateCard = null;
        s.conv(question.recipient.chat).commandError =
            'The extension could not answer.';
      } else {
        s.privateCard = PrivateCard(
          question,
          answer: answer,
          changed: card.changed,
          refused: posted == false,
        );
      }
    case CloseCommand(:final card, :final epoch, :final use):
      if (card != s.privateCard ||
          epoch != s.commandEpoch ||
          !s.windowFocused ||
          s.windowHidden ||
          s.drawerOpen ||
          s.dialog != null) {
        return;
      }
      if (use) {
        if (!s.canUseCard(card)) return;
        final q = card.question;
        if (card.refused) {
          s.privateCard = PrivateCard(
            PrivateQuestion(q.recipient, q.draft, q.argument, retry: true),
            changed: card.changed,
          );
          s.commandEpoch++;
          return;
        }
        final chat = card.question.recipient.chat;
        s.conv(chat).edit(_unsentDraft(_atEnd(card.answer!.lines.join('\n'))));
        _focus(s, chat);
      }
      s.privateCard = null;
  }
}

void _settleCommands(UiState before, UiState s, UiEvent event) {
  if (s._recipients == null) return;
  final chat = s.activeChat;
  if (chat == null ||
      s.coreStopped != null ||
      before.activeChat != chat ||
      before.core.identity != s.core.identity ||
      !s.listed(chat)) {
    if (before.activeChat != chat || before.core.identity != s.core.identity) {
      s.commandEpoch++;
    }
    s._atSlash = const [];
    s.commandChoice = null;
    s.privateCard = null;
    return;
  }
  if (before.windowFocused != s.windowFocused ||
      before.windowHidden != s.windowHidden ||
      before.dialog != s.dialog ||
      before.drawerOpen != s.drawerOpen) {
    s.commandEpoch++;
  }
  final c = s.conv(chat);
  final old = before.conv(chat);
  final changed = old.draft != c.draft || old.message != c.message;
  if (changed) s.commandEpoch++;
  final typed =
      changed &&
      event is DraftChanged &&
      !event.replaying &&
      event.chat == chat &&
      event.edit == null;
  if (!s.hasCommand(chat) || changed && !typed) {
    s._atSlash = const [];
    s.commandChoice = null;
  } else if (typed && !before.hasCommand(chat)) {
    // A package replaced while the word was incomplete needs an explicit
    // choice, even if the successor is now the only match.
    s._atSlash = before.commandsIn(chat).toList();
  }
  final candidates = s.candidates(chat);
  if (s.commandChoice != null && !candidates.contains(s.commandChoice)) {
    s.commandChoice = null;
  }
  if (typed && candidates.length == 1) {
    // Re-evaluate the old text against today's choices too. A replacement
    // during typing must never receive the rest of an existing command.
    final prior = s._parseHere(chat, old.draft);
    final sole = candidates.single;
    final original = s._atSlash.where(
      (c) => c.copy.command == sole.copy.command,
    );
    if ((prior is! PrivateCommand || prior.word != sole.copy.command) &&
        original.singleOrNull == sole) {
      s.commandChoice = sole;
    }
  }
  final card = s.privateCard;
  if (card == null) return;
  if (!s.commandsIn(chat).contains(card.question.recipient)) {
    s.privateCard = null;
    c.commandError = 'This extension is no longer available here.';
  } else if ((changed || old.quote != c.quote) && !card.changed) {
    s.privateCard = PrivateCard(
      card.question,
      answer: card.answer,
      changed: true,
      refused: card.refused,
    );
  }
}
