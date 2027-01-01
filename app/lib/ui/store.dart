import 'dart:async';
import 'dart:convert' show jsonEncode;
import 'dart:developer' show Timeline, log;
import 'dart:math' show min;

import 'package:flutter/foundation.dart';

import '../core/app_menu.dart';
import '../core/core.dart';
import '../core/extensions.dart';
import '../core/frb/api/extension_window.dart'
    show
        ExtensionFailureDto,
        ExtensionPhaseDto,
        ExtensionRunDto,
        ExtensionStopDto,
        ExtensionSubmissionDto;
import '../core/frb/api/folders.dart' show FileChangeDto, FolderFileDto;
import '../core/line_core.dart';
import '../core/links.dart' show mentionedWriters;
import '../core/locked.dart';
import '../core/note_desk.dart' show NotesCore;
import '../core/player_device.dart';
import '../core/protocol.dart';
import '../core/search.dart';
import '../core/shared_folders.dart';
import '../core/subtitle_files.dart';
import '../core/talk_portal.dart';
import '../core/voice.dart';
import 'account.dart';
import 'calendar_time.dart';
import 'channel_choices.dart';
import 'channel_file_io.dart';
import 'desktop_media.dart';
import 'drafts.dart';
import 'drafts_io.dart';
import 'film.dart';
import 'general_watch.dart';
import 'klipy.dart';
import 'launch.dart';
import 'mention_names.dart';
import 'model.dart';
import 'path.dart';
import 'path_io.dart' show downloadPath;
import 'player.dart';
import 'player_channel.dart' show LocalSound;
import 'subtitle_choices.dart';
import 'theme_file.dart';
import 'watch.dart';

part 'store_drafts.dart';
part 'store_extensions.dart';
part 'store_talk.dart';

