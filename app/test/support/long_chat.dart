import 'package:flutter/gestures.dart' show PointerScrollEvent;
import 'package:flutter/material.dart' hide Row;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart' show booleans, integers, sampled;
import 'package:lalia/core/protocol.dart' show Row, generalChannel;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/pane.dart' show endSlack;

import 'app.dart';
import 'screen_devices.dart';
import 'screen_model.dart';
import 'screen_world.dart';
import 'search_gestures.dart' show openByEnter;

/// A chat of many more lines than the window loads, on a low screen. The other
/// device has all of it, so the model knows every line. See
/// `doc/design/scroll-back.md`.
class LongChat extends World {
  LongChat(super.tc, super.tester, super.features, super.seen, super.wanted);

  @override
  Size get size => const Size(900, 330);
  @override
  late final int loaded = tc.draw(sampled(const [40, 24]));
  @override
  int get loadedThere => 1000;

  String get chat => generalChannel.id;
  List<Deed> get _all => [for (final l in window.held.lines(chat)) l.first];
  Finder get _log => find.descendant(
    of: pane(chat),
    matching: find.bySubtype<CustomScrollView>(),
  );
  Finder get _button => byId(ident('latest', chat));
  bool get _newest => _button.evaluate().isEmpty;

  /// Lines of the other person since the window was last at the newest line,
  /// and those of them that have not been on its screen.
  final _new = <Deed>{}, _unseen = <Deed>{};

  @override
  Deed did(Device d, Object what, {String? chat, Deed? on}) {
    final deed = super.did(d, what, chat: chat, on: on);
    if (d == other && deed.chat == this.chat) {
      if (what is Wrote) {
        _new.add(deed);
        _unseen.add(deed);
      } else if (what == Took.back) {
        _new.remove(on);
        _unseen.remove(on);
      }
    }
    return deed;
  }

  // The faults of saving are in the other histories.
  @override
  bool get savesFail => false;

  /// The window has only a part of the lines, so a line is found by its ID.
  @override
  Row rowOf(Device d, Deed line) {
    final there = super.rowOf(other, line);
    return d == other
        ? there
        : d.store.state
              .rowsOf(line.chat)
              .firstWhere((r) => r.eventId == there.eventId);
  }

  /// Who does the deed being drawn. At the window only a line that stands on
  /// the screen can be pressed.
  Device? _by;
  @override
  T pick<T>(List<T> from) {
    if (_by != window || from is! List<Deed>) return super.pick(from);
    final whole = _whole;
    return super.pick([
      for (final line in from)
        if (whole.contains(line)) line,
    ]);
  }

  Rect get _view => tester.getRect(_log);

  /// The lines on the screen from top to bottom, also those cut off by its
  /// edge.
  Map<Deed, Rect> _painted() {
    final view = _view;
    final loaded = {
      for (final r in window.store.state.rowsOf(chat)) r.eventId: r,
    };
    final painted = <Deed, Rect>{};
    for (final line in _all) {
      final row = loaded[super.rowOf(other, line).eventId];
      if (row == null) continue;
      final shown = byId(ident(row.gap == null ? 'msg' : 'gap', chat, row.id));
      if (shown.evaluate().isEmpty) continue;
      final at = tester.getRect(shown);
      if (at.bottom > view.top && at.top < view.bottom) painted[line] = at;
    }
    return painted;
  }

  List<Deed> get _whole => [
    for (final MapEntry(key: line, value: at) in _painted().entries)
      if (at.top >= _view.top && at.bottom <= _view.bottom) line,
  ];

  Future<void> _say(int count) async {
    note('the other person writes $count lines');
    for (; count > 0; count--) {
      pass(const Duration(seconds: 1));
      final text = newText();
      await other.type(text);
      await other.send();
      did(other, (text: text, to: null));
      // Each is saved before the next one is written.
      await until(() => other.core.waits);
    }
    await quiet();
  }

  @override
  Future<void> start({required bool ownDevice}) async {
    await super.start(ownDevice: ownDevice);
    if (other.chat != chat) await other.open(chat);
    if (window.chat != chat) await window.open(chat);
    await _say(80);
  }

