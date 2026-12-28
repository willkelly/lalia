part of 'store.dart';

typedef _CallKey = ({ChannelScope scope, BigInt join, TalkChoice choice});

/// One registration, either for a silent test or for a particular call.
/// A grant can be delayed indefinitely. No other action waits for it.
class TalkControls extends ChangeNotifier {
  TalkControls._(this._store);
  final Store _store;
  UiState get _s => _store.state;
  TalkPortal get _portal => _store._portal ?? LinuxTalkPortal.instance;
  static int _next = 0;
  int? _generation;
  StreamSubscription<TalkPortalEvent>? _events;
  _CallKey? _call;
  BigInt? _leaving;
  BigInt? _offForJoin;
  bool _off = false;
  bool _ready = false;
  bool get canSave => _store._channelHistory != null;
  bool releaseNeeded = false;
  String? _problem;
  String? get problem => _problem;
  set problem(String? value) {
    _problem = value;
    _changed = false;
    _suggestion = null;
  }

  bool _changed = false;
  int? _suggestion;
  String? get changeAction => !_changed
      ? null
      : _suggestion == null
      ? 'Change key'
      : 'Use F$_suggestion';

  void changeKey() {
    if (saving || !_changed || _s.coreStopped != null) return;
    final number = _suggestion;
    if (!choosing) {
      _store.dispatch(const OpenSettings());
      choose();
    }
    if (!choosing) return;
    select(number ?? key);
    if (number != null) testKey();
  }

  bool get restoring => _call != null && _generation != null && !_ready;

  ChannelScope? _scope;
  bool get choosing => _scope != null;
  int key = 9;
  bool saving = false;
  String? assignment;
  bool get requesting => choosing && _generation != null && !_ready;
  bool held = false, confirmed = false;
  Timer? _timer;
  int? _down;

  _CallKey? get _wanted {
    final join = _s.voice?.mine?.join, choice = _s.channelPrefs.talk;
    if (join == null ||
        join == _leaving ||
        join == _offForJoin ||
        choosing ||
        _off ||
        saving ||
        _s.coreStopped != null ||
        _s.core.recoveryHold ||
        !_s.holdsToTalk ||
        choice.trigger == null) {
      return null;
    }
    return (scope: _s.channelScope, join: join, choice: choice);
  }

  void _follow(UiEvent event, UiState previous) {
    if (previous.channelScope != _s.channelScope) {
      _off = false;
      problem = null;
      _leaving = null;
      _offForJoin = null;
    }
    if (_s.voice?.mine?.join != _offForJoin) _offForJoin = null;
    if (releaseNeeded && _s.talking == null) releaseNeeded = false;
    if (event case DoVoice(deed: ChooseWay(way: VoiceWayDto.hold))) {
      // The core may report only the last of two quick choices.
      _leaving = null;
    } else if (event case DoVoice(deed: LeaveVoice() || ChooseWay())) {
      _leaving = _s.voice?.mine?.join;
    }
    if (event is VoiceTold &&
        (!_s.holdsToTalk || _s.voice?.mine?.join != _leaving)) {
      _leaving = null;
    }
    if (event is VoiceEnded) _leaving = null;
    if (choosing) {
      if (_s.coreStopped != null ||
          _s.channelScope != _scope ||
          !_s.choosingTalk ||
          _s.dialog is! SettingsDialog) {
        _scope = null;
        _retire();
      } else {
        if (_generation != null &&
            (event is VoiceEnded ||
                previous.voice?.mine?.join != _s.voice?.mine?.join ||
                event is DoVoice && event.deed is LeaveVoice)) {
          _retire();
        } else if (_s.mic != MicShown.off && _generation != null) {
          _retire();
          problem = 'Close your microphone before testing the key.';
        }
        return;
      }
    }
    _restore();
  }

  void _restore() {
    final next = _wanted;
    if (next == _call) return;
    _retire();
    _call = next;
    if (next != null) {
      problem = null;
      unawaited(_bind(next.choice));
    }
  }

