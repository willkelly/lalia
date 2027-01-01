// Whole histories of choosing, pasting and dropping on the three systems,
// against test/support/choose_model.dart.

import 'dart:async';

import 'package:file_selector_platform_interface/file_selector_platform_interface.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/gestures.dart' show PointerDeviceKind, kSecondaryButton;
import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, Generator, integers, lists, sampled, TestCase;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/desktop_files.dart'
    show addSelection, desktopPaths, stillChoosing;
import 'package:lalia/ui/hint.dart' show Hint;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/message_file.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart' show ComposerBar;
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/choose_model.dart';
import 'support/hegel.dart';
import 'support/picture_core.dart';

const _a = '#general';
final _b = '#native-${'b' * 64}';
final _now = DateTime(2026, 12, 23, 14, 5, 9).millisecondsSinceEpoch;

class _Chooser extends FileSelectorPlatform {
  _Chooser(this.open);
  final Future<List<String>?> Function() open;

  @override
  Future<List<XFile>> openFiles({
    List<XTypeGroup>? acceptedTypeGroups,
    String? initialDirectory,
    String? confirmButtonText,
  }) async => [for (final path in await open() ?? const []) XFile(path)];
}

class _World {
  _World(this.tester, this.system, this.store, this.core, this.model);
  final WidgetTester tester;
  final TargetPlatform system;
  final Store store;
  final PictureCore core;
  final ChooseModel model;

  Thing clipboard = const Thing(What.nothing);
  Thing? choice;

  /// The person does something else while the desktop answers.
  Future<void> Function()? meanwhile;
  Completer<void>? _gate;

  /// [ask] makes the app ask the desktop, which answers after [meanwhile].
  Future<void> _during(Future<void> Function() ask) async {
    final other = meanwhile;
    meanwhile = null;
    if (other != null) _gate = Completer();
    await ask();
    await tester.pumpAndSettle();
    await other?.call();
    _gate?.complete();
    _gate = null;
    await tester.pumpAndSettle();
  }

  bool get gtk => system == TargetPlatform.linux;
  bool get wide => tester.view.physicalSize.width > 1000;

  /// A thing as the runner of this system hands it over.
  Object? handedOver(Thing thing) => switch (thing.what) {
    What.files ||
    What.filesAndText ||
    What.tooMany ||
    What.badName => gtk ? thing.names.map(Uri.file).join('\r\n') : thing.names,
    What.picture || What.textAndPicture => [
      for (final name in thing.names.isEmpty ? const [''] : thing.names)
        [
          name,
          name.startsWith('huge')
              ? 'size'
              : name.startsWith('lost')
              ? 'read'
              : Uint8List.fromList(const [0x89, 0x50, 0x4e, 0x47]),
        ],
    ],
    _ => null,
  };

  Future<Object?> answer(MethodCall call) async {
    final picture = {
      What.picture,
      What.textAndPicture,
    }.contains(clipboard.what);
    switch (call.method) {
      case 'clipboardFiles':
        await _gate?.future;
        if (clipboard.what == What.broken) throw PlatformException(code: 'x');
        return picture ? null : handedOver(clipboard);
      case 'clipboardPicture':
        if (clipboard.what == What.broken) throw PlatformException(code: 'x');
        return picture ? handedOver(clipboard) : null;
      case 'openFiles':
        return choose();
    }
    return null;
  }

  /// How often the system was asked for files.
  var choosers = 0;

  Future<List<String>?> choose() async {
    choosers++;
    await _gate?.future;
    return choice?.names;
  }

  Future<void> paste({required bool menu}) => _during(() async {
    if (menu) {
      final field = composer(store.state.activeChat!);
      await tester.ensureVisible(field);
      await tester.pumpAndSettle();
      // A click into the text would put the caret there.
      await tester.tapAt(
        tester.getBottomRight(field) - const Offset(3, 3),
        buttons: kSecondaryButton,
        kind: PointerDeviceKind.mouse,
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text('Paste'));
      return;
    }
    await pressPaste();
  });