  /// What must be true of the window at any time.
  @override
  void compare() {
    expect(tester.takeException(), isNull);
    final view = _view, painted = _painted(), all = _all;
    expect(painted, isNotEmpty);
    final first = all.indexOf(painted.keys.first);
    expect(
      painted.keys,
      all.skip(first).take(painted.length),
      reason: 'the lines follow each other without a hole',
    );
    final at = painted.values.toList();
    for (var i = 1; i < at.length; i++) {
      // Between two lines there can be the line of a new day.
      expect(at[i].top, greaterThanOrEqualTo(at[i - 1].bottom - .01));
    }
    final full = [
      for (final l in window.held.page(chat, now: now, painted: true))
        window.painted(l),
    ];
    bool stands(List<String> page) => [
      for (var i = 0; i + page.length <= full.length; i++)
        if ('${full.sublist(i, i + page.length)}' == '$page') i,
    ].isNotEmpty;
    final page = window.page(chat);
    // The first line that is loaded has its day above it, until the lines
    // before it come.
    final cut =
        first > 0 &&
        window.store.state.rowsOf(chat).first.eventId ==
            super.rowOf(other, all[first]).eventId;
    expect(
      stands(page) || cut && stands(page.sublist(1)),
      isTrue,
      reason: '$page stands so in $full',
    );
    if (!window.says('Loading messages…')) {
      if (first > 0) expect(at.first.top, lessThan(view.top + 40));
      if (!painted.containsKey(all.last)) {
        expect(at.last.bottom, greaterThan(view.bottom - 40));
      }
    }
    if (!_newest) {
      expect(
        tester.getRect(_button).top,
        greaterThanOrEqualTo(view.bottom),
        reason: 'the button covers no line',
      );
    }
    _unseen.removeAll(painted.keys);
    if (_newest) {
      expect(painted, contains(all.last));
      // Whoever stands at the newest line reads what comes. The number goes
      // when the core has answered.
      if (!window.core.holds) _new.clear();
      _unseen.clear();
    }
    expect(
      window.store.state.chat(chat)!.unread,
      inInclusiveRange(_unseen.length, _new.length),
      reason: 'nothing counts as read that has not been on the screen',
    );
    // The smaller window can be too small for the screen, and grows then.
    final limit = window.core.inner.windowLimitFor(chat);
    expect(limit, anyOf(loaded, loaded < 40 ? 200 : loaded));
    if (!window.core.holds) {
      expect(limit, greaterThanOrEqualTo(4 * painted.length));
    }
  }

  /// The wheel is turned. The lines move together, by no more than that.
  Future<void> _wheel(double by) async {
    final before = _painted(), all = _all, newest = _newest, view = _view;
    tester.binding.handlePointerEvent(
      PointerScrollEvent(
        position: tester.getCenter(_log),
        scrollDelta: Offset(0, by),
      ),
    );
    await tester.pumpAndSettle();
    final moved = [
      for (final MapEntry(key: line, value: at) in _painted().entries)
        if (before[line] case final old?) old.top - at.top,
    ];
    // At the end the strip of the button goes, and the lines move down by it.
    final down = _newest && !newest ? _view.height - view.height : 0;
    for (final way in moved) {
      expect(way, moreOrLessEquals(moved.first, epsilon: .01));
      expect(way * by.sign, inInclusiveRange(-.01 - down, by.abs() + .01));
    }
    final end = by < 0 ? all.first : all.last;
    // So close to the newest line the reader still stands at it.
    final stays = newest && by.abs() < endSlack;
    if (!before.containsKey(end) && !window.core.holds && !stays) {
      expect(moved, isNot(contains(0)), reason: 'there is more that way');
    }
  }

  /// [go] must not move the line that is read. At the newest line the window
  /// stays there.
  Future<void> _still(Future<void> Function() go) async {
    final newest = _newest, view = _view;
    final before = _painted().entries;
    final MapEntry(key: line, value: was) = before.firstWhere(
      (e) => e.value.top >= view.top,
      orElse: () => before.last,
    );
    await go();
    if (newest) return expect(_newest, isTrue);
    final down = _newest ? _view.height - view.height + endSlack : 0;
    expect(
      _painted()[line]?.top,
      inInclusiveRange(was.top - 1, was.top + down + 1),
    );
  }

