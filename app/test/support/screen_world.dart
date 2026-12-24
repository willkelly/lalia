import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/gestures.dart' show kSecondaryButton;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart'
    show TestCase, booleans, integers, sampled;
import 'package:lalia/core/core.dart' show Core;
import 'package:lalia/core/frb/api.dart' show doCreateDm;
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/open_io.dart' show closeWindow, openCore;
import 'package:lalia/core/protocol.dart' show AlertLevel, Row, generalChannel;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/sidebar.dart' show alertLevelNames, alertOptions;

import 'app.dart';
import 'profiles.dart';
import 'screen_devices.dart';
import 'screen_model.dart';
import 'screen_nodes.dart';
import 'seen.dart';
import 'timeline_fixture.dart' show createOfflineDm;

/// One thing that a person can do, for the window and for the app without
/// one. [T] is what it is done to.
class Gesture<T> {
  const Gesture(
    this.name, {
    this.when = _always,
    this.inDialog = false,
    this.opens = false,
    this.leadsTo = const {},
    this.saves = false,
    required this.window,
    required this.headless,
    this.deed,
  });

  /// It needs only what every device has: the message box and Enter.
  Gesture.keys(
    this.name,
    Future<void> Function(World w, Device d) deed, {
    this.when = _always,
    this.inDialog = false,
    this.opens = false,
    this.leadsTo = const {},
    this.saves = false,
  }) : window = ((_, _) async {}),
       headless = ((_, _) {}),
       deed = ((w, d, _) => deed(w, d));

  /// It is counted by this name.
  final String name;

  /// Whether it can be done now.
  final bool Function(World w, Device d) when;
  static bool _always(World w, Device d) => true;

  /// It is done in an open dialog, or else while none is open.
  final bool inDialog;

  /// It can leave a dialog open, or lead to a gesture that is only pressed
  /// within another one.
  final bool opens;

  /// The gestures that can be done only after this one, on either device.
  final Set<String> leadsTo;

  /// It must have met each [Fault], on one of the devices.
  final bool saves;
  final Future<void> Function(Windowed d, T on) window;
  final FutureOr<void> Function(Headless d, T on) headless;

  /// What it means. Where it saves something, [World.save] draws the faults.
  /// Without this it is never drawn, only pressed within another deed.
  final Future<void> Function(
    World w,
    Device d,
    Future<void> Function(T on) press,
  )?
  deed;

  /// Asked here, because only the gesture itself knows its [T].
  bool get isDrawn => deed != null;

  Future<void> press(Device d, T on) async {
    if (!isDrawn) d.world._done.add('$name ${d.name}');
    return switch (d) {
      _ when name == _dead => null,
      Windowed() => await window(d, on),
      Headless() => await headless(d, on),
    };
  }

  Future<void> run(World w, Device d) => deed!(w, d, (on) => press(d, on));
}

/// The gesture of this name does nothing, as if its button were dead. Then the
/// history must be red.
final _dead = Platform.environment['SCREEN_DEAD'];

/// What every run must have done on both devices, and how often.
Map<String, int> requiredOf(List<ScreenFeature> features) => {
  for (final name in [
    'open',
    'restart',
    for (final g in _gestures(features)) g.name,
  ])
    for (final device in deviceNames) '$name $device': 1,
  for (final g in _gestures(features))
    if (g.saves)
      for (final f in Fault.values) '${g.name} ${f.name}': 1,
  _diesElsewhere: _deaths,
};

/// Only then can the next start open the wrong chat. Without the
/// saving of the open chat, the first one was red.
const _deaths = 2;
final _diesElsewhere = 'die in another chat ${deviceNames.first}';

const _linked = 'link';

Iterable<Gesture<Object?>> _gestures(List<ScreenFeature> features) => [
  _choose,
  for (final f in features) ...f.gestures,
];

/// What a feature adds to every history: see `chat_gestures.dart`.
abstract class ScreenFeature {
  const ScreenFeature();
  List<Gesture<Object?>> get gestures;

  /// Its open dialog, if any, allows the app to be closed.
  bool canRestart(Device d) => true;

  /// Done in each chat before the first drawn deed.
  Future<void> begin(World w, Device d) async {}

  /// The words of [row] after its author, or null if it is of another feature.
  List<String>? words(Device d, Row row);

  /// What stands in the open dialog, or null if it is not of this feature. And
  /// what must stand there.
  String? dialog(Device d) => null;
  String? asked(Held held) => null;

  /// What else can be seen of the feature on [d], and what must be seen.
  Map<String, Object?> shown(Device d) => const {};
  Map<String, Object?> expected(Device d) => const {};