  Future<void> pressPaste() async {
    final key = system == TargetPlatform.macOS
        ? LogicalKeyboardKey.metaLeft
        : LogicalKeyboardKey.controlLeft;
    await tester.sendKeyDownEvent(key);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyV);
    await tester.sendKeyUpEvent(key);
  }

  /// What the keyboard or an input method makes of the text in the field.
  Future<void> write(String chat, String text, int from, int to) async {
    await tester.showKeyboard(composer(chat));
    tester.testTextInput.updateEditingValue(
      TextEditingValue(
        text: text,
        selection: TextSelection(baseOffset: from, extentOffset: to),
      ),
    );
    await tester.pump();
  }

  /// Somebody puts [text] in the place of what is there.
  Future<void> put(String chat, int from, int to, String text) async {
    model.put(chat, from, to, text);
    final caret = from + text.length;
    await write(chat, model.draft[chat]!, caret, caret);
  }

  Future<void> attach(String chat) =>
      _during(() => clickButton(tester, ident('attach', chat)));

  Future<void> drop(Offset at, Thing thing) async {
    await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
      desktopPaths.name,
      desktopPaths.codec.encodeMethodCall(
        MethodCall('drop', [
          gtk ? at.dx.round() : at.dx,
          gtk ? at.dy.round() : at.dy,
          thing.what == What.link
              ? '${thing.text}\r\n'
              : handedOver(thing) ?? const <Object?>[],
        ]),
      ),
      null,
    );
    await tester.pumpAndSettle();
  }

  Finder _nameIn(Finder row) => find.descendant(
    of: row,
    matching: find.byType(FileName, skipOffstage: false),
    skipOffstage: false,
  );

  Iterable<String> _texts(Finder within) => [
    for (final t in tester.widgetList<Text>(
      find.descendant(
        of: within,
        matching: find.byType(Text, skipOffstage: false),
        skipOffstage: false,
      ),
    ))
      // Without it is the hint of a button under the mouse.
      ?t.data,
  ];

  /// The files that wait, what is said of each and what can be done with it.
  void checkWaiting(String after) {
    final rows = find.byType(MessageFile, skipOffstage: false);
    expect(
      [
        for (var i = 0; i < rows.evaluate().length; i++)
          [
            // In a narrow window the middle of it is left out.
            tester.widget<FileName>(_nameIn(rows.at(i))).name,
            ..._texts(rows.at(i)).skip(1),
          ],
      ],
      [
        for (final w in model.waiting)
          () {
            final (words, button) = w.shown(busy: model.exchanges(w));
            return [
              w.name,
              ['5 B', ?words].join(' · '),
              ?button,
            ];
          }(),
      ],
      reason: after,
    );
  }

  void checkAsked(String after) => expect(
    [
      for (final c in core.asked)
        if (c.op.startsWith('add_'))
          (
            chat: c.args['chat'],
            name: c.args['path'] ?? c.args['name'],
            picture: c.op == 'add_picture',
            original: c.args['original'] == true,
          ),
    ],
    model.asked,
    reason: after,
  );

  /// The line at the bottom.
  void checkSaid(String after) {
    final bar = find.descendant(
      of: find.byType(SnackBar),
      matching: find.byType(Text),
    );
    expect(
      [for (final t in tester.widgetList<Text>(bar)) t.data],
      [?model.said],
      reason: after,
    );
  }

  void check(String after) {
    final s = store.state;
    expect(tester.takeException(), isNull, reason: after);
    checkAsked(after);
    expect(s.activeChat, model.active, reason: after);
    expect(s.dialog, isNull, reason: after);
    final field = tester.widget<TextField>(composer(model.active));
    expect(
      field.controller!.text,
      model.draft[model.active] ?? '',
      reason: after,
    );
    final texts = [
      for (final t in tester.widgetList<Text>(
        find.bySubtype<Text>(skipOffstage: false),
      ))
        if (t.data case final String line
            when line.startsWith('Preparing ') || line.startsWith('Reading '))
          line,
    ];
    expect(texts, model.preparingLines, reason: after);
    checkWaiting(after);
    int count(String text) =>
        find.textContaining(text, skipOffstage: false).evaluate().length;
    final undecided = model.undecided.where((a) => a.chat == model.active);
    expect(
      count('Cannot remove place and camera data from '),
      undecided.length,
      reason: after,
    );
    // The hint of a button under the mouse has the name behind it.
    expect(
      find.text('Leave out', skipOffstage: false),
      findsNWidgets(undecided.length),
      reason: after,
    );
    expect(s.canSubmit(model.active), model.canSend, reason: after);
    if (model.mayWrite) {
      final send = tester.widget<Hint>(
        find.descendant(
          of: byId(ident('send', model.active)),
          matching: find.byType(Hint),
        ),
      );
      expect(
        send.words,
        model.hold == null ? isNot(contains('. ')) : endsWith(model.hold!),
        reason: after,
      );
    }
    checkSaid(after);
    expect(
      [
        for (final t in tester.widgetList<Text>(
          find.bySubtype<Text>(skipOffstage: false),
        ))
          if (none.contains(t.data) ||
              reasons.any((reason) => t.data?.endsWith(': $reason') ?? false))
            t.data,
      ],
      model.refused[model.active] ?? const <String>[],
      reason: after,
    );
  }
}

Future<void> _press(WidgetTester tester, Finder button) async {
  await tester.ensureVisible(button);
  await tester.pumpAndSettle();
  await tester.tap(button);
}

