// Opt in after generating the extension bridge.
import 'dart:async';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb/api/extension_window.dart';
import 'package:lalia/core/frb/api/files.dart' show FileRoomDto;
import 'package:lalia/core/frb/api/voice.dart';
import 'package:lalia/core/frb/frb_generated.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart' show Row;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/quiet_bridge.dart';
import 'support/until.dart';

const _copy = ExtensionCopyDto(
  requestsRandom: false,
  requestsDate: false,
  cleanup: false,
  requestsPost: false,
  name: 'film-club',
  publisher: 'Ada',
  digest: 'digest',
  bytes: 5,
);
final _post = quietMessage(1, '', mine: false);

FileDto _saved({int part = 0, String hash = '01', String path = '/a'}) =>
    FileDto(
      key: FileKeyDto(
        chatIdHex: quietChat,
        feature: FeatureDto.chat,
        item: _post.id,
        part_: part,
      ),
      file: FileRefDto(
        name: 'example.lalia',
        hashHex: hash * 32,
        size: BigInt.from(5),
      ),
      state: FileStateDto.saved,
      savedPath: '$path/example.lalia',
      done: BigInt.from(5),
      originalKnown: false,
    );

class ExtensionBridge extends QuietBridge {
  final submissions = <ExtensionSubmissionDto>[];
  final replies = <Completer<ExtensionAnswerDto?>>[];

  @override
  Future<ExtensionAnswerDto?> crateApiExtensionWindowSubmitExtensionCommand({
    required BigInt sessionId,
    required ExtensionSubmissionDto request,
  }) async {
    submissions.add(request);
    if (request.argument == null) return null;
    final reply = Completer<ExtensionAnswerDto?>();
    replies.add(reply);
    return reply.future;
  }

  var omitFiles = false;
  var omitRows = false;
  OutsideDto? outside;
  ExtensionRunDto? extensionRun;
  List<ExtensionFrameDto>? frames;
  final otherCopies = <ExtensionCopyDto>[];
  final paneViews = <String, (BigInt, ExtensionViewDto?)>{};
  ExtensionChoicesDto? savedChoices;
  Uint8List? preferences;
  final resumed = <String>[];
  final visibility = <(BigInt, List<String>)>[];
  @override
  Future<Uint8List?> crateApiDoLoadAppSettings({
    required BigInt sessionId,
  }) async => preferences;
  @override
  Future<void> crateApiDoSaveAppSettings({
    required BigInt sessionId,
    required List<int> settings,
    required bool keepOld,
  }) async => preferences = Uint8List.fromList(settings);

  @override
  Future<void> crateApiExtensionWindowResumeExtension({
    required BigInt sessionId,
    required BigInt exposure,
    required List<String> keys,
  }) async {
    visibility.add((exposure, keys));
    resumed.addAll(keys);
  }

  ExtensionCopyDto incoming = _copy;
  final views = <(BigInt, ExtensionViewDto?)>[];
  final actions = <ExtensionActionDto>[];
  final recipients = <(String, BigInt)>[];
  final selections = <ExtensionDirectoryPressDto>[];
  final calendarPresses = <ExtensionCalendarPressDto>[];
  Completer<void>? calendarReply;
  ExtensionDestinationDto? selected;
  ExtensionFailureDto? actionFailure;

  @override
  Future<int?> crateApiSearchMentionCount({
    required BigInt sessionId,
    required BigInt revision,
  }) async => 0;

  @override
  Future<FileRoomDto> crateApiFilesDoFileRoom({
    required BigInt sessionId,
  }) async => FileRoomDto(own: BigInt.zero);

  @override
  Future<void> crateApiExtensionWindowShowExtensionPane({
    required BigInt sessionId,
    required BigInt instance,
    required String key,
    required BigInt exposure,
    ExtensionViewDto? view,
  }) async {
    if (view != null) {
      if (frames == null) {
        expect(key, installed!.pane);
        expect(instance, extensionRun!.instance);
      } else {
        expect(frames!.any((f) => f.instance == instance), isTrue);
      }
    }
    paneViews[key] = (exposure, view);
    views.add((exposure, view));
  }

  @override
  Future<ExtensionDestinationDto?>
  crateApiExtensionWindowSelectExtensionDestination({
    required BigInt sessionId,
    required BigInt instance,
    required String key,
    required ExtensionDirectoryPressDto press,
  }) async {
    expect(key, installed!.pane);
    expect(instance, extensionRun!.instance);
    selections.add(press);
    if (actionFailure case final failure?) throw failure;
    return selected;
  }

  @override
  Future<void> crateApiExtensionWindowActivateExtensionCalendar({
    required BigInt sessionId,
    required BigInt instance,
    required String key,
    required ExtensionCalendarPressDto press,
  }) async {
    expect(key, installed!.pane);
    expect(instance, extensionRun!.instance);
    calendarPresses.add(press);
    if (actionFailure case final failure?) throw failure;
    if (calendarReply case final reply?) await reply.future;
  }

