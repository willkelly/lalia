import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';

import 'core.dart';
import 'devices.dart';
import 'frb/api.dart';
import 'frb/frb_generated.dart';
import 'protocol.dart';
import 'service.dart';
import 'service_io.dart';

/// Ops currently implemented on the Doc 2 `FrbCore` seam. Every other op MUST
/// fail loudly via `CommandFailed` (never silent `CommandAnswered`!).
const Set<String> supportedFrbOps = {
  'snapshot',
  'submit',
  'edit_post',
  'withdraw_post',
  'react',
  'displayed',
  'set_dim',
  'set_alert',
  'create_dm',
  'leave_dm',
  'enroll_fido2',
  'recover_dms',
  'reshare_dm',
  'add_file',
  'add_picture',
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
  ChatWindowState(WindowDto window, String uiChat)
    : this._(window, [
        for (final r in window.rows!) itemOf(window.feature, r),
      ], uiChat);

  ChatWindowState._(this.window, this.items, String uiChat)
    : rows = List.unmodifiable([for (final i in items) ?_rowOf(i, uiChat)]);

  final WindowDto window;
  final List<Item> items;
  final List<Row> rows;

  String? get error => _problem(window.status);
}

/// Why a chat or window cannot be shown now, for people.
String? _problem(StatusDto status) {
  final progress = 'Preparing chat (${status.done} of ${status.total})';
  return switch (status.state) {
    StateDto.ready => null,
    StateDto.preparing => progress,
    StateDto.stalled => '$progress: ${status.text}',
    StateDto.noAccess => 'no access',
    StateDto.failed => status.text,
  };
}

