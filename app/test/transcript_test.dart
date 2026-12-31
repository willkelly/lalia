import 'dart:async';
import 'dart:convert' show utf8;
import 'dart:ui' show SemanticsAction;

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart'
    show
        CustomPaint,
        Focus,
        FocusManager,
        FocusNode,
        IconButton,
        Icons,
        InkWell,
        Paint,
        Scrollable,
        ScrollableState,
        Scrollbar,
        Text,
        TextSpan;
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/semantics.dart' show SemanticsNode;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers, sampled;
import 'package:lalia/core/core.dart' show DraftStore, SavedDraft;
import 'package:lalia/core/protocol.dart' show Command, Snapshot;
import 'package:lalia/core/reference_core.dart' show ReferenceCore;
import 'package:lalia/ui/app.dart' show LaliaApp, Shell, leaveChats;
import 'package:lalia/ui/appearance_file.dart';
import 'package:lalia/ui/calendar_time.dart'
    show restOfDay, transcriptDivider, utcOffset;
import 'package:lalia/ui/desktop_files.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart' show Log, clock;
import 'package:lalia/ui/theme.dart' show Look;
import 'package:lalia/ui/theme_file.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/time_zone.dart';

const chat = '#general';

Finder codeIn(String id) => find.descendant(
  of: byId('msg:$chat:$id'),
  matching: find.byWidgetPredicate(
    (w) => w is Text && w.textSpan?.toPlainText().startsWith('Code\n') == true,
  ),
);

TextSpan codeSpan(WidgetTester t, String id) {
  final span = t.widget<Text>(codeIn(id)).textSpan;
  if (span is TextSpan) return span;
  fail('Expected one code paragraph for $id');
}

/// Hold the shell in its closing state until the core refuses to leave.
class _RefusingCore extends ReferenceCore implements DraftStore {
  final answer = Completer<bool>();

  @override
  Future<bool> settled([Future<void> Function()? last]) => answer.future;
  @override
  Future<List<SavedDraft>> loadDrafts() async => [];
  @override
  Future<void> saveDrafts(String chat, List<SavedDraft> drafts) async {}
  @override
  Future<List<int>?> loadSettings() async => null;
  @override
  Future<void> saveSettings(
    List<int> settings, {
    required bool keepOld,
  }) async {}
}

Future<void> drag(WidgetTester t, Offset from, Offset to) async {
  final g = await t.startGesture(from, kind: PointerDeviceKind.mouse);
  await g.moveTo(to);
  await t.pump();
  await g.up();
  await g.removePointer();
  await t.pump();
}

Future<void> copy(WidgetTester t) async {
  await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await t.sendKeyEvent(LogicalKeyboardKey.keyC);
  await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await t.pump();
}

Offset glyph(WidgetTester t, Finder text, int start, [int length = 1]) {
  final p = t.renderObject<RenderParagraph>(text);
  final box = p
      .getBoxesForSelection(
        TextSelection(baseOffset: start, extentOffset: start + length),
      )
      .first
      .toRect();
  return p.localToGlobal(box.center);
}

Future<void> clickAt(WidgetTester t, Offset at) async {
  await t.tapAt(at, kind: PointerDeviceKind.mouse);
  await t.pump(kDoubleTapMinTime);
}

Future<bool> Function(Uri) _recordLaunch(List<Uri> opened) => (uri) async {
  opened.add(uri);
  return true;
};