  @override
  Future<void> crateApiExtensionWindowActivateExtensionControl({
    required BigInt sessionId,
    required BigInt instance,
    required String key,
    required ExtensionActionDto action,
  }) async {
    if (frames == null) {
      expect(key, installed!.pane);
      expect(instance, extensionRun!.instance);
    }
    recipients.add((key, instance));
    actions.add(action);
    if (actionFailure case final failure?) throw failure;
  }

  ExtensionCopyDto? installed = _copy;
  ExtensionNoticeDto? notice;
  final noticePanels = <BigInt>[];
  final askedNotice = Completer<void>();
  Completer<ExtensionNoticeDto?>? blockedNotice;
  ExtensionCopyDto? previous;
  final changes = <ExtensionChoicesDto>[];
  ExtensionFailureDto? changeFailure;
  ExtensionFailureDto? switchFailure;
  final installations = <ExtensionChoicesDto>[];
  final switches = <bool>[];
  var panels = 0;
  final inspected = <(int, FileDto, int)>[];
  final confirmed = <(BigInt, BigInt)>[];
  final dismissed = Completer<BigInt>();
  final checking = Completer<void>();
  final answerCheck = Completer<ExtensionCopyDto?>();
  final saving = Completer<String>();
  final answerSave = Completer<void>();

  @override
  Future<VoiceFrameDto?> crateApiVoiceNextVoice({
    required BigInt sessionId,
    required BigInt lastNumber,
  }) async => null;

  @override
  void crateApiVoiceDoLeaveVoice({required BigInt sessionId}) {}

  Uint8List? commandPackage;

  void show(int revision, [FileDto? first, FileDto? second]) {
    final parts = [?first, ?second];
    files
      ..clear()
      ..addAll(parts);
    parts.sort((a, b) => a.key.part_.compareTo(b.key.part_));
    rows[0] = ItemRowDto(
      id: _post.id,
      status: _post.status,
      place: _post.place,
      at: _post.at,
      changed: revision,
      unread: 0,
      author: _post.author,
      authorDeviceHex: _post.authorDeviceHex,
      mine: false,
      body: BodyDto(
        chat: ChatBodyDto(
          commandPackage: commandPackage,
          canErase: false,
          text: 'revision $revision',
          outside: outside,
          postedMs: 1,
          edited: revision > 1,
          newer: false,
          textNewer: false,
          namesMe: false,
          answersMe: false,
          channels: const [],
          reactions: const [],
          files: [for (final f in parts) f.file],
        ),
      ),
    );
  }

  @override
  Future<SessionFrameDto?> crateApiNextFrame({
    required BigInt sessionId,
    required BigInt lastNumber,
  }) async {
    final f = await super.crateApiNextFrame(
      sessionId: sessionId,
      lastNumber: lastNumber,
    );
    if (f == null) return null;
    return SessionFrameDto(
      number: f.number,
      extensionRuns:
          frames ??
          [
            if (extensionRun case final run?)
              ExtensionFrameDto(
                instance: run.instance,
                revision: f.number,
                run: run,
              ),
          ],
      showNumber: f.showNumber,
      stateRev: f.stateRev,
      mentionHistory: f.mentionHistory,
      mentionMarks: f.mentionMarks,
      channels: f.channels,
      files: omitFiles ? null : f.files,
      windows: omitRows
          ? [
              for (final w in f.windows)
                WindowDto(
                  chatIdHex: w.chatIdHex,
                  feature: w.feature,
                  limit: w.limit,
                  status: w.status,
                  older: w.older,
                  hasOlder: w.hasOlder,
                  hasNewer: w.hasNewer,
                  arrival: w.arrival,
                ),
            ]
          : f.windows,
      reading: f.reading,
      alerts: f.alerts,
      folders: f.folders,
      folderViews: f.folderViews,
    );
  }

  @override
  Future<bool> crateApiExtensionWindowExtensionsAvailable({
    required BigInt sessionId,
  }) async => true;

  @override
  Future<BigInt> crateApiExtensionWindowOpenExtension({
    required BigInt sessionId,
  }) async => BigInt.from(++panels);

  @override
  Future<ExtensionReviewDto> crateApiExtensionWindowInspectExtension({
    required BigInt sessionId,
    required BigInt panel,
    required int index,
    required FileDto file,
    required int changed,
  }) async {
    inspected.add((index, file, changed));
    if (changed == 1) throw ExtensionFailureDto.invalid;
    return ExtensionReviewDto(
      incoming: incoming,
      installed: previous,
      previous: previous == null ? null : savedChoices,
      author: _post.author,
      device: _post.authorDeviceHex,
      decision: panel + BigInt.from(10),
    );
  }

  @override
  Future<ExtensionCopyDto> crateApiExtensionWindowInstallExtension({
    required BigInt sessionId,
    required BigInt panel,
    required BigInt decision,
    required ExtensionChoicesDto choices,
  }) async {
    installations.add(choices);
    savedChoices = choices;
    confirmed.add((panel, decision));
    if (confirmed.length > 1) return _copy;
    checking.complete();
    return (await answerCheck.future)!;
  }

  @override
  Future<ExtensionNoticeDto?> crateApiExtensionWindowExtensionNotice({
    required BigInt sessionId,
    required BigInt panel,
  }) async {
    noticePanels.add(panel);
    if (!askedNotice.isCompleted) askedNotice.complete();
    final blocked = blockedNotice;
    if (blocked != null) return blocked.future;
    return notice;
  }