/// Holds the current [UiState], feeds it events and carries out the
/// effects [step] asks for.  This is the only impure part of the UI
/// logic; everything it decides is decided by [step].
class Store extends ChangeNotifier {
  Store(
    this.core, {
    required String clientId,
    this.launch = launchExternal,
    Klipy? klipy,
    int Function()? clock,
    this.wallClock = _wallClock,
    this.calendarOffset = deviceOffset,
    this.player,
    this.filmLog,
    SessionDrafts? drafts,
    NodeChoices? openingChoices,
    TalkPortal? talkPortal,
  }) : klipy = klipy ?? Klipy.fromEnvironment(),
       _displayOnly = false,
       _state = UiState(
         clientId: clientId,
         matchWindow: core is SearchingCore
             ? core.matchWindow
             : referenceMatches,
       ),
       now = clock ?? _monotonic() {
    _portal = talkPortal;
    _openingChoices = openingChoices;
    if (openingChoices?.openingTheme(core) case final theme?) {
      // All the other preferences wait for the first history as usual.
      _state.channelPrefs = ChannelPreferences(theme: theme);
      _theme.value = theme;
    }
    final storage = drafts ?? draftsFor(core);
    _drafts = storage == null ? null : _DraftQueue(this, storage);
    _born = now();
    if (core case final ExtensionHost host) {
      unawaited(_checkExtensions(host));
    }
    // Listened to from the start and for as long as the window lives:
    // a device closes its players when nobody listens.
    _said = player?.events.listen(
      (event) => _play(DeviceSaid(event, nowMs: now(), sinceMs: _born)),
      onError: (Object e) =>
          _play(DeviceLost(e is PlayerFailure ? e.kind : 'unknown')),
      onDone: () => _play(const DeviceLost('closed')),
    );
    if (player case final LocalSound sound) {
      sound.chosen.addListener(_keepVolume);
    }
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
      onError: (Object e) {
        if (e is LockedCore) locked = e;
        dispatch(CoreStopped('$e'));
      },
      onDone: () => dispatch(const CoreStopped('The core exited.')),
    );
    if (core case final VoiceCore core) {
      _voice = core.voice.listen(
        (view) {
          dispatch(VoiceTold(view));
          _followRoom();
        },
        onError: _voiceFailed,
        onDone: () {
          dispatch(const VoiceEnded());
          _followRoom();
        },
      );
    }
    if (_folders case final core?) {
      core.folders.addListener(_foldersTold);
      core.folderAnswers.addListener(_foldersAnswered);
      _foldersTold();
    }
    register(const AccountStarted());
    // Ask for a directory first. Only visible Discord logs need message
    // bodies. Drivers without the extension return their ordinary snapshot.
    dispatch(Inject(Command.discordChannels(const [])));
  }

  void _foldersTold() => dispatch(FoldersTold(_folders!.folders.value));
  void _foldersAnswered() =>
      dispatch(FoldersAnswered(_folders!.folderAnswers.value));

  // Reuse the normal transcript renderer, with its own scroll state.
  // This view never listens to the transport, restores drafts, or runs
  // effects. Its state is discarded when the ordinary reader takes over.
  Store._page(Store owner, Snapshot pane)
    : _displayOnly = true,
      core = owner.core,
      klipy = owner.klipy,
      launch = owner.launch,
      now = owner.now,
      wallClock = owner.wallClock,
      calendarOffset = owner.calendarOffset,
      player = null,
      filmLog = null,
      _state = UiState(
        clientId: owner.state.clientId,
        matchWindow: owner.state.matchWindow,
      ) {
    _drafts = null;
    _state
      ..core = pane
      ..windowFocused = false;
    _state.convs[pane.chats.single.id] = Conv();
    _state = step(_state, const RestorePanes()).state;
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
  ExtensionHost? _extensionHost;
  late final String _commandWindow = newActionId();
  BigInt _submission = BigInt.zero;
  bool _checkingExtensions = false;
  _SavedReview? _review;

  Future<void> _checkExtensions(ExtensionHost host) async {
    _checkingExtensions = true;
    try {
      if (await host.extensionWindow.available() &&
          !_disposed &&
          _state.coreStopped == null) {
        _extensionHost = host;
      }
    } on Object {
      // An unavailable host has no action on a saved card.
    } finally {
      _checkingExtensions = false;
      if (!_disposed) notifyListeners();
    }
  }

  /// Why the core stopped, if its database is damaged.
  LockedCore? locked;

  /// The same core, if it has shared folders.
  late final FolderStore? _folders = switch (core) {
    final FolderStore core => core,
    _ => null,
  };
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
        .map(
          (chat) =>
              '${_state.labelName(chat)}: Typing not saved. A newer Lalia '
              'wrote this draft. Copy your text before closing.',
        )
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
    return '${failure.message} You can still send chat messages. '
        'Pending and unsent posts may be held only in memory and lost when '
        'you close this window. Copy them first.';
  }

  bool get canSetAside => _drafts?.canSetAside ?? false;
  bool get savingDrafts => _drafts?.saving ?? false;

  /// The way out that was refused last, because typing was not saved: the name
  /// of its button, or null for the window itself. Taken again it goes on.
  ({String? button})? _refusedExit;

  /// What the person loses by taking that way again.
  String? get exitWarning => switch (_refusedExit) {
    _? when draftError == null && unsavedDrafts == null => null,
    (button: final button?) =>
      'Lalia could not save what you typed last. '
          'Press “$button” once more to go on without it.',
    (button: null) =>
      'Close the window again to exit without saving new typing.',
    null => null,
  };
  String? get draftBackup => _drafts?.backup;
  bool get draftsUnchecked =>
      _drafts != null && !_state.baseline && _state.coreStopped != null;

  /// Every text that is here alone, or perhaps so, with those of the notes.
  List<Unsent> get unsent => [
    ..._state.unsent,
    if (core case final NotesCore core)
      for (final (:chat, :words) in core.unsavedNotes)
        (title: '${_state.labelName(chat)} · Note · Not saved', text: words),
  ];

  void _draftsChanged() {
    if (!_disposed) notifyListeners();
  }

  void setDraftsAside() {
    if (!canSetAside || _disposed || _state.dialog is! DraftsDialog) return;
    _drafts!.setAside();
  }

  final Future<bool> Function(Uri) launch;
  bool _disposed = false;
  bool get closed => _disposed;
  StreamSubscription<Snapshot>? _snapshots;
  StreamSubscription<VoiceView>? _voice;
  TalkPortal? _portal;
  TalkControls? _talk;
  TalkControls get talk => _talk ??= TalkControls._(this);

  void _voiceFailed(Object error) {
    debugPrint('voice: $error');
    dispatch(VoiceEnded(error));
    _followRoom();
  }

  /// False if the core throws. What else is to be done at the time must
  /// still happen.
  bool _askVoice(VoiceDeed deed) {
    try {
      (core as VoiceCore).doVoice(deed);
      return true;
    } on Object catch (error) {
      debugPrint('voice: $error');
      return false;
    }
  }

  Timer? _jumpTimer;
  UiState _state;

  UiState get state => _state;

  MentionNames? _mentionNames;
  MentionNames get mentionNames {
    final names = _mentionNames;
    if (names != null && names.roster == mentionRoster(state.core)) {
      return names;
    }
    return _mentionNames = MentionNames(state.core);
  }

  // Geometry is sampled from the painted log, never guessed from a row
  // index. Capture only the currently visible logs at clean shutdown.
  final paneAnchors = <String, PaneAnchor>{};

  _ChannelHistory? _channelHistory;
  NodeChoices? _openingChoices;
  Future<void>? _channelIO;
  String? get channelError => _state.channelError;
  final _theme = ValueNotifier<SharedTheme?>(null);
  ValueListenable<SharedTheme?> get theme => _theme;
  bool get hasDeviceSettings => _channelHistory != null;
  bool get channelPreferencesBusy => _channelHistory?.busy ?? false;

  /// The initial defaults may reveal text the person chose to hide. Wait
  /// until the saved choices have reached the UI, including any early edits.
  bool get alertPreferencesReady =>
      _state.baseline &&
      !_state.core.recoveryHold &&
      _state.coreStopped == null &&
      (_channelHistory?.alertsReady ?? true);

  /// Wait for the saved choice before asking the worker to load Strong.
  Set<VoiceEffect> get voiceEffectsOff {
    final off = _state.channelPrefs.effectsOff;
    if (_channelHistory?.waitingForNoise == true) {
      return {...off, VoiceEffect.strong};
    }
    return off;
  }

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
  String? get initialNetworkChat {
    if (_channelHistory?.restoreWindow == true) return null;
    final last = _state.channelPrefs.lastChat;
    if (_state.initialPane == null &&
        last != null &&
        extensionPublisher(last) != null) {
      if (_checkingExtensions) return null;
      if (extensionsAvailable) return last;
    }
    return _state.initialNetworkChat;
  }

  void _channelPreferences(UiState previous, UiEvent event) {
    final chat = _state.keptChat;
    final opening = _openingChoices;
    _openingChoices = null;
    if (_state.core.recoveryHold) {
      // The recovery reader permits draft checkpoints only. In particular,
      // browsing a restored chat must not persist a new channel selection.
      _channelHistory = null;
      return;
    }
    if (!previous.baseline || previous.channelScope != _state.channelScope) {
      _channelHistory = switch (core) {
        final DraftStore node => _ChannelHistory(
          opening ?? NodeChoices(node),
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
    } else if (event is SetVoiceEffect &&
        previous.channelPrefs != _state.channelPrefs) {
      _channelHistory?.pendingEffects[event.effect] = event.enabled;
    } else if (event is SetNoiseChoice &&
        previous.channelPrefs != _state.channelPrefs) {
      _channelHistory?.waitingForNoise = false;
      _channelHistory?.pendingEffects.addAll(event.choice.switches);
    } else if (event is SetFilmVolume &&
        previous.channelPrefs != _state.channelPrefs) {
      _channelHistory?.pendingVolume = event.level;
    } else if (event is SetFilmSound &&
        previous.channelPrefs != _state.channelPrefs) {
      _channelHistory?.pendingLanguage = event.language;
    } else if (event is SetFilmSubtitles &&
        previous.channelPrefs != _state.channelPrefs) {
      final history = _channelHistory;
      history?.pendingSubtitles = history.pendingSubtitles.withChanges(
        event.changes,
      );
    } else if (event is SetSpeechMark &&
        previous.channelPrefs != _state.channelPrefs) {
      _channelHistory?.pendingMark = (event.mark,);
    } else if (event is SetChatFont &&
        previous.channelPrefs != _state.channelPrefs) {
      _channelHistory?.pendingFont = event.variableWidth;
    } else if (event is SetLineChoice && event.scope == _state.channelScope) {
      _channelHistory?.pendingLines[event.choice] = event.value;
    } else if (event is NoLongerAdminRead &&
        previous.channelPrefs != _state.channelPrefs) {
      _channelHistory?.pendingAdmin = false;
    } else if (event is ListChoice &&
        previous.channelPrefs != _state.channelPrefs) {
      _channelHistory?.pendingList.add((event, previous.channelIds));
    } else if (event is SetMessageAlerts) {
      final history = _channelHistory;
      history?.pendingSound = event.sound ?? history.pendingSound;
      history?.pendingText = event.text ?? history.pendingText;
      if (event.scope == _state.channelScope && event.hideOffer != null) {
        history?.pendingHideOffer = event.hideOffer;
      }
    } else if (event is ToggleChannelOption &&
        previous.channelPrefs != _state.channelPrefs) {
      _channelHistory?.pending[(event.chat, event.option)] = _state.channelPrefs
          .enabled(event.chat, event.option);
    } else if (_state.core.networkId != null &&
        previous.keptChat != chat &&
        chat != null &&
        (_state.composes(chat) ||
            extensionsAvailable && extensionPublisher(chat) != null)) {
      // Saved at once, for an app that is never closed in order. During a
      // read or a write only the last of several changes waits.
      final history = _channelHistory;
      if (history == null || history.saved(chat)) return;
      history.pendingChat = chat;
    } else {
      return;
    }
    _scheduleChannelIO();
  }

  /// Kept from the first roster that says so, whatever the event was: the one
  /// that takes the role away can come after a restart.
  void _rememberAdmin() {
    final history = _channelHistory;
    if (history == null || history.busy || history._choices == null) return;
    if (_state.isAdmin != true || history._choices!.admin) return;
    history.pendingAdmin = true;
    _scheduleChannelIO();
  }

  void _scheduleChannelIO() {
    final history = _channelHistory;
    if (history == null || history.busy) return;
    // Order even an A -> B -> A switch behind the first A's last save.
    // Only the current opening may install a result or report an error.
    history.busy = true;
    _channelIO = (_channelIO ?? Future<void>.value()).then((_) async {
      if (history.opening) {
        await history._open();
        history.opening = false;
        final saved = history._choices;
        if (_channelHistory == history &&
            !_disposed &&
            saved != null &&
            (saved.theme != null || saved.unreadableTheme) &&
            (history.pendingTheme == null || history.undoOpeningTheme)) {
          final forUndo = history.undoOpeningTheme;
          dispatch(OpeningTheme(history.scope, saved, forUndo: forUndo));
        }
      }
      var result = await history.drain();
      while (history.hasPending) {
        result = await history.drain();
      }
      history.busy = false;
      history.waitingForNoise = false;
      if (_channelHistory == history && !_disposed) {
        history.alertsReady = result.choices != null && history._notice == null;
        if (result.choices case final choices?
            when _state.channelPrefs.talk != choices.talk) {
          // ChannelInput skips effects. End the old press before replacing
          // the saved key, including a local press during the first read.
          if (_state.globalTalk && _state.voice?.mine != null) {
            dispatch(TalkShortcut(_state.voice!.mine!.join, null));
          } else if (_state.talking case final by?) {
            dispatch(LetGo(by));
          }
        }
        // Dispatch may immediately start another write (e.g. a new admin).
        // Only the first read and a window still to restore delay opening.
        if (result.choices?.window == null) history.restoreWindow = false;
        dispatch(result);
        _restoreWindow();
        _film?.subtitles.preferencesLoaded();
      }
    });
  }

  Future<void> flushChannelPreferences() => _channelIO ?? Future.value();

  void _restoreWindow() {
    final history = _channelHistory;
    if (history == null ||
        !history.restoreWindow ||
        _disposed ||
        !_state.baseline ||
        _state.coreStopped != null ||
        _state.dialog != null ||
        _state.drawerOpen) {
      return;
    }
    if (_state.channelPrefs.window case final window?) {
      dispatch(RestoreWindow(window));
    }
  }

  /// Keep using the saved key until this write succeeds. A new profile
  /// cannot confirm a save made for the previous one.
  Future<bool> saveTalkChoice(ChannelScope scope, TalkChoice choice) async {
    final history = _channelHistory;
    if (history == null ||
        _disposed ||
        history.scope != scope ||
        !availableTalkKey(choice.key) ||
        choice.trigger?.trim().isEmpty == true) {
      return false;
    }
    history.pendingTalk = choice;
    _scheduleChannelIO();
    await flushChannelPreferences();
    return !_disposed &&
        history == _channelHistory &&
        history._choices?.talk == choice;
  }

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

  // The shell can still receive clock changes while the window closes.
  void timeZoneChanged() {
    if (_disposed) return;
    _zoneRevision++;
    notifyListeners();
  }

  void dayChanged() {
    if (!_disposed) notifyListeners();
  }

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
      _film != null ||
      _watch.busy ||
      _watch.room?.joined == true ||
      _state.voice?.mine != null;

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
  final void Function(String)? filmLog;

  void _keepVolume() {
    if (player case LocalSound(chosen: ValueListenable(value: final sound))) {
      if (sound.level > 0 && sound.level != _state.channelPrefs.filmVolume) {
        dispatch(SetFilmVolume(_state.channelScope, sound.level));
      }
    }
  }

  /// The film that I watch, alone or in the room of [RoomFilm]. One at most.
  MyFilm? get film => _film;
  MyFilm? _film;

  bool get canPlayFilms => DesktopMedia.current.films && player is FilmDevice;

  String? _filmLanguage() => _state.channelPrefs.filmSound;
  void _rememberLanguage(String code) =>
      dispatch(SetFilmSound(_state.channelScope, code));
  SubtitleChoices _subtitles() => _state.channelPrefs.filmSubtitles;
  SubtitleFiles? _subtitleFiles() {
    final store = core, film = _filmOf;
    return store is SubtitleStore && film != null
        ? store.subtitlesFor(film)
        : null;
  }

  void _rememberSubtitles(SubtitleChoices changes) =>
      dispatch(SetFilmSubtitles(_state.channelScope, changes));

  /// Opens a film for me alone, instead of the one before. Nobody is told.
  void playFilm(
    String name,
    Future<Film?> Function(Future<void> closed) open, {
    PostedFilm? of,
    int startMs = 0,
    int speed = 1000,
  }) {
    final room = _film is RoomFilm;
    _show(
      of,
      (device) => MyFilm(
        name: name,
        device: device,
        open: open,
        language: _filmLanguage,
        remember: _rememberLanguage,
        subtitleChoices: _subtitles,
        subtitleFiles: _subtitleFiles,
        rememberSubtitles: _rememberSubtitles,
        now: now,
        startMs: startMs,
        speed: speed,
      ),
      asked: true,
    );
    if (room) dispatch(const DoVoice(LeaveVoice()));
  }

  void _show(
    PostedFilm? of,
    MyFilm Function(FilmDevice device) make, {
    required bool asked,
  }) {
    if (player case final FilmDevice device) {
      // The pane is for the next one now.
      final before = _film;
      _film = null;
      before?.close();
      _endWait();
      if (player case final LocalSound sound) {
        sound.beginAt(_state.channelPrefs.filmVolume);
      }
      final film = make(device);
      film.addListener(() => _onFilm(film));
      _filmOf = of;
      _film = film;
      dispatch(FilmNamed(film.name));
      // An unsolicited room can appear beside the chat, but must not
      // replace it or bring a hidden pane to the front.
      if (asked ||
          !_state.narrow && !_state.drawerOpen && !_state.isOpen(filmPane)) {
        dispatch(ShowPage(filmPane, asked: asked));
      }
      _tellSign();
      notifyListeners();
    }
  }

  void _onFilm(MyFilm film) {
    if (film != _film) return;
    if (film.phase == FilmPhase.closed) {
      // Sleep closes it too.
      _film = null;
      _endWait();
      return dispatch(const FilmNamed(null));
    }
    if (film.name != _state.film) dispatch(FilmNamed(film.name));
    _tellSign();
  }

  /// The join whose film was opened. After I closed it, what the core tells of
  /// that join may still be on the way.
  BigInt? _roomShown;

  /// Only a local request for this film gives its room the keyboard.
  PostedFilm? _focusRoom;

  /// In the room of a film its player is open, and nowhere else.
  void _followRoom() {
    final voice = _state.voice, mine = voice?.mine, told = mine?.film;
    final shown = _film;
    if (shown is RoomFilm) {
      if (told != null && shown.join == mine!.join) {
        return shown.told(told, name: voice!.filmNames[voice.film]);
      }
    }
    final store = core;
    if (told == null || mine!.join == _roomShown || store is! FilmStore) {
      if (shown is RoomFilm) shown.close();
      return;
    }
    final film = voice!.film!;
    final asked = _focusRoom == film;
    _focusRoom = null;
    final (chat, item, part) = film;
    _roomShown = mine.join;
    // Where nobody is, the film that I watched goes on for all from my place.
    final begin =
        shown != null &&
            shown is! RoomFilm &&
            _filmOf == film &&
            shown.phase != FilmPhase.end &&
            (voice.films[film] ?? const []).isEmpty
        ? shown.positionMs
        : 0;
    _show(
      film,
      (device) => RoomFilm(
        name: voice.filmNames[film] ?? 'Video',
        device: device,
        open: (closed) => store.film(chat, item, part, closed),
        language: _filmLanguage,
        remember: _rememberLanguage,
        subtitleChoices: _subtitles,
        subtitleFiles: _subtitleFiles,
        rememberSubtitles: _rememberSubtitles,
        now: () => (core as VoiceCore).filmClock() ~/ 1000,
        log: filmLog,
        join: mine.join,
        film: told,
        beginMs: begin,
        tell: _tellVoice,
      ),
      asked: asked,
    );
  }

  void _tellVoice(VoiceDeed deed) {
    if (!_askVoice(deed)) dispatch(const VoiceRefused());
  }

  (BigInt, FilmSignDto?, int)? _signed;

  /// What the others see beside my name.
  void _tellSign() {
    final film = _film;
    if (film is! RoomFilm) return;
    final sign = film.sign, use = filmFile;
    final loaded = sign != FilmSignDto.loads
        ? 0
        : film.surface != null
        // Of what it needs to go on. 100: only the picture is not there yet.
        ? (film.starved ? min(95, film.fedPercent ~/ 5 * 5) : 100)
        : use == null
        ? 0
        : use.state.isHere || use.file.size == 0
        ? 100
        : use.done * 100 ~/ use.file.size ~/ 5 * 5;
    final now = (film.join, sign, loaded);
    if (now == _signed) return;
    _signed = now;
    _tellVoice(SignFilm(film.join, sign, loaded: loaded));
  }

  /// Null for a file that nobody can watch together from here.
  PostedFilm? filmRoomOf(Row row, int part, NamedFile file) =>
      canPlayPosted(row, file) && core is VoiceCore && _state.voice != null
      ? (row.chat, row.eventId!, part)
      : null;

  /// The message of my own film, if I could watch it together from here.
  PostedFilm? get ownFilmRoom => switch (_filmOf) {
    final of? when _film is! RoomFilm && _state.canJoinFilm(of) => of,
    _ => null,
  };

  /// Opens the room of a film, or joins the people there.
  void watchPosted(PostedFilm film) => _joinFilm(film, asked: true);

  void _joinFilm(PostedFilm film, {required bool asked}) {
    _focusRoom = asked ? film : null;
    dispatch(DoVoice(JoinFilm(film)));
  }

  /// Leaves the room, and goes on from my place.
  void continueAlone() {
    final film = _film, of = _filmOf, store = core;
    if (film is! RoomFilm || of == null || store is! FilmStore) return;
    playFilm(
      film.name,
      (closed) => store.film(of.$1, of.$2, of.$3, closed),
      of: of,
      startMs: film.positionMs,
      speed: film.speed,
    );
  }

  /// Whether a file of a message has a Play button. Its name decides, since
  /// nothing of it is read before the click.
  bool canPlayPosted(Row row, NamedFile file) =>
      row.eventId != null && _canPlay(file.name);

  bool _canPlay(String name) =>
      canPlayFilms &&
      core is FilmStore &&
      _state.coreStopped == null &&
      _filmName.hasMatch(name);

  /// The name of a film of a shared folder, which nobody needs to keep. Null if
  /// the file is no film, or cannot be played from there now.
  PostedFilm? filmIn(FolderFileDto file) =>
      _canPlayIn(file) ? _folders?.filmOf(file) : null;

  bool _canPlayIn(FolderFileDto file) =>
      _state.files.can.watch &&
      !file.newer &&
      file.change != FileChangeDto.gone &&
      _canPlay(file.path);

  /// What this device does with a file of a shared folder now.
  FileUse? useIn(FolderFileDto file) => _folders?.useOf(file);

  /// Whether [file] is a film that its owner has to read before others can play
  /// it, and before anybody can watch it together.
  bool isFilmToRead(FolderFileDto file) =>
      file.hashHex == null && _canPlayIn(file);

  void playIn(FolderFileDto file) {
    final film = filmIn(file), store = core, folders = _folders;
    if (store is! FilmStore || folders == null) return;
    final name = file.path.split('/').last;
    if (film != null) {
      return playFilm(
        name,
        (closed) => store.film(film.$1, film.$2, film.$3, closed),
        of: film,
      );
    }
    if (!isFilmToRead(file)) return;
    late final MyFilm? mine;
    // A sound change reopens this film, even if the path now names another.
    PostedFilm? resolved;
    playFilm(name, (closed) async {
      if (resolved case final key?) {
        return store.film(key.$1, key.$2, key.$3, closed);
      }
      final film = await folders.filmWhenRead(file);
      if (_film != mine) return null;
      if (film == null) throw const PlayerFailure(PlayerFailure.gone);
      _filmOf = resolved = film;
      _filmWaits = null;
      notifyListeners();
      return store.film(film.$1, film.$2, film.$3, closed);
    });
    mine = _film;
    _filmWaits = (share: file.share, path: file.path);
    notifyListeners();
  }

  /// "Watch together" on a film that is not read yet. The room opens when it is.
  Future<void> watchWhenRead(FolderFileDto file) async {
    final page = _state.activeChat;
    final PostedFilm? film;
    try {
      film = await _folders?.filmWhenRead(file);
    } on Object catch (error) {
      if (!_disposed) dispatch(FilesEvent.failed('$error'));
      return;
    }
    if (!_disposed && film != null && _state.canJoinFilm(film)) {
      _joinFilm(film, asked: _state.activeChat == page);
    }
  }

  /// I do not want this file any more that is not read yet, neither to save nor
  /// to see it.
  void cancelRead(FolderFileDto file) {
    if (_filmWaits == (share: file.share, path: file.path)) {
      closeFilm();
    } else {
      _folders?.cancelRead(file.share, file.path);
    }
    dispatch(GetLater(file, on: false));
  }

  static final _filmName = RegExp(
    r'\.(avi|m2ts|m4v|mkv|mov|mp4|mts|ogv|webm)$',
    caseSensitive: false,
  );

  /// Plays a file of a message, and fetches it first if need be.
  void playPosted(Row row, int part) {
    final store = core, item = row.eventId;
    final file = row.files.elementAtOrNull(part);
    if (store is! FilmStore || item == null || file == null) return;
    if (!canPlayPosted(row, file)) return;
    playFilm(
      file.name,
      (closed) => store.film(row.chat, item, part, closed),
      of: (row.chat, item, part),
    );
  }

  PostedFilm? _filmOf;
  bool get filmIsInFolder =>
      _filmWaits != null || _filmOf != null && isFolderFilm(_filmOf!);

  /// My film is a file of a shared folder that its owner has to read first.
  bool get filmIsAskedFor => _filmWaits != null;
  FileSpot? _filmWaits;

  /// Whoever closes the film does not wait for its file any more.
  void _endWait() {
    if (_filmWaits case final file?) {
      _filmWaits = null;
      _folders?.cancelRead(file.share, file.path);
    }
  }

  /// What this device does with the file of the film now.
  FileUse? get filmFile => _state.core.fileUses
      ?.where((use) => (use.chat, use.item, use.part) == _filmOf)
      .firstOrNull;

  /// Leaves the room too, if it is a film of one.
  void closeFilm() {
    final film = _film;
    film?.close();
    if (film is RoomFilm) dispatch(const DoVoice(LeaveVoice()));
  }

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
    _film?.close();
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
    if (event is OpenExtensionSettings &&
        (_exit != null || !extensionsAvailable)) {
      return;
    }
    if (event case CancelFile(
      :final use,
    ) when (use.chat, use.item, use.part) == _filmOf) {
      final film = _film;
      film is RoomFilm ? film.stopped() : closeFilm();
    }
    if (_disposed || event is CoreSnapshot && _state.coreStopped != null) {
      return;
    }
    if (_displayOnly) {
      if (event is Scrolled) {
        _state = step(_state, event).state;
        notifyListeners();
      }
      return;
    }
    if (event is CoreStopped) _clearOpening();
    final drafts = _drafts;
    if (event is DraftChanged && drafts?.network == true) {
      _refusedExit = null;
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
      recipients: _commandRecipients(),
      calendarTime: event is CoreSnapshot || _state.dialog is CalendarDialog
          ? calendarTime
          : null,
    );
    _state = result.state;
    _theme.value = _state.visibleTheme;
    if (event is CoreSnapshot && previous.channelScope != _state.channelScope) {
      _visibleEdits.clear();
    }
    _extensionStep(previous.dialog, _state.dialog, event);
    _commandStep(previous.privateCard?.question, _state.privateCard?.question);
    if (_talk != null || _state.channelPrefs.talk.trigger != null) {
      talk._follow(event, previous);
    }
    // A later edit or change of focus wins over a pending room join.
    if (_focusRoom != null &&
        (event is ComposerEvent ||
            event is LayoutEvent ||
            event is VoiceRefused ||
            event is VoiceEnded ||
            event is DoVoice &&
                (event.deed is JoinVoice || event.deed is LeaveVoice) ||
            previous.activeChat != _state.activeChat ||
            _state.dialog != null ||
            _state.typesInHeader ||
            !_state.windowFocused)) {
      _focusRoom = null;
    }
    if (_state.baseline &&
        (event is CoreSnapshot ||
            event is ChannelInput ||
            previous.keptChat != _state.keptChat)) {
      _channelPreferences(previous, event);
      _rememberAdmin();
    }
    if (_channelHistory case final history?
        when previous.baseline &&
            previous.channelScope == _state.channelScope &&
            event is! ChannelInput) {
      if (event is AppearanceEvent &&
          previous.channelPrefs != _state.channelPrefs) {
        history.chooseTheme(_state.channelPrefs, undo: event is UndoTheme);
        _scheduleChannelIO();
      }
      // A delayed settings read must not move a composer out from under
      // someone typing, or undo a chat choice made with a navigation key.
      if (event is LayoutEvent && event is! RestorePanes ||
          event is ComposerEvent && previous.composeChat != null ||
          event is Navigate && previous.activeChat != _state.activeChat) {
        history.restoreWindow = false;
      }
      final explicit =
          _state.trial == null &&
          (event is ResetLayout ||
              event is EndLayoutTrial &&
                  event.keep &&
                  event.trial == previous.trial ||
              event is UseLayout &&
                  _state.activeSpace.layout == event.preview.layout &&
                  _state.dialog == null &&
                  event.preview.current(previous));
      if (explicit ||
          event is! RestorePanes &&
              event is! RestoreWindow &&
              SavedWindow.changed(previous, _state)) {
        history.replaceWindow |= explicit;
        history.pendingWindow = (SavedWindow.capture(_state),);
        _scheduleChannelIO();
      }
    }
    if (_state.baseline && _state.coreStopped == null) {
      _askWriters(previous, event);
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
    var voiceRefused = false;
    BigInt? failedRelease;
    for (final effect in result.effects) {
      switch (effect) {
        case LaunchLink(:final uri):
          unawaited(_open(uri));
        case OpenFile(:final path):
          unawaited(_open(fileAddress(path)));
        case PrepareDownload request:
          unawaited(
            downloadPath(request.destination, request.filename).then((path) {
              if (!_disposed) dispatch(DownloadReady(request, path));
            }),
          );
        case SendVoice(:final deed):
          if (!_askVoice(deed)) {
            voiceRefused = true;
            if (deed is Hush) failedRelease = deed.press.join;
          }
        case SendCommand(:final command, :final seq):
          if (command.op == 'submit' && drafts?.network == true) continue;
          core.send(command, seq);
        case AskSearch():
          unawaited(_findMessages(effect));
        case CountMentions(:final revision):
          unawaited(_countMentions(revision));
        case ReadMentions():
          unawaited(_readMentions(effect));
        case CallFolders():
          unawaited(_callFolders(effect));
        case StartJumpTimer(:final token):
          _jumpTimer?.cancel();
          _jumpTimer = Timer(jumpWait, () => dispatch(JumpTimeout(token)));
      }
    }
    drafts?.pump();
    // Never leave a worker running on the strength of a lost release.
    // Leaving drops the control lines. On an already ended session both
    // commands can be refused; the voice stream owns the final status.
    if (failedRelease != null &&
        failedRelease == _state.voice?.mine?.join &&
        event is! VoiceEnded &&
        !(event is DoVoice && event.deed is LeaveVoice)) {
      dispatch(const DoVoice(LeaveVoice()));
    }
    if (voiceRefused) dispatch(const VoiceRefused());
    if (event is CoreSnapshot) _tellSign();
    // A jump that ended some other way no longer needs its timer.
    if (_state.jump == null) _jumpTimer?.cancel();
    if (previous.dialog != null ||
        previous.drawerOpen ||
        event is CoreSnapshot) {
      _restoreWindow();
    }
  }

  Set<String> _writers = const {};
  Set<String> _hitWriters = const {};

  /// A visited chat can still have a window in the core long after its pane
  /// closed. Only ask for the panes here now, the hits and the notifications.
  void _askWriters(UiState before, UiEvent event) {
    final from = core;
    if (from is! WriterNames) return;
    Set<String> visible(UiState s) => {
      for (final i in s.visibleItems)
        if (s.listed(i.chat)) i.chat,
    };
    final chats = visible(_state);
    final showText = _state.channelPrefs.messageText;
    final hits = _state.search?.hits;
    final mentions = _state.mentionsView;
    if (before.search?.hits != hits || before.mentionsView != mentions) {
      // The search can have many pages by now. An unrelated frame, such
      // as the answer to this question, need not read them again.
      _hitWriters = {
        for (final hit in hits ?? const <FoundMessage>[])
          if (hit.row.outside != null)
            ...mentionedWriters(hit.row.text, hideSpoilers: true),
        if (mentions != null)
          for (final row in mentions.rows)
            if (row.outside != null)
              ...mentionedWriters(row.text, hideSpoilers: true),
      };
    } else if (before.core == _state.core &&
        event is! ToggleSpoiler &&
        before.channelPrefs.messageText == showText &&
        setEquals(visible(before), chats)) {
      return;
    }
    final asked = {
      ?_state.core.discordMe,
      ..._hitWriters,
      for (final row in _state.core.rows)
        if (row.outside != null &&
            chats.contains(row.chat) &&
            row.text.contains('<@'))
          ...mentionedWriters(
            row.text,
            spoilerOpen: (start) => _state.spoilerOpen(row, start),
          ),
      if (showText)
        if (_state.core.alerts case final alerts?)
          for (final alert in alerts.chats)
            if (alert.outside != null)
              ...mentionedWriters(alert.text, hideSpoilers: true),
    };
    if (setEquals(_writers, asked)) return;
    _writers = asked;
    from.askWriterNames(asked);
  }

  Future<void> _callFolders(CallFolders asked) async {
    UiEvent? event;
    try {
      event = await asked.call(_folders!);
    } on Object catch (e) {
      event = asked.failed('$e');
    }
    if (!_disposed && event != null) dispatch(event);
  }

  Set<(String, String, int)> _visibleEdits = {};

  /// Both views report only painted rows. Keep just the last screen to
  /// avoid reporting the same versions on every frame.
  void reportEdits(Iterable<Row> visible) {
    final from = core;
    if (_disposed || _displayOnly || _state.coreStopped != null) return;
    if (from is! MentionsCore) return;
    final now = <(String, String, int)>{};
    final fresh = <Row>[];
    for (final row in visible) {
      if (row.mentionVersion case final version?) {
        if (_state.core.denied(row.chat)) continue;
        final key = (row.chat, row.eventId!, version);
        if (now.add(key) && !_visibleEdits.contains(key)) fresh.add(row);
      }
    }
    _visibleEdits = now;
    if (fresh.isEmpty) return;
    unawaited(
      from.markEditsSeen(fresh).catchError((Object error) {
        for (final row in fresh) {
          _visibleEdits.remove((row.chat, row.eventId!, row.mentionVersion!));
        }
        debugPrint('Could not mark edits seen: $error');
      }),
    );
  }

  Future<void> _countMentions(int revision) async {
    final from = core;
    if (from is! MentionsCore) return;
    int? count;
    try {
      count = await from.unreadMentions(revision);
    } on Object catch (error) {
      debugPrint('Could not count mentions: $error');
    }
    if (!_disposed) dispatch(MentionsCounted(revision, count));
  }

  Future<void> _readMentions(ReadMentions asked) async {
    final from = core;
    if (from is! MentionsCore) return;
    MentionPage? page;
    try {
      page = await from.mentions(
        asked.revision,
        asked.number,
        open: asked.open,
        after: asked.after,
      );
    } on Object catch (error) {
      debugPrint('Could not read mentions: $error');
    }
    if (!_disposed && asked.open) dispatch(MentionsRead(asked.number, page));
  }

  Future<void> _findMessages(AskSearch asked) async {
    final from = core;
    if (from is! SearchingCore) return;
    FoundPage? page;
    try {
      page = await from.findMessages(
        asked.question ?? (words: '', chat: null, place: SearchPlace.texts),
        more: asked.more,
      );
    } on Object catch (e) {
      page = FoundPage(more: false, failure: '$e');
    }
    if (_disposed || page == null) return;
    dispatch(SearchAnswered(asked.number, page));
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
  /// a write was in progress.
  Future<bool> flushDrafts() async {
    await _drafts?.flush();
    return draftError == null && unsavedDrafts == null;
  }

  Future<bool>? _exit;

  // A checkpoint that could not be read or replaced stays as it is. Keep
  // offering review, but don't ask to discard work that doesn't exist.
  bool get _nothingToLose =>
      _drafts?.network == true &&
      unsavedDrafts == null &&
      _state.pending.isEmpty &&
      !_state.convs.values.any((c) => c.keeps);

  /// A normal window close waits for disk. On failure give the person
  /// a chance to copy their work or close again, which saves again too.
  /// A [button] leaves only the chats, by the same rule.
  Future<bool> requestExit({
    String? button,
    bool keepHeld = false,
    Future<void> Function()? closeWindow,
  }) => _exit ??= _requestExit(
    button,
    keepHeld,
    closeWindow,
  ).whenComplete(() => _exit = null);

  Future<bool> _requestExit(
    String? button,
    bool keepHeld,
    Future<void> Function()? closeWindow,
  ) async {
    if (_disposed) {
      await flushChannelPreferences();
      return true;
    }
    // An extension check can be cancelled independently of a blocked
    // save. Even a refused exit leaves its old buttons expired.
    if (_state.dialog case ExtensionDialog(:final request)) {
      dispatch(ExtensionDecision(request, ExtensionAction.close));
    }
    // What the node refuses at the last moment must still reach the screens:
    // they say why, and a text is in its field again. What waits for its
    // draft is sent first.
    await _drafts?.flush();
    var kept = false;
    Future<void> flush() async => kept = await flushDrafts();
    if (core case final DraftStore node) {
      if (!await node.settled(flush)) return false;
    } else {
      await flush();
    }
    // Only the same way out, taken again after the warning, is consent to
    // discard drafts.
    if (!kept && !_nothingToLose && _refusedExit != (button: button)) {
      _refusedExit = (button: button);
      dispatch(const ReviewDrafts());
      // A different modal can prevent the warning from being shown.
      if (_state.dialog is! DraftsDialog) _refusedExit = null;
      return false;
    }
    // An invitation can arrive while the switch is waiting on draft I/O.
    if (button != null && _state.inFriends && usingMedia) return false;
    // The core checkpoints local reading positions on EOF, independently
    // of whether this platform has a draft writer.
    await close();
    if (_state.coreStopped == null) {
      if (core case LineCore peer when _state.core.recoveryHold) {
        if (keepHeld) peer.sendLine('{"op":"keep_held"}');
        await peer.finishRecovery();
      } else if (closeWindow == null) {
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
    _commandStep(_state.privateCard?.question, null);
    _dismissExtension();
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
    if (_folders case final core? when !_displayOnly) {
      core.folders.removeListener(_foldersTold);
      core.folderAnswers.removeListener(_foldersAnswered);
    }
    unawaited(flushChannelPreferences());
    _disposed = true;
    _talk?._close();
    unawaited(_drafts?.close());
    _jumpTimer?.cancel();
    unawaited(_snapshots?.cancel());
    unawaited(_voice?.cancel());
    // Nobody would see the microphone. Closing takes longer than that.
    if (core is VoiceCore && !_displayOnly) _askVoice(const LeaveVoice());
    unawaited(_recovery?.cancel());
    if (player case final LocalSound sound) {
      sound.chosen.removeListener(_keepVolume);
    }
    // A player does not outlive the window.
    _film?.dispose();
    _theme.dispose();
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
  final pending = <(String, ChannelOption), bool>{};
  final pendingList = <(ListChoice, List<String>)>[];
  String? pendingChat;
  bool restoreWindow = true;
  bool replaceWindow = false;
  (SavedWindow?,)? pendingWindow;
  (SharedTheme?, String?)? pendingTheme;
  bool? pendingFont;
  final pendingLines = <LineChoice, bool?>{};
  bool? pendingMedia;
  int? pendingVolume;
  String? pendingLanguage;
  SubtitleChoices pendingSubtitles = const SubtitleChoices();
  bool? pendingSound;
  bool? pendingText;
  bool? pendingHideOffer;
  bool? pendingAdmin;
  final pendingEffects = <VoiceEffect, bool>{};
  bool waitingForNoise = true;
  bool alertsReady = false;
  (int?,)? pendingMark;
  TalkChoice? pendingTalk;
  bool get hasPending =>
      pending.isNotEmpty ||
      pendingList.isNotEmpty ||
      pendingWindow != null ||
      pendingTheme != null ||
      pendingChat != null ||
      pendingFont != null ||
      pendingLines.isNotEmpty ||
      pendingMedia != null ||
      pendingVolume != null ||
      pendingLanguage != null ||
      !pendingSubtitles.isEmpty ||
      pendingSound != null ||
      pendingText != null ||
      pendingHideOffer != null ||
      pendingAdmin != null ||
      pendingEffects.isNotEmpty ||
      pendingTalk != null ||
      pendingMark != null;
  bool busy = false;
  bool saved(String chat) => !busy && _choices?.lastChat == chat;
  bool opening = true;
  bool undoOpeningTheme = false;
  ChannelPreferences? _choices;

  void chooseTheme(ChannelPreferences next, {required bool undo}) {
    // Before the read, the first Undo means leave the saved bytes alone.
    // After a second Keep, Undo goes to the first local choice instead.
    final cancel = opening && undo && undoOpeningTheme;
    undoOpeningTheme = opening && !undo && pendingTheme == null;
    pendingTheme = cancel ? null : (next.theme, next.unknownTheme);
  }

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
    final loaded = _choices;
    final window = pendingWindow;
    pendingWindow = null;
    final theme = pendingTheme;
    pendingTheme = null;
    final replace = replaceWindow;
    replaceWindow = false;
    final chat = pendingChat;
    pendingChat = null;
    final font = pendingFont;
    pendingFont = null;
    final lines = Map.of(pendingLines);
    pendingLines.clear();
    final media = pendingMedia;
    pendingMedia = null;
    final volume = pendingVolume;
    pendingVolume = null;
    final language = pendingLanguage;
    pendingLanguage = null;
    final subtitles = pendingSubtitles;
    pendingSubtitles = const SubtitleChoices();
    final sound = pendingSound;
    pendingSound = null;
    final text = pendingText;
    pendingText = null;
    final hideOffer = pendingHideOffer;
    pendingHideOffer = null;
    final admin = pendingAdmin;
    pendingAdmin = null;
    final effects = Map.of(pendingEffects);
    pendingEffects.clear();
    final mark = pendingMark;
    pendingMark = null;
    final talk = pendingTalk;
    pendingTalk = null;
    if (loaded == null) {
      pending.clear();
      pendingList.clear();
      return ChannelPreferencesReceived(
        scope,
        null,
        error: 'Cannot load channel options. Changes apply this session only.',
      );
    }
    var choices = loaded;
    var error = _notice;
    if (pending.isNotEmpty ||
        pendingList.isNotEmpty ||
        window != null ||
        theme != null ||
        chat != null && chat != loaded.lastChat ||
        font != null && font != loaded.variableWidth ||
        lines.isNotEmpty ||
        media != null && media != loaded.externalMedia ||
        volume != null && volume != loaded.filmVolume ||
        language != null && language != loaded.filmSound ||
        !subtitles.isEmpty ||
        sound != null && sound != loaded.messageSound ||
        text != null && text != loaded.messageText ||
        hideOffer != null && hideOffer != loaded.hideNotificationOffer ||
        admin != null && admin != loaded.admin ||
        effects.isNotEmpty ||
        talk != null && talk != loaded.talk ||
        mark != null) {
      choices = choices
          .withLines(lines)
          .switched(effects)
          .copyWith(
            window: window,
            theme: theme,
            lastChat: chat,
            variableWidth: font,
            externalMedia: media,
            messageSound: sound,
            messageText: text,
            hideNotificationOffer: hideOffer,
            admin: admin,
            speechMark: mark,
            talk: talk,
            filmVolume: volume,
            filmSound: language,
            filmSubtitles: loaded.filmSubtitles.withChanges(subtitles),
          );
      for (final MapEntry(key: (id, option), :value) in pending.entries) {
        choices = choices.toggle(id, option, target: value);
      }
      pending.clear();
      for (final (event, channels) in pendingList) {
        choices = event.over(choices, channels);
      }
      pendingList.clear();
      try {
        await _file.write(
          choices,
          replaceWindow: replace,
          replaceTheme: theme != null,
        );
      } on Object {
        if (window != null) {
          choices = choices.copyWith(window: (loaded.window,));
        }
        if (talk != null) choices = choices.copyWith(talk: loaded.talk);
        error =
            'Could not save channel options. Changes apply this session only.';
      }
      _choices = choices;
    }
    return ChannelPreferencesReceived(scope, choices, error: error);
  }
}
