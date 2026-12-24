import 'dart:async';
import 'dart:convert' show jsonEncode;
import 'dart:developer' show Timeline, log;

import 'package:flutter/foundation.dart';
import 'package:pool/pool.dart';

import '../core/core.dart';
import '../core/line_core.dart';
import '../core/links.dart' show noteLink;
import '../core/player_device.dart';
import '../core/protocol.dart';
import 'account.dart';
import 'calendar_time.dart';
import 'channel_choices.dart';
import 'channel_file_web.dart' if (dart.library.io) 'channel_file_io.dart';
import 'drafts.dart';
import 'drafts_web.dart' if (dart.library.io) 'drafts_io.dart';
import 'general_watch.dart';
import 'klipy.dart';
import 'launch.dart';
import 'model.dart';
import 'notes_sync.dart' show NotesSync, InFlight;
import 'path.dart';
import 'path_web.dart' if (dart.library.io) 'path_io.dart' show downloadPath;
import 'player.dart';
import 'watch.dart';

part 'store_drafts.dart';

/// Holds the current [UiState], feeds it events and carries out the
/// effects [step] asks for.  This is the only impure part of the UI
/// logic; everything it decides is decided by [step].
class Store extends ChangeNotifier {
  Store(
    this.core, {
    required String clientId,
    this.launch = launchExternal,
    this.preview,
    Klipy? klipy,
    this.editToken = newActionId,
    int Function()? clock,
    this.wallClock = _wallClock,
    this.calendarOffset = deviceOffset,
    this.player,
    SessionDrafts? drafts,
  }) : klipy = klipy ?? Klipy.fromEnvironment(),
       _displayOnly = false,
       _state = UiState(clientId: clientId),
       now = clock ?? _monotonic() {
    final storage = drafts ?? draftsFor(core);
    _drafts = storage == null
        ? null
        : _DraftQueue(this, storage, automatic: drafts == null);
    _born = now();
    // Listened to from the start and for as long as the window lives:
    // a device closes its players when nobody listens.
    _said = player?.events.listen(
      (event) => _play(DeviceSaid(event, nowMs: now(), sinceMs: _born)),
      onError: (Object e) =>
          _play(DeviceLost(e is PlayerFailure ? e.kind : 'unknown')),
      onDone: () => _play(const DeviceLost('closed')),
    );
    void receive(Snapshot s, int at) {
      _clearOpening();
      final late = _state.baseline && s.rev <= _state.core.rev;
      final request = _registrations.remove(s.seq);
      final action = _watching.remove(s.seq);
      final op = _watch.outstanding[action];
      final located = _locating.remove(s.seq);
      dispatch(
        CoreSnapshot(
          request == null && action == null && located == null
              ? s
              : s.unprompted,
          located: located == null ? null : s.seq,
        ),
      );
      if (_state.coreStopped != null) return;
      register(AccountArrived(s.account, seq: request, answer: s.answer));
      final network = _state.core.networkId != null;
      // An overtaken answer can settle a request but cannot reinstate
      // an invitation or a withdrawn file. Reconcile before using a path.
      _applyWatch(
        WatchArrived.from(
          network && late ? _state.core : s.settled,
          atMs: at,
          seq: action,
        ),
      );
      if (network) {
        _follow(at, answered: !late && s.error == null ? op : null);
      }
      if (located != null) {
        // The path and its stamp, from this one answer.
        final (file, request, streamSize) = located;
        final path = s.error == null ? s.filePath : null;
        final usable =
            path != null &&
            switch (streamSize) {
              final size? =>
                !late &&
                    s.watchStreaming &&
                    _state.file(file)?.blob.size == size &&
                    validStream(path, s.fileStamp, size),
              null when network =>
                !late &&
                    !s.watchStreaming &&
                    !(s.fileStamp?.startsWith('stream:') ?? false) &&
                    !path.contains('\x00') &&
                    pathProblem(path) == null,
              null => isFullPath(path),
            };
        final busy = s.fileError == 'file_busy' || s.errorKind == 'file_busy';
        _play(
          !usable
              ? MediaRefused(
                  file,
                  request: request,
                  kind: busy ? 'file_busy' : 'file',
                )
              : s.fileStampBad
              ? MediaRefused(file, request: request, kind: 'stamp')
              : MediaLocated(file, path, request: request, stamp: s.fileStamp),
        );
      }
      if (!network) _follow(at);
    }

    if (core case final LineCore peer) {
      _opening = peer.openingUpdates.listen((pane) {
        if (_disposed || _state.baseline || _state.coreStopped != null) return;
        if (pane == null) {
          _clearOpening();
        } else {
          _pages[pane.chats.single.id] = Store._page(this, pane);
        }
        notifyListeners();
      });
      _recovery = peer.recovery.listen((notice) {
        if (_disposed) return;
        _clearOpening();
        _historyRecovery = notice;
        notifyListeners();
      });
    }
    _snapshots = core.snapshots.listen(
      (s) {
        if (_state.coreStopped != null) return;
        // Preserve the time of arrival even while reading the checkpoint.
        final at = now();
        if (_drafts?.defer(s.settled, () => receive(s, at)) != true) {
          receive(s, at);
        }
      },
      onError: (Object e) => dispatch(CoreStopped('$e')),
      onDone: () => dispatch(const CoreStopped('The core exited.')),
    );
    register(const AccountStarted());
    // Ask for a directory first. Only visible Discord logs need message
    // bodies. Drivers without the extension return their ordinary snapshot.
    dispatch(Inject(Command.discordChannels(const [])));
  }