  @override
  Future<List<ExtensionSlotDto>> crateApiExtensionWindowExtensionLibrary({
    required BigInt sessionId,
    required BigInt panel,
  }) async => [
    for (final copy in [?installed, ...otherCopies])
      ExtensionSlotDto(name: copy.name, state: .ready, installed: copy),
  ];

  @override
  Future<ExtensionSettingsDto> crateApiExtensionWindowSelectExtensionSettings({
    required BigInt sessionId,
    required BigInt panel,
    required ExtensionCopyDto copy,
  }) async {
    if (installed != copy && !otherCopies.contains(copy)) {
      throw ExtensionFailureDto.unavailable;
    }
    return ExtensionSettingsDto(
      installed: copy,
      choices:
          savedChoices ??
          (extensionRun?.copy == copy ? extensionRun?.choices : null),
      decision: panel + BigInt.from(20),
    );
  }

  @override
  Future<void> crateApiExtensionWindowChangeExtension({
    required BigInt sessionId,
    required BigInt panel,
    required BigInt decision,
    required ExtensionChoicesDto choices,
  }) async {
    expect(decision, panel + BigInt.from(20));
    changes.add(choices);
    if (changeFailure case final failure?) throw failure;
    savedChoices = choices;
  }

  @override
  Future<ExtensionCopyDto?> crateApiExtensionWindowExtensionStatus({
    required BigInt sessionId,
    required BigInt panel,
    required String name,
  }) async => _copy;

  @override
  Future<ExtensionRemovalDto> crateApiExtensionWindowReviewExtensionRemoval({
    required BigInt sessionId,
    required BigInt panel,
    required String name,
    required String pin,
  }) async {
    final copy = installed!;
    expect((name, pin), (copy.name, copy.digest));
    return ExtensionRemovalDto(installed: copy, decision: panel + BigInt.one);
  }

  @override
  Future<ExtensionCopyDto?> crateApiExtensionWindowConfirmExtension({
    required BigInt sessionId,
    required BigInt panel,
    required BigInt decision,
  }) async {
    expect(decision, panel + BigInt.one);
    installed = null;
    return null;
  }

  @override
  Future<void> crateApiExtensionWindowSwitchExtension({
    required BigInt sessionId,
    required BigInt panel,
    required BigInt decision,
    required bool on_,
  }) async {
    expect(decision, panel + BigInt.from(20));
    switches.add(on_);
    if (switchFailure case final failure?) throw failure;
  }

  @override
  Future<void> crateApiExtensionWindowCloseExtension({
    required BigInt sessionId,
    required BigInt panel,
  }) async {
    if (!dismissed.isCompleted) dismissed.complete(panel);
  }

  @override
  Future<void> crateApiDoSaveDrafts({
    required BigInt sessionId,
    required String chatIdHex,
    required List<DraftDto> drafts,
  }) {
    if (!saving.isCompleted) saving.complete(drafts.single.text);
    return answerSave.future;
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  late ExtensionBridge bridge;
  late Store store;
  ExtensionDialog dialog() => switch (store.state.dialog) {
    final ExtensionDialog d => d,
    _ => fail('Expected an extension dialog'),
  };
  void press(ExtensionAction action) =>
      store.dispatch(ExtensionDecision(dialog().request, action));
  Future<void> inspected() =>
      until(store, (_) => dialog().page is! LookingForExtension);
  Future<void> refresh(int revision) {
    bridge.news();
    return until(
      store,
      (s) => s.core.rows.any((r) => r.text == 'revision $revision'),
    );
  }

  setUp(() async {
    bridge = ExtensionBridge()..show(1, _saved());
    RustLib.initMock(api: bridge);
    addTearDown(RustLib.dispose);
    final core = await FrbCore.openLocal(dataDir: 'unused');
    addTearDown(core.close);
    store = Store(core, clientId: 't');
    addTearDown(store.close);
    await until(
      store,
      (s) => s.core.fileUses?.any(store.canReviewExtension) == true,
    );
  });

  Future<void> invalid() async {
    store.reviewExtension(store.state.core.fileUses!.single);
    await inspected();
    expect(
      dialog().page,
      isA<ExtensionProblem>().having(
        (p) => p.reason,
        'reason',
        ExtensionFailure.invalid,
      ),
    );
  }

  test(
    'notice preserves decisions and reports a pending last removal',
    () async {
      const refused = ExtensionNoticeDto(
        step: 'Register',
        code: 5,
        record: false,
        cleanup: false,
      );
      bridge.notice = refused;
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenExtensionSettings());
      await until(
        store,
        (s) => s.dialog is ExtensionDialog && dialog().notice == refused,
      );
      final original = dialog().request;
      press(.details);
      expect(dialog().request, same(original));
      expect(bridge.noticePanels, [BigInt.one]);
      expect(bridge.switches, isEmpty);
      press(.removal);
      await inspected();
      expect(dialog().notice, isNull);
      bridge.notice = const ExtensionNoticeDto(record: false, cleanup: true);
      press(.confirm);
      await until(
        store,
        (s) => s.dialog is ExtensionDialog && dialog().page is AbsentExtension,
      );
      expect(dialog().notice?.cleanup, isTrue);
      expect(bridge.installed, isNull);
      expect(bridge.noticePanels, [BigInt.one, BigInt.one]);
      expect(bridge.panels, 1);
    },
  );