  /// The app on [d] was ended and starts again.
  void restarted(Device d) {}

  /// The window of [d] is no longer the one in use.
  void away(Device d) {}

  /// What the feature still does by itself on [d], or null.
  String? awaits(Device d) => null;

  /// Whether the feature has [words] ready to be shown.
  bool says(Headless d, String words) => false;
}

/// When the next start comes, and what the disk did to the profile before it.
enum _Next { free, died, prepared, damaged, whileOpen, whileClosing }

/// What can happen to a command that saves something.
enum Fault { none, held, lost, refused }

const refuse =
    'CREATE TRIGGER fault BEFORE INSERT ON sent '
    "BEGIN SELECT RAISE(ABORT, 'fault'); END";

class World {
  World(this.tc, this.tester, this.features, this.seen, this.wanted);
  final TestCase tc;
  final WidgetTester tester;

  /// What people do with items is in the lists of these.
  final List<ScreenFeature> features;
  final Seen seen;

  /// What earlier histories did not draw is drawn more often in this one.
  final Set<String> wanted;

  /// The cell of the deed being done, and those that the next comparison
  /// proves.
  var _doing = '', _gesture = '';
  final _done = <String>[];
  final news = News();
  final history = <String>[];
  late final Directory root;
  late final Device window, other;
  late final List<String> chats;
  var linked = true;
  var _texts = 0;

  int now = firstTime;
  void pass(Duration time) {
    now += time.inMilliseconds;
    setNodeClock(now);
  }

  /// A failure prints these notes.
  void note(String deed) {
    final what = deed.replaceAll('\n', '⏎');
    history.add(what);
    tc.note(what);
  }

  /// As a person types it. Nothing of it may be lost.
  String newText() {
    final text = 'text ${++_texts}';
    return tc.draw(
      sampled([
        text,
        ' $text ',
        '$text  two spaces',
        '$text\nand a second line',
        '$text 🙂',
        '$text ${'and more ' * 20}',
        '$text https://a.example/',
        '$text \ufffd!',
      ]),
    );
  }

  Future<void> start({required bool ownDevice}) async {
    pass(Duration.zero);
    late final FrbCore a, b;
    late final String dm;
    await tester.runAsync(() async {
      root = await Directory.systemTemp.createTemp('lalia-screens-');
      a = await foundCore('${root.path}/a', memberName: 'Alice');
      b = await joinCore(
        a,
        '${root.path}/b',
        memberName: ownDevice ? 'Alice' : 'Bob',
        member: ownDevice ? a.opened.memberIdHex : null,
      );
      dm = ownDevice
          ? await createOfflineDm(a.opened)
          : (await doCreateDm(
              sessionId: a.opened.sessionId,
              memberIdsHex: [b.opened.memberIdHex],
            )).dmIdHex;
      await listed(a, dm);
      await listed(b, dm);
    });
    // The core lists the chats by their ID.
    final general = a.opened.defaultChatIdHex;
    chats = [
      for (final id in [general, dm]..sort())
        id == general ? generalChannel.id : id,
    ];
    window = Windowed(this, '${root.path}/a', 'Alice');
    other = Headless(this, '${root.path}/b', ownDevice ? 'Alice' : 'Bob');
    window.core = await _seen(a);
    other.core = await _seen(b);
    await other.show();
    await quiet();
    for (final d in [window, other]) {
      await tester.runAsync(d.core.confirmDevices);
      await quiet();
    }
    for (final chat in chats.reversed) {
      await other.open(chat);
      await quiet();
      pass(const Duration(minutes: 1));
      for (final f in features) {
        await f.begin(this, other);
      }
    }
    _watchFrames();
    await window.show();
    await quiet();
  }

  Future<SeenCore> _seen(FrbCore inner) async =>
      (await tester.runAsync(() async => SeenCore(inner, news, Zone.current)))!;

  String? _awaited() => _working() ?? _travelling() ?? _working();

  /// What a device still does by itself. It is asked before and after
  /// [_travelling]: a command that ends or an entry that arrives between two
  /// looks is seen by the last one.
  String? _working() {
    for (final d in [window, other]) {
      final missing =
          d.core.waits ??
          (d.savesDrafts ? 'drafts' : null) ??
          features.map((f) => f.awaits(d)).nonNulls.firstOrNull;
      if (missing != null) return '${d.name}: $missing';
    }
    return null;
  }

  Device across(Device d) => d == window ? other : window;

  /// Two people, not two devices of one.
  bool get two => window.held.person != other.held.person;

