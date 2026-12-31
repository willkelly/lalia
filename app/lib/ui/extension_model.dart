part of 'model.dart';

// doc/design/extension-dialog.md and doc/design/extension-bridge.md.
// No selection, path, review or permission goes into saved window state.
typedef ExtensionCopy = ExtensionCopyDto;
typedef ExtensionPoster = ({String name, String device});
typedef ExtensionChoices = ExtensionChoicesDto;
typedef ExtensionSources = ExtensionSourcesDto;
typedef RecordAccess = ExtensionRecordAccessDto;
const noRecords = RecordAccess(read: false, save: false);
const noSources = ExtensionSources(
  people: false,
  presence: false,
  channels: false,
  unread: false,
);
const noAccess = ExtensionChoices(
  postAnswer: false,
  channel: '',
  read: false,
  mark: false,
  random: false,
  localDate: false,
  spaceMb: 50,
  on_: false,
);

extension ExtensionWaiting on ExtensionPhaseDto {
  String? get waitingReason => switch (this) {
    ExtensionPhaseDto.waitingHistory => 'This channel is catching up.',
    ExtensionPhaseDto.waitingCapacity => 'Other extensions are busy.',
    ExtensionPhaseDto.waitingOpen =>
      'Open this pane or its channel to start the extension.',
    _ => null,
  };
}

extension DirectoryAccess on ExtensionSources {
  ExtensionSources change({
    bool? people,
    bool? presence,
    bool? channels,
    bool? unread,
  }) => ExtensionSources(
    people: people ?? this.people,
    presence: (people ?? this.people) && (presence ?? this.presence),
    channels: channels ?? this.channels,
    unread: (channels ?? this.channels) && (unread ?? this.unread),
  );

  // Compare requests independently of the choices in the review.
  ExtensionSources intersect(ExtensionSources old) => change(
    people: people && old.people,
    presence: presence && old.presence,
    channels: channels && old.channels,
    unread: unread && old.unread,
  );
}

extension ReviewChoices on ExtensionCopy {
  bool get filter => sources == null && records == null && command == null;

  ExtensionChoices review(
    String channel,
    ExtensionCopy? installed,
    ExtensionChoices? saved,
  ) {
    if (installed == null ||
        sources == null && saved?.channel != '' && saved?.channel != channel) {
      saved = null;
    }
    // A new request is a suggestion. A missing record is not consent.
    bool suggest(bool? asked, bool? allowed) =>
        installed == null ||
        saved != null && (asked != true || allowed == true);
    final old = installed?.sources;
    final names = saved?.sources;
    final requested = sources;
    final canRead =
        records?.read == true &&
        suggest(installed?.records?.read, saved?.records?.read);
    final submit = command == null
        ? null
        : suggest(installed?.command != null, saved?.submit);
    final canSave =
        canRead &&
        records?.save == true &&
        suggest(installed?.records?.save, saved?.records?.save);
    final space = saved?.validSpace == true ? saved!.spaceMb : noAccess.spaceMb;
    return noAccess.edit(
      channel: sources == null ? channel : '',
      spaceMb: sources != null || command != null ? 0 : space,
      sources: requested?.change(
        people: requested.people && suggest(old?.people, names?.people),
        presence: requested.presence && suggest(old?.presence, names?.presence),
        channels: requested.channels && suggest(old?.channels, names?.channels),
        unread: requested.unread && suggest(old?.unread, names?.unread),
      ),
      records: records == null
          ? null
          : RecordAccess(read: canRead, save: canSave),
      read: filter && suggest(installed?.filter, saved?.read),
      mark: filter && suggest(installed?.filter, saved?.mark),
      submit: submit,
      postAnswer:
          requestsPost && suggest(installed?.requestsPost, saved?.postAnswer),
      random:
          (submit == true || canRead) &&
          requestsRandom &&
          suggest(installed?.requestsRandom, saved?.random),
      localDate: canRead && requestsDate && saved?.localDate == true,
      on: saved?.on_ == true,
    );
  }
}

extension ExtensionLimits on ExtensionChoices {
  ExtensionChoices chooseChannel(String next, {bool installing = false}) {
    if (next == channel) return this;
    if (installing) return edit(channel: next);
    if (submit != null) return commandAccess(next);
    return noAccess.edit(
      channel: next,
      records: records == null ? null : noRecords,
    );
  }

