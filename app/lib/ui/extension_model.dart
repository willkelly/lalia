part of 'model.dart';

// doc/design/extension-dialog.md and doc/design/extension-bridge.md.
// No selection, path, review or permission goes into saved window state.
typedef ExtensionCopy = ({
  String name,
  String publisher,
  String digest,
  int bytes,
});
typedef ExtensionPoster = ({String name, String device});
typedef ExtensionChoices = ({String channel, bool read, bool mark});

class ExtensionDialog extends Dialog {
  ExtensionDialog._(this.page, this.fromSettings)
    : request = Object(),
      details = false;
  ExtensionDialog._toggle(ExtensionDialog old)
    : page = old.page,
      fromSettings = old.fromSettings,
      request = old.request,
      details = !old.details;

  final ExtensionPage page;
  @override
  final bool fromSettings;
  final Object request;
  final bool details;

  @override
  Map<String, Object?> toJson() => {
    'dialog': 'extension',
    'state': page.status,
    'details': details,
  };
}

sealed class ExtensionPage {
  const ExtensionPage(this.status);
  final String status;
}

class LookingForExtension extends ExtensionPage {
  const LookingForExtension([this.remove])
    : statusName = null,
      super('looking');
  const LookingForExtension.status(this.statusName)
    : remove = null,
      super('looking');
  final ExtensionCopy? remove;
  final String? statusName;
}

sealed class ExtensionFinding extends ExtensionPage {
  const ExtensionFinding(super.status);
}

sealed class ExtensionReview extends ExtensionFinding {
  const ExtensionReview([super.status = 'reviewed']);
  String get name;
}

class IncomingExtension extends ExtensionReview {
  const IncomingExtension(
    this.copy, {
    this.poster,
    this.installed,
    this.choices,
    required this.allowed,
  });
  final ExtensionCopy copy;
  final ExtensionPoster? poster;
  final ExtensionCopy? installed;
  final ExtensionChoices? choices;
  final bool allowed;

  @override
  String get name => copy.name;

  bool get matches =>
      installed == null ||
      installed!.name == copy.name && installed!.publisher == copy.publisher;
}

class RemoveExtension extends ExtensionReview {
  const RemoveExtension(this.copy);
  final ExtensionCopy copy;
  @override
  String get name => copy.name;
}

enum ExtensionDamage { invalid, wrongName, tooLarge, unreadable }

class DamagedExtension extends ExtensionReview {
  const DamagedExtension(this.name, this.reason) : super('damaged');
  @override
  final String name;
  final ExtensionDamage reason;
}

class CheckingExtension extends ExtensionPage {
  const CheckingExtension(this.review) : super('checking');
  final ExtensionReview review;
}

class InstalledExtension extends ExtensionFinding {
  const InstalledExtension(this.copy) : super('installed off');
  final ExtensionCopy copy;
}

class ChangingExtension extends ExtensionPage {
  const ChangingExtension(this.copy, this.choices, this.on) : super('changing');
  final ExtensionCopy copy;
  final ExtensionChoices? choices;
  final bool? on;
}

/// A null name means the whole library was checked and found empty.
class AbsentExtension extends ExtensionFinding {
  const AbsentExtension(this.name) : super('not installed');
  final String? name;
}

enum ExtensionFailure {
  changed,
  uncertain,
  workerMissing,
  unavailable,
  invalid,
  chooseAgain,
}

class ExtensionProblem extends ExtensionPage {
  const ExtensionProblem(bool changed, {this.statusName})
    : reason = changed ? ExtensionFailure.changed : ExtensionFailure.uncertain,
      super(changed ? 'changed meanwhile' : 'failed');
  const ExtensionProblem.refusal(this.reason, {this.statusName})
    : super('failed');
  final ExtensionFailure reason;
  final String? statusName;
  bool get changed => reason == ExtensionFailure.changed;
}

sealed class ExtensionEvent extends UiEvent {
  const ExtensionEvent();
}

class OpenExtension extends ExtensionEvent {
  const OpenExtension();
}

class OpenExtensionSettings extends ExtensionEvent {
  const OpenExtensionSettings();
}

/// Replies and clicks both belong to one review, even when two successive
/// reviews show the very same bytes. Expanding Details keeps the request.
sealed class ExtensionAnswer extends ExtensionEvent {
  const ExtensionAnswer(this.request);
  final Object request;
}

class ExtensionInspected extends ExtensionAnswer {
  const ExtensionInspected(super.request, this.review);
  final ExtensionFinding review;
}

class ChooseExtensionRights extends ExtensionAnswer {
  const ChooseExtensionRights(super.request, this.choices);
  final ExtensionChoices choices;
}

enum ExtensionAction {
  close,
  details,
  confirm,
  showInstalled,
  removal,
  turnOn,
  turnOff,
  again,
  changed,
  failed,
  workerMissing,
  unavailable,
  invalid,
  chooseAgain,
  refused,
  done,
}

