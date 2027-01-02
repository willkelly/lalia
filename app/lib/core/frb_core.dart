import 'dart:async';
import 'dart:convert' show base64Encode;
import 'dart:ffi';
import 'dart:io';

import 'package:ffi/ffi.dart' show Utf16, StringUtf16Pointer, using;
import 'package:flutter/foundation.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';

import 'core.dart';
import 'devices.dart';
import 'drain.dart' show terminating;
import 'extensions.dart';
import 'frb/api.dart';
import 'frb/api/files.dart';
import 'frb/api/search.dart';
import 'frb/api/subtitles.dart';
import 'frb/api/updates.dart';
import 'frb/api/voice.dart';
import 'frb/api/folders.dart';
import 'frb/frb_generated.dart';
import 'locked.dart';
import 'links.dart' show outsideLinksAndCode;
import 'note_desk.dart';
import 'note_model.dart';
import 'player_device.dart';
import 'outside.dart';
import 'protocol.dart';
import 'search.dart';
import 'picture_channel.dart';
import 'app_sound.dart';
import 'share.dart';
import 'service.dart';
import 'service_io.dart';
import 'subtitle_files.dart' show SubtitleFiles, SubtitleStore;
import 'voice.dart';
import 'voice_runner.dart';
import 'shared_folders.dart';

/// Ops currently implemented on the Doc 2 `FrbCore` seam. Every other op MUST
/// fail loudly via `CommandFailed` (never silent `CommandAnswered`!).
const Set<String> supportedFrbOps = {
  'snapshot',
  'submit',
  'edit_post',
  'withdraw_post',
  'new_poll',
  'vote',
  'close_poll',
  'react',
  'displayed',
  'set_dim',
  'set_alert',
  'set_discord_me',
  'create_dm',
  'leave_dm',
  'enroll_fido2',
  'recover_dms',
  'reshare_dm',
  'add_file',
  'add_picture',
  'leave_out',
  'take_back',
  'remove_file',
  'use_original',
  'save_file',
  'show_file',
  'cancel_file',
  'create_channel',
  'rename_channel',
  'archive_channel',
  'stop_channel',
};

bool isSupportedFrbOp(String op) => supportedFrbOps.contains(op);

/// What a device shows that the newest roster does not list.
const notInNetwork =
    'This device is not in the network any more. What is saved here stays.';

/// What a window shows. Two windows of one chat are different windows.
typedef WindowAddress = ({String chatIdHex, FeatureDto feature, String? item});

WindowAddress _addressOf(WindowDto w) =>
    (chatIdHex: w.chatIdHex, feature: w.feature, item: w.item);

WindowAddress _messagesOf(String chatIdHex) =>
    (chatIdHex: chatIdHex, feature: FeatureDto.chat, item: null);

/// Whole-window view state for one visible chat (`V1`: replaced whole on every frame).
class ChatWindowState {
  /// [uiChat] gives a chat's id in the screens.
  ChatWindowState(WindowDto window, String Function(String hex) uiChat)
    : this._(window, window, [
        for (final r in window.rows!) itemOf(window.feature, r),
      ], uiChat);

  ChatWindowState._(
    this.window,
    this.loaded,
    this.items,
    String Function(String hex) uiChat,
  ) : rows = List.unmodifiable([
        for (final i in items) ?_rowOf(i, uiChat(window.chatIdHex), uiChat),
      ]);

  /// The window could not be read, or not yet. What was there before stays,
  /// also when this window begins at another place.
  ChatWindowState.kept(this.window, ChatWindowState before)
    : loaded = before.loaded,
      items = before.items,
      rows = before.rows;

  /// The same rows as before. They stay the same objects too, as screens that
  /// show only them need not be drawn again.
  ChatWindowState.same(this.window, ChatWindowState before)
    : loaded = window,
      items = before.items,
      rows = before.rows;

  final WindowDto window;

  /// The answer that brought the rows.
  final WindowDto loaded;
  final List<Item> items;
  final List<Row> rows;

  /// The newest rows of a chat can be there long before all others.
  String? get error => rows.isNotEmpty && _prepares(window.status)
      ? null
      : _problem(window.status);
}

/// The core still brings the chat into the form of this version, or tries to.
bool _prepares(StatusDto status) =>
    status.state == StateDto.preparing || status.state == StateDto.stalled;

/// Why a chat or window cannot be shown now, for people.
String? _problem(StatusDto status) {
  final progress = 'Preparing chat (${status.done} of ${status.total})';
  return switch (status.state) {
    StateDto.ready => null,
    StateDto.preparing => progress,
    StateDto.stalled => '$progress: ${status.text}',
    StateDto.noAccess => 'no access',
    StateDto.failed => status.text,
    StateDto.badPosition => 'unknown position',
  };
}

const _features = {
  'replies': true,
  'native_channels': true,
  'chat_windows': true,
  'chat_flags': true,
  'private_chats': true,
  'changes_posts': true,
  'polls': true,
  'answers_actions': true,
  'finds_messages': true,
  'account_setup': false,
};

/// Pure adapter phase (Bar (a)/(d): explicit exhaustive state machine).
enum FrbAdapterPhase { live, closed }

/// Pure view-model state translating the session's frames into the frozen
/// `3ea332b6` UI's `Snapshot` stream.
/// Holds NO message ID lookup tables (`V3`): a message's ID is its item key.
class FrbAdapterState {
  const FrbAdapterState({
    required this.phase,
    required this.rev,
    required this.showNumber,
    required this.lastDeliveredShowNumber,
    required this.lastStateRev,
    required this.defaultChatIdHex,
    required this.localEndpoint,
    required this.networkIdHex,
    required this.lastSnapshot,
    required this.extensions,
    required this.windows,
  });

  factory FrbAdapterState.initial({
    required String defaultChatIdHex,
    required String localEndpoint,
    required String networkIdHex,
  }) => FrbAdapterState(
    phase: FrbAdapterPhase.live,
    rev: 0,
    showNumber: BigInt.zero,
    lastDeliveredShowNumber: BigInt.zero,
    lastStateRev: BigInt.zero,
    defaultChatIdHex: defaultChatIdHex,
    localEndpoint: localEndpoint,
    networkIdHex: networkIdHex,
    lastSnapshot: Snapshot(
      rev: 0,
      online: false,
      chats: const [generalChannel],
      rows: const [],
      defaultChat: generalChannel.id,
      localEndpoint: localEndpoint,
      networkId: networkIdHex,
      reactions: true,
      extensions: _features,
    ),
    extensions: _features,
    windows: const {},
  );

  final FrbAdapterPhase phase;
  final int rev;
  final BigInt showNumber;
  final BigInt lastDeliveredShowNumber;
  final BigInt lastStateRev;
  final String defaultChatIdHex;
  final String localEndpoint;
  final String networkIdHex;
  final Snapshot lastSnapshot;
  final Map<String, Object?> extensions;
  final Map<WindowAddress, ChatWindowState> windows;

  /// Map a frozen-UI chat ID to the backend's 32-byte hex AudienceId.
  String toBackendChatId(String uiChatId) => uiChatId == generalChannel.id
      ? defaultChatIdHex
      : nativeChannelKey(uiChatId) ?? uiChatId;

  /// Map a backend 32-byte hex AudienceId to the frozen-UI chat ID.
  String toUiChatId(String backendChatIdHex) =>
      _uiChatId(backendChatIdHex, defaultChatIdHex);

  ChatWindowState? chatWindow(String chatIdOrUiChat) =>
      windows[_messagesOf(toBackendChatId(chatIdOrUiChat))];
}

/// The first byte of an AudienceId is its kind, and 0 is a channel. Private
/// chats keep the plain ID.
String _uiChatId(String hex, String defaultHex) => hex == defaultHex
    ? generalChannel.id
    : hex.startsWith('00')
    ? nativeChannelId(hex)
    : hex;

sealed class FrbAdapterEvent {
  const FrbAdapterEvent();
}

/// The answer to a command. It goes out with the state.
sealed class CommandEvent extends FrbAdapterEvent {
  const CommandEvent();
}

/// Announces that Dart sent `show(showNumber, …)` so any stale frame
/// carrying a lower `showNumber` is dropped immediately (`V1`).
final class ShowRequested extends FrbAdapterEvent {
  const ShowRequested(this.showNumber);
  final BigInt showNumber;
}

/// A frame, whole: Rust leaves out what is the same as in the frame [before].
final class SessionFrameReceived extends FrbAdapterEvent {
  SessionFrameReceived(
    SessionFrameDto frame, [
    SessionFrameReceived? before,
    Map<int, int> chosen = const {},
  ]) : frame = _whole(frame, before?.frame),
       chosen = Map.of(chosen);
  final SessionFrameDto frame;

  /// Numbers of outstanding adds, by request.
  final Map<int, int> chosen;
}

Map<int, ChosenFile> _choices(
  Map<int, int> chosen,
  List<ReadingFileDto> reading,
) {
  if (chosen.isEmpty) return const {};
  final progress = {for (final file in reading) file.number: file};
  ChosenFile choice(int number) {
    final file = progress[number];
    return (
      number: number,
      percent: file == null || file.size == BigInt.zero
          ? null
          : (file.done * BigInt.from(100) ~/ file.size).toInt(),
      mayHavePlace: file?.mayHavePlace ?? false,
    );
  }

  return Map.unmodifiable({
    for (final MapEntry(key: seq, value: number) in chosen.entries)
      seq: choice(number),
  });
}

/// Everything that a frame may leave out is taken over here and nowhere else,
/// before anybody decides whether the frame is shown. Rust counts it as taken
/// in any case and does not say it again.
SessionFrameDto _whole(SessionFrameDto now, SessionFrameDto? before) =>
    SessionFrameDto(
      number: now.number,
      extensionRuns: [
        for (final frame in now.extensionRuns)
          if (frame.run != null)
            frame
          else
            before!.extensionRuns.singleWhere(
              (old) =>
                  old.instance == frame.instance &&
                  old.revision == frame.revision,
            ),
      ],
      showNumber: now.showNumber,
      stateRev: now.stateRev,
      mentionHistory: now.mentionHistory,
      mentionMarks: now.mentionMarks,
      channels: now.channels,
      alerts: now.alerts,
      writerNames: now.writerNames ?? before?.writerNames,
      files: now.files ?? before!.files,
      reading: now.reading,
      folders: now.folders ?? before!.folders,
      folderViews: [
        for (final view in now.folderViews)
          FolderViewDto(
            key: view.key,
            answer:
                view.answer ??
                before!.folderViews
                    .singleWhere((old) => old.key == view.key)
                    .answer,
          ),
      ],
      windows: [
        for (final w in now.windows)
          WindowDto(
            chatIdHex: w.chatIdHex,
            feature: w.feature,
            item: w.item,
            limit: w.limit,
            status: w.status,
            at: w.at,
            older: w.older,
            hasOlder: w.hasOlder,
            hasNewer: w.hasNewer,
            arrival: w.arrival,
            rows:
                w.rows ??
                before!.windows
                    .singleWhere((old) => _addressOf(old) == _addressOf(w))
                    .rows,
          ),
      ],
    );

final class CommandAnswered extends CommandEvent {
  const CommandAnswered(
    this.seq, {
    this.dmRecovery,
    this.leave,
    this.waitingFile,
    this.placeDataStays = false,
    this.createdChannel,
  });
  final int seq;

  /// See [Snapshot.waitingFile].
  final int? waitingFile;

  /// See [Snapshot.placeDataStays].
  final bool placeDataStays;

  /// Its AudienceId.
  final String? createdChannel;
  final DmRecoveryReportDto? dmRecovery;
  final (String, DmLeftDto)? leave;
}

/// A message that waits for its files.
class _Sending {
  _Sending(this.chat);
  final String chat;
  final _takenBack = Completer<void>(), _goes = Completer<void>();

  Future<void> get takenBack => _takenBack.future;
  bool get isTakenBack => _takenBack.isCompleted;
  void takeBack() => _end(_takenBack);

  /// Without waiting for the disk any longer.
  Future<void> get goes => _goes.future;
  void goNow() => _end(_goes);

  static void _end(Completer<void> wait) {
    if (!wait.isCompleted) wait.complete();
  }
}

final class CommandFailed extends CommandEvent {
  const CommandFailed(
    this.seq,
    this.error, {
    this.refused = false,
    this.alreadySent,
    this.kind,
  });
  final int seq;
  final String error;

  /// See [Snapshot.refused].
  final bool refused;

  /// See [Snapshot.alreadySent].
  final String? alreadySent;

  /// See [Snapshot.errorKind].
  final String? kind;
}

final class UnsupportedCommand extends CommandEvent {
  const UnsupportedCommand(this.seq, this.op);
  final int seq;
  final String op;
}

final class AdapterClosed extends FrbAdapterEvent {
  const AdapterClosed();
}