String _folder(TargetPlatform system, TestCase tc) => switch (system) {
  TargetPlatform.windows => tc.draw(
    sampled(const [r'C:\', r'D:\Eigene Bilder\été\', r'\\nas\share\写真\']),
  ),
  TargetPlatform.macOS => '/Users/ada/Pictures/',
  _ => '/home/ada/#1 100%/',
};

/// [few]: the same photo comes again and again.
Thing _thing(
  TestCase tc,
  TargetPlatform system,
  List<What> whats, {
  bool few = false,
}) {
  final what = tc.draw(sampled(whats));
  final folder = _folder(system, tc);
  final name = few
      ? 'a.png'
      : tc.draw(
          sampled(const [
            'a.png', 'été 写真.jpg', '.hidden', 'b.c.pdf', '100%.txt', //
          ]),
        );
  return switch (what) {
    What.files || What.filesAndText => Thing(
      what,
      names: [
        for (var i = tc.draw(integers(min: 1, max: few ? 1 : 3)); i > 0; i--)
          '$folder$i $name',
      ],
      text: name,
    ),
    What.tooMany => Thing(
      what,
      names: [for (var i = 0; i < 33; i++) '$folder$i'],
    ),
    What.badName => Thing(
      what,
      names: [
        '${folder}ok.png',
        folder +
            tc.draw(
              sampled([
                'a\nb.png',
                'a\u202egnp.exe',
                if (system == TargetPlatform.windows) ...[
                  'a.png:hidden',
                  'a.png.',
                  r'..\a.png',
                ],
              ]),
            ),
      ],
    ),
    What.picture => Thing(
      what,
      names: tc.draw(
        lists(
          sampled(const [
            '',
            'from the web.jpg',
            '../../x.png',
            'huge.mov',
            'lost.png',
          ]),
          minSize: 1,
          maxSize: 3,
        ),
      ),
    ),
    What.text || What.textAndPicture || What.link => Thing(
      what,
      text: tc.draw(sampled(const ['words', 'https://example.org/a.png'])),
    ),
    _ => Thing(what),
  };
}

void main() {
  for (final attach in [false, true]) {
    final target = attach ? 'Attach' : 'the other photo’s ×';
    testWidgets(
      'a photo hint lets the first click reach $target',
      (tester) async {
        final core = PictureCore();
        final store = await pumpApp(
          tester,
          core: core,
          size: const Size(320, 480),
        );
        final world = _World(
          tester,
          TargetPlatform.linux,
          store,
          core,
          ChooseModel(_a, at: '2026-12-23 14.05.09'),
        );
        final messenger = tester.binding.defaultBinaryMessenger;
        messenger.setMockMethodCallHandler(desktopPaths, world.answer);
        addTearDown(
          () => messenger.setMockMethodCallHandler(desktopPaths, null),
        );
        core.push();
        await tester.pumpAndSettle();
        store.dispatch(const SelectChat(_a));
        await tester.pumpAndSettle();
        const first = '1 été 写真.jpg';
        final last = attach
            ? 'a particularly long photo name.jpg'
            : '2 été 写真.jpg';
        final paths = [
          if (!attach)
            for (var i = 0; i < 12; i++) '/there/$i.png',
          '/there/$first',
          '/there/$last',
        ];
        store.dispatch(AttachFile(_a, paths: paths));
        await tester.pumpAndSettle();
        Iterable<String> reading() =>
            store.state.readingFiles(_a).map((f) => f.value.path);
        expect(reading(), paths);
        final button = attach
            ? byId(ident('attach', _a))
            : byHint('Leave out $first');
        final source = byHint('Leave out $last');
        // Scroll the lower × to the foot of the window for a hint above
        // it. At the end of the strip a long hint extends over Attach.
        if (!attach) await tester.ensureVisible(source);
        await tester.pumpAndSettle();
        final from = tester.getCenter(source);
        final to = tester.getCenter(button);
        expect(button.hitTestable(), findsOneWidget);
        expect(source.hitTestable(), findsOneWidget);
        final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
        await mouse.addPointer(location: from);
        await tester.pumpAndSettle();
        final hint = find.text('Leave out $last', findRichText: true);
        expect(hint, findsOneWidget);
        expect(
          tester.getRect(hint).contains(to),
          isTrue,
          reason: '$from → $to',
        );
        await mouse.moveTo(to);
        await tester.pump();
        await mouse.down(to);
        await mouse.up();
        await mouse.removePointer();
        await tester.pumpAndSettle();
        expect(world.choosers, attach ? 1 : 0);
        expect(reading(), paths.where((p) => attach || p != '/there/$first'));
        expect(hint, findsNothing);
      },
      variant: TargetPlatformVariant.only(TargetPlatform.linux),
    );
  }

  testWidgets(
    'a busy clipboard leaves the draft for another paste',
    (tester) async {
      final core = PictureCore();
      final store = await pumpApp(tester, core: core);
      final world = _World(
        tester,
        TargetPlatform.windows,
        store,
        core,
        ChooseModel(_a, at: ''),
      );
      core.push();
      store.dispatch(const SelectChat(_a));
      await tester.pumpAndSettle();
      await world.write(_a, 'mine', 0, 4);
      final messenger = tester.binding.defaultBinaryMessenger;
      const path = r'C:\files\note.txt';
      var reads = 0;
      messenger.setMockMethodCallHandler(desktopPaths, (call) async {
        if (call.method != 'clipboardFiles') return null;
        if (++reads == 1) throw PlatformException(code: 'clipboard_busy');
        return [path];
      });
      messenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async =>
            call.method == 'Clipboard.getData' ? {'text': path} : null,
      );
      const busy = 'The clipboard is busy. Try again.';
      await world.paste(menu: false);
      expect(find.text(busy), findsOneWidget);
      expect(store.state.conv(_a).draft, 'mine');
      expect(core.asked, isEmpty);
      expect(reads, 1);

      await world.paste(menu: false);
      expect(find.text(busy), findsNothing);
      expect(store.state.conv(_a).draft, 'mine');
      expect(core.asked.single.args['path'], path);
      expect(reads, 2);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.windows),
  );

  testWidgets('choosing, pasting and dropping', (tester) async {
    // The core sends by content, so it could take the copy that goes.
    var heldBackTwins = 0;
    // Messages that were sent while a file was read: it was read, or refused.
    var readOnTheWay = 0, cameBack = 0;
    // An exchange is refused after its file was removed.
    var refusedGone = 0, leftOut = 0;
    // What the person did before the clipboard answered, or the chooser.
    const whileOpen = [
      'type', 'delete', 'chat', 'search', 'dialog', 'send', 'right', //
      'withdrawn', 'gone', 'twice',
    ];
    // Counts can grow during a run, including on replay. Decide every
    // opening before the first draw, even if nobody chose a file yet.
    final openings = [
      for (final what in whileOpen) 'choose $what',
      'type', 'front', 'within', 'swap', 'again', 'marked', 'delete', //
      'chat', 'search', 'dialog', 'send', 'right', 'withdrawn', 'gone', //
      'choose nothing',
    ];
    final during = {for (final what in openings) what: 0};

    /// [opening] is what the history begins with, if not anything.
    Future<void> history(TestCase tc, {String? opening}) async {
      T draw<T>(Generator<T> g) => tc.draw(g);
      final system = draw(
        sampled(const [
          TargetPlatform.linux,
          TargetPlatform.windows,
          TargetPlatform.macOS,
        ]),
      );
      debugDefaultTargetPlatformOverride = system;
      final messenger = tester.binding.defaultBinaryMessenger;
      final before = FileSelectorPlatform.instance;
      final core = PictureCore()
        ..holdsMessages = true
        ..chats = [
          generalChannel,
          Chat(id: _b, name: '#garden', kind: 'channel', encrypted: true),
        ];
      final store = await pumpApp(
        tester,
        core: core,
        disposeAtEnd: false,
        size: draw(sampled(const [Size(1280, 800), Size(320, 480)])),
        wallClock: () => _now,
      );
      final model = ChooseModel(_a, at: '2026-12-23 14.05.09');
      final world = _World(tester, system, store, core, model);
      messenger.setMockMethodCallHandler(desktopPaths, world.answer);
      messenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async => switch (call.method) {
          'Clipboard.getData' when world.clipboard.text != null => {
            'text': world.clipboard.text,
          },
          'Clipboard.hasStrings' => {'value': world.clipboard.text != null},
          _ => null,
        },
      );
      FileSelectorPlatform.instance = _Chooser(world.choose);
      try {
        core.push();
        await tester.pumpAndSettle();
        store.dispatch(const SelectChat(_a));
        await tester.pumpAndSettle();
        Future<void> show(String chat) async {
          store.dispatch(SelectChat(chat));
          await tester.pump();
          model.active = chat;
        }

        // Most histories have few kinds of steps, so that rare orders of them
        // come up: photos are chosen, removed and chosen again, or the system
        // is slow and the person does something else meanwhile.
        final kind = switch (opening) {
          null => draw(
            sampled(const [
              'all',
              'photos',
              'photos',
              'slow',
              'pastes',
              'send early',
            ]),
          ),
          'twins' || 'outrun' => 'photos',
          'leave out' => 'all',
          _ when opening.startsWith('choose ') => 'slow',
          _ => 'pastes',
        };
        final photos = kind == 'photos', slow = kind == 'slow';
        final pastes = kind == 'pastes';
        final early = kind == 'send early';
        // What is typed is always another sign, so where it was typed is
        // certain from the text alone. NOT COVERED: an "a" typed in front of
        // "aa" looks as if typed behind it, and the paste lands before it.
        var signs = 0;
        String sign() => String.fromCharCode(0x2460 + signs++);
        final few =
            photos &&
            (opening == 'twins' || opening == null && draw(booleans()));
        final outrun = photos && !few && (opening != null || draw(booleans()));
        var heldBack = false, outran = false;

        /// The core answers one of its questions, not always the oldest.
        Future<String> answer() async {
          // Often what removes a file overtakes its exchange, whose refusal
          // then finds no file.
          final overtakes = model.open.indexWhere(
            (q) => q.remove != null && model.exchanges(q.remove!),
          );
          final at = overtakes >= 0 && (outrun && !outran || draw(booleans()))
              ? overtakes
              : draw(
                  sampled([
                    for (final (i, q) in model.open.indexed)
                      if (model.canAnswer(q)) i,
                  ]),
                );
          final q = model.open[at];
          final (command, _) = core.open[at];
          final w = q.exchange;
          // The text of a message only comes back into an empty field.
          final mayRefuse =
              q.leave == null &&
              (q.send == null || (model.draft[q.send!.chat] ?? '').isEmpty);
          // What it takes to have the same photo twice, or to meet a refusal
          // for a file that is gone.
          final gone = w != null && !model.all.contains(w);
          final forced = few && !heldBack || outrun && !outran;
          final needed = q.settled
              ? Took.refused
              : !forced
              ? null
              : q.add != null
              ? Took.removed
              : gone
              ? Took.refused
              : null;
          final Took took =
              needed ??
              draw(
                sampled([
                  ...switch (q.add) {
                    null when w != null => [
                      w.took == Took.removed ? Took.kept : Took.removed,
                      if (w.took == Took.removed) Took.forgotten,
                    ],
                    null => const [Took.plain],
                    _ when q.settled => const <Took>[],
                    (picture: true, chat: _, name: _, original: _) => [
                      Took.plain,
                      Took.removed,
                      Took.unknown,
                      if (photos) Took.removed,
                    ],
                    (original: true, chat: _, name: _, picture: _) => const [
                      Took.kept,
                    ],
                    _ => [
                      Took.plain,
                      Took.removed,
                      Took.unknown,
                      Took.stays,
                      if (photos) ...[Took.removed, Took.removed, Took.removed],
                    ],
                  },
                  if (mayRefuse) Took.refused,
                  // It was removed meanwhile, and only a refusal could show.
                  if (gone) ...[Took.refused, Took.refused],
                ]),
              );
          var what = 'answer $at ${command.op} ${took.name}';
          if (gone) {
            outran = true;
            if (took == Took.refused) refusedGone++;
          }
          NamedFile named(String source) => NamedFile(
            hash: '${took == Took.kept} $source',
            size: 5,
            name: shownName(source),
          );
          final place = switch (took) {
            Took.removed => PlaceData.removed,
            Took.kept => PlaceData.kept,
            Took.unknown => PlaceData.unknown,
            _ => null,
          };
          int? waits;
          final use = w == null
              ? null
              : core.waiting(command.args['number']! as int);
          if (q.add case final add?) {
            if (took != Took.refused && took != Took.stays) {
              waits = core.wait(
                command,
                named(add.name),
                placeData: place,
                originalKnown: took == Took.removed && !add.picture,
              );
            }
          } else if (use != null && took != Took.refused) {
            expect(command.args['original'], w!.took == Took.removed);
            took == Took.forgotten
                ? core.exchange(
                    use,
                    use.file,
                    placeData: use.placeData,
                    originalKnown: false,
                  )
                : core.exchange(
                    use,
                    named(w.source),
                    placeData: place,
                    originalKnown: true,
                  );
          }
          // What the core has done may be seen before its answer.
          if (draw(booleans())) {
            what = '$what, overtaken';
            core.push();
            await tester.pumpAndSettle();
          }
          core.answer(
            at: at,
            waits: waits,
            placeDataStays: took == Took.stays,
            error: switch (took) {
              // The app says this in the line that it has for messages.
              Took.refused when q.send != null => 'The disk is full.',
              Took.refused => folder,
              Took.forgotten when use != null => changed,
              _ => null,
            },
          );
          if (q.goes case final sent?) {
            if (waits != null && took != Took.unknown) {
              readOnTheWay++;
            } else {
              // It does not go without its file or before its warning.
              cameBack++;
              core.answer(
                // Both lists have the same order, and one has lost [q].
                at: [
                  ...model.open.where((other) => other != q),
                ].indexWhere((other) => other.send == sent),
                error: takenBack,
              );
            }
          }
          model.answer(q, took);
          return what;
        }

        /// What the core was told to send is what the person saw.
        void checkSent(String after) {
          for (final (command, _) in core.open) {
            if (command.op != 'submit') continue;
            final ready = command.args['files'] as Map<int, NamedFile>?;
            expect(
              command.args['warned'] ?? const <int>[],
              unorderedEquals([
                for (final number in ready?.keys ?? const <int>[])
                  if (core.waiting(number)?.placeData == PlaceData.unknown)
                    number,
              ]),
              reason: '$after: only warnings in the field at Send',
            );
          }
          expect(
            [
              for (final (command, _) in core.open)
                if (command.op == 'submit')
                  [
                    command.args['text'],
                    for (final file
                        in (command.args['files'] as Map<int, NamedFile>? ??
                                const {})
                            .values)
                      file.hash,
                    for (final seq
                        in command.args['reading'] as List<int>? ?? const [])
                      core.name(seq),
                  ],
            ],
            [
              for (final q in model.open)
                if (q.send case final sent?) [sent.text, ...sent.told],
            ],
            reason: after,
          );
        }

        if (world.wide) {
          store.dispatch(SelectChat(_b, beside: true));
          await tester.pumpAndSettle();
          expect(pane(_b), findsOneWidget);
        }
        expect(store.state.activeChat, model.active, reason: 'at the start');
        final leaves = opening == 'leave out';
        final steps = draw(
          integers(min: photos || leaves || early ? 7 : 1, max: 9),
        );
        for (var step = 0; step < steps; step++) {
          // The person waits until the line at the bottom has gone. Any other
          // would cover what they press next.
          if (model.said != null) {
            ScaffoldMessenger.of(
              tester.element(composer(model.active)),
            ).clearSnackBars();
            await tester.pumpAndSettle();
            model.said = null;
          }
          // Two copies wait, one is being removed, and somebody sends. Drawn
          // freely this hardly ever happens.
          final twins = few && !heldBack;
          final outruns = outrun && !outran;
          final String deed;
          final first =
              twins && step < 2 || (outruns || leaves || early) && step == 0;
          if (first) {
            deed = 'drop';
          } else if (early && step == 1) {
            deed = 'send';
          } else if (early && step == 2) {
            deed = 'answer';
          } else if (leaves && step == 1 && model.reading.isNotEmpty) {
            deed = 'leave out';
          } else if (twins && model.twinGoes) {
            deed = 'send';
          } else if (twins && model.twins && model.hold == null) {
            deed = 'remove twin';
          } else if (outruns && model.waiting.any(model.exchanges)) {
            deed = 'remove exchanged';
          } else if (outruns && model.open.any((q) => q.exchange != null)) {
            deed = 'answer';
          } else if (outruns && model.canExchange) {
            deed = 'exchange';
          } else if (slow && step == 0 && opening != null) {
            deed = 'choose';
          } else if (pastes &&
              (step == steps - 1 ||
                  opening != null && step == 0 ||
                  draw(booleans()))) {
            deed = 'paste';
          } else {
            deed = draw(
              sampled([
                'paste',
                if (photos)
                  if (model.waiting.isNotEmpty) ...['remove', 'remove'],
                if (!slow) 'drop',
                if (!photos) ...['choose', 'choose', 'right'],
                if (slow) ...['choose', 'choose', 'choose'],
                // Without it there is not much to do.
                if (!model.mayWrite) ...['right', 'right', 'right', 'right'],
                if (kind == 'all') ...['paste', 'drop', 'type', 'chat'],
                if (core.open.isNotEmpty) ...['answer', 'answer', 'answer'],
                if (model.waiting.isNotEmpty) 'remove',
                if (model.waiting.any(model.exchanges)) ...[
                  for (var i = 0; i < 6; i++) 'remove exchanged',
                ],
                if (model.reading.isNotEmpty && !photos) ...[
                  'leave out',
                  'leave out',
                ],
                if (model.canExchange) ...['exchange', if (photos) 'exchange'],
                if (model.canSend) ...['send', 'send'],
                if (model.undecided.any((a) => a.chat == model.active))
                  'decide',
              ]),
            );
          }
          // What the person does before the desktop has answered.
          final chat = model.active;
          final other = chat == _a ? _b : _a;
          var meanwhile = 'nothing', had = '';
          var menu = false, start = 0, end = 0;
          final chooses =
              deed == 'choose' &&
              byId(ident('attach', chat)).evaluate().isNotEmpty;
          if (deed == 'paste' || chooses) {
            final opens = opening != null && step == 0;
            if (opens || pastes && draw(booleans())) {
              final text = draw(
                sampled(['ab\u{1F600}cd', if (!opens) '\u{1F600}']),
              );
              await tester.enterText(composer(chat), text);
              model.type(text);
              // A button that is pressed next has its place then.
              await tester.pumpAndSettle();
            }
            had = model.draft[chat] ?? '';
            // Where a caret can be: not between the halves of a character.
            final places = [
              for (final (i, unit) in '$had '.codeUnits.indexed)
                if (unit & 0xFC00 != 0xDC00) i,
            ];
            int place() =>
                places[draw(integers(min: 0, max: places.length - 1))];
            (int, int) piece() {
              final a = place(), b = draw(booleans()) ? a : place();
              return a < b ? (a, b) : (b, a);
            }

            menu = !opens && !chooses && draw(booleans());
            // A click into the text would put the caret there.
            (start, end) = menu || chooses ? (had.length, had.length) : piece();
            if (opens && !chooses) {
              const marks = {'marked', 'within'};
              (start, end) = (marks.contains(opening) ? 1 : 4, 4);
            }
            final inside = [
              for (final at in places)
                if (start < at && at < end) at,
            ];
            final smile = had.indexOf('\u{1F600}');
            // These histories end with a chat that is withdrawn.
            final last = step == steps - 1;
            meanwhile = chooses
                ? opens
                      ? opening.substring(7)
                      : draw(
                          sampled([
                            'nothing',
                            for (final what in whileOpen)
                              if (switch (what) {
                                'withdrawn' || 'gone' => last,
                                'delete' => had.isNotEmpty,
                                'send' => model.canSend,
                                _ => true,
                              })
                                what,
                          ]),
                        )
                : opens
                ? (opening == 'marked' ? 'type' : opening)
                : pastes && last
                ? draw(sampled(const ['withdrawn', 'gone']))
                : pastes && had.isNotEmpty && draw(booleans())
                ? draw(
                    sampled([
                      'delete',
                      if (model.canSend) 'send',
                      if (start > 0) ...['front', 'front'],
                      if (smile >= 0) ...['swap', 'swap', 'swap'],
                    ]),
                  )
                : draw(
                    sampled([
                      'nothing', 'type', 'type', 'again', //
                      'chat', 'search', 'dialog',
                      if (start > 0) 'front',
                      if (inside.isNotEmpty) 'within',
                      if (smile >= 0) 'swap',
                      if (had.isNotEmpty) 'delete',
                      if (model.canSend) 'send',
                      if (model.mayWrite) 'right',
                    ]),
                  );
            if (meanwhile == 'swap') {
              // Only right behind it can half a character be left in front.
              menu = false;
              start = end = smile + 2;
            }
            if (start < end) during.update('marked', (n) => n + 1);
            final counts = chooses ? 'choose $meanwhile' : meanwhile;
            during.update(counts, (n) => n + 1, ifAbsent: () => 1);
            world.meanwhile = switch (meanwhile) {
              'type' => () {
                final (from, to) = piece();
                return () => world.put(chat, from, to, sign());
              }(),
              'front' => () {
                final at = draw(
                  sampled([
                    for (final at in places)
                      if (at < start) at,
                  ]),
                );
                return () => world.put(chat, at, at, sign());
              }(),
              // Into what is marked, which is not to be lost then.
              'within' => () {
                final at = draw(sampled(inside));
                return () => world.put(chat, at, at, sign());
              }(),
              // The other one has the same first half, or the same second one.
              'swap' => () {
                final other = draw(sampled(const ['\u{1F601}', '\u{1F200}']));
                return () => world.put(chat, smile, smile + 2, other);
              }(),
              // Another paste begins while this one waits.
              'again' => () async {
                await world.put(chat, start, end, sign());
                model.ask(start + 1, start + 1);
                await world.pressPaste();
              },
              'delete' => () => world.put(chat, 0, had.length, ''),
              'twice' => () => clickButton(tester, ident('attach', chat)),
              'chat' => () => show(other),
              'search' => () async => store.dispatch(FindInChat(chat)),
              'dialog' => () async => store.dispatch(const OpenSettings()),
              'send' => () async {
                store.dispatch(Submit(chat, nowMs: _now));
                model.send();
              },
              'right' => () async {
                core.readOnly = 'Not now.';
                model.readOnly = true;
                core.push();
              },
              // A chat that is open or has a draft stays on the screen without
              // the right to write. Another one is gone.
              'withdrawn' || 'gone' => () async {
                if (meanwhile == 'gone') {
                  await world.put(chat, 0, had.length, '');
                  await show(other);
                  store.dispatch(CloseItem(chat));
                  await tester.pump();
                  expect(store.state.isOpen(chat), isFalse);
                }
                model.withdrawn = chat;
                core.chats = [
                  for (final c in core.chats)
                    if (c.id != chat) c,
                ];
                core.push();
              },
              _ => null,
            };
          }
          // Neither the paste nor the choice takes the person back.
          void stillOpen(String what) {
            if (meanwhile != 'search' && meanwhile != 'dialog') return;
            final s = store.state;
            expect(
              meanwhile == 'search' ? s.finding : s.dialog,
              isNotNull,
              reason: '$what closed it',
            );
            store.dispatch(const Escape());
          }

          var what = deed;
          switch (deed) {
            case 'paste':
              final thing = _thing(
                tc,
                system,
                // Where it stands is only seen of text.
                const {'front', 'within', 'swap'}.contains(meanwhile)
                    ? const [What.text, What.link]
                    : few
                    ? const [What.files]
                    : photos
                    ? const [What.files, What.picture]
                    : What.values,
                few: few,
              );
              world.clipboard = thing;
              what =
                  'paste $thing menu $menu into $had $start-$end '
                  'meanwhile $meanwhile';
              await world.write(chat, had, start, end);
              model.ask(start, end);
              await world.paste(menu: menu);
              while (model.pastings.isNotEmpty) {
                model.paste(thing);
              }
              stillOpen(what);
            case 'drop':
              final thing = _thing(tc, system, [
                What.files,
                if (!few && !first) What.picture,
                if (!photos && !first) ...[
                  if (world.gtk) What.link,
                  What.nothing,
                  What.tooMany,
                  What.badName,
                ],
              ], few: few);
              final to = first
                  ? chat
                  : draw(sampled([chat, if (world.wide) other, null]));
              what = 'drop $thing on $to';
              await world.drop(
                to == null ? const Offset(3, 3) : tester.getCenter(pane(to)),
                thing,
              );
              model.drop(to, thing);
            case 'choose':
              world.choice =
                  opening != null && step == 0 || slow || draw(booleans())
                  ? _thing(tc, system, const [What.files, What.tooMany])
                  : null;
              if (!chooses) {
                expect(model.mayWrite, isFalse, reason: 'no paperclip');
                break;
              }
              what = 'choose ${world.choice} meanwhile $meanwhile';
              final choosers = world.choosers;
              model.ask(start, end);
              await world.attach(chat);
              expect(world.choosers, choosers + 1, reason: what);
              if (meanwhile == 'twice') model.said = stillChoosing;
              model.chosen(world.choice);
              stillOpen(what);
            case 'type':
              await tester.enterText(composer(chat), 'text $step');
              model.type('text $step');
            case 'chat':
              await show(other);
            case 'right':
              model.readOnly = !model.readOnly;
              core.readOnly = model.readOnly ? 'Not now.' : null;
              core.push();
            case 'answer':
              what = await answer();
            case 'remove':
              final at = draw(integers(min: 0, max: model.waiting.length - 1));
              await _press(tester, byHint('Remove').at(at));
              model.remove(model.waiting[at]);
            case 'leave out':
              final at = draw(integers(min: 0, max: model.reading.length - 1));
              final q = model.reading[at];
              what = 'leave out ${q.add!.name}';
              await _press(
                tester,
                byHint(RegExp('^Leave out '), skipOffstage: false).at(at),
              );
              model.leaveOut(q);
              leftOut++;
            case 'remove twin':
              final at = model.waiting.indexWhere(model.hasTwin);
              await _press(tester, byHint('Remove').at(at));
              model.remove(model.waiting[at]);
            case 'remove exchanged':
              final at = model.waiting.indexWhere(model.exchanges);
              await _press(tester, byHint('Remove').at(at));
              model.remove(model.waiting[at]);
            case 'exchange':
              final able = [
                for (final w in model.waiting)
                  if (w.known && !model.exchanges(w)) w,
              ];
              final w = draw(sampled(able));
              final (_, label) = w.shown(busy: false);
              final same = [
                for (final other in able)
                  if (other.shown(busy: false).$2 == label) other,
              ];
              what = 'exchange $label ${w.name}';
              await _press(
                tester,
                find
                    .descendant(
                      of: find.byType(MessageFile),
                      matching: find.text(label!),
                    )
                    .at(same.indexOf(w)),
              );
              model.exchange(w);
            case 'send':
              store.dispatch(Submit(chat, nowMs: _now));
              if (model.canSend) {
                model.send();
              } else {
                what = 'send held back';
                heldBack = true;
                heldBackTwins++;
              }
            case 'decide':
              final send = draw(booleans());
              what = 'decide $send';
              final label = send ? 'Send the original' : 'Leave out';
              await _press(tester, find.text(label).last);
              model.decide(
                model.undecided.lastWhere((a) => a.chat == model.active),
                send: send,
              );
          }
          await tester.pumpAndSettle();
          world.check('$system step $step: $what');
          if (meanwhile == 'gone') {
            final copies = model.putAside[chat];
            expect(
              store.state.chat(chat) != null,
              copies != null,
              reason: what,
            );
            if (copies != null) {
              // The answer belongs to the closed chat. Read it there.
              await show(chat);
              await tester.pumpAndSettle();
              final saved = store.state.conv(chat).otherDrafts;
              expect(saved.map((d) => d.text), copies, reason: what);
              world.check('$system step $step: reopened after $what');
            }
          }
          // The other steps need both chats.
          if (meanwhile == 'withdrawn' || meanwhile == 'gone') break;
          checkSent(what);
          // Often the core has answered before the person goes on.
          if (deed != 'answer' &&
              core.open.isNotEmpty &&
              deed != 'remove twin' &&
              !(outruns && deed.contains('exchange')) &&
              !(leaves && step == 0) &&
              !(early && step < 2) &&
              (photos && deed != 'exchange' || draw(booleans()))) {
            while (core.open.isNotEmpty) {
              what = await answer();
              await tester.pumpAndSettle();
              world.check('$system step $step: $what');
            }
          }
        }
      } finally {
        FileSelectorPlatform.instance = before;
        messenger.setMockMethodCallHandler(desktopPaths, null);
        await tester.pumpWidget(const SizedBox());
        store.dispose();
        debugDefaultTargetPlatformOverride = null;
      }
    }

    await checkProperty(history, testCases: 120);
    // Drawn freely, any of these may be missing in a run.
    for (final opening in [...openings, 'twins', 'outrun', 'leave out']) {
      await checkProperty((tc) => history(tc, opening: opening), testCases: 3);
    }
    expect(readOnTheWay, greaterThan(0));
    expect(cameBack, greaterThan(0));
    expect(heldBackTwins, greaterThan(0));
    expect(refusedGone, greaterThan(0));
    expect(leftOut, greaterThan(0));
    expect(during.values, everyElement(greaterThan(0)), reason: '$during');
  });

  group('a drop that takes time', () {
    final mac = TargetPlatformVariant.only(TargetPlatform.macOS);
    const reading = 'Reading dropped file…';
    const file = NamedFile(hash: 'note', size: 5, name: 'note.txt');
    final bytes = Uint8List.fromList([1, 2, 3, 4, 5]);

    Future<Store> open(WidgetTester tester, PictureCore core) async {
      core.chats = [
        generalChannel,
        Chat(id: _b, name: '#garden', kind: 'channel', encrypted: true),
      ];
      final store = await pumpApp(tester, key: core, core: core);
      core.push();
      store.dispatch(const SelectChat(_a));
      await tester.pumpAndSettle();
      return store;
    }

    Future<Object?> call(WidgetTester tester, MethodCall method) async {
      final reply = await tester.binding.defaultBinaryMessenger
          .handlePlatformMessage(
            desktopPaths.name,
            desktopPaths.codec.encodeMethodCall(method),
            null,
          );
      return desktopPaths.codec.decodeEnvelope(reply!);
    }

    Future<int> start(WidgetTester tester) async {
      expect(find.text(reading), findsNothing);
      final at = tester.getCenter(pane(_a));
      final id = await call(tester, MethodCall('startDrop', [at.dx, at.dy]));
      if (id is! int) fail('Expected a drop number, got $id');
      await tester.pump();
      expect(composer(_a), findsOneWidget);
      expect(
        find.descendant(
          of: find.byType(ComposerBar),
          matching: find.text(reading),
        ),
        findsOneWidget,
      );
      return id;
    }

    Future<void> finish(
      WidgetTester tester,
      int id, {
      bool failed = false,
    }) async {
      await call(
        tester,
        MethodCall('finishDrop', [
          id,
          [
            if (!failed) [file.name, bytes],
          ],
        ]),
      );
      await tester.pumpAndSettle();
    }

    testWidgets('outside a chat there is no drop to finish', (tester) async {
      final core = PictureCore();
      await open(tester, core);
      const outside = MethodCall('startDrop', [3.0, 3.0]);
      expect(await call(tester, outside), isNull);
      await tester.pumpAndSettle();
      expect(find.text(reading), findsNothing);
      expect(core.asked, isEmpty);
    }, variant: mac);

    testWidgets('only the original draft takes the file, once', (tester) async {
      final core = PictureCore();
      final store = await open(tester, core);
      final id = await start(tester);
      await finish(tester, id + 1);
      expect(core.asked, isEmpty);
      expect(find.byType(SnackBar), findsNothing);
      expect(find.text(reading), findsOneWidget);

      store.dispatch(SelectChat(_b));
      await tester.pumpAndSettle();
      expect(find.text(reading), findsNothing);
      await finish(tester, id);
      expect(store.state.activeChat, _b);
      final command = core.asked.single;
      expect(command.op, 'add_picture');
      expect(command.args['chat'], _a);
      expect(command.args['name'], file.name);
      expect(command.args['bytes'], bytes);
      core.answer(waits: core.wait(command, file));
      await tester.pumpAndSettle();
      expect(composer(_b), findsOneWidget);
      expect(find.byType(MessageFile), findsNothing);

      store.dispatch(const SelectChat(_a));
      await tester.pumpAndSettle();
      expect(find.text(reading), findsNothing);
      expect(tester.widget<MessageFile>(find.byType(MessageFile)).named, file);
      await finish(tester, id);
      expect(core.asked, hasLength(1));
      expect(find.byType(SnackBar), findsNothing);
    }, variant: mac);

    testWidgets('a failed drop cannot later succeed', (tester) async {
      final core = PictureCore();
      await open(tester, core);
      final id = await start(tester);
      await finish(tester, id, failed: true);
      expect(find.text(reading), findsNothing);
      expect(find.text(cannotBeSent), findsOneWidget);
      await finish(tester, id);
      expect(core.asked, isEmpty);
      expect(find.text(cannotBeSent), findsOneWidget);
    }, variant: mac);

    for (final edit in [false, true]) {
      final action = edit ? 'an edit begins' : 'the draft is sent';
      testWidgets('refused after $action', (tester) async {
        final item = '0' * 64;
        final core = PictureCore()
          ..holdsMessages = true
          ..rows = [
            Row(
              id: 'row-1',
              chat: _a,
              author: localMember,
              text: 'said',
              status: 'sent',
              eventId: item,
            ),
          ];
        final store = await open(tester, core);
        await tester.enterText(composer(_a), 'mine');
        await tester.pumpAndSettle();
        final id = await start(tester);
        if (edit) {
          store.dispatch(EditPost(_a, item));
          expect(store.state.conv(_a).editing?.msg, item);
        } else {
          store.dispatch(Submit(_a, nowMs: _now));
          expect(core.open.single.$1.op, 'submit');
          core.answer();
        }
        await tester.pumpAndSettle();
        await finish(tester, id);
        expect(core.asked, isEmpty);
        expect(find.text(reading), findsNothing);
        expect(find.text(otherMessage), findsOneWidget);
        expect(store.state.conv(_a).draft, edit ? 'mine' : '');
      }, variant: mac);
    }

    testWidgets('the chat has gone', (tester) async {
      final core = PictureCore();
      final store = await open(tester, core);
      final id = await start(tester);
      store.dispatch(SelectChat(_b));
      await tester.pumpAndSettle();
      store.dispatch(const CloseItem(_a));
      core.chats = [core.chats.last];
      core.push();
      await tester.pumpAndSettle();
      expect(store.state.chat(_a), isNull);
      await finish(tester, id);
      expect(core.asked, isEmpty);
      expect(store.state.activeChat, _b);
      expect(find.text(goneMeanwhile), findsOneWidget);
    }, variant: mac);

    testWidgets('a replacement window ignores the old drop', (tester) async {
      final old = PictureCore();
      await open(tester, old);
      final late = await start(tester);
      // A new profile can have a chat with the very same id.
      final next = PictureCore();
      await open(tester, next);
      final id = await start(tester);
      await finish(tester, late);
      expect(old.asked, isEmpty);
      expect(next.asked, isEmpty);
      expect(find.text(reading), findsOneWidget);
      await finish(tester, id);
      expect(next.asked.single.args['chat'], _a);
      expect(find.text(reading), findsNothing);
    }, variant: mac);
  });

  // The rules of the table for the message field, with a text that is being
  // edited in it. How each system hands things over is drawn above.
  testWidgets('pasting, dropping and choosing at an open edit', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.linux;
    const held = 'Save or cancel this edit first.';
    const text = Thing(What.text, text: 'words');
    const files = Thing(What.files, names: ['/home/ada/a.png']);
    const picture = Thing(What.picture, names: ['']);
    final item = '0' * 64;
    final messenger = tester.binding.defaultBinaryMessenger;
    final core = PictureCore()
      ..rows = [
        Row(
          id: 'row-1',
          chat: _a,
          author: localMember,
          text: 'said',
          status: 'sent',
          eventId: item,
        ),
      ];
    final store = await pumpApp(tester, core: core, disposeAtEnd: false);
    final world = _World(
      tester,
      TargetPlatform.linux,
      store,
      core,
      ChooseModel(_a, at: ''),
    );
    messenger.setMockMethodCallHandler(desktopPaths, world.answer);
    messenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async => switch (call.method) {
        'Clipboard.getData' when world.clipboard.text != null => {
          'text': world.clipboard.text,
        },
        _ => null,
      },
    );
    try {
      core.push();
      store.dispatch(const SelectChat(_a));
      await tester.pumpAndSettle();
      Conv conv() => store.state.conv(_a);
      for (final editing in [true, false]) {
        for (final (thing, menu) in [
          (text, false),
          (text, true),
          (files, false),
          (picture, false),
        ]) {
          for (final meanwhile in [
            'nothing',
            'search',
            'type',
            'turns',
            // The same message is in the field again, and takes it.
            if (editing) 'again',
          ]) {
            final after = '$thing, edit $editing, menu $menu, then $meanwhile';
            final asked = core.asked.length;
            // As a person begins: the draft, then the edit above it.
            store.dispatch(const DraftChanged(_a, 'mine', 4, 4));
            if (editing) store.dispatch(EditPost(_a, item));
            await tester.pumpAndSettle();
            await tester.showKeyboard(composer(_a));
            world
              ..clipboard = thing
              ..meanwhile = switch (meanwhile) {
                'search' => () async => store.dispatch(const FindInChat(_a)),
                'type' => () => world.write(
                  _a,
                  editing ? 'said!' : 'mine!',
                  5,
                  5,
                ),
                'turns' => () async => store.dispatch(
                  editing ? const CancelEdit(_a) : EditPost(_a, item),
                ),
                'again' => () async {
                  store
                    ..dispatch(const CancelEdit(_a))
                    ..dispatch(EditPost(_a, item));
                },
                _ => null,
              };
            await world.paste(menu: menu);
            final edits = editing != (meanwhile == 'turns');
            final typed = meanwhile == 'type' ? '!' : '';
            final taken = meanwhile != 'turns';
            final pasted = taken && thing == text ? 'words' : '';
            // What is pasted stands where it began, before what was typed.
            expect(
              conv().editing?.draft.text,
              edits ? 'said${editing ? '$pasted$typed' : ''}' : null,
              reason: after,
            );
            expect(
              conv().draft,
              editing ? 'mine' : 'mine$pasted$typed',
              reason: after,
            );
            expect(
              core.asked.length - asked,
              taken && !editing && thing != text ? 1 : 0,
              reason: after,
            );
            if (meanwhile == 'search') {
              expect(store.state.finding, isNotNull, reason: after);
              store.dispatch(const Escape());
              await tester.pumpAndSettle();
            }
            expect(
              find.text(held),
              taken && editing && thing != text ? findsOneWidget : findsNothing,
              reason: after,
            );
            expect(
              find.text(otherMessage),
              taken ? findsNothing : findsOneWidget,
              reason: after,
            );
            // The next one begins with nothing said and nothing asked.
            store.dispatch(const CancelEdit(_a));
            while (core.open.isNotEmpty) {
              core.answer(error: folder);
            }
            store.dispatch(const FilesRefused(_a, '', afterwards: true));
            await tester.pumpAndSettle();
          }
        }
      }
      // The chooser is refused before the person has looked for a file.
      store.dispatch(EditPost(_a, item));
      await tester.pumpAndSettle();
      await world.attach(_a);
      expect(world.choosers, 0);
      expect(find.text(held), findsOneWidget);
      store.dispatch(const CancelEdit(_a));
      store.dispatch(EditPost(_a, item));
      await tester.pumpAndSettle();
      expect(find.text(held), findsNothing);
      final asked = core.asked.length;
      await world.drop(tester.getCenter(pane(_a)), files);
      expect(core.asked.length, asked);
      expect(find.text(held), findsOneWidget);
      // The core has not answered yet whether the new text is saved.
      const saving =
          'Nothing was taken while the edit was being saved. Try again.';
      for (final loose in [false, true]) {
        store
          ..dispatch(const CancelEdit(_a))
          ..dispatch(EditPost(_a, item))
          ..dispatch(DraftChanged(_a, 'new $loose', 8, 8, edit: item))
          ..dispatch(const Submit(_a));
        expect(conv().editing?.sent, isNotNull);
        addSelection(store, _a, [
          loose ? ['', Uint8List(1)] : '/home/ada/a.png',
        ]);
        await tester.pumpAndSettle();
        expect(core.asked.length, asked);
        expect(find.text(saving), findsOneWidget);
        store.dispatch(const FilesRefused(_a, '', afterwards: true));
        await tester.pumpAndSettle();
      }
      expect(conv().editing, isNull);
      // A photo chosen before the edit began belongs to the draft, also when
      // the question about its original is answered during the edit.
      await world.drop(tester.getCenter(pane(_a)), files);
      core.answer(placeDataStays: true);
      await tester.pumpAndSettle();
      store.dispatch(EditPost(_a, item));
      await tester.pumpAndSettle();
      await _press(tester, find.text('Send the original'));
      final command = core.asked.last;
      expect(command.args['original'], isTrue);
      const photo = NamedFile(hash: 'photo', size: 5, name: 'a.png');
      core.answer(waits: core.wait(command, photo));
      await tester.pumpAndSettle();
      expect(conv().editing?.draft.text, 'said');
      expect(find.byType(MessageFile), findsNothing);
      store.dispatch(const CancelEdit(_a));
      await tester.pumpAndSettle();
      expect(tester.widget<MessageFile>(find.byType(MessageFile)).named, photo);
    } finally {
      messenger.setMockMethodCallHandler(desktopPaths, null);
      await tester.pumpWidget(const SizedBox());
      store.dispose();
      debugDefaultTargetPlatformOverride = null;
    }
  });
}
