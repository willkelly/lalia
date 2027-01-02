import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart' show LogicalKeyboardKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart'
    show TestCase, booleans, integers, sampled;
import 'package:lalia/core/core.dart' show Core;
import 'package:lalia/core/devices.dart' show DeviceAct;
import 'package:lalia/core/frb/api.dart' show doCreateDm;
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/open_io.dart' show closeWindow, openCore;
import 'package:lalia/core/protocol.dart' show Row, generalChannel;
import 'package:lalia/ui/key_fence.dart' show answerKeyFence, keyFence;
import 'package:lalia/ui/model.dart';

import 'app_service.dart';
import 'extension_gestures.dart';
import 'note_gestures.dart' show closeNotes;
import 'profiles.dart';
import 'app.dart' show checkPanesCurrent, chord, coveredByReactions;
import 'screen_devices.dart';
import 'screen_erases.dart';
import 'screen_model.dart';
import 'screen_nodes.dart';
import 'seen.dart';
import 'sign_in_service.dart';
import 'spoiler_gestures.dart' show opensSpoiler;

/// Whether something can be done while a menu is open.
enum AtMenu { never, also, only }

/// One thing that a person can do, for the window and for the app without
/// one. [T] is what it is done to.
class Gesture<T> {
  const Gesture(
    this.name, {
    this.when = _always,
    this.inDialog = false,
    this.samePerson = false,
    this.menu = AtMenu.never,
    this.arrives = false,
    this.leadsTo = const {},
    this.saves = false,
    this.apart = false,
    required this.window,
    this.headless,
    this.deed,
  });