/// The screens know one window per chat, of its messages.
Iterable<ChatWindowState> _messageWindows(
  Map<WindowAddress, ChatWindowState> windows,
) => [
  for (final MapEntry(:key, :value) in windows.entries)
    if (key == _messagesOf(key.chatIdHex)) value,
];

Map<String, Object?> _withTimelineBounds(
  Map<String, Object?> baseExtensions,
  Map<WindowAddress, ChatWindowState> windows,
  String Function(String) toUiChatId,
) {
  if (windows.isEmpty) return baseExtensions;
  final bounds = <String, Map<String, Object?>>{
    for (final shown in _messageWindows(windows))
      toUiChatId(shown.window.chatIdHex): {
        'at': ?shown.window.at,
        'limit': shown.window.limit,
        'arrival': shown.loaded.arrival,
        'older': shown.loaded.older,
        'has_older': shown.loaded.hasOlder,
        'has_newer': shown.loaded.hasNewer,
        ...switch (shown.window.status) {
          StatusDto(state: StateDto.badPosition) => {'bad_place': true},
          StatusDto(state: StateDto.failed, :final text) => {'failure': text},
          final status when _prepares(status) => {
            'prepared': status.total == BigInt.zero
                ? 0.0
                : status.done / status.total,
            'stopped': ?status.text,
          },
          _ => const {},
        },
      },
  };
  return Map<String, Object?>.unmodifiable({
    ...baseExtensions,
    'timeline_bounds': bounds,
  });
}

/// One item of a window. The head means the same for every feature.
sealed class Item {
  const Item(this.head);
  final ItemRowDto head;
}

final class ChatItem extends Item {
  const ChatItem(super.head, this.body);
  final ChatBodyDto body;
}

final class NoteItem extends Item {
  const NoteItem(super.head, this.body);
  final NoteBodyDto body;
}

final class SettingItem extends Item {
  const SettingItem(super.head, this.body);
  final SettingBodyDto body;
}

/// A damaged entry, or one that only a later version knows.
final class NotShownItem extends Item {
  const NotShownItem(super.head);
}

/// Rust fills the field of the window's feature if the row can be shown.
Item itemOf(FeatureDto feature, ItemRowDto row) => switch (row.status) {
  RowStatusDto.damaged || RowStatusDto.unsupported => NotShownItem(row),
  RowStatusDto.shown || RowStatusDto.deleted => switch (feature) {
    FeatureDto.chat => ChatItem(row, row.body.chat!),
    FeatureDto.notes => NoteItem(row, row.body.note!),
    FeatureDto.personal => SettingItem(row, row.body.setting!),
    FeatureDto.folders => throw StateError('folders have no rows'),
  },
};

NamedFile _named(FileRefDto file) => NamedFile(
  hash: file.hashHex,
  size: file.size.toInt(),
  name: file.name,
  width: file.width,
  height: file.height,
);

FileRefDto _reference(NamedFile file) => FileRefDto(
  hashHex: file.hash,
  size: BigInt.from(file.size),
  name: file.name,
  width: file.width,
  height: file.height,
);

List<FileUse> _filesOf(List<FileDto> files, String Function(String) chat) =>
    List.unmodifiable([
      for (final f in files) fileUse(f, chat(f.key.chatIdHex)),
    ]);

String _itemOf(FeatureDto feature, String item) =>
    feature == FeatureDto.folders ? '$inFolder$item' : item;

/// How it stands with a file, as the screens show it.
FileUse fileUse(FileDto f, String chat) => FileUse(
  chat: chat,
  item: _itemOf(f.key.feature, f.key.item),
  part: f.key.part_,
  file: _named(f.file),
  state: switch (f.state) {
    FileStateDto.draft => FileUseState.draft,
    FileStateDto.fetching => FileUseState.fetching,
    FileStateDto.waiting => FileUseState.waiting,
    FileStateDto.nobodyHasIt => FileUseState.nobodyHasIt,
    FileStateDto.nobodyOnline => FileUseState.nobodyOnline,
    FileStateDto.mismatch => FileUseState.mismatch,
    FileStateDto.storeFault => FileUseState.storeFault,
    FileStateDto.here => FileUseState.here,
    FileStateDto.saving => FileUseState.saving,
    FileStateDto.cannotSave => FileUseState.cannotSave,
    FileStateDto.notThere => FileUseState.notThere,
    FileStateDto.saved => FileUseState.saved,
    FileStateDto.noAccess => FileUseState.noAccess,
    FileStateDto.unreadable => FileUseState.unreadable,
    FileStateDto.nobodyLeft => FileUseState.nobodyLeft,
    FileStateDto.makingRoom => FileUseState.makingRoom,
    FileStateDto.noRoom => FileUseState.noRoom,
    FileStateDto.waitingForDisk => FileUseState.waitingForDisk,
    FileStateDto.onlyHere => FileUseState.onlyHere,
    FileStateDto.moved => FileUseState.moved,
    FileStateDto.diskAway => FileUseState.diskAway,
  },
  done: f.done.toInt(),
  from: f.from,
  reason: f.reason,
  savedPath: f.savedPath,
  originalKnown: f.originalKnown,
  placeData: switch (f.placeData) {
    null => null,
    PlaceDataDto.removed => PlaceData.removed,
    PlaceDataDto.kept => PlaceData.kept,
    PlaceDataDto.unknown => PlaceData.unknown,
  },
);

/// Where files go that the person asks for.
String _downloads() {
  final env = Platform.environment;
  final home = env[Platform.isWindows ? 'USERPROFILE' : 'HOME'];
  if (home == null || home.isEmpty) {
    throw const CoreFailure('Lalia does not know your home folder.');
  }
  return [home, 'Downloads', 'Lalia'].join(Platform.pathSeparator);
}

// The same public key representation as the signed installation header.
String _publisher(List<int> package) {
  const kind = 'ssh-ed25519';
  final key = [
    0,
    0,
    0,
    kind.length,
    ...kind.codeUnits,
    0,
    0,
    0,
    32,
    ...package.take(32),
  ];
  return '$kind ${base64Encode(key)}';
}

/// The chat screens have no rows for notes, settings and folders.
Row? _rowOf(
  Item item,
  String chat,
  String Function(String hex) uiChat, {
  bool search = false,
}) => switch (item) {
  NoteItem() || SettingItem() => null,
  NotShownItem(:final head) => Row(
    chat: chat,
    id: head.id,
    author: '',
    text: '',
    ts: head.place.toInt(),
    place: head.at,
    status: 'received',
    gap: head.status.name,
  ),
  ChatItem(:final head, :final body) => Row(
    chat: chat,
    id: (head.clientId ?? '').isEmpty ? head.id : head.clientId!,
    eventId: head.id,
    author: head.mine ? localMember : head.authorDeviceHex,
    text: body.text,
    channels: {for (final c in body.channels) c.sign: uiChat(c.chatIdHex)},
    replyEvent: body.replyTo,
    namesMe: body.namesMe,
    mentionedMemberIds: body.mentionedMemberIds,
    mentionVersion: body.mentionVersion?.toInt(),
    answersMe: body.answersMe,
    // The author's own clock. The order comes from `place` alone.
    ts: body.postedMs.toInt(),
    place: head.at,
    edited: body.edited,
    newer: body.newer,
    textNewer: body.textNewer,
    canErase: body.canErase && head.mine,
    commandPackage: switch (body.commandPackage) {
      final bytes? when !search && !body.edited && bytes.length > 32 => (
        name: String.fromCharCodes(bytes.skip(32)),
        publisher: _publisher(bytes),
      ),
      _ => null,
    },
    outside: switch (body.outside) {
      final o? => Outside(
        writerId: o.writerId,
        name: o.name,
        program: o.program,
        event: o.event,
        words: o.words,
        stickers: o.stickers,
        files: o.files,
        title: o.title,
      ),
      null => null,
    },
    files: [for (final f in body.files) _named(f)],
    gap: head.status == RowStatusDto.deleted ? 'deleted' : null,
    status: switch (head.delivered) {
      true => 'sent',
      false => 'sending',
      null => head.mine ? 'checking' : 'received',
    },
    peer: head.delivered == true,
    reactions: {
      for (final rx in body.reactions)
        rx.emoji: Reaction(
          members: [
            for (final ep in rx.memberEndpoints)
              ep == 'local' ? localMember : ep,
          ],
          pending: false,
        ),
    },
    poll: switch (body.poll) {
      final poll? => Poll(
        choices: poll.choices,
        most: poll.most,
        votes: {
          for (final vote in poll.votes)
            vote.memberEndpoint == 'local' ? localMember : vote.memberEndpoint:
                vote.choices,
        },
        closed: poll.closed,
        seen: poll.seen,
        newer: poll.newer,
      ),
      null => null,
    },
  ),
};

