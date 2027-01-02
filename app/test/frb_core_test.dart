import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:flutter/foundation.dart' show listEquals;
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/app_log.dart' show logPath;
import 'package:lalia/core/core.dart' show CoreFailure, DraftStore, SavedDraft;
import 'package:lalia/core/drain.dart' show cutGoodbye, drainProfile;
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/open_io.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/shared_folders.dart' show noFolders;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/hegel.dart';
import 'support/profiles.dart';
import 'support/until.dart';

String _findApiLibrary() {
  final envPath = Platform.environment['LALIA_API_LIB'];
  if (envPath != null && File(envPath).existsSync()) return envPath;
  for (final p in const [
    '../target/debug/liblalia_api.so',
    '../target/release/liblalia_api.so',
    'target/debug/liblalia_api.so',
  ]) {
    final f = File(p);
    if (f.existsSync()) return f.absolute.path;
  }
  throw StateError(
    'liblalia_api.so not found; run `cargo build -p lalia-api`.',
  );
}

/// Sends [late] while closing waits only for a draft that is being saved, and
/// saves it when the answer is there.
class _LateNo implements DraftStore {
  _LateNo(this.inner);
  final FrbCore inner;
  void Function()? settling;
  Command? late;
  var _turn = Completer<void>();
  final answers = <String?>[];

  @override
  Stream<Snapshot> get snapshots => inner.snapshots;

  @override
  void send(Command command, int seq) => inner.send(command, seq);

  @override
  Future<List<SavedDraft>> loadDrafts() => inner.loadDrafts();

  @override
  Future<void> saveDrafts(String chat, List<SavedDraft> drafts) async {
    if (late case final command?) {
      late = null;
      await traceWait(_turn.future);
      final seq = 1000 + answers.length;
      final answer = snapshots.awaitWhere((s) => s.seq == seq);
      send(command, seq);
      answers.add((await answer).error);
    }
    await inner.saveDrafts(chat, drafts);
  }

  @override
  Future<List<int>?> loadSettings() => inner.loadSettings();

  @override
  Future<void> saveSettings(List<int> settings, {required bool keepOld}) =>
      inner.saveSettings(settings, keepOld: keepOld);

  @override
  Future<bool> settled([Future<void> Function()? last]) async {
    _turn = Completer();
    settling?.call();
    settling = null;
    final all = await inner.settled(
      last == null
          ? null
          : () {
              _turn.complete();
              return last();
            },
    );
    if (!_turn.isCompleted) _turn.complete();
    return all;
  }

  @override
  Future<void> close() => inner.close();
}

ItemRowDto _row({
  required String device,
  required String event,
  required String author,
  required String text,
  required int posted,
  required int place,
  bool mine = false,
  String? clientId,
  String? replyTo,
}) => ItemRowDto(
  id: _rustUiId(device, event),
  status: RowStatusDto.shown,
  place: place,
  at: _rustUiId(device, event),
  changed: 1,
  unread: 1,
  author: author,
  authorDeviceHex: device,
  mine: mine,
  clientId: clientId,
  body: BodyDto(
    chat: ChatBodyDto(
      canErase: false,
      channels: const [],
      text: text,
      postedMs: posted,
      edited: false,
      newer: false,
      textNewer: false,
      namesMe: false,
      answersMe: false,
      files: const [],
      replyTo: replyTo,
      reactions: const [],
    ),
  ),
);

ItemRowDto _changed(
  ItemRowDto old, {
  String? text,
  bool deleted = false,
  bool edited = false,
  List<ReactionViewDto>? reactions,
}) => ItemRowDto(
  id: old.id,
  status: deleted ? RowStatusDto.deleted : old.status,
  place: old.place,
  at: old.at,
  changed: old.changed + 1,
  unread: old.unread,
  author: old.author,
  authorDeviceHex: old.authorDeviceHex,
  mine: old.mine,
  delivered: old.delivered,
  clientId: old.clientId,
  body: BodyDto(
    chat: ChatBodyDto(
      canErase: false,
      channels: const [],
      text: text ?? old.body.chat!.text,
      postedMs: old.body.chat!.postedMs,
      edited: edited || old.body.chat!.edited,
      newer: old.body.chat!.newer,
      textNewer: old.body.chat!.textNewer,
      namesMe: !deleted && old.body.chat!.namesMe,
      answersMe: !deleted && old.body.chat!.answersMe,
      files: old.body.chat!.files,
      replyTo: old.body.chat!.replyTo,
      reactions: reactions ?? old.body.chat!.reactions,
    ),
  ),
);

StatusDto _status(String? error) => StatusDto(
  state: error == null ? StateDto.ready : StateDto.failed,
  done: BigInt.zero,
  total: BigInt.zero,
  text: error,
);

final _preparing = StatusDto(
  state: StateDto.preparing,
  done: BigInt.one,
  total: BigInt.two,
);

final _stalled = StatusDto(
  state: StateDto.stalled,
  done: BigInt.one,
  total: BigInt.two,
  text: 'disk busy',
);

WindowDto _window(
  String chat,
  int limit,
  List<ItemRowDto> rows, {
  bool hasOlder = false,
  String? error,
  String? item,
  String? at,
  StatusDto? status,
}) => WindowDto(
  chatIdHex: chat,
  feature: FeatureDto.chat,
  item: item,
  at: at,
  limit: limit,
  status: status ?? _status(error),
  rows: rows,
  older: rows.length,
  hasOlder: hasOlder,
  hasNewer: false,
  arrival: 7,
);

String _rustUiId(String deviceHex, String eventIdHex) => deviceHex + eventIdHex;

ChannelsViewDto _channelsDto(
  String defHex,
  int rev, {
  bool online = true,
  int relayRefusals = 0,
}) => ChannelsViewDto(
  online: online,
  relayRefusals: relayRefusals,
  localEndpoint: 'ep-local',
  networkIdHex: '07' * 32,
  defaultChatIdHex: defHex,
  personalChatIdHex: '09' * 32,
  waitingForMarks: false,
  canManageChannels: true,
  canRenameChannels: true,
  channels: [
    ChannelViewDto(
      idHex: defHex,
      name: 'General',
      kind: 'channel',
      archived: false,
      unreadCount: 0,
      status: _status(null),
      dimmed: false,
      needsNewer: false,
      empty: false,
      unconfirmed: BigInt.zero,
    ),
  ],
  pendingReaders: const [],
  waiting: const [],
  damagedChats: 0,
  networkNames: const [],
  routes: const [],
);

/// A chosen picture and what the core must say of it.
class _Waits {
  _Waits(
    this.path, {
    required int secret,
    required int filler,
    required this.folder,
  }) : clean = _png(filler, 0),
       original = _png(filler, secret) {
    known = clean.length != original.length;
  }

  final String path;
  final bool folder;
  final Uint8List clean, original;
  int? number;
  late bool known;
  var kept = false;

  /// Why the original cannot be read now.
  String? fault;

  String get said =>
      '$number ${path.split('/').last} '
      '${kept ? original.length : clean.length} '
      '${clean.length == original.length
          ? null
          : kept
          ? 'kept'
          : 'removed'} $known';

  @override
  String toString() =>
      '$path ${folder ? 'folder' : '${original.length}/${clean.length}'}';
}