  /// It needs only what every device has: the message box and Enter.
  Gesture.keys(
    this.name,
    Future<void> Function(World w, Device d) deed, {
    this.when = _always,
    this.inDialog = false,
    this.samePerson = false,
    this.menu = AtMenu.never,
    this.arrives = false,
    this.leadsTo = const {},
    this.saves = false,
    this.apart = false,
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

  /// It needs two devices of one person.
  final bool samePerson;

  /// What can be done only after this one, by name, or how that can end. Each
  /// names just the next step: [World.step] follows them.
  final Set<String> leadsTo;
  final AtMenu menu;

  /// It must also have reached the window while a menu was open there.
  final bool arrives;

  /// It must have met each [Fault], on one of the devices.
  final bool saves;

  /// It needs devices without a link. A restart ends the link.
  final bool apart;
  final Future<void> Function(Windowed d, T on) window;

  /// Null if only the window offers it.
  final FutureOr<void> Function(Headless d, T on)? headless;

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
  bool get needsWindow => headless == null;

  Future<void> press(Device d, T on) async {
    if (!isDrawn) d.world._done.add('$name ${d.name}');
    return switch (d) {
      _ when name == _dead => null,
      Windowed() => await window(d, on),
      Headless() => await headless!(d, on),
    };
  }

  Future<void> run(World w, Device d) => deed!(w, d, (on) => press(d, on));
}

/// The gesture of this name does nothing, as if its button were dead. Then the
/// history must be red.
final _dead = Platform.environment['SCREEN_DEAD'];

/// What every run must have done, on each device that can do it, and how often.
Map<String, int> requiredOf(List<ScreenFeature> features) => {
  for (final device in deviceNames) ...{
    'open $device': 1,
    if (device == deviceNames.first) 'resize $device': 1,
    'restart $device': 1,
    for (final f in features)
      for (final end in f.ends) '$end $device': 1,
    for (final g in _gestures(features))
      if (g.arrives && device == deviceNames.first)
        '$atMenu${g.name} $device': 1,
    for (final g in _gestures(features))
      if (device == deviceNames.first || !g.needsWindow) '${g.name} $device': 1,
  },
  for (final g in _gestures(features))
    if (g.saves)
      for (final f in Fault.values) '${g.name} ${f.name}': 1,
  _spoiltUnseen: 1,
  for (final front in _fronts.keys) '$_calledOver $front': 1,
  _diesElsewhere: _deaths,
};

/// Only then can the next start open the wrong chat. Without the
/// saving of the open chat, the first one was red.
const _deaths = 2;
final _diesElsewhere = 'die in another chat ${deviceNames.first}';

/// Nobody has looked at the last line of the open chat when it is spoilt, and
/// then somebody does. An app that skips such a line keeps its badge. The other
/// device has no window, the test says there what was seen.
final _spoiltUnseen = 'spoil an unseen last line ${deviceNames.first}';

const _linked = 'link';

/// While a menu is open.
const atMenu = 'a menu, and then ';

/// Whether something is wanted that needs two devices of one person.
bool wantsSamePerson(List<ScreenFeature> features, Set<String> wanted) =>
    _gestures(features).any(
      (g) =>
          g.samePerson &&
          {
            g.name,
            ...g.leadsTo,
          }.any((name) => deviceNames.any((d) => wanted.contains('$name $d'))),
    );

Iterable<Gesture<Object?>> _gestures(List<ScreenFeature> features) => [
  _called(overQuestion: false),
  _called(overQuestion: true),
  _calledUnanswered,
  for (final f in features) ...f.gestures,
];

/// What a feature adds to every history: see `chat_gestures.dart`.
abstract class ScreenFeature {
  const ScreenFeature();
  List<Gesture<Object?>> get gestures;

  /// How a deed can end, where the person must be told more than "saved". Each
  /// must have happened, like each gesture: see [World.ended].
  List<String> get ends => const [];

  /// Done in each chat before the first drawn deed.
  Future<void> begin(World w, Device d) async {}

  /// Done once the window is open, before the first drawn deed.
  Future<void> opened(World w) async {}

  /// The words of [row] after its author, or null if it is of another feature.
  List<String>? words(Device d, Row row);

  /// What stands under the line of [row].
  List<String> below(Device d, Row row) => const [];

  /// What stands in the open dialog, or null if it is not of this feature. And
  /// what must stand there.
  String? dialog(Device d) => null;
  String? asked(Held held) => null;

  /// What else can be seen of the feature on [d], and what must be seen.
  Map<String, Object?> shown(Device d) => const {};

  Map<String, Object?> expected(Device d) => const {};

  /// What has reached [d] besides messages. It changes with each arrival.
  String heard(Device d) => '';

  /// The app on [d] was ended and starts again.
  void restarted(Device d) {}

  /// A notification took the person on [d] away from what was open.
  void called(Device d) {}

  /// The window of [d] is no longer the one in use.
  void away(Device d) {}

  /// Whether the key Escape only ends something of this feature on [d] now,
  /// and closes nothing. It has ended then.
  bool escapes(Device d) => false;

  /// After every deed: what needs time on the clock of the screens.
  Future<void> rest(World w) async {}

  /// What the feature still does by itself on [d], or null.
  String? awaits(Device d) => null;

  /// Whether the feature has [words] ready to be shown.
  bool says(Headless d, String words) => false;
}

/// When the next start comes, and what the disk did to the profile before it.
enum _Next { free, died, prepared, damaged, whileOpen, whileClosing }

/// What can happen to a command that saves something.
enum Fault { none, held, lost, refused }

const _faults = {
  'sent': 'INSERT ON sent',
  'roster': "UPDATE ON meta WHEN NEW.k='latest_roster_env'",
};

/// The disk takes no more commands and no new roster.
void refuse(Device d) {
  for (final MapEntry(key: name, value: change) in _faults.entries) {
    storeSql(
      d.dir,
      'CREATE TRIGGER fault_$name BEFORE $change '
      "BEGIN SELECT RAISE(ABORT, 'fault'); END",
    );
  }
}

void accept(Device d) {
  for (final name in _faults.keys) {
    storeSql(d.dir, 'DROP TRIGGER fault_$name');
  }
}

/// A deed by its name, and how it is done.
typedef _Step = (String, Future<void> Function());

class World {
  World(this.tc, this.tester, this.features, this.seen, this.wanted);
  final TestCase tc;
  final WidgetTester tester;

  /// What people do with items is in the lists of these.
  final List<ScreenFeature> features;
  final Seen seen;

  /// Everything that a history writes stands on one page: the height is enough
  /// for 24 steps that ask two polls each. Both widths have the list of chats
  /// beside the panes.
  Size get size => Size(window.held.narrow ? 900 : 1280, 12000);

  /// How many lines of a chat each app loads at a time.
  int get loaded => 200;
  int get loadedThere => 200;

  /// Whether saving may meet a fault.
  bool get savesFail => true;

  /// What earlier histories did not draw is drawn more often in this one.
  final Set<String> wanted;

  /// The cell of the deed being done, and those that the next comparison
  /// proves.
  var _doing = '', _gesture = '';
  final _done = <String>[];
  final news = News();

  /// The service of the network, where everybody has signed in.
  final online = SignInService()..role.add(1);
  final history = <String>[];

  /// The names of the files that came with a line.
  final fileNames = <Deed, String>{};
  late final Directory root;
  late final Windowed window;
  late final Headless other;

  /// The chats that every history begins with.
  late final List<String> chats;
  late final String _general;
  String idOf(String chat) =>
      chat == generalChannel.id ? _general : chat.replaceFirst('#native-', '');
  bool isPrivate(String chat) =>
      chat != generalChannel.id && chats.contains(chat);
  var linked = true;
  var _texts = 0;

  int now = firstTime;

  /// The clock of the screens' timers. It goes on while they are drawn.
  int get screenNow => tester.binding.clock.now().millisecondsSinceEpoch;
  void pass(Duration time) {
    now += time.inMilliseconds;
    setNodeClock(now);
  }

  /// A failure prints these notes.
  void note(String deed) {
    final what = deed.replaceAll('\n', '⏎');
    history.add(what);
    _trace.add(what);
    tc.note(what);
  }

  /// What was done and proved, and what each pick was made from. One seed has
  /// to give the same trace in every run. The node draws the IDs of a new
  /// channel and a new message itself, so here they have a number: a channel
  /// that of its making, so that two of them in another order are seen.
  List<String> get trace {
    final ids = {
      for (final chat in {...window.held.channels, ...other.held.channels})
        idOf(chat),
    }.toList();
    return [
      for (final line in _trace)
        line.replaceAllMapped(_id, (found) {
          final id = found[0]!;
          if (!ids.contains(id)) ids.add(id);
          return 'ID ${ids.indexOf(id) + 1}';
        }),
    ];
  }

  static final _id = RegExp('[0-9a-f]{64,}');
  final _trace = <String>[];

  /// The next comparison proves [cell].
  void done(String cell) => _done.add(cell);
  int newName() => ++_texts;

  /// As a person types it. Nothing of it may be lost.
  String newText() {
    final text = 'text ${++_texts}';
    final covered = [
      '$text ||it was|| the ||butler||',
      '||$text https://a.example/|| or not',
      '$text || || and ||so||',
    ];
    final toOpen = opensSpoiler.any((name) => wants(window, name));
    if (toOpen && tc.draw(booleans())) return tc.draw(sampled(covered));
    return tc.draw(
      sampled([
        text,
        ' $text ',
        '$text  two spaces',
        '$text\nand a second line',
        '$text 🙂',
        '$text ${'and more ' * 20}',
        '$text https://a.example/',
        ...covered,
        '$text || not closed',
        '$text \ufffd!',
      ]),
    );
  }

  Future<void> start({required bool ownDevice}) async {
    // The engine would answer in real time, and nobody would tell the screens.
    tester.binding.defaultBinaryMessenger.setMockDecodedMessageHandler(
      keyFence,
      (_) async => 'idle',
    );
    pass(Duration.zero);
    late final FrbCore a, b;
    late final String dm;
    await tester.runAsync(() async {
      root = await Directory.systemTemp.createTemp('lalia-screens-');
      window = Windowed(this, '${root.path}/a', 'Alice');
      other = Headless(this, '${root.path}/b', ownDevice ? 'Alice' : 'Bob');
      void opened(Device d, FrbCore core) {
        d.core = _seen(d, core);
        _opened.add(d);
      }

      a = await joinAs(online, 0, window.dir, name: 'Alice', limit: loaded);
      opened(window, a);
      if (ownDevice) online.absent(2, 'Carol');
      b = ownDevice
          ? await joinAs(
              online,
              0,
              other.dir,
              name: 'Alice',
              limit: loadedThere,
            )
          : await joinAs(online, 1, other.dir, name: 'Bob', limit: loadedThere);
      opened(other, b);
      final act = ownDevice ? DeviceAct.yes : null;
      expect(await askFor(a, window.service), isNull);
      if (act != null) {
        final device = b.opened.deviceIdHex;
        expect(await askFor(a, window.service, act, device), isNull);
      }
      connect(a, b);
      final friend = ownDevice
          ? SignInService.memberHex(2)
          : b.opened.memberIdHex;
      dm = (await doCreateDm(
        sessionId: a.opened.sessionId,
        memberIdsHex: [friend],
      )).dmIdHex;
      await listed(a, dm);
      await listed(b, dm);
    });
    // The core lists the chats by their ID.
    _general = a.opened.defaultChatIdHex;
    chats = [
      for (final id in [_general, dm]..sort())
        id == _general ? generalChannel.id : id,
    ];
    await other.show();
    _shown.add(other);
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
    _shown.add(window);
    await quiet();
    for (final f in features) {
      await f.opened(this);
    }
    if (two && wanted.contains(_spoiltUnseen) && tc.draw(booleans())) {
      await _day(meanwhile: _spoilUnseen);
    }
  }

  /// Somebody writes in the chat of the window while nobody is there, and the
  /// app starts again with that line spoilt, mostly. The draws alone can miss
  /// it for a whole run.
  Future<void> _spoilUnseen() async {
    if (other.chat != window.chat) await other.open(window.chat);
    await quiet();
    for (final f in features) {
      await f.begin(this, other);
    }
    await restart(window);
  }

  /// Called on the clock of the wall, where its core lives.
  SeenCore _seen(Device d, FrbCore inner) {
    inner.service = () => d.service;
    if (d is Windowed && features.any((f) => f is ExtensionGestures)) {
      return DrawingCore(inner, news, Zone.current, () => screenNow);
    }
    return SeenCore(inner, news, Zone.current, () => screenNow);
  }

  /// What [end] has to close, also if [start] came to no end.
  final _opened = <Device>[], _shown = <Device>[];

  String? _awaited() => _working() ?? _travelling() ?? _working();

  /// What a device still does by itself. It is asked before and after
  /// [_travelling]: a command that ends or an entry that arrives between two
  /// looks is seen by the last one.
  String? _working() {
    for (final d in [window, other]) {
      expect(
        d.core.missedWarnings,
        isEmpty,
        reason: '${d.name}: place warning',
      );
      final missing =
          (d.service.waiting ? null : d.core.waits) ??
          (d.savesDrafts ? 'drafts' : null) ??
          features.map((f) => f.awaits(d)).nonNulls.firstOrNull;
      if (missing != null) return '${d.name}: $missing';
    }
    return null;
  }

  /// The key Escape, until it closes what is open.
  Future<void> escape(Windowed d) async {
    for (final f in features) {
      if (f.escapes(d)) await chord(d.tester, LogicalKeyboardKey.escape);
    }
    await chord(d.tester, LogicalKeyboardKey.escape);
  }

  Device across(Device d) => d == window ? other : window;

  /// Two people, not two devices of one.
  bool get two => window.held.person != other.held.person;

  String? _travelling() {
    for (final d in [window, other]) {
      final missing = linked
          ? d.core.unsent ??
                (two ? null : d.core.unsentSettings) ??
                d.sealed ??
                d.spoilt
          : d.core.linked
          ? 'the end of the link'
          : null;
      if (missing != null) return '${d.name}: $missing';
    }
    if (linked && rosterOf(window.core.inner) != rosterOf(other.core.inner)) {
      return 'the roster';
    }
    return null;
  }

  Future<void> until(String? Function() awaited) async {
    for (;;) {
      final next = news.next;
      // What waits for something that ended in real time goes on there.
      await tester.runAsync(() => Future(() {}));
      await tester.idle();
      final missing = awaited();
      if (missing == null) return;
      final came = await tester.runAsync(
        () => next
            .then((_) => true)
            .timeout(const Duration(seconds: 60), onTimeout: () => false),
      );
      if (came != true) {
        final links = [
          for (final d in [window, other]) d.core.linked,
        ];
        fail(
          'Still awaited: ${awaited() ?? missing}. Linked: $links, $linked is wanted, two people: $two',
        );
      }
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
    if (window.held.channels.contains(newChannel)) {
      final made = window.core.chats.toSet().difference({
        ...chats,
        ...window.held.channels,
      });
      // The comparison shows a channel that is missing.
      if (made.length == 1) window.held.learn(made.single);
    }
    if (window.runs) await window.expand();
    if (linked) Held.share(window.held, other.held);
    for (final d in [window, other]) {
      d.held.resume();
      pass(const Duration(seconds: 1));
      if (d.showsChat) {
        // A dialog that waits for a lost answer still covers the chat. A new
        // name in the header does not: the chat is there to read below it.
        d.held.look(now, active: d.active && d.dialog() == null);
      }
    }
    if (linked) Held.share(window.held, other.held);
    // What is done next is later than what was looked at.
    pass(const Duration(seconds: 1));
  }

  /// The line of the screen of [d] that stands where [line] must stand.
  Row rowOf(Device d, Deed line) => d.store.state.rowsOf(
    line.chat,
  )[d.held.lines(line.chat).indexWhere((l) => l.first == line)];

  Deed did(Device d, Object what, {String? chat, Deed? on}) {
    final deed = Deed(d.held.person, chat ?? d.chat, now, what, on: on);
    if (!linked && !two && what is Edited && on!.shared) {
      erases.edited(d, on);
    }
    d.held.add(deed);
    return deed;
  }

  /// The order of [from] must hang on nothing but the draws before.
  T pick<T>(List<T> from) {
    expect(from, isNotEmpty, reason: '$_doing has nothing to choose from');
    final names = from.map(
      (one) => switch (one) {
        Deed(:final by, :final at) => '$by at $at',
        (final String step, Function _) => step,
        _ => '$one',
      },
    );
    _trace.add('  one of: ${names.join(' | ')}');
    return from[tc.draw(integers(min: 0, max: from.length - 1))];
  }

  /// [go] is a gesture that saves [what] was done, or it meets a fault. An
  /// open dialog stays until it has its answer, and so does an edit in the
  /// message box.
  Future<void> save(
    Device d,
    Future<void> Function() go,
    void Function() what, {
    bool faults = true,
    bool edits = false,

    /// The fault that this deed is about, if it is not to be drawn.
    Fault? met,

    /// Pressing once more, if not by Enter.
    Future<void> Function()? repeat,

    /// Pressing once more, where that is a second deed.
    Future<void> Function()? anew,
    String refusal = 'Not saved yet',

    /// Null if nothing is said, because the screen shows that it was done.
    String? loss = 'No answer.',

    /// The old state is wanted again after a refusal.
    Future<void> Function()? back,

    /// What the person is told once the answer is lost, and still is later.
    void Function()? lost,

    /// The news that it was done ends it, without pressing once more.
    bool settles = false,

    /// What is different if the person closes the app before the answer.
    void Function()? closed,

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
    final Fault fault =
        met ??
        (!faults || !savesFail
            ? Fault.none
            : tc.draw(
                sampled(
                  better.isNotEmpty && tc.draw(integers(min: 0, max: 3)) != 0
                      ? better
                      : Fault.values,
                ),
              ));
    final dialog = d.held.busy, box = d.held.box;
    final stays = dialog || edits;
    void still(String reason) {
      expect(d.asks, dialog, reason: 'a dialog stays $reason');
      if (edits) expect(d.box(), box, reason: 'an edit stays $reason');
    }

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
      refuse(d);
      await go();
      await quiet();
      expect(d.says(refusal), isTrue, reason: 'the refusal is shown');
      still('after a refusal');
      expect(d.box(), box);
      accept(d);
      pass(const Duration(seconds: 1));
      if (back != null && tc.draw(booleans())) {
        note('  and it stays as it was');
        await back();
        return quiet();
      }
      note('  and done again');
      await repeat();
      what();
      return quiet();
    }
    d.core.hold();
    await go();
    what();
    await quiet();
    still('until it has its answer');
    pass(const Duration(seconds: 1));
    final String then;
    if (fault == Fault.held) {
      then = tc.draw(
        sampled(['nothing', 'close', if (stays) 'again', ...meanwhile.keys]),
      );
      note('  and before the answer: $then');
    } else {
      final told = d.core.lose();
      // Real time goes on only in here, so no news comes before the look.
      told == null
          ? await until(_working)
          : await tester.runAsync(
              () => told.timeout(const Duration(seconds: 60)),
            );
      await tester.pumpAndSettle();
      if (loss != null) {
        expect(d.says(loss), isTrue, reason: 'the loss is shown');
      }
      if (told != null) await until(_working);
      still('after a lost answer');
      lost?.call();
      then = way
          ? 'other text'
          : tc.draw(
              sampled([
                'close',
                'again',
                stays ? 'news, then again' : 'nothing',
                if (other != null) 'other text',
              ]),
            );
      note('  and the answer is lost, then: $then');
    }
    switch (then) {
      case 'close':
        closed?.call();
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
    if (then == 'news, then again' && !settles) {
      await repeat();
      await quiet();
    }
  }

  /// The lines of the open chat that can be damaged on [d].
  List<Deed> _spoilable(Device d) => [
    // While the answer is held back the last one is not on the screen.
    if (!d.core.holds)
      for (final l in d.held.lines(d.chat))
        // The other device has to have a whole copy to give back.
        if (l.words.isNotEmpty &&
            l.first.shared &&
            !across(d).held.damaged.contains(l.first) &&
            d.held.canDamage(l.first))
          l.first,
  ];

  /// The last line of the chat in the window, if it can be damaged before
  /// anybody has looked at it.
  Deed? _unseenEnd(Device d) {
    final last = d.held.lines(d.chat).lastOrNull?.first;
    return d == window &&
            _spoilable(d).lastOrNull == last &&
            d.held.unread(d.chat).contains(last)
        ? last
        : null;
  }

  /// The app is closed and started again as a person does it. The next start
  /// may come early: it says so and opens once the profile is free. If it
  /// [dies], nobody asks the app to save anything.
  Future<void> restart(Device d, {bool dies = false}) async {
    final elsewhere = d == window && d.held.elsewhere;
    final spoilable = _spoilable(d), end = _unseenEnd(d);
    final wantsEnd = !dies && end != null && wanted.contains(_spoiltUnseen);
    final next = dies
        ? _Next.died
        : (elsewhere && wanted.contains(_diesElsewhere) || wantsEnd) &&
              tc.draw(integers(min: 0, max: 3)) != 0
        ? wantsEnd
              ? _Next.damaged
              : _Next.died
        : tc.draw(sampled(_Next.values));
    if (elsewhere && next == _Next.died) _done.add(_diesElsewhere);
    final line = next != _Next.damaged || spoilable.isEmpty
        ? null
        : wantsEnd
        ? end
        : pick(spoilable);
    if (line != null && line == end) _done.add(_spoiltUnseen);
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
      // Nobody asks the app to save anything any more. The open chat and the
      // drafts were saved when they changed: this only looks whether those
      // writes have ended.
      var saved = !d.store.channelPreferencesBusy;
      if (!saved) {
        unawaited(
          d.store.flushChannelPreferences().whenComplete(() {
            saved = true;
            news.tell();
          }),
        );
      }
      await until(
        () => !saved
            ? '${d.name} to save its open chat'
            : d.savesDrafts
            ? '${d.name} to save its drafts'
            : null,
      );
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
      await until(
        () => closed
            ? null
            : '${d.name} to close, which waits for ${[if (d.savesDrafts) 'the store to save drafts', if (d.store.channelPreferencesBusy) 'the open chat to be saved', ...d.core.ending]}',
      );
    }
    // Closing the session also answers opens still waiting for a film.
    if (d.core.opening.isNotEmpty) {
      await until(() => d.core.opening.isEmpty ? null : 'the old film opens');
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
        "UPDATE sync_records SET raw=X'ff',proof=NULL,body=NULL "
        'WHERE record_no=(SELECT record FROM entries JOIN names ON short=device '
        "WHERE hex(id)||hex(event)=upper('$id'))",
      );
      d.held.damaged.add(line);
      d.spoiltIds[id!] = line;
    }
    if (next.index <= _Next.damaged.index) open();
    await tester.runAsync(() async {
      final again = await opening;
      d.core = _seen(
        d,
        again is FrbCore ? again : fail('${d.name} does not start: $again'),
      );
    });
    await d.show();
    await quiet();
  }

  Future<void> _open(Device d) async {
    final chat = pick([...d.chats]..remove(d.chat));
    final beside = tc.draw(booleans());
    note('${d.name}: open $chat${beside ? ' beside it' : ''}');
    await d.open(chat, beside: beside);
    await quiet();
  }

  Future<void> _resize() async {
    window.held.narrow = !window.held.narrow;
    note('the window becomes ${window.held.narrow ? 'narrow' : 'wide'}');
    tester.view.physicalSize = window.size;
    await quiet();
  }

  Future<void> _day({Future<void> Function()? meanwhile}) async {
    note('a day passes, with nobody at the window');
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    window.active = false;
    for (final f in features) {
      f.away(window);
    }
    await quiet();
    pass(const Duration(days: 1));
    await meanwhile?.call();
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    window.active = true;
    await quiet();
  }

  final erases = Erases();

  Future<void> link() async {
    note('the link comes back');
    erases.beforeLink();
    connect(window.core.inner, other.core.inner);
    linked = true;
    for (final d in [window, other]) {
      d.held.damaged.clear();
    }
    await quiet();
  }

  /// The next comparison proves that a deed ended this way.
  void ended(Device d, String name) => _done.add('$name ${d.name}');

  /// What did not happen yet among [all], in half of the draws.
  List<T> _better<T>(Device d, List<T> all, String Function(T) name) {
    final better = [
      for (final one in all)
        if (wanted.contains('${name(one)} ${d.name}')) one,
    ];
    return better.isNotEmpty && tc.draw(booleans()) ? better : all;
  }

  T pickWanted<T>(Device d, List<T> all, String Function(T) name) =>
      pick(_better(d, all, name));

  bool wants(Device d, String name) => wanted.contains('$name ${d.name}');
  bool _wantsFault(String gesture) =>
      Fault.values.any((f) => wanted.contains('$gesture ${f.name}'));

  /// Whether one of [rows] is still wanted here, also for one of its faults.
  bool lacks(Device d, Set<String> rows) =>
      rows.any((name) => wants(d, name) || _wantsFault(name));

  /// Mostly does the gesture [name] now if one of [rows] is wanted on [d]:
  /// they need it, and it would seldom happen by itself just here.
  Future<void> stage(Device d, Set<String> rows, String name) async {
    if (!lacks(d, rows) || tc.draw(integers(min: 0, max: 3)) == 0) return;
    for (final g in _gestures(features)) {
      if (g.name != name || !_can(g, d)) continue;
      final before = (_doing, _gesture);
      _doing = '$name ${d.name}';
      _gesture = name;
      await g.run(this, d);
      _done.add(_doing);
      _doing = before.$1;
      _gesture = before.$2;
      return;
    }
  }

  bool _can(Gesture<Object?> g, Device d) =>
      g.isDrawn &&
      (d is Windowed || !g.needsWindow) &&
      g.inDialog == d.held.busy &&
      (g.menu == AtMenu.also ||
          (g.menu == AtMenu.only) == (d.held.menu != null)) &&
      !(g.samePerson && two) &&
      !(g.apart && linked) &&
      g.when(this, d);

  /// Whether the present gesture goes on until it saves something. Mostly it
  /// does while one of its faults is wanted.
  bool goesOn() =>
      _wantsFault(_gesture) && tc.draw(integers(min: 0, max: 3)) != 0 ||
      tc.draw(booleans());

  bool _wantsWithin(Device d) => _gestures(
    features,
  ).any((g) => !g.isDrawn && wanted.contains('${g.name} ${d.name}'));

  /// What can be done on [d] now, and what of that is wanted, or leads to what
  /// is wanted on [whose].
  ({List<_Step> possible, List<_Step> better}) _choices(
    Device d,
    Device whose,
  ) {
    final dialog = d.held.busy, menu = d.held.menu != null;
    final possible = <_Step>[
      if (!dialog && !menu) ('open', () => _open(d)),
      ('restart', () => restart(d)),
      ('', _day),
      if (d == window) ('resize', _resize),
      if (!linked) (_linked, link),
      for (final g in _gestures(features))
        if (_can(g, d)) (g.name, () => g.run(this, d)),
    ];
    bool helps(String name) =>
        wants(d, name) ||
        _wantsFault(name) ||
        d == other &&
            window.held.menu != null &&
            wanted.contains('$atMenu$name ${window.name}');
    final toDeath = d == window && wanted.contains(_diesElsewhere)
        ? (d.held.elsewhere ? 'restart' : 'open')
        : null;
    final toSpoil = wanted.contains(_spoiltUnseen) && _unseenEnd(d) != null;
    final can = {for (final p in possible) p.$1};
    // While a menu is open on the window, the other device gets ready for what
    // must reach it there.
    bool toMenu(String name) =>
        d == other &&
        whose == window &&
        window.held.menu != null &&
        wanted.contains('$atMenu$name ${window.name}') &&
        !can.contains(name);
    final later = {
      if (whose == window && wanted.any((cell) => cell.startsWith(atMenu)))
        atMenu,
      for (final g in _gestures(features))
        if (toMenu(g.name) ||
            (wants(whose, g.name) ||
                    _wantsFault(g.name) &&
                        (whose == window || !g.needsWindow)) &&
                !(whose == d && can.contains(g.name)))
          g.name,
      for (final f in features) ...f.ends.where((end) => wants(whose, end)),
    };
    // If the way to one cannot be taken either, what leads to that.
    final apart =
        linked &&
        _gestures(features).any((g) => g.apart && later.contains(g.name));
    final ways = {
      if (later.isNotEmpty) _linked,
      if (apart || toSpoil) 'restart',
      // The notes can stand open over all that is done in the chat.
      if (d.held.noting != null &&
          _gestures(features).any((g) => !g.inDialog && later.contains(g.name)))
        closeNotes,
      ?toDeath,
    };
    for (var next = later; next.isNotEmpty;) {
      final before = {
        for (final g in _gestures(features))
          if (g.leadsTo.any(next.contains) && ways.add(g.name)) g.name,
      };
      next = before.difference(can);
    }
    final better = [
      for (final p in possible)
        if (helps(p.$1) || ways.contains(p.$1)) p,
    ];
    return (possible: possible, better: better);
  }

  /// One drawn deed. Most of the draws go to what is wanted: on this device, on
  /// the other one, or to what one of them must do for the other.
  Future<void> step() async {
    pass(Duration(minutes: 1, seconds: tc.draw(integers(min: 0, max: 1))));
    var d = tc.draw(booleans()) ? window : other;
    var from = _choices(d, d).possible;
    if (tc.draw(integers(min: 0, max: 3)) != 0) {
      final there = across(d);
      for (final (who, whose) in [
        (d, d),
        (there, there),
        (d, there),
        (there, d),
      ]) {
        final better = _choices(who, whose).better;
        if (better.isEmpty) continue;
        d = who;
        from = better;
        break;
      }
    }
    final (name, go) = pick(from);
    await _act(d, name, go);
  }

  /// Not drawn, for what only comes after it.
  Future<void> act(Gesture<Object?> g, Device d) async {
    expect(g.when(this, d), isTrue, reason: '${g.name} cannot be done now');
    await _act(d, g.name, () => g.run(this, d));
    compare();
  }

  Future<void> _act(Device d, String name, Future<void> Function() go) async {
    _doing = '$name ${d.name}';
    _gesture = name;
    if (name.isNotEmpty) _done.add(_doing);
    final before = _reached;
    await go();
    if (d == other && window.held.menu != null && _reached != before) {
      _done.add('$atMenu$name ${window.name}');
    }
    for (final f in features) {
      await f.rest(this);
    }
  }

  /// Changes with all that arrives in the window.
  String get _reached =>
      [window.held.count, for (final f in features) f.heard(window)].join('; ');

  void compare() {
    expect(tester.takeException(), isNull);
    expect(_covered, isEmpty, reason: 'reactions stand clear in every frame');
    for (final d in [window, other]) {
      expect(d.shown(), d.expected(), reason: d.name);
    }
    // What is still wanted steers the draws of the next histories.
    _trace.add('  proved: ${([..._done]..sort()).join(' | ')}');
    _done.forEach(seen.count);
    _done.clear();
  }

  /// That no pane was left as it was, with what only a real core sends.
  Future<void> checkPanes() async {
    if (window.runs) await checkPanesCurrent(tester, window.store, _doing);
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
      () => Future.wait([for (final d in _opened) d.core.close()]),
    );
    for (final d in _shown) {
      d.store.dispose();
    }
    await tester.runAsync(() => root.delete(recursive: true));
    await settleKeyboard(tester);
  }
}

/// Each reset waits for the one before. Send the next key while this
/// test's clock still runs: even a completed reset needs that clock
/// when the next test awaits it.
Future<void> settleKeyboard(WidgetTester tester) async {
  answerKeyFence();
  try {
    String? key;
    unawaited(
      tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        keyFence.name,
        keyFence.codec.encodeMessage('key'),
        (reply) => key = keyFence.codec.decodeMessage(reply),
      ),
    );
    await tester.pump();
    // A focus change in runAsync can leave a completed frame or reset
    // whose await runs on the real clock. Drain those microtasks and
    // then the reply on the test clock. A stuck reset must still fail.
    if (key == null) {
      await tester.runAsync(() => Future(() {}));
      await tester.pump();
    }
    expect(key, 'ok', reason: 'the keyboard is free');
  } finally {
    keyFence.setMessageHandler(null);
  }
}