/// Pure exhaustive reducer over `FrbAdapterPhase × FrbAdapterEvent` (zero wildcards).
(FrbAdapterState, Snapshot?) stepFrbAdapter(
  FrbAdapterState state,
  FrbAdapterEvent event,
) => switch ((state.phase, event)) {
  (FrbAdapterPhase.closed, ShowRequested()) ||
  (FrbAdapterPhase.closed, SessionFrameReceived()) ||
  (FrbAdapterPhase.closed, CommandAnswered()) ||
  (FrbAdapterPhase.closed, CommandFailed()) ||
  (FrbAdapterPhase.closed, UnsupportedCommand()) ||
  (FrbAdapterPhase.closed, AdapterClosed()) => (state, null),

  (FrbAdapterPhase.live, AdapterClosed()) => (
    FrbAdapterState(
      phase: FrbAdapterPhase.closed,
      rev: state.rev,
      showNumber: state.showNumber,
      lastDeliveredShowNumber: state.lastDeliveredShowNumber,
      lastStateRev: state.lastStateRev,
      defaultChatIdHex: state.defaultChatIdHex,
      localEndpoint: state.localEndpoint,
      networkIdHex: state.networkIdHex,
      lastSnapshot: state.lastSnapshot,
      extensions: state.extensions,
      windows: state.windows,
    ),
    null,
  ),

  (FrbAdapterPhase.live, ShowRequested(:final showNumber)) =>
    showNumber <= state.showNumber
        ? (state, null)
        : (
            FrbAdapterState(
              phase: FrbAdapterPhase.live,
              rev: state.rev,
              showNumber: showNumber,
              lastDeliveredShowNumber: state.lastDeliveredShowNumber,
              lastStateRev: state.lastStateRev,
              defaultChatIdHex: state.defaultChatIdHex,
              localEndpoint: state.localEndpoint,
              networkIdHex: state.networkIdHex,
              lastSnapshot: state.lastSnapshot,
              extensions: state.extensions,
              windows: state.windows,
            ),
            null,
          ),

  (FrbAdapterPhase.live, SessionFrameReceived(:final frame, :final chosen)) =>
    () {
      // V1: Drop any frame belonging to a superseded older `show_number`!
      if (frame.showNumber < state.showNumber) {
        return (state, null);
      }
      final nextRev = state.rev + 1;
      final dto = frame.channels;
      final defaultHex = dto.defaultChatIdHex.isEmpty
          ? state.defaultChatIdHex
          : dto.defaultChatIdHex;
      String mapChat(String hex) => _uiChatId(hex, defaultHex);

      final chats = <Chat>[
        for (final c in dto.channels)
          Chat(
            id: mapChat(c.idHex),
            name: c.name,
            kind: c.kind,
            person: c.personHex,
            encrypted: true,
            ownAlert: alertLevelFrom(c.ownAlert?.name),
            alert: alertLevelFrom(c.alert?.name),
            dimmed: c.dimmed,
            needsNewer: c.needsNewer,
            newestMessage: c.newestMessage,
            empty: c.empty,
            archived: c.archived,
            unread: c.unreadCount,
          ),
      ];
      final pendingReshares = [
        for (final p in dto.pendingReaders)
          {
            'dm_id': p.audienceIdHex,
            'target_device': p.deviceHex,
            'member': p.name,
          },
      ];
      final networkNames = Map<String, NetworkName>.unmodifiable({
        for (final n in dto.networkNames)
          n.deviceHex: NetworkName.fromJson({
            'account': n.memberIdHex,
            if (n.displayName != null) 'self_name': n.displayName,
          }),
      });
      final networkMembers = Map<String, String>.unmodifiable({
        for (final n in dto.networkNames)
          if (n.active) n.deviceHex: n.memberIdHex,
      });
      final routes = Map<String, PeerRoute>.unmodifiable({
        for (final rt in dto.routes)
          rt.deviceHex: PeerRoute.fromJson({
            'status': rt.status,
            'path': rt.path,
          }),
      });
      final windows = Map<WindowAddress, ChatWindowState>.unmodifiable({
        for (final w in frame.windows)
          _addressOf(w): switch (state.windows[_addressOf(w)]) {
            final before?
                when w.status.state == StateDto.failed ||
                    _prepares(w.status) && w.at != null =>
              ChatWindowState.kept(w, before),
            final before?
                when identical(w.rows, before.loaded.rows) &&
                    defaultHex == state.defaultChatIdHex =>
              ChatWindowState.same(w, before),
            _ => ChatWindowState(w, mapChat),
          },
      });
      final preparingChats = Map<String, String>.unmodifiable({
        for (final c in dto.channels) mapChat(c.idHex): ?_problem(c.status),
      });
      final baseExtensions = Map<String, Object?>.unmodifiable({
        ..._features,
        'mention_revision': frame.stateRev.toInt(),
        'mention_history': frame.mentionHistory.toInt(),
        'mention_marks': frame.mentionMarks.toInt(),
        'discord_me': dto.discordMe,
        'denied_chats': [
          for (final c in dto.channels)
            if (c.status.state == StateDto.noAccess) mapChat(c.idHex),
        ],
        if (frame.writerNames case final names? when names.isNotEmpty)
          'writer_names': Map<String, String?>.unmodifiable({
            for (final answer in names) answer.writer: answer.name,
          }),
        'alerts': {
          'rings': frame.alerts.rings.toInt(),
          'chats': [
            for (final a in frame.alerts.chats)
              {
                'chat': mapChat(a.chatIdHex),
                'number': a.number,
                'count': a.count,
                'item': a.item,
                'author': a.authorDeviceHex,
                'outside': ?a.outsideName,
                'text': a.text,
                'channels': {
                  for (final c in a.channels) c.sign: mapChat(c.chatIdHex),
                },
              },
          ],
        },
        'channel_alert': dto.channelAlert?.name,
        if (dto.waitingForMarks) 'waiting_for_marks': true,
        if (dto.firstSync case final sync?)
          'first_sync': [sync.done, sync.total, sync.waiting],
        'edited_messages': {
          for (final MapEntry(key: address, value: window) in windows.entries)
            if (address.feature == FeatureDto.chat && address.item != null)
              if (window.items.isEmpty &&
                  !window.window.hasOlder &&
                  !window.window.hasNewer &&
                  window.window.status.state == StateDto.ready)
                mapChat(address.chatIdHex): {
                  'msg': address.item,
                  'text': '',
                  'deleted': true,
                }
              else
                for (final row in window.rows)
                  if (row.gap != 'damaged')
                    row.chat: {
                      'msg': address.item,
                      'text': row.text,
                      'deleted': row.gap == 'deleted',
                    },
        },
        'manages_channels': dto.canManageChannels,
        'renames_channels': dto.canRenameChannels,
        if (dto.relayRefusals > 0) 'relay_refusals': dto.relayRefusals,
        if (dto.damagedChats > 0) 'damaged_chats': dto.damagedChats,
        'messages_waiting': [
          for (final w in dto.waiting)
            {
              'chat': mapChat(w.audienceIdHex),
              'device': w.deviceHex,
              'name': w.name,
            },
        ],
        'unconfirmed': {
          for (final c in dto.channels)
            mapChat(c.idHex): {
              'live': c.unconfirmed.toInt(),
              'at_leave': ?c.unconfirmedAtLeave?.toInt(),
            },
        },
        if (pendingReshares.isNotEmpty) 'pending_dm_reshares': pendingReshares,
        if (preparingChats.isNotEmpty) 'preparing_chats': preparingChats,
      });
      final snapExtensions = _withTimelineBounds(
        baseExtensions,
        windows,
        mapChat,
      );
      final snap = Snapshot(
        rev: nextRev,
        online: dto.online,
        storageError: dto.lastError,
        reactions: true,
        chats: chats.isEmpty ? const [generalChannel] : chats,
        rows: [for (final w in _messageWindows(windows)) ...w.rows],
        defaultChat: generalChannel.id,
        localEndpoint: dto.localEndpoint,
        networkId: dto.networkIdHex,
        networkNames: networkNames,
        networkMembers: networkMembers,
        devices: [
          for (final n in dto.networkNames)
            NetworkDevice(
              id: n.deviceHex,
              code: n.code,
              member: n.memberIdHex,
              active: n.active && n.memberActive,
              here: n.memberActive,
              keepsFiles: n.keepsFiles,
              confirmed: n.confirmed,
              approvedBy: n.approvedByHex,
              name: n.displayName,
              founder: n.founder,
              manages: n.manages,
              admin: n.admin,
              removable: n.canRemove,
              adminSettable: n.canSetAdmin,
            ),
        ],
        networkReadOnly: networkMembers.containsKey(dto.localEndpoint)
            ? null
            : notInNetwork,
        routes: routes,
        fileUses: _filesOf(frame.files!, mapChat),
        chosenFiles: _choices(chosen, frame.reading),
        extensions: snapExtensions,
      );
      final nextState = FrbAdapterState(
        phase: FrbAdapterPhase.live,
        rev: nextRev,
        showNumber: frame.showNumber > state.showNumber
            ? frame.showNumber
            : state.showNumber,
        lastDeliveredShowNumber: frame.showNumber,
        lastStateRev: frame.stateRev > state.lastStateRev
            ? frame.stateRev
            : state.lastStateRev,
        defaultChatIdHex: defaultHex,
        localEndpoint: dto.localEndpoint,
        networkIdHex: dto.networkIdHex,
        lastSnapshot: snap,
        extensions: baseExtensions,
        windows: windows,
      );
      return (nextState, snap);
    }(),

  (
    FrbAdapterPhase.live,
    CommandAnswered(
      :final seq,
      :final dmRecovery,
      :final leave,
      :final waitingFile,
      :final placeDataStays,
      :final createdChannel,
    ),
  ) =>
    () {
      final nextRev = state.rev + 1;
      final base = state.lastSnapshot;
      final baseExt = _withTimelineBounds(
        state.extensions,
        state.windows,
        state.toUiChatId,
      );
      final snap = Snapshot(
        rev: nextRev,
        seq: seq,
        storageError: base.storageError,
        online: base.online,
        reactions: base.reactions,
        chats: base.chats,
        rows: base.rows,
        defaultChat: base.defaultChat,
        localEndpoint: base.localEndpoint,
        networkId: base.networkId,
        networkNames: base.networkNames,
        networkMembers: base.networkMembers,
        devices: base.devices,
        networkReadOnly: base.networkReadOnly,
        routes: base.routes,
        fileUses: base.fileUses,
        chosenFiles: base.chosenFiles,
        extensions: {
          ...baseExt,
          'waiting_file': ?waitingFile,
          if (placeDataStays) 'place_data_stays': true,
          if (createdChannel != null)
            'created_channel': state.toUiChatId(createdChannel),
          if (leave case (final chat, final receipt))
            'dm_left': {
              'chat': chat,
              'record_id': receipt.recordIdHex,
              'unconfirmed_at_leave': receipt.unconfirmedAtLeave.toInt(),
            },
          if (dmRecovery != null)
            'dm_recovery': {
              'installed': dmRecovery.installed.toInt(),
              'already_present': dmRecovery.alreadyPresent.toInt(),
              'unavailable': dmRecovery.unavailable.toInt(),
              'recovery': dmRecovery.recovery.name,
              'stopped': ?dmRecovery.stopped?.name,
              'all_chats_checked':
                  dmRecovery.recovery == RecoveryStatusDto.complete &&
                  dmRecovery.stopped == null,
              'chats': {
                for (final dm in dmRecovery.chats)
                  dm.dmIdHex: {
                    'installed': dm.installed.toInt(),
                    'already_present': dm.alreadyPresent.toInt(),
                    'unreadable_wrap': dm.unreadableWrap,
                  },
              },
            },
        },
      );
      final nextState = FrbAdapterState(
        phase: FrbAdapterPhase.live,
        rev: nextRev,
        showNumber: state.showNumber,
        lastDeliveredShowNumber: state.lastDeliveredShowNumber,
        lastStateRev: state.lastStateRev,
        defaultChatIdHex: state.defaultChatIdHex,
        localEndpoint: state.localEndpoint,
        networkIdHex: state.networkIdHex,
        lastSnapshot: snap,
        extensions: state.extensions,
        windows: state.windows,
      );
      return (nextState, snap);
    }(),

  (
    FrbAdapterPhase.live,
    CommandFailed(
      :final seq,
      :final error,
      :final refused,
      :final alreadySent,
      :final kind,
    ),
  ) =>
    _failSnapshot(
      state,
      seq,
      error,
      refused: refused,
      alreadySent: alreadySent,
      kind: kind,
    ),

  (FrbAdapterPhase.live, UnsupportedCommand(:final seq, :final op)) =>
    _failSnapshot(state, seq, 'not available yet: $op'),
};

(FrbAdapterState, Snapshot) _failSnapshot(
  FrbAdapterState state,
  int seq,
  String error, {
  bool refused = false,
  String? alreadySent,
  String? kind,
}) {
  final nextRev = state.rev + 1;
  final base = state.lastSnapshot;
  final snap = Snapshot(
    rev: nextRev,
    seq: seq,
    error: error,
    errorKind: kind,
    storageError: base.storageError,
    online: base.online,
    reactions: base.reactions,
    chats: base.chats,
    rows: base.rows,
    defaultChat: base.defaultChat,
    localEndpoint: base.localEndpoint,
    networkId: base.networkId,
    networkNames: base.networkNames,
    networkMembers: base.networkMembers,
    devices: base.devices,
    networkReadOnly: base.networkReadOnly,
    routes: base.routes,
    fileUses: base.fileUses,
    chosenFiles: base.chosenFiles,
    extensions: {
      ..._withTimelineBounds(state.extensions, state.windows, state.toUiChatId),
      if (refused) 'refused': true,
      'already_sent': ?alreadySent,
    },
  );
  final nextState = FrbAdapterState(
    phase: FrbAdapterPhase.live,
    rev: nextRev,
    showNumber: state.showNumber,
    lastDeliveredShowNumber: state.lastDeliveredShowNumber,
    lastStateRev: state.lastStateRev,
    defaultChatIdHex: state.defaultChatIdHex,
    localEndpoint: state.localEndpoint,
    networkIdHex: state.networkIdHex,
    lastSnapshot: snap,
    extensions: state.extensions,
    windows: state.windows,
  );
  return (nextState, snap);
}

/// Said when the service has not heard of a change of a channel.
const offline = 'Changing a channel needs the internet. Nothing was changed.';

/// Said when the change ended without an answer.
const unconfirmed = 'Lalia could not tell whether this worked. Try again.';

/// Why the service refused a change of a channel that this device, with the
/// newest roster, would allow: it was deployed with other rules.
String _byService(String word) => switch (word) {
  'not_allowed' =>
    'For now the sign-in service lets only the founder and the admins of the '
        'network change this. Nothing was changed.',
  'channel_name' =>
    'The sign-in service does not take this name yet. Nothing was changed. '
        'Try another one.',
  _ => unknownRefusal(word),
};

/// The node words every refusal for the person.
CommandFailed refusedCommand(int seq, AnswerDto answer) => CommandFailed(
  seq,
  answer.reason,
  refused: true,
  alreadySent: answer.refusal == RefusalKindDto.conflict
      ? answer.item ?? ''
      : null,
  kind: answer.refusal == RefusalKindDto.changed ? editedMeanwhile : null,
);

Future<void>? _rustInitFuture;

// Profile selection is synchronous and precedes both the log and RustLib.init.
final _privateProfiles = DynamicLibrary.open(_resolveApiLibraryPath()!)
    .lookupFunction<
      Int32 Function(Pointer<Utf16>, Size),
      int Function(Pointer<Utf16>, int)
    >('lalia_private_profiles');

bool prepareWindowsProfiles(String local) {
  try {
    return using((arena) {
      final path = local.toNativeUtf16(allocator: arena);
      return _privateProfiles(path, local.length) == 1;
    });
  } on Object {
    return false;
  }
}

String? _resolveApiLibraryPath() {
  final env = Platform.environment['LALIA_API_LIB'];
  if (env != null && File(env).existsSync()) return env;
  final exeDir = File(Platform.resolvedExecutable).parent.path;
  final (name, bundled) = switch (Platform.operatingSystem) {
    'windows' => ('lalia_api.dll', exeDir),
    'macos' => ('liblalia_api.dylib', '$exeDir/../Frameworks'),
    _ => ('liblalia_api.so', '$exeDir/lib'),
  };
  final candidates = [
    '$bundled/$name',
    '$exeDir/$name',
    '../target/debug/$name',
    '../target/release/$name',
    'target/debug/$name',
  ];
  for (final p in candidates) {
    if (File(p).existsSync()) return File(p).absolute.path;
  }
  return null;
}

Future<void> ensureFrbInitialized({ExternalLibrary? externalLibrary}) async {
  // While our own start is going on, `initialized` can be true too early.
  if (_rustInitFuture == null && RustLib.instance.initialized) return;
  await (_rustInitFuture ??= () async {
    if (externalLibrary != null) {
      await RustLib.init(externalLibrary: externalLibrary);
      return;
    }
    final libPath = _resolveApiLibraryPath();
    if (libPath != null) {
      await RustLib.init(externalLibrary: ExternalLibrary.open(libPath));
    } else {
      await RustLib.init();
    }
  }());
}

