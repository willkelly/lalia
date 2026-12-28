import 'package:flutter/widgets.dart' show Rect, Size, ValueKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb/api/extension_window.dart';
import 'package:lalia/core/frb/frb_generated.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'extension_adapter.dart' show ExtensionBridge;
import 'support/app.dart';
import 'support/quiet_bridge.dart';

void main() {
  for (final width in [320.0, 1280.0]) {
    testWidgets('marks leave all three messages in place at $width', (
      tester,
    ) async {
      final bridge = ExtensionBridge()
        ..outside = const OutsideDto(
          name: 'Mira',
          writerId: '42',
          program: false,
          stickers: [],
          files: 0,
        )
        ..show(1);
      bridge.rows.addAll([
        quietMessage(2, 'film', mine: false),
        quietMessage(3, 'A film tonight?\n' * 4, mine: false),
      ]);
      RustLib.initMock(api: bridge);
      addTearDown(RustLib.dispose);
      final core = await FrbCore.openLocal(dataDir: 'unused');
      final store = await pumpApp(
        tester,
        size: Size(width, 800),
        core: core,
        disposeAtEnd: false,
      );
      try {
        await _check(tester, width, store, bridge);
      } finally {
        // Drain the mock frame stream within the widget test's clock.
        await store.close();
        await core.close();
      }
    });
  }
}

Future<void> _check(
  WidgetTester tester,
  double width,
  Store store,
  ExtensionBridge bridge,
) async {
  await tester.pumpAndSettle();
  final rows = store.state.core.rows;
  expect(rows, hasLength(3));
  expect(rows.first.outside?.name, 'Mira');
  const copy = ExtensionCopyDto(
    name: 'cinema',
    publisher: 'Mira',
    digest: 'checked',
    bytes: 42,
  );
  const label = 'Marked by cinema';
  final marks = find.byTooltip(label);
  expect(marks, findsNothing);
  expect(find.bySemanticsLabel(label), findsNothing);
  final lines = [for (final row in rows) byId(ident('msg', row.chat, row.id))];
  Finder body(Finder line) => find.descendant(
    of: line,
    matching: find.byKey(const ValueKey('message-body')),
  );
  List<(Rect, Rect)> bounds() => [
    for (final line in lines)
      (tester.getRect(line), tester.getRect(body(line))),
  ];

  // The author shares the body column only when stacked above the text.
  final author = find.byTooltip(store.state.memberName(rows.last.author));
  expect(find.descendant(of: lines.last, matching: author), findsOneWidget);
  expect(
    find.descendant(of: body(lines.last), matching: author),
    width == 320 ? findsOneWidget : findsNothing,
  );
  final before = bounds();
  bridge
    ..omitRows = true
    ..extensionRun = ExtensionRunDto(
      instance: BigInt.one,
      copy: copy,
      choices: ExtensionChoicesDto(channel: quietChat, read: true, mark: true),
      phase: ExtensionPhaseDto.on_,
      marked: [for (final row in bridge.rows) row.id],
    )
    ..news();
  await tester.pumpAndSettle();
  expect(store.extensionRun, isNotNull);
  expect(marks.hitTestable(), findsNWidgets(3));
  expect(find.bySemanticsLabel(label), findsNWidgets(3));
  expect(bounds(), before, reason: 'mark moved a message');
  final stars = [for (var i = 0; i < 3; i++) tester.getRect(marks.at(i))];
  for (final (line, _) in before) {
    final star = stars.singleWhere(
      (r) => r.center.dy >= line.top && r.center.dy < line.bottom,
    );
    expect(star.right, lessThanOrEqualTo(line.left));
  }
  bridge
    ..extensionRun = null
    ..news();
  await tester.pumpAndSettle();
  expect(store.extensionRun, isNull);
  expect(marks, findsNothing);
  expect(find.bySemanticsLabel(label), findsNothing);
  expect(bounds(), before);

  bridge
    ..installed = copy
    ..extensionRun = ExtensionRunDto(
      instance: BigInt.two,
      copy: copy,
      choices: ExtensionChoicesDto(channel: quietChat, read: true, mark: true),
      phase: ExtensionPhaseDto.failed,
      reason: ExtensionStopDto.tooSlow,
      marked: const [],
    )
    ..news();
  await tester.pumpAndSettle();
  store.dispatch(const OpenSettings());
  store.dispatch(const OpenExtensionSettings());
  await tester.pumpAndSettle();
  expect(find.text('cinema was too slow and is off.'), findsOneWidget);
  expect(find.text('Turn on'), findsOneWidget);
  bridge
    ..extensionRun = ExtensionRunDto(
      instance: BigInt.from(3),
      copy: const ExtensionCopyDto(
        name: 'cinema',
        publisher: 'Mira',
        digest: 'different',
        bytes: 42,
      ),
      choices: ExtensionChoicesDto(channel: quietChat, read: true, mark: true),
      phase: ExtensionPhaseDto.on_,
      marked: const [],
    )
    ..news();
  await tester.pumpAndSettle();
  expect(find.text('Installed · On'), findsNothing);
  expect(find.text('Turn off'), findsNothing);
}
