// Offering a file of this device in a chat, as a paired peer's core
// takes it (`doc/files.md`): `{"op":"file","action":{"op":"offer",
// "chat":…,"id":…,"path":…}}`, the `file_pending` the snapshots show
// while the file is read, and `cancel_pending` by the offer's `seq`.
//
// The simulator has only its `file_offer` fixture and refuses a path,
// so the core here is a script speaking the contract
// (`support/scripted_peer.dart`): none of this has met a real peer.

import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/file_card.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart';
import 'package:lalia/ui/path.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/scripted_peer.dart';
import 'support/sim.dart';

const mb = 1024 * 1024;

/// The UI machine against the scripted peer, with answers that arrive
/// when the test says.
class Pair {
  Pair() {
    fire(const Inject(Command.snapshot()));
    deliverAll();
    fire(const SelectChat('#dev'));
    deliverAll();
  }

  final ScriptedPeer peer = ScriptedPeer();
  UiState s = UiState(clientId: 'c');
  List<Effect> effects = const [];
  final List<Snapshot> inFlight = [];

  /// Every command of the most recent [fire] that is a file's.
  List<SendCommand> get sent => [
    for (final e in effects)
      if (e is SendCommand && e.command.op == 'file') e,
  ];

  void fire(UiEvent event) {
    final result = step(s, event);
    s = result.state;
    effects = result.effects;
    for (final e in effects) {
      if (e is SendCommand) inFlight.add(peer.receive(e.command, e.seq));
    }
  }

  /// The peer says [snapshot] of its own accord, after what is on its
  /// way already.
  void script(Snapshot snapshot) => inFlight.add(snapshot);

  void deliverAll() {
    while (inFlight.isNotEmpty) {
      final next = inFlight.removeAt(0);
      final result = step(s, CoreSnapshot(next));
      s = result.state;
      for (final e in result.effects) {
        if (e is SendCommand) inFlight.add(peer.receive(e.command, e.seq));
      }
    }
  }

  void run(UiEvent event) {
    fire(event);
    deliverAll();
  }

  /// Asks for [path] to be offered in `#dev`, up to the go-ahead.
  void ask(String path) {
    run(const AttachFile('#dev'));
    run(OfferPath(path));
    fire(const ConfirmOffer());
  }

  FileWorkView? get work => switch (s.fileWork('#dev')) {
    final pending? => fileWork(pending, stoppable: s.fileStoppable(pending)),
    null => null,
  };
}

/// What a command says on the wire, as the core reads it.
Object? onTheWire(SendCommand send) =>
    switch (jsonDecode(send.command.encode(send.seq))) {
      {'action': final Object? action} => action,
      final other => fail('no action in $other'),
    };

/// The app on the scripted peer, in `#dev`.
Future<(Store, ScriptedCore)> pumpPair(
  WidgetTester tester, {
  Size size = const Size(1280, 800),
}) async {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = size;
  addTearDown(tester.view.reset);
  final core = ScriptedCore();
  final store = Store(core, clientId: 't');
  addTearDown(store.dispose);
  await tester.pumpWidget(LaliaApp(store: store));
  await tester.pump();
  store.dispatch(const SelectChat('#dev'));
  await tester.pumpAndSettle();
  return (store, core);
}

/// The words under what is named [id].
List<String?> wordsOf(WidgetTester tester, String id) => [
  for (final t in tester.widgetList<Text>(
    find.descendant(of: byId(id), matching: find.byType(Text)),
  ))
    t.data,
];

Finder pathField() => find.descendant(
  of: byId('file-offer-path'),
  matching: find.byType(TextField),
);

/// What takes a click and cannot take the keyboard, or is pressed and
/// cannot be reached by it, but for the barrier behind a dialog, a
/// click on which closes what holds the keyboard.
List<String> unreachable(WidgetTester tester) => [
  for (final id in [
    ...clickedWithoutFocus(tester),
    ...pressedWithoutFocus(tester),
  ])
    if (id != 'Close') id,
];

/// The `file` actions the scripted peer was sent.
List<Object?> actions(ScriptedCore core) => [
  for (final a in core.peer.asked) a.action,
];

