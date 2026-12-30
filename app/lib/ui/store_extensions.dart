part of 'store.dart';

class _OpenSaved extends OpenExtension {
  const _OpenSaved(this.window, this.card);
  final ExtensionWindow window;
  final ExtensionCard card;
}

class _SavedReview {
  _SavedReview(this.window, this.card);
  final ExtensionWindow window;
  final ExtensionCard? card;
  BigInt? decision;
  ExtensionChoices? saved;
  ExtensionStopDto? reason;
  BigInt? ownBytes, totalBytes;
  (Object, BigInt?, ExtensionPhaseDto?)? noticeFor;
  int noticeRequest = 0;
}

extension SavedExtensions on Store {
  List<CommandRecipient>? _commandRecipients() {
    final window = paneHost;
    if (window == null) return _extensionHost == null ? null : const [];
    return [
      for (final run in window.runs)
        if (window.commandChat(run) case final chat?)
          (
            session: window.session,
            grant: run.grant,
            post: run.choices.postAnswer,
            copy: run.copy,
            channel: run.choices.channel,
            chat: chat,
          ),
    ];
  }

  void _commandStep(PrivateQuestion? before, PrivateQuestion? after) {
    final window = _extensionHost?.extensionWindow;
    if (window == null || before == after) return;
    ExtensionSubmissionDto request(PrivateQuestion q, String? argument) =>
        ExtensionSubmissionDto(
          window: _commandWindow,
          submission: _submission,
          grant: q.recipient.grant,
          postAnswer: q.recipient.post,
          retry: q.retry && argument != null,
          copy: q.recipient.copy,
          channel: q.recipient.channel,
          argument: argument,
        );
    if (after != null && after.retry) {
      unawaited(_answerCommand(window, after, request(after, after.argument)));
      return;
    }
    if (before != null && before.recipient.session == window.session) {
      window.submit(request(before, null)).ignore();
    }
    if (after == null) return;
    _submission += BigInt.one;
    unawaited(_answerCommand(window, after, request(after, after.argument)));
  }

  Future<void> _answerCommand(
    ExtensionWindow window,
    PrivateQuestion question,
    ExtensionSubmissionDto request,
  ) async {
    CardAnswer? result;
    bool? posted;
    try {
      if (question.recipient.session == window.session) {
        final answer = await window.submit(request);
        posted = answer?.posted;
        if (answer != null) result = (title: answer.title, lines: answer.lines);
      }
    } on Object {
      // Never include the argument or guest text in diagnostics.
    }
    if (!_disposed && _state.privateCard?.question == question) {
      dispatch(CardAnswered(question, result, posted: posted));
    }
  }

  bool get extensionsAvailable =>
      _extensionHost != null && _state.coreStopped == null;
  String? markedBy(Row row) => extensionsAvailable
      ? _extensionHost!.extensionWindow.markedBy(row)
      : null;
  Map<String, String> get extensionChannels =>
      _extensionHost?.extensionWindow.channels ?? const {};
  ExtensionRunDto? get extensionRun => paneHost?.runs.singleOrNull;
  ExtensionWindow? get paneHost =>
      extensionsAvailable && !_disposed && _exit == null
      ? _extensionHost!.extensionWindow
      : null;
  ExtensionRunDto? runFor(ExtensionCopy copy) =>
      paneHost?.runs.where((run) => run.copy == copy).singleOrNull;

  bool get hasExtensionControls => _review?.decision != null;
  ExtensionChoices? get savedChoices => _review?.saved;
  ExtensionStopDto? get savedStop => _review?.reason;
  BigInt? get extensionOwnBytes => _review?.ownBytes;
  BigInt? get extensionTotalBytes => _review?.totalBytes;

  bool canReviewExtension(FileUse use) =>
      !_disposed &&
      _state.coreStopped == null &&
      _extensionHost?.extensionCard(use) != null;

  void reviewExtension(FileUse use) {
    final host = _extensionHost;
    if (host == null || _disposed || _exit != null) return;
    final card = host.extensionCard(use);
    if (card != null) dispatch(_OpenSaved(host.extensionWindow, card));
  }

