import 'dart:async';
import 'dart:typed_data';

import 'package:lalia/core/core.dart';
import 'package:lalia/core/frb/api.dart' show AnswerDto, doConfirmReader;
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/note_desk.dart';
import 'package:lalia/core/note_model.dart' show NotePart;
import 'package:lalia/core/player_device.dart' show Film;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/search.dart';
import 'package:lalia/core/share.dart';
import 'package:lalia/core/voice.dart';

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
class SeenCore
    implements
        DraftStore,
        PostedFiles,
        FilmStore,
        NotesCore,
        VoiceCore,
        SearchingCore,
        MentionsCore {
  SeenCore(this.inner, this.news, this.real, this.now) {
    inner.snapshots.listen((s) {
      _checkFiles(s);
      if (_late case final late?) {
        late.add(s);
      } else {
        _show(s);
      }
      news.tell();
    });
    inner.voice.listen((v) {
      newestVoice = v;
      _voice.add(v);
      news.tell();
    }, onError: _voice.addError);
    inner.notes.io = _SeenNotes(this);
  }

  final FrbCore inner;
  final News news;
  final Zone real;

  /// The clock of the screens, in milliseconds.
  final int Function() now;
  // At once, so that the app has seen all that the test is told of.
  final _out = StreamController<Snapshot>.broadcast(sync: true);
  final _voice = StreamController<VoiceView>.broadcast(sync: true);

  /// What the node said last of voice.
  VoiceView? newestVoice;
  final _open = <int, String>{};
  var _calls = 0;

  /// Commands and direct calls, with the revision of each mention count.
  final asked = <(String, int?)>[];

  /// Just the commands sent through [send].
  final commands = <String>[];

  /// Every post, on both devices. The read answers identify the actual
  /// drafts, even if none of those answers has reached the window yet.
  final warnings = <int, Set<int>>{};
  final _posts = <int, Command>{};
  final _numbers = <int, int>{};
  final _unknown = <int>{};
  final missedWarnings = <String>[];

  void _checkFiles(Snapshot s) {
    for (final use in s.fileUses ?? const <FileUse>[]) {
      if (use.item.isEmpty && use.placeData == PlaceData.unknown) {
        _unknown.add(use.part);
      }
    }
    if (s.seq case final seq?) {
      if (s.waitingFile case final number?) _numbers[seq] = number;
      final post = _posts.remove(seq);
      if (post == null || s.error != null) return;
      final seen = warnings[seq] ?? const <int>{};
      for (final number in [
        ...?(post.args['files'] as Map<int, NamedFile>?)?.keys,
        for (final read in post.args['reading'] as List<int>? ?? const [])
          _numbers[read],
      ]) {
        if (number == null ||
            _unknown.contains(number) && !seen.contains(number)) {
          missedWarnings.add('post $seq, file $number, warned at Send: $seen');
        }
      }
    }
  }

  /// What the app does not see yet, while the answers are held back.
  List<Snapshot>? _late;
  late FrbAdapterState _before;

  void _show(Snapshot s) {
    _open.remove(s.seq);
    _out.add(s);
  }

  bool get holds => _late != null;

  /// What the end of the app waits for just now.
  List<String> get ending => [
    ...inner.ending,
    if (_lateNotes.isNotEmpty) '${_lateNotes.length} answers held back here',
  ];

  /// The chats that the node lists, also while the app does not hear of it.
  Iterable<String> get chats =>
      inner.adapterState.lastSnapshot.chats.map((c) => c.id);

  /// The app asks for the messages of a chat once in each start.
  final _asked = <Object?>{};
  final askedTwice = <Object?>[];

  /// The answers about notes that are held back.
  final _lateNotes = <Completer<void>>[];

  @override
  NoteDesk get notes => inner.notes;

  @override
  Iterable<UnsavedNote> get unsavedNotes => inner.unsavedNotes;

  @override
  String noteChat(String chat) => inner.noteChat(chat);

  /// A call about notes ends here a turn of the event loop later: by then the
  /// notes have asked for what follows from it.
  Future<T> _noteCall<T>(Future<T> Function() ask) {
    _calls++;
    return real.run(
      () => ask().whenComplete(
        () => Timer.run(() {
          _calls--;
          news.tell();
        }),
      ),
    );
  }

  void _answerNotes([Object? loss]) {
    final late = [..._lateNotes];
    _lateNotes.clear();
    for (final one in late) {
      loss == null ? one.complete() : one.completeError(loss);
    }
  }

  /// From now on the app gets no news, as with a slow disk.
  void hold() {
    // An app that said yes to its end can stay open after all.
    _closing = false;
    _before = inner.adapterState;
    _late = [];
  }

  /// The app hears that its commands have no answer. Whether they were done
  /// it sees at the [release]. If the notes lost answers, this completes once
  /// they have said so, and before any news of the node: with that they send
  /// again, and the words are gone.
  Future<void>? lose() {
    for (final (i, s) in _late!.indexed) {
      if (s.seq == null) continue;
      final failed = CommandFailed(s.seq!, 'No answer.');
      _show(stepFrbAdapter(_before, failed).$2!);
      _late![i] = s.unprompted;
    }
    var lost = _lateNotes.length;
    if (lost == 0) return null;
    final told = Completer<void>.sync();
    void heard() {
      if (--lost > 0) return;
      notes.removeListener(heard);
      told.complete();
    }

    notes.addListener(heard);
    _answerNotes(const CoreFailure('No answer.'));
    return told.future;
  }

  void release() {
    final late = _late!;
    _late = null;
    late.forEach(_show);
    _answerNotes();
  }

  @override
  Stream<Snapshot> get snapshots => _out.stream;

  /// The app may come later than the first word.
  @override
  Stream<VoiceView> get voice => Stream.multi((app) {
    if (newestVoice case final now?) app.addSync(now);
    app.addStream(_voice.stream);
  });

  /// The screens' timers and all steps go by one clock.
  @override
  int filmClock() => now() * 1000;

  /// A new opening can start before the last one reports its cancellation.
  final opening = <PostedFilm>[];

  @override
  Future<Film?> film(String chat, String item, int part, Future<void> closed) =>
      real.run(() async {
        final key = (chat, item, part);
        opening.add(key);
        try {
          final film = await inner.film(chat, item, part, closed);
          if (film == null) return null;
          return (
            session: film.session,
            id: film.id,
            size: film.size,
            drop: film.drop,
            gone: film.gone.whenComplete(news.tell),
            loads: film.loads,
          );
        } finally {
          opening.remove(key);
          news.tell();
        }
      });

  @override
  PictureDevice? get pictures => inner.pictures;

  @override
  Future<List<ListedApp>?> soundApps({int? window}) =>
      inner.soundApps(window: window);

  @override
  void doVoice(VoiceDeed deed) => real.run(() => inner.doVoice(deed));

  @override
  void send(Command command, int seq) {
    if (command.op == 'submit') _posts[seq] = command;
    _open[seq] = command.op;
    asked.add((command.op, null));
    commands.add(command.op);
    // Older and newer pages of a chat are asked for with more than its name.
    if (command case Command(
      op: 'snapshot',
      args: {'chat': final chat},
    ) when command.args.length == 1 && !_asked.add(chat)) {
      askedTwice.add(chat);
    }
    real.run(() => inner.send(command, seq));
  }

  Future<T> _call<T>(String name, Future<T> Function() run, {int? revision}) {
    _calls++;
    asked.add((name, revision));
    return real.run(
      () => run().whenComplete(() {
        _calls--;
        news.tell();
      }),
    );
  }

  @override
  MatchWindow get matchWindow => inner.matchWindow;

  @override
  Future<Uint8List?> postedBytes(FileUse post) =>
      _call('postedBytes', () => inner.postedBytes(post));

  @override
  Future<FoundPage?> findMessages(
    SearchQuestion question, {
    required bool more,
  }) => _call('findMessages', () => inner.findMessages(question, more: more));

  @override
  Future<int?> unreadMentions(int revision) => _call(
    'unreadMentions',
    () => inner.unreadMentions(revision),
    revision: revision,
  );

  @override
  Future<void> markEditsSeen(List<Row> rows) =>
      _call('markEditsSeen', () => inner.markEditsSeen(rows));

  @override
  Future<MentionPage?> mentions(
    int revision,
    int number, {
    required bool open,
    int? after,
  }) => _call(
    'mentions',
    () => inner.mentions(revision, number, open: open, after: after),
  );

  @override
  Future<List<SavedDraft>> loadDrafts() =>
      _call('loadDrafts', inner.loadDrafts);

  @override
  Future<void> saveDrafts(String chat, List<SavedDraft> drafts) =>
      _call('saveDrafts', () => inner.saveDrafts(chat, drafts));

  @override
  Future<List<int>?> loadSettings() =>
      _call('loadSettings', inner.loadSettings);

  @override
  Future<void> saveSettings(List<int> settings, {required bool keepOld}) =>
      _call(
        'saveSettings',
        () => inner.saveSettings(settings, keepOld: keepOld),
      );

  @override
  Future<bool> settled([Future<void> Function()? last]) {
    // The app waits for these before it ends.
    _closing = true;
    _answerNotes();
    // It stays open if something could not be saved. Otherwise it ends, and
    // what the notes send again meanwhile gets its answer too.
    return _call('settled', () async {
      var ends = false;
      try {
        return ends = await inner.settled(last);
      } finally {
        _closing = ends;
      }
    });
  }

  var _closing = false;

  @override
  Future<void> close() => real.run(inner.close);

  /// What the app still waits for, or null.
  String? get waits {
    if (_open.length > (_late?.where((s) => s.seq != null).length ?? 0)) {
      return 'answers to ${_open.values}';
    }
    if (_calls > _lateNotes.length) {
      return '$_calls calls for notes, drafts, settings or the end';
    }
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

/// What the notes ask of the node, in real time. The answers can be held back.
/// Rows go on to arrive: they are not the answer. Drafts are not held, because
/// the app says nothing about a slow one.
class _SeenNotes implements NoteIo {
  _SeenNotes(this._seen);
  final SeenCore _seen;
  NoteIo get _node => _seen.inner;

  Future<AnswerDto> _answer(Future<AnswerDto> Function() ask) =>
      _seen._noteCall(() async {
        final got = await ask();
        if (_seen.holds && !_seen._closing) {
          final late = Completer<void>();
          _seen._lateNotes.add(late);
          _seen.news.tell();
          await late.future;
        }
        return got;
      });

  @override
  void showNotes(String chat, String? note, int limit) =>
      _seen.real.run(() => _node.showNotes(chat, note, limit));

  @override
  Future<AnswerDto> sendPart(
    String chat,
    ({int? base, List<String> entries, String? note, NotePart part}) next,
  ) => _answer(() => _node.sendPart(chat, next));

  @override
  Future<AnswerDto> setDeleted(
    String chat,
    String note,
    String action, {
    required bool deleted,
  }) => _answer(() => _node.setDeleted(chat, note, action, deleted: deleted));

  @override
  Future<List<NoteDraft>> loadNoteDrafts() =>
      _seen._noteCall(_node.loadNoteDrafts);

  @override
  Future<void> saveNoteDrafts(String chat, List<NoteDraft> drafts) =>
      _seen._noteCall(() => _node.saveNoteDrafts(chat, drafts));
}