typedef _Wish = ({int limit, String? at});

class _FrameWaiter {
  _FrameWaiter(this.predicate);
  final bool Function(FrbAdapterState) predicate;
  final Completer<void> completer = Completer<void>();
}

/// A core whose app can load a new version of itself.
abstract interface class Updating implements Core {
  Future<Updates?>? get updates;

  /// "Restart now" was clicked, and nobody has answered the exit yet.
  Updates? restarting;
}

/// Non-visual Doc 2 `Core` adapter speaking in-process `flutter_rust_bridge` to
/// `lalia-api` / `lalia-node` by reading one frame after the other
/// without touching any widget in `app/lib/ui/`.
class FrbCore
    implements
        Updating,
        DraftStore,
        ExtensionHost,
        PictureStore,
        PostedFiles,
        FilmStore,
        SubtitleStore,
        FileRoom,
        NotesCore,
        NoteIo,
        VoiceCore,
        SearchingCore,
        MentionsCore,
        WriterNames,
        FolderStore {
  FrbCore._(this.dataDir, this.opened, {int limit = 200, this.downloads})
    : _defaultLimit = limit,
      _state = FrbAdapterState.initial(
        defaultChatIdHex: opened.defaultChatIdHex,
        localEndpoint: opened.localEndpoint,
        networkIdHex: opened.networkIdHex,
      ) {
    if (opened.defaultChatIdHex.isNotEmpty) {
      _wishes[_messagesOf(opened.defaultChatIdHex)] = _newest;
    }
    _reading = (frames: _read().catchError(_failed), voice: _readVoice());
    _show();
    final ready = _foldersReady().then<void>((_) {}, onError: _logged);
    _showing = Future.wait([_showing, ready]);
  }

  /// Any fault here is a bug, and nothing can go on after it. Its own words
  /// are not for the person.
  void _failed(Object error, StackTrace trace) {
    stderr.writeln('Lalia: $error\n$trace');
    final said = switch (error) {
      SessionEndDto.databaseUnreadable ||
      SessionEndDto.founderUnreadable => LockedCore(
        dataDir,
        damage: error == SessionEndDto.founderUnreadable
            ? Damage.founder
            : Damage.database,
        wasOpen: true,
      ),
      _ => 'Lalia has to be started again.',
    };
    _fault ??= (said, trace);
    for (final sending in _sending.values) {
      sending.takeBack();
    }
    _out.addError(said, trace);
    _letGo();
  }

  /// Asks for one frame after the other until the session closes. Taking a
  /// frame comes first: Rust builds the next one on it, also if showing this
  /// one fails or a newer `show` has replaced it.
  Future<void> _read() async {
    var last = BigInt.zero;
    SessionFrameReceived? before;
    while (true) {
      final frame = await nextFrame(
        sessionId: opened.sessionId,
        lastNumber: last,
      );
      if (frame == null) {
        // Nobody here closed it, and nothing would ever be heard of it.
        if (_state.rev == 0 && _state.phase == FrbAdapterPhase.live) {
          throw StateError('The session ended before its first frame.');
        }
        return;
      }
      last = frame.number;
      final event = SessionFrameReceived(frame, before, _chosen);
      before = event;
      try {
        final chat = _state.defaultChatIdHex;
        _personalChatHex = frame.channels.personalChatIdHex;
        _apply(event);
        if (frame.showNumber >= _state.showNumber && _sending.isNotEmpty) {
          final listed = {for (final c in frame.channels.channels) c.idHex};
          for (final sending in _sending.values) {
            if (!listed.contains(sending.chat)) sending.takeBack();
          }
        }
        unawaited(_nameFilms());
        _followDefaultChat(chat);
        _showNotesOf(frame);
        _folders.value = event.frame.folders!;
        // An answer that this frame left out is still the same object.
        final answers = {
          for (final view in event.frame.folderViews) view.key: view.answer!,
        };
        if (!mapEquals(_folderAnswers.value, answers)) {
          _folderAnswers.value = answers;
        }
      } on Object catch (error, trace) {
        _failed(error, trace);
      }
    }
  }

  // It keeps what comes before the screens listen.
  late final _voice = StreamController<VoiceView>(
    onListen: () => unawaited(_findPictures()),
  );
  VoiceFrameDto? _voiceFrame;
  Completer<void>? _voiceAgain;
  final _runner = VoiceRunner();
  final _appSound = AppSound();
  bool _hasWorker = true;

  @override
  Stream<VoiceView> get voice => _voice.stream;

  /// As [_read], but for voice, which must not wait for a chat.
  Future<void> _readVoice() async {
    while (_state.phase != FrbAdapterPhase.closed) {
      try {
        await _followVoice();
        break;
      } on Object catch (error, trace) {
        // The end of the session waits for this loop, and nobody is left who
        // could ask for another try.
        if (_state.phase == FrbAdapterPhase.closed) break;
        _voiceFrame = null;
        _voice.addError(error, trace);
        final again = _voiceAgain = Completer<void>();
        try {
          // The microphone must not stay open unseen.
          doVoice(const LeaveVoice());
        } on Object {
          // The session has gone, and voice with it.
        }
        await again.future;
      }
    }
    unawaited(_voice.close());
  }

  /// Beside voice, which goes on whatever the runner answers.
  Future<void> _findPictures() async {
    try {
      pictures = await ChannelPictures.find(
        (device, stream) => streamFeed(
          sessionId: opened.sessionId,
          deviceHex: device,
          stream: stream,
        ),
      );
      // Without them the screens are right already.
      if (pictures != null) _showVoice();
    } on Object catch (error, trace) {
      // The log hears of it from here.
      FlutterError.reportError(
        FlutterErrorDetails(exception: error, stack: trace),
      );
    }
  }

  Future<void> _followVoice() async {
    var last = BigInt.zero;
    while (true) {
      final frame = await nextVoice(
        sessionId: opened.sessionId,
        lastNumber: last,
      );
      if (frame == null) return;
      last = frame.number;
      _voiceFrame = frame;
      _showVoice();
      unawaited(_nameFilms());
      _runner.follow(
        frame.mine?.join,
        session: opened.sessionId,
        refuse: (join) => refuseVoice(sessionId: opened.sessionId, join: join),
        // Before the core can say that the sound has ended.
        found: ({required hasWorker}) {
          if (hasWorker == _hasWorker) return;
          _hasWorker = hasWorker;
          _showVoice();
        },
      );
      _appSound.follow(
        frame.mine?.share?.sound,
        session: opened.sessionId,
        refuse: (number) =>
            refuseAppSound(sessionId: opened.sessionId, number: number),
      );
    }
  }

  void _readVoiceAgain() {
    _voiceAgain?.complete();
    _voiceAgain = null;
  }

  final _filmNames = <PostedFilm, String>{};

  PostedFilm _posted(String chatIdHex, FilmIdDto film) => (
    _state.toUiChatId(chatIdHex),
    _itemOf(film.feature, film.item),
    film.part_,
  );

  /// A room can be known before the message with its film, or the list of its
  /// folder.
  Future<void> _nameFilms() async {
    final frame = _voiceFrame;
    if (frame == null) return;
    final rooms = {
      if (frame.mine case MyVoiceDto(:final chatIdHex, film: final film?))
        _posted(chatIdHex, film.id),
      for (final VoicePlaceDto(:chatIdHex, :film) in frame.places)
        if (film != null) _posted(chatIdHex, film),
    };
    _filmNames.removeWhere((film, _) => !rooms.contains(film));
    for (final film in rooms) {
      if (_filmNames.containsKey(film)) continue;
      try {
        final name = await doFileName(
          sessionId: opened.sessionId,
          key: _fileKey(film),
        );
        if (name == null || !identical(frame, _voiceFrame)) continue;
        _filmNames[film] = name;
        _showVoice();
      } on Object catch (error) {
        // The next frame asks again.
        stderr.writeln('film name: $error');
      }
    }
  }

  void _showVoice() {
    final frame = _voiceFrame;
    if (frame == null || _voice.isClosed) return;
    final mine = frame.mine;
    _voice.add((
      mine: mine,
      place: mine == null || mine.film != null
          ? null
          : _state.toUiChatId(mine.chatIdHex),
      film: mine?.film == null ? null : _posted(mine!.chatIdHex, mine.film!.id),
      places: {
        for (final place in frame.places)
          if (place.film == null)
            _state.toUiChatId(place.chatIdHex): place.people,
      },
      films: {
        for (final place in frame.places)
          if (place.film case final film?)
            _posted(place.chatIdHex, film): place.people,
      },
      filmNames: Map.of(_filmNames),
      notice: frame.notice,
      way: frame.way,
      muted: frame.muted,
      hasWorker: _hasWorker,
    ));
  }

  @override
  PictureDevice? pictures;

  @override
  Future<List<ListedApp>?> soundApps({int? window}) =>
      AppSound.apps(window: window);

  @override
  void doVoice(VoiceDeed deed) {
    if (_state.phase == FrbAdapterPhase.closed) return;
    final id = opened.sessionId;
    switch (deed) {
      case JoinVoice(:final chat):
        doJoinVoice(sessionId: id, chatIdHex: _state.toBackendChatId(chat));
      case JoinFilm(:final film):
        final FileKeyDto(:chatIdHex, :feature, :item, :part_) = _fileKey(film);
        doJoinFilm(
          sessionId: id,
          chatIdHex: chatIdHex,
          film: FilmIdDto(feature: feature, item: item, part_: part_),
        );
      case PressFilm(
        :final join,
        :final playing,
        :final positionMs,
        :final atUs,
        :final speed,
      ):
        doPressFilm(
          sessionId: id,
          join: join,
          playing: playing,
          positionMs: positionMs,
          atUs: atUs,
          speedMilli: speed,
        );
      case SignFilm(:final join, :final sign, :final loaded):
        doSignFilm(sessionId: id, join: join, sign: sign, loaded: loaded);
      case LeaveVoice():
        doLeaveVoice(sessionId: id);
      case Talk(:final press, :final downUs):
        doTalk(
          sessionId: id,
          join: press.join,
          binding: BigInt.from(press.binding),
          source: press.source.index,
          press: BigInt.from(press.number),
          downUs: downUs,
        );
      case Hush(:final press):
        doHush(
          sessionId: id,
          join: press.join,
          binding: BigInt.from(press.binding),
          source: press.source.index,
          press: BigInt.from(press.number),
        );
      case MuteMic(:final join, :final on):
        doMuteMic(sessionId: id, join: join, muted: on);
      case ChooseWay(:final way):
        doChooseWay(sessionId: id, way: way);
      case SetVolume(:final member, :final percent):
        doSetVoiceVolume(sessionId: id, memberIdHex: member, percent: percent);
      case PlacePerson(:final member, :final degrees):
        doPlacePerson(sessionId: id, memberIdHex: member, degrees: degrees);
      case ResetPlaces():
        doResetPlaces(sessionId: id);
      case ShareScreen():
        doShareScreen(sessionId: id);
      case StopShare():
        doStopShare(sessionId: id);
      case ShareSound(:final app, :final picked):
        doShareSound(sessionId: id, app: app, picked: picked);
      case SetAppVolume(:final device, :final percent):
        doSetAppVolume(sessionId: id, deviceHex: device, percent: percent);
      case WatchStream(:final device, :final stream):
        doWatch(sessionId: id, deviceHex: device, stream: stream);
      case StopWatching():
        doStopWatching(sessionId: id);
      case ReadVoiceAgain():
        _readVoiceAgain();
    }
  }

  @override
  int filmClock() => filmClockUs(sessionId: opened.sessionId);

  /// Opens a profile that has joined a network. Never creates one.
  static Future<FrbCore> openLocal({
    required String dataDir,
    bool localOnly = false,
    int limit = 200,
    String? downloads,
    ExternalLibrary? externalLibrary,
  }) async {
    await ensureFrbInitialized(externalLibrary: externalLibrary);
    final opened = await openLocalSession(
      dataDir: dataDir,
      localOnly: localOnly,
    );
    return FrbCore._(dataDir, opened, limit: limit, downloads: downloads);
  }

  /// As [openLocal], but without a core if the state says why not. With
  /// [goOn] the person chose to go on without the damaged database.
  static Future<(StartStateDto, FrbCore?)> start({
    required String dataDir,
    required bool localOnly,
    bool goOn = false,
  }) async {
    await ensureFrbInitialized();
    final found = goOn
        ? await goOnWithoutDatabase(dataDir: dataDir)
        : await startSession(dataDir: dataDir, localOnly: localOnly);
    final session = found.session;
    return (found.state, session == null ? null : FrbCore._(dataDir, session));
  }

  /// Joins the network of [join] with the keys that are in [dataDir].
  /// [serviceTime] is what the sign-in service said with the roster.
  static Future<FrbCore> join({
    required String dataDir,
    required Join join,
    DateTime? serviceTime,
    bool localOnly = false,
    int limit = 200,
  }) async {
    await ensureFrbInitialized();
    final opened = await openSignedInSession(
      dataDir: dataDir,
      join: join,
      serviceTimeMs: switch (serviceTime?.millisecondsSinceEpoch) {
        final ms? => BigInt.from(ms),
        null => null,
      },
      localOnly: localOnly,
    );
    return FrbCore._(dataDir, opened, limit: limit);
  }

  final String dataDir;

  /// Where files go that the person asks for. Null is their Downloads.
  final String? downloads;
  final SessionOpenDto opened;
  @override
  Future<Updates?>? updates;
  @override
  Updates? restarting;
  @override
  late final extensionWindow = ExtensionWindow(opened.sessionId);
  List<FileDto> _extensionFiles = const [];

  @override
  ExtensionCard? extensionCard(FileUse use) {
    if (_state.phase != FrbAdapterPhase.live ||
        use.state != FileUseState.saved ||
        !use.file.name.endsWith('.lalia')) {
      return null;
    }
    // _filesOf preserves order. Never rebind a stale click by file name.
    final index = _state.lastSnapshot.fileUses?.indexOf(use) ?? -1;
    if (index < 0 || index >= _extensionFiles.length) return null;
    final file = _extensionFiles[index];
    if (file.key.feature != FeatureDto.chat) return null;
    final rows = _state.chatWindow(use.chat)?.loaded.rows;
    final post = rows?.where((row) => row.id == use.item).firstOrNull;
    if (post == null ||
        post.status != RowStatusDto.shown ||
        post.body.chat?.files.elementAtOrNull(use.part) != file.file) {
      return null;
    }
    return (index: index, file: file, post: post);
  }

  final int _defaultLimit;
  String _personalChatHex = '';

  /// The chat with the person's own settings. The first frame names it.
  Future<String> get _personalChat async {
    await _waitForFrame((_) => _personalChatHex.isNotEmpty);
    return _personalChatHex;
  }

  /// The windows that are open: how many rows, and around which place.
  final Map<WindowAddress, _Wish> _wishes = {};
  _Wish get _newest => (limit: _defaultLimit, at: null);
  List<String> _lookingAt = const [];

  /// The windows of the messages that are being edited on the screen.
  List<WindowAddress> _editing = const [];
  FrbAdapterState _state;

  final _out = StreamController<Snapshot>.broadcast();

  /// The first that [_failed] has said. Nothing goes on after it.
  (Object, StackTrace)? _fault;

  /// Commands wait for the first frame, in their order: an answer goes out with
  /// the state, and before it there is none. A fault and the end let them go
  /// too, so that Rust saves or refuses them.
  final _begun = Completer<void>();

  /// Their answers, if no frame has come yet. After a fault and at the end none
  /// comes, and those are the answer.
  final _early = <CommandEvent>[];
  void _letGo() {
    if (!_begun.isCompleted) _begun.complete();
  }

  late final ({Future<void> frames, Future<void> voice}) _reading;
  final List<_FrameWaiter> _waiters = [];

  /// Frames come from the moment that the profile is open, and the log listens
  /// before the screens do. So everybody begins with the newest one, and with
  /// the fault until then. Before the first frame there is nothing to hear.
  @override
  late final Stream<Snapshot> snapshots = Stream.multi((listener) {
    // Nobody hears a second time that a command was answered.
    if (_state.rev > 0) listener.add(_state.lastSnapshot.unprompted);
    if (_fault case (final said, final trace)) listener.addError(said, trace);
    final told = _out.stream.listen(
      listener.addSync,
      onError: listener.addErrorSync,
      onDone: listener.closeSync,
    );
    listener.onCancel = () => unawaited(told.cancel());
  }, isBroadcast: true);

  FrbAdapterState get adapterState => _state;

  /// Current active window limit for [chatIdOrUiChat].
  int windowLimitFor(String chatIdOrUiChat) =>
      _wishes[_messagesOf(_state.toBackendChatId(chatIdOrUiChat))]?.limit ??
      _defaultLimit;

  /// Number of open windows.
  int get visibleChatCount => _wishes.length;

  /// General can become readable, or another channel, while the app is open.
  /// Its window keeps its size, and stays closed if it was closed.
  void _followDefaultChat(String before) {
    final now = _state.defaultChatIdHex;
    if (now == before) return;
    _showVoice();
    final wish = before.isEmpty ? _newest : _wishes.remove(_messagesOf(before));
    if (wish == null) return;
    _wishes.putIfAbsent(_messagesOf(now), () => wish);
    _show();
  }

  /// Shows that no command waits for, and the start of the folders. Closing
  /// waits, or they would come to a session that is gone.
  Future<void> _showing = Future.value();

  int _writerNumber = 0;

  @override
  void askWriterNames(Set<String> writers) {
    if (_state.phase == FrbAdapterPhase.closed) return;
    final asked = showWriterNames(
      sessionId: opened.sessionId,
      number: BigInt.from(++_writerNumber),
      writers: writers.toList(),
    );
    _showing = Future.wait([_showing, asked.catchError(_failed)]);
  }

  void _show() {
    final shown = _pushShow().then<void>((_) {}, onError: _failed);
    _showing = Future.wait([_showing, shown]);
  }

  /// Push every open window with its size and a bumped monotonic
  /// `show_number`.
  Future<BigInt> _pushShow() async {
    if (_state.phase == FrbAdapterPhase.closed) return BigInt.zero;
    final num = _state.showNumber + BigInt.one;
    _apply(ShowRequested(num));
    await showWindows(
      sessionId: opened.sessionId,
      showNumber: num,
      windows: [
        for (final MapEntry(key: address, value: wish) in _wishes.entries)
          WindowRequestDto(
            chatIdHex: address.chatIdHex,
            feature: address.feature,
            item: address.item,
            limit: wish.limit,
            at: wish.at,
          ),
        for (final (:chatIdHex, :feature, :item) in _editing)
          WindowRequestDto(
            chatIdHex: chatIdHex,
            feature: feature,
            item: item,
            limit: 1,
          ),
      ],
      lookingAt: [for (final c in _lookingAt) _state.toBackendChatId(c)],
    );
    return num;
  }

  /// Wait until a frame satisfies [predicate] (or the session closes).
  Future<void> _waitForFrame(bool Function(FrbAdapterState) predicate) {
    if (_state.phase == FrbAdapterPhase.closed || predicate(_state)) {
      return Future<void>.value();
    }
    final waiter = _FrameWaiter(predicate);
    _waiters.add(waiter);
    return waiter.completer.future;
  }

  /// A replay can return revision zero before the first window arrives.
  /// Wait for the declared windows, even if a window reports a read error.
  Future<void> _finishSaved(
    int seq,
    AnswerDto answer, {
    bool createsChannel = false,
  }) async {
    if (answer.refusal != null) {
      if (answer.refusal == RefusalKindDto.changed) {
        // The person is shown what the message says now.
        await _waitForFrame((s) => s.lastStateRev >= answer.stateRev);
      }
      _apply(refusedCommand(seq, answer));
      return;
    }
    final showNumber = _state.showNumber;
    await _waitForFrame(
      (s) =>
          s.lastStateRev >= answer.stateRev &&
          s.lastDeliveredShowNumber >= showNumber,
    );
    _apply(
      CommandAnswered(seq, createdChannel: createsChannel ? answer.item : null),
    );
  }

  /// V2 addition: Wait until there is a frame with `show_number >= showNum`
  /// (a newer `show()` answers older pending waits too!), returning any error on [chatIdHex].
  Future<String?> _waitForShow(BigInt showNum, String? chatIdHex) async {
    await _waitForFrame((s) => s.lastDeliveredShowNumber >= showNum);
    return chatIdHex == null ? null : _state.chatWindow(chatIdHex)?.error;
  }

  void _wakeWaiters() {
    if (_waiters.isEmpty) return;
    _waiters.removeWhere((w) {
      if (_state.phase == FrbAdapterPhase.closed || w.predicate(_state)) {
        if (!w.completer.isCompleted) w.completer.complete();
        return true;
      }
      return false;
    });
  }

  void _apply(FrbAdapterEvent event) {
    if (_state.rev == 0 && event is CommandEvent) {
      _early.add(event);
      return;
    }
    final (next, snap) = stepFrbAdapter(_state, event);
    _state = next;
    if (event is SessionFrameReceived && snap != null) {
      _extensionFiles = event.frame.files!;
      extensionWindow.accept(event.frame, next.toUiChatId);
    }
    _wakeWaiters();
    if (snap != null && !_out.isClosed) {
      _out.add(snap);
      final early = [..._early];
      _early.clear();
      early.forEach(_apply);
      _letGo();
    }
  }

  /// The calls can arrive in another order than they were made.
  int _searches = 0;

  @override
  MatchWindow get matchWindow => matchLoaded;

  Row? _foundRow(SearchHitDto hit) => _rowOf(
    itemOf(FeatureDto.chat, hit.row),
    _state.toUiChatId(hit.chatIdHex),
    _state.toUiChatId,
    search: true,
  );

  @override
  Future<void> markEditsSeen(List<Row> rows) => doMarkEditsSeen(
    sessionId: opened.sessionId,
    rows: [
      for (final row in rows)
        SeenEditDto(
          chatIdHex: _state.toBackendChatId(row.chat),
          item: row.eventId!,
          version: row.mentionVersion!,
        ),
    ],
  );

  @override
  Future<int?> unreadMentions(int revision) => mentionCount(
    sessionId: opened.sessionId,
    revision: BigInt.from(revision),
  );

  @override
  Future<MentionPage?> mentions(
    int revision,
    int number, {
    required bool open,
    int? after,
  }) async {
    final page = await listMentions(
      sessionId: opened.sessionId,
      revision: BigInt.from(revision),
      number: BigInt.from(number),
      after: after == null ? null : BigInt.from(after),
      open: open,
    );
    if (page == null) return null;
    final hits = [
      for (final hit in page.hits)
        if (_foundRow(hit) case final row?)
          (
            row: row,
            stamp: hit.row.place.toInt(),
            chat: hit.chatIdHex,
            // For equal places, the cursor hex has the store's tie order.
            tie: hit.row.at,
          ),
    ];
    return (
      hits: hits,
      replace: page.replace,
      more: page.more,
      incomplete: page.incomplete || hits.length != page.hits.length,
    );
  }

  @override
  Future<FoundPage?> findMessages(
    SearchQuestion question, {
    required bool more,
  }) async {
    final page = await searchMessages(
      sessionId: opened.sessionId,
      search: SearchDto(
        number: BigInt.from(++_searches),
        words: question.words,
        chats: [
          if (question.chat case final chat?) _state.toBackendChatId(chat),
        ],
        place: switch (question.place) {
          SearchPlace.texts => SearchPlaceDto.texts,
          SearchPlace.files => SearchPlaceDto.files,
          SearchPlace.both => SearchPlaceDto.both,
        },
        more: more,
      ),
    );
    if (page == null) return null;
    List<Mark> marks(List<MarkDto> all) => [
      for (final m in all) (start: m.start, end: m.end),
    ];
    return FoundPage(
      hits: [
        for (final hit in page.hits)
          if (_foundRow(hit) case final row?)
            (
              row: row,
              marks: marks(hit.marks),
              files: [
                for (final file in hit.files)
                  (name: file.name, marks: marks(file.marks)),
              ],
            ),
      ],
      more: page.state == SearchStateDto.more,
      failure: page.state == SearchStateDto.failed ? page.text ?? '' : null,
      reachedMs: page.reachedMs?.toInt(),
      unreadable: page.unreadable,
      preparing: page.preparing,
    );
  }

  @override
  void send(Command command, int seq) {
    if (_state.phase == FrbAdapterPhase.closed) return;
    if (command.op == 'add_file' || command.op == 'add_picture') {
      final number = _numbered.then(
        (_) => doNextDraftFile(sessionId: opened.sessionId),
      );
      _numbers[seq] = number;
      _reads[seq] = Completer();
      // [_dispatch] says why one has no number.
      _numbered = number.then((n) {
        if (_reads.containsKey(seq)) _chosen[seq] = n;
      }, onError: (_) {});
    }
    unawaited(_dispatch(command, seq));
  }

  /// Files wait in the message field in the order in which they were chosen,
  /// so they take their numbers one after the other. Then each is read for
  /// itself: a disk that does not answer holds up no other file.
  Future<void> _numbered = Future.value();

  /// By the `seq` of the request. They stay for this run, one small number for
  /// each chosen file: the click on "Leave out" can be on its way here while
  /// the file is answered.
  final Map<int, Future<int>> _numbers = {};

  /// Only outstanding adds belong on a frame, including those still
  /// waiting for their first row.
  final Map<int, int> _chosen = {};

  /// A submit already waiting for an add holds its own reference.
  final Map<int, Completer<DraftFileDto?>> _reads = {};

  void _finishRead(int seq, DraftFileDto? file) {
    _chosen.remove(seq);
    _reads.remove(seq)?.complete(file);
  }

  /// The answer and the frame come on separate streams. Until the row is
  /// visible, a click on Send must still pick up the file as a pending read.
  Future<void> _added(int seq, DraftFileDto? added) async {
    if (added != null) {
      await _waitForFrame(
        (s) =>
            !_numbers.containsKey(seq) ||
            (s.lastSnapshot.fileUses?.any(
                  (use) => use.item.isEmpty && use.part == added.number,
                ) ??
                false),
      );
    }
    _apply(
      CommandAnswered(
        seq,
        waitingFile: added?.number,
        placeDataStays: added == null,
      ),
    );
    _finishRead(seq, added);
  }

  @override
  Future<Picture?> picture(NamedFile file, {required int side}) async {
    final found = await doPicture(
      sessionId: opened.sessionId,
      file: _reference(file),
      side: side,
    );
    if (found == null) return null;
    PictureFrame frame(PictureDto p) => (
      width: p.width,
      height: p.height,
      rgba: p.rgba,
      delay: Duration(milliseconds: p.delayMs),
    );
    final motion = found.motion;
    return (
      frame: frame(found),
      motion: motion == null
          ? null
          : (
              next: () async {
                final next = await motion.next();
                return next == null ? null : frame(next);
              },
              dispose: motion.dispose,
            ),
    );
  }

  @override
  Future<Uint8List?> postedBytes(FileUse post) => doPostedBytes(
    sessionId: opened.sessionId,
    key: _fileKey((post.chat, post.item, post.part)),
    file: _reference(post.file),
  );

  @override
  SubtitleFiles subtitlesFor(PostedFilm film) {
    final sessionId = opened.sessionId;
    final id = doPrepareSubtitles(sessionId: sessionId, key: _fileKey(film));
    return (
      opening: id,
      list: () => doSubtitleFiles(sessionId: sessionId, id: id),
      choose: (number, local) => doChooseSubtitle(
        sessionId: sessionId,
        id: id,
        number: number,
        local: local,
      ),
      streams: (revision) =>
          doSubtitleStreams(sessionId: sessionId, id: id, revision: revision),
      pictures: (revision, wanted) => doSubtitlePictures(
        sessionId: sessionId,
        id: id,
        revision: revision,
        wanted: wanted,
      ),
      next: (revision, known) => doSubtitleState(
        sessionId: sessionId,
        id: id,
        revision: revision,
        known: known,
      ),
      close: () => dropSubtitles(sessionId: sessionId, id: id),
    );
  }

  @override
  Future<Film?> film(
    String chat,
    String item,
    int part,
    Future<void> closed,
  ) async {
    final key = _fileKey((chat, item, part));
    final sessionId = opened.sessionId;
    final id = doPrepareFilm(sessionId: sessionId, key: key);
    void drop() => dropFilm(sessionId: sessionId, id: id);
    var waiting = true;
    unawaited(
      closed.then((_) {
        if (!waiting) return;
        waiting = false;
        drop();
      }),
    );
    final FilmOpenDto answer;
    try {
      answer = await doFilm(sessionId: sessionId, id: id);
      if (!waiting || _state.phase == FrbAdapterPhase.closed) return null;
    } catch (_) {
      // Closing can remove the number before the node even claims it.
      if (!waiting || _state.phase == FrbAdapterPhase.closed) return null;
      drop();
      rethrow;
    } finally {
      waiting = false;
    }
    switch (answer.outcome) {
      case FilmOutcomeDto.dropped:
        return null;
      case FilmOutcomeDto.stopped:
        // Cancel has already closed this player or stopped it in its room.
        throw const PlayerFailure(PlayerFailure.gone);
      case FilmOutcomeDto.ready:
        break;
    }
    return (
      session: sessionId.toInt(),
      id: id,
      size: answer.film!.size.toInt(),
      drop: drop,
      gone: _filmGone(id),
      loads: _filmLoads(id),
    );
  }

  Stream<FilmLoad> _filmLoads(int id) async* {
    FilmLoadDto? now;
    do {
      now = await doFilmLoad(sessionId: opened.sessionId, id: id, known: now);
      if (now case FilmLoadDto(:final waits, :final at, :final to)) {
        yield (waits: waits, at: at.toInt(), to: to.toInt());
      }
    } while (now != null);
  }

  Future<void> _filmGone(int id) async {
    final gone = await doFilmGone(sessionId: opened.sessionId, id: id);
    // The player or the session closed, which says nothing of the message.
    if (!gone) await Completer<void>().future;
  }

  FileKeyDto _keyOf(Command command) => _fileKey((
    command.args['chat']! as String,
    command.args['item']! as String,
    command.args['part']! as int,
  ));

  FileKeyDto _fileKey(PostedFilm file) {
    final (chat, item, part) = file;
    final isInFolder = item.startsWith(inFolder);
    return FileKeyDto(
      chatIdHex: _state.toBackendChatId(chat),
      feature: isInFolder ? FeatureDto.folders : FeatureDto.chat,
      item: isInFolder ? item.substring(inFolder.length) : item,
      part_: part,
    );
  }

  Future<void> _dispatch(Command command, int seq) async {
    try {
      if (!_begun.isCompleted) await _begun.future;
      switch (command.op) {
        case 'snapshot':
          if (command.args['chat'] case final String shown) {
            // Each wish is answered, also in a chat where nothing happens.
            final chat = _state.toBackendChatId(shown);
            _wishes[_messagesOf(chat)] = (
              limit: command.args['limit'] as int? ?? windowLimitFor(chat),
              at: command.args['at'] as String?,
            );
            final showNum = await _pushShow();
            final err = await _waitForShow(showNum, chat);
            if (err != null) {
              _apply(CommandFailed(seq, err));
              return;
            }
          }
          _apply(CommandAnswered(seq));
        case 'submit':
          final chat = _state.toBackendChatId(command.args['chat']! as String);
          final clientId = command.args['id']! as String;
          final text = command.args['text']! as String;
          final replyId = command.args['reply'] as String?;
          final waiting = command.args['files'] as Map<int, NamedFile>?;
          final answer = await _saving(
            _whenReady(
              chat,
              clientId,
              waiting ?? const {},
              command.args['reading'] as List<int>? ?? const [],
              (command.args['warned'] as List<int>? ?? const <int>[]).toSet(),
              (looked) => doSendPost(
                sessionId: opened.sessionId,
                chatIdHex: chat,
                clientMsgId: clientId,
                text: text,
                outsideCode: outsideLinksAndCode(text),
                replyToUiIdHex: replyId,
                files: looked,
              ),
            ),
            text: text,
          );
          await _finishSaved(seq, answer);
        case 'edit_post':
          final chat = _state.toBackendChatId(command.args['chat']! as String);
          final msgId = command.args['msg']! as String;
          final text = command.args['text']! as String;
          final base = command.args['base'] as String?;
          final opId = command.args['opid']! as String;
          final answer = await _saving(
            doEditPost(
              sessionId: opened.sessionId,
              chatIdHex: chat,
              opId: opId,
              targetUiIdHex: msgId,
              text: text,
              outsideCode: outsideLinksAndCode(text),
              baseFpHex: base,
            ),
            text: text,
          );
          await _finishSaved(seq, answer);
        case 'withdraw_post':
          final chat = _state.toBackendChatId(command.args['chat']! as String);
          final msgId = command.args['msg']! as String;
          final opId = command.args['opid']! as String;
          final answer = await _saving(
            doWithdrawPost(
              forGood: command.args['for_good'] == true,
              sessionId: opened.sessionId,
              chatIdHex: chat,
              opId: opId,
              targetUiIdHex: msgId,
            ),
          );
          await _finishSaved(seq, answer);
        case 'react':
          final chat = _state.toBackendChatId(command.args['chat']! as String);
          final msgId = command.args['msg']! as String;
          final emoji = command.args['emoji']! as String;
          final want = command.args['want']! as bool;
          final opId = command.args['opid']! as String;
          final answer = await _saving(
            doSetReaction(
              sessionId: opened.sessionId,
              chatIdHex: chat,
              opId: opId,
              targetUiIdHex: msgId,
              emoji: emoji,
              present: want,
            ),
          );
          await _finishSaved(seq, answer);
        case 'take_back':
          // Too late if it went meanwhile. Then its own answer says so.
          _sending[command.args['id']! as String]?.takeBack();
          _apply(CommandAnswered(seq));
        case 'new_poll':
          final chat = _state.toBackendChatId(command.args['chat']! as String);
          final id = command.args['msg']! as String;
          final question = command.args['question']! as String;
          final answer = await _saving(
            _inTurn(
              chat,
              () => doSendPoll(
                sessionId: opened.sessionId,
                chatIdHex: chat,
                clientMsgId: id,
                question: question,
                outsideCode: outsideLinksAndCode(question),
                choices: command.args['choices']! as List<String>,
                several: command.args['several']! as bool,
              ),
            ),
            text: question,
          );
          await _finishSaved(seq, answer);
        case 'vote':
          final answer = await _saving(
            doVote(
              sessionId: opened.sessionId,
              chatIdHex: _state.toBackendChatId(
                command.args['chat']! as String,
              ),
              opId: command.args['opid']! as String,
              targetUiIdHex: command.args['msg']! as String,
              choices: command.args['choices']! as List<int>,
            ),
          );
          await _finishSaved(seq, answer);
        case 'close_poll':
          final answer = await _saving(
            doClosePoll(
              sessionId: opened.sessionId,
              chatIdHex: _state.toBackendChatId(
                command.args['chat']! as String,
              ),
              opId: command.args['opid']! as String,
              targetUiIdHex: command.args['msg']! as String,
              closed: command.args['closed']! as bool,
            ),
          );
          await _finishSaved(seq, answer);
        case 'displayed':
          final chat = _state.toBackendChatId(command.args['chat']! as String);
          final answer = await doMarkRead(
            sessionId: opened.sessionId,
            personalChatIdHex: await _personalChat,
            chatIdHex: chat,
            opId: newActionId(),
            at: command.args['at']! as String,
            arrival: command.args['arrival']! as int,
          );
          await _finishSaved(seq, answer);
        case 'add_file':
          final added = await doAddDraftFile(
            sessionId: opened.sessionId,
            number: await _numbers[seq]!,
            chatIdHex: _state.toBackendChatId(command.args['chat']! as String),
            path: command.args['path']! as String,
            original: command.args['original']! as bool,
          );
          await _added(seq, added);
        case 'add_picture':
          final added = await doAddDraftPicture(
            sessionId: opened.sessionId,
            number: await _numbers[seq]!,
            chatIdHex: _state.toBackendChatId(command.args['chat']! as String),
            name: command.args['name']! as String,
            bytes: command.args['bytes']! as Uint8List,
          );
          await _added(seq, added);
        case 'leave_out':
          final asked = command.args['asked']! as int;
          final number = _numbers.remove(asked)!;
          _finishRead(asked, null);
          _wakeWaiters();
          await doRemoveDraftFile(
            sessionId: opened.sessionId,
            number: await number,
          );
          _apply(CommandAnswered(seq));
        case 'remove_file':
          await doRemoveDraftFile(
            sessionId: opened.sessionId,
            number: command.args['number']! as int,
          );
          _apply(CommandAnswered(seq));
        case 'use_original':
          await doUseOriginal(
            sessionId: opened.sessionId,
            number: command.args['number']! as int,
            original: command.args['original']! as bool,
          );
          _apply(CommandAnswered(seq));
        case 'save_file' || 'show_file':
          final found = await doWantFile(
            sessionId: opened.sessionId,
            key: _keyOf(command),
            to: command.op == 'show_file'
                ? null
                : switch (command.args['folder'] as String?) {
                    final folder? => SaveToDto(folder: folder, isOwn: false),
                    null => SaveToDto(
                      folder: downloads ?? _downloads(),
                      isOwn: true,
                    ),
                  },
          );
          _apply(
            found
                ? CommandAnswered(seq)
                : CommandFailed(
                    seq,
                    (command.args['item']! as String).startsWith(inFolder)
                        ? folderGone
                        : 'This file is no longer in the chat.',
                  ),
          );
        case 'cancel_file':
          await doCancelFile(sessionId: opened.sessionId, key: _keyOf(command));
        case 'looking':
          _lookingAt = (command.args['chats']! as List<Object?>).cast();
          _editing = [
            for (final MapEntry(key: chat, value: msg)
                in ((command.args['editing'] ?? const {}) as Map).entries)
              (
                chatIdHex: _state.toBackendChatId(chat as String),
                feature: FeatureDto.chat,
                item: msg as String,
              ),
          ];
          await _pushShow();
          _apply(CommandAnswered(seq));
        case 'set_alert':
          final chat = command.args['chat'] as String?;
          final level = command.args['level'] as String?;
          Future<AnswerDto> choose() async => doSetAlert(
            sessionId: opened.sessionId,
            personalChatIdHex: await _personalChat,
            chatIdHex: chat == null ? null : _state.toBackendChatId(chat),
            opId: newActionId(),
            level: level == null ? null : AlertLevelDto.values.byName(level),
          );
          await _finishSaved(seq, await _saving(choose()));
        case 'set_discord_me':
          final save = doSetDiscordMe(
            sessionId: opened.sessionId,
            opId: newActionId(),
            writer: command.args['writer'] as String?,
          );
          await _finishSaved(seq, await _saving(save));
        case 'set_dim':
          Future<AnswerDto> set() async => doSetDim(
            sessionId: opened.sessionId,
            personalChatIdHex: await _personalChat,
            chatIdHex: _state.toBackendChatId(command.args['chat']! as String),
            opId: newActionId(),
            on_: command.args['on']! as bool,
          );
          await _finishSaved(seq, await _saving(set()));
        case 'create_channel':
          final answer = await _changingChannel(
            seq,
            () => doCreateChannel(
              sessionId: opened.sessionId,
              actionId: command.args['id']! as String,
              name: command.args['name']! as String,
            ),
          );
          await _finishSaved(seq, answer, createsChannel: true);
        case 'rename_channel':
          final answer = await _changingChannel(
            seq,
            () => doRenameChannel(
              sessionId: opened.sessionId,
              chatIdHex: _state.toBackendChatId(
                command.args['chat']! as String,
              ),
              from: command.args['from']! as String,
              to: command.args['to']! as String,
            ),
          );
          await _finishSaved(seq, answer);
        case 'archive_channel':
          final answer = await _changingChannel(
            seq,
            () => doArchiveChannel(
              sessionId: opened.sessionId,
              chatIdHex: _state.toBackendChatId(
                command.args['chat']! as String,
              ),
              archived: command.args['archived']! as bool,
            ),
          );
          await _finishSaved(seq, answer);
        case 'stop_channel':
          _stopAsking(command.args['seq']! as int);
          _apply(CommandAnswered(seq));
        case 'create_dm':
          final members = [
            for (final m in (command.args['members']! as List<Object?>))
              m! as String,
          ];
          final created = await doCreateDm(
            sessionId: opened.sessionId,
            memberIdsHex: members,
          );
          _wishes[_messagesOf(created.dmIdHex)] = _newest;
          final showNum = await _pushShow();
          // A saved chat may still be waiting for a witness.
          await _waitForShow(showNum, null);
          _apply(CommandAnswered(seq));
        case 'leave_dm':
          final dmId = _state.toBackendChatId(command.args['chat']! as String);
          final receipt = await doLeaveDm(
            sessionId: opened.sessionId,
            dmIdHex: dmId,
          );
          // V1(b): Drop left chat from visible map so Rust drops its window & R9 sig cache!
          if (_wishes.remove(_messagesOf(dmId)) != null) {
            final showNum = await _pushShow();
            await _waitForShow(showNum, null);
          }
          _apply(CommandAnswered(seq, leave: (dmId, receipt)));
        case 'enroll_fido2':
          final rpId = command.args['rp_id'] as String?;
          final pin = (command.args['pin'] as String?) ?? '';
          await doEnrollFido2Reader(
            sessionId: opened.sessionId,
            rpId: rpId,
            pin: pin,
          );
          _apply(CommandAnswered(seq));
        case 'recover_dms':
          final rpId = command.args['rp_id'] as String?;
          final pin = (command.args['pin'] as String?) ?? '';
          final report = await doRecoverDms(
            sessionId: opened.sessionId,
            rpId: rpId,
            pin: pin,
          );
          _apply(CommandAnswered(seq, dmRecovery: report));
        case 'reshare_dm':
          final dmId = _state.toBackendChatId(command.args['chat']! as String);
          final targetDev = command.args['target_device']! as String;
          await doConfirmReader(
            sessionId: opened.sessionId,
            audienceIdHex: dmId,
            targetDeviceHex: targetDev,
          );
          _apply(CommandAnswered(seq));
        default:
          // Doc 2: never acknowledge unwired operations as success!
          _apply(UnsupportedCommand(seq, command.op));
      }
    } on Object catch (e) {
      _apply(CommandFailed(seq, e.toString()));
      _finishRead(seq, null);
    }
  }

  /// The folders of this device are looked through when Lalia starts, and none
  /// can be shared before Lalia knows what it saves itself. Which folders
  /// there are is known without it. A start that failed is tried again when the
  /// person does something with a folder.
  Future<void> _foldersReady() => _foldersStarted ??= () async {
    try {
      await doStartFolders(
        sessionId: opened.sessionId,
        downloads: downloads ?? _downloads(),
      );
    } on CoreFailure {
      _foldersStarted = null;
      rethrow;
    } on Object catch (error, trace) {
      _foldersStarted = null;
      _logged(error, trace);
      throw const CoreFailure(
        'Lalia cannot open its shared folders right now. Try again.',
      );
    }
  }();
  Future<void>? _foldersStarted;

  void _logged(Object error, StackTrace trace) =>
      stderr.writeln('Lalia: $error');

  final _folders = ValueNotifier(noFolders);
  final _folderAnswers = ValueNotifier<Map<String, FolderAnswerDto>>(const {});

  @override
  ValueListenable<FoldersDto> get folders => _folders;
  @override
  ValueListenable<Map<String, FolderAnswerDto>> get folderAnswers =>
      _folderAnswers;

  // Each call replaces all views in arrival order. Wait for the node to
  // accept one before sending the newest, even if that closes every view.
  bool _sendingViews = false;
  List<FolderViewAskDto>? _nextFolderViews;
  bool get _canShowFolders =>
      _state.phase == FrbAdapterPhase.live && _fault == null;

  @override
  void showFolderViews(List<FolderViewAskDto> views) {
    if (!_canShowFolders) return;
    _nextFolderViews = List.of(views);
    if (!_sendingViews) unawaited(_sendFolderViews());
  }

  Future<void> _sendFolderViews() async {
    _sendingViews = true;
    try {
      while (_canShowFolders) {
        final views = _nextFolderViews;
        if (views == null) break;
        _nextFolderViews = null;
        await doShowFolderViews(sessionId: opened.sessionId, views: views);
      }
    } on Object catch (error, trace) {
      // The views are the app's own, so nothing the person does helps.
      if (_canShowFolders) _failed(error, trace);
    } finally {
      _nextFolderViews = null;
      _sendingViews = false;
    }
  }

  @override
  FileUse? useOf(FolderFileDto row) => switch (row.file) {
    null => null,
    final file => fileUse(file, _state.toUiChatId(file.key.chatIdHex)),
  };

  @override
  PostedFilm? filmOf(FolderFileDto row) {
    final hash = row.hashHex;
    return hash == null && !row.own ? null : _filmBy(row, hash);
  }

  PostedFilm _filmBy(FolderFileDto row, String? hash) {
    final key = folderFilmKey(share: row.share, path: row.path, hashHex: hash);
    return (
      _state.toUiChatId(key.chatIdHex),
      _itemOf(key.feature, key.item),
      key.part_,
    );
  }

  @override
  Future<PostedFilm?> filmWhenRead(FolderFileDto row) async {
    final hash = await doWaitForFile(
      sessionId: opened.sessionId,
      file: FolderSpotDto(share: row.share, path: row.path),
    );
    return hash == null ? null : _filmBy(row, hash);
  }

  @override
  void cancelRead(String share, String path) => doCancelWait(
    sessionId: opened.sessionId,
    file: FolderSpotDto(share: share, path: path),
  );

  @override
  Future<void> getWhenRead(
    String share,
    String path, {
    required bool on,
  }) async {
    await _foldersReady();
    await doGetWhenReady(
      sessionId: opened.sessionId,
      file: FolderSpotDto(share: share, path: path),
      on_: on,
    );
  }

  @override
  Future<List<FolderPickDto>> pickFiles(FolderQuestionDto question) =>
      doPickFolderFiles(sessionId: opened.sessionId, question: question);

  @override
  Future<List<FolderPickStateDto>> checkPicks(List<FolderPickDto> picks) =>
      doCheckFolderPicks(sessionId: opened.sessionId, picks: picks);

  @override
  Future<List<FolderPickStateDto>> getFiles(List<FolderPickDto> picks) async {
    await _foldersReady();
    return doGetFolderFiles(sessionId: opened.sessionId, picks: picks);
  }

  @override
  Future<void> followFolder(
    String share,
    String path, {
    required bool onlyLater,
  }) async {
    await _foldersReady();
    await doFollowFolder(
      sessionId: opened.sessionId,
      share: share,
      path: path,
      onlyLater: onlyLater,
    );
  }

  @override
  Future<void> stopFollow(String share, String path) =>
      doStopFollow(sessionId: opened.sessionId, share: share, path: path);

  @override
  Future<void> markSeen(List<ListSeenDto> lists) =>
      doMarkFoldersSeen(sessionId: opened.sessionId, lists: lists);

  @override
  Future<int?> folderRoom() async =>
      (await doFolderRoom(sessionId: opened.sessionId))?.toInt();

  @override
  Future<void> chooseFolder(String path) async {
    await _foldersReady();
    final begun = await doChooseFolder(
      sessionId: opened.sessionId,
      chatIdHex: _state.defaultChatIdHex,
      path: path,
    );
    if (!begun) {
      throw const CoreFailure('Finish or cancel the other folder first.');
    }
  }

  @override
  Future<void> cancelChoice() => doCancelChoice(sessionId: opened.sessionId);

  Future<void> _folderSaved(Future<AnswerDto> answer) async {
    final got = await _saving(answer, text: 'Your last change of a folder');
    if (got.refusal != null) throw CoreFailure(got.reason);
  }

  @override
  Future<void> shareFolder() => _folderSaved(
    doShareFolder(sessionId: opened.sessionId, actionId: newActionId()),
  );

  @override
  Future<void> stopFolder(String share) => _folderSaved(
    doStopFolder(
      sessionId: opened.sessionId,
      share: share,
      actionId: newActionId(),
    ),
  );

  @override
  Future<void> lookAgain(String share) async {
    await _foldersReady();
    await doLookAgain(sessionId: opened.sessionId, share: share);
  }

  @override
  Future<bool> isShared(String path) =>
      isInSharedFolder(sessionId: opened.sessionId, folder: path);

  @override
  Future<({int? limit, int own})> fileRoom() async {
    final room = await doFileRoom(sessionId: opened.sessionId);
    return (limit: room.limit?.toInt(), own: room.own.toInt());
  }

  @override
  Future<void> setFileLimit(int? bytes) => doSetFileLimit(
    sessionId: opened.sessionId,
    limit: bytes == null ? null : BigInt.from(bytes),
  );

  @override
  Future<List<int>?> loadSettings() =>
      doLoadAppSettings(sessionId: opened.sessionId);

  @override
  Future<void> saveSettings(List<int> settings, {required bool keepOld}) =>
      doSaveAppSettings(
        sessionId: opened.sessionId,
        settings: settings,
        keepOld: keepOld,
      );

  @override
  Future<List<SavedDraft>> loadDrafts() async => [
    for (final d in await doLoadDrafts(sessionId: opened.sessionId))
      (
        chat: _state.toUiChatId(d.chatIdHex),
        item: d.itemHex.isEmpty ? null : d.itemHex,
        action: d.actionId,
        text: d.text,
        base: d.baseFpHex.isEmpty ? null : d.baseFpHex,
      ),
  ];

  @override
  Future<void> saveDrafts(String chat, List<SavedDraft> drafts) {
    final id = _state.toBackendChatId(chat);
    return doSaveDrafts(
      sessionId: opened.sessionId,
      chatIdHex: id,
      drafts: [
        for (final d in drafts)
          DraftDto(
            chatIdHex: id,
            itemHex: d.item ?? '',
            actionId: d.action,
            text: d.text,
            baseFpHex: d.base ?? '',
            files: _sentFiles[d.action] ?? const [],
          ),
      ],
    );
  }

  /// The files of each message sent in this run, by its action. A list of
  /// drafts can be written after the message, and is compared with it.
  final Map<String, List<FileRefDto>> _sentFiles = {};

  @override
  late final NoteDesk notes = NoteDesk(this);

  @override
  String noteChat(String chat) => _state.toBackendChatId(chat);

  @override
  Iterable<UnsavedNote> get unsavedNotes => [
    for (final (:chat, :words) in notes.unsavedWords)
      (chat: _state.toUiChatId(chat), words: words),
  ];

  void _showNotesOf(SessionFrameDto frame) {
    final open = {
      for (final c in frame.channels.channels)
        // As for messages, only the app keeps people from writing there.
        if (_open(c.status) && !c.archived) c.idHex,
    };
    notes.frame(frame.stateRev, (chat, note) {
      final address = (chatIdHex: chat, feature: FeatureDto.notes, item: note);
      final shown = _state.windows[address];
      if (shown == null) return null;
      final ChatWindowState(:window, :items, :error) = shown;
      return (
        rows: [for (final item in items) item.head],
        more: window.hasOlder,
        problem: error,
        closed: !_open(window.status) || !open.contains(chat),
      );
    }, closed: (chat) => !open.contains(chat));
  }

  /// A window that could not be read says nothing about the chat, and neither
  /// does a position that nobody can read.
  static bool _open(StatusDto status) => switch (status.state) {
    StateDto.ready || StateDto.failed || StateDto.badPosition => true,
    StateDto.preparing || StateDto.stalled || StateDto.noAccess => false,
  };

  @override
  void showNotes(String chat, String? note, int limit) {
    final address = (chatIdHex: chat, feature: FeatureDto.notes, item: note);
    if (limit == 0) {
      _wishes.remove(address);
    } else {
      _wishes[address] = (limit: limit, at: null);
    }
    _show();
  }

  @override
  Future<AnswerDto> sendPart(
    String chat,
    ({NotePart part, String? note, int? base, List<String> entries}) next,
  ) {
    final (:part, :note, :base, :entries) = next;
    return note == null
        ? doNewNote(
            sessionId: opened.sessionId,
            chatIdHex: chat,
            opId: part.id,
            text: part.text,
          )
        : doEditNote(
            sessionId: opened.sessionId,
            chatIdHex: chat,
            opId: part.id,
            noteHex: note,
            base: base!,
            entries: entries,
            at: part.at,
            out: part.out,
            text: part.text,
          );
  }

  @override
  Future<AnswerDto> setDeleted(
    String chat,
    String note,
    String action, {
    required bool deleted,
  }) => _saving(
    doSetNoteDeleted(
      sessionId: opened.sessionId,
      chatIdHex: chat,
      opId: action,
      noteHex: note,
      deleted: deleted,
    ),
  );

  @override
  Future<List<NoteDraft>> loadNoteDrafts() async => [
    for (final d in await doLoadNoteDrafts(sessionId: opened.sessionId))
      (
        chat: d.chatIdHex,
        note: d.itemHex.isEmpty ? null : d.itemHex,
        id: d.actionId,
        text: d.text,
      ),
  ];

  @override
  Future<void> saveNoteDrafts(String chat, List<NoteDraft> drafts) =>
      doSaveNoteDrafts(
        sessionId: opened.sessionId,
        chatIdHex: chat,
        drafts: [
          for (final d in drafts)
            DraftDto(
              chatIdHex: chat,
              itemHex: d.note ?? '',
              actionId: d.id,
              text: d.text,
              baseFpHex: '',
              files: const [],
            ),
        ],
      );

  /// Actions of the person that have no answer yet.
  final Set<Future<void>> _saves = {};

  /// How many actions were not saved until now.
  int _refused = 0;
  String? _unsaved;

  /// The changes of channels that the service is asked about, by command.
  final Map<int, ServicePort> _asking = {};

  /// How this asks the service of its network.
  @visibleForTesting
  ServicePort Function() service = ServiceIo.new;

  /// The node says what becomes of the change. In a network of the service it
  /// first gives a question for the service, and takes the roster of the
  /// answer. After that it can say more, so it is asked again.
  Future<AnswerDto> _changingChannel(
    int seq,
    Future<ChannelAskDto> Function() ask,
  ) async {
    final service = _asking[seq] = this.service();
    late ChannelAskDto own;
    Future<AnswerDto> change() async {
      final word = await askService(
        service,
        'change',
        ask: () async {
          own = await ask();
          return (request: own.request, refused: null);
        },
        take: (roster) =>
            takeRoster(sessionId: opened.sessionId, rosterCbor: roster),
        check: () {
          if (!_asking.containsKey(seq)) throw const Unanswered('Stopped.');
        },
      );
      if (own.request != null) own = await ask();
      final answer = own.answer;
      if (word == null) return answer;
      final asker = askerRefused(word);
      if (asker == null && answer.refusal != null) return answer;
      return AnswerDto(
        stateRev: answer.stateRev,
        refusal: RefusalKindDto.feature,
        reason: asker ?? _byService(word),
      );
    }

    try {
      return await _saving(change());
    } on Unanswered catch (e) {
      throw CoreFailure(switch ((e, _asking.containsKey(seq))) {
        (Unreached(), true) => '${e.reason} $offline',
        (Unreached(), false) => 'Stopped. Nothing was changed.',
        (_, true) => '${e.reason} $unconfirmed',
        (_, false) => 'Stopped. $unconfirmed',
      });
    } on Object catch (e) {
      // Without an answer of the node its error is not for a person, and the
      // change may have been saved.
      stderr.writeln('Lalia: $e');
      throw const CoreFailure(unconfirmed);
    } finally {
      _asking.remove(seq);
    }
  }

  /// Whether a change was made shows in the list of channels.
  void _stopAsking([int? seq]) {
    for (final asked in seq == null ? [..._asking.keys] : [seq]) {
      _asking.remove(asked)?.abort();
    }
  }

  /// Remember that [answer] is awaited, and [text] if nobody else learns
  /// that it was not saved.
  Future<AnswerDto> _saving(Future<AnswerDto> answer, {String? text}) async {
    final done = Completer<void>();
    _saves.add(done.future);
    var saved = false;
    try {
      final got = await answer;
      saved = got.refusal == null;
      return got;
    } on CoreFailure catch (failure) {
      // During system shutdown the draft must still be flushed. There is
      // no second click. All other refusals keep their usual effect.
      saved = terminating && _out.hasListener && failure.reason == stillReading;
      rethrow;
    } finally {
      _saves.remove(done.future);
      if (!saved) _refused++;
      // The screens are gone, so closing has to tell it.
      if (!saved && !_out.hasListener) _unsaved = text ?? 'Your last change';
      done.complete();
    }
  }

  @override
  Future<bool> settled([Future<void> Function()? last]) async {
    // More can be sent, and be refused, while this waits.
    final before = _refused;
    await _last('notes', notes.settled());
    await _answered();
    if (last != null && _refused == before) {
      await _last('drafts', last());
      await _answered();
    }
    return _refused == before;
  }

  /// The messages that are not on their way to our store yet, by their IDs.
  final Map<String, _Sending> _sending = {};

  /// When the last message of each chat is saved, as far as it could go.
  final Map<String, Future<void>> _turns = {};

  /// How many wait for all that was sent, to close Lalia.
  int _ending = 0;

  /// Messages that can go do so in the order of the clicks.
  Future<AnswerDto> _inTurn(String chat, Future<AnswerDto> Function() post) {
    final before = _turns[chat];
    final answer = before == null ? post() : before.then((_) => post());
    late final Future<void> turn;
    void end(Object? _) {
      if (identical(_turns[chat], turn)) _turns.remove(chat);
    }

    turn = _turns[chat] = answer.then(end, onError: end);
    return answer;
  }

  /// The message [id] goes when its own [files] are ready, also those that are
  /// still being read. Others of its chat do not wait for it.
  Future<AnswerDto> _whenReady(
    String chat,
    String id,
    Map<int, NamedFile> files,
    List<int> reading,
    Set<int> warned,
    Future<AnswerDto> Function(List<LookedFileDto> files) post,
  ) async {
    if (files.isEmpty && reading.isEmpty) {
      return _inTurn(chat, () => post(const []));
    }
    final sending = _sending[id] = _Sending(chat);
    try {
      // The first bytes can warn, but only the finished read can say that
      // the warning was needed. A late warning brings back the whole post.
      DraftFileDto checked(DraftFileDto file) {
        if (file.mayHavePlace && !warned.contains(file.number)) {
          throw const CoreFailure(takenBack);
        }
        return file;
      }

      final all = <DraftFileDto>[];
      for (final entry in files.entries) {
        final file = _draftFile(chat, entry.key);
        if (file.file != _reference(entry.value)) {
          throw const CoreFailure(takenBack);
        }
        all.add(checked(file));
      }
      // A refusal on one disk must bring the message back even if another
      // disk never answers. The remaining reads continue in the field.
      final ready = await Future.wait(
        reading.map((seq) => _readOf(seq, sending).then(checked)),
        eagerError: true,
      );
      all.addAll(ready);
      all.sort((a, b) => a.number.compareTo(b.number));
      _sentFiles[id] = [for (final waits in all) waits.file];
      final looked = await _look(all, sending);
      if (sending.isTakenBack) throw const CoreFailure(takenBack);
      return await _inTurn(chat, () {
        if (sending.isTakenBack) throw const CoreFailure(takenBack);
        // Once the node has the post, only its receipt decides.
        _sending.remove(id);
        return post(looked);
      });
    } finally {
      _sending.remove(id);
    }
  }

  /// Covers a restart and an add that finished before dispatch. Only the
  /// number identifies the right draft among copies of the same bytes.
  DraftFileDto _draftFile(String chat, int? number) {
    for (final use in _state.lastSnapshot.fileUses ?? const <FileUse>[]) {
      if (use.item.isEmpty &&
          use.part == number &&
          use.chat == _state.toUiChatId(chat)) {
        return DraftFileDto(
          number: use.part,
          file: _reference(use.file),
          mayHavePlace: use.placeData == PlaceData.unknown,
        );
      }
    }
    throw const CoreFailure(takenBack);
  }

  /// A message names the hash of each file, so it cannot go without.
  Future<DraftFileDto> _readOf(int seq, _Sending sending) async {
    final read = _reads[seq];
    if (read == null) {
      // Saving the draft can delay dispatch past the add's answer. Its
      // number still identifies exactly one row, even among identical files.
      return _draftFile(sending.chat, await _numbers[seq]);
    }
    final file = await Future.any<DraftFileDto?>([
      read.future,
      sending.takenBack.then((_) => null),
      sending.goes.then((_) => null),
    ]);
    if (file != null && !sending.isTakenBack) return file;
    throw CoreFailure(
      sending.isTakenBack || read.isCompleted ? takenBack : stillReading,
    );
  }

  /// Fails if one of [files] is not as it was chosen. Its disk may never
  /// answer. Whoever closes Lalia then wants the message saved, so it goes
  /// with its files, unchecked, and its row says later what is wrong with one.
  Future<List<LookedFileDto>> _look(
    List<DraftFileDto> files,
    _Sending sending,
  ) async {
    final unchecked = [for (final file in files) LookedFileDto(file: file)];
    if (sending.isTakenBack || _ending > 0) return unchecked;
    return Future.any([
      doLookBeforeSend(sessionId: opened.sessionId, files: files),
      sending.goes.then((_) => unchecked),
      sending.takenBack.then((_) => unchecked),
    ]);
  }

  /// The service or a disk may never answer, so what they are asked ends here.
  Future<void> _answered() async {
    _ending++;
    try {
      _letGo();
      // What waited has begun to save when this goes on.
      await _begun.future;
      while (_saves.isNotEmpty) {
        _stopAsking();
        for (final sending in _sending.values) {
          sending.goNow();
        }
        await _last('answers', Future.wait([..._saves]));
      }
    } finally {
      _ending--;
    }
  }

  /// Everything the person did is saved when this returns, and nothing
  /// more is taken: the process may end at any moment. Needs no network.
  Future<void> save() async {
    extensionWindow.dismiss();
    final lost = await _last('notes', notes.settled());
    await _answered();
    final words = lost.map((note) => note.words).where((w) => w != '');
    final note = lost.isEmpty
        ? null
        : words.isEmpty
        ? 'Your last change to a note'
        : words.join('\n\n');
    if ([?_unsaved, ?note] case final texts when texts.isNotEmpty) {
      final text = texts.join('\n\n');
      throw CoreFailure('This could not be saved:\n\n$text');
    }
    _apply(const AdapterClosed());
    try {
      await _last('node to save', stopSession(sessionId: opened.sessionId));
    } on Object catch (error) {
      throw CoreFailure('Lalia could not finish saving: $error');
    }
  }

  Future<void>? _closing;

  @override
  Future<void> close() => _closing ??= _close();

  /// What the end waits for just now, to say why a window does not close.
  final ending = <String>{};

  Future<T> _last<T>(String what, Future<T> work) {
    ending.add(what);
    return work.whenComplete(() => ending.remove(what));
  }

  Future<void> _close() async {
    extensionWindow.dismiss();
    _letGo();
    _stopAsking();
    _apply(const AdapterClosed());
    _readVoiceAgain();
    await _last('windows', _showing);
    await _last('node and its film', closeSession(sessionId: opened.sessionId));
    await _last('frames', _reading.frames);
    await _last('voice', _reading.voice);
    await _out.close();
  }
}