  /// One more frame changes nothing.
  Future<void> _stands() async {
    final painted = _painted(), newest = _newest;
    tester.binding.scheduleFrame();
    await tester.pump();
    expect((_newest, '${_painted().values}'), (newest, '${painted.values}'));
  }

  Future<void> _toNewest() async {
    note('window: press the button to the newest line');
    await tester.tap(_button);
    await tester.pumpAndSettle();
    await quiet();
    expect(_newest, isTrue);
  }

  /// The gesture itself looks whether the line is on the screen then. Here
  /// it often was not loaded before.
  Future<void> openHit() async {
    await openByEnter.run(this, window);
    if (window.chat == chat) return;
    await window.open(chat);
    await quiet();
  }

  double _way([int most = 600]) =>
      tc.draw(sampled([-1.0, 1.0, -1.0])) *
      tc.draw(integers(min: 1, max: most));

  @override
  Future<void> step() async {
    pass(const Duration(seconds: 1));
    final dialog = other.held.busy;
    final writes = !dialog && other.held.edit == null;
    Iterable<(Device, Gesture<Object?>)> of(Device d, Set<String> names) => [
      for (final f in this.features)
        for (final g in f.gestures)
          if (names.contains(g.name) && (d == window || g.inDialog == dialog))
            if (g.when(this, d)) (d, g),
    ];
    final deeds = <Future<void> Function()>[
      () async {
        final by = _way();
        note('window: scroll by $by');
        await _wheel(by);
        await _still(quiet);
      },
      () async {
        // Far enough to come to the last loaded line, and past the lines that
        // the answer brings.
        final ways = [_way(), _way(900), _way(900)];
        note('window: scroll by $ways before an answer comes');
        window.core.hold();
        for (final by in ways) {
          await _wheel(by);
          compare();
        }
        await _still(() async {
          window.core.release();
          await quiet();
        });
      },
      if (writes)
        () => _still(
          () => _say(
            tc.draw(integers(min: 1, max: tc.draw(booleans()) ? 3 : 40)),
          ),
        ),
      () => _still(() async {
        note('window: open the other chat and come back');
        await window.open(chats.firstWhere((c) => c != chat));
        await quiet();
        if (writes && tc.draw(booleans())) await _say(3);
        await window.open(chat);
        await quiet();
      }),
      if (!_newest) _toNewest,
      openHit,
      for (final (d, gesture) in [
        ...of(window, const {'write', 'react'}),
        ...of(other, const {
          'write', 'react', 'change', 'delete', //
          'confirm', 'click beside', //
          'change the text', 'save the edit', 'cancel the edit',
        }),
      ])
        if (d == other || gesture.name == 'write' || _whole.any(_isText))
          () async {
            _by = d;
            try {
              if (d == window && gesture.name == 'write') {
                await gesture.run(this, d);
                expect(_newest, isTrue, reason: 'who sends sees it');
              } else {
                await _still(() => gesture.run(this, d));
              }
            } finally {
              _by = null;
            }
          },
    ];
    await deeds[tc.draw(integers(min: 0, max: deeds.length - 1))]();
    await _stands();
  }

  bool _isText(Deed line) => window.held.text(line) != null;

  /// From wherever the reader is to the first line, and down to the newest:
  /// every line comes by.
  Future<void> walk() async {
    // A reader who already stands at the first line sees it before any step.
    final came = {..._painted().keys};
    for (final by in const [-1, 1]) {
      note('window: scroll all the way ${by < 0 ? 'up' : 'down'}');
      final end = by < 0 ? _all.first : _all.last;
      while (!_painted().containsKey(end)) {
        // By less than a screen, or a line could pass between two looks.
        await _wheel(by * .8 * _view.height);
        await quiet();
        compare();
        came.addAll(_painted().keys);
      }
    }
    expect(came, containsAll(_all));
  }
}