  String? _travelling() {
    for (final d in [window, other]) {
      final missing = linked
          ? d.core.unsent ?? (two ? null : d.core.unsentSettings) ?? d.sealed
          : d.core.linked
          ? 'the end of the link'
          : null;
      if (missing != null) return '${d.name}: $missing';
    }
    return null;
  }

  Future<void> until(String? Function() awaited) async {
    for (;;) {
      final next = news.next;
      await tester.idle();
      final missing = awaited();
      if (missing == null) return;
      final came = await tester.runAsync(
        () => next
            .then((_) => true)
            .timeout(const Duration(seconds: 60), onTimeout: () => false),
      );
      if (came != true) fail('Still awaited: $missing');
    }
  }

  /// Both nodes and both apps are done. The window is drawn only then.
  Future<void> quiet() async {
    do {
      await until(_awaited);
      // Half a minute on the clock of the test, not of the wall: a screen that
      // still moves then waits for something that does not come.
      try {
        await tester.pumpAndSettle(
          const Duration(milliseconds: 100),
          EnginePhase.sendSemanticsUpdate,
          const Duration(seconds: 30),
        );
      } on FlutterError catch (e) {
        final open = window.showsChat ? window.store.state.activeChat : null;
        expect(open, window.held.chat, reason: 'the chat that is in use');
        fail('The window still moves, with the chat $open in use: $e');
      }
      other.looks();
    } while (_awaited() != null);
    if (linked) Held.share(window.held, other.held);
    for (final d in [window, other]) {
      d.held.resume();
      pass(const Duration(seconds: 1));
      if (d.showsChat) {
        d.held.look(now, active: d.active);
      }
    }
    if (linked) Held.share(window.held, other.held);
  }

  Deed did(Device d, Object what, {String? chat, Deed? on}) {
    final deed = Deed(d.held.person, chat ?? d.chat, now, what, on: on);
    d.held.add(deed);
    return deed;
  }

  T pick<T>(List<T> from) =>
      from[tc.draw(integers(min: 0, max: from.length - 1))];

  /// [go] is a gesture that saves [what] was done, or it meets a fault. An
  /// open dialog stays until it has its answer.
  Future<void> save(
    Device d,
    Future<void> Function() go,
    void Function() what, {
    bool faults = true,

    /// Pressing once more, if not by Enter.
    Future<void> Function()? repeat,

    /// Pressing once more, where that is a second deed.
    Future<void> Function()? anew,

    /// What else can be done before the answer comes.
    Map<String, Future<void> Function()> meanwhile = const {},

    /// Another text is typed after the answer was lost.
    Future<void> Function()? other,
  }) async {
    // The way to a gesture that is only pressed after another text.
    final way = other != null && _wantsWithin(d);
    final better = {
      for (final f in Fault.values)
        if (wanted.contains('$_gesture ${f.name}') || way && f == Fault.lost) f,
    }.toList();
    final fault = !faults
        ? Fault.none
        : tc.draw(
            sampled(
              better.isNotEmpty && tc.draw(integers(min: 0, max: 3)) != 0
                  ? better
                  : Fault.values,
            ),
          );
    final dialog = d.held.dialog != null;
    repeat ??= anew ?? d.send;
    if (faults) {
      _done.addAll(['$_doing ${fault.name}', '$_gesture ${fault.name}']);
    }
    if (fault == Fault.none) {
      await go();
      what();
      return quiet();
    }
    if (fault == Fault.refused) {
      note('  and it is refused');
      storeSql(d.dir, refuse);
      await go();
      await quiet();
      expect(d.says('Not saved yet'), isTrue, reason: 'the refusal is shown');
      expect(d.asks, dialog, reason: 'a dialog stays after a refusal');
      expect(d.box(), d.held.drafts[d.chat] ?? '');
      storeSql(d.dir, 'DROP TRIGGER fault');
      pass(const Duration(seconds: 1));
      note('  and done again');
      await repeat();
      what();
      return quiet();
    }
    d.core.hold();
    await go();
    what();
    await quiet();
    expect(d.asks, dialog, reason: 'a dialog stays until it has its answer');
    pass(const Duration(seconds: 1));
    final String then;
    if (fault == Fault.held) {
      then = tc.draw(
        sampled(['nothing', 'close', if (dialog) 'again', ...meanwhile.keys]),
      );
      note('  and before the answer: $then');
    } else {
      d.core.lose();
      await tester.idle();
      await tester.pumpAndSettle();
      expect(d.says('No answer.'), isTrue, reason: 'the loss is shown');
      expect(d.asks, dialog, reason: 'a dialog stays after a lost answer');
      then = way
          ? 'other text'
          : tc.draw(
              sampled([
                'close',
                'again',
                dialog ? 'news, then again' : 'nothing',
                if (other != null) 'other text',
              ]),
            );
      note('  and the answer is lost, then: $then');
    }
    switch (then) {
      case 'close':
        return restart(d);
      case 'other text':
        return other!();
      case 'again':
        await repeat();
        // A dialog and the message box keep the ID of what they send.
        if (anew != null) what();
      default:
        await meanwhile[then]?.call();
    }
    await quiet();
    d.core.release();
    await quiet();
    if (then == 'news, then again') {
      await repeat();
      await quiet();
    }
  }

