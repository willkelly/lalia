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
}

extension SavedExtensions on Store {
  bool get extensionsAvailable =>
      _extensionHost != null && _state.coreStopped == null;
  String? markedBy(Row row) =>
      extensionsAvailable && _extensionHost!.extensionWindow.marked(row)
      ? extensionRun?.copy.name
      : null;
  Map<String, String> get extensionChannels =>
      _extensionHost?.extensionWindow.channels ?? const {};
  ExtensionRunDto? get extensionRun => _extensionHost?.extensionWindow.run;
  ExtensionWindow? get paneHost =>
      extensionsAvailable && !_disposed && _exit == null
      ? _extensionHost!.extensionWindow
      : null;
  ExtensionRunDto? runFor(ExtensionCopy copy) {
    final current = extensionRun;
    return current?.copy == copy ? current : null;
  }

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
    if (before is ExtensionDialog && after.request == before.request) return;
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
    if (after.page is LookingForExtension ||
        after.page is CheckingExtension ||
        after.page is ChangingExtension) {
      unawaited(_answerExtension(review, after, first: event is _OpenSaved));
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
    Future<ExtensionFinding> controls([ExtensionCopy? expected]) async {
      final installed = expected == null ? null : InstalledExtension(expected);
      if (!current()) throw ExtensionFailureDto.changed;
      try {
        final result = await window.settings();
        if (!current()) throw ExtensionFailureDto.changed;
        if (result == null) return installed ?? const AbsentExtension(null);
        if (installed != null && expected != result.installed) return installed;
        review.saved = result.choices;
        review.reason = result.reason;
        review.ownBytes = result.ownBytes;
        review.totalBytes = result.totalBytes;
        review.decision = result.decision;
        return InstalledExtension(result.installed);
      } on ExtensionFailureDto catch (error) {
        if (installed != null) return installed;
        if (error != ExtensionFailureDto.unavailable || !current()) rethrow;
        final slot = await window.damaged();
        if (!current()) rethrow;
        review.decision = slot.decision;
        return DamagedExtension(slot.name, slot.reason);
      }
    }

    try {
      final page = dialog.page;
      final decision = review.decision;
      review.decision = null;
      if (page is ChangingExtension) {
        if (decision == null) return scheduleMicrotask(() => say(.changed));
        if (page.choices case final choices?) {
          final run = runFor(page.copy);
          final live = run?.phase == ExtensionPhaseDto.on_
              ? run?.choices
              : null;
          await window.change(
            decision,
            choices.edit(
              on: choices.increasesSpaceOnly(live) && live == review.saved,
            ),
          );
        } else {
          await window.switchRun(decision, page.on!);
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
          choices?.edit(on: page.start || choices.on_ && choices.enabled),
          expected.name,
        );
        final copy = expected is IncomingExtension ? expected.copy : null;
        if (installed != copy) return say(.failed);
        if (installed != null) await controls(installed);
        return say(.done);
      }
      if (page is! LookingForExtension) return;
      final ExtensionFinding answer;
      if (page.remove case final copy?) {
        final result = await window.removal(copy.name, copy.digest);
        if (!current()) return;
        answer = RemoveExtension(result.installed);
        review.decision = result.decision;
      } else if (page.statusName case final name?) {
        final copy = await window.status(name);
        answer = copy == null ? AbsentExtension(name) : await controls(copy);
      } else if (review.card == null) {
        answer = await controls();
      } else {
        final original = review.card!;
        final card = first ? original : _currentCard(original);
        if (card == null) return scheduleMicrotask(() => say(.chooseAgain));
        final result = await window.inspect(card);
        final old = result.installed;
        if (!current()) return;
        review.decision = result.decision;
        final previous = review.saved = result.previous;
        final prior = previous?.sources == null && previous?.dated == null
            ? previous ?? noAccess
            : noAccess;
        final channel = previous == null || previous.channel.isEmpty
            ? card.file.key.chatIdHex
            : previous.channel;
        final selected = window.channels.containsKey(channel) ? channel : '';
        final pane = result.incoming.pane != null;
        final requested =
            old == null ||
            old.sources == null &&
                old.dated == null &&
                (old.pane != null) != pane;
        answer = IncomingExtension(
          result.incoming,
          poster: (name: result.author, device: result.device),
          installed: old,
          allowed: result.decision != null,
          choices:
              result.incoming.sources?.review(previous) ??
              result.incoming.dated?.review(previous, selected) ??
              prior.edit(
                channel: selected,
                read: !pane && (requested || prior.read),
                mark: !pane && (requested || prior.mark),
                pane: pane && (requested || prior.pane),
              ),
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