  // Reuse the normal transcript renderer, with its own scroll state.
  // This view never listens to the transport, restores drafts, or runs
  // effects. Its state is discarded when the ordinary reader takes over.
  Store._page(Store owner, Snapshot pane)
    : _displayOnly = true,
      core = owner.core,
      klipy = owner.klipy,
      launch = owner.launch,
      preview = null,
      editToken = owner.editToken,
      now = owner.now,
      wallClock = owner.wallClock,
      calendarOffset = owner.calendarOffset,
      player = null,
      _state = UiState(clientId: owner.state.clientId) {
    _drafts = null;
    _state
      ..core = pane
      ..windowFocused = false;
    _state.convs[pane.chats.single.id] = Conv();
    _state = step(_state, const RestorePanes(), token: editToken).state;
  }

  final bool _displayOnly;
  StreamSubscription<Snapshot?>? _opening;
  final _pages = <String, Store>{};
  PaneLayout? get openingLayout =>
      _pages.values.firstOrNull?.state.core.paneLayout;
  Store? openingPage(String chat) => _pages[chat];

  void _clearOpening() {
    for (final page in _pages.values) {
      page.dispose();
    }
    _pages.clear();
  }

  final Core core;
  final Klipy klipy;
  StreamSubscription<HistoryRecovery>? _recovery;
  HistoryRecovery? _historyRecovery;
  HistoryRecovery? get historyRecovery => _historyRecovery;

  void decideRecovery({required bool rebuild}) {
    if (_disposed || _state.baseline || _state.coreStopped != null) return;
    if (core case final LineCore peer) peer.decideRecovery(rebuild: rebuild);
  }

  late final _DraftQueue? _drafts;
  String? get unsavedDrafts {
    final targets = _drafts?.storage.unsaved;
    if (targets == null || targets.isEmpty) return null;
    return targets
        .map((target) {
          final (chat, document) = target;
          final title = document.isEmpty
              ? null
              : _state.name(noteLink(chat, document));
          final label = [
            _state.labelName(chat),
            if (document.isNotEmpty)
              title == null || title.isEmpty ? 'Shared note' : title,
          ].join(' · ');
          return '$label: Typing not saved. A newer Lalia wrote this draft. Copy your text before closing.';
        })
        .join('\n');
  }

  String? get draftWarning => switch (_drafts?.storage) {
    SessionDrafts(damaged: true) => 'Some saved drafts could not be read.',
    SessionDrafts(newer: true) => 'Some drafts were saved by a newer Lalia.',
    _ => null,
  };
  String? get draftError {
    final failure = _drafts?.failure;
    if (failure == null) return null;
    if (_drafts?.network == true) {
      final notes = _state.notes.isEmpty && _state.documents.isEmpty
          ? ''
          : ' Note edits wait for draft storage. Copy new typing before closing.';
      return '${failure.chatMessage}$notes You can still send chat messages. '
          'Pending and unsent posts may be held only in memory and lost when '
          'you close this window. Copy them first.';
    }
    return '${failure.message} Copy new typing before closing.';
  }

  bool get canSetAside => _drafts?.canSetAside ?? false;
  bool get canRetryDrafts => _drafts?.retryable ?? false;
  bool get savingDrafts => _drafts?.saving ?? false;
  bool _exitBlocked = false;
  bool get exitBlocked => _exitBlocked;
  String? get draftBackup => _drafts?.backup;
  bool get draftsUnchecked =>
      _drafts != null && !_state.baseline && _state.coreStopped != null;
  Iterable<NotesSync> get unavailableDrafts sync* {
    if (_state.core.notesPaused && _state.coreStopped == null) return;
    if (_drafts case final drafts?) yield* drafts.storage.pending;
    for (final note in _state.notes.values) {
      if (note.unavailable && note.atRisk) {
        yield note;
      }
    }
  }

  void _draftsChanged() {
    if (!_disposed) notifyListeners();
  }

  void setDraftsAside() {
    if (!canSetAside || _disposed || _state.dialog is! DraftsDialog) return;
    _drafts!.setAside();
  }

  void retryDrafts() {
    if (!canRetryDrafts || _disposed || _state.dialog is! DraftsDialog) return;
    _exitBlocked = false;
    _drafts!.retry();
  }