  /// The app is closed and started again as a person does it. The next start
  /// may come early: it says so and opens once the profile is free.
  Future<void> restart(Device d) async {
    final elsewhere = d == window && d.held.elsewhere;
    final next =
        elsewhere &&
            wanted.contains(_diesElsewhere) &&
            tc.draw(integers(min: 0, max: 3)) != 0
        ? _Next.died
        : tc.draw(sampled(_Next.values));
    if (elsewhere && next == _Next.died) _done.add(_diesElsewhere);
    final spoilt = [
      // While the answer is held back the last one is not on the screen.
      if (next == _Next.damaged && !d.core.holds)
        for (final l in d.held.lines(d.chat))
          if (l.words.isNotEmpty && d.held.canDamage(l.first)) l.first,
    ];
    final line = spoilt.isEmpty ? null : pick(spoilt);
    final id = line == null ? null : d.row(line).eventId!;
    note('${d.name}: close and start again, without a link (${next.name})');
    late final Future<Core?> opening;
    var waits = false;
    void open() => opening = d.core.real.run(
      () => openCore(
        environment: {'LALIA_V2_PROFILE': d.dir, 'LALIA_V2_LOCAL_ONLY': '1'},
        onDraining: () {
          waits = true;
          news.tell();
        },
      ),
    );
    if (next == _Next.whileOpen) {
      open();
      await until(() => waits ? null : '${d.name} to say that it waits');
      await d.waits();
    }
    if (next == _Next.died) {
      // Nobody asks the app to save anything any more. The open chat was saved
      // when it changed: this only looks whether that write has ended.
      var saved = !d.store.channelPreferencesBusy;
      if (!saved) {
        unawaited(
          d.store.flushChannelPreferences().whenComplete(() {
            saved = true;
            news.tell();
          }),
        );
      }
      await until(() => saved ? null : '${d.name} to save its open chat');
      await tester.runAsync(d.core.close);
      d.store.dispose();
    } else {
      var closed = false;
      unawaited(
        d.store
            .requestExit(
              closeWindow: () => d.core.real.run(
                () => closeWindow(
                  d.core.inner,
                  () async {},
                ).whenComplete(news.tell),
              ),
            )
            .then((ok) => closed = ok),
      );
      if (next == _Next.whileClosing) open();
      await until(() => closed ? null : '${d.name} to close');
    }
    linked = false;
    d.held.restarted();
    for (final f in features) {
      f.restarted(d);
    }
    if (next == _Next.prepared || next == _Next.damaged) {
      storeSql(d.dir, 'UPDATE chats SET version=1');
    }
    if (line != null) {
      storeSql(
        d.dir,
        "UPDATE entries SET payload=X'ff' "
        "WHERE hex(device)||hex(event)=upper('$id')",
      );
      d.held.damaged.add(line);
    }
    if (next.index <= _Next.damaged.index) open();
    final again = await tester.runAsync(() => opening);
    d.core = await _seen(
      again is FrbCore ? again : fail('${d.name} does not start: $again'),
    );
    await d.show();
    await quiet();
  }

  Future<void> _open(Device d) async {
    final chat = chats.firstWhere((c) => c != d.chat);
    final beside = tc.draw(booleans());
    note('${d.name}: open $chat${beside ? ' beside it' : ''}');
    await d.open(chat, beside: beside);
    await quiet();
  }

  Future<void> _day() async {
    note('a day passes, with nobody at the window');
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    window.active = false;
    for (final f in features) {
      f.away(window);
    }
    await quiet();
    pass(const Duration(days: 1));
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    window.active = true;
    await quiet();
  }

  Future<void> _link() async {
    note('the link comes back');
    connect(window.core.inner, other.core.inner);
    linked = true;
    await quiet();
  }

  bool _wantsFault(String gesture) =>
      Fault.values.any((f) => wanted.contains('$gesture ${f.name}'));

