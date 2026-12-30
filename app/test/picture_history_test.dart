// Whole histories of pictures in the chat and their large view, against
// test/support/picture_model.dart.

import 'dart:async';
import 'dart:math' show min;
import 'dart:ui' as ui;

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show Generator, TestCase, booleans, integers, sampled;
import 'package:lalia/core/core.dart' show Picture, PictureFrame;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/file_card.dart' show byteProgress, byteSize;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/message_file.dart';
import 'package:lalia/ui/message_picture.dart';
import 'package:lalia/ui/model.dart' show WindowFocusChanged;
import 'package:lalia/ui/pane.dart' show Log, endSlack;

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/picture_core.dart';
import 'support/picture_model.dart';

final _chat = generalChannel.id;

NamedFile _named(Pic p) => NamedFile(
  hash: 'hash ${p.id}',
  size: p.size,
  name: 'picture ${p.id}.png',
  width: p.shape?.$1,
  height: p.shape?.$2,
);

Row _row(int n, [Pic? p]) => Row(
  chat: _chat,
  id: 'm$n',
  eventId: 'e$n',
  author: 'mira',
  text: p == null ? 'line $n' : '',
  status: 'received',
  files: [if (p != null) _named(p)],
);

class _World {
  _World(this.tester, this.core, this.pics);
  final WidgetTester tester;
  final PictureCore core;
  final Map<int, Pic> pics;
  final Map<int, Size> boxes = {};
  final List<(String, int)> expected = [];

  Finder inLog(int id) => find.descendant(
    of: find.byType(Log),
    matching: find.byWidgetPredicate(
      (w) => switch (w) {
        MessagePicture(:final named) ||
        MessageFile(:final named) => named.name == 'picture $id.png',
        _ => false,
      },
      skipOffstage: false,
    ),
    skipOffstage: false,
  );

  /// [what] may lie outside the window, in the part that is laid out.
  Finder within(int id, Finder what) =>
      find.descendant(of: inLog(id), matching: what, skipOffstage: false);

  Rect get log => tester.getRect(find.byType(Log));

  /// Whether a tap in the middle of [what] reaches it.
  bool reachable(Finder what) =>
      what.evaluate().length == 1 && what.hitTestable().evaluate().isNotEmpty;

  void push() {
    core.uses
      ..clear()
      ..addAll([
        for (final p in pics.values)
          if (p.state != Has.nothing)
            FileUse(
              chat: _chat,
              item: 'e${p.id}',
              part: 0,
              file: _named(p),
              state: FileUseState.values.byName(p.state.name),
              done: p.size ~/ 2,
              from: 'kai',
              reason: switch (p.state) {
                Has.storeFault ||
                Has.cannotSave ||
                Has.noRoom => words(p.state),
                Has.notThere => '/mnt/disk/films',
                _ => null,
              },
              savedPath: p.state == Has.saved ? '/home/ada/p.png' : null,
            ),
      ]);
    core.push();
  }

  /// Lets the engine make images of the pixels that were handed over.
  Future<void> settle() async {
    await tester.pumpAndSettle();
    await decode();
    await tester.pumpAndSettle();
  }

  /// Finish decoding without advancing the clock.
  Future<void> decode() async {
    await tester.pump();
    for (var i = 0; i < 4; i++) {
      await tester.runAsync(() async {
        final buffer = await ui.ImmutableBuffer.fromUint8List(
          plainPicture(1, 1).frame.rgba,
        );
        final raw = ui.ImageDescriptor.raw(
          buffer,
          width: 1,
          height: 1,
          pixelFormat: ui.PixelFormat.rgba8888,
        );
        final codec = await raw.instantiateCodec();
        (await codec.getNextFrame()).image.dispose();
        codec.dispose();
        raw.dispose();
        buffer.dispose();
      });
      await tester.pump();
    }
  }

  /// Where all messages are that are laid out.
  Map<String, Rect> places() => {
    for (final row in core.rows)
      if (byId(ident('msg', _chat, row.id)).evaluate().isNotEmpty)
        row.id: tester.getRect(byId(ident('msg', _chat, row.id))),
  };

