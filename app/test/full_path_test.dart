// What counts as a full path in the style of each system, and the form in
// which one is typed or chosen.
import 'dart:async';

import 'package:file_selector_platform_interface/file_selector_platform_interface.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show Generator, integers, lists, sampled;
import 'package:lalia/ui/desktop_files.dart'
    show PathChoice, choosePath, desktopPaths, stillChoosing;
import 'package:lalia/ui/file_view.dart' show PathAsk;
import 'package:lalia/ui/path.dart';
import 'package:lalia/ui/store.dart';

import 'support/hegel.dart';
import 'support/player.dart' show Staged;

class _Chooser extends FileSelectorPlatform {
  _Chooser(this.ask);
  final Future<String?> Function() ask;

  @override
  Future<String?> getDirectoryPathWithOptions(FileDialogOptions options) =>
      ask();
}

void main() {
  test('a full path is taken as it is in the style of its system, and '
      'everything else is refused', () async {
    await checkProperty((tc) {
      T draw<T>(Generator<T> g) => tc.draw(g);
      final windows = draw(sampled(const [true, false]));
      final sign = windows ? r'\' : '/';
      final root = draw(
        sampled(
          windows
              ? const [
                  r'C:\',
                  r'z:\',
                  r'\\nas\Bilder é\',
                  r'\\NAS\b\',
                  r'\\10.0.0.2\d$\',
                ]
              : const ['/', '/home/ada/', '/Volumes/My disk/'],
        ),
      );
      final names = draw(lists(pathComponents, minSize: 1, maxSize: 4));
      // Every name ends in a letter, so only what is put in below is bad.
      final parts = [for (final name in names) '${name.replaceAll('?', '')}x'];
      // Names that only look like a device are good.
      parts[0] = draw(
        sampled([parts[0], 'nullx', 'Console', 'COM10', 'a.nul']),
      );
      final good = '$root${parts.join(sign)}';

      String? problem(String path, {bool folder = false}) =>
          pathProblem(path, folder: folder, windows: windows);
      expect(problem(good), isNull, reason: good);
      expect(problem(good, folder: true), isNull, reason: good);
      expect(problem('$good$sign', folder: true), isNull, reason: good);
      expect(problem('$good$sign'), contains('folder'), reason: good);
      expect(problem(root, folder: true), isNull, reason: root);
      // The name of a computer has no large letters in an address.
      expect(
        fileAddress(good).toFilePath(windows: windows),
        good.replaceFirst(r'\\NAS', r'\\nas'),
      );
      expect(joinPath(splitPath(good).$1, splitPath(good).$2), good);
      expect(joinPath(root, parts.join(sign)), good);
      expect(splitPath(good).$2, parts.last);
      expect(lastName('$good$sign'), parts.last);

      // The style of the other system is no full path here.
      expect(
        pathProblem(good, folder: true, windows: !windows),
        isNotNull,
        reason: good,
      );

      final at = draw(integers(min: 0, max: parts.length - 1));
      final part = parts[at];
      final bad = [
        '',
        '.',
        '..',
        if (windows) ...[
          for (final c in ['<', '>', ':', '"', '|', '?', '*', '/', '\x01'])
            '$part${c}x',
          '$part.',
          '$part ',
          for (final device in ['nul', 'CON', 'Com1', 'LPT9', r'conin$']) ...[
            device,
            '$device.txt',
            '$device .a.b',
          ],
        ],
      ];
      // An empty name in front of a folder of Linux makes a double slash.
      final other = [...parts]..[at] = draw(sampled(bad));
      final wrong = '$root${other.join(sign)}';
      if (at < parts.length - 1 || other[at] != '') {
        for (final folder in const [false, true]) {
          expect(problem(wrong, folder: folder), isNotNull, reason: wrong);
        }
      }
      final start = draw(
        sampled(
          windows
              ? const ['', 'C:', '~', r'\', r'\\', r'\\.\pipe\', r'\\?\C:\']
              : const ['', '~', '~/', './', ' /', 'file:///'],
        ),
      );
      final from = '$start${parts.last}';
      for (final folder in const [false, true]) {
        expect(problem(from, folder: folder), isNotNull, reason: from);
      }
    }, testCases: 600);
  });

  testWidgets('a path is typed or chosen, and only the path in the field '
      'is taken', (tester) async {
    await checkProperty((tc) async {
      T draw<T>(Generator<T> g) => tc.draw(g);
      debugDefaultTargetPlatformOverride = draw(
        sampled(const [
          TargetPlatform.linux,
          TargetPlatform.windows,
          TargetPlatform.macOS,
        ]),
      );
      final windows =
          debugDefaultTargetPlatformOverride == TargetPlatform.windows;
      final messenger = tester.binding.defaultBinaryMessenger;
      final before = FileSelectorPlatform.instance;
      Completer<String?>? asked;
      var opened = 0;
      Future<String?> ask() {
        opened++;
        return (asked = Completer()).future;
      }

      messenger.setMockMethodCallHandler(desktopPaths, (_) => ask());
      FileSelectorPlatform.instance = _Chooser(ask);
      final store = Store(Staged(), clientId: 't');

      // The model: the text in the field, and what was confirmed.
      var field = '', asks = 0;
      final taken = <String>[], confirmed = <String>[];
      var shown = '';
      // Typed since the dialog opened. What is chosen then is not taken.
      var typed = false;
      // What they chose was no good, so the path before it is not taken.
      var refused = false;
      // Another place of the app asks for a path too, as the folder to restore
      // from does: only one of them has the dialog.
      var own = true;
      String? elsewhere;
      try {
        await tester.pumpWidget(
          MaterialApp(
            home: Scaffold(
              body: StatefulBuilder(
                builder: (context, setState) => ListenableBuilder(
                  listenable: store,
                  builder: (context, _) => PathAsk(
                    store: store,
                    choice: PathChoice.folder,
                    kind: 'ask',
                    about: 'About',
                    path: shown,
                    hint: pathHint('folder'),
                    shown: 'Takes',
                    go: 'Take it',
                    onChanged: (path) => setState(() => shown = path),
                    onConfirm: () => taken.add(shown),
                  ),
                ),
              ),
            ),
          ),
        );
        String path(int n, {required bool good}) => windows
            ? (good ? 'D:\\Musik $n' : 'Musik $n')
            : (good ? '/mnt/big $n' : 'big $n');
        final trail = <String>['$debugDefaultTargetPlatformOverride'];
        for (var n = draw(integers(min: 1, max: 12)); n > 0; n--) {
          final step = draw(
            sampled([
              'type', 'type bad', 'press', 'elsewhere', //
              if (asked == null) ...['browse', 'browse'] else 'browse',
              if (asked != null) ...[
                'good', 'cancel', 'fault', 'bad name', 'broken', 'no dialog', //
              ],
            ]),
          );
          trail.add(step);
          final open = asked;
          switch (step) {
            case 'type' || 'type bad':
              typed = true;
              refused = false;
              field = path(n, good: step == 'type');
              await tester.enterText(find.byType(TextField), field);
            case 'browse':
              if (open == null) {
                asks++;
                typed = false;
                own = true;
              }
              await tester.tap(
                find.text('Browse folders…'),
                warnIfMissed: false,
              );
            case 'elsewhere':
              if (open == null) {
                asks++;
                own = false;
              }
              elsewhere = 'waits';
              unawaited(
                choosePath(
                  tester.element(find.byType(PathAsk)),
                  store.state,
                  store.dispatch,
                  PathChoice.folder,
                ).then(
                  (path) => elsewhere = path,
                  onError: (_) => elsewhere = null,
                ),
              );
              await tester.pumpAndSettle();
              if (open != null) expect(elsewhere, isNull);
              expect(
                find.descendant(
                  of: find.byType(SnackBar),
                  matching: find.text(stillChoosing),
                ),
                open == null ? findsNothing : findsOneWidget,
              );
              ScaffoldMessenger.of(
                tester.element(find.byType(PathAsk)),
              ).clearSnackBars();
            case 'press':
              await tester.tap(find.text('Take it'), warnIfMissed: false);
              if (open == null &&
                  !refused &&
                  field.contains(RegExp(r'^(/|D:)'))) {
                confirmed.add(field);
              }
            default:
              asked = null;
              switch (step) {
                case 'good':
                  final chosen = path(100 + n, good: true);
                  open!.complete(chosen);
                  if (own && !typed) {
                    field = chosen;
                    refused = false;
                  }
                case 'cancel':
                  open!.complete(null);
                case 'fault':
                  open!.completeError(PlatformException(code: 'path'));
                  if (own && !typed) refused = true;
                case 'bad name':
                  open!.complete('${path(100 + n, good: true)}\nx');
                  if (own && !typed) refused = true;
                case 'broken':
                  open!.completeError(PlatformException(code: 'other'));
                case 'no dialog':
                  open!.completeError(MissingPluginException());
              }
          }
          await tester.pumpAndSettle();
          final after = trail.join(', ');
          expect(tester.takeException(), isNull, reason: after);
          expect(opened, asks, reason: after);
          expect(taken, confirmed, reason: after);
          expect(shown, field, reason: after);
          expect(
            tester.widget<TextField>(find.byType(TextField)).controller!.text,
            field,
            reason: after,
          );
          // Whoever cannot press the button reads why.
          final able =
              asked == null && !refused && field.contains(RegExp(r'^(/|D:)'));
          expect(
            tester
                .widget<TextButton>(find.widgetWithText(TextButton, 'Take it'))
                .enabled,
            able,
            reason: after,
          );
          if (!able) {
            expect(
              find.bySemanticsIdentifier('ask-problem'),
              findsOneWidget,
              reason: after,
            );
          }
        }
      } finally {
        messenger.setMockMethodCallHandler(desktopPaths, null);
        FileSelectorPlatform.instance = before;
        await tester.pumpWidget(const SizedBox());
        store.dispose();
        debugDefaultTargetPlatformOverride = null;
      }
    }, testCases: 100);
  });
}