  void discardUnavailable(NotesSync note) {
    if (draftError != null || _disposed || _state.dialog is! DraftsDialog) {
      return;
    }
    if (note.unavailable) {
      dispatch(DiscardUnavailable(note));
      return;
    }
    _drafts?.storage.discardPending(note);
    _drafts?.pump();
    notifyListeners();
  }

  /// Makes the token of each edit to a shared note.
  final String Function() editToken;
  final Future<bool> Function(Uri) launch;
  final Future<LinkPreview?> Function(String)? preview;
  final _requests = Pool(3);
  bool _disposed = false;
  bool get closed => _disposed;
  StreamSubscription<Snapshot>? _snapshots;
  Timer? _jumpTimer;
  UiState _state;

  UiState get state => _state;

  // Geometry is sampled from the painted log, never guessed from a row
  // index. Capture only the currently visible logs at clean shutdown.
  final paneAnchors = <String, PaneAnchor>{};

  _ChannelHistory? _channelHistory;
  Future<void>? _channelIO;
  String? get channelError => _state.channelError;
  bool get channelPreferencesBusy => _channelHistory?.busy ?? false;
  // Never fetch on the default while a saved opt-out is being loaded.
  bool get externalMedia =>
      !_displayOnly &&
      !_disposed &&
      !_state.core.textOnly &&
      !_state.core.recoveryHold &&
      _state.coreStopped == null &&
      _state.channelPrefs.externalMedia &&
      (_channelHistory == null ||
          _channelHistory?._choices?.externalMedia == true);

  /// Wait for the first read before acting on an invitation. Saving mute
  /// or dim options need not delay reopening an already known selection.
  String? get initialNetworkChat =>
      _state.initialPane == null &&
          channelPreferencesBusy &&
          _state.channelPrefs.lastChat == null
      ? null
      : _state.initialNetworkChat;

  void _channelPreferences(UiState previous, UiEvent event) {
    if (_state.core.recoveryHold) {
      // The recovery reader permits draft checkpoints only. In particular,
      // browsing a restored chat must not persist a new channel selection.
      _channelHistory = null;
      return;
    }
    if (!previous.baseline || previous.channelScope != _state.channelScope) {
      _channelHistory = switch (core) {
        final DraftStore node => _ChannelHistory(
          NodeChoices(node),
          _state.channelScope,
        ),
        LocalCore(stateFile: final path?) => _ChannelHistory(
          ChannelFile(path, _state.channelScope),
          _state.channelScope,
        ),
        _ => null,
      };
    } else if (event is SetExternalMedia &&
        previous.channelPrefs != _state.channelPrefs) {
      _channelHistory?.pendingMedia = event.enabled;
    } else if (event is SetChatFont &&
        previous.channelPrefs != _state.channelPrefs) {
      _channelHistory?.pendingFont = event.variableWidth;
    } else if (event is SetMessageAlerts) {
      final history = _channelHistory;
      history?.pendingSound = event.sound ?? history.pendingSound;
      history?.pendingText = event.text ?? history.pendingText;
    } else if (event is ToggleChannelOption &&
        previous.channelPrefs != _state.channelPrefs) {
      _channelHistory?.pending[(event.chat, event.option)] = _state.channelPrefs
          .enabled(event.chat, event.option);
    } else if (_state.core.networkId != null &&
        previous.activeChat != _state.activeChat &&
        _state.activeChat != null &&
        !_state.notes.containsKey(_state.activeChat)) {
      // Saved at once, for an app that is never closed in order. During a
      // read or a write only the last of several changes waits.
      final history = _channelHistory;
      if (history == null || history.saved(_state.activeChat!)) return;
      history.pendingChat = _state.activeChat;
    } else {
      return;
    }
    _scheduleChannelIO();
  }

  void _scheduleChannelIO() {
    final history = _channelHistory;
    if (history == null || history.busy) return;
    // Order even an A -> B -> A switch behind the first A's last save.
    // Only the current opening may install a result or report an error.
    history.busy = true;
    _channelIO = (_channelIO ?? Future<void>.value()).then((_) async {
      var result = await history.drain();
      while (history.hasPending) {
        result = await history.drain();
      }
      history.busy = false;
      if (_channelHistory == history && !_disposed) dispatch(result);
    });
  }

  Future<void> flushChannelPreferences() => _channelIO ?? Future.value();

  /// The account screen's state, which [accountStep] decides.
  AccountUi get account => _account;
  AccountUi _account = AccountUi();

  /// The account's request each registration command sent answers to,
  /// by the `seq` it went out with.
  final Map<int, int> _registrations = {};

  /// This device's monotonic clock, in milliseconds: when a snapshot
  /// came, and how long ago that is when the playhead is drawn.  Read,
  /// never waited on.
  final int Function() now;

  /// Calendar instants are wall time, independent of the player's
  /// monotonic clock. Read on input, foregrounding and core arrivals.
  final int Function() wallClock;
  final CalendarOffset calendarOffset;
  int _zoneRevision = 0;
  int get zoneRevision => _zoneRevision;