  /// Scrolls up until message [id] is laid out.
  Future<void> layOut(int id) async {
    while (places()['m$id'] == null) {
      final top = places().values.first.top;
      await tester.drag(find.byType(Log), const Offset(0, 200));
      await tester.pumpAndSettle();
      expect(places().values.first.top, isNot(top), reason: 'no m$id above');
    }
  }

  void takeCommands(String after) {
    // Only a picture that is allowed to may be asked for by itself, once.
    for (final command in core.asked.skip(expected.length).toList()) {
      final id = int.parse('${command.args['item']}'.substring(1));
      final p = pics[id]!;
      expect(command.op, 'show_file', reason: '$after: nobody pressed that');
      expect(p.asked, isFalse, reason: '$after: asked twice');
      expect(p.row, isFalse, reason: after);
      expect(p.size, lessThanOrEqualTo(limit), reason: after);
      expect(free, contains(p.state), reason: after);
      p
        ..asked = true
        ..open = true;
      expected.add(('show_file', id));
    }
    expect(
      [
        for (final c in core.asked)
          (c.op, int.parse('${c.args['item']}'.substring(1))),
      ],
      expected,
      reason: after,
    );
  }

  void check(String after) {
    expect(tester.takeException(), isNull, reason: after);
    takeCommands(after);
    for (final p in pics.values) {
      final shown = inLog(p.id);
      if (shown.evaluate().isEmpty) continue;
      final reason = '$after: picture ${p.id} ${p.seen.name}';
      expect(
        shown.evaluate().single.widget,
        p.row ? isA<MessageFile>() : isA<MessagePicture>(),
        reason: reason,
      );
      final said = p.seen == Has.fetching
          ? '${byteProgress(p.size ~/ 2, p.size)} from kai'
          : words(p.seen);
      String text(String said) => [byteSize(p.size), said].join(' · ');
      if (p.row) {
        expect(
          within(p.id, byHint(rowButton(p.seen), skipOffstage: false)),
          findsOneWidget,
          reason: reason,
        );
        if (said != null) {
          expect(
            within(p.id, find.text(text(said), skipOffstage: false)),
            findsOneWidget,
          );
        }
        continue;
      }
      if (!p.asked && free.contains(p.seen) && p.size <= limit) {
        fail('$reason: was not asked for');
      }
      // The box: its size never changes.
      final all = tester.getSize(shown);
      final box = tester.getSize(
        find
            .descendant(
              of: shown,
              matching: find.byType(Stack, skipOffstage: false),
              skipOffstage: false,
            )
            .first,
      );
      expect(boxes.putIfAbsent(p.id, () => box), box, reason: reason);
      final (width, height) = inline(p.shape!, all.width);
      expect(box.width, greaterThanOrEqualTo(width - 0.01), reason: reason);
      expect(box.height, greaterThanOrEqualTo(height - 0.01), reason: reason);
      final here = has.contains(p.seen);
      final pixels = within(
        p.id,
        find.byType(PicturePixels, skipOffstage: false),
      );
      expect(pixels, here ? findsOneWidget : findsNothing, reason: reason);
      if (here) {
        final size = tester.getSize(pixels);
        expect(size.width, closeTo(width, 0.01), reason: reason);
        expect(size.height, closeTo(height, 0.01), reason: reason);
        if (!core.decoding.any((d) => d.$1.hash == 'hash ${p.id}')) {
          final image = tester
              .widget<RawImage>(
                find.descendant(
                  of: pixels,
                  matching: find.byType(RawImage, skipOffstage: false),
                  skipOffstage: false,
                ),
              )
              .image;
          expect(image != null, p.really == Pixels.good, reason: reason);
        }
      }
      // The words and the button.
      final speaks =
          !here || p.seen == Has.cannotSave || p.seen == Has.notThere;
      expect(
        within(
          p.id,
          find.text(
            said == null ? byteSize(p.size) : text(said),
            skipOffstage: false,
          ),
        ),
        speaks ? findsOneWidget : findsNothing,
        reason: reason,
      );
      expect(
        [
          for (final b in tester.widgetList<Text>(
            within(
              p.id,
              find.descendant(
                of: find.byType(TextButton, skipOffstage: false),
                matching: find.byType(Text, skipOffstage: false),
                skipOffstage: false,
              ),
            ),
          ))
            b.data,
        ],
        [?button(p)],
        reason: reason,
      );
    }
  }
}