  test('a late diagnostic cannot change a new review', () async {
    final blocked = bridge.blockedNotice = Completer<ExtensionNoticeDto?>();
    store.dispatch(const OpenSettings());
    store.dispatch(const OpenExtensionSettings());
    await bridge.askedNotice.future;
    expect(bridge.noticePanels, [BigInt.one]);
    press(.removal);
    blocked.complete(
      const ExtensionNoticeDto(
        record: true,
        cleanup: false,
        step: 'Read worker-profile',
      ),
    );
    await inspected();
    expect(dialog().page, isA<RemoveExtension>());
    expect(dialog().notice, isNull);
    expect(bridge.panels, 1);
  });

  test('closing a panel retires its outstanding diagnostic', () async {
    final blocked = bridge.blockedNotice = Completer<ExtensionNoticeDto?>();
    store.dispatch(const OpenSettings());
    store.dispatch(const OpenExtensionSettings());
    await bridge.askedNotice.future;
    press(.close);
    expect(await bridge.dismissed.future, BigInt.one);
    bridge.blockedNotice = null;
    bridge.notice = const ExtensionNoticeDto(
      step: 'Save worker-profile',
      record: true,
      cleanup: false,
    );
    store.dispatch(const OpenSettings());
    store.dispatch(const OpenExtensionSettings());
    await until(
      store,
      (s) => s.dialog is ExtensionDialog && dialog().notice == bridge.notice,
    );
    final fresh = dialog();
    blocked.complete(
      const ExtensionNoticeDto(
        step: 'Register',
        code: 5,
        record: false,
        cleanup: false,
      ),
    );
    bridge.show(2, _saved());
    await refresh(2);
    expect(dialog(), same(fresh));
    expect(bridge.noticePanels, [BigInt.one, BigInt.two]);
    expect(bridge.panels, 2);
  });

  test('turning off a newer highlight leaves the earlier mark live', () async {
    const other = ExtensionCopyDto(
      requestsRandom: false,
      requestsDate: false,
      cleanup: false,
      requestsPost: false,
      name: 'books',
      publisher: 'Mira',
      digest: 'books',
      bytes: 10,
    );
    ExtensionFrameDto mark(ExtensionCopyDto copy, BigInt id) =>
        ExtensionFrameDto(
          instance: id,
          revision: BigInt.one,
          run: ExtensionRunDto(
            instance: id,
            grant: id,
            copy: copy,
            choices: noAccess.edit(
              channel: quietChat,
              read: true,
              mark: true,
              on: true,
            ),
            phase: .on_,
            marked: [_post.id],
          ),
        );
    bridge.installed = _copy;
    bridge.otherCopies.add(other);
    bridge.frames = [mark(_copy, BigInt.one), mark(other, BigInt.two)];
    bridge.show(2, _saved());
    await refresh(2);
    final row = store.state.core.rows.single;
    expect(store.markedBy(row), '${_copy.name}, books');
    store.dispatch(const OpenSettings());
    store.dispatch(const OpenExtensionSettings());
    await inspected();
    final slots = (dialog().page as ExtensionLibrary).slots;
    expect(slots.map((s) => s.installed), [_copy, other]);
    final choose = ChooseExtension(dialog().request, slots.last);
    store.dispatch(choose);
    await inspected();
    expect(dialog().copy, other);
    press(ExtensionAction.turnOff);
    expect(store.markedBy(row), _copy.name);
    await until(store, (_) => dialog().page is InstalledExtension);
    expect(store.runFor(other)?.phase, ExtensionPhaseDto.off);
    expect(store.runFor(_copy)?.phase, ExtensionPhaseDto.on_);
    bridge.frames = [
      for (final f in bridge.frames!)
        ExtensionFrameDto(instance: f.instance, revision: f.revision),
    ];
    bridge.show(3, _saved());
    await refresh(3);
    expect(store.markedBy(store.state.core.rows.single), _copy.name);
    bridge.frames = [bridge.frames!.first];
    bridge.show(4, _saved());
    await refresh(4);
    expect(store.runFor(other), isNull);
    expect(store.markedBy(store.state.core.rows.single), _copy.name);
  });

  test('Look again follows the saved use across a delta frame', () async {
    await invalid();
    final other = _saved(part: 1, hash: '02', path: '/b');
    bridge.show(2, other, _saved());
    await refresh(2);
    bridge
      ..omitFiles = true
      ..show(3, other, _saved());
    await refresh(3);
    press(ExtensionAction.again);
    await inspected();
    expect(dialog().page, isA<IncomingExtension>());
    expect(bridge.inspected, [(0, _saved(), 1), (1, _saved(), 3)]);
  });