  void _dismissExtension() {
    _review?.window.dismiss();
    _review = null;
  }

  // Look again uses today's displayed index and revision. Never switch
  // to another post, another attachment in the same post or a new path.
  ExtensionCard? _currentCard(ExtensionCard original) {
    final file = original.file;
    for (final use in _state.core.fileUses ?? const <FileUse>[]) {
      if (use.item != file.key.item || use.part != file.key.part_) continue;
      final card = _extensionHost?.extensionCard(use);
      if (card != null &&
          card.file.key == file.key &&
          card.file.file == file.file &&
          card.file.savedPath == file.savedPath) {
        return card;
      }
    }
    return null;
  }

  void _extensionStep(Dialog? before, Dialog? after, UiEvent event) {
    if (after is! ExtensionDialog) {
      if (before is ExtensionDialog) _dismissExtension();
      return;
    }
    final same = before is ExtensionDialog && after.request == before.request;
    if (event is _OpenSaved && before == null) {
      _review = _SavedReview(event.window, event.card);
    }
    if (event is OpenExtensionSettings &&
        before is SettingsDialog &&
        extensionsAvailable) {
      _review = _SavedReview(_extensionHost!.extensionWindow, null);
    }
    final review = _review;
    if (review == null) return;
    final page = after.page;
    if (page is InstalledExtension ||
        page is AbsentExtension && after.notice == null ||
        page is ExtensionProblem && page.reason == .unavailable) {
      final run = page is InstalledExtension ? runFor(page.copy) : null;
      final key = (after.request, run?.instance, run?.phase);
      if (review.noticeFor != key) {
        review.noticeFor = key;
        unawaited(_notice(review, after, ++review.noticeRequest));
      }
    }
    if (same) return;
    if (after.page is LookingForExtension ||
        after.page is CheckingExtension ||
        after.page is ChangingExtension) {
      unawaited(_answerExtension(review, after, first: event is _OpenSaved));
    }
  }

  Future<void> _notice(
    _SavedReview review,
    ExtensionDialog dialog,
    int number,
  ) async {
    final notice = await review.window.notice();
    if (!_disposed &&
        identical(_review, review) &&
        review.noticeRequest == number &&
        notice != dialog.notice) {
      dispatch(ExtensionNoticeReceived(dialog.request, notice));
    }
  }