  void _retire() {
    final generation = _generation;
    _generation = null;
    _ready = false;
    releaseNeeded = false;
    _call = null;
    _resetTest();
    assignment = null;
    unawaited(_events?.cancel());
    _events = null;
    if (generation != null) unawaited(_release(generation));
  }

  Future<void> _release(int generation) async {
    try {
      await _portal.unbind(generation);
    } on TalkPortalException {
      if (_store.closed || _generation != null) return;
      problem =
          'Lalia stopped listening but could not release the desktop shortcut.';
      notifyListeners();
    }
  }

  Future<void> _bind(TalkChoice choice) async {
    final generation = _generation = ++_next;
    _events = _portal.events.listen(
      _event,
      onDone: () => _lost(generation, 'lost'),
      onError: (Object _) => _lost(generation, 'lost'),
    );
    try {
      final actual = await _portal.bind(
        generation: generation,
        functionKey: choice.key,
        restoreTrigger: choice.trigger,
      );
      if (_generation != generation) return;
      if (actual.isEmpty ||
          choice.trigger != null && actual != choice.trigger) {
        _lost(generation, 'changed');
        return;
      }
      assignment = actual;
      _ready = true;
      if (_call case final call?) {
        _store.dispatch(TalkShortcut(call.join, generation));
      }
      notifyListeners();
    } on TalkPortalException catch (error) {
      _lost(generation, error.code, error.changedKey);
    }
  }

  void _lost(int generation, String reason, [int? changedKey]) {
    if (_generation != generation) return;
    final call = _call;
    _retire();
    problem = switch (reason) {
      'changed' when changedKey == 1 || changedKey == 10 =>
        'Lalia uses F$changedKey itself. Choose another key.',
      'changed' when changedKey != null && availableTalkKey(changedKey) =>
        'Your desktop now uses F$changedKey for this.',
      'changed' ||
      'layout' => 'The desktop shortcut changed. Choose another key.',
      'register' =>
        'Lalia could not register with the desktop. Check the app menu entry.',
      'denied' => 'The desktop did not allow that shortcut.',
      'locked' || 'sleep' =>
        'The desktop shortcut stopped when the computer locked or slept.',
      'lost' ||
      'closed' => 'The desktop shortcut ended. Your key still works in Lalia.',
      _ =>
        'Desktop shortcuts need the GNOME portal and either GNOME Settings or DMS. Your key still works in Lalia.',
    };
    _changed = reason == 'changed' || reason == 'layout';
    if (_changed && changedKey != null && availableTalkKey(changedKey)) {
      _suggestion = changedKey;
    }
    if (call != null) {
      // Another frame or a change of mode must not retry in this call.
      // Only a changed or refused assignment needs another silent test.
      _offForJoin = call.join;
      _store.dispatch(TalkShortcut(call.join, null));
      if (_changed || reason == 'denied') {
        unawaited(useInLaliaOnly(keepProblem: true));
      }
    }
    notifyListeners();
  }