  /// Whether the present gesture goes on until it saves something. Mostly it
  /// does while one of its faults is wanted.
  bool goesOn() =>
      _wantsFault(_gesture) && tc.draw(integers(min: 0, max: 3)) != 0 ||
      tc.draw(booleans());

  bool _wantsWithin(Device d) => _gestures(
    features,
  ).any((g) => !g.isDrawn && wanted.contains('${g.name} ${d.name}'));

  /// One drawn deed.
  Future<void> step() async {
    pass(Duration(minutes: 1, seconds: tc.draw(integers(min: 0, max: 1))));
    final d = tc.draw(booleans()) ? window : other;
    final dialog = d.held.dialog != null;
    final possible = <(String, bool, Future<void> Function())>[
      if (!dialog) ('open', false, () => _open(d)),
      if (features.every((f) => f.canRestart(d)))
        ('restart', false, () => restart(d)),
      ('', false, _day),
      if (!linked) (_linked, false, _link),
      for (final g in _gestures(features))
        if (g.isDrawn && g.inDialog == dialog && g.when(this, d))
          (g.name, g.opens, () => g.run(this, d)),
    ];
    // Most of the draws go to what is wanted, or opens the way to it.
    bool wants(String name) =>
        wanted.contains('$name ${d.name}') || _wantsFault(name);
    final leads =
        _wantsWithin(d) ||
        _gestures(features).any((g) => g.inDialog && wants(g.name));
    final toDeath = d == window && wanted.contains(_diesElsewhere)
        ? (d.held.elsewhere ? 'restart' : 'open')
        : null;
    final can = {for (final p in possible) p.$1};
    final later = {
      for (final device in deviceNames)
        for (final g in _gestures(features))
          if (wanted.contains('${g.name} $device') &&
              !(device == d.name && can.contains(g.name)))
            g.name,
    };
    final ways = {
      if (later.isNotEmpty) _linked,
      for (final g in _gestures(features))
        if (g.leadsTo.any(later.contains)) g.name,
      ?toDeath,
    };
    final better = [
      for (final p in possible)
        if (wants(p.$1) || p.$2 && leads || ways.contains(p.$1)) p,
    ];
    final (name, _, go) = pick(
      better.isNotEmpty && tc.draw(integers(min: 0, max: 3)) != 0
          ? better
          : possible,
    );
    _doing = '$name ${d.name}';
    _gesture = name;
    if (name.isNotEmpty) _done.add(_doing);
    await go();
  }

  void compare() {
    expect(tester.takeException(), isNull);
    expect(_covered, isEmpty, reason: 'reactions stand clear in every frame');
    for (final d in [window, other]) {
      expect(d.fetched, isEmpty, reason: 'a link is only opened by a click');
      expect(d.shown(), d.expected(), reason: d.name);
    }
    _done.forEach(seen.count);
    _done.clear();
  }

  final _covered = <String>{};
  var _ended = false;

  /// What moves for one frame is seen by a person, but not by [compare].
  void _watchFrames() => tester.binding.addPostFrameCallback((_) {
    if (_ended) return;
    _covered.addAll(coveredByReactions(tester));
    _watchFrames();
  });

  Future<void> end() async {
    _ended = true;
    await tester.pumpWidget(const SizedBox());
    await tester.runAsync(
      () => Future.wait([window.core.close(), other.core.close()]),
    );
    window.store.dispose();
    other.store.dispose();
    await tester.runAsync(() => root.delete(recursive: true));
  }
}

/// What a chat may announce, or what holds for all channels again.
final _choose = Gesture<(String, AlertLevel?)>(
  'choose',
  window: (d, choice) async {
    final (chat, level) = choice;
    await d.tester.tap(byId(ident('chat', chat)), buttons: kSecondaryButton);
    await d.tester.pumpAndSettle();
    await d.tap(find.text(alertLevelNames[level] ?? 'As for all channels'));
  },
  // Its name, the levels, and the way back.
  headless: (d, choice) =>
      alertOptions(d.store, choice.$1)[1 + (choice.$2?.index ?? 3)].onTap!(),
  deed: (w, d, press) async {
    final chat = w.tc.draw(sampled(w.chats));
    final level = w.tc.draw(
      sampled([
        ...AlertLevel.values,
        if (chat == generalChannel.id && d.held.level(chat) != null) null,
      ]),
    );
    w.note('${d.name}: ${level?.name ?? 'no choice'} in $chat');
    await press((chat, level));
    w.did(d, (level: level?.name), chat: chat);
    await w.quiet();
  },
);
