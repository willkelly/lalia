part of 'store.dart';

class _DraftQueue {
  _DraftQueue(this.store, this.storage);
  final Store store;
  final SessionDrafts storage;

  /// Only a history of a network keeps drafts.
  bool network = false;
  DraftFailure? failure;
  String? backup;

  /// The generation that the disk refused. The next change is written again,
  /// with all that is unsaved, and closing tries once more.
  int? _refused;
  bool get canSetAside => _busy == null && (failure?.canSetAside ?? false);
  bool get saving =>
      storage.generation != _durable &&
      (failure == null || _refused != null && storage.generation != _refused);

  final _posts = <int, SendCommand>{};
  int _durable = 0;
  Completer<void>? _busy;
  final _startup = <void Function()>[];
  bool starting = true;

  /// [writing] is the generation that was to be written.
  void _fail(Object error, {int? writing}) {
    if (writing != null && failure != null && _refused == null) return;
    // Neither paths nor exceptions (which may quote a draft) belong in logs.
    final problem = error is DraftFailure ? error : DraftFailure.unexpected;
    log('Draft checkpoint: ${problem.name}', name: 'lalia');
    failure = problem;
    _refused = switch (problem) {
      DraftFailure.full ||
      DraftFailure.permissions ||
      DraftFailure.storage => writing,
      _ => null,
    };
  }

  void _withhold(List<int> seqs) {
    for (final seq in seqs) {
      _posts.remove(seq);
    }
    for (final seq in seqs) {
      store.dispatch(SubmitWithheld(seq));
    }
  }

  // Wait for the history before exposing the first snapshot. Preserve
  // input order, including a core stop during the read.
  bool defer(Snapshot? snapshot, void Function() action) {
    if (!starting) return false;
    if (_busy != null) {
      _startup.add(action);
      return true;
    }
    if (snapshot == null) return false;
    network = snapshot.networkId != null;
    if (!network) {
      starting = false;
      return false;
    }
    try {
      final opened = storage.open(snapshot);
      if (opened is Future<void>) {
        _startup.add(action);
        _busy = Completer<void>();
        unawaited(_opened(opened));
        return true;
      }
    } on Object catch (error) {
      _fail(error);
    }
    starting = false;
    return false;
  }

  Future<void> _opened(Future<void> opened) async {
    try {
      await opened;
    } on Object catch (error) {
      _fail(error);
    }
    starting = false;
    try {
      for (final action in _startup) {
        if (!store._disposed) action();
      }
    } finally {
      _startup.clear();
      await _drain();
    }
  }

  void capture(UiEvent event, List<Effect> effects) {
    if (starting || !network) return;
    // A chat post is an explicit Send, independent of local recovery.
    // Track permission changes even when we can't touch the checkpoint.
    final state = store.state;
    _posts.removeWhere((seq, _) => !state.pending.containsKey(seq));
    for (final effect in effects.whereType<SendCommand>()) {
      if (effect.command.op == 'submit' &&
          state.pending.containsKey(effect.seq)) {
        _posts[effect.seq] = effect;
      }
    }
    _withhold([
      for (final seq in _posts.keys)
        // A click can arrive while the draft is being written, before the
        // adapter even knows this message exists.
        if (event is TakeBack && event.id == state.pending[seq]!.id ||
            !state.canReleasePost(state.pending[seq]!))
          seq,
    ]);
    if (failure != null && _refused == null) return;
    try {
      if (event is CoreSnapshot) store._state = storage.restore(store.state);
      storage.capture(store.state);
    } on Object catch (error) {
      _fail(error);
    }
  }

  bool get _releaseDue =>
      !store._disposed && store.state.coreStopped == null && _posts.isNotEmpty;

  void pump() {
    if (_busy != null || !(saving || _releaseDue)) return;
    _busy = Completer<void>();
    unawaited(_drain());
  }

  /// At most one snapshot is in the worker. While it writes, capture
  /// updates just the latest state. Never install an old acknowledgement
  /// as editor state or as the next checkpoint.
  Future<void> _drain() async {
    var asynchronous = false, works = false;
    try {
      while (saving || _releaseDue) {
        final posts = _posts.values.toList();
        if (failure == null || saving) {
          final writing = storage.generation;
          try {
            final result = storage.write();
            if (result is Future<void>) {
              asynchronous = true;
              await result;
            }
          } on Object catch (error) {
            // Leave the previous checkpoint alone. Release explicit posts
            // from memory, but write only the next change again.
            _fail(error, writing: writing);
            continue;
          }
          _durable = writing;
          works = works || failure != null;
          failure = null;
          _refused = null;
        }
        for (final post in posts) {
          if (!_releaseDue) break;
          if (_posts.remove(post.seq) == null) continue;
          final pending = store.state.pending[post.seq];
          if (pending == null) continue;
          // A push during the write can occupy a fresh ID or settle a
          // retry. Check the current history just before sending.
          if (store.state.canReleasePost(pending)) {
            store.core.send(post.command, post.seq);
          } else {
            store.dispatch(SubmitWithheld(post.seq));
          }
        }
      }
    } on Object catch (error) {
      _fail(error, writing: storage.generation);
    } finally {
      _busy!.complete();
      _busy = null;
      if (failure != null || asynchronous || works) store._draftsChanged();
    }
  }

  void setAside() {
    _busy = Completer<void>();
    unawaited(_move());
  }

  Future<void> _move() async {
    try {
      final result = storage.writer.setAside();
      backup = result is Future<String> ? await result : result;
      failure = null;
      // Nothing was captured while the damaged file was in the way.
      storage.capture(store.state);
      store._draftsChanged();
    } on Object catch (error) {
      _fail(error);
    }
    await _drain();
  }

  Future<void> flush() {
    // Whoever closes asks for what the disk refused.
    if (_busy == null && _refused != null) _refused = -1;
    // A listener may request a flush inside dispatch, before its pump.
    pump();
    return _busy?.future ?? Future.value();
  }

  Future<void>? _closing;
  Future<void> close() {
    if (_closing case final closing?) return closing;
    final closing = _closing = _close();
    // Synchronous dispose cannot await shutdown. Handle that path here,
    // but return the original failure to callers that do await close.
    unawaited(closing.catchError((Object error) => _fail(error)));
    return closing;
  }

  Future<void> _close() async {
    if (_busy != null || saving) await flush();
    await storage.close();
  }
}