  ExtensionChoices chooseRecords(RecordAccess access) => edit(
    records: access,
    random: access.read && random,
    spaceMb: validSpace || access.save ? spaceMb : noAccess.spaceMb,
  );

  bool get writes => records?.save == true;
  bool canStart(ExtensionCopy copy) =>
      enabled && (!copy.requestsDate || localDate);
  bool get enabled =>
      submit == true ||
      records?.read == true ||
      read && mark ||
      sources?.people == true ||
      sources?.channels == true;
  bool get validSpace => spaceMb > 0 && spaceMb <= 0xffffffff;
  bool get valid {
    if (submit != true && (postAnswer || random && records?.read != true)) {
      return false;
    }
    final s = sources;
    if (s != null && (s.presence && !s.people || s.unread && !s.channels)) {
      return false;
    }
    if (submit != null || s != null) {
      if (read || mark || records != null || spaceMb != 0) return false;
      return channel.isEmpty == (submit == null);
    }
    return channel.isNotEmpty && validSpace && (!writes || records!.read);
  }

  bool increasesSpaceOnly(ExtensionChoices? old) =>
      old != null &&
      old.on_ &&
      old.writes &&
      spaceMb > old.spaceMb &&
      edit(on: true) == old.edit(spaceMb: spaceMb);
  ExtensionChoices edit({
    String? channel,
    bool? read,
    bool? mark,
    bool? random,
    bool? localDate,
    ExtensionSources? sources,
    RecordAccess? records,
    bool? submit,
    bool? postAnswer,
    int? spaceMb,
    bool? on,
  }) => ExtensionChoices(
    channel: channel ?? this.channel,
    read: read ?? this.read,
    mark: mark ?? this.mark,
    random: (submit ?? this.submit) == false ? false : random ?? this.random,
    localDate: localDate ?? this.localDate,
    sources: sources ?? this.sources,
    records: records ?? this.records,
    submit: submit ?? this.submit,
    postAnswer:
        (submit ?? this.submit) == true && (postAnswer ?? this.postAnswer),
    spaceMb: spaceMb ?? this.spaceMb,
    on_: on ?? on_,
  );
}

ExtensionChoices commandAccess(String channel) =>
    noAccess.edit(channel: channel, submit: false, spaceMb: 0);

// A restored place is only a name. The live, verified copy must match
// the entire key before the host supplies a drawing.
final _paneKey = RegExp(
  r'^extension:([0-9a-f]{64}):([a-z][a-z0-9-]{0,31}):[a-z][a-z0-9-]{0,31}$',
);

String? extensionPublisher(String key) => _paneKey.firstMatch(key)?[1];

PanePage? _extensionPage(String key, List<LayoutItem> items) {
  final match = _paneKey.firstMatch(key);
  if (match == null) return null;
  final name = match[2]!;
  final duplicate = items.any(
    (item) => item.chat != key && _paneKey.firstMatch(item.chat)?[2] == name,
  );
  return (
    name: duplicate ? '$name · ${match[1]!.substring(0, 8)}' : name,
    kind: 'Extension',
    stays: true,
  );
}

class ExtensionDialog extends Dialog {
  ExtensionDialog._(
    this.page,
    this.fromSettings, {
    Object? token,
    this.details = false,
    this.notice,
  }) : request = token ?? Object();

  final ExtensionPage page;
  @override
  final bool fromSettings;
  final Object request;
  final bool details;
  final ExtensionNoticeDto? notice;

  // An edit expires the previous buttons but keeps the field and selection.
  ExtensionCopy? get copy => switch (page) {
    IncomingExtension(:final copy) || InstalledExtension(:final copy) => copy,
    _ => null,
  };
  Object get screen => copy ?? request;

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
  const LookingForExtension({
    this.remove,
    String? statusName,
    this.copy,
    this.damaged,
  }) : _name = statusName,
       super('looking');
  final ExtensionCopy? remove;
  final String? _name;
  String? get statusName => copy?.name ?? _name;
  final ExtensionCopy? copy;
  final String? damaged;
}

sealed class ExtensionFinding extends ExtensionPage {
  const ExtensionFinding(super.status);
}

