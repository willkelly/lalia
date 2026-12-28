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
}

ExtensionCopy _copyOf(ExtensionCopyDto copy) => (
  name: copy.name,
  publisher: copy.publisher,
  digest: copy.digest,
  bytes: copy.bytes,
  pane: copy.pane,
);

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
    return current != null && _copyOf(current.copy) == copy ? current : null;
  }

  bool get hasExtensionControls => _review?.decision != null;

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
        switch (_state.dialog) {
          ExtensionDialog d => identical(d.request, request),
          _ => false,
        };
    void say(ExtensionAction action) {
      if (current()) dispatch(ExtensionDecision(request, action));
    }

    ExtensionChoicesDto dto(ExtensionChoices choices) => ExtensionChoicesDto(
      channel: choices.channel,
      read: choices.read,
      mark: choices.mark,
      pane: choices.pane,
    );

    Future<BigInt?> controls(ExtensionCopyDto expected) async {
      if (!current()) return null;
      try {
        final result = await window.settings();
        return result?.installed == expected ? result?.decision : null;
      } on ExtensionFailureDto {
        // A copy outside the pinned example remains removable.
        return null;
      }
    }

    try {
      final page = dialog.page;
      final decision = review.decision;
      review.decision = null;
      if (page is ChangingExtension) {
        if (decision == null) {
          scheduleMicrotask(() => say(ExtensionAction.changed));
          return;
        }
        if (page.choices case final choices?) {
          await window.change(decision, dto(choices));
        } else {
          await window.switchRun(decision, page.on!);
        }
        say(ExtensionAction.done);
        return;
      }
      if (page is CheckingExtension) {
        if (decision == null) {
          say(ExtensionAction.refused);
          return;
        }
        final expected = page.review;
        final choices = expected is IncomingExtension ? expected.choices : null;
        if (expected is IncomingExtension &&
            (choices == null ||
                !window.channels.containsKey(choices.channel))) {
          scheduleMicrotask(() => say(ExtensionAction.refused));
          return;
        }
        final installed = await window.confirm(
          decision,
          choices == null ? null : dto(choices),
          expected.name,
        );
        final success = expected is IncomingExtension
            ? installed != null && _copyOf(installed) == expected.copy
            : installed == null;
        if (success && installed != null) {
          final button = await controls(installed);
          if (!current()) return;
          review.decision = button;
        }
        say(success ? ExtensionAction.done : ExtensionAction.failed);
        return;
      }
      if (page is! LookingForExtension) return;
      final ExtensionFinding answer;
      BigInt? button;
      if (page.remove case final copy?) {
        final result = await window.removal(copy.name, copy.digest);
        answer = RemoveExtension(_copyOf(result.installed));
        button = result.decision;
      } else if (page.statusName case final name?) {
        final copy = await window.status(name);
        if (copy != null) button = await controls(copy);
        answer = copy == null
            ? AbsentExtension(name)
            : InstalledExtension(_copyOf(copy));
      } else if (review.card == null) {
        final result = await window.settings();
        button = result?.decision;
        answer = result == null
            ? const AbsentExtension(null)
            : InstalledExtension(_copyOf(result.installed));
      } else {
        final original = review.card!;
        final card = first ? original : _currentCard(original);
        if (card == null) {
          scheduleMicrotask(() => say(ExtensionAction.chooseAgain));
          return;
        }
        final result = await window.inspect(card);
        button = result.decision;
        final old = result.installed;
        final run = window.run;
        final previous = old != null && old == run?.copy ? run?.choices : null;
        final channel = previous?.channel ?? card.file.key.chatIdHex;
        final pane = result.incoming.pane != null;
        answer = IncomingExtension(
          _copyOf(result.incoming),
          poster: (name: result.author, device: result.device),
          installed: old == null ? null : _copyOf(old),
          allowed: button != null,
          choices: (
            channel: window.channels.containsKey(channel) ? channel : '',
            read: !pane && (previous?.read ?? (old == null)),
            mark: !pane && (previous?.mark ?? (old == null)),
            pane: pane && (previous?.pane ?? (old == null)),
          ),
        );
      }
      if (!current()) return;
      review.decision = button;
      dispatch(ExtensionInspected(request, answer));
    } on ExtensionFailureDto catch (failure) {
      if (dialog.page is ChangingExtension) {
        say(ExtensionAction.failed);
        return;
      }
      say(switch (failure) {
        ExtensionFailureDto.workerMissing => ExtensionAction.workerMissing,
        ExtensionFailureDto.invalid => ExtensionAction.invalid,
        ExtensionFailureDto.unavailable => ExtensionAction.unavailable,
        ExtensionFailureDto.changed =>
          dialog.page is CheckingExtension
              ? ExtensionAction.refused
              : ExtensionAction.changed,
        ExtensionFailureDto.uncertain => ExtensionAction.failed,
      });
    } on Object {
      say(ExtensionAction.failed);
    }
  }
}