const _features = {
  'replies': true,
  'native_channels': true,
  'chat_windows': true,
  'chat_flags': true,
  'private_chats': true,
  'changes_posts': true,
  'answers_actions': true,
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

/// Announces that Dart sent `show(showNumber, …)` so any stale frame
/// carrying a lower `showNumber` is dropped immediately (`V1`).
final class ShowRequested extends FrbAdapterEvent {
  const ShowRequested(this.showNumber);
  final BigInt showNumber;
}

/// A frame, whole: Rust leaves out what is the same as in the frame [before].
final class SessionFrameReceived extends FrbAdapterEvent {
  SessionFrameReceived(SessionFrameDto frame, [SessionFrameReceived? before])
    : frame = _whole(frame, before?.frame);
  final SessionFrameDto frame;
}

/// Everything that a frame may leave out is taken over here and nowhere else,
/// before anybody decides whether the frame is shown. Rust counts it as taken
/// in any case and does not say it again.
SessionFrameDto _whole(SessionFrameDto now, SessionFrameDto? before) =>
    SessionFrameDto(
      number: now.number,
      showNumber: now.showNumber,
      stateRev: now.stateRev,
      channels: now.channels,
      alerts: now.alerts,
      files: now.files ?? before!.files,
      windows: [
        for (final w in now.windows)
          WindowDto(
            chatIdHex: w.chatIdHex,
            feature: w.feature,
            item: w.item,
            limit: w.limit,
            status: w.status,
            hasMore: w.hasMore,
            arrival: w.arrival,
            rows:
                w.rows ??
                before!.windows
                    .singleWhere((old) => _addressOf(old) == _addressOf(w))
                    .rows,
          ),
      ],
    );

final class CommandAnswered extends FrbAdapterEvent {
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

final class CommandFailed extends FrbAdapterEvent {
  const CommandFailed(this.seq, this.error, {this.alreadySent});
  final int seq;
  final String error;

  /// See [Snapshot.alreadySent].
  final String? alreadySent;
}

final class UnsupportedCommand extends FrbAdapterEvent {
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
  BigInt showNumber,
  BigInt stateRev,
  String Function(String) toUiChatId,
) {
  if (windows.isEmpty) return baseExtensions;
  final bounds = <String, Map<String, Object?>>{
    for (final shown in _messageWindows(windows))
      toUiChatId(shown.window.chatIdHex): {
        'has_more': shown.window.hasMore,
        'arrival': shown.window.arrival,
        'error': ?shown.error,
        'limit': shown.window.limit,
        'show_number': showNumber.toInt(),
        'state_rev': stateRev.toInt(),
        'loaded': shown.rows.length,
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

final class SettingItem extends Item {
  const SettingItem(super.head, this.body);
  final SettingBodyDto body;
}

final class DamagedItem extends Item {
  const DamagedItem(super.head);
}

/// Rust fills the field of the window's feature unless the row is damaged.
Item itemOf(FeatureDto feature, ItemRowDto row) => switch (row.status) {
  RowStatusDto.damaged => DamagedItem(row),
  RowStatusDto.shown || RowStatusDto.deleted => switch (feature) {
    FeatureDto.chat => ChatItem(row, row.body.chat!),
    FeatureDto.personal => SettingItem(row, row.body.setting!),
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
      for (final f in files)
        FileUse(
          chat: chat(f.key.chatIdHex),
          item: f.key.item,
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
            FileStateDto.saved => FileUseState.saved,
            FileStateDto.noAccess => FileUseState.noAccess,
            FileStateDto.unreadable => FileUseState.unreadable,
            FileStateDto.nobodyLeft => FileUseState.nobodyLeft,
            FileStateDto.makingRoom => FileUseState.makingRoom,
            FileStateDto.noRoom => FileUseState.noRoom,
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
        ),
    ]);

/// Where files go that the person asks for.
String _downloads() {
  final env = Platform.environment;
  final home = env[Platform.isWindows ? 'USERPROFILE' : 'HOME'];
  if (home == null || home.isEmpty) {
    throw const CoreFailure('Lalia does not know your home folder.');
  }
  return [home, 'Downloads', 'Lalia'].join(Platform.pathSeparator);
}

/// The screens have no rows for settings.
Row? _rowOf(Item item, String uiChat) => switch (item) {
  SettingItem() => null,
  DamagedItem(:final head) => Row(
    chat: uiChat,
    id: head.id,
    author: '',
    text: '',
    ts: head.place.toInt(),
    status: 'received',
    gap: 'damaged',
  ),
  ChatItem(:final head, :final body) => Row(
    chat: uiChat,
    id: (head.clientId ?? '').isEmpty ? head.id : head.clientId!,
    eventId: head.id,
    author: head.mine ? localMember : head.authorDeviceHex,
    text: body.text,
    replyEvent: body.replyTo,
    // The author's own clock. The order comes from `place` alone.
    ts: body.postedMs.toInt(),
    edited: body.edited,
    newer: body.newer,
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

  (FrbAdapterPhase.live, SessionFrameReceived(:final frame)) => () {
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
        _addressOf(w): ChatWindowState(w, mapChat(w.chatIdHex)),
    });
    final preparingChats = Map<String, String>.unmodifiable({
      for (final c in dto.channels) mapChat(c.idHex): ?_problem(c.status),
    });
    final baseExtensions = Map<String, Object?>.unmodifiable({
      ..._features,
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
              'text': a.text,
            },
        ],
      },
      'channel_alert': dto.channelAlert?.name,
      'manages_channels': dto.canManageChannels,
      'renames_channels': dto.canRenameChannels,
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
      frame.showNumber,
      frame.stateRev,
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
            confirmed: n.confirmed,
            approvedBy: n.approvedByHex,
            name: n.displayName,
            founder: n.founder,
            manages: n.manages,
            admin: n.admin,
            removable: n.canRemove,
          ),
      ],
      networkReadOnly: networkMembers.containsKey(dto.localEndpoint)
          ? null
          : notInNetwork,
      routes: routes,
      fileUses: _filesOf(frame.files!, mapChat),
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
        state.lastDeliveredShowNumber,
        state.lastStateRev,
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
    CommandFailed(:final seq, :final error, :final alreadySent),
  ) =>
    _failSnapshot(state, seq, error, alreadySent: alreadySent),

  (FrbAdapterPhase.live, UnsupportedCommand(:final seq, :final op)) =>
    _failSnapshot(state, seq, 'not available yet: $op'),
};

(FrbAdapterState, Snapshot) _failSnapshot(
  FrbAdapterState state,
  int seq,
  String error, {
  String? alreadySent,
}) {
  final nextRev = state.rev + 1;
  final base = state.lastSnapshot;
  final snap = Snapshot(
    rev: nextRev,
    seq: seq,
    error: error,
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
    extensions: {
      ..._withTimelineBounds(
        state.extensions,
        state.windows,
        state.lastDeliveredShowNumber,
        state.lastStateRev,
        state.toUiChatId,
      ),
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
  alreadySent: answer.refusal == RefusalKindDto.conflict
      ? answer.item ?? ''
      : null,
);

Future<void>? _rustInitFuture;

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

class _FrameWaiter {
  _FrameWaiter(this.predicate);
  final bool Function(FrbAdapterState) predicate;
  final Completer<void> completer = Completer<void>();
}

/// Non-visual Doc 2 `Core` adapter speaking in-process `flutter_rust_bridge` to
/// `lalia-api` / `lalia-node` by reading one frame after the other
/// without touching any widget in `app/lib/ui/`.
class FrbCore implements DraftStore, PictureStore, FileRoom {
  FrbCore._(this.dataDir, this.opened, {int limit = 200, this.downloads})
    : _defaultLimit = limit,
      _state = FrbAdapterState.initial(
        defaultChatIdHex: opened.defaultChatIdHex,
        localEndpoint: opened.localEndpoint,
        networkIdHex: opened.networkIdHex,
      ) {
    if (opened.defaultChatIdHex.isNotEmpty) {
      _limits[_messagesOf(opened.defaultChatIdHex)] = _defaultLimit;
    }
    _reading = _read().catchError(_failed);
    _show();
  }

  /// Any fault here is a bug, and nothing can go on after it. Its own words
  /// are not for the person.
  void _failed(Object error, StackTrace trace) {
    stderr.writeln('Lalia: $error\n$trace');
    _out.addError('Lalia has to be started again.', trace);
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
      if (frame == null) return;
      last = frame.number;
      final event = SessionFrameReceived(frame, before);
      before = event;
      try {
        final chat = _state.defaultChatIdHex;
        _personalChatHex = frame.channels.personalChatIdHex;
        _apply(event);
        _followDefaultChat(chat);
      } on Object catch (error, trace) {
        _failed(error, trace);
      }
    }
  }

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

  /// As [openLocal], but without a core if the profile has not joined a
  /// network or has lost its database.
  static Future<(StartStateDto, FrbCore?)> start({
    required String dataDir,
    required bool localOnly,
  }) async {
    await ensureFrbInitialized();
    final found = await startSession(dataDir: dataDir, localOnly: localOnly);
    final session = found.session;
    return (found.state, session == null ? null : FrbCore._(dataDir, session));
  }

  /// Joins the network of [join] with the keys that are in [dataDir].
  static Future<FrbCore> join({
    required String dataDir,
    required Join join,
    bool localOnly = false,
    int limit = 200,
  }) async {
    await ensureFrbInitialized();
    final opened = await openJoinedSession(
      dataDir: dataDir,
      join: join,
      localOnly: localOnly,
    );
    return FrbCore._(dataDir, opened, limit: limit);
  }

  final String dataDir;

  /// Where files go that the person asks for. Null is their Downloads.
  final String? downloads;
  final SessionOpenDto opened;
  final int _defaultLimit;
  String _personalChatHex = '';

  /// The chat with the person's own settings. The first frame names it.
  Future<String> get _personalChat async {
    await _waitForFrame((_) => _personalChatHex.isNotEmpty);
    return _personalChatHex;
  }

  final Map<WindowAddress, int> _limits = {};
  List<String> _lookingAt = const [];
  FrbAdapterState _state;

  /// Frames come from the moment that the profile is open. Whoever starts to
  /// listen later begins with the newest one.
  late final StreamController<Snapshot> _out = StreamController.broadcast(
    onListen: () {
      if (_state.rev > 0) _out.add(_state.lastSnapshot);
    },
  );
  late final Future<void> _reading;
  final List<_FrameWaiter> _waiters = [];

  @override
  Stream<Snapshot> get snapshots => _out.stream;

  FrbAdapterState get adapterState => _state;

  /// Current active window limit for [chatIdOrUiChat].
  int windowLimitFor(String chatIdOrUiChat) =>
      _limits[_messagesOf(_state.toBackendChatId(chatIdOrUiChat))] ??
      _defaultLimit;

  /// Number of open windows.
  int get visibleChatCount => _limits.length;

  /// General can become readable, or another channel, while the app is open.
  /// Its window keeps its size, and stays closed if it was closed.
  void _followDefaultChat(String before) {
    final now = _state.defaultChatIdHex;
    if (now == before) return;
    final limit = before.isEmpty
        ? _defaultLimit
        : _limits.remove(_messagesOf(before));
    if (limit == null) return;
    _limits.putIfAbsent(_messagesOf(now), () => limit);
    _show();
  }

  /// Shows that no command waits for. Closing waits, or they would come to
  /// a session that is gone.
  Future<void> _showing = Future.value();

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
        for (final MapEntry(key: address, value: limit) in _limits.entries)
          WindowRequestDto(
            chatIdHex: address.chatIdHex,
            feature: address.feature,
            item: address.item,
            limit: limit,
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
    final (next, snap) = stepFrbAdapter(_state, event);
    _state = next;
    _wakeWaiters();
    if (snap != null && !_out.isClosed) {
      _out.add(snap);
    }
  }

  @override
  void send(Command command, int seq) {
    if (_state.phase == FrbAdapterPhase.closed) return;
    final done = switch (command.op) {
      'add_file' ||
      'add_picture' => _adding = _adding.then((_) => _dispatch(command, seq)),
      _ => _dispatch(command, seq),
    };
    unawaited(done);
  }

  /// Files wait in the message field in the order in which they were chosen.
  /// Calls that run at the same time can overtake each other.
  Future<void> _adding = Future.value();

  @override
  Future<Picture?> picture(NamedFile file, {required int side}) async {
    final found = await doPicture(
      sessionId: opened.sessionId,
      file: _reference(file),
      side: side,
    );
    if (found == null) return null;
    return (width: found.width, height: found.height, rgba: found.rgba);
  }

  FileKeyDto _fileKey(Command command) => FileKeyDto(
    chatIdHex: _state.toBackendChatId(command.args['chat']! as String),
    feature: FeatureDto.chat,
    item: command.args['item']! as String,
    part_: command.args['part']! as int,
  );

  Future<void> _dispatch(Command command, int seq) async {
    try {
      switch (command.op) {
        case 'snapshot':
          final reqLimit = command.args['limit'] as int?;
          final chatArg = command.args['chat'] as String?;
          final before = command.args['before'] as String?;
          final hasThroughOrAfter =
              command.args['through'] != null || command.args['after'] != null;
          if (before != null) {
            // V1/V2: "Older messages" grows the chat's single window in `show(...)`!
            if (chatArg == null || chatArg.isEmpty) {
              _apply(CommandFailed(seq, 'page request requires chat'));
              return;
            }
            final chatHex = _state.toBackendChatId(chatArg);
            final extra = (reqLimit != null && reqLimit > 0)
                ? reqLimit
                : _defaultLimit;
            _limits[_messagesOf(chatHex)] = windowLimitFor(chatHex) + extra;
            final showNum = await _pushShow();
            final err = await _waitForShow(showNum, chatHex);
            if (err != null) {
              _apply(CommandFailed(seq, err));
              return;
            }
          } else if (!hasThroughOrAfter) {
            // V2 addition: `snapshot` with a limit updates the window size even on an
            // already-open chat and waits for THAT `show_number` (even in a quiet chat)!
            String? targetChat;
            if (chatArg != null && chatArg.isNotEmpty) {
              targetChat = _state.toBackendChatId(chatArg);
              if (reqLimit != null && reqLimit > 0) {
                _limits[_messagesOf(targetChat)] = reqLimit;
              } else {
                _limits.putIfAbsent(
                  _messagesOf(targetChat),
                  () => _defaultLimit,
                );
              }
            } else if (reqLimit != null && reqLimit > 0) {
              targetChat = _state.defaultChatIdHex;
              _limits[_messagesOf(targetChat)] = reqLimit;
            }
            if (targetChat != null) {
              final showNum = await _pushShow();
              final err = await _waitForShow(showNum, targetChat);
              if (err != null) {
                _apply(CommandFailed(seq, err));
                return;
              }
            }
          }
          _apply(CommandAnswered(seq));
        case 'submit':
          final chat = _state.toBackendChatId(command.args['chat']! as String);
          final clientId = command.args['id']! as String;
          final text = command.args['text']! as String;
          final replyId = command.args['reply'] as String?;
          final files = [
            for (final f
                in command.args['files'] as List<NamedFile>? ?? const [])
              _reference(f),
          ];
          if (files.isNotEmpty) _sentFiles[clientId] = files;
          final answer = await _saving(
            doSendPost(
              sessionId: opened.sessionId,
              chatIdHex: chat,
              clientMsgId: clientId,
              text: text,
              replyToUiIdHex: replyId,
              files: files,
            ),
            text: text,
          );
          await _finishSaved(seq, answer);
        case 'edit_post':
          final chat = _state.toBackendChatId(command.args['chat']! as String);
          final msgId = command.args['msg']! as String;
          final text = command.args['text']! as String;
          final opId = command.args['opid']! as String;
          final answer = await _saving(
            doEditPost(
              sessionId: opened.sessionId,
              chatIdHex: chat,
              opId: opId,
              targetUiIdHex: msgId,
              text: text,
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
        case 'displayed':
          final chat = _state.toBackendChatId(command.args['chat']! as String);
          final evId = command.args['event_id']! as String;
          final answer = await doMarkRead(
            sessionId: opened.sessionId,
            personalChatIdHex: await _personalChat,
            chatIdHex: chat,
            opId: newActionId(),
            targetUiIdHex: evId,
            arrival: command.args['arrival']! as int,
          );
          await _finishSaved(seq, answer);
        case 'add_file':
          final added = await doAddDraftFile(
            sessionId: opened.sessionId,
            chatIdHex: _state.toBackendChatId(command.args['chat']! as String),
            path: command.args['path']! as String,
            original: command.args['original']! as bool,
          );
          _apply(
            CommandAnswered(
              seq,
              waitingFile: added?.number,
              placeDataStays: added == null,
            ),
          );
        case 'add_picture':
          final added = await doAddDraftPicture(
            sessionId: opened.sessionId,
            chatIdHex: _state.toBackendChatId(command.args['chat']! as String),
            name: command.args['name']! as String,
            bytes: command.args['bytes']! as Uint8List,
          );
          _apply(CommandAnswered(seq, waitingFile: added.number));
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
            key: _fileKey(command),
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
                : CommandFailed(seq, 'This file is no longer in the chat.'),
          );
        case 'cancel_file':
          await doCancelFile(
            sessionId: opened.sessionId,
            key: _fileKey(command),
          );
        case 'looking':
          _lookingAt = (command.args['chats']! as List<Object?>).cast();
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
          _limits[_messagesOf(created.dmIdHex)] = _defaultLimit;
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
          if (_limits.remove(_messagesOf(dmId)) != null) {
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
    }
  }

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

  /// Actions of the person that have no answer yet.
  final Set<Future<bool>> _saves = {};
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
    final done = Completer<bool>();
    _saves.add(done.future);
    var saved = false;
    try {
      final got = await answer;
      saved = got.refusal == null;
      return got;
    } finally {
      _saves.remove(done.future);
      // The screens are gone, so closing has to tell it.
      if (!saved && !_out.hasListener) _unsaved = text ?? 'Your last change';
      done.complete(saved);
    }
  }

  @override
  Future<bool> settled() async {
    _stopAsking();
    return !(await Future.wait([..._saves])).contains(false);
  }

  /// Everything the person did is saved when this returns, and nothing
  /// more is taken: the process may end at any moment. Needs no network.
  Future<void> save() async {
    _stopAsking();
    await Future.wait([..._saves]);
    if (_unsaved case final text?) {
      throw CoreFailure('This could not be saved:\n\n$text');
    }
    _apply(const AdapterClosed());
    try {
      await stopSession(sessionId: opened.sessionId);
    } on Object catch (error) {
      throw CoreFailure('Lalia could not finish saving: $error');
    }
  }

  Future<void>? _closing;

  @override
  Future<void> close() => _closing ??= _close();

  Future<void> _close() async {
    _stopAsking();
    _apply(const AdapterClosed());
    await _showing;
    await closeSession(sessionId: opened.sessionId);
    await _reading;
    await _out.close();
  }
}
