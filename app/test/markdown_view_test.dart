// A document as it reads on screen: what is shown, what a tap reports,
// and that any text at any width can be shown at all.

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/markdown.dart';
import 'package:lalia/core/notes.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/markdown_view.dart';
import 'package:lalia/ui/theme.dart';

import 'markdown_test.dart' show document, weekend;
import 'support/hegel.dart';
import 'support/fonts.dart';

/// Shows [source] in a window of [size] and collects what is reported.
Future<({List<Splice> edits, List<Uri> links, List<String> docs})> show(
  WidgetTester tester,
  String source, {
  Size size = const Size(800, 1400),
  bool editable = true,
}) async {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = size;
  addTearDown(tester.view.reset);
  final heard = (edits: <Splice>[], links: <Uri>[], docs: <String>[]);
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: MarkdownView(
          source: source,
          id: 'plan',
          onEdit: editable ? heard.edits.add : null,
          onLink: heard.links.add,
          onDoc: heard.docs.add,
        ),
      ),
    ),
  );
  return heard;
}

Finder check(String source, int n) => find.bySemanticsIdentifier(
  ident(
    'md-check',
    'plan',
    '${blocks(source).whereType<CheckItem>().elementAt(n).mark}',
  ),
);

void main() {
  setUpAll(loadPackedFonts);
  testWidgets('escaped slash stays plain beside a multi-digit fraction', (
    tester,
  ) async {
    await show(tester, r'12/15 or 12\/15, `12/15`');
    final paragraph = tester.widget<RichText>(
      find.text('12/15 or 12/15, 12/15', findRichText: true),
    );
    final shaped = <String>[];
    paragraph.text.visitChildren((span) {
      if (span.style?.fontFeatures?.contains(
            const FontFeature.enable('frac'),
          ) ==
          true) {
        shaped.add(span.toPlainText());
      }
      return true;
    });
    expect(shaped, [if (Lalia.privateFonts) '12/15']);
  });

  testWidgets('soft wraps join but explicit Markdown breaks start a line', (
    tester,
  ) async {
    await show(tester, 'Ari —\n  driving  \r\n  Sol\\\nRae\\\\\nLee');
    expect(
      find.text('Ari — driving\nSol\nRae\\ Lee', findRichText: true),
      findsOneWidget,
    );
  });

  testWidgets('a document shows its headings, table and checkboxes', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    await show(tester, weekend);
    expect(tester.takeException(), isNull);
    expect(find.bySemanticsIdentifier('md:plan'), findsOneWidget);
    for (final text in [
      'Cabin weekend',
      'Three days by the lake, 14–16 June',
      'Food & supplies',
      'Still deciding',
      'Day',
      'Driver',
      'Friday',
      'Saturday',
      'Sunday',
      'Hike to the falls',
      'Christy',
      'Firewood',
      'Who brings the canoe',
    ]) {
      expect(find.text(text, findRichText: true), findsOneWidget, reason: text);
    }
    expect(find.byType(Table), findsOneWidget);
    expect(find.byType(Checkbox), findsNWidgets(4));
    expect(
      [
        for (final box in tester.widgetList<Checkbox>(find.byType(Checkbox)))
          box.value,
      ],
      [true, false, false, true],
    );
    expect(
      tester.getSemantics(check(weekend, 1)),
      isSemantics(
        label: 'Coffee for eight',
        isChecked: false,
        isEnabled: true,
        hasTapAction: true,
      ),
    );
    expect(
      tester.getSemantics(find.text('Forest at dusk', findRichText: true)),
      isSemantics(
        isLink: true,
        isFocusable: true,
        isEnabled: true,
        hasTapAction: true,
      ),
    );
    handle.dispose();
  });

  testWidgets('tapping a checkbox reports the edit that ticks it', (
    tester,
  ) async {
    final heard = await show(tester, weekend);
    await tester.tap(check(weekend, 1));
    final ticked = heard.edits.single.apply(weekend);
    expect(ticked, weekend.replaceFirst('- [ ] Coffee', '- [x] Coffee'));
    expect(
      [
        for (final b in blocks(ticked))
          if (b is CheckItem) b.checked,
      ],
      [true, true, false, true],
    );
    // The view shows what it is given: nothing changes until it is told.
    await tester.pump();
    expect(tester.widget<Checkbox>(find.byType(Checkbox).at(1)).value, isFalse);
  });

  testWidgets('with nowhere to send edits the checkboxes only show', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final heard = await show(tester, weekend, editable: false);
    for (final box in tester.widgetList<Checkbox>(find.byType(Checkbox))) {
      expect(box.onChanged, isNull);
    }
    expect(
      tester.getSemantics(check(weekend, 1)),
      isSemantics(isEnabled: false, hasTapAction: false),
    );
    await tester.tap(check(weekend, 1));
    expect(heard.edits, isEmpty);
    handle.dispose();
  });

  testWidgets('a link is written as large as the words around it at any '
      'text size', (tester) async {
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    for (final scale in const [0.8, 1.0, 1.3, 2.0, 3.0]) {
      tester.platformDispatcher.textScaleFactorTestValue = scale;
      await show(tester, 'see [aaaa](https://example.org/) there\n\naaaa\n');
      await tester.pump();
      final both = find.text('aaaa', findRichText: true);
      expect(both, findsNWidgets(2));
      expect(
        tester.getRect(both.first).height,
        moreOrLessEquals(tester.getRect(both.last).height, epsilon: 1),
        reason: 'scale $scale',
      );
    }
  });

  testWidgets('a link reports where it goes and opens nothing', (tester) async {
    final heard = await show(tester, weekend);
    await tester.tap(find.text('Forest at dusk', findRichText: true));
    expect(heard.links, [Uri.parse('https://films.example/forest-at-dusk')]);
    expect(heard.docs, isEmpty);
    await tester.tap(find.text('packing list', findRichText: true));
    expect(heard.docs, ['packing list']);
    expect(heard.links, hasLength(1));
    expect(heard.edits, isEmpty);
  });

  testWidgets('links expose only actions the reader can take', (tester) async {
    final handle = tester.ensureSemantics();
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: MarkdownView(
            source: '[web](https://example.org) and [doc](lalia:doc/plan)',
            id: 'plan',
            onLink: (_) {},
          ),
        ),
      ),
    );
    for (final label in ['web', 'doc']) {
      expect(
        tester.getSemantics(find.text(label, findRichText: true)),
        isSemantics(
          label: label,
          isLink: true,
          isEnabled: label == 'web',
          hasTapAction: label == 'web',
        ),
      );
    }
    handle.dispose();
  });

  testWidgets('a link can be reached and chosen from the keyboard', (
    tester,
  ) async {
    final heard = await show(tester, 'Read [the plan](lalia:doc/a%3Ab) first');
    // The first stop is the text as a whole, for selecting in.
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(heard.docs, ['a:b']);
  });

  testWidgets('an address that is neither web nor document is only text', (
    tester,
  ) async {
    const source =
        'Try [this](javascript:alert(1)) or [that](file:///etc/passwd)\n';
    final heard = await show(tester, source);
    expect(find.byType(InkWell), findsNothing);
    final shown = find.text(source.trimRight(), findRichText: true);
    expect(shown, findsOneWidget);
    await tester.tapAt(tester.getTopLeft(shown) + const Offset(70, 8));
    await tester.tapAt(tester.getTopLeft(shown) + const Offset(480, 8));
    await tester.pump(kDoubleTapTimeout);
    expect(heard.links, isEmpty);
    expect(heard.docs, isEmpty);
    expect(heard.edits, isEmpty);
  });

  testWidgets('a table wider than the view scrolls sideways', (tester) async {
    const source =
        '| one | two | three | four |\n|---|---|---|---|\n'
        '| a long cell | another long cell | [w](http://x.test) | `d` |\n';
    await show(tester, source, size: const Size(240, 600));
    expect(tester.takeException(), isNull);
    final table = find.byType(Table);
    expect(tester.getSize(table).width, greaterThan(240));
    final scroll = find.ancestor(
      of: table,
      matching: find.byType(SingleChildScrollView),
    );
    expect(tester.getSize(scroll).width, lessThanOrEqualTo(240));
    final before = tester.getTopLeft(find.text('one', findRichText: true)).dx;
    await tester.drag(scroll, const Offset(-100, 0));
    await tester.pump();
    expect(
      tester.getTopLeft(find.text('one', findRichText: true)).dx,
      lessThan(before - 50),
    );
  });

  testWidgets('a table too large for a grid is shown as it was written', (
    tester,
  ) async {
    // Small on the page, enormous as a grid: a thousand columns by
    // three thousand rows of one cell.
    final wide = '${'|a' * 1000}|\n${'|-' * 1000}|\n${'|last\n' * 3000}';
    expect(wide.length, lessThan(16 * 1024 * 2));
    await show(tester, wide);
    expect(tester.takeException(), isNull);
    expect(find.byType(Table), findsNothing);
    expect(find.textContaining('|last'), findsOneWidget);

    // Just inside the limit it is a grid, just outside it is not.
    String grid(int rows) => '|a|b|c|\n|-|-|-|\n${'|x|y|z|\n' * rows}';
    await show(tester, grid(tableCells ~/ 3 - 1));
    expect(find.byType(Table), findsOneWidget);
    await show(tester, grid(tableCells ~/ 3));
    expect(find.byType(Table), findsNothing);
  });

  testWidgets('a row with more cells than columns loses none of them', (
    tester,
  ) async {
    await show(tester, '|a|b|\n|-|-|\n|one|two|extra|\n');
    expect(tester.takeException(), isNull);
    expect(find.byType(Table), findsNothing);
    expect(find.textContaining('extra'), findsOneWidget);
    // A short row is filled out and stays a grid.
    await show(tester, '|a|b|\n|-|-|\n|one|\n');
    expect(find.byType(Table), findsOneWidget);
  });

  testWidgets('deep lists and unbroken lines fit the narrowest view', (
    tester,
  ) async {
    final source = [
      '# ${'Unbroken' * 12}',
      for (var depth = 0; depth < 8; depth++) ...[
        '${'  ' * depth}123456789. ${'word ' * 6}',
        '${'  ' * depth}- [ ] ${'unbroken' * 8}',
        '${'  ' * depth}- [link ${'x' * 60}](https://example.org/)',
      ],
      '> ${'quoted' * 20}',
      '```',
      'code ' * 40,
      '```',
      '|${'cell' * 30}|b|',
      '|-|-|',
    ].join('\n');
    await show(tester, source, size: const Size(240, 20000));
    expect(tester.takeException(), isNull);
    expect(find.byType(Checkbox), findsNWidgets(8));
    expect(find.byType(Table), findsOneWidget);
  });

  testWidgets('any text shows at any width without error', (tester) async {
    var run = 0;
    await checkProperty((tc) async {
      final source = document(tc);
      for (final width in const [240.0, 600.0, 1600.0]) {
        await show(tester, source, size: Size(width, 700));
        expect(
          tester.takeException(),
          isNull,
          reason: 'run ${run++} at $width: ${source.codeUnits}',
        );
      }
    }, testCases: 30);
  });
}