  test(
    'Settings discovers the copy and scopes controls to its digest',
    () async {
      bridge.installed = null;
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenExtensionSettings());
      await inspected();
      expect((dialog().page as AbsentExtension).name, isNull);
      expect(store.hasExtensionControls, isFalse);
      press(ExtensionAction.close);

      bridge
        ..installed = const ExtensionCopyDto(
          requestsRandom: false,
          requestsDate: false,
          cleanup: false,
          requestsPost: false,
          name: 'film-club',
          publisher: 'Ada',
          digest: 'replacement',
          bytes: 5,
        )
        ..previous = _copy
        ..extensionRun = ExtensionRunDto(
          grant: BigInt.one,
          instance: BigInt.one,
          copy: bridge.installed!,
          choices: ExtensionChoicesDto(
            postAnswer: false,
            spaceMb: 50,
            on_: true,
            channel: quietChat,
            read: true,
            mark: true,
            random: false,
            localDate: false,
          ),
          phase: ExtensionPhaseDto.on_,
          marked: [_post.id],
        )
        ..show(2, _saved());
      await refresh(2);
      store.reviewExtension(store.state.core.fileUses!.single);
      await inspected();
      expect(
        (dialog().page as IncomingExtension).choices?.mark,
        isFalse,
        reason: 'other digest supplied choices',
      );
      press(ExtensionAction.showInstalled);
      await inspected();
      expect((dialog().page as InstalledExtension).copy.digest, _copy.digest);
      expect(
        store.hasExtensionControls,
        isFalse,
        reason: 'other digest got controls',
      );
      expect(store.markedBy(store.state.core.rows.single), _copy.name);
    },
  );

  test('only Install confirms the displayed channel and rights', () async {
    final films = '00' * 32, direct = '04' * 32;
    bridge.channels.addAll({films: 'Films', direct: 'Direct'});
    bridge.direct.add(direct);
    bridge.show(2, _saved());
    await refresh(2);
    expect(store.extensionChannels, {quietChat: 'General', films: 'Films'});
    store.reviewExtension(store.state.core.fileUses!.single);
    await inspected();
    final first = dialog();
    expect(
      (first.page as IncomingExtension).choices,
      noAccess.edit(channel: quietChat, read: true, mark: true),
      reason: 'suggest just the requested filter rights',
    );
    store.dispatch(
      ChooseExtensionRights(
        first.request,
        ExtensionChoicesDto(
          postAnswer: false,
          spaceMb: 50,
          on_: false,
          channel: films,
          read: false,
          mark: true,
          random: false,
          localDate: false,
        ),
      ),
    );
    store.dispatch(ExtensionDecision(first.request, ExtensionAction.confirm));
    expect(dialog().page, isA<IncomingExtension>(), reason: 'old choices');
    expect(bridge.installations, isEmpty);
    press(ExtensionAction.confirm);
    await bridge.checking.future;
    expect(
      bridge.installations.single,
      ExtensionChoicesDto(
        postAnswer: false,
        spaceMb: 50,
        on_: false,
        channel: films,
        read: false,
        mark: true,
        random: false,
        localDate: false,
      ),
      reason: 'confirmed choices',
    );
    bridge.answerCheck.complete(_copy);
    await until(store, (_) => dialog().page is! CheckingExtension);
    expect(bridge.switches, isEmpty);
    press(ExtensionAction.close);
    bridge
      ..previous = _copy
      ..extensionRun = null
      ..show(3, _saved());
    await refresh(3);
    store.reviewExtension(store.state.core.fileUses!.single);
    await inspected();
    expect(
      (dialog().page as IncomingExtension).choices,
      ExtensionChoicesDto(
        postAnswer: false,
        spaceMb: 50,
        on_: false,
        channel: films,
        read: false,
        mark: true,
        random: false,
        localDate: false,
      ),
      reason: 'preserve restrictions',
    );
    press(ExtensionAction.close);
    store.dispatch(const OpenSettings());
    store.dispatch(const OpenExtensionSettings());
    await inspected();
    final edit = ChooseExtensionRights(
      dialog().request,
      ExtensionChoicesDto(
        postAnswer: false,
        spaceMb: 50,
        on_: false,
        channel: quietChat,
        read: true,
        mark: false,
        random: false,
        localDate: false,
      ),
    );
    store.dispatch(edit);
    await until(store, (_) => dialog().page is InstalledExtension);
    store.dispatch(edit);
    expect(
      bridge.changes.single,
      ExtensionChoicesDto(
        postAnswer: false,
        spaceMb: 50,
        on_: false,
        channel: quietChat,
        read: true,
        mark: false,
        random: false,
        localDate: false,
      ),
    );
    expect(store.extensionRun, isNull, reason: 'retired choices');
    expect(bridge.switches, isEmpty);
  });

  test(
    'one decision starts a list and preserves its space limit on replacement',
    () async {
      bridge
        ..incoming = ExtensionCopyDto(
          records: const RecordAccess(read: true, save: true),
          requestsRandom: false,
          requestsDate: false,
          cleanup: false,
          requestsPost: false,
          name: 'list',
          publisher: 'Ada',
          digest: 'checked',
          bytes: 42,
          pane: 'extension:${'a' * 64}:list:home',
        )
        ..show(2, _saved());
      await refresh(2);
      store.reviewExtension(store.state.core.fileUses!.single);
      await inspected();
      final choices = (dialog().page as IncomingExtension).choices!;
      expect(
        choices,
        noAccess.edit(channel: quietChat, records: bridge.incoming.records),
      );
      for (final bad in [
        choices.edit(spaceMb: 0x100000000),
        choices.edit(spaceMb: 0),
        choices.edit(records: noRecords),
      ]) {
        store.dispatch(ChooseExtensionRights(dialog().request, bad));
        press(ExtensionAction.installOn);
        expect(bridge.installations, isEmpty);
        expect(dialog().page, isA<IncomingExtension>());
      }
      final tight = choices.edit(spaceMb: 17);
      store.dispatch(ChooseExtensionRights(dialog().request, tight));
      press(ExtensionAction.installOn);
      await bridge.checking.future;
      expect(bridge.installations.single, tight.edit(on: true));
      bridge.answerCheck.complete(bridge.incoming);
      await until(store, (_) => dialog().page is InstalledExtension);
      expect(bridge.switches, isEmpty);
      press(ExtensionAction.close);
      bridge.previous = bridge.incoming;
      store.reviewExtension(store.state.core.fileUses!.single);
      await inspected();
      expect(
        (dialog().page as IncomingExtension).choices,
        tight.edit(on: true),
      );
      press(ExtensionAction.close);
      expect(bridge.installations, hasLength(1));
    },
  );

  test('raising the limit preserves a waiting pane and its grant', () async {
    final copy = ExtensionCopyDto(
      records: const RecordAccess(read: true, save: true),
      requestsRandom: false,
      requestsDate: false,
      cleanup: false,
      requestsPost: false,
      name: 'tasks',
      publisher: 'Ada',
      digest: 'checked',
      bytes: 42,
      pane: 'extension:${'a' * 64}:tasks:home',
    );
    var saved = noAccess.edit(
      channel: quietChat,
      records: const RecordAccess(read: true, save: true),
      on: true,
    );
    bridge.installed = copy;
    for (final phase in [
      ExtensionPhaseDto.waitingOpen,
      ExtensionPhaseDto.waitingCapacity,
    ]) {
      final revision = bridge.changes.length + 2;
      bridge
        ..extensionRun = ExtensionRunDto(
          grant: BigInt.one,
          instance: BigInt.two,
          copy: copy,
          choices: saved,
          phase: phase,
          marked: const [],
        )
        ..show(revision, _saved());
      await refresh(revision);
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenExtensionSettings());
      await inspected();
      saved = saved.edit(spaceMb: saved.spaceMb + 10);
      store.dispatch(ChooseExtensionRights(dialog().request, saved));
      press(.save);
      await until(store, (_) => dialog().page is InstalledExtension);
      expect(bridge.changes.last.on_, isTrue, reason: phase.name);
      expect(bridge.changes.last, saved);
      expect(store.runFor(copy)?.grant, BigInt.one);
      expect(store.runFor(copy)?.phase, phase);
      expect(bridge.switches, isEmpty);
      press(.close);
    }
  });

  test('a command gets only the confirmed submission right', () async {
    bridge
      ..incoming = const ExtensionCopyDto(
        requestsRandom: false,
        requestsDate: false,
        cleanup: false,
        requestsPost: false,
        name: 'metric',
        publisher: 'Ada',
        digest: 'checked',
        bytes: 42,
        command: 'units',
      )
      ..show(2, _saved());
    await refresh(2);
    store.reviewExtension(store.state.core.fileUses!.single);
    await inspected();
    final granted = (dialog().page as IncomingExtension).choices!;
    expect(granted, commandAccess(quietChat).edit(submit: true));
    store.dispatch(
      ChooseExtensionRights(dialog().request, granted.edit(submit: false)),
    );
    press(.installOn);
    expect(bridge.installations, isEmpty);
    expect(granted.chooseChannel('new').enabled, isFalse);
    expect(granted.edit(read: true).valid, isFalse);
    expect(granted.edit(spaceMb: 1).valid, isFalse);
    store.dispatch(ChooseExtensionRights(dialog().request, granted));
    press(.installOn);
    await bridge.checking.future;
    expect(bridge.installations.single, granted.edit(on: true));
    expect(bridge.submissions, isEmpty);
    bridge.answerCheck.complete(bridge.incoming);
    await until(store, (_) => dialog().page is! CheckingExtension);
  });

  test('a pane asks only for pane access and accepts a refusal', () async {
    bridge
      ..incoming = ExtensionCopyDto(
        records: const RecordAccess(read: true, save: true),
        requestsRandom: false,
        requestsDate: false,
        cleanup: false,
        requestsPost: false,
        name: 'list',
        publisher: 'Ada',
        digest: 'checked',
        bytes: 42,
        pane: 'extension:${'a' * 64}:list:home',
      )
      ..show(2, _saved());
    await refresh(2);
    store.reviewExtension(store.state.core.fileUses!.single);
    await inspected();
    expect(
      (dialog().page as IncomingExtension).choices,
      ExtensionChoicesDto(
        postAnswer: false,
        spaceMb: 50,
        on_: false,
        channel: quietChat,
        read: false,
        mark: false,
        records: const RecordAccess(read: true, save: true),
        random: false,
        localDate: false,
      ),
    );
    store.dispatch(
      ChooseExtensionRights(
        dialog().request,
        ExtensionChoicesDto(
          postAnswer: false,
          spaceMb: 50,
          on_: false,
          channel: quietChat,
          read: false,
          mark: false,
          records: noRecords,
          random: false,
          localDate: false,
        ),
      ),
    );
    press(ExtensionAction.confirm);
    await bridge.checking.future;
    expect(
      bridge.installations.single,
      ExtensionChoicesDto(
        postAnswer: false,
        spaceMb: 50,
        on_: false,
        channel: quietChat,
        read: false,
        mark: false,
        records: noRecords,
        random: false,
        localDate: false,
      ),
    );
    bridge.answerCheck.complete(bridge.incoming);
    await until(store, (_) => dialog().page is InstalledExtension);
    expect(bridge.switches, isEmpty);
  });

  test('removing a different slot keeps the current mark', () async {
    bridge
      ..extensionRun = ExtensionRunDto(
        grant: BigInt.one,
        instance: BigInt.one,
        copy: _copy,
        choices: ExtensionChoicesDto(
          postAnswer: false,
          spaceMb: 50,
          on_: true,
          channel: quietChat,
          read: true,
          mark: true,
          random: false,
          localDate: false,
        ),
        phase: ExtensionPhaseDto.on_,
        marked: [_post.id],
      )
      ..show(2, _saved());
    await refresh(2);
    final row = store.state.core.rows.single;
    expect(store.markedBy(row), _copy.name);
    for (final copy in [
      const ExtensionCopyDto(
        requestsRandom: false,
        requestsDate: false,
        cleanup: false,
        requestsPost: false,
        name: 'another',
        publisher: 'Ada',
        digest: 'other',
        bytes: 5,
      ),
      _copy,
    ]) {
      bridge.installed = copy;
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenExtensionSettings());
      await inspected();
      press(ExtensionAction.removal);
      await inspected();
      press(ExtensionAction.confirm);
      final expected = copy == _copy ? null : _copy.name;
      expect(store.markedBy(row), expected, reason: 'removing ${copy.name}');
      await until(store, (s) => s.dialog == null);
      expect(bridge.installed, isNull);
      expect(store.markedBy(row), expected, reason: 'removed ${copy.name}');
    }
  });

  test(
    'a mark follows the checked text and never crosses a local Off',
    () async {
      ExtensionRunDto run(int instance) => ExtensionRunDto(
        grant: BigInt.from(instance),
        instance: BigInt.from(instance),
        copy: _copy,
        choices: ExtensionChoicesDto(
          postAnswer: false,
          spaceMb: 50,
          on_: true,
          channel: quietChat,
          read: true,
          mark: true,
          random: false,
          localDate: false,
        ),
        phase: ExtensionPhaseDto.on_,
        marked: [_post.id],
      );
      final shown = store.state.core.rows.single;
      expect(store.markedBy(shown), isNull);
      bridge
        ..omitRows = true
        ..extensionRun = run(2)
        ..news();
      await until(store, (_) => store.extensionRun != null);
      expect(store.markedBy(shown), _copy.name, reason: 'mark on omitted row');
      Row other({String? chat, String? event, String? text}) => Row(
        chat: chat ?? shown.chat,
        id: 'local display id',
        eventId: event ?? shown.eventId,
        author: shown.author,
        text: text ?? shown.text,
        status: shown.status,
      );
      expect(store.markedBy(other()), _copy.name, reason: 'signed identity');
      expect(
        store.markedBy(other(chat: 'different')),
        isNull,
        reason: 'wrong channel',
      );
      expect(
        store.markedBy(other(event: 'different')),
        isNull,
        reason: 'wrong item',
      );
      expect(
        store.markedBy(other(text: 'other text')),
        isNull,
        reason: 'wrong text',
      );
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenExtensionSettings());
      await inspected();
      expect(dialog().page, isA<InstalledExtension>());
      final off = ExtensionDecision(dialog().request, ExtensionAction.turnOff);
      store.dispatch(off);
      expect(store.markedBy(shown), isNull, reason: 'immediate stop');
      await until(store, (_) => dialog().page is InstalledExtension);
      store.dispatch(off);
      expect(bridge.switches, [false]);
      expect(
        store.extensionRun?.choices.read,
        isTrue,
        reason: 'Off keeps rights',
      );
      bridge
        ..omitRows = false
        ..show(2, _saved());
      await refresh(2);
      expect(
        store.markedBy(store.state.core.rows.single),
        isNull,
        reason: 'late mark',
      );
      expect(
        store.extensionRun?.phase,
        ExtensionPhaseDto.off,
        reason: 'late status',
      );
      expect(store.extensionRun?.marked, isEmpty);
      bridge
        ..outside = const OutsideDto(
          name: 'Mira',
          writerId: '42',
          program: false,
          stickers: [],
          files: 0,
        )
        ..extensionRun = run(3)
        ..show(3, _saved());
      await refresh(3);
      expect(store.state.core.rows.single.outside?.name, 'Mira');
      expect(
        store.markedBy(store.state.core.rows.single),
        _copy.name,
        reason: 'fresh run',
      );
      final current = store.state.core.rows.single;
      void revoke() => store.dispatch(
        ChooseExtensionRights(
          dialog().request,
          ExtensionChoicesDto(
            postAnswer: false,
            spaceMb: 50,
            on_: false,
            channel: quietChat,
            read: true,
            mark: false,
            random: false,
            localDate: false,
          ),
        ),
      );
      bridge.changeFailure = ExtensionFailureDto.changed;
      revoke();
      await until(store, (_) => dialog().page is ExtensionProblem);
      expect(store.markedBy(current), _copy.name, reason: 'stale decision');
      press(ExtensionAction.again);
      await inspected();
      bridge.changeFailure = ExtensionFailureDto.unavailable;
      revoke();
      await until(store, (_) => dialog().page is ExtensionProblem);
      expect(store.markedBy(current), isNull, reason: 'failed after stop');
      expect(store.extensionRun, isNull);
      bridge
        ..extensionRun = run(4)
        ..show(4, _saved());
      await refresh(4);
      expect(store.markedBy(store.state.core.rows.single), _copy.name);
      press(ExtensionAction.again);
      await inspected();
      bridge.switchFailure = ExtensionFailureDto.unavailable;
      press(ExtensionAction.turnOff);
      await until(store, (_) => dialog().page is ExtensionProblem);
      expect(
        store.markedBy(store.state.core.rows.single),
        isNull,
        reason: 'failed Off',
      );
      expect(store.extensionRun?.choices.mark, isTrue);
      bridge
        ..extensionRun = ExtensionRunDto(
          grant: BigInt.from(4),
          instance: BigInt.from(4),
          copy: _copy,
          choices: run(4).choices,
          phase: ExtensionPhaseDto.failed,
          reason: ExtensionStopDto.cleanup,
          marked: const [],
        )
        ..show(5, _saved());
      await refresh(5);
      expect(store.extensionRun?.reason, ExtensionStopDto.cleanup);
      bridge
        ..extensionRun = run(5)
        ..show(6, _saved());
      await refresh(6);
      final unchanged = store.state.core.rows.single;
      expect(store.markedBy(unchanged), _copy.name);
      // Drop just the grant. Different text would itself hide a stale star.
      final rev = store.state.core.rev;
      bridge
        ..omitRows = true
        ..extensionRun = null
        ..news();
      await until(store, (s) => s.core.rev > rev);
      expect(store.state.core.rows.single.text, unchanged.text);
      expect(store.markedBy(unchanged), isNull, reason: 'lost grant');
      expect(store.extensionRun, isNull, reason: 'lost choices');
    },
  );

  for (final (what, replacement) in [
    ('bytes', _saved(hash: '02')),
    ('path', _saved(path: '/b')),
  ]) {
    test('changed $what: never follow the original to another part', () async {
      await invalid();
      bridge.show(2, replacement, _saved(part: 1));
      await refresh(2);
      final uses = store.state.core.fileUses!;
      expect(uses, hasLength(2));
      expect(uses.every(store.canReviewExtension), isTrue);
      press(ExtensionAction.again);
      await inspected();
      expect(
        dialog().page,
        isA<ExtensionProblem>().having(
          (p) => p.reason,
          'reason',
          ExtensionFailure.chooseAgain,
        ),
      );
      expect(bridge.inspected, hasLength(1));
    });
  }

  test('exit cancels confirmation while a draft save is blocked', () async {
    bridge.show(2, _saved());
    await refresh(2);
    addTearDown(() {
      if (!bridge.answerSave.isCompleted) bridge.answerSave.complete();
    });
    final chat = store.state.core.fileUses!.single.chat;
    store.dispatch(DraftChanged(chat, 'draft', 5, 5));
    expect(await bridge.saving.future, 'draft');
    store.reviewExtension(store.state.core.fileUses!.single);
    await inspected();
    final old = ExtensionDecision(dialog().request, ExtensionAction.confirm);
    store.dispatch(old);
    await bridge.checking.future;
    expect(bridge.dismissed.isCompleted, isFalse);
    final exit = store.requestExit();
    expect(store.state.dialog, isNull);
    expect(await bridge.dismissed.future, BigInt.one);
    store.reviewExtension(store.state.core.fileUses!.single);
    expect(store.state.dialog, isNull, reason: 'reopened during exit');
    bridge.answerSave.completeError(StateError('disk full'));
    expect(await exit, isFalse);
    expect(store.state.dialog, isA<DraftsDialog>());
    store.dispatch(const Escape());
    store.reviewExtension(store.state.core.fileUses!.single);
    await inspected();
    final fresh = dialog();
    expect(fresh.page, isA<IncomingExtension>());
    store.dispatch(old);
    expect(dialog(), same(fresh));
    bridge.answerCheck.complete(_copy);
    // Observe a subsequent frame after delivering the old panel's success.
    bridge.show(3, _saved());
    await refresh(3);
    expect(dialog(), same(fresh));
    expect(bridge.confirmed, [(BigInt.one, BigInt.from(11))]);
    press(ExtensionAction.confirm);
    await until(store, (_) => dialog().page is! CheckingExtension);
    expect(dialog().page, isA<InstalledExtension>());
    expect(bridge.confirmed.last, (BigInt.two, BigInt.from(12)));
  });
}