  void timeZoneChanged() {
    _zoneRevision++;
    notifyListeners();
  }

  void dayChanged() => notifyListeners();

  static int _wallClock() => DateTime.now().millisecondsSinceEpoch;
  CalendarMoment get calendarTime =>
      (nowMs: wallClock(), offset: calendarOffset);

  /// The one clock for the room's playhead and for what a player says
  /// (`at_us`): microseconds of `CLOCK_MONOTONIC` on Linux, kept in
  /// milliseconds.  [Timeline.now] reads that clock with its own origin
  /// (the VM's `Timeline_getTraceClock` is `OS::GetCurrentMonotonicMicros`,
  /// which on Linux is `clock_gettime(CLOCK_MONOTONIC)`), so it gives
  /// the origin once; a [Stopwatch], which runs on the same clock but
  /// counts from its own start, carries it forward.  Where the origin
  /// cannot be had the clock still runs, from zero, and a player's
  /// moments are then seen not to be on it (`PlayerUi.foreign`).
  static int Function() _monotonic() {
    final origin = Timeline.now;
    final watch = Stopwatch()..start();
    return () =>
        ((origin > 0 ? origin : 0) + watch.elapsedMicroseconds) ~/ 1000;
  }

  /// What the window adds to the core's watch room, which [watchStep]
  /// decides.
  WatchUi get watch => _watch;
  WatchUi _watch = WatchUi();

  bool get usingMedia =>
      _playing.active ||
      _playing.host != null ||
      _joining != null ||
      _watch.busy ||
      _watch.room?.joined == true ||
      _state.voicePending != null ||
      _state.voiceReview != null ||
      (_state.voice?.phase ?? VoicePhase.idle) != VoicePhase.idle;

  /// The room's request each watch command sent answers to, by the
  /// `seq` it went out with.
  final Map<int, int> _watching = {};

  /// Whether the event sent a watch command.
  bool watching(WatchEvent event, {WatchRoom? observed}) {
    if (_state.core.networkId != null) {
      // Only the core and the measured player supply these inputs.
      if (event is WatchArrived ||
          event is HostFile ||
          event is PlayerInPlace) {
        return false;
      }
      if (observed != null &&
          (observed.session != _watch.room?.session ||
              observed.chat != _watch.room?.chat ||
              observed.mediaId != _watch.room?.mediaId ||
              observed.revision != _watch.room?.revision)) {
        return false;
      }
      if (_watch.room?.localOnly == true && !_playing.active) {
        // Keyboard shortcuts and a scrub begun before the missing block
        // must stop with the decoder, just like the transport buttons.
        if (event is TogglePressed ||
            event is SeekBy ||
            event is ScrubMoved ||
            event is ScrubEnded ||
            event is ActionPressed &&
                event.op != 'leave' &&
                event.op != 'escape') {
          return false;
        }
      }
    }
    return _applyWatch(event);
  }

  bool _applyWatch(WatchEvent event) {
    final view = _state.core;
    final disabled =
        view.textOnly ||
        view.networkId != null &&
            (!view.generalWatch && view.generalRoom?.localOnly != true ||
                _state.coreStopped != null);
    if (disabled && event is! WatchStopped) {
      if (event is! WatchArrived) return false;
      // Settle outstanding requests without offering a stale room or
      // triggering automatic ready/dismiss commands.
      event = WatchArrived(
        watches: false,
        available: false,
        chats: const [],
        room: null,
        atMs: event.atMs,
        seq: event.seq,
      );
    }
    final (next, effects) = watchStep(_watch, event);
    if (view.networkId != null &&
        event is ActionPressed &&
        event.op == 'join' &&
        effects.isNotEmpty) {
      _joining = (next.room!.session, next.room!.chat, next.room!.mediaId);
      _streaming = view.watchStreaming;
    }
    if (disabled) next.open = false;
    _watch = next;
    _checkHost();
    notifyListeners();
    for (final WatchSend(:command, :seq) in effects) {
      _watching[_state.nextSeq] = seq;
      dispatch(Inject.watch(command, view));
    }
    return effects.isNotEmpty;
  }

  /// The device a room's media is played with, if this build has one.
  final PlayerDevice? player;

  /// The room's player, which [playerStep] decides.
  PlayerUi _playing = PlayerUi();

  /// What the room's surface shows of it; null where there is no device
  /// to play with, or no player is wanted.
  PlayerView? get playerShown =>
      player == null ? null : playerView(_playing, streaming: _streaming);

  /// What is shown of the file the person asked to watch together,
  /// while they are asked whether to.
  HostView? get hostShown =>
      player == null ? null : hostView(_playing, streaming: _streaming);

  /// Whether "Watch together" is offered on [f]'s card: this device can
  /// play it and a room can be hosted in its chat now.
  bool canHostFile(FileRow f) =>
      player != null &&
      _state.canPlayFile(f) &&
      _state.coreStopped == null &&
      (_state.core.networkId != null || validWatchMedia(fileMediaId(f))) &&
      _watch.canHostIn(f.chat);