  void _event(TalkPortalEvent event) {
    if (event.generation != _generation) return;
    if (event.kind == TalkPortalKind.lost) {
      _lost(event.generation, event.reason ?? 'lost', event.changedKey);
      return;
    }
    if (!_ready) return;
    final down = event.kind == TalkPortalKind.down;
    if (_call != null) {
      if (_call != _wanted || !_s.globalTalk) return;
      final by = (shortcut: event.generation);
      if (down) {
        if (_down != null) return;
        _down = event.monotonicMicros;
        _store.dispatch(
          HoldTalk.global(event.generation, event.monotonicMicros),
        );
        if (_s.talking != by || _generation != event.generation) return;
        // This only draws the hint. The node and worker enforce the
        // original deadline even while this isolate cannot run.
        if (_store.core case final VoiceCore core) {
          final int left;
          try {
            left = event.monotonicMicros + 120000000 - core.filmClock();
          } on Object {
            _lost(event.generation, 'lost');
            return;
          }
          _timer = Timer(Duration(microseconds: left), () {
            if (_s.talking != by) return;
            releaseNeeded = true;
            notifyListeners();
          });
        }
      } else {
        _resetTest();
        releaseNeeded = false;
        _store.dispatch(LetGo(by));
        notifyListeners();
      }
      return;
    }
    if (!choosing || _s.mic != MicShown.off) return;
    // Both the visible Held indication and the runner's elapsed time
    // matter: a delayed tap must not qualify while the UI is busy.
    const minimum = Duration(milliseconds: 600);
    if (down) {
      if (_down != null) return;
      _down = event.monotonicMicros;
      confirmed = false;
      problem = null;
      _timer = Timer(minimum, () {
        held = true;
        notifyListeners();
      });
    } else if (_down case final start?) {
      final longEnough =
          held && event.monotonicMicros - start >= minimum.inMicroseconds;
      _resetTest();
      confirmed = longEnough;
      if (!confirmed) {
        problem = 'Hold the key a little longer, then release it.';
      }
    }
    notifyListeners();
  }

  void _resetTest() {
    _timer?.cancel();
    _timer = null;
    _down = null;
    held = confirmed = false;
  }

  void choose() {
    if (saving || choosing || _s.dialog is! SettingsDialog) return;
    if (!canSave) {
      problem = 'This profile cannot save a talk key.';
      notifyListeners();
      return;
    }
    _scope = _s.channelScope;
    _retire();
    key = _s.channelPrefs.talk.key;
    problem = null;
    _store.dispatch(const ChoosingTalk(true));
    notifyListeners();
  }

  void select(int number) {
    if (saving || !choosing || !availableTalkKey(number)) return;
    _retire();
    key = number;
    problem = null;
    notifyListeners();
  }

  void testKey() {
    if (saving || !choosing || _s.mic != MicShown.off || _generation != null) {
      return;
    }
    problem = null;
    unawaited(_bind((key: key, trigger: null)));
    notifyListeners();
  }

  void cancel() {
    if (!choosing || saving) return;
    _retire();
    _scope = null;
    problem = null;
    _store.dispatch(const ChoosingTalk(false));
    notifyListeners();
  }

  Future<void> save() async {
    final scope = _scope;
    if (scope == null ||
        saving ||
        requesting ||
        assignment != null && !confirmed) {
      return;
    }
    final choice = (key: key, trigger: assignment);
    saving = true;
    _retire();
    final saved = await _store.saveTalkChoice(scope, choice);
    if (_store.closed) return;
    saving = false;
    if (_scope != scope) {
      _restore();
      notifyListeners();
      return;
    }
    if (saved) {
      _offForJoin = null;
      _off = false;
      cancel();
    } else {
      problem = 'Could not save the key. The previous choice is unchanged.';
      notifyListeners();
    }
  }

  void turnOffForCall() {
    final call = _call;
    if (call == null) return;
    _offForJoin = call.join;
    problem = null;
    _retire();
    _store.dispatch(TalkShortcut(call.join, null));
    notifyListeners();
  }

  Future<void> useInLaliaOnly({bool keepProblem = false}) async {
    final scope = _s.channelScope;
    final choice = _s.channelPrefs.talk;
    _off = true;
    if (!keepProblem) problem = null;
    _retire();
    if (_s.voice?.mine case final mine?) {
      _store.dispatch(TalkShortcut(mine.join, null));
    }
    notifyListeners();
    final saved = await _store.saveTalkChoice(scope, (
      key: choice.key,
      trigger: null,
    ));
    if (_store.closed || _s.channelScope != scope) return;
    if (!saved && _off) {
      problem = 'Off for now. Could not save this change for the next start.';
      notifyListeners();
    }
  }

  void _close() {
    _retire();
    dispose();
  }
}