  Future<void> _answerExtension(
    _SavedReview review,
    ExtensionDialog dialog, {
    required bool first,
  }) async {
    final window = review.window;
    final request = dialog.request;
    bool current() =>
        !_disposed &&
        identical(_review, review) &&
        identical(_state.dialog, dialog);

    void say(ExtensionAction action) {
      if (current()) dispatch(ExtensionDecision(request, action));
    }

    // A named copy outside the pinned example remains removable.
    Future<ExtensionFinding> controls(ExtensionCopy expected) async {
      if (!current()) throw ExtensionFailureDto.changed;
      try {
        final result = await window.settings(expected);
        if (!current() || expected != result.installed) {
          throw ExtensionFailureDto.changed;
        }
        review.saved = result.choices;
        review.reason = result.reason;
        review.ownBytes = result.ownBytes;
        review.totalBytes = result.totalBytes;
        review.decision = result.decision;
        return InstalledExtension(result.installed);
      } on ExtensionFailureDto catch (error) {
        if (error != ExtensionFailureDto.unavailable || !current()) rethrow;
        return InstalledExtension(expected);
      }
    }

    Future<ExtensionFinding> damaged(String name) async {
      final slot = await window.damaged(name);
      if (!current() || slot.name != name) throw ExtensionFailureDto.changed;
      review.decision = slot.decision;
      return DamagedExtension(slot.name, slot.reason);
    }

    try {
      final page = dialog.page;
      final decision = review.decision;
      review.decision = null;
      if (page is ChangingExtension) {
        if (decision == null) return scheduleMicrotask(() => say(.changed));
        if (page.choices case final choices?) {
          // The grant stays on while its worker waits for a place.
          final live = runFor(page.copy)?.choices;
          await window.change(
            page.copy,
            decision,
            choices.edit(
              on: choices.increasesSpaceOnly(live) && live == review.saved,
            ),
          );
        } else {
          await window.switchRun(page.copy, decision, page.on!);
        }
        return say(.done);
      }
      if (page is CheckingExtension) {
        final expected = page.review;
        final choices = expected is IncomingExtension ? expected.choices : null;
        if (decision == null ||
            expected is IncomingExtension &&
                choices?.sources == null &&
                !window.channels.containsKey(choices?.channel)) {
          return scheduleMicrotask(() => say(.refused));
        }
        final installed = await window.confirm(
          decision,
          choices?.edit(
            on: page.start || expected is IncomingExtension && expected.staysOn,
          ),
          switch (expected) {
            IncomingExtension(:final installed) => installed,
            RemoveExtension(:final copy) => copy,
            DamagedExtension() => null,
          },
        );
        final copy = expected is IncomingExtension ? expected.copy : null;
        if (installed != copy) return say(.failed);
        if (installed != null) {
          await controls(installed);
        } else {
          if (!current()) return;
          final notice = await window.notice();
          if (current()) {
            dispatch(ExtensionDecision(request, .done, notice: notice));
          }
          return;
        }
        return say(.done);
      }
      if (page is! LookingForExtension) return;
      final ExtensionFinding answer;
      if (page.remove case final copy?) {
        final result = await window.removal(copy.name, copy.digest);
        if (!current()) return;
        answer = RemoveExtension(result.installed);
        review.decision = result.decision;
      } else if (page.copy case final copy?) {
        answer = await controls(copy);
      } else if (page.damaged case final name?) {
        answer = await damaged(name);
      } else if (page.statusName case final name?) {
        final copy = await window.status(name);
        answer = copy == null ? AbsentExtension(name) : await controls(copy);
      } else if (review.card == null) {
        final slots = await window.library();
        if (!current()) return;
        answer = switch (slots) {
          [] => const AbsentExtension(null),
          [final slot] when slot.installed != null => await controls(
            slot.installed!,
          ),
          [final slot] when slot.damage != null => await damaged(slot.name),
          _ => ExtensionLibrary(slots),
        };
      } else {
        final original = review.card!;
        final card = first ? original : _currentCard(original);
        if (card == null) return scheduleMicrotask(() => say(.chooseAgain));
        final result = await window.inspect(card);
        final old = result.installed;
        if (!current()) return;
        review.decision = result.decision;
        final previous = review.saved = result.previous;
        final channel = previous == null || previous.channel.isEmpty
            ? card.file.key.chatIdHex
            : previous.channel;
        final selected = window.channels.containsKey(channel) ? channel : '';
        final copy = result.incoming;
        final same = previous?.channel == selected ? previous : null;
        final prior =
            same?.records == null &&
                same?.submit == null &&
                same?.sources == null
            ? same ?? noAccess
            : noAccess;
        final records = copy.records?.review(
          same,
          selected,
          addsCleanup: copy.cleanup && old?.cleanup != true,
        );
        answer = IncomingExtension(
          result.incoming,
          poster: (name: result.author, device: result.device),
          installed: old,
          allowed: result.decision != null,
          choices: copy.command != null
              ? commandAccess(selected)
              : copy.sources?.review(previous) ??
                    records?.edit(
                      random:
                          records.enabled &&
                          copy.requestsRandom &&
                          same?.random == true,
                      localDate:
                          records.enabled &&
                          copy.requestsDate &&
                          same?.localDate == true,
                      on:
                          records.on_ &&
                          (!copy.requestsDate || same?.localDate == true),
                    ) ??
                    prior.edit(channel: selected),
        );
      }
      if (!current()) return;
      dispatch(ExtensionInspected(request, answer));
    } on ExtensionFailureDto catch (failure) {
      if (dialog.page is ChangingExtension) return say(.failed);
      say(switch (failure) {
        .workerMissing => .workerMissing,
        .invalid => .invalid,
        .newer => .newer,
        .unavailable => .unavailable,
        .changed => dialog.page is CheckingExtension ? .refused : .changed,
        .uncertain => .failed,
      });
    } on Object {
      say(ExtensionAction.failed);
    }
  }
}