  HostOffer _offer(FileRow f) =>
      offerFor(f, network: _state.core.networkId != null);

  /// "Watch together" on a file's card: opens it here, paused, and asks.
  /// Nothing is hosted until [confirmHost].
  void hostFile(FileKey file) {
    final f = _state.file(file);
    if (f == null || !canHostFile(f) || _state.dialog is WatchHostDialog) {
      return;
    }
    dispatch(HostFileOpened(file));
    if (_state.dialog is WatchHostDialog) {
      _streaming = _state.core.watchStreaming;
      _play(HostAsked(_offer(f)));
    }
  }

  /// The person saw the title, the chat and the length, and said yes.
  void confirmHost() {
    _checkHost();
    if (_state.dialog is WatchHostDialog) _play(const HostConfirmed());
  }

  /// A withdrawn offer, changed file or lost route invalidates this
  /// question for good. Leave the explanation up until it is dismissed.
  void _checkHost() {
    final offer = _playing.host;
    if (offer == null) return;
    if (_streaming != _state.core.watchStreaming) {
      _play(const HostCancelled());
      return;
    }
    if (_playing.confirmed) {
      if (_state.core.networkId != null &&
          (_state.coreStopped != null ||
              _state.generalWatchFile(offer.mediaId, offer.file.chat) ==
                  null)) {
        _play(const HostCancelled());
      }
      return;
    }
    final f = _state.file(offer.file);
    if (_state.dialog is! WatchHostDialog ||
        f == null ||
        !canHostFile(f) ||
        _offer(f) != offer ||
        _playing.locating == null && _state.fileBusy(f)) {
      _play(const HostCancelled());
    }
  }

  /// Bind the answer to the requested file, attempt and, for a stream,
  /// the plaintext size of the offer when we asked.
  final Map<int, (FileKey, int, int?)> _locating = {};

  /// What the players say.
  StreamSubscription<PlayerEvent>? _said;

  /// When, on [now]'s clock, this store began.
  int _born = 0;

  // A preview grants no playback. Bind Join to the room and file seen
  // at the click, even if other views arrive before its answer.
  (String?, String?, String?)? _joining;

  // A change of playback mode needs a new choice, not an automatic
  // fallback from streaming to opening a full decrypted file.
  bool _streaming = false;

  WatchRoom? _playerRoom(Snapshot view, String? answered) {
    final room = _watch.room;
    if (view.networkId == null) return room;
    if (_streaming != view.watchStreaming) {
      _joining = null;
      return null;
    }
    final joining =
        room != null && _joining == (room.session, room.chat, room.mediaId);
    if (!joining || !_watch.outstanding.containsValue('join')) _joining = null;
    if (room == null) return null;
    final wanted = _playing.wanted;
    final following =
        wanted?.session == room.session &&
        wanted?.chat == room.chat &&
        wanted?.media == room.mediaId;
    final prior = _playing.basis?.room;
    if (room.localOnly || prior?.localOnly == true && following) {
      return room.localOnly &&
              following &&
              prior != null &&
              prior.solo &&
              prior.me == room.me &&
              prior.durationMs == room.durationMs
          ? room
          : null;
    }
    if (!room.joined) return following && room.canContinue ? room : null;
    // Only a successful answer to this guest's explicit choice can carry
    // the player to another session. A new invitation never takes it over.
    if ((answered == 'solo' || answered == 'rehost') &&
        prior != null &&
        prior.canContinue &&
        room.solo == (answered == 'solo') &&
        room.host == view.localEndpoint &&
        room.session != prior.session &&
        room.chat == prior.chat &&
        room.mediaId == prior.mediaId &&
        room.durationMs == prior.durationMs) {
      return room;
    }
    final hosting =
        _playing.confirmed &&
        room.host == view.localEndpoint &&
        room.chat == _playing.host?.file.chat &&
        room.mediaId == _playing.host?.mediaId;
    return joining || following || hosting ? room : null;
  }

  Media _roomMedia(WatchRoom room) => _state.core.networkId == null
      ? mediaOf(room, _state.core.files ?? const [])
      : generalMediaOf(
          _state.generalWatchFile(room.mediaId, room.chat, playable: false),
          streaming: _state.core.watchStreaming,
        );

  /// Locate a preview exactly as the player would, without opening media.
  /// Paired offers can arrive before their posts; samples have no post.
  FileKey? get inviteFile {
    final room = _watch.room;
    if (_watch.open ||
        room == null ||
        room.status != 'preview' && room.status != 'dismissed') {
      return null;
    }
    final key = switch (_roomMedia(room)) {
      MediaAbsent() => null,
      MediaHere(:final file) || MediaAway(:final file) => file,
    };
    if (key != null && !_watch.network) {
      final file = _state.file(key);
      if (file == null || _state.filePost(file) == null) return null;
    }
    return key;
  }

