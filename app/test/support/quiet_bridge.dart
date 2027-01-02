import 'dart:async';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart' show Fake;
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb/api/files.dart';
import 'package:lalia/core/frb/api/folders.dart';
import 'package:lalia/core/frb/frb_generated.dart';
import 'package:lalia/core/shared_folders.dart' show noFolders;

final quietChat = '01' * 32, _device = '02' * 32;
final _ready = StatusDto(
  state: StateDto.ready,
  done: BigInt.zero,
  total: BigInt.zero,
);

ItemRowDto quietMessage(int n, String text, {required bool mine}) => ItemRowDto(
  id: _device + '$n'.padLeft(32, '0'),
  status: RowStatusDto.shown,
  place: n,
  at: 'at',
  changed: n,
  unread: 0,
  author: mine ? 'Ada' : 'Bob',
  authorDeviceHex: mine ? _device : '04' * 32,
  mine: mine,
  body: BodyDto(
    chat: ChatBodyDto(
      canErase: false,
      newer: false,
      textNewer: false,
      namesMe: false,
      answersMe: false,
      text: text,
      postedMs: n,
      edited: false,
      files: const [],
      reactions: const [],
      channels: const [],
    ),
  ),
);

/// The node's side of the bridge, up to its fault. It says what a test puts
/// into it, and nothing by itself.
class QuietBridge extends Fake implements RustLibApi {
  final fault = Completer<Never>()..future.ignore();
  final posted = Completer<void>();
  var drafts = const <DraftDto>[];
  var ended = false;

  /// Whether the session can be closed.
  var closes = true;

  /// What every chat says.
  final rows = [quietMessage(1, 'can still be read', mine: false)];

  /// The first frame never comes.
  var silent = false;

  /// What was saved and ended, in this order.
  final done = <String>[];
  bool get closed => done.contains('closed');

  /// What a post is answered with. By itself it waits for the [fault].
  Future<AnswerDto>? answer;

  var folders = noFolders;
  var folderViews = const <FolderViewDto>[];

  /// So many starts of the shared folders fail.
  var failingStarts = 0;

  /// The folders that were looked through again.
  final lookedAgain = <String>[];

  /// All that this device knows of files.
  final files = <FileDto>[];

  /// The chosen files that are being read.
  final reading = <ReadingFileDto>[];

  /// Channels beside General, by their IDs.
  final channels = <String, String>{};
  final direct = <String>{};
  final people = <NetworkNameDto>[];
  final privatePartners = <String, String>{};
  final archived = <String>{};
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
    defaultChatIdHex: quietChat,
  );

  (BigInt, List<WindowRequestDto>)? _last;

  /// The app hears of [files] as they are now.
  void news() => _windows.add(_last!);

  @override
  Future<void> crateApiShowWindows({
    required BigInt sessionId,
    required BigInt showNumber,
    required List<WindowRequestDto> windows,
    required List<String> lookingAt,
  }) async {
    _last = (showNumber, windows);
    if (!silent) news();
  }

  @override
  Future<void> crateApiStopSession({required BigInt sessionId}) async =>
      done.add('stopped');

  @override
  Future<void> crateApiCloseSession({required BigInt sessionId}) async {
    if (!closes) throw 'synthetic: not closed';
    done.add('closed');
    _windows.close().ignore();
  }

  @override
  Future<SessionFrameDto?> crateApiNextFrame({
    required BigInt sessionId,
    required BigInt lastNumber,
  }) async {
    if (!await Future.any([_shown.moveNext(), fault.future])) return null;
    final (show, windows) = _shown.current;
    _number += BigInt.one;
    return SessionFrameDto(
      extensionRuns: const [],
      number: _number,
      showNumber: show,
      stateRev: _number,
      mentionHistory: _number,
      mentionMarks: _number,
      alerts: AlertsDto(rings: BigInt.zero, chats: const []),
      files: [...files],
      reading: [...reading],
      channels: ChannelsViewDto(
        online: true,
        relayRefusals: 0,
        localEndpoint: 'local',
        networkIdHex: '07' * 32,
        defaultChatIdHex: quietChat,
        personalChatIdHex: '08' * 32,
        waitingForMarks: false,
        canManageChannels: true,
        canRenameChannels: true,
        channels: [
          for (final MapEntry(key: id, value: name) in {
            quietChat: 'General',
            ...channels,
          }.entries)
            ChannelViewDto(
              idHex: id,
              name: name,
              kind: direct.contains(id) ? 'dm' : 'channel',
              personHex: privatePartners[id],
              archived: archived.contains(id),
              unreadCount: 0,
              status: _ready,
              alert: AlertLevelDto.mentions,
              dimmed: false,
              needsNewer: false,
              empty: false,
              unconfirmed: BigInt.zero,
            ),
        ],
        pendingReaders: const [],
        waiting: const [],
        damagedChats: 0,
        networkNames: [
          NetworkNameDto(
            deviceHex: 'local',
            keepsFiles: false,
            code: 'local',
            confirmed: true,
            memberActive: true,
            founder: true,
            manages: true,
            admin: false,
            canRemove: false,
            canSetAdmin: false,
            memberIdHex: '03' * 32,
            active: true,
          ),
          ...people,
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
              if (w.feature == FeatureDto.chat)
                for (final row in rows)
                  if (w.item == null || w.item == row.id) row,
            ],
            older: 1,
            hasOlder: false,
            hasNewer: false,
            arrival: 7,
          ),
      ],
      folders: folders,
      folderViews: folderViews,
    );
  }

  @override
  Future<List<DraftDto>> crateApiDoLoadNoteDrafts({
    required BigInt sessionId,
  }) async => const [];

  @override
  Future<void> crateApiDoSaveNoteDrafts({
    required BigInt sessionId,
    required String chatIdHex,
    required List<DraftDto> drafts,
  }) async {
    if (ended) throw 'The writer has ended.';
  }

  @override
  Future<AnswerDto> crateApiDoNewNote({
    required BigInt sessionId,
    required String chatIdHex,
    required String opId,
    required String text,
  }) => fault.future;

  @override
  Future<void> crateApiFoldersDoStartFolders({
    required BigInt sessionId,
    required String downloads,
  }) async {
    if (failingStarts == 0) return;
    failingStarts--;
    throw 'The disk is broken.';
  }

  /// Whatever file it is, it is gone.
  @override
  Future<bool> crateApiFilesDoWantFile({
    required BigInt sessionId,
    required FileKeyDto key,
    SaveToDto? to,
  }) async => false;

  @override
  Future<void> crateApiFoldersDoLookAgain({
    required BigInt sessionId,
    required String share,
  }) async => lookedAgain.add(share);

  @override
  Future<void> crateApiFoldersDoShowFolderViews({
    required BigInt sessionId,
    required List<FolderViewAskDto> views,
  }) async => throw 'A question that is none.';

  @override
  Future<List<DraftDto>> crateApiDoLoadDrafts({
    required BigInt sessionId,
  }) async => drafts;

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
    required String outsideCode,
    String? replyToUiIdHex,
    required List<LookedFileDto> files,
  }) {
    posted.complete();
    done.add(text);
    return answer ?? fault.future;
  }
}
