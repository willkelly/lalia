// After a fault in the core nothing can be read or saved any more. What is on
// the screen stays, and closing waits for nothing.
import 'dart:async';
import 'dart:ui' show AppExitResponse;

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb/frb_generated.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart' show generalChannel;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/until.dart';

final _general = '01' * 32, _device = '02' * 32;
final _ready = StatusDto(
  state: StateDto.ready,
  done: BigInt.zero,
  total: BigInt.zero,
);

/// The node's side of the bridge, up to its fault.
class _Bridge extends Fake implements RustLibApi {
  final fault = Completer<Never>()..future.ignore();
  final posted = Completer<void>();
  var drafts = const <DraftDto>[];
  var ended = false;
  final _windows = StreamController<(BigInt, List<WindowRequestDto>)>();
  late final _shown = StreamIterator(_windows.stream);
  var _number = BigInt.zero;

  @override
  Future<SessionOpenDto> crateApiOpenLocalSession({
    required String dataDir,
    required bool localOnly,
  }) async => SessionOpenDto(
    sessionId: BigInt.one,
    localEndpoint: 'local',
    memberIdHex: '03' * 32,
    deviceIdHex: _device,
    networkIdHex: '07' * 32,
    serviceSignerHex: '',
    defaultChatIdHex: _general,
  );

  @override
  Future<void> crateApiShowWindows({
    required BigInt sessionId,
    required BigInt showNumber,
    required List<WindowRequestDto> windows,
    required List<String> lookingAt,
  }) async => _windows.add((showNumber, windows));

  @override
  Future<SessionFrameDto?> crateApiNextFrame({
    required BigInt sessionId,
    required BigInt lastNumber,
  }) async {
    if (!await Future.any([_shown.moveNext(), fault.future])) return null;
    final (show, windows) = _shown.current;
    _number += BigInt.one;
    return SessionFrameDto(
      number: _number,
      showNumber: show,
      stateRev: _number,
      alerts: AlertsDto(rings: BigInt.zero, chats: const []),
      files: const [],
      channels: ChannelsViewDto(
        online: true,
        localEndpoint: 'local',
        networkIdHex: '07' * 32,
        defaultChatIdHex: _general,
        personalChatIdHex: '08' * 32,
        canManageChannels: true,
        canRenameChannels: true,
        channels: [
          ChannelViewDto(
            idHex: _general,
            name: 'General',
            kind: 'channel',
            archived: false,
            unreadCount: 0,
            status: _ready,
            alert: AlertLevelDto.mentions,
            dimmed: false,
            unconfirmed: BigInt.zero,
          ),
        ],
        pendingReaders: const [],
        waiting: const [],
        networkNames: [
          NetworkNameDto(
            deviceHex: 'local',
            code: 'local',
            confirmed: true,
            memberActive: true,
            founder: true,
            manages: true,
            admin: false,
            canRemove: false,
            memberIdHex: '03' * 32,
            active: true,
          ),
        ],
        routes: const [],
      ),
      windows: [
        for (final w in windows)
          WindowDto(
            chatIdHex: w.chatIdHex,
            feature: w.feature,
            limit: w.limit,
            status: _ready,
            rows: [
              ItemRowDto(
                id: _device + '1'.padLeft(32, '0'),
                status: RowStatusDto.shown,
                place: 1,
                changed: 1,
                unread: 0,
                author: 'Bob',
                authorDeviceHex: '04' * 32,
                mine: false,
                body: const BodyDto(
                  chat: ChatBodyDto(
                    text: 'can still be read',
                    postedMs: 1,
                    edited: false,
                    newer: false,
                    files: [],
                    reactions: [],
                  ),
                ),
              ),
            ],
            hasMore: false,
            arrival: 7,
          ),
      ],
    );
  }

  @override
  Future<List<DraftDto>> crateApiDoLoadDrafts({
    required BigInt sessionId,
  }) async => const [];