  /// Shows the player the room as it now is.
  void _follow(int atMs, {String? answered}) {
    if (player == null) return;
    final view = _state.core;
    final room = _playerRoom(view, answered);
    final network = view.networkId != null;
    _play(
      RoomShown(
        room: room,
        simulated: _watch.simulated,
        network: network,
        hosting: _watch.outstanding.containsValue('host'),
        media: room == null ? null : _roomMedia(room),
        atMs: atMs,
      ),
    );
  }

  void playing(PlayerInput input) {
    // Network paths and device reports come only from their consumers
    // above, never from a room widget.
    if (_state.core.networkId != null &&
        input is! ReloadPressed &&
        input is! RetryPressed) {
      return;
    }
    _play(input);
  }

  void _play(PlayerInput input) {
    final device = player;
    if (device == null || _disposed) return;
    final (next, effects) = playerStep(_playing, input);
    _playing = next;
    notifyListeners();
    for (final effect in effects) {
      switch (effect) {
        case LocateMedia(:final file, :final request):
          final view = _state.core;
          final media = _playing.host?.mediaId ?? _playing.wanted?.media;
          final card = _state.generalWatchFile(media, file.chat);
          final allowed = view.networkId == null
              ? _state.canShare(file.chat)
              : card != null && card.sameKey(file.chat, file.sender, file.id);
          if (_state.coreStopped != null || !allowed) {
            _play(MediaRefused(file, request: request));
            break;
          }
          if (_playing.host != null && _state.diskBusy) {
            _play(MediaRefused(file, request: request, kind: 'file_busy'));
            break;
          }
          _locating[_state.nextSeq] = (
            file,
            request,
            view.watchStreaming ? card?.blob.size : null,
          );
          dispatch(
            Inject.watch(
              Command.file(
                op: view.playerOp,
                chat: file.chat,
                id: file.id,
                sender: file.sender,
              ),
              view,
              locating: file,
            ),
          );
        case OpenPlayer(
          player: final id,
          :final path,
          :final revision,
          :final stamp,
        ):
          unawaited(_start(device, id, path, revision, stamp));
        case SetTarget(player: final id, :final target):
          unawaited(_aim(device, id, target));
        case ClosePlayer(player: final id):
          unawaited(_close(device, id));
        case ReportReady(:final session, :final target):
          _applyWatch(PlayerInPlace(session, target));
        case HostRoom(:final offer, :final durationMs):
          final sent = _applyWatch(
            HostFile(
              chat: offer.file.chat,
              mediaId: offer.mediaId,
              title: offer.title,
              durationMs: durationMs,
            ),
          );
          if (sent) {
            dispatch(const HostFileClosed());
          } else {
            _play(const HostCancelled());
          }
      }
    }
  }

  Future<void> _start(
    PlayerDevice device,
    int id,
    String path,
    int revision,
    String? stamp,
  ) async {
    try {
      final surface = await device.open(id, path, revision, stamp: stamp);
      _play(DeviceOpened(id, surface, nowMs: now()));
    } on PlayerFailure catch (e) {
      _play(DeviceRefused(id, e.kind));
    }
  }

  Future<void> _aim(PlayerDevice device, int id, PlayerTarget target) async {
    try {
      await device.target(id, target);
    } on PlayerFailure catch (e) {
      // A player that does not take its target is not following.
      _play(TargetRefused(id, target.revision, e.kind));
    }
  }

  Future<void> _close(PlayerDevice device, int id) async {
    try {
      await device.close(id);
    } on PlayerFailure {
      // It is gone either way.
    }
  }

  void _stopped() {
    _registrations.clear();
    _watching.clear();
    _locating.clear();
    _joining = null;
    watching(const WatchStopped());
    _follow(now());
    register(const AccountArrived(null));
  }

  void register(AccountEvent event) {
    final (next, effects) = accountStep(_account, event);
    _account = next;
    notifyListeners();
    for (final effect in effects) {
      switch (effect) {
        case AccountSend(:final command, :final seq):
          _registrations[_state.nextSeq] = seq;
          dispatch(Inject(command));
        case OpenBrowser(:final page, :final seq):
          // A simulator's page leads nowhere, and its confirmation is a
          // control on the account screen: no browser is opened for it.
          if (_state.core.simulated) {
            register(BrowserSimulated(seq));
          } else {
            unawaited(_browse(page, seq));
          }
      }
    }
  }

  /// Hands a registration page to the browser.  Unlike a link in a
  /// message it is private, so a failure never shows or keeps it.
  Future<void> _browse(Uri page, int seq) async {
    var opened = false;
    try {
      opened = await launch(page);
    } on Exception {
      // A missing handler may be reported as false or a platform exception.
    }
    if (!_disposed) register(opened ? BrowserOpened(seq) : BrowserFailed(seq));
  }