/// One grey pixel, [filler] bytes that every reader skips, and a comment of
/// [secret] bytes that must not go out.
Uint8List _png(int filler, int secret) {
  Uint8List number(int n) =>
      (ByteData(4)..setUint32(0, n)).buffer.asUint8List();
  List<int> chunk(String type, List<int> data) {
    final body = [...type.codeUnits, ...data];
    var crc = 0xffffffff;
    for (final byte in body) {
      crc ^= byte;
      for (var i = 0; i < 8; i++) {
        crc = crc.isOdd ? (crc >> 1) ^ 0xedb88320 : crc >> 1;
      }
    }
    return [...number(data.length), ...body, ...number(crc ^ 0xffffffff)];
  }

  return Uint8List.fromList([
    ...[137, 80, 78, 71, 13, 10, 26, 10],
    ...chunk('IHDR', [...number(1), ...number(1), 8, 0, 0, 0, 0]),
    if (secret > 0)
      ...chunk('tEXt', [...'Comment'.codeUnits, 0, ...List.filled(secret, 65)]),
    ...chunk('IDAT', [
      ...ZLibEncoder().convert([0, 128]),
      ...List.filled(filler, 0),
    ]),
    ...chunk('IEND', const []),
  ]);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(() async {
    await ensureFrbInitialized(
      externalLibrary: ExternalLibrary.open(_findApiLibrary()),
    );
  });

  test('a superseded frame may carry the only change of writer names', () {
    final chat = '01' * 32;
    var state = FrbAdapterState.initial(
      defaultChatIdHex: chat,
      localEndpoint: 'ep-local',
      networkIdHex: '07' * 32,
    );
    SessionFrameReceived? last;
    var number = 0;
    Snapshot? read(int show, [List<WriterNameDto>? names]) {
      final event = SessionFrameReceived(
        SessionFrameDto(
          extensionRuns: const [],
          number: BigInt.from(++number),
          showNumber: BigInt.from(show),
          stateRev: BigInt.one,
          mentionHistory: BigInt.one,
          mentionMarks: BigInt.one,
          channels: _channelsDto(chat, 1),
          alerts: AlertsDto(rings: BigInt.zero, chats: const []),
          writerNames: names,
          reading: const [],
          files: const [],
          windows: const [],
          folders: noFolders,
          folderViews: const [],
        ),
        last,
      );
      last = event;
      final (next, snap) = stepFrbAdapter(state, event);
      state = next;
      return snap;
    }

    state = stepFrbAdapter(state, ShowRequested(BigInt.two)).$1;
    expect(
      read(1, const [
        WriterNameDto(writer: '4', name: 'Ada'),
        WriterNameDto(writer: '9'),
      ]),
      isNull,
    );
    expect(read(2)!.writerNames, {'4': 'Ada', '9': null});
    expect(read(2, const [])!.writerNames, isEmpty);
    expect(read(2)!.writerNames, isEmpty);
  });

  test('a message changes its own chat and no other', () {
    final here = '01' * 32, there = '02' * 32;
    var state = FrbAdapterState.initial(
      defaultChatIdHex: here,
      localEndpoint: 'ep-local',
      networkIdHex: '07' * 32,
    );
    SessionFrameReceived? last;
    var number = 0;
    final shown = <String>[];
    WindowDto rows(String chat, [String? added]) {
      if (added != null) shown.add(added);
      final whole = _window(chat, 50, [
        for (final (i, text) in (chat == here ? shown : const []).indexed)
          _row(
            device: 'aa' * 32,
            event: '$i'.padLeft(32, '0'),
            author: 'alice',
            text: text as String,
            posted: i,
            place: i,
          ),
      ]);
      // The core leaves out what the frame before had.
      return WindowDto(
        chatIdHex: chat,
        feature: whole.feature,
        limit: whole.limit,
        status: whole.status,
        rows: added == null && number > 0 ? null : whole.rows,
        older: whole.older,
        hasOlder: false,
        hasNewer: false,
        arrival: whole.arrival,
      );
    }

    Snapshot read(List<WindowDto> windows) {
      final event = SessionFrameReceived(
        SessionFrameDto(
          extensionRuns: const [],
          number: BigInt.from(++number),
          showNumber: BigInt.zero,
          stateRev: BigInt.from(number),
          mentionHistory: BigInt.from(number),
          mentionMarks: BigInt.from(number),
          channels: _channelsDto(here, number),
          alerts: AlertsDto(rings: BigInt.from(number), chats: const []),
          reading: const [],
          // New objects each time, as they come from Rust.
          files: [
            FileDto(
              key: FileKeyDto(
                chatIdHex: there,
                feature: FeatureDto.chat,
                item: 'aa' * 48,
                part_: 0,
              ),
              file: FileRefDto(
                name: 'notes.txt',
                hashHex: '05' * 32,
                size: BigInt.from(5),
              ),
              state: FileStateDto.saved,
              savedPath: '/notes.txt',
              done: BigInt.from(5),
              originalKnown: false,
            ),
          ],
          windows: windows,
          folders: noFolders,
          folderViews: const [],
        ),
        last,
      );
      last = event;
      final (next, snap) = stepFrbAdapter(state, event);
      state = next;
      return snap!;
    }

    final before = read([rows(here, 'first'), rows(there)]);
    final after = read([rows(here, 'second'), rows(there)]);
    final same = read([rows(here), rows(there)]);
    expect(after.changedChats(before), {'#general'});
    expect([for (final row in same.rows) row.text], ['first', 'second']);
    expect(same.changedChats(after), isEmpty);
    expect(same.changedChats(before), {'#general'});
    // What was drawn for the first still finds its file.
    expect(same.fileUses!.indexOf(before.fileUses!.single), 0);
  });

  property(
    'stepFrbAdapter preserves monotonic rev, whole-session replacement, stale showNumber drops, cached rows on failure, and closed silence',
    (TestCase tc) {
      const defHex =
          '0101010101010101010101010101010101010101010101010101010101010101';
      final devHex = 'aa' * 32;
      var state = FrbAdapterState.initial(
        defaultChatIdHex: defHex,
        localEndpoint: 'ep-local',
        networkIdHex: '07' * 32,
      );
      expect(state.toBackendChatId('#general'), equals(defHex));
      expect(state.toUiChatId(defHex), equals('#general'));
      expect(state.lastSnapshot.online, isFalse);

      final steps = tc.draw(integers(min: 1, max: 20));
      var lastRev = 0;
      var closed = false;
      var currentShow = BigInt.zero;
      var expectedRowCount = 0;

      for (var i = 0; i < steps; i++) {
        final kind = tc.draw(integers(min: 0, max: 5));
        final FrbAdapterEvent ev = switch (kind) {
          0 => ShowRequested(currentShow + BigInt.one),
          1 => () {
            final rowCount = tc.draw(integers(min: 0, max: 5));
            final rows = <ItemRowDto>[
              for (var r = 0; r < rowCount; r++)
                () {
                  final evHex = (100 + r).toRadixString(16).padLeft(32, '0');
                  return _row(
                    device: devHex,
                    event: evHex,
                    author: 'alice',
                    text: 'live-$i-$r',
                    posted: 2000 + r,
                    place: 2000 + r,
                  );
                }(),
            ];
            return SessionFrameReceived(
              SessionFrameDto(
                extensionRuns: const [],
                number: BigInt.one,
                folders: noFolders,
                folderViews: const [],
                files: const [],
                reading: const [],
                showNumber: currentShow,
                stateRev: BigInt.from(i + 1),
                mentionHistory: BigInt.from(i + 1),
                mentionMarks: BigInt.from(i + 1),
                channels: _channelsDto(
                  defHex,
                  i + 1,
                  online: tc.draw(booleans()),
                  relayRefusals: tc.draw(integers(min: 0, max: 3)),
                ),
                windows: [
                  _window(
                    defHex,
                    20,
                    rows,
                    hasOlder: tc.draw(booleans()),
                    status: tc.draw(booleans()) ? _preparing : null,
                  ),
                  // Another window of the same chat replaces nothing.
                  for (final row in rows.take(1))
                    _window(defHex, 1, [row], item: row.id),
                ],
                alerts: AlertsDto(rings: BigInt.zero, chats: const []),
              ),
            );
          }(),
          2 => () {
            final staleShow = currentShow > BigInt.zero
                ? currentShow - BigInt.one
                : BigInt.zero;
            final evHex = '99' * 16;
            return SessionFrameReceived(
              SessionFrameDto(
                extensionRuns: const [],
                number: BigInt.one,
                folders: noFolders,
                folderViews: const [],
                files: const [],
                reading: const [],
                showNumber: staleShow,
                stateRev: BigInt.from(i + 1),
                mentionHistory: BigInt.from(i + 1),
                mentionMarks: BigInt.from(i + 1),
                channels: _channelsDto(defHex, i + 1),
                windows: [
                  _window(defHex, 1, [
                    _row(
                      device: devHex,
                      event: evHex,
                      author: 'bob',
                      text: 'stale-$i',
                      posted: 500,
                      place: 500,
                    ),
                  ], hasOlder: true),
                ],
                alerts: AlertsDto(rings: BigInt.zero, chats: const []),
              ),
            );
          }(),
          3 => CommandAnswered(i + 1),
          4 => CommandFailed(i + 1, 'denied-$i'),
          _ => const AdapterClosed(),
        };

        final (next, snap) = stepFrbAdapter(state, ev);
        state = next;
        if (closed) {
          expect(snap, isNull);
          expect(state.phase, equals(FrbAdapterPhase.closed));
          continue;
        }
        if (ev is AdapterClosed) {
          closed = true;
          expect(snap, isNull);
          expect(state.phase, equals(FrbAdapterPhase.closed));
          continue;
        }
        if (ev is ShowRequested) {
          expect(snap, isNull);
          if (ev.showNumber > currentShow) {
            currentShow = ev.showNumber;
          }
          expect(state.showNumber, equals(currentShow));
          continue;
        }
        if (ev is SessionFrameReceived && ev.frame.showNumber < currentShow) {
          expect(snap, isNull);
          expect(state.rev, equals(lastRev));
          expect(state.lastSnapshot.rows.length, equals(expectedRowCount));
          continue;
        }
        expect(snap, isNotNull);
        expect(snap!.rev, greaterThan(lastRev));
        lastRev = snap.rev;
        if (ev is SessionFrameReceived) {
          currentShow = ev.frame.showNumber;
          expectedRowCount = ev.frame.windows.first.rows!.length;
          expect(snap.online, equals(ev.frame.channels.online));
          expect(snap.relayRefusals, equals(ev.frame.channels.relayRefusals));
          expect(snap.rows.length, equals(expectedRowCount));
          expect(snap.seq, isNull);
          // The newest rows can be read before the whole chat is prepared,
          // and an empty chat then says why it is empty.
          final waits =
              ev.frame.windows.first.status.state == StateDto.preparing &&
              expectedRowCount == 0;
          expect(
            state.chatWindow(defHex)!.error,
            waits ? 'Preparing chat (1 of 2)' : isNull,
          );
        } else if (ev is CommandAnswered) {
          expect(snap.seq, equals(ev.seq));
          expect(snap.error, isNull);
          expect(snap.rows.length, equals(expectedRowCount));
        } else if (ev is CommandFailed) {
          expect(snap.seq, equals(ev.seq));
          expect(snap.error, equals(ev.error));
          expect(snap.rows.length, equals(expectedRowCount));
        }
      }
    },
  );

  test('rows far back stay while the core prepares their place', () {
    final chat = 'ab' * 32, device = 'cd' * 32;
    var state = FrbAdapterState.initial(
      defaultChatIdHex: chat,
      localEndpoint: device,
      networkIdHex: '07' * 32,
    );
    final row = _row(
      device: device,
      event: '01' * 16,
      author: 'bob',
      text: 'old',
      posted: 1,
      place: 1,
    );
    var number = 0;
    List<String> show(WindowDto window) {
      number++;
      final (next, snap) = stepFrbAdapter(
        state,
        SessionFrameReceived(
          SessionFrameDto(
            extensionRuns: const [],
            number: BigInt.from(number),
            showNumber: BigInt.zero,
            stateRev: BigInt.from(number),
            mentionHistory: BigInt.from(number),
            mentionMarks: BigInt.from(number),
            channels: _channelsDto(chat, number),
            windows: [window],
            files: const [],
            reading: const [],
            alerts: AlertsDto(rings: BigInt.zero, chats: const []),
            folders: noFolders,
            folderViews: const [],
          ),
        ),
      );
      state = next;
      return [for (final row in snap!.rows) row.text];
    }

    expect(show(_window(chat, 20, [row], at: 'x')), ['old']);
    expect(show(_window(chat, 20, [], at: 'x', status: _preparing)), ['old']);
    expect(show(_window(chat, 20, [], at: 'x', status: _stalled)), ['old']);
    expect(state.chatWindow(chat)!.error, isNull);
    // The newest rows that are ready take their place.
    expect(show(_window(chat, 20, [], status: _preparing)), isEmpty);
  });

  final pdTotalCoverage = <String, int>{
    'cases': 0,
    'post': 0,
    'edit': 0,
    'withdraw': 0,
    'react': 0,
    'resize_or_toggle': 0,
    'stale_show': 0,
    'window_error': 0,
    'bad_chat': 0,
    'same_ev_2dev': 0,
  };

  property(
    'P-D (V1 + V2 + V3 + V9 + W2): Random multi-chat posts, replies, edits, withdrawals, reactions, shared eventIds across devices, show() resizes/hides, bad chat IDs, window errors, and stale frames always equal one unpaged query',
    (TestCase tc) {
      // Hostile small ID pools (props-gap.md Rule 4):
      // 2 valid chats + 1 bad chat ID, 2 devices, 4 raw event IDs -> same eventIdHex on 2 devices produces distinct uiIdHex!
      const chatA =
          '0202020202020202020202020202020202020202020202020202020202020202';
      const chatB =
          '0303030303030303030303030303030303030303030303030303030303030303';
      const badChat = '#old-channel';
      final chats = [chatA, chatB];
      final devs = ['aa' * 32, 'bb' * 32];
      final evPool = [
        '00000000000000000000000000000001',
        '00000000000000000000000000000002',
        '00000000000000000000000000000003',
        '00000000000000000000000000000004',
      ];
      pdTotalCoverage['cases'] = pdTotalCoverage['cases']! + 1;

      var state = FrbAdapterState.initial(
        defaultChatIdHex: chatA,
        localEndpoint: 'ep-local',
        networkIdHex: '07' * 32,
      );

      final modelRows = <String, List<ItemRowDto>>{chatA: [], chatB: []};
      final visibleLimits = <String, int>{chatA: 2};
      final chatErrors = <String, String?>{
        chatA: null,
        chatB: null,
        badChat: 'invalid chat_id: $badChat',
      };
      // A window that cannot be read keeps what it showed.
      final shown = <String, List<ItemRowDto>>{};
      final staleFrames = <SessionFrameDto>[];
      var showNum = BigInt.from(1);
      var stateRev = BigInt.from(1);

      SessionFrameDto buildFrame(BigInt sNum, BigInt sRev) {
        final wins = <WindowDto>[];
        for (final entry in visibleLimits.entries) {
          final c = entry.key;
          final lim = entry.value;
          final err = chatErrors[c];
          if (err != null) {
            wins.add(_window(c, lim, const [], error: err));
          } else {
            final list = modelRows[c]!;
            final start = list.length > lim ? list.length - lim : 0;
            final slice = list.sublist(start);
            final hasOlder = start > 0;
            wins.add(_window(c, lim, slice, hasOlder: hasOlder));
          }
        }
        return SessionFrameDto(
          extensionRuns: const [],
          number: BigInt.one,
          folders: noFolders,
          folderViews: const [],
          showNumber: sNum,
          stateRev: sRev,
          mentionHistory: sRev,
          mentionMarks: sRev,
          channels: _channelsDto(chatA, sRev.toInt()),
          windows: wins,
          files: const [],
          reading: const [],
          alerts: AlertsDto(rings: BigInt.zero, chats: const []),
        );
      }

      (state, _) = stepFrbAdapter(state, ShowRequested(showNum));
      (state, _) = stepFrbAdapter(
        state,
        SessionFrameReceived(buildFrame(showNum, stateRev)),
      );

      var nextArrival = 1;
      final steps = tc.draw(integers(min: 8, max: 30));
      for (var i = 0; i < steps; i++) {
        final c = chats[tc.draw(integers(min: 0, max: 1))];
        final list = modelRows[c]!;
        final action = tc.draw(integers(min: 0, max: 7));
        switch (action) {
          case 0: // Post (optionally replying & reusing eventIdHex across devices; postedMs != place for V9)
            pdTotalCoverage['post'] = pdTotalCoverage['post']! + 1;
            final dev = devs[tc.draw(integers(min: 0, max: 1))];
            final evHex =
                evPool[tc.draw(integers(min: 0, max: evPool.length - 1))];
            if (list.any((r) => r.id == _rustUiId(dev, evHex))) {
              break;
            }
            if (list.any(
              (r) => r.authorDeviceHex != dev && r.id.endsWith(evHex),
            )) {
              pdTotalCoverage['same_ev_2dev'] =
                  pdTotalCoverage['same_ev_2dev']! + 1;
            }
            ItemRowDto? parent;
            if (list.isNotEmpty && tc.draw(booleans())) {
              parent = list[tc.draw(integers(min: 0, max: list.length - 1))];
            }
            final clientId = tc.draw(booleans()) ? 'c-$nextArrival' : null;
            list.add(
              _row(
                device: dev,
                event: evHex,
                author: dev == devs[0] ? 'alice' : 'bob',
                text: 'post-$nextArrival',
                posted: 1000 + nextArrival * 10 + 777,
                place: 1000 + nextArrival * 10,
                mine: dev == devs[0],
                clientId: clientId,
                replyTo: parent?.id,
              ),
            );
            nextArrival++;
            stateRev += BigInt.one;
            (state, _) = stepFrbAdapter(
              state,
              SessionFrameReceived(buildFrame(showNum, stateRev)),
            );
          case 1: // Edit existing row
            if (list.isNotEmpty) {
              pdTotalCoverage['edit'] = pdTotalCoverage['edit']! + 1;
              final idx = tc.draw(integers(min: 0, max: list.length - 1));
              final old = list[idx];
              if (old.status != RowStatusDto.deleted) {
                list[idx] = _changed(old, text: 'edited-$i', edited: true);
              }
              stateRev += BigInt.one;
              (state, _) = stepFrbAdapter(
                state,
                SessionFrameReceived(buildFrame(showNum, stateRev)),
              );
            }
          case 2: // Withdraw existing row
            if (list.isNotEmpty) {
              pdTotalCoverage['withdraw'] = pdTotalCoverage['withdraw']! + 1;
              final idx = tc.draw(integers(min: 0, max: list.length - 1));
              final old = list[idx];
              list[idx] = _changed(
                old,
                text: '',
                deleted: true,
                reactions: const [],
              );
              stateRev += BigInt.one;
              (state, _) = stepFrbAdapter(
                state,
                SessionFrameReceived(buildFrame(showNum, stateRev)),
              );
            }
          case 3: // React on existing row
            if (list.isNotEmpty) {
              pdTotalCoverage['react'] = pdTotalCoverage['react']! + 1;
              final idx = tc.draw(integers(min: 0, max: list.length - 1));
              final old = list[idx];
              if (old.status != RowStatusDto.deleted) {
                list[idx] = _changed(
                  old,
                  reactions: [
                    ReactionViewDto(
                      emoji: '🔥',
                      authors: const ['bob'],
                      memberEndpoints: [devs[1]],
                    ),
                  ],
                );
              }
              stateRev += BigInt.one;
              (state, _) = stepFrbAdapter(
                state,
                SessionFrameReceived(buildFrame(showNum, stateRev)),
              );
            }
          case 4: // V1 show(): resize, open chatB, or hide chatB (with optional stale redelivery!)
            pdTotalCoverage['resize_or_toggle'] =
                pdTotalCoverage['resize_or_toggle']! + 1;
            staleFrames.add(buildFrame(showNum, stateRev));
            showNum += BigInt.one;
            if (c == chatB &&
                visibleLimits.containsKey(chatB) &&
                tc.draw(booleans())) {
              visibleLimits.remove(chatB);
            } else {
              visibleLimits[c] = tc.draw(integers(min: 1, max: 8));
            }
            (state, _) = stepFrbAdapter(state, ShowRequested(showNum));
            if (staleFrames.isNotEmpty && tc.draw(booleans())) {
              pdTotalCoverage['stale_show'] =
                  pdTotalCoverage['stale_show']! + 1;
              final stale =
                  staleFrames[tc.draw(
                    integers(min: 0, max: staleFrames.length - 1),
                  )];
              final prevRev = state.rev;
              final (afterStale, staleSnap) = stepFrbAdapter(
                state,
                SessionFrameReceived(stale),
              );
              expect(staleSnap, isNull);
              expect(afterStale.rev, equals(prevRev));
              state = afterStale;
            }
            (state, _) = stepFrbAdapter(
              state,
              SessionFrameReceived(buildFrame(showNum, stateRev)),
            );
          case 5: // Redeliver stale frame after settled -> MUST drop!
            if (staleFrames.isNotEmpty) {
              pdTotalCoverage['stale_show'] =
                  pdTotalCoverage['stale_show']! + 1;
              final stale =
                  staleFrames[tc.draw(
                    integers(min: 0, max: staleFrames.length - 1),
                  )];
              final prevRev = state.rev;
              final prevRows = state.lastSnapshot.rows;
              final (afterStale, staleSnap) = stepFrbAdapter(
                state,
                SessionFrameReceived(stale),
              );
              expect(staleSnap, isNull);
              expect(afterStale.rev, equals(prevRev));
              expect(afterStale.lastSnapshot.rows, equals(prevRows));
              state = afterStale;
            }
          case 6: // V1(d): Toggle visible read error on chat
            pdTotalCoverage['window_error'] =
                pdTotalCoverage['window_error']! + 1;
            chatErrors[c] = chatErrors[c] == null ? 'sqlite io err $i' : null;
            stateRev += BigInt.one;
            (state, _) = stepFrbAdapter(
              state,
              SessionFrameReceived(buildFrame(showNum, stateRev)),
            );
          case 7: // W2: Toggle bad chat ID in/out of show() alongside valid chats
            pdTotalCoverage['bad_chat'] = pdTotalCoverage['bad_chat']! + 1;
            staleFrames.add(buildFrame(showNum, stateRev));
            showNum += BigInt.one;
            if (visibleLimits.containsKey(badChat)) {
              visibleLimits.remove(badChat);
            } else {
              visibleLimits[badChat] = 20;
            }
            (state, _) = stepFrbAdapter(state, ShowRequested(showNum));
            (state, _) = stepFrbAdapter(
              state,
              SessionFrameReceived(buildFrame(showNum, stateRev)),
            );
        }

        // Rule 5: Compare FULL CONTENT of EVERY visible chat & verify hidden chats are gone!
        final expectedFrame = buildFrame(showNum, stateRev);
        expect(
          state.windows.keys.map((a) => a.chatIdHex).toSet(),
          equals(visibleLimits.keys.toSet()),
        );
        expect(state.lastStateRev, equals(stateRev));
        expect(state.lastDeliveredShowNumber, equals(showNum));

        shown.removeWhere((chat, _) => !visibleLimits.containsKey(chat));
        for (final expWin in expectedFrame.windows) {
          final expRows = expWin.status.text == null
              ? shown[expWin.chatIdHex] = expWin.rows!
              : shown[expWin.chatIdHex] ?? const <ItemRowDto>[];
          final actualWin = state.chatWindow(expWin.chatIdHex)!;
          expect(actualWin.error, equals(expWin.status.text));
          expect(actualWin.window.hasOlder, equals(expWin.hasOlder));
          expect(actualWin.window.limit, equals(expWin.limit));

          final uiChat = state.toUiChatId(expWin.chatIdHex);
          final actualRows = [
            for (final r in state.lastSnapshot.rows)
              if (r.chat == uiChat) r,
          ];
          // Every visible Row.eventId satisfies frozen UI `isMessageId` and is unique!
          final seenUiIds = <String>{};
          for (final r in actualRows) {
            expect(isMessageId(r.eventId!), isTrue);
            expect(seenUiIds.add(r.eventId!), isTrue);
          }
          expect(
            [
              for (final r in actualRows)
                (
                  r.id,
                  r.eventId,
                  r.replyEvent,
                  r.text,
                  r.ts,
                  r.reactions.keys.join(','),
                ),
            ],
            equals([
              for (final r in expRows)
                (
                  (r.clientId != null && r.clientId!.isNotEmpty)
                      ? r.clientId!
                      : r.id,
                  r.id,
                  r.body.chat!.replyTo,
                  r.body.chat!.text,
                  r.body.chat!.postedMs.toInt(),
                  [for (final rx in r.body.chat!.reactions) rx.emoji].join(','),
                ),
            ]),
          );
        }
      }
    },
  );

  tearDownAll(() {
    // ignore: avoid_print
    print('P-D total step coverage across suite: $pdTotalCoverage');
  });

  property(
    'Any op outside supportedFrbOps fails loudly with unchanged chats and rows',
    (TestCase tc) {
      const defHex =
          '0101010101010101010101010101010101010101010101010101010101010101';
      final devHex = 'aa' * 32;
      final evHex = '11' * 16;
      final candidateOps = [
        'edit',
        'create_note',
        'create_channel',
        'calendar',
        'watch_host',
        'folder',
        'file',
        'history_search',
        'set_dm_block',
        tc.draw(text(minSize: 1, maxSize: 24)),
      ];
      final op =
          candidateOps[tc.draw(integers(min: 0, max: candidateOps.length - 1))];
      tc.assume(!isSupportedFrbOp(op));

      var state = FrbAdapterState.initial(
        defaultChatIdHex: defHex,
        localEndpoint: 'ep-local',
        networkIdHex: '07' * 32,
      );
      final (afterFrame, _) = stepFrbAdapter(
        state,
        SessionFrameReceived(
          SessionFrameDto(
            extensionRuns: const [],
            number: BigInt.one,
            folders: noFolders,
            folderViews: const [],
            files: const [],
            reading: const [],
            showNumber: BigInt.one,
            stateRev: BigInt.one,
            mentionHistory: BigInt.one,
            mentionMarks: BigInt.one,
            channels: _channelsDto(defHex, 1),
            windows: [
              _window(defHex, 50, [
                _row(
                  device: devHex,
                  event: evHex,
                  author: 'alice',
                  text: 'preserved',
                  posted: 1000,
                  place: 1000,
                ),
              ]),
            ],
            alerts: AlertsDto(rings: BigInt.zero, chats: const []),
          ),
        ),
      );
      state = afterFrame;
      final beforeChats = state.lastSnapshot.chats;
      final beforeRows = state.lastSnapshot.rows;

      final (afterErr, snap) = stepFrbAdapter(
        state,
        UnsupportedCommand(42, op),
      );
      expect(snap, isNotNull);
      expect(snap!.seq, equals(42));
      expect(snap.error, equals('not available yet: $op'));
      expect(afterErr.lastSnapshot.chats, equals(beforeChats));
      expect(afterErr.lastSnapshot.rows, equals(beforeRows));
    },
  );

  test(
    'Two live FrbCore peers see signed display names, post/edit/react/withdraw via ui_id, and reject unwired ops',
    () async {
      final tmp = await Directory.systemTemp.createTemp('lalia_frb_2peer_');
      final aliceDir = '${tmp.path}/alice';
      final bobDir = '${tmp.path}/bob';
      FrbCore? aliceCore;
      FrbCore? bobCore;
      try {
        aliceCore = await foundCore(aliceDir, memberName: 'alice');
        bobCore = await joinCore(aliceCore, bobDir, memberName: 'bob');

        // Unwired op fails loudly.
        final unwiredFail = aliceCore.snapshots.awaitWhere((s) => s.seq == 99);
        aliceCore.send(const Command('not_there', {}), 99);
        final failSnap = await unwiredFail;
        expect(failSnap.error, equals('not available yet: not_there'));

        // Unknown reply target fails loudly in Rust (`V3`).
        final badReplyFail = aliceCore.snapshots.awaitWhere((s) => s.seq == 98);
        aliceCore.send(
          Command.submit(
            chat: generalChannel.id,
            id: 'bad-reply-client-id',
            text: 'should fail',
            reply: 'nonexistent-parent-id',
            ts: 1700000000000,
          ),
          98,
        );
        final badReplySnap = await badReplyFail;
        expect(badReplySnap.error, contains('invalid message id'));

        // Alice posts via Core.send; Bob sees Alice's endpoint + signed display name!
        final bobSeesPost = bobCore.snapshots.awaitWhere(
          (s) =>
              s.rows.any((r) => r.text == 'hello from frozen UI seam') &&
              s.networkNames.containsKey(aliceCore!.opened.deviceIdHex) &&
              s.routes.values.any((rt) => rt.status == 'online'),
        );
        final aliceAck = aliceCore.snapshots.awaitWhere((s) => s.seq == 1);
        aliceCore.send(
          Command.submit(
            chat: generalChannel.id,
            id: 'msg-client-1',
            text: 'hello from frozen UI seam',
            ts: 1700000000000,
          ),
          1,
        );
        final aliceAckSnap = await aliceAck;
        expect(aliceAckSnap.error, isNull);
        final aliceRow = aliceAckSnap.rows.firstWhere(
          (r) => r.id == 'msg-client-1',
        );
        expect(aliceRow.outgoing, isTrue);
        expect(isMessageId(aliceRow.eventId!), isTrue);

        final bobSnap = await bobSeesPost;
        expect(bobSnap.online, isTrue);
        expect(
          bobSnap.routes.values.any((rt) => rt.status == 'online'),
          isTrue,
        );
        final row = bobSnap.rows.firstWhere(
          (r) => r.text == 'hello from frozen UI seam',
        );
        expect(row.chat, equals('#general'));
        expect(row.author, equals(aliceCore.opened.deviceIdHex));
        expect(row.eventId, equals(aliceRow.eventId));
        // Other people's messages show no delivery state.
        expect(row.peer, isFalse);
        final bobUi = step(
          UiState(clientId: 'bob'),
          CoreSnapshot(bobSnap),
        ).state;
        expect(bobUi.memberName(row.author), contains('alice'));
        expect(bobUi.memberName(row.author), isNot(equals('Unknown')));

        // Alice edits her post via `aliceRow.eventId!` (`V3`); Bob sees edit!
        final bobSeesEdit = bobCore.snapshots.awaitWhere(
          (s) => s.rows.any(
            (r) => r.eventId == row.eventId && r.text == 'edited cleanly',
          ),
        );
        final editAck = aliceCore.snapshots.awaitWhere((s) => s.seq == 2);
        aliceCore.send(
          Command('edit_post', {
            'chat': generalChannel.id,
            'msg': aliceRow.eventId!,
            'text': 'edited cleanly',
            'opid': 'edit-op-1',
            'ts': 1700000001000,
          }),
          2,
        );
        expect((await editAck).error, isNull);
        await bobSeesEdit;

        // Bob reacts 🔥 via `bobUi.messageId(row)!` (item key); Alice sees reaction!
        final aliceSeesReaction = aliceCore.snapshots.awaitWhere(
          (s) => s.rows.any(
            (r) =>
                r.eventId == row.eventId &&
                (r.reactions['🔥']?.members.contains(
                      bobCore!.opened.deviceIdHex,
                    ) ??
                    false),
          ),
        );
        final bobReactAck = bobCore.snapshots.awaitWhere((s) => s.seq == 3);
        bobCore.send(
          Command.react(
            chat: generalChannel.id,
            msg: bobUi.messageId(row)!,
            emoji: '🔥',
            want: true,
            opid: 'react-op-1',
          ),
          3,
        );
        expect((await bobReactAck).error, isNull);
        final aliceReactSnap = await aliceSeesReaction;
        final aliceUi = step(
          UiState(clientId: 'alice'),
          CoreSnapshot(aliceReactSnap),
        ).state;
        expect(aliceUi.memberName(bobCore.opened.deviceIdHex), contains('bob'));

        // Alice withdraws her post via `aliceRow.eventId!`; Bob sees it cleared!
        final bobSeesWithdraw = bobCore.snapshots.awaitWhere(
          (s) => s.rows.any((r) => r.eventId == row.eventId && r.text.isEmpty),
        );
        final withdrawAck = aliceCore.snapshots.awaitWhere((s) => s.seq == 4);
        aliceCore.send(
          Command('withdraw_post', {
            'chat': generalChannel.id,
            'msg': aliceRow.eventId!,
            'opid': 'withdraw-op-1',
            'ts': 1700000002000,
          }),
          4,
        );
        expect((await withdrawAck).error, isNull);
        await bobSeesWithdraw;

        // Live 1:1 DM creation, dedup, join, and message exchange over iroh!
        final dm1 = await doCreateDm(
          sessionId: aliceCore.opened.sessionId,
          memberIdsHex: [bobCore.opened.memberIdHex],
        );
        expect(dm1.reused, isFalse);
        final dm1Dup = await doCreateDm(
          sessionId: aliceCore.opened.sessionId,
          memberIdsHex: [bobCore.opened.memberIdHex],
        );
        expect(dm1Dup.reused, isTrue);
        expect(dm1Dup.dmIdHex, equals(dm1.dmIdHex));

        await listed(bobCore, dm1.dmIdHex);
        final bobSubAck = bobCore.snapshots.awaitWhere((s) => s.seq == 5);
        bobCore.send(Command('snapshot', {'chat': dm1.dmIdHex}), 5);
        expect((await bobSubAck).error, isNull);

        final bobSeesDm = bobCore.snapshots.awaitWhere(
          (s) => s.rows.any(
            (r) => r.chat == dm1.dmIdHex && r.text == 'private dm hello',
          ),
        );
        final aliceDmAck = aliceCore.snapshots.awaitWhere((s) => s.seq == 6);
        aliceCore.send(
          Command.submit(
            chat: dm1.dmIdHex,
            id: 'dm-msg-1',
            text: 'private dm hello',
            ts: 1700000003000,
          ),
          6,
        );
        expect((await aliceDmAck).error, isNull);
        final dmSnap = await bobSeesDm;
        expect(dmSnap.chats.any((c) => c.id == dm1.dmIdHex && c.isDm), isTrue);
      } finally {
        await bobCore?.close();
        await aliceCore?.close();
        if (await tmp.exists()) {
          await tmp.delete(recursive: true);
        }
      }
    },
  );

  test(
    'a file goes from the message field to the folder of a friend',
    () async {
      final tmp = await Directory.systemTemp.createTemp('lalia_file_');
      addTearDown(() => tmp.delete(recursive: true));
      final folder = '${tmp.path}/Lalia';
      final alice = await foundCore('${tmp.path}/alice', memberName: 'alice');
      addTearDown(alice.close);
      final bob = await joinCore(
        alice,
        '${tmp.path}/bob',
        memberName: 'bob',
        downloads: folder,
      );
      addTearDown(bob.close);
      final path = '${tmp.path}/a list.txt';
      await File(path).writeAsString('content');

      final waits = alice.snapshots.awaitWhere(
        (s) => s.fileUses?.isNotEmpty ?? false,
      );
      alice.send(Command.addFile(generalChannel.id, path), 1);
      final draft = (await waits).fileUses!.single;
      expect(
        (draft.item, draft.file.name, draft.file.size, draft.state),
        ('', 'a list.txt', 7, FileUseState.draft),
      );
      final arrived = bob.snapshots.awaitWhere((s) => s.rows.isNotEmpty);
      final own = alice.snapshots.awaitWhere((s) => s.rows.isNotEmpty);
      alice.send(
        Command.submit(
          chat: generalChannel.id,
          id: 'with-a-file',
          text: '',
          files: {draft.part: draft.file},
        ),
        2,
      );
      expect((await own).rows.single.newer, isFalse);
      final row = (await arrived).rows.single;
      expect(row.files.single.name, 'a list.txt');

      final saved = bob.snapshots.awaitWhere(
        (s) => s.fileUses?.firstOrNull?.state == FileUseState.saved,
      );
      bob.send(Command.saveFile(generalChannel.id, row.eventId!, 0), 1);
      final use = (await saved).fileUses!.single;
      expect((use.item, use.part), (row.eventId, 0));
      expect(use.savedPath, '$folder${Platform.pathSeparator}a list.txt');
      expect(await File(use.savedPath!).readAsString(), 'content');

      // A folder in place of a file is refused, and says so.
      final refused = alice.snapshots.awaitWhere((s) => s.seq == 3);
      alice.send(Command.addFile(generalChannel.id, tmp.path), 3);
      expect((await refused).error, isNotNull);
    },
  );

  test('Files wait in the order in which they were chosen', () async {
    final tmp = await Directory.systemTemp.createTemp('lalia_order_');
    addTearDown(() => tmp.delete(recursive: true));
    final alice = await foundCore('${tmp.path}/alice', memberName: 'alice');
    addTearDown(alice.close);
    final large = '${tmp.path}/large.bin';
    await File(large).writeAsBytes(List.filled(40 << 20, 1));
    final chat = generalChannel.id;
    final all = alice.snapshots.awaitWhere((s) => s.fileUses?.length == 2);
    final answers = alice.snapshots
        .where((s) => s.seq != null)
        .take(3)
        .toList();
    // The first is much slower, and a folder between them is refused.
    alice.send(Command.addFile(chat, large), 1);
    alice.send(Command.addFile(chat, tmp.path), 2);
    final bytes = Uint8List.fromList([37, 80, 68, 70, 1, 255]);
    alice.send(Command.addPicture(chat, 'bill.pdf', bytes), 3);
    expect((await all).fileUses!.map((f) => f.file.name), [
      'large.bin',
      'bill.pdf',
    ]);
    expect((await answers).map((s) => s.seq), unorderedEquals([1, 2, 3]));
    // Demand a fresh frame after both adds and the refusal. The two
    // draft rows remain available without keeping any read requests.
    final shown = alice.snapshots.awaitWhere((s) => s.seq == 4);
    alice.send(Command.openWindow(chat), 4);
    final next = await shown;
    expect(next.error, isNull);
    expect(next.fileUses, hasLength(2));
    expect(next.chosenFiles, isEmpty);
  });

  test('only names outside code are signed on a post, edit and poll', () async {
    final tmp = await Directory.systemTemp.createTemp('lalia_code_');
    addTearDown(() => tmp.delete(recursive: true));
    final core = await foundCore('${tmp.path}/reader', memberName: 'Alice');
    addTearDown(core.close);
    final chat = generalChannel.id;
    var seq = 0;
    Future<Row> saved(Command command, String text, bool calls) async {
      final mine = ++seq;
      final answered = core.snapshots.awaitWhere((s) => s.seq == mine);
      core.send(command, mine);
      final snap = await answered;
      expect(snap.error, isNull);
      final row = snap.rows.singleWhere((r) => r.text == text);
      expect(row.mentionedMemberIds ?? const <String>[], [
        if (calls) core.opened.memberIdHex,
      ], reason: text);
      return row;
    }

    await checkProperty((tc) async {
      final id = 'test-$seq';
      final ticks = '`' * tc.draw(integers(min: 1, max: 5));
      final name = tc.draw(sampled(['@alice', '@ALICE', '@Alice']));
      final before = tc.draw(sampled(['😀', 'plain', '||hidden||', '||']));
      final prefix = '$id $before $ticks😺 $name$ticks';
      final calls = tc.draw(booleans());
      final tail = tc.draw(sampled(['', '||', '```', '`', '😺']));
      final outside = tc.draw(booleans())
          ? '$prefix $tail **$name**'
          : '$id $before \\$ticks😺 $name$ticks';
      final post = calls ? outside : prefix;
      final change = calls ? prefix : outside;
      final row = await saved(
        Command.submit(chat: chat, id: id, text: post),
        post,
        calls,
      );
      await saved(
        Command.editPost(
          chat: chat,
          msg: row.eventId!,
          text: change,
          base: sha256.convert(utf8.encode(post)).toString(),
          opid: '$id-edit',
        ),
        change,
        !calls,
      );
      final question = 'Poll $post?';
      await saved(
        Command.newPoll(
          chat: chat,
          msg: '$id-poll',
          question: question,
          choices: const ['yes', 'no'],
          several: false,
        ),
        question,
        calls,
      );
    }, testCases: 24);
  });

  // What the simulated core of the picture and choose histories promises
  // (doc/design/files.md 7) is asked of the real one.
  test('Chosen files wait in order, and a cleaned picture changes places with '
      'its original', () async {
    final tmp = await Directory.systemTemp.createTemp('lalia_original_');
    addTearDown(() => tmp.delete(recursive: true));
    final core = await foundCore('${tmp.path}/alice', memberName: 'alice');
    addTearDown(core.close);
    final chat = generalChannel.id;
    var uses = <FileUse>[], seq = 0, made = 0;
    final heard = core.snapshots.listen((s) => uses = s.fileUses ?? uses);
    addTearDown(heard.cancel);
    Future<Snapshot> answer(Command command) {
      final mine = ++seq;
      final answered = core.snapshots.awaitWhere((s) => s.seq == mine);
      core.send(command, mine);
      return answered;
    }

    await checkProperty((tc) async {
      T draw<T>(Generator<T> g) => tc.draw(g);
      final waits = <_Waits>[];
      final trail = <String>[];
      // The files of the core come beside the answer, before or after it.
      Future<void> check() async {
        List<Object?> seen() => [
          for (final use in uses)
            if (use.item.isEmpty)
              '${use.part} ${use.file.name} ${use.file.size} '
                  '${use.placeData?.name} ${use.originalKnown}',
        ];
        final wanted = [for (final file in waits) file.said];
        printOnFailure('$trail: $wanted, last seen ${seen()}');
        if (listEquals(seen(), wanted)) return;
        await core.snapshots.awaitWhere((_) => listEquals(seen(), wanted));
      }

      Future<void> choose() async {
        final chosen = [
          for (var i = draw(integers(min: 1, max: 4)); i > 0; i--)
            _Waits(
              '${tmp.path}/${++made}.png',
              secret: draw(booleans()) ? draw(integers(min: 1, max: 900)) : 0,
              // The first may be much slower than those behind it.
              filler: draw(sampled(const [0, 10, 3000000])),
              folder: draw(integers(min: 0, max: 5)) == 0,
            ),
        ];
        trail.add('choose $chosen');
        for (final file in chosen) {
          file.folder
              ? Directory(file.path).createSync()
              : File(file.path).writeAsBytesSync(file.original);
        }
        final answers = [
          for (final file in chosen) answer(Command.addFile(chat, file.path)),
        ];
        for (final (i, answered) in answers.indexed) {
          final Snapshot(:error, :waitingFile) = await answered;
          expect(error == null, !chosen[i].folder, reason: '$trail $error');
          expect(waitingFile == null, chosen[i].folder, reason: '$trail');
          if (waitingFile == null) continue;
          expect(waits.any((file) => file.number == waitingFile), isFalse);
          waits.add(chosen[i]..number = waitingFile);
        }
      }

      await choose();
      await check();
      for (var i = draw(integers(min: 1, max: 8)); i > 0; i--) {
        if (waits.isEmpty) await choose();
        if (waits.isEmpty) break;
        final file = draw(sampled(waits));
        final step = draw(
          sampled(const [
            'original', 'original', 'cleaned', 'cleaned', //
            'change', 'delete', 'put back', 'remove', 'choose',
          ]),
        );
        trail.add('$step ${file.number}');
        switch (step) {
          case 'original' || 'cleaned':
            final original = step == 'original';
            final Snapshot(:error) = await answer(
              Command.useOriginal(file.number!, original: original),
            );
            expect(
              error,
              original && file.known && !file.kept ? file.fault : null,
              reason: '$trail',
            );
            if (error != null) {
              file.known = false;
            } else if (file.known) {
              file.kept = original;
            }
          case 'change':
            // As long as before, so only the content tells.
            final bytes = Uint8List.fromList(file.original);
            bytes[bytes.length - 1] ^= 1;
            File(file.path).writeAsBytesSync(bytes);
            file.fault =
                'This file has changed. To send the original, choose it again.';
          case 'delete':
            if (File(file.path).existsSync()) File(file.path).deleteSync();
            file.fault = 'This file is no longer there.';
          case 'put back':
            File(file.path).writeAsBytesSync(file.original);
            file.fault = null;
          case 'remove':
            expect(
              (await answer(Command.removeFile(file.number!))).error,
              null,
            );
            waits.remove(file);
          case 'choose':
            await choose();
        }
        await check();
      }
      for (final file in waits.toList()) {
        await answer(Command.removeFile(file.number!));
        waits.remove(file);
      }
      await check();
    }, testCases: 40);
  }, timeout: const Timeout(Duration(minutes: 5)));

  test('A picture is pasted, sent and shown on the other device', () async {
    final tmp = await Directory.systemTemp.createTemp('lalia_picture_');
    addTearDown(() => tmp.delete(recursive: true));
    final alice = await foundCore('${tmp.path}/alice', memberName: 'alice');
    addTearDown(alice.close);
    final bob = await joinCore(alice, '${tmp.path}/bob', memberName: 'bob');
    addTearDown(bob.close);
    Future<Snapshot> answer(Command command, int seq) {
      final answered = alice.snapshots.awaitWhere((s) => s.seq == seq);
      alice.send(command, seq);
      return answered;
    }

    // Bare pixels, as Windows has them: red, green, blue.
    final bmp = Uint8List.fromList([
      ...[0x42, 0x4d, 66, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0],
      ...[3, 0, 0, 0, 1, 0, 0, 0, 1, 0, 24, 0, ...List.filled(24, 0)],
      ...[0, 0, 255, 0, 255, 0, 255, 0, 0, 0, 0, 0],
    ]);
    final chat = generalChannel.id;
    FileUse waiting(Snapshot s) =>
        s.fileUses!.firstWhere((f) => f.item.isEmpty);
    final waits = alice.snapshots.awaitWhere(
      (s) => s.fileUses?.isNotEmpty ?? false,
    );
    final pasted = await answer(Command.addPicture(chat, 'Paste', bmp), 1);
    final draft = waiting(await waits);
    expect(pasted.waitingFile, draft.part);
    expect(
      (draft.file.name, draft.file.width, draft.file.height, draft.placeData),
      ('Paste.png', 3, 1, null),
    );

    // Half a picture: its place data cannot be removed.
    final half = '${tmp.path}/half.png';
    await File(half).writeAsBytes([137, 80, 78, 71, 13, 10, 26, 10, 0, 0]);
    final stays = await answer(Command.addFile(chat, half), 2);
    expect(
      (stays.placeDataStays, stays.waitingFile, stays.error),
      (true, null, null),
    );
    final kept = alice.snapshots.awaitWhere((s) => s.fileUses?.length == 2);
    final original = await answer(
      Command.addFile(chat, half, original: true),
      3,
    );
    expect((original.placeDataStays, original.error), (false, null));
    final waitsToo = (await kept).fileUses!.firstWhere(
      (f) => f.part == original.waitingFile,
    );
    expect(waitsToo.placeData, PlaceData.kept);

    final arrived = bob.snapshots.awaitWhere((s) => s.rows.isNotEmpty);
    await answer(
      Command.submit(
        chat: chat,
        id: 'picture',
        text: '',
        files: {draft.part: draft.file},
      ),
      4,
    );
    final row = (await arrived).rows.single;
    final file = row.files.single;
    expect((file.width, file.height), (3, 1));
    final here = bob.snapshots.awaitWhere(
      (s) => s.fileUses?.firstOrNull?.state == FileUseState.here,
    );
    bob.send(Command.showFile(chat, row.eventId!, 0), 1);
    expect((await here).fileUses!.single.savedPath, isNull);
    final shown = await bob.picture(file, side: 100);
    expect(shown!.motion, isNull);
    final frame = shown.frame;
    expect((frame.width, frame.height), (3, 1));
    expect(frame.rgba, [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255]);

    // Clipboard bytes need not be pixels. No path or ending tells the app
    // about this film, and Send precedes even the first progress report.
    final film = Uint8List.fromList([
      0,
      0,
      0,
      20,
      ...'ftypisom'.codeUnits,
      0,
      0,
      0,
      0,
      ...'isom'.codeUnits,
    ]);
    final add = answer(Command.addPicture(chat, 'Clip', film), 5);
    final back = await answer(
      Command.submit(chat: chat, id: 'clip', text: '', reading: [5]),
      6,
    );
    final number = (await add).waitingFile!;
    expect(back.error, takenBack, reason: 'No warning yet for the pasted film');
    expect(back.rows, hasLength(1));
    final clip = back.fileUses!.singleWhere(
      (f) => f.item.isEmpty && f.part == number,
    );
    expect(clip.placeData, PlaceData.unknown);
    final sent = await answer(
      Command.submit(
        chat: chat,
        id: 'clip',
        text: '',
        files: {number: clip.file},
        warned: {number},
      ),
      7,
    );
    expect(sent.error, isNull);
    expect(sent.rows.last.files.single.hash, clip.file.hash);

    // Two frames with no loop extension. Advancing borrows the same handle.
    final gif = Uint8List.fromList([
      ...ascii.encode('GIF89a'),
      ...[1, 0, 1, 0, 128, 0, 0, 0, 0, 0, 255, 255, 255],
      for (final code in [0x44, 0x4c]) ...[
        44,
        0,
        0,
        0,
        0,
        1,
        0,
        1,
        0,
        0,
        2,
        2,
        code,
        1,
        0,
      ],
      59,
    ]);
    bool moving(FileUse f) => f.item.isEmpty && f.file.name == 'Moving.gif';
    final added = alice.snapshots.awaitWhere(
      (s) => s.fileUses?.any(moving) ?? false,
    );
    final result = await answer(Command.addPicture(chat, 'Moving', gif), 8);
    expect(result.error, isNull);
    final use = (await added).fileUses!.singleWhere(moving);
    final first = (await alice.picture(use.file, side: 1))!;
    final motion = first.motion!;
    try {
      expect(first.frame.rgba, [0, 0, 0, 255]);
      expect(first.frame.delay, const Duration(milliseconds: 100));
      expect((await motion.next())!.rgba, [255, 255, 255, 255]);
      expect((await motion.next())!.rgba, first.frame.rgba);
    } finally {
      motion.dispose();
    }
  });

  for (final founderName in const ['will', 'alice']) {
    test(
      'Frozen UiState two-window demo (G1/G2/G3) with founder="$founderName": drafts clear, names resolve (no Unknown), sidebar routes online',
      () async {
        final tmp = await Directory.systemTemp.createTemp(
          'lalia_ui_2win_${founderName}_',
        );
        final founderDir = '${tmp.path}/founder';
        final peerDir = '${tmp.path}/peer';
        FrbCore? founderCore;
        FrbCore? peerCore;
        try {
          founderCore = await foundCore(founderDir, memberName: founderName);
          peerCore = await joinCore(founderCore, peerDir, memberName: 'bob');

          var founderUi = UiState(clientId: 'f-win');
          var peerUi = UiState(clientId: 'p-win');
          final founderReady = founderCore.snapshots.awaitWhere(
            (s) =>
                s.online &&
                s.routes.values.any((rt) => rt.status == 'online') &&
                s.networkNames.containsKey(peerCore!.opened.deviceIdHex),
          );
          final peerReady = peerCore.snapshots.awaitWhere(
            (s) =>
                s.online &&
                s.routes.values.any((rt) => rt.status == 'online') &&
                s.networkNames.containsKey(founderCore!.opened.deviceIdHex),
          );
          founderUi = step(founderUi, CoreSnapshot(await founderReady)).state;
          founderUi = step(founderUi, const SelectChat('#general')).state;
          peerUi = step(peerUi, CoreSnapshot(await peerReady)).state;
          peerUi = step(peerUi, const SelectChat('#general')).state;

          const draftText = 'hello via frozen composer';
          founderUi = step(
            founderUi,
            const DraftChanged(
              '#general',
              draftText,
              draftText.length,
              draftText.length,
            ),
          ).state;
          final sendStep = step(founderUi, const Submit('#general'));
          founderUi = sendStep.state;
          final sendCmd = sendStep.effects.whereType<SendCommand>().single;

          final ackFuture = founderCore.snapshots.awaitWhere(
            (s) => s.seq == sendCmd.seq,
          );
          final peerSeesFuture = peerCore.snapshots.awaitWhere(
            (s) =>
                s.rows.any((r) => r.text == 'hello via frozen composer') &&
                s.routes.values.any((rt) => rt.status == 'online'),
          );
          founderCore.send(sendCmd.command, sendCmd.seq);

          final ackSnap = await ackFuture;
          founderUi = step(founderUi, CoreSnapshot(ackSnap)).state;
          if (!founderUi.core.routes.values.any(
            (rt) => rt.status == 'online',
          )) {
            final latest = founderCore.adapterState.lastSnapshot;
            if (latest.rev > founderUi.core.rev &&
                latest.routes.values.any((rt) => rt.status == 'online')) {
              founderUi = step(founderUi, CoreSnapshot(latest)).state;
            } else {
              final nextOnline = await founderCore.snapshots.awaitWhere(
                (s) =>
                    s.rev > founderUi.core.rev &&
                    s.routes.values.any((rt) => rt.status == 'online'),
              );
              founderUi = step(founderUi, CoreSnapshot(nextOnline)).state;
            }
          }
          expect(founderUi.conv('#general').draft, isEmpty);
          expect(founderUi.pending, isEmpty);
          final ownRow = founderUi.core.rows.firstWhere(
            (r) => r.text == 'hello via frozen composer',
          );
          expect(founderUi.memberName(ownRow.author), equals('You'));

          final peerSnap = await peerSeesFuture;
          peerUi = step(peerUi, CoreSnapshot(peerSnap)).state;
          final rxRow = peerUi.core.rows.firstWhere(
            (r) => r.text == 'hello via frozen composer',
          );
          expect(peerUi.memberName(rxRow.author), contains(founderName));
          expect(peerUi.memberName(rxRow.author), isNot(equals('Unknown')));
          expect(
            founderUi.core.routes.values.any((rt) => rt.status == 'online'),
            isTrue,
          );
          expect(
            peerUi.core.routes.values.any((rt) => rt.status == 'online'),
            isTrue,
          );
        } finally {
          await peerCore?.close();
          await founderCore?.close();
          if (await tmp.exists()) {
            await tmp.delete(recursive: true);
          }
        }
      },
    );
  }

  test('Files wait in the order in which they were chosen', () async {
    final tmp = await Directory.systemTemp.createTemp('lalia_order_');
    addTearDown(() => tmp.delete(recursive: true));
    final alice = await foundCore('${tmp.path}/alice', memberName: 'alice');
    addTearDown(alice.close);
    var seq = 0, before = 0;
    await checkProperty((tc) async {
      final chosen = <String>[], waits = <String>[];
      // A large file takes much longer, and a folder is refused.
      final kinds = tc.draw(
        lists(sampled(const [30 << 20, 1, null]), minSize: 2, maxSize: 4),
      );
      final first = seq + 1;
      for (final size in kinds) {
        final path = '${tmp.path}/${++seq}';
        size == null
            ? await Directory(path).create()
            : await File(
                path,
              ).writeAsBytes(Uint8List(size)..fillRange(0, size, seq % 256));
        chosen.add(path);
        if (size != null) waits.add('$seq');
      }
      final answers = [
        for (final (i, _) in chosen.indexed)
          alice.snapshots.awaitWhere((s) => s.seq == first + i),
      ];
      for (final (i, path) in chosen.indexed) {
        alice.send(Command.addFile(generalChannel.id, path), first + i);
      }
      await Future.wait(answers);
      final earlier = before;
      before += waits.length;
      await sees(alice, (s) => s.fileUses?.length == before);
      final uses = alice.adapterState.lastSnapshot.fileUses!;
      expect(uses.skip(earlier).map((use) => use.file.name), waits);
    }, testCases: 8);
  });

  test('the choices for a chat are kept by the core alone', () async {
    final tmp = await Directory.systemTemp.createTemp('lalia_flags_');
    addTearDown(() => tmp.delete(recursive: true));
    final profile = '${tmp.path}/alice';
    var core = await foundCore(profile, memberName: 'alice');
    var store = Store(core, clientId: 'a');
    const id = '#general';
    // The own choice, the level in force, the one for channels, and dimmed.
    (AlertLevel?, AlertLevel?, AlertLevel?, bool) flags() {
      final chat = store.state.chat(id)!;
      final ofChannels = store.state.core.channelAlert;
      return (chat.ownAlert, chat.alert, ofChannels, store.state.dimmed(id));
    }

    Future<void> shown((AlertLevel?, AlertLevel?, AlertLevel?, bool) wanted) =>
        until(store, (s) => s.baseline && s.listed(id) && flags() == wanted);

    void set(String? chat, AlertLevel? level) =>
        store.dispatch(SetAlertLevel(store.state.channelScope, chat, level));
    const nothing = AlertLevel.nothing, mentions = AlertLevel.mentions;
    const everything = AlertLevel.everything;
    await shown((null, mentions, mentions, false));
    set(null, everything);
    await shown((null, everything, everything, false));
    set(id, nothing);
    await shown((nothing, nothing, everything, false));
    store.dispatch(SetChatDim(store.state.channelScope, id, on: true));
    await shown((nothing, nothing, everything, true));
    set(id, null);
    await shown((null, everything, everything, true));
    set(id, mentions);
    const last = (mentions, mentions, everything, true);
    await shown(last);
    expect(store.state.lastError, isNull);
    // Nothing of it is left in the app, so only the core can bring it back.
    expect(store.state.channelPrefs.dimmed, isEmpty);
    store.dispose();
    await core.close();
    core = await FrbCore.openLocal(dataDir: profile, localOnly: true);
    store = Store(core, clientId: 'b');
    await shown(last);
    store.dispose();
    await core.close();
  });

  test('a new start waits until the profile is free', () async {
    final tmp = await Directory.systemTemp.createTemp('lalia_wait_');
    addTearDown(() => tmp.delete(recursive: true));
    final profile = '${tmp.path}/alice';
    var core = await foundCore(profile, memberName: 'alice');
    final mark = File('$profile/network.draining');
    // The second time there is a mark of the closing before.
    for (final marked in [false, true]) {
      if (marked) await mark.setLastModified(DateTime(1970));
      final waiting = Completer<void>();
      var open = false;
      final opening = openCore(
        environment: {'LALIA_V2_PROFILE': profile, 'LALIA_V2_LOCAL_ONLY': '1'},
        onDraining: waiting.complete,
      ).whenComplete(() => open = true);
      await traceWait(waiting.future);
      expect(mark.existsSync(), marked);
      if (marked) expect(mark.lastModifiedSync(), isNot(DateTime(1970)));
      expect(open, isFalse);
      final log = File(logPath(profile));
      final before = log.readAsStringSync().length;
      String recent() => log.readAsStringSync().substring(before);
      await traceWait(
        closeWindow(core, () async {
          expect(recent(), isNot(contains(' app closing\n')));
        }),
      );
      expect(recent(), contains(' app closing\n'));
      core = await traceWait(opening) as FrbCore;
    }
    await core.close();
  }, skip: !Platform.isLinux);

  test('a private chat with a person who is away waits for them', () async {
    final tmp = await Directory.systemTemp.createTemp('lalia_away_');
    addTearDown(() => tmp.delete(recursive: true));
    final alice = await foundCore('${tmp.path}/alice', memberName: 'alice');
    var bob = await joinCore(alice, '${tmp.path}/bob', memberName: 'bob');
    final device = bob.opened.deviceIdHex, person = bob.opened.memberIdHex;
    bool here(Snapshot s) =>
        s.networkMembers?[device] == person &&
        s.routes[device]?.status == 'online';
    await sees(alice, here);
    await bob.close();
    await sees(alice, (s) => !here(s));

    final answer = alice.snapshots.awaitWhere((s) => s.seq == 1);
    alice.send(Command.startPrivateChat(person), 1);
    final made = await answer;
    expect(made.error, isNull);
    final chat = made.chats.singleWhere((c) => c.person == person).id;
    final sent = alice.snapshots.awaitWhere((s) => s.seq == 2);
    alice.send(Command.submit(chat: chat, id: 'x', text: 'when you wake'), 2);
    expect((await sent).error, isNull);

    bob = await FrbCore.openLocal(dataDir: '${tmp.path}/bob', localOnly: true);
    connect(alice, bob);
    await listed(bob, chat);
    final heard = bob.snapshots.awaitWhere(
      (s) => s.rows.any((r) => r.chat == chat && r.text == 'when you wake'),
    );
    bob.send(Command.openWindow(chat), 3);
    await heard;
    await bob.close();
    await alice.close();
  });

  test(
    'unsent texts are there after a restart that nobody asked for',
    () async {
      final tmp = await Directory.systemTemp.createTemp('lalia_drafts_');
      addTearDown(() => tmp.delete(recursive: true));
      final profile = '${tmp.path}/alice';
      var core = await foundCore(profile, memberName: 'alice');
      Future<Store> start() async {
        final store = Store(core, clientId: 'a');
        await core.snapshots.awaitWhere((s) => s.chats.isNotEmpty);
        await store.flushDrafts();
        store.dispatch(const ViewportChanged(fit: 1, lines: 40));
        store.dispatch(const SelectChat('#general'));
        return store;
      }

      Future<Store> restart(Store store) async {
        await store.flushDrafts();
        // Only the session ends. The screens do not save anything more.
        store.dispose();
        await core.close();
        core = await FrbCore.openLocal(dataDir: profile, localOnly: true);
        return start();
      }

      var store = await start();
      final posted = core.snapshots.awaitWhere((s) => s.rows.isNotEmpty);
      store.dispatch(const DraftChanged('#general', 'the first', 0, 0));
      store.dispatch(const Submit('#general', nowMs: 1));
      final first = (await posted).rows.single.eventId!;
      store = await restart(store);
      // It was sent, so it is no draft, and the next text has its own ID.
      expect(store.state.conv('#general').draft, '');
      store.dispatch(Reply('#general', first));
      store.dispatch(const DraftChanged('#general', '/an answer', 0, 0));
      store.dispatch(EditPost('#general', first));
      final opened = store.state.conv('#general').editing!.draft;
      expect((opened.text, opened.base, opened.extent), ('the first', 9, 9));
      store.dispatch(
        DraftChanged('#general', 'the first, changed', 0, 0, edit: first),
      );
      for (var i = 0; i < 2; i++) {
        store = await restart(store);
        final conv = store.state.conv('#general');
        expect((conv.draft, conv.quote), ('/an answer', first));
        expect(conv.composer.postId, isNull, reason: 'it was never sent');
        final edit = conv.editing!;
        expect(
          (edit.msg, edit.draft.text, edit.seen),
          (
            first,
            'the first, changed',
            '${sha256.convert(utf8.encode('the first'))}',
          ),
        );
      }
      final changed = core.snapshots.awaitWhere(
        (s) =>
            s.seq != null && s.rows.any((r) => r.text == 'the first, changed'),
      );
      store.dispatch(const Submit('#general', nowMs: 2));
      await changed;
      // It can be the answer to an earlier command, while the box still holds
      // the edit.
      await until(store, (s) => s.conv('#general').editing == null);
      store.dispatch(const DraftChanged('#general', '', 0, 0));
      store.dispatch(const CancelQuote('#general'));
      store.dispatch(
        SetChatFont(store.state.channelScope, variableWidth: true),
      );
      store = await restart(store);
      expect(store.state.conv('#general').editing, isNull);
      expect(await core.loadDrafts(), isEmpty);
      // It can come after the drafts.
      await store.flushChannelPreferences();
      expect(store.state.channelPrefs.variableWidth, isTrue);
      await core.saveSettings([0xff], keepOld: false);
      store = await restart(store);
      await store.flushChannelPreferences();
      expect(store.channelError, contains('cannot be read'));
      store.dispatch(SetExternalMedia(store.state.channelScope, false));
      await store.flushChannelPreferences();
      store = await restart(store);
      await store.flushChannelPreferences();
      expect(store.channelError, isNull);
      expect(store.state.channelPrefs.externalMedia, isFalse);
      store.dispose();
      await core.close();
    },
  );

  for (final signal in [true, false]) {
    final who = signal ? 'SIGTERM' : 'a new start';
    Future<void> ask(String profile) async => signal
        ? expect(Process.killPid(pid), isTrue)
        : await cutGoodbye(profile);

    test('$who ends a goodbye', () async {
      final tmp = await Directory.systemTemp.createTemp('lalia_asked_');
      addTearDown(() => tmp.delete(recursive: true));
      await drainProfile(
        tmp.path,
        save: () async {},
        hide: () async {},
        close: (asked) async {
          await ask(tmp.path);
          await traceWait(asked);
        },
      );
    }, skip: !Platform.isLinux);

    test('$who while saving loses nothing', () async {
      final tmp = await Directory.systemTemp.createTemp('lalia_saving_');
      addTearDown(() => tmp.delete(recursive: true));
      final profile = '${tmp.path}/alice';
      var core = await foundCore(profile, memberName: 'alice');
      await core.snapshots.awaitWhere((s) => s.chats.isNotEmpty);
      for (var i = 1; i <= 5; i++) {
        core.send(
          Command.submit(chat: '#general', id: '$i', text: 'text $i'),
          i,
        );
      }
      final closing = traceWait(closeWindow(core, () async {}));
      await ask(profile);
      await closing;
      await core.close();
      core = await FrbCore.openLocal(dataDir: profile, localOnly: true);
      await core.snapshots.awaitWhere((s) => s.rows.length == 5);
      await core.close();
    }, skip: !Platform.isLinux);
  }

  for (final forGood in [false, true]) {
    test(
      'a message is watched while it is edited, far back too (for good: $forGood)',
      () async {
        final tmp = await Directory.systemTemp.createTemp('lalia_edit_far_');
        addTearDown(() => tmp.delete(recursive: true));
        final core = await foundCore(
          '${tmp.path}/a',
          memberName: 'a',
          limit: 1,
        );
        final store = Store(core, clientId: 'a');
        const id = '#general';
        await until(store, (s) => s.baseline && s.listed(id));
        store.dispatch(const ViewportChanged(fit: 1, lines: 1));
        store.dispatch(const SelectChat(id));
        void post(String text) {
          store.dispatch(DraftChanged(id, text, 0, 0));
          store.dispatch(const Submit(id, nowMs: 1));
        }

        Row? row(UiState s, String text) => s.core.rows
            .where((r) => r.chat == id && r.text == text)
            .firstOrNull;
        post('the first');
        await until(store, (s) => row(s, 'the first')?.eventId != null);
        final first = row(store.state, 'the first')!.eventId!;
        store.dispatch(const DraftChanged(id, 'meanwhile', 0, 0));
        store.dispatch(EditPost(id, first));
        store.dispatch(DraftChanged(id, 'changed here', 0, 0, edit: first));

        // Others write until it is out of the loaded part.
        core.send(Command.submit(chat: id, id: 'x', text: 'the second'), 900);
        await until(
          store,
          (s) =>
              row(s, 'the second') != null &&
              s.core.rows.every((r) => r.eventId != first),
        );
        expect(store.state.core.editedMessage(id, first), (
          text: 'the first',
          deleted: false,
        ));
        expect(store.state.conv(id).box.text, 'changed here');

        core.send(
          Command.withdrawPost(
            chat: id,
            msg: first,
            opid: 'd',
            forGood: forGood,
          ),
          901,
        );
        await until(store, (s) => s.conv(id).editing == null);
        final conv = store.state.conv(id);
        expect(conv.box.text, 'meanwhile');
        expect(conv.otherDrafts.map((d) => d.text), ['changed here']);
        expect(conv.commandError, contains('was deleted'));
        store.dispose();
        await core.close();
      },
    );
  }

  test('an old change of the marker does not end a goodbye', () async {
    final tmp = await Directory.systemTemp.createTemp('lalia_old_');
    addTearDown(() => tmp.delete(recursive: true));
    final marker = File('${tmp.path}/network.draining');
    final time = DateTime.fromMillisecondsSinceEpoch(1700000000000);
    await marker.create();
    await marker.setLastModified(time);
    var asked = false;
    await drainProfile(
      tmp.path,
      save: () async {},
      hide: () async {},
      close: (request) async {
        unawaited(request.then((_) => asked = true));
        // macOS reports a change from before the goodbye once more. A second
        // watch would replace the first, so give it many turns to arrive.
        for (var i = 0; i < 100; i++) {
          await marker.setLastModified(time);
        }
        expect(asked, isFalse);
        await cutGoodbye(tmp.path);
        await traceWait(request);
      },
    );
  }, skip: !Platform.isLinux);

  test('a window that comes back can be closed again', () async {
    // The node could not stop, or something could not be saved.
    final tmp = await Directory.systemTemp.createTemp('lalia_back_');
    addTearDown(() => tmp.delete(recursive: true));
    final done = <String>[];
    Future<void> close(Future<void> Function() save) => drainProfile(
      tmp.path,
      save: save,
      hide: () async => done.add('hide'),
      close: (_) async => done.add('close'),
    );
    await expectLater(
      close(() async => throw const CoreFailure('not saved')),
      throwsA(isA<CoreFailure>()),
    );
    expect(done, isEmpty);
    await close(() async => done.add('save'));
    expect(done, ['save', 'hide', 'close']);
  }, skip: !Platform.isLinux);

  test('closing hears what is refused while the drafts are saved', () async {
    final tmp = await Directory.systemTemp.createTemp('lalia_late_no_');
    addTearDown(() => tmp.delete(recursive: true));
    final core = _LateNo(await foundCore('${tmp.path}/a', memberName: 'alice'));
    final store = Store(core, clientId: 'a');
    await until(store, (s) => s.baseline && s.listed('#general'));
    store.dispatch(const ViewportChanged(fit: 1, lines: 40));
    store.dispatch(const SelectChat('#general'));
    await store.flushDrafts();
    var closed = 0;
    Future<bool> exit() =>
        traceWait(store.requestExit(closeWindow: () async => closed++));
    for (final (i, command) in [
      Command.renameChannel('#general', from: 'other', to: 'tea'),
      Command.react(
        chat: '#general',
        msg: 'e' * 96,
        emoji: '👍',
        want: true,
        opid: 'react-1',
      ),
    ].indexed) {
      // Typed while closing waits for the other actions. Its save goes on
      // after them.
      core.settling = () {
        core.late = command;
        store.dispatch(DraftChanged('#general', 'text $i', 6, 6));
      };
      expect(await exit(), isFalse, reason: command.op);
      expect(core.late, isNull, reason: 'it was sent');
      expect(core.answers, hasLength(i + 1));
      expect(core.answers.last, isNotNull, reason: 'it was refused');
      expect(closed, 0);
    }
    expect(await exit(), isTrue);
    expect(closed, 1);
    await core.close();
  });

  test('closing keeps what was just sent, or says that it could not', () async {
    final tmp = await Directory.systemTemp.createTemp('lalia_leave_');
    final profile = '${tmp.path}/alice';
    Command post(String id) =>
        Command.submit(chat: '#general', id: id, text: 'text $id');
    var core = await foundCore(profile, memberName: 'alice');
    try {
      await core.snapshots.awaitWhere((s) => s.chats.isNotEmpty);
      // No answer is awaited here: closing has to do it.
      for (var i = 1; i <= 5; i++) {
        core.send(post('$i'), i);
      }
      await traceWait(closeWindow(core, () async {}));
      core = await FrbCore.openLocal(dataDir: profile, localOnly: true);
      final kept = await core.snapshots.awaitWhere((s) => s.rows.length == 5);
      expect(
        {for (final r in kept.rows) r.text},
        {for (var i = 1; i <= 5; i++) 'text $i'},
      );
      // The node knows what became of an action: the same text again is the
      // same message, another text is refused with that message.
      Future<Snapshot> again(String text, int seq) {
        final answer = core.snapshots.awaitWhere((s) => s.seq == seq);
        core.send(Command.submit(chat: '#general', id: '1', text: text), seq);
        return answer;
      }

      expect((await again('text 1', 11)).error, isNull);
      final refused = await again('text 7', 12);
      expect(refused.error, isNotNull);
      final first = refused.rows.singleWhere((r) => r.text == 'text 1');
      expect(refused.alreadySent, first.eventId);
      expect(refused.rows, hasLength(5));
      final unknown = Command.editPost(
        chat: '#general',
        msg: 'e' * 96,
        text: 'text 6',
        base: '0' * 64,
        opid: 'edit-6',
      );
      // The window learns of a refusal before it goes, and stays.
      expect(await traceWait(core.settled()), isTrue);
      final heard = core.snapshots.awaitWhere((s) => s.seq == 5);
      core.send(unknown, 5);
      expect(await traceWait(core.settled()), isFalse);
      expect((await heard).error, isNotNull);
      expect(await traceWait(core.settled()), isTrue);
      // Words in a note take their time to be saved. What is refused
      // meanwhile holds the window as well.
      core.notes
        ..openChat(core.noteChat('#general'))
        ..newNote();
      core.send(unknown, 7);
      core.notes.open!.typed('words', 5, 5);
      core.notes.changed();
      expect(await traceWait(core.settled()), isFalse);
      expect(await traceWait(core.settled()), isTrue);
      // So does what is sent while the window already waits.
      core.notes.open!.typed('words, more', 11, 11);
      core.notes.changed();
      final leaving = traceWait(core.settled());
      core.send(unknown, 8);
      expect(await leaving, isFalse);
      expect(await traceWait(core.settled()), isTrue);
      // Sent at the last moment, so its answer is still on its way.
      core.send(unknown, 6);
      await expectLater(
        traceWait(
          closeWindow(core, () async => fail('hidden before it was saved')),
        ),
        throwsA(
          isA<CoreFailure>().having(
            (e) => e.reason,
            'reason',
            contains('text 6'),
          ),
        ),
      );
    } finally {
      await core.close();
      await tmp.delete(recursive: true);
    }
  });

  test(
    'V1/V2/V3: One-task show() resizes in quiet chat, out-of-window Rust ID edit works, bare 32-hex alias refused, UiState.messageId edits exact post, and older edits/withdrawals update live',
    () async {
      final tmp = await Directory.systemTemp.createTemp('lalia_frb_v1v3_');
      FrbCore? core;
      try {
        core = await foundCore(
          '${tmp.path}/alice',
          memberName: 'alice',
          limit: 2,
        );
        expect(core.windowLimitFor('#general'), equals(2));
        expect(core.visibleChatCount, equals(1));

        final uiIds = <int, String>{};
        for (var i = 1; i <= 5; i++) {
          final ack = core.snapshots.awaitWhere((s) => s.seq == i);
          core.send(
            Command.submit(
              chat: generalChannel.id,
              id: 'p-$i',
              text: 'msg-$i',
              reply: i == 5 ? uiIds[4] : null,
              ts: 1700000000000 + i * 1000,
            ),
            i,
          );
          final snap = await ack;
          expect(snap.error, isNull);
          uiIds[i] = snap.rows.firstWhere((r) => r.id == 'p-$i').eventId!;
          expect(isMessageId(uiIds[i]!), isTrue);
        }

        // The goodbye takes a while, so the window goes first.
        var hidden = false;
        final closing = closeWindow(core, () async {
          final again = FrbCore.start(
            dataDir: '${tmp.path}/alice',
            localOnly: true,
          );
          await expectLater(
            again,
            throwsA(
              isA<String>().having(
                (reason) => isProfileInUse(message: reason),
                'in use',
                isTrue,
              ),
            ),
          );
          hidden = true;
        });
        await traceWait(closing);
        expect(hidden, isTrue);
        // Reopen with fresh FrbCore(limit: 2) -> only [msg-4, msg-5] start in RAM!
        core = await FrbCore.openLocal(
          dataDir: '${tmp.path}/alice',
          localOnly: true,
          limit: 2,
        );
        final initialSnap = await core.snapshots.awaitWhere(
          (s) => s.rows.any((r) => r.text == 'msg-5'),
        );
        expect([
          for (final r in initialSnap.rows) r.text,
        ], equals(['msg-4', 'msg-5']));
        expect(
          initialSnap.rows.firstWhere((r) => r.id == 'p-5').replyEvent,
          equals(uiIds[4]),
        );

        // V3: Editing an OLDER message OUTSIDE the current window works via Rust's ID!
        final outOfWindowEditAck = core.snapshots.awaitWhere((s) => s.seq == 9);
        core.send(
          Command('edit_post', {
            'chat': generalChannel.id,
            'msg': uiIds[1]!,
            'text': 'msg-1-edited-out-of-window',
            'opid': 'edit-out-of-window-1',
            'ts': 1700000009000,
          }),
          9,
        );
        expect((await outOfWindowEditAck).error, isNull);

        // V2 addition: `snapshot(chat, limit: 4)` on an ALREADY-OPEN quiet chat updates limit to 4!
        final resizeAck = core.snapshots.awaitWhere((s) => s.seq == 11);
        core.send(
          Command('snapshot', {'chat': generalChannel.id, 'limit': 4}),
          11,
        );
        final resizeSnap = await resizeAck;
        expect(resizeSnap.error, isNull);
        expect(core.windowLimitFor('#general'), equals(4));
        expect([
          for (final r in resizeSnap.rows) r.text,
        ], equals(['msg-2', 'msg-3', 'msg-4', 'msg-5']));

        // A window of 6 -> loads msg-1 (already edited out-of-window!)
        expect(resizeSnap.loadedPart(generalChannel.id)!.hasOlder, isTrue);
        final pageAck = core.snapshots.awaitWhere((s) => s.seq == 12);
        core.send(Command.openWindow(generalChannel.id, limit: 6), 12);
        final pageSnap = await pageAck;
        expect(pageSnap.error, isNull);
        expect(
          [for (final r in pageSnap.rows) r.text],
          equals([
            'msg-1-edited-out-of-window',
            'msg-2',
            'msg-3',
            'msg-4',
            'msg-5',
          ]),
        );
        expect(
          core.adapterState.chatWindow('#general')!.window.hasOlder,
          isFalse,
        );

        // Around msg-3: one row before it, and it.
        final aroundAck = core.snapshots.awaitWhere((s) => s.seq == 21);
        final place = pageSnap.rows[2].place;
        core.send(
          Command.openWindow(generalChannel.id, at: place, limit: 2),
          21,
        );
        final around = await aroundAck;
        expect([for (final r in around.rows) r.text], ['msg-2', 'msg-3']);
        final part = around.loadedPart(generalChannel.id)!;
        expect((part.at, part.limit), (place, 2));
        expect((part.hasOlder, part.hasNewer), (true, true));
        final backAck = core.snapshots.awaitWhere((s) => s.seq == 22);
        core.send(Command.openWindow(generalChannel.id, limit: 6), 22);
        expect((await backAck).rows, hasLength(5));

        // Live withdraw of OLDER loaded row `msg-2` updates immediately on screen!
        final withdrawAck = core.snapshots.awaitWhere((s) => s.seq == 13);
        core.send(
          Command('withdraw_post', {
            'chat': generalChannel.id,
            'msg': uiIds[2]!,
            'opid': 'withdraw-old-2',
            'ts': 1700000011000,
          }),
          13,
        );
        final withdrawSnap = await withdrawAck;
        expect(withdrawSnap.error, isNull);
        expect(
          [for (final r in withdrawSnap.rows) r.text],
          equals(['msg-1-edited-out-of-window', '', 'msg-3', 'msg-4', 'msg-5']),
        );

        // V3 / R8:
        // Submit Post 2 whose `clientId` equals Post 1's raw 32-hex `eventIdHex`!
        final p1RawEventHex = uiIds[1]!.substring(64); // 32 lowercase hex chars
        final post2Ack = core.snapshots.awaitWhere((s) => s.seq == 14);
        core.send(
          Command.submit(
            chat: generalChannel.id,
            id: p1RawEventHex,
            text: 'post-2-colliding-hex-alias',
            ts: 1700000012000,
          ),
          14,
        );
        final post2Snap = await post2Ack;
        expect(post2Snap.error, isNull);

        // Bare 32-hex alias MUST be refused by edit_post (`V3`)!
        final bareEditAck = core.snapshots.awaitWhere((s) => s.seq == 15);
        core.send(
          Command('edit_post', {
            'chat': generalChannel.id,
            'msg': p1RawEventHex,
            'text': 'must-be-refused',
            'opid': 'edit-bare-alias',
            'ts': 1700000013000,
          }),
          15,
        );
        expect((await bareEditAck).error, isNotNull);

        // `displayed` takes the place of a row, never its message.
        final bareDispAck = core.snapshots.awaitWhere((s) => s.seq == 16);
        core.send(
          Command.displayedTo(
            generalChannel.id,
            uiIds[1]!,
            arrival: post2Snap.arrivalOf(generalChannel.id)!,
          ),
          16,
        );
        expect((await bareDispAck).error, isNotNull);

        // Edit Post 2 using frozen `UiState.messageId(post2Row)` (`uiIdHex`)!
        var ui = UiState(clientId: 'alice-ui');
        ui = step(ui, CoreSnapshot(core.adapterState.lastSnapshot)).state;
        ui = step(ui, const SelectChat('#general')).state;
        final post2Row = ui.core.rows.firstWhere((r) => r.id == p1RawEventHex);
        final post2MsgId = ui.messageId(post2Row)!;
        expect(isMessageId(post2MsgId), isTrue);
        expect(ui.replyTarget('#general', post2MsgId), isNotNull);
        expect(ui.canReact(post2Row), isTrue);

        final edit2Ack = core.snapshots.awaitWhere((s) => s.seq == 17);
        core.send(
          Command('edit_post', {
            'chat': generalChannel.id,
            'msg': post2MsgId,
            'text': 'post-2-edited-via-ui-id',
            'opid': 'edit-post-2-ui',
            'ts': 1700000014000,
          }),
          17,
        );
        expect((await edit2Ack).error, isNull);

        // Post 1 untouched, Post 2 edited!
        final rows = core.adapterState.chatWindow('#general')!.rows;
        String text(String id) => rows.singleWhere((r) => r.eventId == id).text;
        expect(text(uiIds[1]!), equals('msg-1-edited-out-of-window'));
        expect(text(post2MsgId), equals('post-2-edited-via-ui-id'));

        // Reply via `UiState.messageId` round-trips cleanly!
        final replyAck = core.snapshots.awaitWhere((s) => s.seq == 18);
        core.send(
          Command.submit(
            chat: generalChannel.id,
            id: 'reply-via-ui-id',
            text: 'replying via UiState.messageId',
            reply: post2MsgId,
            ts: 1700000015000,
          ),
          18,
        );
        final replySnap = await replyAck;
        expect(replySnap.error, isNull);
        expect(
          replySnap.rows
              .firstWhere((r) => r.id == 'reply-via-ui-id')
              .replyEvent,
          equals(post2MsgId),
        );

        final dispAck = core.snapshots.awaitWhere((s) => s.seq == 19);
        core.send(
          Command.displayedTo(
            generalChannel.id,
            replySnap.rows.last.place!,
            arrival: replySnap.arrivalOf(generalChannel.id)!,
          ),
          19,
        );
        expect((await dispAck).error, isNull);
      } finally {
        await core?.close();
        if (await tmp.exists()) {
          await tmp.delete(recursive: true);
        }
      }
    },
  );

  test(
    'Row 4 + V3: Exact same client action string in two different chats stays strictly scoped in Rust and FrbCore',
    () async {
      final tmp = await Directory.systemTemp.createTemp('lalia_frb_scoped_');
      final aliceDir = '${tmp.path}/alice';
      final bobDir = '${tmp.path}/bob';
      FrbCore? aliceCore;
      FrbCore? bobCore;
      try {
        aliceCore = await foundCore(aliceDir, memberName: 'alice');
        bobCore = await joinCore(aliceCore, bobDir, memberName: 'bob');

        final dm = await doCreateDm(
          sessionId: aliceCore.opened.sessionId,
          memberIdsHex: [bobCore.opened.memberIdHex],
        );
        final aliceSubAck = aliceCore.snapshots.awaitWhere((s) => s.seq == 100);
        aliceCore.send(Command('snapshot', {'chat': dm.dmIdHex}), 100);
        expect((await aliceSubAck).error, isNull);

        await listed(bobCore, dm.dmIdHex);
        final bobSubAck = bobCore.snapshots.awaitWhere((s) => s.seq == 1);
        bobCore.send(Command('snapshot', {'chat': dm.dmIdHex}), 1);
        expect((await bobSubAck).error, isNull);

        // Submit the EXACT SAME client action ID `'shared-draft-1'` in BOTH `#general` and DM!
        const sharedId = 'shared-draft-1';
        final genAck = aliceCore.snapshots.awaitWhere((s) => s.seq == 1);
        aliceCore.send(
          Command.submit(
            chat: generalChannel.id,
            id: sharedId,
            text: 'general-v1',
            ts: 1700000010000,
          ),
          1,
        );
        final genSnap = await genAck;
        expect(genSnap.error, isNull);
        final genUiId = genSnap.rows
            .firstWhere((r) => r.chat == '#general' && r.id == sharedId)
            .eventId!;

        final dmAck = aliceCore.snapshots.awaitWhere((s) => s.seq == 2);
        aliceCore.send(
          Command.submit(
            chat: dm.dmIdHex,
            id: sharedId,
            text: 'dm-v1',
            ts: 1700000011000,
          ),
          2,
        );
        final dmSnap = await dmAck;
        expect(dmSnap.error, isNull);
        final dmUiId = dmSnap.rows
            .firstWhere((r) => r.chat == dm.dmIdHex && r.id == sharedId)
            .eventId!;

        // Edit each chat independently via its chat + `uiIdHex`: Rust scopes by `chat`!
        final bobSeesBothEdits = bobCore.snapshots.awaitWhere(
          (s) =>
              s.rows.any(
                (r) => r.chat == '#general' && r.text == 'general-edited',
              ) &&
              s.rows.any((r) => r.chat == dm.dmIdHex && r.text == 'dm-edited'),
        );
        final editGenAck = aliceCore.snapshots.awaitWhere((s) => s.seq == 3);
        aliceCore.send(
          Command('edit_post', {
            'chat': generalChannel.id,
            'msg': genUiId,
            'text': 'general-edited',
            'opid': 'edit-shared-gen',
            'ts': 1700000012000,
          }),
          3,
        );
        expect((await editGenAck).error, isNull);

        final editDmAck = aliceCore.snapshots.awaitWhere((s) => s.seq == 4);
        aliceCore.send(
          Command('edit_post', {
            'chat': dm.dmIdHex,
            'msg': dmUiId,
            'text': 'dm-edited',
            'opid': 'edit-shared-dm',
            'ts': 1700000013000,
          }),
          4,
        );
        expect((await editDmAck).error, isNull);

        final bobSnap = await bobSeesBothEdits;
        expect(
          bobSnap.rows
              .where((r) => r.chat == '#general')
              .map((r) => r.text)
              .toList(),
          equals(['general-edited']),
        );
        expect(
          bobSnap.rows
              .where((r) => r.chat == dm.dmIdHex)
              .map((r) => r.text)
              .toList(),
          equals(['dm-edited']),
        );
      } finally {
        await bobCore?.close();
        await aliceCore?.close();
        if (await tmp.exists()) {
          await tmp.delete(recursive: true);
        }
      }
    },
  );

  test('V9: Row.ts shows the time of writing, not the place', () {
    const defHex =
        '0101010101010101010101010101010101010101010101010101010101010101';
    final devHex = 'aa' * 32;
    final evHex = '11' * 16;
    var state = FrbAdapterState.initial(
      defaultChatIdHex: defHex,
      localEndpoint: 'ep-local',
      networkIdHex: '07' * 32,
    );
    final (_, snap) = stepFrbAdapter(
      state,
      SessionFrameReceived(
        SessionFrameDto(
          extensionRuns: const [],
          number: BigInt.one,
          folders: noFolders,
          folderViews: const [],
          files: const [],
          reading: const [],
          showNumber: BigInt.zero,
          stateRev: BigInt.one,
          mentionHistory: BigInt.one,
          mentionMarks: BigInt.one,
          channels: _channelsDto(defHex, 1),
          windows: [
            _window(defHex, 20, [
              _row(
                device: devHex,
                event: evHex,
                author: 'alice',
                text: 'shown time check',
                posted: 1,
                place: 0,
                mine: true,
              ),
            ]),
          ],
          alerts: AlertsDto(rings: BigInt.zero, chats: const []),
        ),
      ),
    );
    expect(snap, isNotNull);
    expect(snap!.rows.single.ts, equals(1));
  });

  test(
    'W4: Reopen persistent FrbCore and resend identical post 5 times without hanging',
    () async {
      final tmp = await Directory.systemTemp.createTemp('lalia_w4_restart_');
      final dir = '${tmp.path}/alice';
      FrbCore? core;
      try {
        core = await foundCore(dir, memberName: 'alice');
        final firstAck = core.snapshots.awaitWhere((s) => s.seq == 1);
        core.send(
          Command.submit(
            chat: generalChannel.id,
            id: '11' * 16,
            text: 'one',
            ts: 1700000000000,
          ),
          1,
        );
        expect((await firstAck).error, isNull);
        await core.close();
        core = null;

        for (var i = 0; i < 5; i++) {
          core = await FrbCore.openLocal(dataDir: dir, localOnly: true);
          final resendAck = core.snapshots.awaitWhere((s) => s.seq == i + 2);
          core.send(
            Command.submit(
              chat: generalChannel.id,
              id: '11' * 16,
              text: 'one',
              ts: 1700000000000,
            ),
            i + 2,
          );
          final snap = await resendAck;
          expect(snap.error, isNull);
          expect(snap.rows.map((r) => r.text).toList(), equals(['one']));
          await core.close();
          core = null;
        }
      } finally {
        await core?.close();
        if (await tmp.exists()) {
          await tmp.delete(recursive: true);
        }
      }
    },
  );

  test(
    'W2: Bad chat ID (#old-channel) fails only itself and never freezes #general',
    () async {
      final tmp = await Directory.systemTemp.createTemp('lalia_w2_badchat_');
      FrbCore? core;
      try {
        core = await foundCore('${tmp.path}/alice', memberName: 'alice');
        final a1 = core.snapshots.awaitWhere((s) => s.seq == 1);
        core.send(
          Command.submit(
            chat: generalChannel.id,
            id: '11' * 16,
            text: 'one',
            ts: 1700000000000,
          ),
          1,
        );
        expect((await a1).error, isNull);

        // Open a non-existent/invalid chat ID: fails ONLY this command!
        final badAck = core.snapshots.awaitWhere((s) => s.seq == 2);
        core.send(const Command('snapshot', {'chat': '#old-channel'}), 2);
        expect((await badAck).error, isNotNull);

        // Submitting to `#general` and snapshotting `#general` still succeed cleanly!
        final a3 = core.snapshots.awaitWhere((s) => s.seq == 3);
        core.send(
          Command.submit(
            chat: generalChannel.id,
            id: '22' * 16,
            text: 'two',
            ts: 1700000001000,
          ),
          3,
        );
        expect((await a3).error, isNull);

        final a4 = core.snapshots.awaitWhere((s) => s.seq == 4);
        core.send(Command('snapshot', {'chat': generalChannel.id}), 4);
        final s4 = await a4;
        expect(s4.error, isNull);
        expect(s4.rows.map((r) => r.text).toList(), equals(['one', 'two']));
      } finally {
        await core?.close();
        if (await tmp.exists()) {
          await tmp.delete(recursive: true);
        }
      }
    },
  );

  test(
    'W5: Submitting to a hidden DM (not in visible windows) answers ok without hanging',
    () async {
      final tmp = await Directory.systemTemp.createTemp('lalia_w5_hidden_');
      final aliceDir = '${tmp.path}/alice';
      final bobDir = '${tmp.path}/bob';
      FrbCore? aliceCore;
      FrbCore? bobCore;
      try {
        aliceCore = await foundCore(aliceDir, memberName: 'alice');
        bobCore = await joinCore(aliceCore, bobDir, memberName: 'bob');
        final dm = await doCreateDm(
          sessionId: aliceCore.opened.sessionId,
          memberIdsHex: [bobCore.opened.memberIdHex],
        );
        // Do NOT open `dm.dmIdHex` in `aliceCore` (only `#general` is visible!).
        expect(aliceCore.visibleChatCount, equals(1));
        for (var i = 1; i <= 5; i++) {
          final ack = aliceCore.snapshots.awaitWhere((s) => s.seq == i);
          aliceCore.send(
            Command.submit(
              chat: dm.dmIdHex,
              id: 'hidden-$i',
              text: 'hidden-post-$i',
              ts: 1700000000000 + i * 1000,
            ),
            i,
          );
          expect((await ack).error, isNull);
        }
        expect(aliceCore.visibleChatCount, equals(1));
      } finally {
        await bobCore?.close();
        await aliceCore?.close();
        if (await tmp.exists()) {
          await tmp.delete(recursive: true);
        }
      }
    },
  );
}