void main() {
  property(
    'dividers follow local dates in log order across either DST change',
    (tc) {
      const hour = Duration.millisecondsPerHour;
      const day = Duration.millisecondsPerDay;
      final spring = tc.draw(booleans());
      final midnight = spring
          ? DateTime.utc(2026, 3, 8, 5).millisecondsSinceEpoch
          : DateTime.utc(2026, 11, 1, 4).millisecondsSinceEpoch;
      final next = midnight + (spring ? 23 : 25) * hour;
      int offset(int ms) => ms < midnight + 2 * hour
          ? (spring ? -5 : -4) * hour
          : (spring ? -4 : -5) * hour;
      int localDay(int ms) => ms < midnight
          ? -1
          : ms < next
          ? 0
          : 1;
      expect(
        transcriptDivider(null, midnight, offset, now: next - 1),
        startsWith('Today, '),
      );
      expect(
        transcriptDivider(null, midnight, offset, now: next),
        startsWith('Yesterday, '),
      );
      final now = tc.draw(integers(min: midnight, max: next - 1));
      expect(now + restOfDay(now, offset).inMilliseconds, next);
      int? previous;
      for (final current in [
        midnight - 1,
        midnight,
        midnight + 2 * hour - 1,
        midnight + 2 * hour,
        next - 1,
        next,
        midnight,
        for (var i = 0; i < 16; i++)
          tc.draw(integers(min: midnight - day, max: next + day - 1)),
      ]) {
        expect(
          transcriptDivider(previous, current, offset) != null,
          previous == null || localDay(previous) != localDay(current),
        );
        previous = current;
      }
    },
  );

  test(
    'undated and invalid rows break a dated run without inventing a day',
    () {
      final instant = DateTime.utc(2026, 12, 15).millisecondsSinceEpoch;
      int offset(int ms) {
        expect(ms, instant);
        return 0;
      }

      for (final invalid in [null, -8640000000000001, 8640000000000001]) {
        expect(transcriptDivider(instant, invalid, offset), isNull);
        expect(clock(invalid, offset), isEmpty);
        expect(
          transcriptDivider(invalid, instant, offset),
          'Tuesday, 15 December 2026',
        );
      }
    },
  );

  testWidgets('the line above today says yesterday after midnight, also when '
      'the clock was changed or the device slept', (t) async {
    final sent = DateTime.utc(2026, 12, 15, 12).millisecondsSinceEpoch;
    var skipped = 0;
    final start = t.binding.clock.now();
    final store = await pumpApp(
      t,
      calendarOffset: utcOffset,
      wallClock: () =>
          sent +
          skipped +
          t.binding.clock.now().difference(start).inMilliseconds,
    );
    store.dispatch(
      Inject(
        Command.incoming(
          chat: chat,
          id: 'noon',
          author: 'mira',
          text: 'at noon',
          ts: sent,
        ),
      ),
    );
    await t.pump();
    await t.pump();
    expect(find.text('Today, 15 Dec'), findsOneWidget);
    await t.pump(const Duration(hours: 6));
    expect(find.text('Today, 15 Dec'), findsOneWidget);
    // Three hours pass that no timer counts. The window is used again.
    skipped = const Duration(hours: 3).inMilliseconds;
    store.dispatch(const WindowFocusChanged(false));
    store.dispatch(const WindowFocusChanged(true));
    await t.pump(const Duration(hours: 3) - const Duration(seconds: 1));
    expect(find.text('Today, 15 Dec'), findsOneWidget);
    await t.pump(const Duration(seconds: 2));
    await t.pump();
    expect(find.text('Yesterday, 15 Dec'), findsOneWidget);
    expect(find.text('Today, 15 Dec'), findsNothing);
  });

  testWidgets('midnight after exit leaves the closing window alone', (t) async {
    final midnight = DateTime.utc(2026, 12, 15).millisecondsSinceEpoch;
    final start = t.binding.clock.now();
    final store = await pumpApp(
      t,
      disposeAtEnd: false,
      calendarOffset: utcOffset,
      wallClock: () =>
          midnight -
          1000 +
          t.binding.clock.now().difference(start).inMilliseconds,
    );
    expect(store.wallClock(), lessThan(midnight));
    expect(await store.requestExit(), isTrue);
    expect(store.closed, isTrue);
    await t.pump(const Duration(seconds: 1));
    expect(find.byType(Shell), findsOneWidget);
    expect(t.takeException(), isNull);
    final revision = store.zoneRevision;
    store.timeZoneChanged();
    expect(store.zoneRevision, revision);
  });

  testWidgets(
    'zone changes use each instant and replace the wake for midnight',
    (t) async {
      const hour = Duration.millisecondsPerHour;
      final midnight = DateTime.utc(2026, 12, 15).millisecondsSinceEpoch;
      final start = t.binding.clock.now();
      var older = 0, current = 0;
      final store = await pumpApp(
        t,
        calendarOffset: (ms) => ms < midnight ? older : current,
        wallClock: () =>
            midnight +
            23 * hour -
            10000 +
            t.binding.clock.now().difference(start).inMilliseconds,
      );
      for (final (id, ts) in [('early', midnight - 1), ('late', midnight)]) {
        store.dispatch(
          Inject(
            Command.incoming(
              chat: chat,
              id: id,
              author: 'mira',
              text: id,
              ts: ts,
            ),
          ),
        );
      }
      await t.pump();
      await t.pump();
      expect(find.text('Yesterday, 14 Dec'), findsOneWidget);
      expect(find.text('Today, 15 Dec'), findsOneWidget);

      // Today's rules are unchanged; only the earlier row moves.
      older = hour;
      await signalZone(t);
      await signalZone(t);
      await t.pump();
      expect(find.text('00:59'), findsOneWidget);
      expect(find.text('00:00'), findsOneWidget);
      expect(find.text('Yesterday, 14 Dec'), findsNothing);
      expect(find.text('Today, 15 Dec'), findsOneWidget);
      older = -hour;
      await signalZone(t);
      older = 0;
      await signalZone(t);
      await t.pump();
      expect(find.text('23:59'), findsOneWidget);
      expect(find.text('Yesterday, 14 Dec'), findsOneWidget);

      store.dispatch(const WindowFocusChanged(false));
      await t.pump();
      older = hour; // No notice while the window was away.
      store.dispatch(const WindowFocusChanged(true));
      await t.pump();
      expect(find.text('00:59'), findsOneWidget);
      expect(find.text('Yesterday, 14 Dec'), findsNothing);

      current = hour;
      await signalZone(t);
      await t.pump();
      expect(find.text('01:00'), findsOneWidget);
      await t.pump(const Duration(seconds: 9));
      expect(find.text('Today, 15 Dec'), findsOneWidget);
      await t.pump(const Duration(seconds: 1));
      await t.pump();
      expect(find.text('Yesterday, 15 Dec'), findsOneWidget);
      expect(find.text('Today, 15 Dec'), findsNothing);
      expect(find.text('early'), findsOneWidget);
      expect(find.text('late'), findsOneWidget);
    },
    variant: zonePlatforms,
  );

  testWidgets(
    'a refused close rereads the zone and only the new shell gets later calls',
    (t) async {
      final core = _RefusingCore();
      final noon = DateTime.utc(2026, 12, 15, 12).millisecondsSinceEpoch;
      var offset = 0;
      final old = await pumpApp(
        t,
        core: core,
        calendarOffset: (_) => offset,
        wallClock: () => noon,
      );
      final incoming = Inject(
        Command.incoming(
          chat: chat,
          id: 'noon',
          author: 'mira',
          text: 'at noon',
          ts: noon,
        ),
      );
      old.dispatch(incoming);
      await t.pumpAndSettle();
      expect(find.text('12:00'), findsOneWidget);
      final leaving = leaveChats(
        old,
        'Leave',
        () => fail('Close should have been refused'),
        restart: 'Restart',
      );
      await t.pump();
      offset = Duration.millisecondsPerHour;
      await signalZone(t);
      expect(old.zoneRevision, 0);
      core.answer.complete(false);
      await t.pumpAndSettle();
      await leaving;
      expect(find.text('13:00'), findsOneWidget);

      final live = await pumpApp(
        t,
        calendarOffset: (_) => offset,
        wallClock: () => noon,
      );
      live.dispatch(incoming);
      await t.pumpAndSettle();
      expect(find.text('13:00'), findsOneWidget);
      offset = 0;
      await signalZone(t);
      await t.pump();
      expect(find.text('12:00'), findsOneWidget);
      expect(find.text('13:00'), findsNothing);
      expect(old.zoneRevision, 0);
      expect(live.zoneRevision, 1);
    },
    variant: zonePlatforms,
  );

  testWidgets(
    'a composer mouse selection owns PRIMARY until its draft changes',
    (t) async {
      await pumpApp(t);
      String? primary;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(desktopPaths, (
        call,
      ) async {
        expect(call.method, anyOf('setPrimary', 'clearPrimary'));
        primary = call.arguments;
        return null;
      });
      await t.enterText(composer(chat), 'draft selection');
      await t.pumpAndSettle();
      final rect = t.getRect(composer(chat));
      final g = await t.startGesture(
        rect.centerLeft + const Offset(1, 0),
        kind: PointerDeviceKind.mouse,
      );
      await g.moveTo(rect.centerRight - const Offset(1, 0));
      await t.pump();
      expect(primary, isNull);
      await g.up();
      await t.pump();
      expect(primary, 'draft selection');
      await t.enterText(composer(chat), 'other');
      await t.pump();
      expect(primary, isNull);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'only mouse selection claims a draft and a file nick cannot copy a hidden body',
    (t) async {
      final store = await pumpApp(t);
      const dev = '#dev';
      store.dispatch(const SelectChat(dev));
      store.dispatch(
        Inject(Command.fileOffer(filename: 'sea otter.zip', ts: 2)),
      );
      await t.pumpAndSettle();
      String? primary;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(desktopPaths, (
        call,
      ) async {
        expect(call.method, anyOf('setPrimary', 'clearPrimary'));
        primary = call.arguments;
        return null;
      });
      await t.enterText(composer(dev), 'private draft');
      await t.pumpAndSettle();
      final rect = t.getRect(composer(dev));
      final start = rect.centerLeft + const Offset(1, 0);
      final end = rect.centerRight - const Offset(1, 0);
      await drag(t, start, end);
      expect(primary, 'private draft');
      await clickAt(t, end);
      expect(primary, isNull);
      await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await t.sendKeyEvent(LogicalKeyboardKey.keyA);
      await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await t.pump();
      expect(
        store.state.conv(dev).selBase,
        isNot(store.state.conv(dev).selExtent),
      );
      expect(primary, isNull);
      final nick = glyph(t, find.text('<mira>').last, 2);
      await clickAt(t, nick);
      await clickAt(t, nick);
      expect(primary, 'mira');
      await clickAt(t, nick);
      expect(primary, isNull);
      await t.pump(kDoubleTapTimeout);
      await clickAt(t, nick);
      await clickAt(t, nick);
      expect(primary, 'mira');
      await drag(t, start, end);
      expect(primary, 'private draft');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'independent clicks open links; touch and keyboard never wait for a mouse click',
    (t) async {
      final opened = <Uri>[];
      final store = await pumpApp(t, launch: _recordLaunch(opened));
      const url = 'https://example.org/article';
      say(store, chat, 'first', url);
      say(store, chat, 'second', url);
      await t.pumpAndSettle();
      final first = textIn('msg:$chat:first', url);
      final point = glyph(t, first, 5);
      await clickAt(t, point);
      await clickAt(t, point + const Offset(8, 0));
      await clickAt(t, glyph(t, textIn('msg:$chat:second', url), 5));
      expect(opened, isEmpty);
      await t.pump(kDoubleTapTimeout);
      expect(opened, List.filled(3, Uri.parse(url)));
      opened.clear();
      await t.tap(first);
      await t.pump();
      expect(opened, [Uri.parse(url)]);
      Focus.of(t.element(first)).requestFocus();
      await t.pump();
      await t.sendKeyEvent(LogicalKeyboardKey.enter);
      await t.pump();
      expect(opened, List.filled(2, Uri.parse(url)));
      await t.pumpAndSettle();
    },
  );

  testWidgets(
    'a named link is spoken and focused once but each word opens it',
    (t) async {
      final opened = <Uri>[];
      final store = await pumpApp(t, launch: _recordLaunch(opened));
      String? copied;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copied = call.arguments['text'];
          }
          return null;
        },
      );
      const label = 'Northern river trail';
      const url = 'https://example.org/map';
      const id = 'msg:$chat:web';
      say(store, chat, 'web', 'See [$label]($url) ||directions||');
      await t.pumpAndSettle();
      final spoken = <String>[];
      final links = <String>[];
      bool visit(SemanticsNode node) {
        final data = node.getSemanticsData();
        spoken.addAll([data.label, data.value, data.hint, data.tooltip]);
        if (data.flagsCollection.isLink) {
          expect(data.hasAction(SemanticsAction.tap), isTrue);
          links.add(data.label);
        }
        node.visitChildren(visit);
        return true;
      }

      visit(t.getSemantics(byId(id)));
      expect(links.single, stringContainsInOrder([label, url]));
      final speech = spoken.join('\n');
      for (final word in [...label.split(' '), url]) {
        expect(word.allMatches(speech), hasLength(1), reason: word);
      }
      final first = Focus.of(t.element(textIn(id, 'Northern')));
      final next = Focus.of(t.element(textIn(id, ' Spoiler ')));
      next.requestFocus();
      await t.pump();
      await chord(t, LogicalKeyboardKey.tab, shift: true);
      expect(first.hasPrimaryFocus, isTrue);
      await chord(t, LogicalKeyboardKey.enter);
      expect(opened, [Uri.parse(url)]);
      await chord(t, LogicalKeyboardKey.tab);
      expect(next.hasPrimaryFocus, isTrue);

      final last = textIn(id, 'trail');
      await t.tap(last);
      await t.pump();
      expect(opened, List.filled(2, Uri.parse(url)));
      final mouse = await t.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer();
      await mouse.moveTo(t.getCenter(last));
      await t.pumpAndSettle();
      expect(find.text(url), findsOneWidget);
      await mouse.removePointer();
      await t.tap(
        last,
        kind: PointerDeviceKind.mouse,
        buttons: kSecondaryButton,
      );
      await t.pumpAndSettle();
      expect(copied, url);
      expect(opened, hasLength(2));
      opened.clear();
      final point = glyph(t, last, 2);
      await clickAt(t, point);
      expect(opened, isEmpty);
      await t.pump(kDoubleTapTimeout);
      expect(opened, [Uri.parse(url)]);
      await clickAt(t, point);
      await clickAt(t, point);
      await copy(t);
      expect(copied, 'trail');
      await t.pump(kDoubleTapTimeout);
      expect(opened, [Uri.parse(url)]);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  const article = 'https://example.org/article';
  for (final (change, held, replacement) in const [
    ('deletion', false, null),
    ('edit', false, 'different $article'),
    ('an address change during a press', true, '[read more]($article/new)'),
  ]) {
    testWidgets('pending link is cancelled by $change', (t) async {
      final opened = <Uri>[];
      final store = await pumpApp(t, launch: _recordLaunch(opened));
      say(store, chat, 'web', held ? '[read more]($article)' : article);
      await t.pumpAndSettle();
      final word = textIn('msg:$chat:web', held ? 'more' : article);
      final press = await t.startGesture(
        glyph(t, word, 2),
        kind: PointerDeviceKind.mouse,
      );
      if (!held) await press.up();
      final core = store.state.core;
      store.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ...core.toJson(),
            'rev': core.rev + 1,
            'rows': [
              for (final row in core.rows)
                if (row.id != 'web')
                  row.toJson()
                else if (replacement != null)
                  {...row.toJson(), 'text': replacement},
            ],
          }),
        ),
      );
      await t.pump();
      if (held) {
        expect(
          find.ancestor(of: word, matching: byHint('$article/new')),
          findsOneWidget,
        );
        await press.up();
      }
      await press.removePointer();
      await t.pump(kDoubleTapTimeout);
      expect(opened, isEmpty);
      expect(
        byId('msg:$chat:web'),
        replacement == null ? findsNothing : findsOneWidget,
      );
    });
  }

  testWidgets(
    'mouse link waits for a single click; double selects a word and triple the body',
    (t) async {
      final launched = <Uri>[];
      final store = await pumpApp(t, launch: _recordLaunch(launched));
      String? primary;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(desktopPaths, (
        call,
      ) async {
        expect(call.method, anyOf('setPrimary', 'clearPrimary'));
        primary = call.arguments;
        return null;
      });
      const url = 'https://example.org/planet';
      const body = 'see $url for more\n\nsecond paragraph';
      say(store, chat, 'web', body);
      await t.pumpAndSettle();
      final link = glyph(
        t,
        textIn('msg:$chat:web', url),
        url.indexOf('planet') + 2,
      );
      await clickAt(t, link);
      expect(launched, isEmpty);
      await t.pump(kDoubleTapTimeout);
      expect(launched, [Uri.parse(url)]);
      launched.clear();
      await clickAt(t, link);
      await clickAt(t, link);
      expect(primary, 'planet');
      await clickAt(t, link);
      expect(primary, body);
      await t.pump(kDoubleTapTimeout);
      expect(launched, isEmpty);
      final nick = glyph(t, find.text('<mira>'), 2);
      await clickAt(t, nick);
      await clickAt(t, nick);
      expect(primary, 'mira');
      await t.pump(kDoubleTapTimeout);
      await clickAt(t, nick);
      expect(primary, isNull);
      await t.pump(kDoubleTapTimeout);
      await clickAt(t, link);
      store.dispatch(const SelectChat('#dev'));
      await t.pumpAndSettle();
      await t.pump(kDoubleTapTimeout);
      expect(launched, isEmpty);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('a relative sign changes while its reader is idle', (t) async {
    final start = t.binding.clock.now();
    var zone = 0;
    final store = await pumpApp(
      t,
      calendarOffset: (_) => zone,
      wallClock: () => t.binding.clock.now().difference(start).inMilliseconds,
    );
    say(store, chat, 'soon', '<t:2:R>');
    say(store, chat, 'local', '<t:3600:T>');
    final core = store.state.core;
    store.dispatch(
      CoreSnapshot(
        Snapshot.fromJson({
          ...core.toJson(),
          'rev': core.rev + 1,
          'rows': [
            for (final row in core.rows)
              {
                ...row.toJson(),
                'outside': {
                  'name': 'Ada',
                  'program': false,
                  'files': 0,
                  'stickers': <String>[],
                },
              },
          ],
        }),
      ),
    );
    await t.pump();
    expect(find.text('in 2 seconds'), findsOneWidget);
    expect(find.text('01:00:00'), findsOneWidget);
    zone = Duration.millisecondsPerHour;
    await signalZone(t);
    await t.pump();
    expect(find.text('02:00:00'), findsOneWidget);
    expect(find.text('in 2 seconds'), findsOneWidget);
    await t.pump(const Duration(seconds: 2));
    expect(find.text('now'), findsOneWidget);
    await t.pump(const Duration(seconds: 1));
    expect(find.text('1 second ago'), findsOneWidget);
  });

  testWidgets(
    'code inks change with the theme and only a complete block gets colour',
    (t) async {
      final store = await pumpApp(t, size: const Size(900, 920));
      const raw = 'final\tx = 42; // note\n"hi"\t👩🏾‍💻 á שלום';
      const drawn = 'final   x = 42; // note\n"hi"    👩🏾‍💻 á שלום';
      say(store, chat, 'plain', '```none\n$raw\n```');
      say(store, chat, 'shown', '```dart\n$raw\n```\n');
      say(store, chat, 'cluster', '```dart\nfinal x = "a"\u0301;\n```');
      say(store, chat, 'split', '||hidden ```dart\nsecret ||final a = 2;\n```');
      say(store, chat, 'whole', '||```dart\nfinal x = 42;\n```||');
      await t.pumpAndSettle();
      expect(codeSpan(t, 'plain').children, isNull);
      expect(codeSpan(t, 'cluster').children, isNull);
      expect(codeSpan(t, 'split').children, isNull);
      expect(codeSpan(t, 'split').toPlainText(), 'Code\nfinal a = 2;');
      expect(codeIn('whole'), findsNothing);
      for (final show in [true, false, true]) {
        await t.tap(byId('spoiler:$chat:whole:0'));
        await t.pumpAndSettle();
        if (show) {
          expect(codeSpan(t, 'whole').children, isNotEmpty);
        } else {
          expect(codeIn('whole'), findsNothing);
        }
      }
      final app = t.widget<LaliaApp>(find.byType(LaliaApp));
      final mono = SharedTheme.read(
        AppearanceFile.read(
          'mono.lalia-theme',
          utf8.encode(
            '{"name":"Mono","names":["#ffffff"],"colours":{"text":"#ffffff",'
            '"textFaint":"#ffffff","accent":"#ffffff","warning":"#ffffff",'
            '"danger":"#ffffff","dmNumber":"#ffffff"}}',
          ),
        ),
      ).look;
      for (final look in [Look.standard, Look.light, mono]) {
        await t.pumpWidget(LaliaApp(key: app.key, store: store, look: look));
        await t.pumpAndSettle();
        final span = codeSpan(t, 'shown');
        expect(span.toPlainText(includeSemanticsLabels: false), drawn);
        expect(span.toPlainText(), 'Code\n$raw');
        expect(t.getSemantics(codeIn('shown')).label, contains('Code\n$raw'));
        expect(
          [
            for (final child in span.children!)
              (
                child.toPlainText(includeSemanticsLabels: false),
                child.style?.color,
              ),
          ],
          [
            ('final', look.nameColour(0)),
            ('   x = ', look.text),
            ('42', look.warning),
            ('; ', look.text),
            ('// note', look.textFaint),
            ('\n', look.text),
            ('"hi"', look.accent),
            ('    👩🏾‍💻 á שלום', look.text),
          ],
        );
        final a = t.renderObject<RenderParagraph>(codeIn('shown'));
        final b = t.renderObject<RenderParagraph>(codeIn('plain'));
        expect(a.size, b.size);
        for (var i = 0; i < drawn.length; i++) {
          final range = TextSelection(baseOffset: i, extentOffset: i + 1);
          final boxes = a.getBoxesForSelection(range);
          expect(boxes, b.getBoxesForSelection(range), reason: 'place $i');
          for (final box in boxes) {
            final at = box.toRect().center;
            expect(a.getPositionForOffset(at), b.getPositionForOffset(at));
          }
        }
      }
    },
  );

  testWidgets('the entire mirrored message counts towards the code limit', (
    t,
  ) async {
    final store = await pumpApp(t);
    const blocks = '```js\nconst a = 2;\n```\n```rust\nlet x = 3;\n```';
    say(store, chat, 'mirror', blocks);
    await t.pumpAndSettle();
    for (final n in [16383, 16384, 16385]) {
      final core = store.state.core;
      store.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ...core.toJson(),
            'rev': core.rev + 1,
            'rows': [
              for (final r in core.rows)
                {
                  ...r.toJson(),
                  if (r.id == 'mirror') ...{
                    'text': blocks + '\n' * (n - blocks.length),
                    'outside': {
                      'name': 'Bee',
                      'program': false,
                      'files': 0,
                      'stickers': <String>[],
                    },
                  },
                },
            ],
          }),
        ),
      );
      await t.pumpAndSettle();
      final texts = t.widgetList<Text>(codeIn('mirror')).toList();
      expect(texts, hasLength(2));
      for (final text in texts) {
        final span = text.textSpan;
        if (span is! TextSpan) fail('Missing code paragraph');
        expect(span.children, n <= 16384 ? isNotEmpty : isNull);
      }
    }
  });

  testWidgets(
    'editing only the fence word replaces the colours and preserves width',
    (t) async {
      final store = await pumpApp(t);
      final body = 'final x = 42; // ${'a' * 200}';
      say(store, chat, 'edit', '```dart\n$body\n```');
      await t.pumpAndSettle();
      final row = byId('msg:$chat:edit');
      final block = find.descendant(of: row, matching: find.byType(Scrollable));
      double extent() =>
          t.state<ScrollableState>(block).position.maxScrollExtent;
      final width = extent();
      final height = t.getSize(row).height;
      expect(width, greaterThan(0));
      expect(codeSpan(t, 'edit').children, isNotEmpty);
      for (final tag in ['none', 'dart']) {
        final core = store.state.core;
        store.dispatch(
          CoreSnapshot(
            Snapshot.fromJson({
              ...core.toJson(),
              'rev': core.rev + 1,
              'rows': [
                for (final r in core.rows)
                  {
                    ...r.toJson(),
                    if (r.id == 'edit') 'text': '```$tag\n$body\n```',
                  },
              ],
            }),
          ),
        );
        await t.pumpAndSettle();
        expect(
          codeSpan(t, 'edit').children,
          tag == 'dart' ? isNotEmpty : isNull,
        );
        expect(extent(), width);
        expect(t.getSize(row).height, height);
      }
    },
  );

  testWidgets(
    'code keeps tabs and lines when selected, and its menu keeps the marks',
    (t) async {
      final store = await pumpApp(t);
      String? copied;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copied = call.arguments['text'];
          }
          return null;
        },
      );
      const code = '1\ttrain\nnext line';
      const body = 'begin `inline` ```dart\n$code\n```\n';
      say(store, chat, 'code', body);
      await t.pumpAndSettle();
      final block = find.descendant(
        of: byId('msg:$chat:code'),
        matching: find.byWidgetPredicate(
          (w) =>
              w is Text &&
              w.textSpan?.toPlainText(includeSemanticsLabels: false) ==
                  '1       train\nnext line',
        ),
      );
      expect(block, findsOneWidget);
      await t.tap(block);
      await t.pump();
      await t.tap(byHint('Copy'));
      await t.pumpAndSettle();
      expect(copied, code);
      final word = glyph(t, block, 10);
      await clickAt(t, word);
      await clickAt(t, word);
      await copy(t);
      expect(copied, 'train');
      await t.pump(kDoubleTapTimeout);
      final paragraph = t.renderObject<RenderParagraph>(block);
      Offset edge(int at, bool after) {
        final box = paragraph
            .getBoxesForSelection(
              TextSelection(baseOffset: at, extentOffset: at + 1),
            )
            .single
            .toRect();
        return paragraph.localToGlobal(
          after
              ? box.centerRight - const Offset(1, 0)
              : box.centerLeft + const Offset(1, 0),
        );
      }

      final a = edge(0, false);
      final b = edge(17, true);
      for (final (from, to) in [(a, b), (b, a)]) {
        await drag(t, from, to);
        await copy(t);
        expect(copied, '1\ttrain\nnext');
      }
      await t.tap(byId('actions:$chat:code'));
      await t.pumpAndSettle();
      await t.tap(find.text('Copy text'));
      await t.pumpAndSettle();
      expect(copied, body);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'Copy code overlays the corner and yields to selection',
    (t) async {
      final store = await pumpApp(t);
      String? copied;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copied = call.arguments['text'];
          }
          return null;
        },
      );
      final code = '${'0123456789' * 20}\nend\t ';
      say(store, chat, 'code', '```\n$code\n```');
      await t.pumpAndSettle();
      final row = byId('msg:$chat:code');
      Finder inside(Finder f) => find.descendant(of: row, matching: f);
      final viewport = inside(find.byType(Scrollable));
      final bounds = t.getRect(viewport);
      final bar = inside(find.byType(Scrollbar));
      final first = t.getRect(row);
      final icon = inside(find.byIcon(Icons.copy));
      final button = inside(byHint('Copy'));
      expect(t.getSize(bar).width, bounds.width);
      expect(button.hitTestable(), findsNothing);
      final semantics = t.getSemantics(find.bySemanticsLabel('Copy code'));
      expect(
        semantics.getSemanticsData().hasAction(SemanticsAction.tap),
        isTrue,
      );
      final mouse = await t.createGesture(kind: PointerDeviceKind.mouse);
      final left = bounds.topLeft + const Offset(1, 10);
      final right = bounds.topRight + const Offset(-10, 10);
      await mouse.addPointer(location: left);
      await mouse.moveTo(right);
      await t.pumpAndSettle();
      expect(button.hitTestable(), findsOneWidget);
      expect(t.getRect(button).contains(right), isTrue);
      expect(t.getRect(row), first);
      expect(t.getRect(viewport), bounds);
      await mouse.down(right);
      await mouse.up();
      await t.pumpAndSettle();
      expect(copied, code);
      expect(inside(find.byIcon(Icons.check)), findsOneWidget);
      await mouse.moveTo(Offset.zero);
      await t.pumpAndSettle();
      expect(icon, findsOneWidget);
      expect(button.hitTestable(), findsNothing);
      final text = inside(
        find.byWidgetPredicate(
          (w) =>
              w is Text &&
              w.textSpan?.toPlainText().startsWith('Code\n') == true,
        ),
      );
      final paragraph = t.renderObject<RenderParagraph>(text);
      final end = paragraph
          .getPositionForOffset(paragraph.globalToLocal(right))
          .offset;
      expect(end, greaterThan(10));
      for (final (from, to) in [(left, right), (right, left)]) {
        copied = null;
        await mouse.moveTo(from);
        await t.pumpAndSettle();
        expect(button.hitTestable(), findsOneWidget);
        await mouse.down(from);
        await mouse.moveTo(to);
        await t.pump();
        expect(button.hitTestable(), findsNothing);
        await mouse.up();
        await t.pumpAndSettle();
        expect(copied, isNull);
        await copy(t);
        expect(copied, code.substring(0, end));
      }
      await mouse.removePointer();
      await t.pumpAndSettle();
      copied = null;
      final seen = <FocusNode?>{};
      while (!Focus.of(t.element(icon)).hasPrimaryFocus) {
        expect(seen.add(FocusManager.instance.primaryFocus), isTrue);
        await t.sendKeyEvent(LogicalKeyboardKey.tab);
        await t.pumpAndSettle();
      }
      expect(button.hitTestable(), findsOneWidget);
      await t.sendKeyEvent(LogicalKeyboardKey.enter);
      await t.pumpAndSettle();
      expect(copied, code);
      expect(inside(find.byIcon(Icons.check)), findsOneWidget);
      await t.sendKeyEvent(LogicalKeyboardKey.tab);
      await t.pumpAndSettle();
      expect(icon, findsOneWidget);
      expect(button.hitTestable(), findsNothing);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('a finger taps code to show Copy, swipes only scroll', (t) async {
    final store = await pumpApp(t);
    String? copied;
    t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') copied = call.arguments['text'];
        return null;
      },
    );
    final code = 'x\t${'a' * 200} ';
    say(store, chat, 'code', '```\n$code\n```');
    say(store, chat, 'second', '```\ny\n```');
    await t.pumpAndSettle();
    Finder inRow(String id, Finder f) =>
        find.descendant(of: byId('msg:$chat:$id'), matching: f);
    final view = inRow('code', find.byType(Scrollable));
    final button = inRow('code', byHint('Copy'));
    final second = inRow('second', byHint('Copy'));
    await t.drag(view, const Offset(-90, 0));
    await t.pumpAndSettle();
    expect(t.state<ScrollableState>(view).position.pixels, greaterThan(0));
    expect(button.hitTestable(), findsNothing);
    await t.longPress(view);
    await t.pumpAndSettle();
    expect(button.hitTestable(), findsNothing);
    await t.tap(view);
    await t.pumpAndSettle();
    expect(button.hitTestable(), findsOneWidget);
    expect(
      t
          .getSize(
            find.descendant(of: button, matching: find.byType(IconButton)),
          )
          .shortestSide,
      greaterThanOrEqualTo(44),
    );
    expect(copied, isNull);
    await t.tap(button);
    await t.pumpAndSettle();
    expect(copied, code);
    expect(inRow('code', find.byIcon(Icons.check)), findsOneWidget);
    await t.tap(inRow('second', find.byType(Scrollable)));
    await t.pumpAndSettle();
    expect(button.hitTestable(), findsNothing);
    expect(second.hitTestable(), findsOneWidget);
    await t.tap(composer(chat));
    await t.pumpAndSettle();
    expect(second.hitTestable(), findsNothing);
    await t.tap(view);
    await t.pumpAndSettle();
    expect(button.hitTestable(), findsOneWidget);
    final mouse = await t.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer();
    await mouse.moveTo(t.getCenter(inRow('second', find.byType(Scrollable))));
    await t.pumpAndSettle();
    expect(button.hitTestable(), findsNothing);
    expect(second.hitTestable(), findsOneWidget);
    await mouse.removePointer();
    await t.pumpAndSettle();
    expect(second.hitTestable(), findsNothing);
  });

  testWidgets(
    'mirrored signs use current names without opening links or spoilers',
    (t) async {
      final store = await pumpApp(
        t,
        calendarOffset: utcOffset,
        wallClock: () => 0,
      );
      String? copied;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copied = call.arguments['text'];
          }
          return null;
        },
      );
      const body = 'hi <@!1> ||<@2>|| `<@1>` <@&2> <a:fox:9> <t:60:R>';
      say(store, chat, 'one', body);
      say(store, chat, 'answer', '<@1>', reply: 'one');
      await t.pumpAndSettle();
      Future<void> show(Map<String, Object?> names) async {
        final core = store.state.core;
        store.dispatch(
          CoreSnapshot(
            Snapshot.fromJson({
              ...core.toJson(),
              'rev': core.rev + 1,
              'writer_names': names,
              'rows': [
                for (final r in core.rows)
                  {
                    ...r.toJson(),
                    if (r.id == 'one')
                      'outside': {
                        'name': 'Bea',
                        'program': false,
                        'files': 0,
                        'stickers': <String>[],
                      },
                  },
              ],
            }),
          ),
        );
        await t.pumpAndSettle();
      }

      const name = '@A||https://example.org/‹#7›';
      const safe = '@A∣∣https://example.org/‹#7›';
      await show({});
      expect(textIn('msg:$chat:one', '@…'), findsOneWidget);
      await show({'1': null});
      expect(textIn('msg:$chat:one', '@someone'), findsOneWidget);
      await show({'1': 'A||https://example.org/\u2069<#7>', '2': 'secret'});
      expect(textIn('msg:$chat:answer', '<@1>'), findsOneWidget);
      expect(
        find.textContaining('hi $name (spoiler) <@1> @role :fox: in 1 minute'),
        findsOneWidget,
      );
      expect(find.textContaining('secret'), findsNothing);
      for (final label in [name, '@role', ':fox:', 'in 1 minute']) {
        final word = textIn('msg:$chat:one', label);
        expect(word, findsOneWidget);
        expect(
          t.widget<Text>(word).style!.color,
          label == name ? Look.standard.accent : Look.standard.text,
        );
        expect(
          find.ancestor(of: word, matching: find.byType(InkWell)),
          findsNothing,
        );
        final point = glyph(t, word, 2);
        await clickAt(t, point);
        await t.pump(kDoubleTapTimeout);
        expect(store.state.activeChat, chat);
      }
      final point = glyph(t, textIn('msg:$chat:one', name), 2);
      await clickAt(t, point);
      await clickAt(t, point);
      await copy(t);
      expect(copied, safe);
      await clickAt(t, point);
      await copy(t);
      expect(copied, body);
      await t.pump(kDoubleTapTimeout);
      await t.tap(byId('spoiler:$chat:one:${'hi <@!1> '.length}'));
      await t.pumpAndSettle();
      expect(find.text('@secret'), findsOneWidget);
      await t.tap(byId('actions:$chat:one'));
      await t.pumpAndSettle();
      await t.tap(find.text('Copy text'));
      await t.pumpAndSettle();
      expect(copied, body);
      expect(store.state.core.rows.first.text, body);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    "a channel's sign reads as the name it has now and opens the channel",
    (t) async {
      final store = await pumpApp(t);
      String? copied;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copied = call.arguments['text'];
          }
          return null;
        },
      );
      const body = 'see <#12> or <#34> and <#56>';
      say(store, chat, 'web', body);
      say(store, chat, 'answer', 'yes', reply: 'web');
      await t.pumpAndSettle();
      Future<void> called(String name) async {
        final core = store.state.core;
        store.dispatch(
          CoreSnapshot(
            Snapshot.fromJson({
              ...core.toJson(),
              'rev': core.rev + 1,
              'chats': [
                for (final c in core.chats)
                  {...c.toJson(), if (c.id == '#dev') 'name': name},
              ],
              'rows': [
                for (final row in core.rows)
                  {
                    ...row.toJson(),
                    if (row.id == 'web')
                      'channels': {'<#12>': '#dev', '<#34>': '#gone'},
                  },
              ],
            }),
          ),
        );
        await t.pumpAndSettle();
      }

      String read(String name) =>
          'see #$name or a channel that is not here and <#56>';
      await called('first');
      expect(textIn('msg:$chat:web', '#first'), findsOneWidget);
      await called('second');
      // The row, the reply to it and the copied text have one name.
      expect(textIn('msg:$chat:web', '#first'), findsNothing);
      final link = glyph(t, textIn('msg:$chat:web', '#second'), 2);
      expect(find.textContaining('↳ mira: ${read('second')}'), findsOneWidget);
      for (final text in ['#second', read('second')]) {
        await clickAt(t, link);
        await clickAt(t, link);
        if (text != '#second') await clickAt(t, link);
        await copy(t);
        expect(copied, text);
        await t.pump(kDoubleTapTimeout);
      }
      expect(store.state.core.rows.first.text, body);

      final gone = textIn('msg:$chat:web', 'a channel that is not here');
      await clickAt(t, glyph(t, gone, 2));
      await t.pump(kDoubleTapTimeout);
      expect(store.state.activeChat, chat);
      await clickAt(t, link);
      await t.pump(kDoubleTapTimeout);
      expect(store.state.activeChat, '#dev');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'a spoiler hides the channel in it, and no name makes or ends a spoiler',
    (t) async {
      final store = await pumpApp(t);
      say(store, chat, 'both', 'see <#12> ||in <#34>||');
      say(store, chat, 'answer', 'yes', reply: 'both');
      final core = store.state.core;
      const names = {chat: 'a||b', '#dev': 'c||d'};
      store.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ...core.toJson(),
            'rev': core.rev + 1,
            'chats': [
              for (final c in core.chats) {...c.toJson(), 'name': ?names[c.id]},
            ],
            'rows': [
              for (final row in core.rows)
                {
                  ...row.toJson(),
                  if (row.id == 'both')
                    'channels': {'<#12>': chat, '<#34>': '#dev'},
                },
            ],
          }),
        ),
      );
      await t.pumpAndSettle();
      final message = byId('msg:$chat:both');
      // All that a screen reader finds in the message.
      String labels() {
        final found = <String>[];
        bool collect(SemanticsNode node) {
          found.addAll([node.label, node.value, node.tooltip]);
          node.visitChildren(collect);
          return true;
        }

        collect(t.getSemantics(message));
        return found.join('\n');
      }

      final hidden = find.descendant(
        of: message,
        matching: find.textContaining('c||d'),
      );
      expect(textIn('msg:$chat:both', '#a||b'), findsOneWidget);
      expect(hidden, findsNothing);
      expect(labels(), allOf(contains('#a||b'), isNot(contains('c||d'))));
      expect(
        find.textContaining('↳ mira: see #a||b (spoiler)'),
        findsOneWidget,
      );

      await t.tap(byId('spoiler:$chat:both:${'see <#12> '.length}'));
      await t.pumpAndSettle();
      expect(labels(), contains('#c||d'));
      expect(store.state.activeChat, chat);
      await clickAt(t, glyph(t, textIn('msg:$chat:both', '#c||d'), 2));
      await t.pump(kDoubleTapTimeout);
      expect(store.state.activeChat, '#dev');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'word and block selection follow Unicode clusters and drag direction',
    (t) async {
      final store = await pumpApp(t, size: const Size(610, 660));
      String? copied;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copied = call.arguments['text'];
          }
          return null;
        },
      );
      var serial = 0;
      Future<void> select(
        String word,
        bool reverse,
        int prefix,
        String end,
      ) async {
        final id = 'word${serial++}';
        final left = 'left ' * prefix;
        final body = '$left$word end\n\nlast line$end';
        say(store, chat, id, body);
        await t.pumpAndSettle();
        final text = find.descendant(
          of: byId('msg:$chat:$id'),
          matching: find.textContaining('last line', findRichText: true),
        );
        // The phrase can wrap between Japanese characters. The centre
        // of its first line box is not necessarily the middle character.
        final a = word == 'こんにちは'
            ? glyph(t, text, left.length + 2)
            : glyph(t, text, left.length, word.length);
        final b = glyph(t, text, body.indexOf('last') + 1);
        await clickAt(t, a);
        await clickAt(t, a);
        await copy(t);
        // Flutter's ICU dictionary may split a Japanese phrase. Use the
        // platform boundary at the central character in that case.
        final start = word == 'こんにちは'
            ? t
                  .renderObject<RenderParagraph>(text)
                  .getWordBoundary(TextPosition(offset: left.length + 2))
            : TextRange(start: left.length, end: left.length + word.length);
        expect(copied, start.textInside(body));
        await clickAt(t, a);
        await copy(t);
        expect(copied, body);
        await t.pump(kDoubleTapTimeout);
        await clickAt(t, reverse ? b : a);
        await drag(t, reverse ? b : a, reverse ? a : b);
        await copy(t);
        expect(copied, body.substring(start.start, body.indexOf(' line')));
      }

      await select('こんにちは', false, 4, '\r\n\n');
      await checkProperty(
        (tc) => select(
          tc.draw(
            sampled([
              'e\u0301clair',
              '👩🏾‍💻',
              '猫',
              'こんにちは',
              '🌱',
              'français',
            ]),
          ),
          tc.draw(booleans()),
          tc.draw(integers(min: 1, max: 6)),
          tc.draw(sampled(['', '\n', '\r\n', '\n\n'])),
        ),
        testCases: 18,
      );
    },
  );

  testWidgets(
    'dragging after the second or third press extends by words or posts',
    (t) async {
      final store = await pumpApp(t);
      String? copied;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copied = call.arguments['text'];
          }
          return null;
        },
      );
      say(store, chat, 'one', 'first small post');
      say(store, chat, 'two', 'second longer post');
      await t.pumpAndSettle();
      final a = glyph(
        t,
        find.text('first small post', findRichText: true).last,
        7,
      );
      final b = glyph(
        t,
        find.text('second longer post', findRichText: true).last,
        9,
      );
      final prefix = '${clock(1)} <mira>';
      for (final (start, end) in [(a, b), (b, a)]) {
        await clickAt(t, start);
        await drag(t, start, end);
        await copy(t);
        expect(copied, '$prefix small post\n$prefix second longer');
        await clickAt(t, start);
        await clickAt(t, start);
        await drag(t, start, end);
        await copy(t);
        expect(copied, '$prefix first small post\n$prefix second longer post');
      }
    },
  );

  testWidgets(
    'successive partial selections keep copying as the same log scrolls',
    (t) async {
      final store = await pumpApp(t, size: const Size(900, 480));
      final writes = <String>[];
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            writes.add(call.arguments['text']);
          }
          return null;
        },
      );
      for (var i = 0; i < 32; i++) {
        final selected = 'part $i https://a.io/';
        final id = 'line$i';
        say(store, chat, id, 'aa $selected zz');
        await t.pumpAndSettle();
        final p = t.renderObject<RenderParagraph>(
          find.descendant(
            of: byId('msg:$chat:$id'),
            matching: find.textContaining('aa ', findRichText: true),
          ),
        );
        final boxes = p.getBoxesForSelection(
          TextSelection(baseOffset: 3, extentOffset: 'aa part $i '.length + 1),
        );
        final a = p.localToGlobal(boxes.first.toRect().centerLeft);
        final b = p.localToGlobal(boxes.last.toRect().centerRight);
        await drag(t, i.isEven ? a : b, i.isEven ? b : a);
        await copy(t);
        expect(writes, hasLength(i + 1));
        expect(writes.last, selected);
      }
    },
  );

  testWidgets(
    'partial selections copy exact graphemes and complete inline links',
    (t) async {
      await checkProperty((tc) async {
        // Each example must replay at the same scroll position with no
        // previous drag, hovered link or active clipboard shortcut.
        final store = await pumpApp(t, key: Object());
        final writes = <String>[];
        t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          SystemChannels.platform,
          (call) async {
            if (call.method == 'Clipboard.setData') {
              writes.add(call.arguments['text']);
            }
            return null;
          },
        );
        const url = 'https://a.io/';
        final cluster = tc.draw(sampled(['👩🏾‍💻', '🌱', 'e\u0301', 'cats']));
        final left = 'a' * tc.draw(integers(min: 1, max: 4));
        final right = 'z' * tc.draw(integers(min: 1, max: 4));
        final link = tc.draw(sampled([url, '[wind and rain]($url)']));
        final first = tc.draw(booleans());
        final inside = first ? '$cluster $link' : '$link $cluster';
        const id = 'part';
        final before = tc.draw(integers(min: 0, max: 24));
        for (var i = 0; i < before; i++) {
          say(store, chat, 'before$i', 'earlier line');
        }
        say(store, chat, id, '$left $inside $right');
        await t.pumpAndSettle();
        final body = find.descendant(
          of: byId('msg:$chat:$id'),
          matching: find.textContaining('$left ', findRichText: true),
        );
        final paragraph = t.renderObject<RenderParagraph>(body);
        // Stop just one word into the link, from either side.
        final at = paragraph.text.toPlainText().indexOf(cluster);
        final start = first ? at : at - 2;
        final boxes = paragraph.getBoxesForSelection(
          TextSelection(
            baseOffset: start,
            extentOffset: start + cluster.length + 2,
          ),
        );
        final a = paragraph.localToGlobal(boxes.first.toRect().centerLeft);
        final b = paragraph.localToGlobal(boxes.last.toRect().centerRight);
        final reverse = tc.draw(booleans());
        await drag(t, reverse ? b : a, reverse ? a : b);
        await copy(t);
        expect(
          writes,
          [inside],
          reason: '$id: from $a to $b, ${t.getRect(byId('msg:$chat:$id'))}',
        );
      }, testCases: 24);
    },
  );

  testWidgets(
    'reverse drags expand links and retain whole emoji; editor shortcuts recover',
    (t) async {
      final store = await pumpApp(t);
      final claims = <String>[];
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(desktopPaths, (
        call,
      ) async {
        claims.add(call.method);
        return null;
      });
      final writes = <String>[];
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            writes.add(call.arguments['text']);
          }
          return null;
        },
      );
      const url = 'https://example.org/';
      const emoji = '👩🏾‍💻';
      say(store, chat, 'rich', 'aa $emoji $url zz');
      await t.pumpAndSettle();
      final body = find.descendant(
        of: byId('msg:$chat:rich'),
        matching: find.textContaining('aa ', findRichText: true),
      );
      final paragraph = t.renderObject<RenderParagraph>(body);
      final rect = paragraph.getBoxesForSelection(
        TextSelection(baseOffset: 3, extentOffset: 3 + emoji.length + 2),
      );
      await drag(
        t,
        paragraph.localToGlobal(rect.last.toRect().centerRight),
        paragraph.localToGlobal(rect.first.toRect().centerLeft),
      );
      for (final (modifier, key) in [
        (LogicalKeyboardKey.controlLeft, LogicalKeyboardKey.insert),
        (LogicalKeyboardKey.metaLeft, LogicalKeyboardKey.keyC),
      ]) {
        await t.sendKeyDownEvent(modifier);
        await t.sendKeyEvent(key);
        await t.sendKeyUpEvent(modifier);
        await t.pump();
        expect(writes.single, '$emoji $url');
        writes.clear();
      }
      store.dispatch(const SelectChat('#dev'));
      await t.pumpAndSettle();
      await copy(t);
      expect(writes, isEmpty);
      expect(claims, ['setPrimary', 'clearPrimary']);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'an open spoiler shows only its text and is copied as written',
    (t) async {
      final store = await pumpApp(t);
      final writes = <String>[];
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            writes.add(call.arguments['text']);
          }
          return null;
        },
      );
      const text = 'aa ||bb https://example.org/|| cc ||dd|| ee';
      say(store, chat, 'secret', text);
      await t.pumpAndSettle();
      for (final start in [text.indexOf('||'), text.indexOf('||dd')]) {
        await t.tap(byId('spoiler:$chat:secret:$start'));
        await t.pumpAndSettle();
      }
      final body = find.descendant(
        of: byId('msg:$chat:secret'),
        matching: find.textContaining('aa ', findRichText: true),
      );
      final paragraph = t.renderObject<RenderParagraph>(body);
      final shown = paragraph.text.toPlainText();
      expect(shown, isNot(contains('|')));
      Offset at(String word) => paragraph.localToGlobal(
        paragraph
            .getBoxesForSelection(
              TextSelection(
                baseOffset: shown.indexOf(word),
                extentOffset: shown.indexOf(word) + 1,
              ),
            )
            .single
            .toRect()
            .centerLeft,
      );
      for (final (from, to, copied) in [
        ('aa', 'ee', 'aa ||bb https://example.org/|| cc ||dd|| '),
        ('bb', 'cc', '||bb https://example.org/|| '),
        ('cc', 'ee', 'cc ||dd|| '),
        ('dd', 'ee', '||dd|| '),
      ]) {
        await drag(t, at(from), at(to));
        final row = find
            .ancestor(
              of: body,
              matching: find.byWidgetPredicate(
                (w) => w is CustomPaint && w.foregroundPainter != null,
              ),
            )
            .first;
        final painted = <Rect>[];
        expect(
          t.renderObject(row),
          paints..everything((method, args) {
            if (args case [final Rect rect, Paint(:final color)]
                when method == #drawRect &&
                    color.toARGB32() ==
                        Look.standard.accent
                            .withValues(alpha: .22)
                            .toARGB32()) {
              painted.add(rect);
            }
            return true;
          }),
        );
        final left = t.getTopLeft(row).dx;
        final all = painted.reduce((a, b) => a.expandToInclude(b));
        expect(all.left + left, moreOrLessEquals(at(from).dx, epsilon: 1));
        expect(all.right + left, moreOrLessEquals(at(to).dx, epsilon: 1));
        await copy(t);
        expect(writes.single, copied);
        writes.clear();
      }
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'desktop scrollbar drags scroll rather than selecting messages',
    (t) async {
      final store = await pumpApp(t, size: const Size(1000, 490));
      for (var i = 0; i < 60; i++) {
        say(store, chat, 'm$i', 'line $i');
      }
      await t.pumpAndSettle();
      final calls = <String>[];
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(desktopPaths, (
        call,
      ) async {
        calls.add(call.method);
        return null;
      });
      final scrollable = find
          .ancestor(
            of: byId('msg:$chat:m59'),
            matching: find.byType(Scrollable),
          )
          .first;
      final position = t.state<ScrollableState>(scrollable).position;
      final before = position.pixels;
      final thumb = t.getBottomRight(scrollable) - const Offset(5, 16);
      final mouse = await t.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: thumb);
      await mouse.moveTo(thumb);
      await t.pumpAndSettle();
      await mouse.down(thumb);
      await mouse.moveBy(const Offset(0, -10));
      await mouse.moveBy(const Offset(0, -70));
      await mouse.up();
      await t.pumpAndSettle();
      expect(position.pixels, lessThan(before));
      expect(calls, isNot(contains('setPrimary')));
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'drag any run in either direction; copy only the attributed posts',
    (t) async {
      final store = await pumpApp(t);
      final writes = <String>[];
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            writes.add(call.arguments['text']);
          }
          return null;
        },
      );
      for (var i = 0; i < 6; i++) {
        say(store, chat, 'm$i', 'line $i', author: i < 3 ? 'Kim' : 'Jo');
      }
      store.dispatch(const ToggleReaction(chat, 'm2', '🎉'));
      await t.pumpAndSettle();
      Offset at(int i) => t.getCenter(byId('msg:$chat:m$i'));
      for (var a = 0; a < 6; a++) {
        for (var b = 0; b < 6; b++) {
          if (a == b) continue;
          await drag(t, at(a), at(b));
          expect(writes, isEmpty);
          await copy(t);
          expect(writes.single, matches(RegExp(r'^\d\d:\d\d ')));
          expect(
            writes.single,
            [
              for (var i = a < b ? a : b; i <= (a > b ? a : b); i++)
                '${clock(1)} <${i < 3 ? 'Kim' : 'Jo'}> line $i',
            ].join('\n'),
            reason: '$a → $b',
          );
          writes.clear();
        }
      }
      await click(t, byId('reaction:$chat:m2:🎉'));
      await t.pumpAndSettle();
      expect(byId('reaction:$chat:m2:🎉'), findsNothing);
      expect(typingGoesTo(t, chat), isTrue);
      await click(t, byId('actions:$chat:m1'));
      await t.pumpAndSettle();
      await t.tap(find.text('Copy text'));
      await t.pumpAndSettle();
      expect(writes.single, 'line 1');
    },
  );

  testWidgets(
    'right click keeps the selected reply and link, not later arrivals',
    (t) async {
      final store = await pumpApp(t);
      String? copied;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copied = call.arguments['text'];
          }
          return null;
        },
      );
      const url = 'https://example.org/';
      // Hovering the link also paints its URL in a tooltip.
      final link = textIn('msg:$chat:a', url).hitTestable();
      say(store, chat, 'a', 'look $url');
      say(store, chat, 'b', 'yes\nindeed', reply: 'a');
      await t.pumpAndSettle();
      await drag(t, t.getCenter(byId('msg:$chat:b')), t.getCenter(link));
      say(store, chat, 'c', 'after');
      await t.pumpAndSettle();
      await t.tap(
        link,
        kind: PointerDeviceKind.mouse,
        buttons: kSecondaryButton,
      );
      await t.pumpAndSettle();
      await t.tap(find.text('Copy'));
      await t.pumpAndSettle();
      expect(
        copied,
        '${clock(1)} <mira> look $url\n${clock(1)} <mira> ↳ mira: look $url yes indeed',
      );
      await t.tap(composer(chat));
      await t.pump();
      await t.tap(
        link,
        kind: PointerDeviceKind.mouse,
        buttons: kSecondaryButton,
      );
      await t.pumpAndSettle();
      expect(copied, url);
    },
  );

  testWidgets('copy a wrapped post and just the name of a file card', (
    t,
  ) async {
    final store = await pumpApp(t);
    const dev = '#dev';
    store.dispatch(const SelectChat(dev));
    final words = List.filled(40, 'a word').join(' ');
    say(store, dev, 'before', words);
    store.dispatch(Inject(Command.fileOffer(filename: 'sea otter.zip', ts: 2)));
    await t.pumpAndSettle();
    String? copied;
    t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') copied = call.arguments['text'];
        return null;
      },
    );
    await drag(
      t,
      t.getCenter(byId('msg:$dev:before')),
      t.getCenter(byId('file:$dev:mira:case')),
    );
    await copy(t);
    expect(
      copied,
      '${clock(1)} <mira> $words\n${clock(2)} <mira> sea otter.zip',
    );
  });

  testWidgets(
    'only painted continuation names can be selected',
    (t) async {
      final store = await pumpApp(t);
      String? copied;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copied = call.arguments['text'];
          }
          return null;
        },
      );
      say(store, chat, 'a', 'A first message to read.');
      say(
        store,
        chat,
        'b',
        'The next message needs to wrap when the pane narrows.',
      );
      for (final width in [900.0, 370.0]) {
        t.view.physicalSize = Size(width, 720);
        await t.pumpAndSettle();
        final point = glyph(t, textIn('msg:$chat:b', '<mira>'), 2);
        await clickAt(t, point);
        await clickAt(t, point);
        await copy(t);
        expect(copied, width == 370 ? 'mira' : isNull);
      }
      // Widening puts this name back in a continuation gutter. Keep
      // the selected letters painted until the selection goes away.
      t.view.physicalSize = const Size(900, 720);
      await t.pumpAndSettle();
      final name = textIn('msg:$chat:b', '<mira>');
      expect(unpainted(t, name), isFalse);
      copied = null;
      await copy(t);
      expect(copied, 'mira');
      await clickAt(t, glyph(t, find.text('A first message to read.'), 2));
      expect(unpainted(t, name), isTrue);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('inline code keeps Unicode and tabs across a change of width', (
    t,
  ) async {
    final store = await pumpApp(t);
    String? copied;
    t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') copied = call.arguments['text'];
        return null;
      },
    );
    const word = 'e\u0301clair';
    const code = '👩🏾‍💻\t$word';
    const drawn = 'abc 👩🏾‍💻       $word end';
    say(store, chat, 'inline', 'abc `$code` end');
    await t.pumpAndSettle();
    final body = find.descendant(
      of: byId('msg:$chat:inline'),
      matching: find.textContaining('abc ', findRichText: true),
    );
    final middle = glyph(t, body, drawn.indexOf('clair') + 2);
    await clickAt(t, middle);
    await clickAt(t, middle);
    await copy(t);
    expect(copied, word);
    await t.pump(kDoubleTapTimeout);
    final a = glyph(t, body, 3) + const Offset(2, 0);
    final b = glyph(t, body, drawn.indexOf(' end')) - const Offset(2, 0);
    await drag(t, b, a);
    for (final width in [900.0, 380.0, 620.0]) {
      t.view.physicalSize = Size(width, 660);
      await t.pumpAndSettle();
      copied = null;
      await copy(t);
      expect(copied, code);
    }
  });

  testWidgets(
    'only the code scrolls sideways, keeping its place until edited',
    (t) async {
      final store = await pumpApp(t, size: const Size(800, 490));
      for (var i = 0; i < 75; i++) {
        say(store, chat, 'm$i', 'Earlier message $i');
      }
      final code = '```dart\n${'0123456789' * 24}\n```';
      say(store, chat, 'short', '```dart\nx\n```');
      say(store, chat, 'wide', code);
      await t.pumpAndSettle();
      final log = find.byType(Log);
      final wide = byId('msg:$chat:wide');
      final inside = find.descendant(
        of: wide,
        matching: find.byType(Scrollable),
      );
      ScrollableState scroll() => t.state<ScrollableState>(inside);
      final first = scroll();
      expect(first.position.maxScrollExtent, greaterThan(400));
      expect(t.getRect(wide).right, lessThanOrEqualTo(t.getRect(log).right));
      Finder bar(String id) => find.descendant(
        of: byId('msg:$chat:$id'),
        matching: find.byType(Scrollbar),
      );
      final thumb = paints..rrect(color: Look.standard.track);
      expect(bar('short'), isNot(thumb));
      expect(bar('wide'), thumb);
      final start = t.getBottomLeft(bar('wide')) + const Offset(12, -5);
      expect(start.dy, greaterThan(t.getBottomLeft(inside).dy));
      final mouse = await t.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: start);
      await mouse.moveTo(start);
      await t.pumpAndSettle();
      await mouse.down(start);
      await mouse.moveBy(const Offset(10, 0));
      await mouse.moveBy(const Offset(40, 0));
      await mouse.up();
      await mouse.removePointer();
      await t.pumpAndSettle();
      final moved = first.position.pixels;
      expect(moved, greaterThan(0));
      final top = t.getTopLeft(wide).dy;
      await t.sendEventToBinding(
        PointerScrollEvent(
          position: t.getCenter(inside),
          scrollDelta: const Offset(0, -25),
        ),
      );
      await t.pumpAndSettle();
      expect(t.getTopLeft(wide).dy, greaterThan(top));
      expect(first.position.pixels, moved);
      final vertical = await toFirstRow(t, log);
      expect(first.mounted, isFalse);
      store.dispatch(const JumpToLatest(chat));
      await t.pumpAndSettle();
      expect(vertical.pixels, greaterThan(vertical.minScrollExtent));
      expect(scroll().position.pixels, moved);
      final core = store.state.core;
      store.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ...core.toJson(),
            'rev': core.rev + 1,
            'rows': [
              for (final row in core.rows)
                {
                  ...row.toJson(),
                  if (row.id == 'wide') 'text': '$code changed',
                },
            ],
          }),
        ),
      );
      await t.pumpAndSettle();
      expect(scroll().position.pixels, 0);
    },
  );

  testWidgets('reflow keeps the reading position and selected source text', (
    t,
  ) async {
    final store = await pumpApp(t, size: const Size(900, 720));
    addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
    String? copied;
    t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') copied = call.arguments['text'];
        return null;
      },
    );
    String post(int i) => 'Message $i: ${'another word ' * 4}';
    for (var i = 0; i < 65; i++) {
      say(store, chat, 'm$i', post(i));
    }
    await t.pumpAndSettle();
    final log = find.byType(Log);
    final list = find.descendant(of: log, matching: find.byType(Scrollable));
    final scroll = t.state<ScrollableState>(list).position;
    scroll.jumpTo((scroll.minScrollExtent + scroll.maxScrollExtent) / 2);
    await t.pumpAndSettle();
    final first = List.generate(65, (i) => i).firstWhere((i) {
      final row = byId('msg:$chat:m$i');
      return row.evaluate().isNotEmpty &&
          t.getTopLeft(row).dy >= t.getTopLeft(log).dy;
    });
    double offset() =>
        t.getTopLeft(byId('msg:$chat:m$first')).dy - t.getTopLeft(log).dy;
    final top = offset();
    final body = find.text(post(first + 1));
    final at = glyph(t, body, 2);
    await clickAt(t, at);
    await clickAt(t, at);
    for (final (width, scale) in [(370.0, 1.0), (370.0, 1.3), (900.0, 1.0)]) {
      t.view.physicalSize = Size(width, 720);
      t.platformDispatcher.textScaleFactorTestValue = scale;
      await t.pumpAndSettle();
      expect(offset(), moreOrLessEquals(top), reason: '$width at $scale');
      copied = null;
      await copy(t);
      expect(copied, 'Message');
    }
  });

  testWidgets('widening cannot scroll past the paragraph being read', (
    t,
  ) async {
    final store = await pumpApp(t, size: const Size(370, 720));
    say(store, chat, 'first', 'A few more words about the plans. ' * 32);
    for (var i = 0; i < 50; i++) {
      say(store, chat, 'm$i', 'Reply $i');
    }
    await t.pumpAndSettle();
    final log = find.byType(Log);
    final scroll = await toFirstRow(t, log);
    final first = byId('msg:$chat:first');
    double remaining() => t.getBottomLeft(first).dy - t.getTopLeft(log).dy;
    scroll.jumpTo(scroll.pixels + remaining() - 100);
    await t.pumpAndSettle();
    expect(remaining(), 100);
    t.view.physicalSize = const Size(1400, 720);
    await t.pumpAndSettle();
    expect(remaining(), 100);
    expect(t.getTopLeft(first).dy, lessThanOrEqualTo(t.getTopLeft(log).dy));
  });

  testWidgets('edge drag keeps the anchor after lazy rows are recycled', (
    t,
  ) async {
    final store = await pumpApp(t, size: const Size(1000, 490));
    String? copied;
    t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') copied = call.arguments['text'];
        return null;
      },
    );
    for (var i = 0; i < 48; i++) {
      say(store, chat, 'm$i', 'line $i');
    }
    await t.pumpAndSettle();
    final gesture = await t.startGesture(
      t.getCenter(byId('msg:$chat:m47')),
      kind: PointerDeviceKind.mouse,
    );
    await gesture.moveTo(t.getTopLeft(byId('pane:$chat')));
    await t.pumpAndSettle();
    expect(byId('msg:$chat:m47'), findsNothing);
    expect(byId('msg:$chat:m0'), findsOneWidget);
    await gesture.up();
    await copy(t);
    expect(
      copied,
      [for (var i = 0; i < 48; i++) '${clock(1)} <mira> line $i'].join('\n'),
    );
  });

  testWidgets(
    'GTK PRIMARY survives repeated paste and typing but not a log click',
    (t) async {
      final store = await pumpApp(t);
      String? primary;
      final clipboard = <String>[];
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            clipboard.add(call.arguments['text']);
          }
          return null;
        },
      );
      final late = Completer<String>();
      var reads = 0;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(desktopPaths, (
        call,
      ) async {
        if (call.method == 'setPrimary') {
          primary = call.arguments;
          return null;
        }
        if (call.method == 'clearPrimary') {
          primary = null;
          return null;
        }
        expect(call.method, 'getPrimary');
        if (++reads <= 3) return primary;
        return late.future;
      });
      say(store, chat, 'a', 'abcd');
      await t.enterText(composer(chat), 'z');
      await t.pumpAndSettle();
      final body = t.getRect(find.text('abcd', findRichText: true).last);
      await drag(
        t,
        body.centerLeft + Offset(body.width / 4, 0),
        body.centerRight - Offset(body.width / 4, 0),
      );
      expect(primary, 'bc');
      Future<void> middle() async {
        await t.tapAt(
          t.getTopLeft(composer(chat)) + const Offset(1, 5),
          kind: PointerDeviceKind.mouse,
          buttons: kMiddleMouseButton,
        );
        await t.pump();
      }

      await middle();
      expect(store.state.conv(chat).draft, 'bcz');
      expect(primary, 'bc');
      await middle();
      expect(store.state.conv(chat).draft, 'bcbcz');
      await t.sendKeyEvent(LogicalKeyboardKey.keyA);
      await t.enterText(composer(chat), 'typed');
      await t.pump();
      await copy(t);
      expect(clipboard, isEmpty);
      await middle();
      expect(store.state.conv(chat).draft, 'bctyped');
      await middle();
      expect(reads, 4);
      await t.enterText(composer(chat), 'new draft');
      late.complete('late ');
      await t.pumpAndSettle();
      expect(store.state.conv(chat).draft, 'late new draft');
      expect(primary, 'bc');
      await t.tapAt(body.center, kind: PointerDeviceKind.mouse);
      await t.pump();
      expect(primary, isNull);
      expect(store.state.rowsOf(chat), hasLength(1));
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );
}