  void dispatch(UiEvent event) {
    if (_disposed || event is CoreSnapshot && _state.coreStopped != null) {
      return;
    }
    if (_displayOnly) {
      if (event is Scrolled) {
        _state = step(_state, event, token: editToken).state;
        notifyListeners();
      }
      return;
    }
    if (event is CoreStopped) _clearOpening();
    final drafts = _drafts;
    if (event is NoteInput ||
        event is DraftChanged && drafts?.network == true) {
      _exitBlocked = false;
    }
    // Never replay an early Enter against a composer restored from disk.
    if (event is Submit && drafts?.starting == true) return;
    if (drafts != null &&
        drafts.starting &&
        drafts.defer(
          event is CoreSnapshot ? event.snapshot : null,
          () => dispatch(event),
        )) {
      return;
    }
    final previous = _state;
    final result = step(
      _state,
      event,
      token: editToken,
      calendarTime: _state.dialog is CalendarDialog ? calendarTime : null,
    );
    _state = result.state;
    if (_state.baseline &&
        (event is CoreSnapshot ||
            event is ChannelInput ||
            previous.activeChat != _state.activeChat)) {
      _channelPreferences(previous, event);
    }
    if (event is ChannelInput) {
      notifyListeners();
      return;
    }
    drafts?.capture(event, result.effects);
    // Run once, in input order even when startup deferred the stop or a
    // changed profile ended the driver while processing a snapshot.
    if (previous.coreStopped == null && _state.coreStopped != null) {
      _stopped();
    }
    _checkHost();
    notifyListeners();
    for (final effect in result.effects) {
      switch (effect) {
        case LaunchLink(:final uri):
          unawaited(_open(uri));
        case FetchPreview(:final chat, :final id, :final url):
          final fetch = preview;
          if (fetch == null || !externalMedia || isKlipyGif(url)) continue;
          final epoch = result.state.previewEpoch;
          bool current() =>
              !_disposed &&
              externalMedia &&
              _state.coreStopped == null &&
              _state.canShare(chat) &&
              _state.previewEpoch == epoch;
          unawaited(
            _requests.withResource(() async {
              if (!current()) return;
              final details = await fetch(url);
              if (!current() || details == null || details.url != url) return;
              final row = _state.row(chat, id);
              if (row != null &&
                  row.outgoing &&
                  row.status != 'rejected' &&
                  row.preview == null) {
                dispatch(Inject(Command.preview(chat, id, details)));
              }
            }),
          );
        case OpenFile(:final path):
          unawaited(_open(fileAddress(path)));
        case PrepareDownload request:
          unawaited(
            downloadPath(request.destination, request.filename).then((path) {
              if (!_disposed) dispatch(DownloadReady(request, path));
            }),
          );
        case SendCommand(:final command, :final seq):
          if (command.op == 'edit' && drafts != null) continue;
          if (command.op == 'submit' && drafts?.network == true) continue;
          core.send(command, seq);
        case StartJumpTimer(:final token):
          _jumpTimer?.cancel();
          _jumpTimer = Timer(jumpWait, () => dispatch(JumpTimeout(token)));
      }
    }
    drafts?.pump();
    // A jump that ended some other way no longer needs its timer.
    if (_state.jump == null) _jumpTimer?.cancel();
  }

  Future<void> _open(Uri uri) async {
    try {
      if (await launch(uri)) return;
    } on Exception {
      // A missing handler may be reported as false or a platform exception.
    }
    if (_disposed) return;
    // A failed launch must not turn a private export path into a link.
    dispatch(
      uri.scheme == 'file'
          ? const ShowStatus('The copy was saved but could not be opened.')
          : LinkFailed(uri.toString()),
    );
  }

  /// Wait for saves already requested, including changes coalesced while
  /// a write was in progress. An edit reply may arrive separately later.
  Future<bool> flushDrafts() async {
    await _drafts?.flush();
    return draftError == null && unsavedDrafts == null;
  }

  Future<bool>? _exit;

  // Opening a moved profile leaves its checkpoint untouched. Keep offering
  // review on open, but don't ask to discard work that doesn't exist.
  bool get _onlyForeignDrafts =>
      _drafts?.network == true &&
      _drafts?.failure == DraftFailure.foreign &&
      _state.pending.isEmpty &&
      !_state.convs.values.any((c) => c.hasDraft || c.copies.isNotEmpty) &&
      !_state.notes.values.any((note) => note.atRisk);

  /// A normal window close waits for disk. On failure give the person
  /// a chance to copy their work or retry before closing anyway.
  Future<bool> requestExit({
    bool forSetup = false,
    bool keepHeld = false,
    Future<void> Function()? closeWindow,
  }) => _exit ??= _requestExit(
    forSetup,
    keepHeld,
    closeWindow,
  ).whenComplete(() => _exit = null);