class ExtensionLibrary extends ExtensionFinding {
  const ExtensionLibrary(this.slots) : super('library');
  final List<ExtensionSlotDto> slots;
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

  bool get canConfirm => allowed && matches && choices?.valid != false;
  bool get staysOn => choices?.on_ == true && choices!.canStart(copy);
  bool get requestsMore {
    final old = installed;
    if (old == null) return false;
    final sources = copy.sources ?? noSources;
    return copy.command != old.command ||
        (copy.pane == null) != (old.pane == null) ||
        copy.requestsPost && !old.requestsPost ||
        copy.requestsRandom && !old.requestsRandom ||
        copy.requestsDate && !old.requestsDate ||
        copy.cleanup && !old.cleanup ||
        copy.records != null && old.records == null ||
        copy.records?.save == true && old.records?.save != true ||
        sources.intersect(old.sources ?? noSources) != sources;
  }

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

typedef ExtensionDamage = ExtensionDamageDto;

class DamagedExtension extends ExtensionReview {
  const DamagedExtension(this.name, this.reason) : super('damaged');
  @override
  final String name;
  final ExtensionDamage reason;
}

class CheckingExtension extends ExtensionPage {
  const CheckingExtension(this.review, {this.start = false})
    : super('checking');
  final ExtensionReview review;
  final bool start;
}

class InstalledExtension extends ExtensionFinding {
  const InstalledExtension(this.copy, [this.edit]) : super('installed off');
  final ExtensionCopy copy;
  final ExtensionChoices? edit;
}

class ChangingExtension extends ExtensionPage {
  const ChangingExtension(this.copy, this.choices, this.on) : super('changing');
  final ExtensionCopy copy;
  final ExtensionChoices? choices;
  final bool? on;
}

/// A null name means the whole library was checked and found empty.
class AbsentExtension extends ExtensionFinding {
  const AbsentExtension(this.name, {this.removed = false})
    : super('not installed');
  final String? name;
  // An empty inventory alone does not prove that removal succeeded.
  final bool removed;
}

enum ExtensionFailure {
  changed,
  uncertain,
  removalUncertain,
  workerMissing,
  unavailable,
  invalid,
  newer,
  chooseAgain,
}

class ExtensionProblem extends ExtensionPage {
  const ExtensionProblem(this.reason, [this.statusName])
    : super(
        reason == ExtensionFailure.changed ? 'changed meanwhile' : 'failed',
      );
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
  const OpenExtensionSettings([this.copy]);
  final ExtensionCopy? copy;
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

class ExtensionNoticeReceived extends ExtensionAnswer {
  const ExtensionNoticeReceived(super.request, this.notice);
  final ExtensionNoticeDto? notice;
}

class ChooseExtension extends ExtensionAnswer {
  const ChooseExtension(super.request, this.slot);
  final ExtensionSlotDto slot;
}

class ChooseExtensionRights extends ExtensionAnswer {
  const ChooseExtensionRights(super.request, this.choices);
  final ExtensionChoices choices;
}

enum ExtensionAction {
  close,
  details,
  confirm,
  installOn,
  save,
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
  newer,
  chooseAgain,
  refused,
  done,
}

class ExtensionDecision extends ExtensionAnswer {
  const ExtensionDecision(super.request, this.action, {this.notice});
  final ExtensionAction action;
  final ExtensionNoticeDto? notice;
}

void _extensionEvent(UiState s, ExtensionEvent event) {
  if (s.coreStopped != null) return;
  final fromSettings =
      s.dialog is SettingsDialog || s.dialog?.fromSettings == true;
  void show(ExtensionPage page) =>
      s.dialog = ExtensionDialog._(page, fromSettings);
  if (event is OpenExtensionSettings && s.dialog is SettingsDialog) {
    return show(LookingForExtension(copy: event.copy));
  }
  if (event is OpenExtension) {
    if (s.dialog != null) return;
    s.drawerOpen = false;
    s.jump = null;
    return show(const LookingForExtension());
  }
  final d = s.dialog;
  if (d is! ExtensionDialog ||
      event is! ExtensionAnswer ||
      !identical(event.request, d.request)) {
    return;
  }
  final page = d.page;
  switch (event) {
    case ExtensionNoticeReceived(:final notice):
      if (page is! InstalledExtension &&
          page is! ExtensionProblem &&
          page is! AbsentExtension) {
        return;
      }
      s.dialog = ExtensionDialog._(
        page,
        fromSettings,
        token: d.request,
        details: d.details,
        notice: notice,
      );
    case ChooseExtension(:final slot):
      if (page is! ExtensionLibrary || !page.slots.contains(slot)) return;
      if (slot.installed case final copy?) {
        show(LookingForExtension(copy: copy));
      } else if (slot.damage != null) {
        show(LookingForExtension(damaged: slot.name));
      }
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
        if (page.copy.pane != null || page.copy.command != null) {
          show(InstalledExtension(page.copy, choices.edit(on: false)));
        } else if (choices.valid) {
          show(ChangingExtension(page.copy, choices.edit(on: false), null));
        }
      }
    case ExtensionInspected(:final review):
      if (page is! LookingForExtension) return;
      if (page.remove case final expected?
          when review is! RemoveExtension || review.copy != expected) {
        return show(const ExtensionProblem(ExtensionFailure.changed));
      }
      show(review);
    case ExtensionDecision(:final action):
      final lookup = page is LookingForExtension ? page.statusName : null;
      switch ((action, page)) {
        case (.close, _):
          _toChats(s);
        case (.details, _)
            when d.copy != null ||
                page is RemoveExtension ||
                d.notice?.step != null:
          s.dialog = ExtensionDialog._(
            page,
            fromSettings,
            token: d.request,
            details: !d.details,
            notice: d.notice,
          );
        case (.installOn, IncomingExtension p)
            when p.installed == null && p.choices?.canStart(p.copy) == true:
          if (p.canConfirm) show(CheckingExtension(p, start: true));
        case (.confirm, ExtensionReview p):
          if (p is IncomingExtension && !p.canConfirm) return;
          show(CheckingExtension(p));
        case (.save, InstalledExtension(:final copy, edit: final c?)):
          if (c.valid) show(ChangingExtension(copy, c, null));
        case (.turnOn || .turnOff, InstalledExtension(:final copy, edit: null)):
          show(ChangingExtension(copy, null, action == ExtensionAction.turnOn));
        case (.showInstalled, IncomingExtension(:final installed?)):
          show(LookingForExtension(copy: installed));
        case (.removal, InstalledExtension(:final copy)):
          show(LookingForExtension(remove: copy));
        case (.again, ExtensionProblem p)
            when p.reason != ExtensionFailure.chooseAgain:
          show(LookingForExtension(statusName: p.statusName));
        case (.refused, CheckingExtension()):
          show(const ExtensionProblem(.changed));
        case (.invalid, LookingForExtension()):
          show(const ExtensionProblem(.invalid));
        case (.newer, LookingForExtension()):
          show(const ExtensionProblem(.newer));
        case (.chooseAgain, LookingForExtension()):
          show(const ExtensionProblem(.chooseAgain));
        case (.workerMissing, LookingForExtension() || CheckingExtension()):
          show(ExtensionProblem(.workerMissing, lookup));
        case (.unavailable, LookingForExtension() || CheckingExtension()):
          show(ExtensionProblem(.unavailable, lookup));
        // Once confirmed, the change may already be on disk.
        case (.changed || .failed, ChangingExtension(:final copy)):
          show(ExtensionProblem(.uncertain, copy.name));
        case (.changed || .failed, CheckingExtension(:final review)):
          show(
            ExtensionProblem(
              review is IncomingExtension ? .uncertain : .removalUncertain,
              review.name,
            ),
          );
        case (.failed, LookingForExtension()):
          show(ExtensionProblem(.uncertain, lookup));
        case (.changed, _) when page is! ExtensionProblem:
          show(ExtensionProblem(.changed, lookup));
        case (.done, ChangingExtension(:final copy)):
          show(LookingForExtension(copy: copy));
        case (.done, CheckingExtension(:final review)):
          if (review is IncomingExtension) {
            return show(InstalledExtension(review.copy));
          }
          if (event.notice?.cleanup == true) {
            s.dialog = ExtensionDialog._(
              const AbsentExtension(null, removed: true),
              fromSettings,
              notice: event.notice,
            );
            return;
          }
          s.dialog = null;
        default:
          return;
      }
  }
}
