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
import 'package:lalia/ui/desktop_files.dart' show desktopPaths, stillChoosing;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/message_file.dart';
import 'package:lalia/ui/model.dart';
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
      [for (var i = 0; i < rows.evaluate().length; i++) _texts(rows.at(i))],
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
        find.byType(Text, skipOffstage: false),
      ))
        if ((t.data ?? '').startsWith('Preparing ')) t.data!,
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
    expect(count('Leave out'), undecided.length, reason: after);
    expect(s.canSubmit(model.active), model.canSend, reason: after);
    if (model.mayWrite) {
      final send = tester.widget<IconButton>(
        find.descendant(
          of: byId(ident('send', model.active)),
          matching: find.byType(IconButton),
        ),
      );
      expect(
        send.tooltip,
        model.hold == null ? isNot(contains('. ')) : endsWith(model.hold!),
        reason: after,
      );
    }
    checkSaid(after);
    expect(
      [
        for (final t in tester.widgetList<Text>(
          find.byType(Text, skipOffstage: false),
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
  testWidgets('choosing, pasting and dropping', (tester) async {
    // The core sends by content, so it could take the copy that goes.
    var heldBackTwins = 0;
    // An exchange is refused after its file was removed.
    var refusedGone = 0;
    // What the person did before the clipboard answered.
    final during = {
      for (final what in const [
        'type',
        'front',
        'within',
        'swap',
        'again',
        'marked',
        'delete',
        'chat',
        'search',
        'dialog',
        'send',
        'right',
        'withdrawn',
        'gone', //
      ])
        what: 0,
    };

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
            sampled(const ['all', 'photos', 'photos', 'slow', 'pastes']),
          ),
          'twins' || 'outrun' => 'photos',
          _ => 'pastes',
        };
        final photos = kind == 'photos', slow = kind == 'slow';
        final pastes = kind == 'pastes';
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
              : draw(integers(min: 0, max: model.open.length - 1));
          final q = model.open[at];
          final (command, _) = core.open[at];
          final w = q.exchange;
          // The text of a message only comes back into an empty field.
          final mayRefuse =
              q.send == null || (model.draft[q.send!.chat] ?? '').isEmpty;
          // What it takes to have the same photo twice, or to meet a refusal
          // for a file that is gone.
          final gone = w != null && !model.all.contains(w);
          final forced = few && !heldBack || outrun && !outran;
          final needed = !forced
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
          model.answer(q, took);
          return what;
        }

        /// What the core was told to send is what the person saw.
        void checkSent(String after) => expect(
          [
            for (final (command, _) in core.open)
              if (command.op == 'submit')
                [
                  command.args['text'],
                  for (final file in command.args['files'] as List? ?? const [])
                    (file as NamedFile).hash,
                ],
          ],
          [
            for (final q in model.open)
              if (q.send case final sent?)
                [sent.text, for (final w in sent.files) w.content],
          ],
          reason: after,
        );

        if (world.wide) {
          store.dispatch(SelectChat(_b, beside: true));
          await tester.pumpAndSettle();
          expect(pane(_b), findsOneWidget);
        }
        expect(store.state.activeChat, model.active, reason: 'at the start');
        final steps = draw(integers(min: photos ? 7 : 1, max: 9));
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
          final first = twins && step < 2 || outruns && step == 0;
          if (first) {
            deed = 'drop';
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
                if (model.canExchange) ...['exchange', if (photos) 'exchange'],
                if (model.canSend) ...['send', 'send'],
                if (model.undecided.any((a) => a.chat == model.active))
                  'decide',
              ]),
            );
          }
          // What the person does before the desktop has answered.
          var typed = false, left = false, twice = false;
          final chat = model.active;
          final other = chat == _a ? _b : _a;
          var meanwhile = 'nothing', had = '';
          var menu = false, start = 0, end = 0;
          if (deed == 'paste') {
            final opens = pastes && opening != null && step == 0;
            if (opens || pastes && draw(booleans())) {
              final text = draw(
                sampled(['ab\u{1F600}cd', if (!opens) '\u{1F600}']),
              );
              await tester.enterText(composer(chat), text);
              model.type(text);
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

            menu = !opens && draw(booleans());
            // A click into the text would put the caret there.
            (start, end) = menu ? (had.length, had.length) : piece();
            if (opens) {
              const marks = {'marked', 'within'};
              (start, end) = (marks.contains(opening) ? 1 : 4, 4);
            }
            final inside = [
              for (final at in places)
                if (start < at && at < end) at,
            ];
            final smile = had.indexOf('\u{1F600}');
            // These histories end with a chat that is withdrawn.
            meanwhile = opens
                ? (opening == 'marked' ? 'type' : opening)
                : pastes && step == steps - 1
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
            during.update(meanwhile, (n) => n + 1, ifAbsent: () => 1);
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
                model.beginPaste(start + 1, start + 1);
                await world.pressPaste();
              },
              'delete' => () => world.put(chat, 0, had.length, ''),
              'chat' => () => show(other),
              'search' => () async => store.dispatch(FindInChat(chat)),
              'dialog' => () async => store.dispatch(const OpenSettings()),
              'send' => () async {
                store.dispatch(Submit(chat, nowMs: _now));
                model.send();
              },
              'right' => () async {
                core.readOnly = 'Not now.';
                model.mayWrite = false;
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
                  model.pastings.single.gone = true;
                } else {
                  model.mayWrite = false;
                }
                core.chats = [
                  for (final c in core.chats)
                    if (c.id != chat) c,
                ];
                core.push();
              },
              _ => null,
            };
          } else if (deed == 'choose') {
            switch (draw(integers(min: 0, max: 4))) {
              case 0:
                typed = true;
                world.meanwhile = () async {
                  await tester.enterText(composer(chat), 'typed $step');
                  model.type('typed $step');
                };
              case 1:
              case 4 when slow:
                left = true;
                world.meanwhile = () => show(other);
              case 2:
                world.meanwhile = () async {
                  core.readOnly = 'Not now.';
                  model.mayWrite = false;
                  core.push();
                  await tester.pump();
                };
              case 3:
                twice = true;
                world.meanwhile = () =>
                    clickButton(tester, ident('attach', chat));
            }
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
              model.beginPaste(start, end);
              await world.paste(menu: menu);
              while (model.pastings.isNotEmpty) {
                model.paste(thing);
              }
              if (meanwhile == 'search' || meanwhile == 'dialog') {
                final s = store.state;
                expect(
                  meanwhile == 'search' ? s.finding : s.dialog,
                  isNotNull,
                  reason: '$what closed it',
                );
                store.dispatch(const Escape());
              }
            case 'drop':
              final thing = _thing(tc, system, [
                What.files,
                if (!few && !first) What.picture,
                if (!photos) ...[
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
              world.choice = slow || draw(booleans())
                  ? _thing(tc, system, const [What.files, What.tooMany])
                  : null;
              final button = byId(ident('attach', chat));
              if (button.evaluate().isEmpty) {
                expect(model.mayWrite, isFalse, reason: 'no paperclip');
                world.meanwhile = null;
                typed = left = twice = false;
                break;
              }
              what = 'choose ${world.choice} typed $typed left $left';
              what = '$what twice $twice';
              final choosers = world.choosers;
              await world.attach(chat);
              expect(world.choosers, choosers + 1, reason: what);
              if (twice) model.said = stillChoosing;
              model.chosen(chat, world.choice, stale: left);
            case 'type':
              await tester.enterText(composer(chat), 'text $step');
              model.type('text $step');
            case 'chat':
              await show(other);
            case 'right':
              model.mayWrite = !model.mayWrite;
              core.readOnly = model.mayWrite ? null : 'Not now.';
              core.push();
            case 'answer':
              what = await answer();
            case 'remove':
              final at = draw(integers(min: 0, max: model.waiting.length - 1));
              await _press(tester, find.byTooltip('Remove').at(at));
              model.remove(model.waiting[at]);
            case 'remove twin':
              final at = model.waiting.indexWhere(model.hasTwin);
              await _press(tester, find.byTooltip('Remove').at(at));
              model.remove(model.waiting[at]);
            case 'remove exchanged':
              final at = model.waiting.indexWhere(model.exchanges);
              await _press(tester, find.byTooltip('Remove').at(at));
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
          // The other steps need both chats.
          if (meanwhile == 'withdrawn' || meanwhile == 'gone') break;
          checkSent(what);
          // Often the core has answered before the person goes on.
          if (deed != 'answer' &&
              core.open.isNotEmpty &&
              deed != 'remove twin' &&
              !(outruns && deed.contains('exchange')) &&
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
    for (final opening in [...during.keys, 'twins', 'outrun']) {
      if (opening != 'nothing') {
        await checkProperty(
          (tc) => history(tc, opening: opening),
          testCases: 3,
        );
      }
    }
    expect(heldBackTwins, greaterThan(0));
    expect(refusedGone, greaterThan(0));
    expect(during.values, everyElement(greaterThan(0)), reason: '$during');
  });
}