  @override
  Future<Uint8List?> crateApiDoLoadAppSettings({
    required BigInt sessionId,
  }) async => null;

  @override
  Future<void> crateApiDoSaveDrafts({
    required BigInt sessionId,
    required String chatIdHex,
    required List<DraftDto> drafts,
  }) async {
    if (ended) throw 'The writer has ended.';
    this.drafts = [
      for (final d in this.drafts)
        if (d.chatIdHex != chatIdHex) d,
      ...drafts,
    ];
  }

  @override
  Future<void> crateApiDoSaveAppSettings({
    required BigInt sessionId,
    required List<int> settings,
    required bool keepOld,
  }) async {
    if (ended) throw 'The writer has ended.';
  }

  @override
  Future<AnswerDto> crateApiDoSendPost({
    required BigInt sessionId,
    required String chatIdHex,
    required String clientMsgId,
    required String text,
    String? replyToUiIdHex,
    required List<FileRefDto> files,
  }) {
    posted.complete();
    return fault.future;
  }
}

Future<Store> _open(WidgetTester tester, _Bridge bridge) async {
  RustLib.initMock(api: bridge);
  addTearDown(RustLib.dispose);
  final store = await pumpApp(
    tester,
    core: await FrbCore.openLocal(dataDir: 'unused'),
    disposeAtEnd: false,
  );
  await tester.pumpAndSettle();
  expect(store.state.activeChat, generalChannel.id);
  expect(find.textContaining('can still be read'), findsOneWidget);
  expect(find.text('Close'), findsNothing);
  return store;
}

Future<void> _stop(WidgetTester tester, Store store, _Bridge bridge) async {
  bridge
    ..ended = true
    ..fault.completeError(SessionEndDto.mustRestart);
  await until(store, (s) => s.coreStopped != null);
  await tester.pumpAndSettle();
  expect(find.text('Lalia has to be started again.'), findsOneWidget);
  expect(find.textContaining('can still be read'), findsOneWidget);
  expect(find.text('Close'), findsOneWidget);
}

void main() {
  // The test binding ends no application, so these ask as the engine does
  // after the button.
  final general = generalChannel.id;

  testWidgets('a fault in the core keeps the text and lets the app close', (
    tester,
  ) async {
    final bridge = _Bridge();
    final store = await _open(tester, bridge);
    await tester.enterText(composer(general), 'on its way');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    await bridge.posted.future;
    await _stop(tester, store, bridge);
    // Nobody knows whether it was posted, so it is kept beside the composer.
    expect(store.state.conv(general).copies.single.draft.text, 'on its way');
    final kept = store.state;
    await tester.enterText(composer(general), 'too late');
    await tester.pumpAndSettle();
    expect(store.state.conv(general).draft, kept.conv(general).draft);
    expect(find.text('too late'), findsNothing);

    // It was saved before it was sent, so closing asks nothing and waits for
    // nothing.
    expect(bridge.drafts.single.text, 'on its way');
    final answer = tester.binding.handleRequestAppExit();
    await tester.pump();
    expect(await answer, AppExitResponse.exit);
  });

  testWidgets('a text that the fault left unsaved is shown before closing', (
    tester,
  ) async {
    final bridge = _Bridge();
    final store = await _open(tester, bridge);
    bridge.ended = true;
    await tester.enterText(composer(general), 'not saved');
    await tester.pumpAndSettle();
    await _stop(tester, store, bridge);
    expect(bridge.drafts, isEmpty);

    final first = tester.binding.handleRequestAppExit();
    await tester.pumpAndSettle();
    expect(await first, AppExitResponse.cancel);
    expect(store.state.dialog, isA<DraftsDialog>());
    expect(find.text('not saved'), findsWidgets);
    store.dispatch(const Escape());
    await tester.pumpAndSettle();
    final second = tester.binding.handleRequestAppExit();
    await tester.pump();
    expect(await second, AppExitResponse.exit);
  });
}