/// The decoder answers only when the history gives it another frame.
class _Film {
  int requests = 0;
  bool freed = false;
  Completer<PictureFrame?>? pending;

  Picture open() => plainPicture(
    4,
    3,
    motion: (
      next: () {
        expect(freed, isFalse);
        expect(pending, isNull, reason: 'two frames requested at once');
        requests++;
        return (pending = Completer<PictureFrame?>()).future;
      },
      dispose: () {
        expect(freed, isFalse, reason: 'decoder dropped twice');
        freed = true;
      },
    ),
  );

  void answer({bool damaged = false}) {
    final question = pending!;
    pending = null;
    if (damaged) {
      question.completeError(Exception('lost file'));
    } else {
      question.complete(plainPicture(4, 3, red: 80 + requests).frame);
    }
  }
}

void main() {
  testWidgets('waiting for a picture asks for no window frames', (
    tester,
  ) async {
    final core = PictureCore();
    final store = await pumpApp(tester, core: core);
    final film = _Film();
    final picture = PicturePixels(
      store: store,
      file: _named(Pic(0, size: 100, shape: (4, 3), really: Pixels.good)),
      state: FileUseState.here,
      side: 4,
    );
    Future<void> ticks(bool enabled) =>
        tester.pumpWidget(TickerMode(enabled: enabled, child: picture));

    await ticks(false);
    core.decoding.single.$3.complete(film.open());
    final world = _World(tester, core, {});
    await world.decode();
    ui.Image shown() => tester.widget<RawImage>(find.byType(RawImage)).image!;
    expect(film.requests, 1); // One frame ahead, even with ticks stopped.
    await ticks(true);
    final first = shown();
    expect(film.requests, 1);
    await tester.pump(const Duration(milliseconds: 60));
    film.answer();
    await world.decode();
    expect(tester.binding.hasScheduledFrame, isFalse);
    await tester.pump(const Duration(milliseconds: 39));
    expect(tester.binding.hasScheduledFrame, isFalse);
    expect(shown(), same(first));
    expect(film.requests, 1);
    await tester.pump(const Duration(milliseconds: 1));
    final second = shown();
    expect(second, isNot(same(first)));
    expect(film.requests, 2);
    await tester.pump(const Duration(seconds: 3));
    film.answer();
    await world.decode();
    final late = shown();
    expect(late, isNot(same(second)));
    expect(film.requests, 3);
    film.answer();
    await world.decode();
    await tester.pump(const Duration(milliseconds: 99));
    expect(shown(), same(late));
    await ticks(false);
    await tester.pump(const Duration(seconds: 2));
    expect(shown(), same(late));
    expect(film.requests, 3);
    await ticks(true);
    // On resuming, Flutter discards a ready frame and asks for a fresh one.
    expect(film.requests, 4);
    film.answer();
    await world.decode();
    expect(film.requests, 5);
    await tester.pumpWidget(const SizedBox());
    expect(film.freed, isTrue);
    film.answer();
    await tester.pump();
  });

  testWidgets('moving pictures in the chat and large view', (tester) async {
    final platform = tester.platformDispatcher;
    addTearDown(platform.clearAccessibilityFeaturesTestValue);
    await checkProperty((tc) async {
      final core = PictureCore();
      final store = await pumpApp(tester, core: core, disposeAtEnd: false);
      final p = Pic(40, size: 2048, shape: (480, 360), really: Pixels.good)
        ..state = Has.here;
      core.rows = [for (var i = 0; i < p.id; i++) _row(i), _row(p.id, p)];
      final world = _World(tester, core, {p.id: p})..push();
      final small = _Film(), large = _Film();
      final at = world.within(
        p.id,
        find.byType(PicturePixels, skipOffstage: false),
      );
      ui.Image shown() => tester
          .widget<RawImage>(
            world.within(p.id, find.byType(RawImage, skipOffstage: false)),
          )
          .image!;
      void reduce(bool reduced) {
        platform.accessibilityFeaturesTestValue = FakeAccessibilityFeatures(
          disableAnimations: reduced,
        );
      }

      try {
        await world.settle();
        core.decoding.removeLast().$3.complete(small.open());
        await world.settle();
        final box = tester.getRect(at);
        expect(small.requests, 1);
        await tester.pump(const Duration(seconds: 5));
        expect(small.requests, 1, reason: 'late answer');
        final moves = tc.draw(integers(min: 1, max: 4));
        for (var i = 0; i < moves; i++) {
          final before = shown();
          small.answer();
          await world.settle();
          expect(shown(), isNot(same(before)));
          expect(tester.getRect(at), box);
          expect(small.requests, i + 2);
        }
        final position = Scrollable.of(tester.element(at)).position;
        final bottom = position.pixels;
        final deeds = ['hide', 'scroll', 'reduce'];
        while (deeds.isNotEmpty) {
          final deed = tc.draw(sampled(deeds));
          deeds.remove(deed);
          final before = shown();
          final asked = small.requests;
          void hide(bool hidden) {
            switch (deed) {
              case 'hide':
                store.dispatch(WindowFocusChanged(!hidden, hidden: hidden));
              case 'scroll':
                position.jumpTo(
                  hidden ? bottom - (world.log.bottom - box.top + 10) : bottom,
                );
              case 'reduce':
                reduce(hidden);
            }
          }

          hide(true);
          await tester.pumpAndSettle();
          if (deed == 'scroll') {
            expect(tester.getRect(at).overlaps(world.log), isFalse);
          }
          small.answer();
          await world.settle();
          await tester.pump(const Duration(seconds: 3));
          if (deed != 'scroll') {
            expect(shown(), same(before), reason: deed);
            expect(small.requests, asked, reason: deed);
          } else {
            // The sliver keeps a few rows just beyond the edge alive.
            expect(small.requests, asked + 1);
          }
          hide(false);
          await world.settle();
          expect(small.requests, asked + 1, reason: deed);
          final resumed = shown();
          small.answer();
          await world.settle();
          expect(shown(), isNot(same(resumed)));
          expect(small.requests, asked + 2);
        }
        reduce(true);
        await tester.pumpAndSettle();
        await tester.tap(world.within(p.id, find.byType(InkWell)));
        await tester.pumpAndSettle();
        expect(find.byType(PictureView), findsOneWidget);
        core.decoding.removeLast().$3.complete(large.open());
        await world.settle();
        expect(large.requests, 1);
        ui.Image opened() => tester
            .widget<RawImage>(
              find.descendant(
                of: find.byType(PictureView),
                matching: find.byType(RawImage),
              ),
            )
            .image!;
        final still = opened();
        large.answer();
        await world.settle();
        expect(large.requests, 1);
        expect(opened(), same(still));
        reduce(false);
        await world.settle();
        expect(large.requests, 2);
        large.answer();
        await world.settle();
        expect(large.requests, 3);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(large.freed, isTrue);
        large.answer(); // A late answer from a view that has gone.
        final last = shown();
        if (tc.draw(booleans())) {
          small.answer(damaged: true);
        } else {
          small.pending!.complete(null); // Clean end.
        }
        await world.settle();
        expect(small.freed, isTrue);
        expect(shown(), same(last));
        final count = small.requests;
        reduce(true);
        await tester.pumpAndSettle();
        reduce(false);
        await tester.pumpAndSettle();
        expect(small.requests, count);
        expect(shown().isCloneOf(last), isTrue);
        world.check('last good picture');
      } finally {
        await tester.pumpWidget(const SizedBox());
        store.dispose();
        reduce(false);
      }
    }, testCases: 10);
  });

  testWidgets('pictures in the chat', (tester) async {
    var elsewhere = 0;
    // A picture that lay partly above the edge turned into a row while the
    // reader saw the beginning of a message below it, and one that filled the
    // window turned into a row that would lie above the edge.
    var passed = 0, above = 0;
    // A picture that cannot be read now stays one: the next state asks again.
    var unreadable = 0;
    // Put away while there was nothing that the core could cancel, and shown
    // again when it was there. The state came in this run, or was there from
    // an earlier one: then this run never asked for the picture.
    final put = {
      for (final state in const [Has.noAccess, Has.unreadable])
        for (final earlier in const [false, true])
          (state: state, earlier: earlier): 0,
    };
    var back = 0;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);

    /// [opening] is put away and shown again before anything else happens.
    /// With [fills] a reader begins at the second picture, which turns out to
    /// be none: it fills the whole window, or a message begins below it.
    Future<void> history(
      TestCase tc, {
      ({Has state, bool earlier})? opening,
      bool? fills,
    }) async {
      T draw<T>(Generator<T> g) => tc.draw(g);
      final earlier = opening?.earlier ?? false;
      final openingDeeds = opening == null
          ? const <String>[]
          : [
              if (!earlier) ...['answer', 'state'],
              ...['press', 'state', 'press'],
            ];
      // Half of the histories have few kinds of steps: somebody reads and
      // scrolls while pictures turn out to be none.
      final reads = fills != null || opening == null && draw(booleans());
      // Some readers begin with little of the second picture left at the top,
      // and it turns out to be none. Drawn freely this hardly ever happens.
      final edge = fills != null || reads && draw(booleans());
      // Only there a picture is higher than the row that takes its place.
      final (text, size) = edge
          ? (1.0, Size(1280, fills == true ? 360 : 800))
          : (
              draw(sampled(const [1.0, 3.0])),
              opening != null
                  ? const Size(1280, 800)
                  : draw(sampled(const [Size(1280, 800), Size(320, 480)])),
            );
      tester.platformDispatcher.textScaleFactorTestValue = text;
      final core = PictureCore();
      final store = await pumpApp(
        tester,
        core: core,
        disposeAtEnd: false,
        size: size,
      );
      try {
        final pics = <int, Pic>{};
        // Of the others, half are about the buttons of one picture that this
        // device does not have yet.
        final clicks = opening != null || !reads && draw(booleans());
        const lineCount = 12, second = lineCount + 1;
        final lines = reads
            ? lineCount
            : clicks
            ? 3
            : draw(sampled(const [0, 3, 12]));
        Pic any(int id) => Pic(
          id,
          size: draw(sampled(const [2048, 2048, limit, limit + 1])),
          shape: draw(
            sampled(const [
              (4000, 3000),
              (300, 200),
              (16, 16),
              (1, 9000),
              (9000, 1),
              null,
            ]),
          ),
          really: draw(
            sampled(const [
              Pixels.good, Pixels.none, Pixels.unreadable, //
            ]),
          ),
        )..state = draw(sampled(const [Has.nothing, Has.here]));
        Pic read(int id) => Pic(
          id,
          size: 2048,
          shape: (4000, 3000),
          really: edge && id == second
              ? Pixels.none
              : draw(sampled(Pixels.values)),
        )..state = Has.here;
        Pic missing(int id) =>
            Pic(id, size: 2048, shape: const (4000, 3000), really: Pixels.good)
              ..state = earlier ? opening!.state : Has.nothing;
        var next = 0;
        void grow(int count) {
          for (var i = 0; i < count; i++) {
            pics[next] = reads
                ? read(next)
                : clicks
                ? missing(next)
                : any(next);
            core.rows.add(_row(next, pics[next]));
            next++;
            for (var j = 0; j < lines; j++) {
              core.rows.add(_row(next++));
            }
          }
        }

        grow(
          reads
              ? 3
              : clicks
              ? 1
              : draw(integers(min: 1, max: 3)),
        );
        final world = _World(tester, core, pics)..push();
        await world.settle();
        world.check('at the start');
        final steps = draw(
          integers(
            min: clicks
                ? 5
                : edge
                ? 2
                : 1,
            max: 12,
          ),
        );
        for (var step = 0; step < steps; step++) {
          final before = world.places();
          final position = tester
              .state<ScrollableState>(
                find
                    .descendant(
                      of: find.byType(Log),
                      matching: find.byType(Scrollable),
                    )
                    .first,
              )
              .position;
          final log = world.log;
          // Close to the end the log goes there with the next redraw.
          final slack = store.state.conv(_chat).atEnd
              ? position.extentAfter
              : 0.0;
          var unmasked = false;
          String? turned;
          var stays = true;
          final leads = edge && step < 2;
          final p = pics[leads ? second : draw(sampled(pics.keys.toList()))]!;
          // These begin with "Choose another folder" in the large view.
          final putting = step < openingDeeds.length;
          final deed = putting
              ? openingDeeds[step]
              : clicks && step < 2
              ? const ['state', 'large'][step]
              : leads
              ? const ['scroll', 'pixels'][step]
              : draw(
                  sampled([
                    if (clicks) ...[
                      'state',
                      'press',
                      'press',
                      'large',
                      'large',
                    ],
                    if (!clicks) ...['scroll', 'more'],
                    if (reads) ...['scroll', 'scroll'],
                    if (!reads && !clicks) ...[
                      'state',
                      'state',
                      'state',
                      'press',
                      'press',
                      'large',
                      'gone', //
                    ],
                    if (core.open.isNotEmpty) ...['answer', 'answer'],
                    if (core.decoding.isNotEmpty) ...[
                      'pixels', 'pixels', 'pixels', //
                    ],
                  ]),
                );
          var what = '$deed ${p.id}';
          switch (deed) {
            case 'state':
              final to = putting && !earlier && step == 1
                  ? opening!.state
                  : putting || clicks && step == 0
                  ? Has.here
                  : draw(
                      sampled([
                        Has.here, Has.here, //
                        ...Has.values,
                      ]),
                    );
              what = '$what to ${to.name}';
              p.state = to;
              stays = !p.row; // A file row grows with its words.
              world.push();
            case 'press':
              final label = p.row ? null : button(p);
              if (label == null) break;
              final at = world.within(
                p.id,
                find.text(label, skipOffstage: false),
              );
              if (putting) {
                await world.layOut(p.id);
                await tester.ensureVisible(at);
                await world.settle();
                stays = false;
              }
              if (!world.reachable(at)) break;
              await tester.tap(at);
              if (label == 'Open') {
                final missing = p.state == Has.notThere;
                final does = missing ? 'Try again' : 'Cancel';
                await tester.pumpAndSettle();
                final again = find.descendant(
                  of: find.byType(PictureView),
                  matching: byHint(does),
                );
                expect(
                  find.descendant(
                    of: find.byType(PictureView),
                    matching: byHint('Choose another folder'),
                  ),
                  findsOneWidget,
                  reason: what,
                );
                await tester.ensureVisible(again);
                await tester.pumpAndSettle();
                await tester.tap(again);
                world.expected.add((
                  missing ? 'show_file' : 'cancel_file',
                  p.id,
                ));
                await tester.sendKeyEvent(LogicalKeyboardKey.escape);
                await tester.pumpAndSettle();
                expect(find.byType(PictureView), findsNothing, reason: what);
                break;
              }
              final kind = (state: p.state, earlier: earlier);
              if (label == 'Cancel' && put.containsKey(kind)) {
                p.away = p.asked = true;
                put.update(kind, (n) => n + 1);
              }
              if (label == 'Show') {
                p.open = p.asked = true;
                if (p.away && has.contains(p.state)) back++;
                p.away = false;
              }
              world.expected.add((
                label == 'Show' ? 'show_file' : 'cancel_file',
                p.id,
              ));
            case 'answer':
              final error = draw(booleans()) ? 'Not now.' : null;
              final asked = core.answer(error: error);
              final of = pics[int.parse('${asked.args['item']}'.substring(1))];
              what = '$what $error for ${asked.op} ${of?.id}';
              if (asked.op == 'show_file') of?.open = false;
              // What the core took on shows in the uses.
              if (of != null && error == null) {
                switch (asked.op) {
                  case 'show_file' when free.contains(of.state):
                    of.state = Has.fetching;
                  case 'cancel_file' when rowButton(of.state) == 'Cancel':
                    of.state = Has.nothing;
                }
                world.push();
              }
              // Only a person who pressed something reads of a refusal; that
              // line stands above the message field.
              stays = false;
            case 'pixels':
              final (file, side, answer) = core.decoding.removeAt(
                leads // The newest question is the one that counts.
                    ? core.decoding.lastIndexWhere(
                        (d) => d.$1.hash == 'hash $second',
                      )
                    : draw(integers(min: 0, max: core.decoding.length - 1)),
              );
              final of = pics[int.parse(file.hash.substring(5))];
              switch (of?.really) {
                case null || Pixels.good:
                  answer.complete(plainPicture(side < 8 ? 1 : 4, 3));
                case Pixels.none:
                  answer.complete(null);
                  if (!of!.row && has.contains(of.seen)) {
                    // Known as soon as a question that still counts is
                    // answered; the row says which.
                    stays = false;
                    turned = 'm${of.id}';
                    await world.settle();
                    unmasked = of.unmasked = store.state.notPictures.contains(
                      file.hash,
                    );
                    if (!core.decoding.any((d) => d.$1.hash == file.hash)) {
                      expect(
                        of.unmasked,
                        world.inLog(of.id).evaluate().isNotEmpty,
                        reason: '$what is no picture',
                      );
                    }
                  }
                case Pixels.unreadable:
                  if (has.contains(of!.seen)) unreadable++;
                  answer.completeError(Exception('cannot be read'));
              }
              what = '$what of ${of?.id} ${of?.really.name}';
            case 'scroll' when leads:
              final id = 'm$second';
              await world.layOut(second);
              final left = fills == true
                  ? draw(
                      integers(
                        min: log.height.ceil(),
                        max: world.places()[id]!.height.floor() - 10,
                      ),
                    )
                  : draw(booleans())
                  ? draw(integers(min: 5, max: 60))
                  : draw(integers(min: 80, max: 230));
              what = '$what until $left of it are left';
              position.jumpTo(
                position.pixels + world.places()[id]!.bottom - log.top - left,
              );
              stays = false;
            case 'scroll':
              // Often just past a picture: what becomes of it there must not
              // move the reader.
              final past =
                  world.inLog(p.id).evaluate().isNotEmpty &&
                  reads &&
                  draw(booleans());
              if (past) what = '$what past it';
              await tester.drag(
                find.byType(Log),
                Offset(
                  0,
                  past
                      ? log.top -
                            tester.getRect(world.inLog(p.id)).bottom -
                            draw(integers(min: 10, max: 200))
                      : draw(
                          sampled(
                            reads
                                ? const [-300.0, 300.0, 300.0, 600.0]
                                : const [-300.0, -80.0, 80.0, 300.0],
                          ),
                        ),
                ),
                warnIfMissed: false,
              );
              stays = false;
            case 'gone':
              if (pics.length == 1) break;
              core.rows.removeWhere((row) => row.id == 'm${p.id}');
              pics.remove(p.id);
              stays = false;
              world.push();
            case 'more':
              grow(1);
              stays = false;
              world.push();
            case 'large':
              final at = world.within(
                p.id,
                find.byType(InkWell, skipOffstage: false),
              );
              if (clicks && step == 1) {
                await world.layOut(p.id);
                await tester.ensureVisible(at);
                await world.settle();
                stays = false;
              }
              if (p.row || !has.contains(p.seen) || !world.reachable(at)) {
                break;
              }
              // The words are over it.
              if (p.state == Has.cannotSave || p.state == Has.notThere) break;
              await tester.tap(at);
              await world.settle();
              final view = find.byType(PictureView);
              expect(view, findsOneWidget, reason: what);
              expect(
                find.descendant(of: view, matching: byHint(rowButton(p.state))),
                findsOneWidget,
                reason: what,
              );
              final large = find.descendant(
                of: view,
                matching: find.byType(PicturePixels, skipOffstage: false),
              );
              if (large.evaluate().isNotEmpty) {
                final (w, h) = p.shape!;
                final size = tester.getSize(large);
                expect(size.width, lessThanOrEqualTo(w + 0.01), reason: what);
                expect(size.height, lessThanOrEqualTo(h + 0.01), reason: what);
              }
              final way = clicks && step == 1
                  ? 'elsewhere'
                  : draw(
                      sampled(const [
                        'gone', 'gone', 'Esc', 'Close', 'beside', 'save',
                        'elsewhere', //
                      ]),
                    );
              what = '$what $way';
              switch (way) {
                case 'Esc':
                  await tester.sendKeyEvent(LogicalKeyboardKey.escape);
                case 'Close':
                  await tester.tap(byHint('Close'));
                case 'beside':
                  await tester.tapAt(const Offset(2, 2));
                case 'gone':
                  final old = core.rows.toList();
                  core.rows.removeWhere((row) => row.id == 'm${p.id}');
                  world.push();
                  await tester.pumpAndSettle();
                  core.rows = old;
                  world.push();
                  stays = false;
                case 'elsewhere':
                  // It could not be saved while the view was open.
                  p.state = Has.cannotSave;
                  world.push();
                  await tester.pumpAndSettle();
                  final other = find.descendant(
                    of: view,
                    matching: byHint('Choose another folder'),
                  );
                  await tester.ensureVisible(other);
                  await tester.pumpAndSettle();
                  await tester.tap(other);
                  await tester.pumpAndSettle();
                  expect(
                    byId('save-elsewhere-path'),
                    findsOneWidget,
                    reason: '$what: the large view leads to no other folder',
                  );
                  await tester.enterText(
                    find.descendant(
                      of: byId('save-elsewhere-path'),
                      matching: find.byType(TextField),
                    ),
                    '/mnt/big',
                  );
                  await tester.pumpAndSettle();
                  final here = find.text('Save here');
                  await tester.ensureVisible(here);
                  await tester.pumpAndSettle();
                  await tester.tap(here);
                  world.expected.add(('save_file', p.id));
                  elsewhere++;
                case 'save':
                  if (rowButton(p.state) == 'Download') {
                    final download = find.descendant(
                      of: view,
                      matching: byHint('Download'),
                    );
                    await tester.ensureVisible(download);
                    await tester.pumpAndSettle();
                    await tester.tap(download);
                    world.expected.add(('save_file', p.id));
                  }
                  await tester.sendKeyEvent(LogicalKeyboardKey.escape);
              }
              await tester.pumpAndSettle();
              expect(view, findsNothing, reason: what);
          }
          await world.settle();
          world.check('step $step: $what');
          if (unmasked && !store.state.conv(_chat).atEnd) {
            // The reader keeps the first message that begins on the screen, or
            // else the one that fills it.
            final MapEntry(:key, :value) = before.entries.firstWhere(
              (e) =>
                  e.value.top > log.top - endSlack && e.value.top < log.bottom,
              orElse: () => before.entries.lastWhere(
                (e) => e.value.top <= log.top,
                orElse: () => before.entries.first,
              ),
            );
            if (position.extentAfter > 0 && position.extentBefore > 0) {
              // Where it was. If it has just become a small row itself that
              // would lie above the edge, its end stays instead, but it never
              // begins below the edge.
              final now = world.places()[key];
              if (now == null) {
                fail('step $step: $what: the reader lost message $key');
              }
              if (value.top + now.height <= log.top) above++;
              if (before[turned] case final was? when key != turned) {
                if (was.top < log.top && was.bottom > log.top) passed++;
              }
              final to = value.top + now.height > log.top
                  ? value.top
                  : min(log.top, value.bottom - now.height);
              expect(
                now.top,
                closeTo(to, 0.5),
                reason: 'step $step: $what: the reader lost message $key',
              );
            }
          }
          if (stays) {
            final after = world.places();
            for (final MapEntry(:key, :value) in before.entries) {
              expect(
                after[key]?.top ?? value.top,
                closeTo(value.top, 0.5 + slack),
                reason: 'step $step: $what moved message $key',
              );
            }
          }
        }
      } finally {
        await tester.pumpWidget(const SizedBox());
        store.dispose();
      }
    }

    await checkProperty(history, testCases: 60);
    // Drawn freely this hardly ever happens.
    for (final opening in put.keys) {
      await checkProperty((tc) => history(tc, opening: opening), testCases: 3);
    }
    for (final fills in const [false, true]) {
      await checkProperty((tc) => history(tc, fills: fills), testCases: 5);
    }
    expect(elsewhere, greaterThan(0));
    expect(passed, greaterThan(0));
    expect(above, greaterThan(0));
    expect(unreadable, greaterThan(0));
    expect(put.values, everyElement(greaterThan(0)), reason: '$put');
    expect(back, greaterThan(0));
  });
}
