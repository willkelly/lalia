import 'dart:async';

import 'package:lalia/core/core.dart';
import 'package:lalia/core/frb/api.dart' show doConfirmReader;
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart';

import 'profiles.dart';

/// Completes whenever a node or its app has done something.
class News {
  // The screens' microtasks stand still during a wait in real time.
  var _next = Completer<void>.sync();
  Future<void> get next => _next.future;
  void tell() {
    final now = _next;
    _next = Completer<void>.sync();
    now.complete();
  }
}

/// The real core. It runs in real time while the screens have a test clock,
/// and it counts what is still under way.
class SeenCore implements DraftStore {
  SeenCore(this.inner, this.news, this.real) {
    inner.snapshots.listen((s) {
      if (_late case final late?) {
        late.add(s);
      } else {
        _show(s);
      }
      news.tell();
    });
  }

  final FrbCore inner;
  final News news;
  final Zone real;
  // At once, so that the app has seen all that the test is told of.
  final _out = StreamController<Snapshot>.broadcast(sync: true);
  final _open = <int, String>{};
  var _calls = 0;

  /// What the app does not see yet, while the answers are held back.
  List<Snapshot>? _late;
  late FrbAdapterState _before;

  void _show(Snapshot s) {
    _open.remove(s.seq);
    _out.add(s);
  }

  bool get holds => _late != null;

  /// From now on the app gets no news, as with a slow disk.
  void hold() {
    _before = inner.adapterState;
    _late = [];
  }

  /// The app hears that its commands have no answer. Whether they were done
  /// it sees at the [release].
  void lose() {
    for (final (i, s) in _late!.indexed) {
      if (s.seq == null) continue;
      final failed = CommandFailed(s.seq!, 'No answer.');
      _show(stepFrbAdapter(_before, failed).$2!);
      _late![i] = s.unprompted;
    }
  }

  void release() {
    final late = _late!;
    _late = null;
    late.forEach(_show);
  }

  @override
  Stream<Snapshot> get snapshots => _out.stream;

  @override
  void send(Command command, int seq) {
    _open[seq] = command.op;
    real.run(() => inner.send(command, seq));
  }

  Future<T> _call<T>(Future<T> Function() run) {
    _calls++;
    return real.run(
      () => run().whenComplete(() {
        _calls--;
        news.tell();
      }),
    );
  }

  @override
  Future<List<SavedDraft>> loadDrafts() => _call(inner.loadDrafts);

  @override
  Future<void> saveDrafts(String chat, List<SavedDraft> drafts) =>
      _call(() => inner.saveDrafts(chat, drafts));

  @override
  Future<List<int>?> loadSettings() => _call(inner.loadSettings);

  @override
  Future<void> saveSettings(List<int> settings, {required bool keepOld}) =>
      _call(() => inner.saveSettings(settings, keepOld: keepOld));

  @override
  Future<bool> settled() => _call(inner.settled);

  @override
  Future<void> close() => real.run(inner.close);

  /// What the app still waits for, or null.
  String? get waits {
    if (_open.length > (_late?.where((s) => s.seq != null).length ?? 0)) {
      return 'answers to ${_open.values}';
    }
    if (_calls > 0) return '$_calls calls for drafts, settings or the end';
    final shown = inner.adapterState;
    final reached = nodeState(inner);
    if (shown.lastDeliveredShowNumber < shown.showNumber) return 'a window';
    if (shown.lastStateRev < reached) {
      return 'state $reached, it has shown ${shown.lastStateRev}';
    }
    if (_said['preparing_chats'] != null) return 'a chat to be prepared';
    return null;
  }

  Map<String, Object?> get _said => inner.adapterState.lastSnapshot.toJson();

  bool get linked => inner.adapterState.lastSnapshot.routes.isNotEmpty;

  /// Says that the other devices of this person are theirs. Until then they
  /// get no private message and no setting. Not reachable for a person: no
  /// screen offers it yet. Use that screen here as soon as it exists.
  Future<void> confirmDevices() async {
    for (final d in _said['pending_dm_reshares'] as List? ?? const []) {
      final {'dm_id': String chat, 'target_device': String device} = d as Map;
      await doConfirmReader(
        sessionId: inner.opened.sessionId,
        audienceIdHex: chat,
        targetDeviceHex: device,
      );
    }
  }

  /// The settings that another device of the same person still lacks.
  String? get unsentSettings => switch (unsentSettingsOf(inner)) {
    0 => null,
    final n => '$n settings to deliver',
  };

  /// What the linked device does not have yet, or null.
  String? get unsent {
    if (!linked) return 'the link';
    final counts = (_said['unconfirmed'] as Map?) ?? const {};
    for (final MapEntry(:key, :value) in counts.entries) {
      if ((value as Map)['live'] != 0) return 'delivery in $key: $value';
    }
    final keys = (_said['messages_waiting'] as List?) ?? const [];
    return keys.isEmpty ? null : 'keys: $keys';
  }
}