void main() {
  test('a file is offered by its path, shown while it is read, and then '
      'has its card and post', () {
    final pair = Pair();
    expect(pair.s.canAttachIn('#dev'), isTrue);
    pair.run(const AttachFile('#dev'));
    expect(
      pair.s.dialog,
      isA<FileOfferDialog>()
          .having((d) => d.chat, 'chat', '#dev')
          .having((d) => d.path, 'path', ''),
    );
    pair.fire(const ConfirmOffer());
    expect(pair.effects, isEmpty, reason: 'no path, no command');
    pair.run(const OfferPath('/home/anna/case study.zip'));
    pair.fire(const ConfirmOffer());
    final offer = pair.sent.single;
    expect(onTheWire(offer), {
      'op': 'offer',
      'chat': '#dev',
      'id': 'c-1',
      'path': '/home/anna/case study.zip',
    });
    // The dialog waits for the answer, with the path as it was sent.
    Matcher waiting = isA<FileOfferDialog>()
        .having((d) => d.path, 'path', '/home/anna/case study.zip')
        .having((d) => d.sent, 'sent', offer.seq)
        .having((d) => d.refused, 'refused', isNull);
    expect(pair.s.dialog, waiting);
    // The go-ahead was one: a second sends nothing, and what was sent
    // is not changed under its answer.
    pair.fire(const ConfirmOffer());
    expect(pair.effects, isEmpty);
    pair.fire(const OfferPath('/elsewhere'));
    expect(pair.s.dialog, waiting);
    // Nor is another file taken while this one has no answer.
    expect(pair.s.attachBlocked('#dev'), isNotNull);
    pair.deliverAll();
    expect(pair.s.attachBlocked('#dev'), isNotNull);
    expect(pair.s.lastError, isNull);

    // No card yet: the chat says what is being read.
    expect(pair.s.filesOf('#dev'), isEmpty);
    expect(pair.work!.status, 'Reading case study.zip…');
    expect(pair.work!.progress, isNull);
    expect(pair.work!.stop, offer.seq);
    expect(pair.s.fileWork('#general'), isNull);
    pair
      ..script(pair.peer.read(8 * mb, 24 * mb))
      ..deliverAll();
    expect(pair.work!.status, 'Reading case study.zip… 8 of 24 MB');
    expect(pair.work!.progress, closeTo(1 / 3, 1e-9));
    // Read to the end is not yet offered.
    pair
      ..script(pair.peer.read(24 * mb, 24 * mb))
      ..script(pair.peer.finishing())
      ..deliverAll();
    expect(
      pair.work!.status,
      'Reading case study.zip… 24 of 24 MB · finishing',
    );
    expect(pair.work!.stop, isNull, reason: 'too late to stop');
    pair.fire(StopFileWork(offer.seq));
    expect(pair.effects, isEmpty);
    expect(pair.s.dialog, waiting);

    pair
      ..script(pair.peer.offered())
      ..deliverAll();
    expect(pair.s.dialog, isNull, reason: 'taken: nothing left to ask');
    expect(pair.work, isNull);
    expect(pair.s.offering, isEmpty);
    expect(pair.s.attachBlocked('#dev'), isNull);
    final card = pair.s.filesOf('#dev').single;
    expect(card.id, 'c-1');
    expect(card.filename, 'case study.zip');
    expect(card.outgoing, isTrue);
    expect(pair.s.filePost(card)?.text, 'case study.zip');
    expect(pair.s.lastError, isNull);
  });

  test('reading is stopped by its own seq, once, and what was not shared '
      'is said', () {
    final pair = Pair()..ask('/home/anna/case.zip');
    final offer = pair.sent.single;
    // Before the core has said that it is reading there is nothing to
    // name, and a seq that is not the work's stops nothing.
    pair.fire(StopFileWork(offer.seq));
    expect(pair.effects, isEmpty);
    pair.deliverAll();
    pair.fire(StopFileWork(offer.seq + 7));
    expect(pair.effects, isEmpty);
    pair.fire(StopFileWork(offer.seq));
    final stop = pair.sent.single;
    expect(onTheWire(stop), {'op': 'cancel_pending', 'seq': offer.seq});
    // Asked once: not again while that has no answer, nor after it.
    expect(pair.work!.stop, isNull);
    pair.fire(StopFileWork(offer.seq));
    expect(pair.effects, isEmpty);
    pair.deliverAll();
    expect(pair.s.stopping, isEmpty);
    expect(pair.s.lastError, isNull);
    expect(pair.work!.status, 'Reading case.zip… · stopping');
    pair.fire(StopFileWork(offer.seq));
    expect(pair.effects, isEmpty);
    expect(
      pair.s.attachBlocked('#dev'),
      isNotNull,
      reason: 'busy until it has ended',
    );

    pair
      ..script(pair.peer.refused('file_cancelled'))
      ..deliverAll();
    expect(pair.work, isNull);
    // Said where it was asked, over the path as it was typed.
    expect(
      pair.s.dialog,
      isA<FileOfferDialog>()
          .having((d) => d.path, 'path', '/home/anna/case.zip')
          .having((d) => d.sent, 'sent', isNull)
          .having(
            (d) => d.refused,
            'refused',
            'Stopped. The file was not shared.',
          ),
    );
    expect(pair.s.lastError, isNull);
    expect(pair.s.filesOf('#dev'), isEmpty);
    expect(pair.s.attachBlocked('#dev'), isNull);
    // The same file again is a new offer, under a new id.
    pair.fire(const ConfirmOffer());
    expect(onTheWire(pair.sent.single), {
      'op': 'offer',
      'chat': '#dev',
      'id': 'c-2',
      'path': '/home/anna/case.zip',
    });

    // Too late: the core says so, and the offer goes on to its end.
    final late = Pair()..ask('/x');
    late.deliverAll();
    final seq = late.s.core.filePending!.seq!;
    late.script(late.peer.offered());
    late.fire(StopFileWork(seq));
    expect(late.sent, hasLength(1));
    late.deliverAll();
    expect(
      late.s.lastError,
      'It was too late to stop that. It was not stopped.',
    );
    expect(late.s.filesOf('#dev').single.filename, 'x');
    expect(late.s.stopping, isEmpty);

    // A stop that is never answered does not outlast what it was for.
    final lost = Pair()..ask('/y');
    lost.deliverAll();
    final at = lost.s.core.filePending!.seq!;
    lost.fire(StopFileWork(at));
    lost.inFlight.clear();
    expect(lost.s.stopping.values, [at]);
    lost
      ..script(lost.peer.refused('file_cancelled'))
      ..deliverAll();
    expect(lost.s.stopping, isEmpty);
  });

  // `doc/files.md`, "Errors and notices": what an offer can be refused
  // with, each said in words that end in what to do.
  test('every refusal of an offer is said in words, with a way on, over '
      'the path as it was typed', () {
    const codes = [
      'file_busy', 'file_cancelled', 'invalid_path', 'invalid_filename', //
      'too_large', 'file_changed', 'invalid_offer', 'conflicting_offer',
      'wrong_peer', 'storage', 'reopen', 'invalid_command', 'gremlins',
    ];
    final words = <String>{};
    for (final code in codes) {
      for (final open in [true, false]) {
        final pair = Pair()..ask('/home/anna/case.zip');
        pair.deliverAll();
        if (!open) pair.fire(const Escape());
        pair
          ..script(pair.peer.refused(code))
          ..deliverAll();
        final said = fileErrorText(code, op: 'offer', limit: scriptedLimit);
        words.add(said);
        final why = '$code, dialog ${open ? 'open' : 'closed'}';
        if (open) {
          // The dialog stays, with the path, and says why.
          expect(
            pair.s.dialog,
            isA<FileOfferDialog>()
                .having((d) => d.path, 'path', '/home/anna/case.zip')
                .having((d) => d.sent, 'sent', isNull)
                .having((d) => d.refused, 'refused', said),
            reason: why,
          );
          expect(pair.s.lastError, isNull, reason: why);
        } else {
          expect(pair.s.dialog, isNull, reason: why);
          expect(pair.s.lastError, said, reason: why);
        }
        // The offer is over: nothing is shown of it, and another can
        // be made, which is a new one.
        expect(pair.work, isNull, reason: why);
        expect(pair.s.offering, isEmpty, reason: why);
        expect(pair.s.filesOf('#dev'), isEmpty, reason: why);
        if (open) {
          pair.fire(const ConfirmOffer());
        } else {
          pair.ask('/home/anna/case.zip');
        }
        expect(onTheWire(pair.sent.single), {
          'op': 'offer',
          'chat': '#dev',
          'id': 'c-2',
          'path': '/home/anna/case.zip',
        }, reason: why);
        // Typing another path takes the refusal of the last away.
        if (open) {
          final again = Pair()..ask('/a');
          again
            ..deliverAll()
            ..script(again.peer.refused(code))
            ..deliverAll()
            ..fire(const OfferPath('/b'));
          expect(
            again.s.dialog,
            isA<FileOfferDialog>().having((d) => d.refused, 'refused', isNull),
          );
        }
      }
    }
    // What the contract names is said in the person's words, never by
    // its code; only what it does not name is shown as it came.
    for (final code in codes.take(codes.length - 2)) {
      final said = fileErrorText(code, op: 'offer', limit: scriptedLimit);
      expect(said, isNot(contains('_')), reason: code);
      expect(said, isNot(startsWith('File problem')), reason: code);
    }
    expect(fileErrorText('gremlins', op: 'offer'), 'File problem: gremlins');
    expect(
      fileErrorText('too_large', op: 'offer', limit: scriptedLimit),
      'That file is too large to share: the most is 8 GB. Nothing was '
      'shared.',
    );
    expect(
      fileErrorText('invalid_path', op: 'offer'),
      isNot(fileErrorText('invalid_path', op: 'export')),
    );
    // Each of those an offer has of its own is said in its own words.
    expect(words.length, greaterThanOrEqualTo(10));
    expect({
      for (final code in const [
        'invalid_path', 'too_large', 'conflicting_offer', 'file_changed', //
        'invalid_filename', 'invalid_offer', 'file_busy',
      ])
        fileErrorText(code, op: 'offer', limit: scriptedLimit),
    }, hasLength(7));
  });

  test('a core without files offers no attaching, and a simulator says '
      'what a peer would do', () {
    final sim = Sim()..run(const SelectChat('#dev'));
    expect(sim.s.canAttachIn('#dev'), isTrue);
    sim.fire(const AttachFile('#dev'));
    expect(sim.effects, isEmpty);
    expect(
      sim.s.dialog,
      isA<FileDemoDialog>().having((d) => d.op, 'op', 'offer'),
    );
    sim.fire(const ConfirmOffer());
    expect(sim.effects, isEmpty);
    sim.fire(const Escape());

    // An older core that says nothing of files.
    final j = sim.s.core.toJson()
      ..['rev'] = sim.s.core.rev + 1
      ..remove('files');
    sim.fire(CoreSnapshot(Snapshot.fromJson(j)));
    expect(sim.s.canAttachIn('#dev'), isFalse);
    sim.fire(const AttachFile('#dev'));
    expect(sim.s.dialog, isNull);
    expect(sim.effects, isEmpty);
  });

  property('the path typed reaches the core exactly, in one command', (tc) {
    final typed = tc.draw(text(maxSize: 40));
    final path = '/${typed.endsWith('/') ? '${typed}x' : typed}';
    tc.assume(pathProblem(path) == null);
    final pair = Pair()..ask(path);
    final offer = pair.sent.single;
    expect(onTheWire(offer), {
      'op': 'offer',
      'chat': '#dev',
      'id': 'c-1',
      'path': path,
    });
    expect(pair.peer.asked.single.action['path'], path);
    expect(fileAddress(path).toFilePath(windows: false), path);
    expect(pair.effects, hasLength(1));
  });

  property('nothing is sent of a path that is not a full one', (tc) {
    final typed = tc.draw(text(maxSize: 40));
    final bad = typed.startsWith('/')
        ? tc.draw(booleans())
              ? '${tc.draw(sampled(const [' ', '~', '.', './', 'x']))}$typed'
              : '$typed/'
        : typed;
    final pair = Pair()..ask(bad);
    expect(pair.effects, isEmpty, reason: '"$bad"');
    expect(pair.peer.asked, isEmpty);
    expect(
      pair.s.dialog,
      isA<FileOfferDialog>().having((d) => d.path, 'path', bad),
    );
    expect(pathProblem(bad), isNotNull);
  });

  // Whatever is pressed, typed, read and answered, in whatever order
  // the answers come.
  property('one offer for each go-ahead and one stop for each asking, '
      'each for what it names; and a path is kept nowhere but in its '
      'dialog', (tc) {
    final pair = Pair();
    final ids = <Object?>{};
    // Each unlike anything else the state could hold.
    const paths = [
      '/private-a/x',
      '/private b/y z ',
      '',
      'private-c',
      '~/private-d',
      '/private-e/',
    ];
    final typed = <String>{};
    void kept(String when) {
      final state = jsonEncode(pair.s.toJson());
      final d = pair.s.dialog;
      for (final path in typed) {
        if (path.isEmpty) continue;
        final draft = d is FileOfferDialog && d.path == path;
        expect(
          state.contains(jsonEncode(path).replaceAll('"', '')),
          draft,
          reason: '$when: "$path" in $state',
        );
      }
    }

    final steps = tc.draw(integers(min: 1, max: 40));
    for (var i = 0; i < steps; i++) {
      final what = tc.draw(integers(min: 0, max: 11));
      final pending = pair.s.core.filePending;
      final there = pair.peer.pending;
      switch (what) {
        case 0:
          pair.fire(AttachFile(tc.draw(sampled(const ['#dev', '#general']))));
          expect(pair.sent, isEmpty);
        case 1:
          final path = tc.draw(sampled(paths));
          final d = pair.s.dialog;
          if (d is FileOfferDialog && d.sent == null) typed.add(path);
          pair.fire(OfferPath(path));
          expect(pair.sent, isEmpty);
        case 2:
          final d = pair.s.dialog;
          final go =
              d is FileOfferDialog &&
              d.sent == null &&
              pathProblem(d.path) == null &&
              pending == null &&
              pair.s.offering.isEmpty;
          pair.fire(const ConfirmOffer());
          if (go) {
            final action = onTheWire(pair.sent.single);
            expect(action, {
              'op': 'offer',
              'chat': d.chat,
              'id': isA<String>(),
              'path': d.path,
            });
            if (action is! Map) fail('$action');
            expect(ids.add(action['id']), isTrue, reason: 'a new id');
            expect(
              pair.s.dialog,
              isA<FileOfferDialog>()
                  .having((x) => x.path, 'path', d.path)
                  .having((x) => x.sent, 'sent', pair.sent.single.seq),
            );
          } else {
            expect(pair.sent, isEmpty);
          }
        case 3:
          final seq = tc.draw(booleans(p: 0.8))
              ? pending?.seq ?? 1
              : tc.draw(integers(min: 0, max: 60));
          final go =
              pending != null &&
              pending.seq == seq &&
              pending.phase != 'finishing' &&
              !pending.cancelling &&
              !pair.s.stopping.containsValue(seq);
          pair.fire(StopFileWork(seq));
          if (go) {
            expect(onTheWire(pair.sent.single), {
              'op': 'cancel_pending',
              'seq': seq,
            });
          } else {
            expect(pair.sent, isEmpty);
          }
        case 4:
          pair.fire(const Escape());
          expect(pair.sent, isEmpty);
          expect(pair.s.dialog, isNot(isA<FileOfferDialog>()));
        case 5:
          if (there != null) pair.script(pair.peer.read(i * mb, 40 * mb));
        case 6:
          if (there != null) pair.script(pair.peer.finishing());
        case 7:
          if (there != null) pair.script(pair.peer.offered());
        case 8:
          if (there != null) {
            pair.script(
              pair.peer.refused(
                tc.draw(sampled(const ['file_cancelled', 'too_large'])),
              ),
            );
          }
        case 9:
          // Going to another chat takes the dialog and its path away.
          final to = tc.draw(sampled(const ['#dev', '#general']));
          final before = pair.s.dialog;
          pair.fire(SelectChat(to));
          expect(pair.sent, isEmpty);
          if (pair.s.activeChat !=
              (before is FileOfferDialog ? before.chat : null)) {
            expect(pair.s.dialog, isNot(isA<FileOfferDialog>()));
          }
        case 10:
          if (tc.draw(booleans(p: 0.2))) {
            // The core is gone: nothing waits, and nothing is kept.
            pair.fire(const CoreStopped('gone'));
            expect(pair.s.offering, isEmpty);
            expect(pair.s.stopping, isEmpty);
            expect(pair.s.dialog, isNot(isA<FileOfferDialog>()));
            kept('stopped');
            for (final path in typed) {
              if (path.isNotEmpty) {
                expect(jsonEncode(pair.s.toJson()), isNot(contains(path)));
              }
            }
            return;
          }
        default:
          pair.deliverAll();
          // Heard out, the window knows what the peer does.
          expect(pair.s.offering.toList(), [?pair.peer.pending?['seq']]);
          expect(pair.s.stopping, isEmpty);
          expect(pair.s.core.filePending?.seq, pair.peer.pending?['seq']);
      }
      kept('step $i ($what)');
    }
    // The window never asked for a file while the core was busy with
    // one, and every stop named a command that was an offer of its own.
    final offers = <int>{};
    for (final (:seq, :action) in pair.peer.asked) {
      if (action['op'] == 'offer') offers.add(seq);
      if (action['op'] == 'cancel_pending') {
        expect(offers, contains(action['seq']));
      }
    }
    expect(offers.length, ids.length);
  });

  // The person chose the files and confirmed. Only they, a file that is
  // refused or a stopped core end that.
  property('a click on a notification stops no file', (tc) {
    final pair = Pair();
    final files = [
      for (var i = tc.draw(integers(min: 1, max: 4)); i > 0; i--) '/file $i',
    ];
    pair.run(AttachFile('#dev', paths: files));
    final review = pair.s.dialog;
    if (review is! FileOfferDialog) fail('$review');
    void called() {
      pair.fire(
        OpenMessage(tc.draw(sampled(const ['#dev', '#general'])), null),
      );
      expect(pair.s.dialog, isNull);
    }

    // The form is opened in its chat.
    void attach([List<String>? paths]) => pair
      ..run(const SelectChat('#dev'))
      ..run(AttachFile('#dev', paths: paths));

    // Before the go-ahead they wait, and more can join them.
    if (tc.draw(booleans())) {
      called();
      final more = tc.draw(booleans());
      attach([if (more) '/more' else files.first]);
      if (more) files.add('/more');
    }
    expect(
      pair.s.dialog,
      isA<FileOfferDialog>().having((d) => d.selection, 'files', files),
    );
    pair.fire(ConfirmOffer(pair.s.dialog! as FileOfferDialog));
    final refused = tc.draw(integers(min: 0, max: files.length));
    var hidden = false;
    // New files do not join a row that goes on. It says so until it ends.
    Matcher said = isNull;
    for (var i = 0; i < files.length; i++) {
      for (var n = tc.draw(integers(min: 0, max: 2)); n > 0; n--) {
        if (hidden && tc.draw(booleans())) {
          final late = tc.draw(booleans());
          attach(late ? const ['/late'] : null);
          if (late) said = contains('were not added');
          hidden = false;
        } else {
          called();
          hidden = true;
        }
      }
      pair.deliverAll();
      final row = pair.s.dialog ?? pair.s.aside.values.single;
      expect((row as FileOfferDialog).refused, said, reason: 'file $i');
      pair
        ..script(
          i == refused ? pair.peer.refused('too_large') : pair.peer.offered(),
        )
        ..deliverAll();
      if (i == refused) break;
    }
    final asked = [
      for (final (action: a, seq: _) in pair.peer.asked)
        if (a['op'] == 'offer') a['path'],
    ];
    expect(asked, files.take(refused + 1));
    if (refused < files.length) {
      expect(pair.s.lastError, hidden ? isNotNull : isNull);
      if (hidden) attach();
      expect(
        pair.s.dialog,
        isA<FileOfferDialog>()
            .having((d) => d.selection, 'left', files.skip(refused))
            .having((d) => d.refused, 'refused', isNotNull),
      );
    } else {
      expect(pair.s.dialog, isNull);
      expect(pair.s.aside, isEmpty);
      expect(pair.s.lastError, said, reason: 'the row is done');
    }
  });

  testWidgets('a file is attached from the composer by typing its path, '
      'and the keyboard is never lost', (tester) async {
    final handle = tester.ensureSemantics();
    final (store, core) = await pumpPair(tester);
    expect(typingGoesTo(tester, '#dev'), isTrue);
    expect(
      tester.getSemantics(byId('attach:#dev')),
      isSemantics(
        identifier: 'attach:#dev',
        label: 'Attach a file to #dev',
        isButton: true,
        hasTapAction: true,
        hasFocusAction: true,
      ),
    );
    await clickButton(tester, 'attach:#dev');
    await tester.pumpAndSettle();
    expect(store.state.dialog, isA<FileOfferDialog>());
    expect(find.text('Share a file in #dev'), findsOneWidget);
    // What offering does, in the contract's terms.
    final about = find.textContaining('Type the full path of one file');
    expect(tester.widget<Text>(about).data, contains('of up to 8 GB'));
    // An offer tells the chat more than the name, and withdrawing it
    // takes back no copy.
    expect(
      tester.widget<Text>(about).data,
      'Type the full path of one file on this device, of up to 8 GB. '
      'Its name, its size and a fingerprint of its contents are shared '
      'in #dev now. The file itself goes only to the other device of this '
      'pairing, when it downloads it. If you withdraw it later, copies '
      'already saved stay saved. Lalia reads the file into its own '
      'storage: what you change in it afterwards is not shared.',
    );
    // The dialog has the keyboard, in its field.
    expect(
      tester
          .widget<EditableText>(
            find.descendant(
              of: pathField(),
              matching: find.byType(EditableText),
            ),
          )
          .focusNode
          .hasPrimaryFocus,
      isTrue,
    );
    expect(typingGoesTo(tester, '#dev'), isFalse);

    // Until the path is a full one the button is off, and says why.
    for (final (typed, why) in const [
      ('', 'Type the full path'),
      ('case.zip', 'A full path starts with /'),
      ('~/case.zip', '~ is not replaced'),
    ]) {
      await tester.enterText(pathField(), typed);
      await tester.pump();
      expect(wordsOf(tester, 'file-offer-problem').single, contains(why));
      expect(
        tester
            .widget<TextButton>(
              find.descendant(
                of: byId('file-offer-save'),
                matching: find.byType(TextButton),
              ),
            )
            .onPressed,
        isNull,
      );
      await tester.testTextInput.receiveAction(TextInputAction.done);
      await tester.pump();
      expect(actions(core), isEmpty);
      expect(unreachable(tester), isEmpty);
    }
    const path = '/home/anna/case study.zip ';
    await tester.enterText(pathField(), path);
    await tester.pump();
    expect(wordsOf(tester, 'file-offer-shown'), [
      'Shares “case study.zip ”, read from “$path”',
    ]);
    await clickButton(tester, 'file-offer-save');
    await tester.pumpAndSettle();
    expect(actions(core), [
      {'op': 'offer', 'chat': '#dev', 'id': 't-1', 'path': path},
    ]);
    // The dialog waits for the answer and says how far the reading is;
    // the path is as it was sent, and typing does not change it.
    expect(store.state.dialog, isA<FileOfferDialog>());
    expect(byId('file-offer-save'), findsNothing);
    bool inField() =>
        tester.widget<TextField>(pathField()).focusNode!.hasPrimaryFocus;
    expect(inField(), isTrue, reason: 'after Share the file');
    expect(wordsOf(tester, 'file-offer-working'), ['Reading case study.zip …']);
    await tester.enterText(pathField(), '/elsewhere');
    await tester.pump();
    expect(tester.widget<TextField>(pathField()).controller!.text, path);
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    expect(actions(core), hasLength(1));
    core.say(core.peer.read(8 * mb, 24 * mb));
    await tester.pumpAndSettle();
    expect(wordsOf(tester, 'file-offer-working'), [
      'Reading case study.zip … 8 of 24 MB',
    ]);
    expect(unreachable(tester), isEmpty);

    // Stopped from the dialog: it stays, says so, and keeps the path.
    await clickButton(tester, 'file-offer-stop');
    await tester.pumpAndSettle();
    final offer = core.peer.asked.first.seq;
    expect(actions(core).last, {'op': 'cancel_pending', 'seq': offer});
    expect(inField(), isTrue, reason: 'after Stop');
    expect(
      wordsOf(tester, 'file-offer-working').single,
      endsWith('· stopping'),
    );
    expect(unreachable(tester), isEmpty);
    core.say(core.peer.refused('file_cancelled'));
    await tester.pumpAndSettle();
    expect(store.state.dialog, isA<FileOfferDialog>());
    expect(wordsOf(tester, 'file-offer-refused'), [
      'Stopped. The file was not shared.',
    ]);
    expect(tester.widget<TextField>(pathField()).controller!.text, path);
    expect(find.textContaining('Stopped.'), findsOneWidget);
    expect(actions(core), hasLength(2));

    // A refusal by the core is said there too, each in its own words,
    // and the same path can be sent again, by Enter.
    for (final (code, words) in const [
      ('invalid_path', 'There is no file at that path that Lalia can read.'),
      ('too_large', 'too large to share: the most is 8 GB'),
      ('conflicting_offer', 'already shared under the id made for this one'),
    ]) {
      await tester.testTextInput.receiveAction(TextInputAction.done);
      await tester.pumpAndSettle();
      expect(actions(core).last, containsPair('path', path), reason: code);
      expect(core.peer.pending, isNotNull, reason: '$code: sent anew');
      expect(inField(), isTrue, reason: code);
      core.say(core.peer.refused(code));
      await tester.pumpAndSettle();
      expect(
        wordsOf(tester, 'file-offer-refused').single,
        contains(words),
        reason: code,
      );
      expect(tester.widget<TextField>(pathField()).controller!.text, path);
      expect(unreachable(tester), isEmpty, reason: code);
    }
    expect(
      [
        for (final a in actions(core))
          if (a case {'id': final id}) id,
      ],
      ['t-1', 't-2', 't-3', 't-4'],
      reason: 'each a new offer',
    );

    // Sent once more, and the dialog closed over it: the chat shows
    // what is being read, over the composer, and the way to stop it.
    await tester.enterText(pathField(), '/home/anna/case.zip');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull);
    expect(typingGoesTo(tester, '#dev'), isTrue);
    expect(wordsOf(tester, 'file-work:#dev'), ['Reading case.zip…', 'Stop']);
    expect(byId('file-work-progress:#dev'), findsNothing);
    core.say(core.peer.read(8 * mb, 24 * mb));
    await tester.pumpAndSettle();
    expect(
      wordsOf(tester, 'file-work:#dev').first,
      'Reading case.zip… 8 of 24 MB',
    );
    expect(
      tester.getSemantics(byId('file-work-progress:#dev')),
      isSemantics(
        identifier: 'file-work-progress:#dev',
        label: 'Read',
        value: '33%',
      ),
    );
    expect(unreachable(tester), isEmpty);
    // Another file cannot be taken meanwhile, and the dialog says so.
    await clickButton(tester, 'attach:#dev');
    await tester.pumpAndSettle();
    await tester.enterText(pathField(), '/other');
    await tester.pump();
    expect(
      wordsOf(tester, 'file-offer-problem').single,
      contains('Another file is being read or saved'),
    );
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(actions(core).last, containsPair('id', 't-5'));
    expect(typingGoesTo(tester, '#dev'), isTrue);

    // Stop opens nothing: the keyboard is the composer's after it.
    await clickButton(tester, 'file-work-stop:#dev');
    await tester.pumpAndSettle();
    final again = core.peer.asked.last.seq;
    expect(actions(core).last, {
      'op': 'cancel_pending',
      'seq': core.peer.pending!['seq'],
    });
    expect(again, isNot(core.peer.pending!['seq']));
    expect(typingGoesTo(tester, '#dev'), isTrue);
    expect(
      wordsOf(tester, 'file-work:#dev').first,
      'Reading case.zip… 8 of 24 MB · stopping',
    );
    expect(unreachable(tester), isEmpty);
    core.say(core.peer.refused('file_cancelled'));
    await tester.pumpAndSettle();
    expect(byId('file-work:#dev'), findsNothing);
    // With no dialog to say it in, it is said over the chat.
    expect(
      find.textContaining('Stopped. The file was not shared.'),
      findsOneWidget,
    );

    // Offered again and read to the end, it has its card in the chat.
    await clickButton(tester, 'attach:#dev');
    await tester.pumpAndSettle();
    await tester.enterText(pathField(), '/home/anna/case.zip');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    expect(actions(core).last, {
      'op': 'offer',
      'chat': '#dev',
      'id': 't-6',
      'path': '/home/anna/case.zip',
    });
    core.say(core.peer.read(24 * mb, 24 * mb));
    core.say(core.peer.offered());
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull, reason: 'taken: the dialog closes');
    expect(byId('file-work:#dev'), findsNothing);
    expect(byId('file:#dev:will:t-6'), findsOneWidget);
    expect(wordsOf(tester, 'file:#dev:will:t-6').take(2), [
      'case.zip',
      '24 MB',
    ]);
    expect(typingGoesTo(tester, '#dev'), isTrue);

    // What the core does on disk for a file that has its card is shown
    // on the card, and stopped from there in the same way.
    core.peer.pending = {
      'seq': 77,
      'op': 'open',
      'chat': '#dev',
      'sender': 'will',
      'id': 't-6',
      'filename': 'case.zip',
      'phase': 'verifying',
    };
    core.say(core.peer.read(12 * mb, 24 * mb));
    await tester.pumpAndSettle();
    expect(byId('file-work:#dev'), findsNothing);
    expect(
      wordsOf(tester, 'file:#dev:will:t-6')[2],
      startsWith('Opening… 12 of 24 MB'),
    );
    expect(unreachable(tester), isEmpty);
    await clickButton(tester, 'file-action:cancel_pending:#dev:will:t-6');
    await tester.pumpAndSettle();
    expect(actions(core).last, {'op': 'cancel_pending', 'seq': 77});
    expect(typingGoesTo(tester, '#dev'), isTrue);
    expect(unreachable(tester), isEmpty);
    expect(
      wordsOf(tester, 'file:#dev:will:t-6')[2],
      startsWith('Opening… 12 of 24 MB · stopping'),
    );
    core.say(core.peer.refused('file_cancelled'));
    await tester.pumpAndSettle();
    expect(
      wordsOf(tester, 'file:#dev:will:t-6')[2],
      isNot(contains('Opening')),
    );
    handle.dispose();
  });

  // The core takes a stop only while it can still act on it.  When it
  // cannot, nothing was stopped, and nothing may look as if it had been.
  testWidgets('a stop the core refuses leaves the card saying what the core '
      'is doing, and says that it was not stopped', (tester) async {
    final handle = tester.ensureSemantics();
    final (store, core) = await pumpPair(tester);
    store.dispatch(const AttachFile('#dev'));
    store.dispatch(const OfferPath('/home/anna/case.zip'));
    store.dispatch(const ConfirmOffer());
    core.say(core.peer.read(24 * mb, 24 * mb));
    core.say(core.peer.offered());
    await tester.pumpAndSettle();
    const card = 'file:#dev:will:t-1';
    final before = wordsOf(tester, card)[2];
    expect(before, 'Shared from this device');
    // Its copy is being read to be opened; reading can be stopped.
    core.peer.pending = {
      'seq': 77,
      'op': 'open',
      'chat': '#dev',
      'sender': 'will',
      'id': 't-1',
      'filename': 'case.zip',
      'phase': 'verifying',
    };
    core.say(core.peer.read(12 * mb, 24 * mb));
    await tester.pumpAndSettle();
    expect(wordsOf(tester, card)[2], 'Opening… 12 of 24 MB');
    // The core has gone on to finishing, which the window has not
    // heard yet: its Stop is still on, and is pressed.
    core.peer.pending!['phase'] = 'finishing';
    await clickButton(tester, 'file-action:cancel_pending:#dev:will:t-1');
    await tester.pumpAndSettle();
    expect(actions(core).last, {'op': 'cancel_pending', 'seq': 77});
    expect(store.state.stopping, isEmpty);
    // Not "stopping": it goes on, and Stop is there and off.
    expect(wordsOf(tester, card)[2], 'Opening… 12 of 24 MB · finishing');
    expect(
      tester
          .widget<TextButton>(
            find.descendant(
              of: byId('file-action:cancel_pending:#dev:will:t-1'),
              matching: find.byType(TextButton),
            ),
          )
          .onPressed,
      isNull,
    );
    expect(
      find.textContaining('It was too late to stop that. It was not stopped.'),
      findsOneWidget,
    );
    expect(unreachable(tester), isEmpty);
    expect(typingGoesTo(tester, '#dev'), isTrue);
    // When the work is over the card is as it was before.
    core.peer.pending = null;
    core.say(core.peer.quiet());
    await tester.pumpAndSettle();
    expect(wordsOf(tester, card)[2], before);
    expect(byId('file-action:cancel_pending:#dev:will:t-1'), findsNothing);
    handle.dispose();
  });

  testWidgets('an old path field cannot edit or submit a new offer', (
    tester,
  ) async {
    final (store, core) = await pumpPair(tester);
    store.dispatch(const AttachFile('#dev'));
    await tester.pumpAndSettle();
    final field = tester.widget<TextField>(pathField());
    field.onChanged!('/home/anna/first.zip');
    store.dispatch(const Escape());
    store.dispatch(const AttachFile('#dev'));
    store.dispatch(const OfferPath('/home/anna/second.zip'));
    field.onChanged!('/home/anna/first.zip');
    field.onSubmitted!('/home/anna/first.zip');
    expect(actions(core), isEmpty);
    expect(
      (store.state.dialog as FileOfferDialog).path,
      '/home/anna/second.zip',
    );
    await tester.pumpAndSettle();
  });

  testWidgets('a file is attached with the keyboard alone', (tester) async {
    final handle = tester.ensureSemantics();
    final (store, core) = await pumpPair(tester);
    expect(typingGoesTo(tester, '#dev'), isTrue);
    // Tab from the composer comes to the button within the window's
    // round of what can be pressed.
    final button = find.descendant(
      of: byId('attach:#dev'),
      matching: find.byType(InkWell),
    );
    bool onButton() {
      final at = FocusManager.instance.primaryFocus?.context;
      return at != null &&
          find
              .descendant(
                of: button,
                matching: find.byElementPredicate((e) => e == at),
              )
              .evaluate()
              .isNotEmpty;
    }

    var tabs = 0;
    while (!onButton() && tabs < 200) {
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      tabs++;
    }
    expect(onButton(), isTrue, reason: 'not reached in $tabs presses of Tab');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(store.state.dialog, isA<FileOfferDialog>());
    // The keyboard is in the path at once: typed, and sent by Enter.
    expect(
      tester.widget<TextField>(pathField()).focusNode!.hasPrimaryFocus,
      isTrue,
    );
    tester.testTextInput.enterText('/home/anna/case.zip');
    await tester.pump();
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    expect(actions(core), [
      {
        'op': 'offer',
        'chat': '#dev',
        'id': 't-1',
        'path': '/home/anna/case.zip',
      },
    ]);
    // Stop is one Tab on, and pressed by Enter.
    core.say(core.peer.read(8 * mb, 24 * mb));
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(actions(core).last, {
      'op': 'cancel_pending',
      'seq': core.peer.pending!['seq'],
    });
    core.say(core.peer.refused('file_cancelled'));
    await tester.pumpAndSettle();
    expect(wordsOf(tester, 'file-offer-refused'), [
      'Stopped. The file was not shared.',
    ]);
    // Escape closes it, and the keyboard is the composer's again.
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull);
    expect(typingGoesTo(tester, '#dev'), isTrue);
    handle.dispose();
  });

  testWidgets('with a simulator, attaching says what a peer would do', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    store.dispatch(const SelectChat('#dev'));
    await tester.pumpAndSettle();
    await clickButton(tester, 'attach:#dev');
    await tester.pumpAndSettle();
    expect(find.text('Nothing to attach'), findsOneWidget);
    expect(find.textContaining('there is no other device'), findsOneWidget);
    expect(byId('file-offer-path'), findsNothing);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, '#dev'), isTrue);
    handle.dispose();
  });

  // Nothing of the offer is cut off at the person's text size.
  for (final (scale, size) in const [
    (1.0, Size(1280, 800)),
    (1.3, Size(360, 740)),
    (2.0, Size(360, 740)),
    (2.0, Size(320, 640)),
    (2.0, Size(1280, 800)),
  ]) {
    testWidgets('at text scale $scale in a window of $size attaching a file '
        'shows all it has', (tester) async {
      tester.platformDispatcher.textScaleFactorTestValue = scale;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final (store, core) = await pumpPair(tester, size: size);
      final line =
          lineHeight * lineScale(tester.element(find.byType(PaneView).first));
      void inside(String id, Rect box, String what) {
        final rect = tester.getRect(byId(id));
        expect(box.expandToInclude(rect), box, reason: '$what: $id');
        for (final e
            in find
                .descendant(of: byId(id), matching: find.byType(RichText))
                .evaluate()) {
          final words = tester.getRect(find.byElementPredicate((x) => x == e));
          expect(
            rect.inflate(0.5).expandToInclude(words),
            rect.inflate(0.5),
            reason: '$what: words of $id',
          );
        }
      }

      // The button is in the composer, beside Send, and as large.
      final box = tester.getRect(
        find.ancestor(of: composer('#dev'), matching: find.byType(Composer)),
      );
      inside('attach:#dev', box, 'composer');
      inside('send:#dev', box, 'composer');
      expect(
        tester.getSize(byId('attach:#dev')).height,
        tester.getSize(byId('send:#dev')).height,
      );
      // The field still ends at the send button.
      expect(
        tester.getRect(byId('attach:#dev')).right,
        lessThanOrEqualTo(tester.getRect(composer('#dev')).left),
      );
      expect(tester.takeException(), isNull);

      store.dispatch(const AttachFile('#dev'));
      await tester.pumpAndSettle();
      final window = Offset.zero & size;
      for (final typed in const ['', '~/x', '/home/anna/a long name.zip']) {
        await tester.enterText(pathField(), typed);
        await tester.pumpAndSettle();
        final dialog = tester.getRect(byId('dialog'));
        expect(window.expandToInclude(dialog), window);
        for (final id in [
          'file-offer-path',
          if (pathProblem(typed) == null)
            'file-offer-shown'
          else
            'file-offer-problem',
          'file-offer-save',
        ]) {
          await tester.ensureVisible(byId(id));
          await tester.pumpAndSettle();
          inside(id, dialog, '"$typed"');
        }
        expect(tester.takeException(), isNull, reason: '"$typed"');
      }
      store.dispatch(const ConfirmOffer());
      await tester.pumpAndSettle();
      core.say(core.peer.read(8 * mb, 24 * mb));
      await tester.pumpAndSettle();
      for (final id in const ['file-offer-working', 'file-offer-stop']) {
        await tester.ensureVisible(byId(id));
        await tester.pumpAndSettle();
        inside(id, tester.getRect(byId('dialog')), 'reading');
      }
      store.dispatch(const Escape());
      await tester.pumpAndSettle();
      final bar = tester.getRect(find.byType(ComposerBar));
      inside('file-work:#dev', bar, 'reading');
      inside('file-work-stop:#dev', tester.getRect(byId('file-work:#dev')), '');
      final stop = tester.getSize(byId('file-work-stop:#dev')).height / line;
      expect(stop, moreOrLessEquals(stop.roundToDouble()));
      expect(
        tester.getSize(find.byType(LinearProgressIndicator)).height,
        moreOrLessEquals(4 * line / lineHeight),
      );
      // The log keeps its place over it, and the composer under it.
      expect(
        tester.getRect(byId('file-work:#dev')).bottom,
        lessThanOrEqualTo(
          tester
                  .getRect(
                    find.ancestor(
                      of: composer('#dev'),
                      matching: find.byType(Composer),
                    ),
                  )
                  .top +
              0.5,
        ),
      );
      expect(tester.takeException(), isNull);
    });
  }

  // `file_offer_chats` (`doc/contract.md`): the chats where this device
  // can offer a file.  An older core, and the simulator, do not say.
  group('where a file can be offered', () {
    Map<String, Object?> base() => Pair().s.core.toJson();

    test('is decoded as the core says it: absent is not empty', () {
      final absent = Snapshot.fromJson(base());
      expect(absent.toJson().containsKey('file_offer_chats'), isFalse);
      final empty = Snapshot.fromJson(
        base()..['file_offer_chats'] = <Object?>[],
      );
      expect(empty.toJson()['file_offer_chats'], isEmpty);
      final listed = Snapshot.fromJson(
        base()
          ..['file_offer_chats'] = ['#dev', '@mira']
          ..['file_offer_future'] = {'x': 1},
      );
      expect(listed.toJson()['file_offer_chats'], ['#dev', '@mira']);
      // What is not a list of chat ids is refused, not guessed at.
      expect(
        () => Snapshot.fromJson(base()..['file_offer_chats'] = '#dev'),
        throwsA(anything),
      );
      expect(
        () => Snapshot.fromJson(base()..['file_offer_chats'] = [7]),
        throwsA(anything),
      );
    });

    test('a chat that is not listed takes no file, by any way in', () {
      final pair = Pair();
      pair.peer.offerChats = ['#dev'];
      pair
        ..script(pair.peer.quiet())
        ..deliverAll();
      pair.fire(const AttachFile('#general'));
      expect(pair.s.dialog, isNull);
      expect(pair.sent, isEmpty);
      pair.ask('/home/anna/case.zip');
      expect(onTheWire(pair.sent.single), containsPair('chat', '#dev'));
      pair
        ..deliverAll()
        ..script(pair.peer.refused('file_cancelled'))
        ..deliverAll();

      // The list shrinks while the dialog is open: the go-ahead sends
      // nothing, and the path stays as typed.
      pair.peer.offerChats = ['#general'];
      pair
        ..script(pair.peer.quiet())
        ..deliverAll();
      expect(
        pair.s.dialog,
        isA<FileOfferDialog>().having(
          (d) => d.path,
          'path',
          '/home/anna/case.zip',
        ),
      );
      pair.fire(const ConfirmOffer());
      expect(pair.sent, isEmpty);
      expect(
        pair.s.dialog,
        isA<FileOfferDialog>().having(
          (d) => d.path,
          'path',
          '/home/anna/case.zip',
        ),
      );
      // Listed again, it goes.
      pair.peer.offerChats = ['#general', '#dev'];
      pair
        ..script(pair.peer.quiet())
        ..deliverAll()
        ..fire(const ConfirmOffer());
      expect(onTheWire(pair.sent.single), containsPair('chat', '#dev'));

      // None listed: none anywhere.
      final none = Pair();
      none.peer.offerChats = [];
      none
        ..script(none.peer.quiet())
        ..deliverAll();
      for (final chat in const ['#dev', '#general', '@mira']) {
        none.fire(AttachFile(chat));
        expect(none.s.dialog, isNull, reason: chat);
      }
    });

    test('a core that does not say keeps what was: files listed, files '
        'offered, the simulator with its demo', () {
      final pair = Pair()..ask('/x');
      expect(pair.sent, hasLength(1));
      final sim = Sim()..run(const SelectChat('#dev'));
      expect(sim.s.core.toJson().containsKey('file_offer_chats'), isFalse);
      sim.fire(const AttachFile('#dev'));
      expect(sim.s.dialog, isA<FileDemoDialog>());
    });

    testWidgets('the button is in the chats listed and no other, and a '
        'dialog whose chat is no longer listed says so', (tester) async {
      final handle = tester.ensureSemantics();
      final (store, core) = await pumpPair(tester);
      store.dispatch(const SelectChat('#general', beside: true));
      await tester.pumpAndSettle();
      expect(byId('attach:#dev'), findsOneWidget);
      expect(byId('attach:#general'), findsNothing);
      await tester.tap(pane('#general'));
      await tester.pumpAndSettle();
      expect(byId('attach:#dev'), findsNothing);
      expect(byId('attach:#general'), findsOneWidget);
      core.peer.offerChats = ['#dev'];
      core.say(core.peer.quiet());
      await tester.pumpAndSettle();
      expect(byId('attach:#general'), findsNothing);
      expect(byId('file-offer-notice'), findsNothing);

      await tester.tap(pane('#dev'));
      await tester.pumpAndSettle();
      await tester.tap(byId('attach:#dev'));
      await tester.pumpAndSettle();
      await tester.enterText(pathField(), '/home/anna/case.zip');
      await tester.pump();
      expect(byId('file-offer-shown'), findsOneWidget);
      core.peer.offerChats = ['#general'];
      core.say(core.peer.quiet());
      await tester.pumpAndSettle();
      expect(wordsOf(tester, 'file-offer-problem'), [
        '#dev no longer takes files from this device.',
      ]);
      await tester.testTextInput.receiveAction(TextInputAction.done);
      await tester.pump();
      expect(actions(core), isEmpty);
      expect(
        tester.widget<TextField>(pathField()).controller!.text,
        '/home/anna/case.zip',
      );
      expect(unreachable(tester), isEmpty);
      handle.dispose();
    });

    // With no chat listed and storage at fault, why is said once, where
    // the person is typing.
    for (final (scale, size) in const [
      (1.0, Size(1280, 800)),
      (2.0, Size(320, 640)),
    ]) {
      testWidgets('at text scale $scale in a window of $size, storage that '
          'cannot be used is said once, in plain words', (tester) async {
        tester.platformDispatcher.textScaleFactorTestValue = scale;
        addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
        final handle = tester.ensureSemantics();
        final (store, core) = await pumpPair(tester, size: size);
        if (size.width > 1000) {
          store.dispatch(const SelectChat('#general', beside: true));
          await tester.pumpAndSettle();
        }
        core.peer
          ..offerChats = []
          ..storage = 'storage';
        core.say(core.peer.quiet());
        await tester.pumpAndSettle();
        expect(
          exposedIds(tester).where((id) => id.startsWith('attach:')),
          isEmpty,
        );
        expect(wordsOf(tester, 'file-offer-notice'), [
          'Files cannot be shared from this device right now: its storage '
              'is unavailable.',
        ]);
        final notice = tester.getRect(byId('file-offer-notice'));
        final window = Offset.zero & size;
        expect(window.expandToInclude(notice), window);
        final words = tester.getRect(
          find.descendant(
            of: byId('file-offer-notice'),
            matching: find.byType(RichText),
          ),
        );
        expect(notice.inflate(0.5).expandToInclude(words), notice.inflate(0.5));
        expect(tester.takeException(), isNull);
        expect(unreachable(tester), isEmpty);
        // A fault this app does not know is not shown as it came.
        core.peer.storage = 'gremlins_9';
        core.say(core.peer.quiet());
        await tester.pumpAndSettle();
        expect(wordsOf(tester, 'file-offer-notice'), [
          'Files cannot be shared from this device right now.',
        ]);
        // Nothing at fault, nothing said: the list is just empty.
        core.peer.storage = null;
        core.say(core.peer.quiet());
        await tester.pumpAndSettle();
        expect(byId('file-offer-notice'), findsNothing);
        handle.dispose();
      });
    }
  });
}