class ExtensionDecision extends ExtensionAnswer {
  const ExtensionDecision(super.request, this.action);
  final ExtensionAction action;
}

void _extensionEvent(UiState s, ExtensionEvent event) {
  if (s.coreStopped != null) return;
  final fromSettings =
      s.dialog is SettingsDialog || s.dialog?.fromSettings == true;
  void show(ExtensionPage page) =>
      s.dialog = ExtensionDialog._(page, fromSettings);
  if (event is OpenExtensionSettings && s.dialog is SettingsDialog) {
    show(const LookingForExtension.status(null));
    return;
  }
  if (event is OpenExtension) {
    if (s.dialog != null) return;
    s.drawerOpen = false;
    s.jump = null;
    show(const LookingForExtension());
    return;
  }
  final d = s.dialog;
  if (d is! ExtensionDialog ||
      event is! ExtensionAnswer ||
      !identical(event.request, d.request)) {
    return;
  }
  final page = d.page;
  switch (event) {
    case ChooseExtensionRights(:final choices):
      if (page is IncomingExtension && page.matches && page.allowed) {
        show(
          IncomingExtension(
            page.copy,
            poster: page.poster,
            installed: page.installed,
            allowed: true,
            choices: choices,
          ),
        );
      } else if (page is InstalledExtension) {
        show(ChangingExtension(page.copy, choices, null));
      }
    case ExtensionInspected(:final review):
      if (page is! LookingForExtension) return;
      if (page.remove case final expected?) {
        if (review is! RemoveExtension || review.copy != expected) {
          show(const ExtensionProblem(true));
          return;
        }
      }
      show(review);
    case ExtensionDecision(:final action):
      switch (action) {
        case ExtensionAction.close:
          _toChats(s);
        case ExtensionAction.details:
          if (page is IncomingExtension ||
              page is RemoveExtension ||
              page is InstalledExtension) {
            s.dialog = ExtensionDialog._toggle(d);
          }
        case ExtensionAction.confirm:
          if (page is! ExtensionReview) return;
          if (page is IncomingExtension && (!page.allowed || !page.matches)) {
            return;
          }
          if (page is IncomingExtension && page.choices?.channel == '') return;
          show(CheckingExtension(page));
        case ExtensionAction.turnOn:
        case ExtensionAction.turnOff:
          if (page is InstalledExtension) {
            show(
              ChangingExtension(
                page.copy,
                null,
                action == ExtensionAction.turnOn,
              ),
            );
          }
        case ExtensionAction.showInstalled:
          if (page case IncomingExtension(:final installed?)) {
            show(LookingForExtension.status(installed.name));
          }
        case ExtensionAction.removal:
          if (page is InstalledExtension) show(LookingForExtension(page.copy));
        case ExtensionAction.again:
          if (page is ExtensionProblem &&
              page.reason != ExtensionFailure.chooseAgain) {
            show(LookingForExtension.status(page.statusName));
          }
        case ExtensionAction.refused:
          if (page is CheckingExtension) show(const ExtensionProblem(true));
        case ExtensionAction.invalid:
          if (page is LookingForExtension) {
            show(const ExtensionProblem.refusal(ExtensionFailure.invalid));
          }
        case ExtensionAction.chooseAgain:
          if (page is LookingForExtension) {
            show(const ExtensionProblem.refusal(ExtensionFailure.chooseAgain));
          }
        case ExtensionAction.workerMissing:
        case ExtensionAction.unavailable:
          if (page is LookingForExtension || page is CheckingExtension) {
            show(
              ExtensionProblem.refusal(
                action == ExtensionAction.workerMissing
                    ? ExtensionFailure.workerMissing
                    : ExtensionFailure.unavailable,
                statusName: page is LookingForExtension
                    ? page.statusName
                    : null,
              ),
            );
          }
        case ExtensionAction.changed:
        case ExtensionAction.failed:
          // Once confirmed, the change may already be on disk.
          if (page is ChangingExtension) {
            show(ExtensionProblem(false, statusName: page.copy.name));
          } else if (page is CheckingExtension) {
            show(ExtensionProblem(false, statusName: page.review.name));
          } else if (page is LookingForExtension) {
            show(
              ExtensionProblem(
                action == ExtensionAction.changed,
                statusName: page.statusName,
              ),
            );
          } else if (action == ExtensionAction.changed &&
              page is! ExtensionProblem) {
            show(const ExtensionProblem(true));
          }
        case ExtensionAction.done:
          if (page is ChangingExtension) {
            show(LookingForExtension.status(page.copy.name));
            return;
          }
          if (page is! CheckingExtension) return;
          if (page.review case IncomingExtension(:final copy)) {
            show(InstalledExtension(copy));
          } else {
            s.dialog = null;
          }
      }
  }
}