/// What can stand in front of the chats: how it opens, and for a form how a
/// name is typed into it and which one it has. This core has no files,
/// calendar or couriers yet; their pages come here with them.
typedef _Front = ({
  UiEvent open,
  bool Function(UiState s) offered,
  UiEvent Function(String name)? type,
  String? Function(UiState s)? typed,
  UiEvent leave,
});
_Front _page(UiEvent open) => (
  open: open,
  offered: (_) => true,
  type: null,
  typed: null,
  leave: const Escape(),
);
final _fronts = <String, _Front>{
  'settings': _page(const OpenSettings()),
  'overview': _page(const OpenOverview()),
  'members': _page(const OpenMembers()),
  'search': _page(const OpenPicker()),
  'drafts': _page(const ReviewDrafts()),
  'account': _page(const OpenAccount()),
  'pairing': _page(const OpenNetworkSetup()),
  'link': _page(const LinkFailed('https://a.example/')),
  'status': _page(const ShowStatus('Some words')),
  'files': _page(ShowFiles(generalChannel.id)),
  'notes': (
    open: ShowNotes(generalChannel.id),
    // They stand only in front of their own chat.
    offered: (s) => s.activeChat == generalChannel.id,
    type: null,
    typed: null,
    leave: const Escape(),
  ),
  'new channel': (
    open: const OpenNewChannel(),
    offered: (s) => s.canCreateChannel,
    type: ChannelNameChanged.new,
    typed: (s) => s.creation.name,
    leave: const Escape(),
  ),
  'poll': (
    open: OpenPoll(generalChannel.id),
    offered: (s) => s.canAsk(generalChannel.id),
    type: QuestionChanged.new,
    typed: (s) => switch (s.dialog) {
      PollDialog(:final question) => question,
      _ => null,
    },
    leave: const DiscardPoll(),
  ),
};
const _calledOver = 'called over';

