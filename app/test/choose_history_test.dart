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
    show booleans, Generator, integers, sampled, TestCase;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/desktop_files.dart' show desktopPaths, stillChoosing;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/message_file.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/choose_model.dart';
import 'support/hegel.dart';
import 'support/files_core.dart';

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
  final FilesCore core;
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
    What.picture || What.textAndPicture => true,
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
    final key = system == TargetPlatform.macOS
        ? LogicalKeyboardKey.metaLeft
        : LogicalKeyboardKey.controlLeft;
    await tester.sendKeyDownEvent(key);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyV);
    await tester.sendKeyUpEvent(key);
  });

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
      t.data ?? '',
  ];

  /// The files that wait and what is said of each.
  void checkWaiting(String after) {
    final rows = find.byType(MessageFile, skipOffstage: false);
    expect(
      [for (var i = 0; i < rows.evaluate().length; i++) _texts(rows.at(i))],
      [
        for (final w in model.waiting) [w.name, '5 B'],
      ],
      reason: after,
    );
  }

  void check(String after) {
    final s = store.state;
    expect(tester.takeException(), isNull, reason: after);
    expect(
      [
        for (final c in core.asked)
          if (c.op.startsWith('add_'))
            (chat: c.args['chat'], name: c.args['path'] ?? c.args['name']),
      ],
      model.asked,
      reason: after,
    );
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
    expect(s.canSubmit(model.active), model.canSend, reason: after);
    final bar = find.descendant(
      of: find.byType(SnackBar),
      matching: find.byType(Text),
    );
    expect(
      [for (final t in tester.widgetList<Text>(bar)) t.data],
      [?model.said],
      reason: after,
    );
    expect(
      [
        for (final t in tester.widgetList<Text>(
          find.byType(Text, skipOffstage: false),
        ))
          if (reasons.contains(t.data) ||
              (t.data?.endsWith(': $folder') ?? false))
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

/// [few]: the same two files come again and again.
Thing _thing(
  TestCase tc,
  TargetPlatform system,
  List<What> whats, {
  bool few = false,
}) {
  final what = tc.draw(sampled(whats));
  final folder = few && system == TargetPlatform.windows
      ? r'C:\'
      : _folder(system, tc);
  final name = few
      ? 'a.png'
      : tc.draw(
          sampled(const [
            'a.png',
            'été 写真.jpg',
            '.hidden',
            'b.c.pdf',
            '100%.txt',
          ]),
        );
  return switch (what) {
    What.files || What.filesAndText => Thing(
      what,
      names: [
        for (var i = tc.draw(integers(min: 1, max: few ? 2 : 3)); i > 0; i--)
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
    What.text || What.textAndPicture || What.link => Thing(
      what,
      text: tc.draw(sampled(const ['words', 'https://example.org/a.png'])),
    ),
    _ => Thing(what),
  };
}

void main() {
  testWidgets('choosing, pasting and dropping', (tester) async {
    await checkProperty((tc) async {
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
      final core = FilesCore()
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
      final model = ChooseModel(_a);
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
        final kind = draw(sampled(const ['all', 'photos', 'slow']));
        final photos = kind == 'photos', slow = kind == 'slow';

        /// The core answers one of its questions, not always the oldest.
        Future<String> answer() async {
          final at = draw(integers(min: 0, max: model.open.length - 1));
          final q = model.open[at];
          final (command, _) = core.open[at];
          // The text of a message only comes back into an empty field.
          final mayRefuse =
              q.send == null || (model.draft[q.send!.chat] ?? '').isEmpty;
          final refuses =
              mayRefuse && draw(sampled(const [true, false, false]));
          var what = 'answer $at ${command.op}${refuses ? ' refused' : ''}';
          if (q.add case final add? when !refuses) {
            core.wait(
              command,
              NamedFile(hash: add.name, size: 5, name: shownName(add.name)),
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
            // The app says the first in the line that it has for messages.
            error: !refuses
                ? null
                : q.send != null
                ? 'The disk is full.'
                : folder,
          );
          model.answer(q, refuses: refuses);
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
                [sent.text, for (final w in sent.files) w.source],
          ],
          reason: after,
        );

        if (world.wide) {
          store.dispatch(SelectChat(_b, beside: true));
          await tester.pumpAndSettle();
          expect(pane(_b), findsOneWidget);
        }
        expect(store.state.activeChat, model.active, reason: 'at the start');
        final steps = draw(integers(min: photos ? 5 : 1, max: 8));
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
          final deed = draw(
            sampled([
              'paste',
              if (photos)
                if (model.waiting.isNotEmpty) ...['remove', 'remove'],
              if (!slow) 'drop',
              if (!photos) ...['choose', 'choose', 'right'],
              // Without it there is not much to do.
              if (!model.mayWrite) ...['right', 'right', 'right', 'right'],
              if (kind == 'all') ...['paste', 'drop', 'type', 'chat'],
              if (core.open.isNotEmpty) ...['answer', 'answer', 'answer'],
              if (model.waiting.isNotEmpty) 'remove',
              if (model.canSend) ...['send', 'send'],
            ]),
          );
          // What the person does before the desktop has answered.
          var typed = false, left = false, twice = false;
          final chat = model.active;
          final other = chat == _a ? _b : _a;
          if (deed == 'paste' || deed == 'choose') {
            switch (draw(integers(min: 0, max: photos ? 7 : 4))) {
              case 0:
                typed = true;
                world.meanwhile = () async {
                  await tester.enterText(composer(chat), 'typed $step');
                  model.type('typed $step');
                };
              case 1:
                left = true;
                world.meanwhile = () => show(other);
              case 2:
                world.meanwhile = () async {
                  core.readOnly = 'Not now.';
                  model.mayWrite = false;
                  core.push();
                  await tester.pump();
                };
              case 3 when deed == 'choose':
                twice = true;
                world.meanwhile = () =>
                    clickButton(tester, ident('attach', chat));
            }
          }
          var what = deed;
          switch (deed) {
            case 'paste':
              final menu = draw(booleans());
              final thing = _thing(
                tc,
                system,
                photos ? const [What.files] : What.values,
                few: photos,
              );
              world.clipboard = thing;
              what = 'paste $thing menu $menu typed $typed left $left';
              await world.paste(menu: menu);
              model.paste(thing, menu: menu, stale: typed || left);
            case 'drop':
              final thing = _thing(tc, system, [
                What.files,
                What.picture,
                if (!photos) ...[
                  if (world.gtk) What.link,
                  What.nothing,
                  What.tooMany,
                  What.badName,
                ],
              ], few: photos);
              final to = draw(sampled([chat, if (world.wide) other, null]));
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
            case 'send':
              store.dispatch(Submit(chat, nowMs: _now));
              model.send();
          }
          await tester.pumpAndSettle();
          world.check('$system step $step: $what');
          checkSent(what);
          // Often the core has answered before the person goes on. Photos wait
          // soon, but one can still be on its way out when others are sent.
          if (deed != 'answer' &&
              core.open.isNotEmpty &&
              (photos
                  ? deed != 'remove' && deed != 'send'
                  : draw(booleans()))) {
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
    }, testCases: 120);
  });
}