  Future<bool> _requestExit(
    bool forSetup,
    bool keepHeld,
    Future<void> Function()? closeWindow,
  ) async {
    if (_disposed) {
      await flushChannelPreferences();
      return true;
    }
    // What the node refuses at the last moment must still reach the screens:
    // they say why, and a text is in its field again. What waits for its
    // draft is sent first.
    await _drafts?.flush();
    if (core case final DraftStore node when !await node.settled()) {
      return false;
    }
    // Switching to setup must release the profile but is never consent
    // to discard drafts, even after a blocked window close.
    if (!await flushDrafts() &&
        !_onlyForeignDrafts &&
        (forSetup || !_exitBlocked)) {
      if (!forSetup) _exitBlocked = true;
      dispatch(const ReviewDrafts());
      // A different modal can prevent the warning from being shown.
      if (_state.dialog is! DraftsDialog) _exitBlocked = false;
      return false;
    }
    // An invitation can arrive while the switch is waiting on draft I/O.
    if (forSetup && _state.inFriends && usingMedia) return false;
    // The core checkpoints local reading positions on EOF, independently
    // of whether this platform has a draft writer.
    await close();
    if (_state.coreStopped == null) {
      if (core case LineCore peer when _state.core.recoveryHold) {
        if (keepHeld) peer.sendLine('{"op":"keep_held"}');
        await peer.finishRecovery();
      } else if (forSetup || closeWindow == null) {
        await core.close();
      } else {
        await closeWindow();
      }
    }
    return true;
  }

  /// Detach from the core immediately and drain local writes without
  /// releasing any further edits. The caller owns the core process.
  Future<void> close() async {
    if (!_disposed) dispose();
    if (_channelIO case final pending?) await pending;
    await _drafts?.close();
  }

  @override
  void dispose() {
    _clearOpening();
    unawaited(_opening?.cancel());
    if (core case LineCore peer when !_displayOnly) {
      if (_state.checkpointPanes(paneAnchors) case final layout?) {
        peer.sendLine(
          jsonEncode({
            'op': 'pane-layout',
            'database': _state.core.layoutDatabase,
            'layout': layout.toJson(),
          }),
        );
      }
    }
    unawaited(flushChannelPreferences());
    _disposed = true;
    unawaited(_drafts?.close());
    unawaited(_requests.close());
    _jumpTimer?.cancel();
    unawaited(_snapshots?.cancel());
    unawaited(_recovery?.cancel());
    // A player does not outlive the window.
    final device = player, open = _playing.player ?? _playing.opening;
    if (device != null && open != null) unawaited(_close(device, open));
    unawaited(_said?.cancel());
    super.dispose();
  }
}

/// One opening of one history. The UI applies toggles immediately. Until
/// disk catches up, remember the last explicit choice for each control:
/// "Mute" during a slow read must never unmute an already muted channel.
class _ChannelHistory {
  _ChannelHistory(this._file, this.scope);
  final ChoiceStore _file;
  final ChannelScope scope;
  final pending = <(String, SidebarOption), bool>{};
  String? pendingChat;
  bool? pendingFont;
  bool? pendingMedia;
  bool? pendingSound;
  bool? pendingText;
  bool get hasPending =>
      pending.isNotEmpty ||
      pendingChat != null ||
      pendingFont != null ||
      pendingMedia != null ||
      pendingSound != null ||
      pendingText != null;
  bool busy = false;
  bool saved(String chat) => !busy && _choices?.lastChat == chat;
  late final _opened = _open();
  ChannelPreferences? _choices;

  /// Said until the app ends, because the next change removes the reason.
  String? _notice;

  Future<void> _open() async {
    try {
      final saved = await _file.read();
      if (saved == null) {
        _notice =
            'The settings that were saved on this device cannot be read. '
            'What you choose now is saved.';
      }
      _choices = saved ?? const ChannelPreferences();
    } on Object {
      // Never replace an unreadable file with this session's choices.
      _choices = null;
    }
  }

  Future<ChannelPreferencesReceived> drain() async {
    await _opened;
    final loaded = _choices;
    final chat = pendingChat;
    pendingChat = null;
    final font = pendingFont;
    pendingFont = null;
    final media = pendingMedia;
    pendingMedia = null;
    final sound = pendingSound;
    pendingSound = null;
    final text = pendingText;
    pendingText = null;
    if (loaded == null) {
      pending.clear();
      return ChannelPreferencesReceived(
        scope,
        null,
        error: 'Cannot load channel options. Changes apply this session only.',
      );
    }
    var choices = loaded;
    var error = _notice;
    if (pending.isNotEmpty ||
        chat != null && chat != loaded.lastChat ||
        font != null && font != loaded.variableWidth ||
        media != null && media != loaded.externalMedia ||
        sound != null && sound != loaded.messageSound ||
        text != null && text != loaded.messageText) {
      choices = choices.copyWith(
        lastChat: chat,
        variableWidth: font,
        externalMedia: media,
        messageSound: sound,
        messageText: text,
      );
      for (final MapEntry(key: (id, option), :value) in pending.entries) {
        choices = choices.toggle(id, option, target: value);
      }
      pending.clear();
      _choices = choices;
      try {
        await _file.write(choices);
      } on Object {
        error =
            'Could not save channel options. Changes apply this session only.';
      }
    }
    return ChannelPreferencesReceived(scope, choices, error: error);
  }
}