/// A click on a notification shows its chat, whatever is in front. A form that
/// is opened again still has its words.
Gesture<String> _called({required bool overQuestion}) => Gesture<String>(
  overQuestion ? 'called over the question' : 'called',
  inDialog: overQuestion,
  window: (d, chat) => d.called(chat),
  headless: (d, chat) => d.called(chat),
  deed: (w, d, press) async {
    final chat = w.pick(w.chats);
    if (overQuestion) {
      w.note('${d.name}: called to $chat, over the question');
      await press(chat);
      d.held
        ..deleting = null
        ..ask = null
        ..open(chat);
      // The field in the header is a part of its chat.
      if (d.held.title?.chat != chat) d.held.title = null;
      for (final f in w.features) {
        f.called(d);
      }
      return w.quiet();
    }
    final offered = [
      for (final f in _fronts.entries)
        if (f.value.offered(d.store.state)) f.key,
    ];
    final wanted = [
      for (final name in offered)
        if (w.wanted.contains('$_calledOver $name')) name,
    ];
    final name = w.pick(wanted.isEmpty ? offered : wanted);
    final front = _fronts[name]!;
    final words = 'name ${w.newName()}';
    w.note('${d.name}: called to $chat, over $name');
    d.store.dispatch(front.open);
    expect(d.store.state.dialog, isNotNull, reason: '$name opens');
    if (front.type case final type?) d.store.dispatch(type(words));
    await w.tester.pumpAndSettle();
    if (w.tc.draw(booleans())) await d.cover();
    await press(chat);
    d.held.open(chat);
    expect(d.store.state.dialog, isNull, reason: '$name is out of the way');
    if (front.typed case final typed?) {
      // The button of the form is in its chat.
      if (!front.offered(d.store.state)) await d.open(generalChannel.id);
      d.store.dispatch(front.open);
      await w.tester.pumpAndSettle();
      expect(typed(d.store.state), words, reason: 'the words in $name');
      d.store.dispatch(front.leave);
      // The next one who makes a channel finds them in the box.
      if (name == 'new channel') d.held.newName = words;
    }
    w.done('$_calledOver $name');
    await w.quiet();
  },
);

/// The answer to a delete comes after its question is gone.
final _calledUnanswered = Gesture<void>(
  'called before a refusal',
  inDialog: true,
  when: (w, d) => switch (d.held.deleting) {
    final line? => d.held.text(line) == d.held.deletingSeen,
    null => false,
  },
  window: (d, _) => d.send(),
  headless: (d, _) => d.send(),
  deed: (w, d, press) async {
    final chat = w.pick(w.chats);
    w.note('${d.name}: confirm it, called to $chat, and then it is refused');
    if (d.held.edit?.line == d.held.deleting) d.held.endEdit(d.chat);
    refuse(d);
    d.core.hold();
    await press(null);
    await w.quiet();
    // Only the delete is refused, not the reading that the click leads to.
    accept(d);
    await d.called(chat);
    d.held
      ..deleting = null
      ..open(chat);
    d.core.release();
    await w.quiet();
    expect(d.says('Not saved yet'), isTrue, reason: 'the refusal is shown');
  },
);
