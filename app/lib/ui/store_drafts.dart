part of 'store.dart';

/// A core sequence number belongs to one submission, even when the
/// window moves elsewhere or the editor contains more typing by now.
typedef _WaitingEdit = ({InFlight submitted, SendCommand effect});

(int, String, String?) _frontier(Doc doc) =>
    (doc.revision, doc.text, doc.lastEdit);

class _DraftQueue {
  _DraftQueue(this.store, this.storage, {required this.automatic});
  final Store store;
  final bool automatic;
  SessionDrafts storage;
  bool get network => storage.network;
  DraftFailure? failure;
  String? backup;
  bool retryable = false;
  bool get canSetAside => _busy == null && (failure?.canSetAside ?? false);
  bool get saving => failure == null && storage.generation != _durable;

  final _waiting = <String, _WaitingEdit>{};
  final _posts = <int, SendCommand>{};
  int _durable = 0;
  Completer<void>? _busy;
  final _startup = <void Function()>[];
  bool starting = true;

  void _fail(Object error, {bool writing = false}) {
    if (writing && failure != null && !retryable) return;
    // Neither paths nor exceptions (which may quote a draft) belong in logs.
    final problem = error is DraftFailure ? error : DraftFailure.unexpected;
    log('Draft checkpoint: ${problem.name}', name: 'lalia');
    failure = problem;
    retryable =
        writing &&
        switch (problem) {
          DraftFailure.full ||
          DraftFailure.permissions ||
          DraftFailure.storage => true,
          _ => false,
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
    try {
      if (automatic && snapshot.networkId != null) {
        storage = NetworkDrafts(storage.writer);
      }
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
    if (starting) return;
    // A chat post is an explicit Send, independent of local recovery.
    // Track permission changes even when we can't touch the checkpoint.
    if (network) {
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
          if (!state.canReleasePost(state.pending[seq]!)) seq,
      ]);
    }
    if (failure != null && !retryable) return;
    try {
      if (event is CoreSnapshot) {
        store._state = storage.restore(store.state, effects, store.editToken);
      }
      final state = store.state;
      storage.capture(state);
      if (state.coreStopped != null) {
        _waiting.clear();
        return;
      }
      _waiting.removeWhere(
        (key, edit) => state.notes[key]?.sent != edit.submitted,
      );
      for (final effect in effects.whereType<SendCommand>()) {
        if (effect.command.op != 'edit') continue;
        final args = effect.command.args;
        if (args case {'chat': final String chat, 'id': final String id}) {
          final key = noteLink(chat, id);
          final note = state.notes[key];
          final sent = note?.sent;
          if (sent != null &&
              sent.seq == effect.seq &&
              sent.token == args['edit_token']) {
            _waiting[key] = (submitted: sent, effect: effect);
            continue;
          }
        }
        throw DraftFailure.invalid;
      }
    } on Object catch (error) {
      _fail(error);
    }
  }

  // Only shared-note edits require a durable frontier before release.
  bool get _releaseEdits =>
      _waiting.isNotEmpty &&
      failure == null &&
      !store.state.core.recoveryHold &&
      !store.state.core.textOnly &&
      !store.state.core.notesPaused;

  bool get _releaseDue =>
      !store._disposed &&
      store.state.coreStopped == null &&
      (_posts.isNotEmpty || _releaseEdits);

  void pump() {
    if (_busy != null || !(saving || _releaseDue)) return;
    _busy = Completer<void>();
    unawaited(_drain());
  }

  /// At most one snapshot is in the worker. While it writes, capture
  /// updates just the latest state. Never install an old acknowledgement
  /// as editor state or as the next checkpoint.
  Future<void> _drain() async {
    var asynchronous = false;
    var guard = <InFlight>{};
    try {
      while (saving || _releaseDue) {
        // Bind the acknowledgement to exactly the submissions in this
        // write. A reply to one can enqueue another even during release.
        final batch = {
          if (_releaseEdits)
            for (final MapEntry(:key, value: edit) in _waiting.entries)
              key: (edit, _frontier(store.state.notes[key]!.facts!)),
        };
        final posts = _posts.values.toList();
        if (failure == null) {
          final writing = storage.generation;
          try {
            final result = storage.write(guard: guard);
            if (result is Future<void>) {
              asynchronous = true;
              await result;
            }
          } on Object catch (error) {
            // Leave the previous checkpoint alone. Release explicit posts
            // from memory, but never retry a write until asked.
            _fail(error, writing: true);
            continue;
          }
          // A guarded checkpoint is deliberately missing proof. Follow it
          // with a normal save of the frontier at release or later.
          if (guard.isEmpty) _durable = writing;
        }
        final guarded = guard;
        guard = {};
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
        for (final MapEntry(:key, value: (edit, observed)) in batch.entries) {
          if (!_releaseDue || !_releaseEdits) break;
          if (_waiting[key] != edit) continue;
          final note = store.state.notes[key];
          if (note == null || note.sent != edit.submitted) continue;
          // A rollback to the written frontier looks like an unchanged
          // history. Catch up once with automatic retry disabled, so even
          // a peer advancing during every write cannot block submission.
          if (!guarded.contains(edit.submitted) &&
              _frontier(note.facts!) != observed) {
            guard.add(edit.submitted);
            continue;
          }
          _waiting.remove(key);
          if (!note.editable || storage.protected(note.chat, note.id)) {
            store.dispatch(EditWithheld(key, edit.effect.seq));
          } else {
            store.core.send(edit.effect.command, edit.effect.seq);
          }
        }
      }
    } on Object catch (error) {
      _fail(error, writing: true);
    } finally {
      _busy!.complete();
      _busy = null;
      if (failure != null || asynchronous) store._draftsChanged();
    }
  }

  void retry() {
    retryable = false;
    failure = null;
    pump();
    store._draftsChanged();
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
      store.dispatch(const DraftsSetAside());
    } on Object catch (error) {
      _fail(error);
    }
    await _drain();
  }

  Future<void> flush() {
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
