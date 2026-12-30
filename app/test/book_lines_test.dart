import 'dart:math' as math;

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/book_lines.dart';
import 'package:lalia/core/english_hyphens.dart';

import 'support/hegel.dart';

typedef _Score = ({int pairs, int loose, double cost});

// Score a complete partition, measuring forward from scratch. No states,
// pruning or shared costs with the planner.
_Score? _score(
  List<BookPiece> pieces,
  double width,
  double limit,
  List<int> ends,
  bool ragged,
) {
  var start = 0;
  var previous = false;
  var pairs = 0;
  var loose = 0;
  var cost = 0.0;
  for (final end in ends) {
    final line = pieces.sublist(start, end);
    final tail = line.last;
    final last = end == pieces.length;
    if (!last && !tail.canBreak) return null;
    final hyphen = !last && tail.hyphen > 0;
    if (ragged && hyphen) {
      var used = 0.0;
      for (final p in line) {
        used += p.width;
        if (p.canBreak && p.hyphen == 0 && used >= width * .75) return null;
        used += p.space;
      }
    }
    if (hyphen && previous) pairs++;
    final gaps = line
        .take(line.length - 1)
        .map((p) => p.space)
        .where((x) => x > 0);
    final target = ragged ? width : width + tail.hang;
    final left =
        target -
        line.fold<double>(0, (s, p) => s + p.width) -
        gaps.fold<double>(0, (s, x) => s + x) -
        (hyphen ? tail.hyphen : 0);
    var ratio = 0.0;
    if (ragged) {
      if (left < 0) return null;
      if (!last) cost += math.pow(left / width, 2);
      if (hyphen) cost += .02;
    } else if (left < 0) {
      if (gaps.isEmpty) return null;
      final squeeze = -left / gaps.length;
      if (gaps.any((g) => squeeze > g / 5)) return null;
      ratio = gaps.map((g) => 5 * squeeze / g).reduce(math.max);
    } else if (!last && left > 0) {
      if (gaps.isEmpty) {
        loose++;
        ratio = 1 + left / target;
      } else {
        ratio = gaps.map((g) => left / (gaps.length * g)).reduce(math.max);
        if (ratio + 1 > limit) loose++;
      }
    }
    if (!ragged) {
      if (last && previous) {
        if (gaps.isEmpty) loose++;
        cost += 5000;
      }
      cost += math.pow(1 + 100 * math.pow(ratio, 3), 2) + (hyphen ? 625 : 0);
    }
    previous = hyphen;
    start = end;
  }
  return (pairs: pairs, loose: loose, cost: cost);
}

_Score? _exhaustive(
  List<BookPiece> pieces,
  double width,
  double limit,
  bool ragged,
) {
  _Score? best;
  for (var mask = 0; mask < 1 << (pieces.length - 1); mask++) {
    final score = _score(pieces, width, limit, [
      for (var i = 1; i < pieces.length; i++)
        if ((mask >> (i - 1)).isOdd) i,
      pieces.length,
    ], ragged);
    if (score == null) continue;
    if (best == null ||
        score.loose < best.loose ||
        score.loose == best.loose &&
            (score.pairs < best.pairs ||
                score.pairs == best.pairs && score.cost < best.cost)) {
      best = score;
    }
  }
  return best;
}

void _check(List<BookPiece> pieces, double width, double limit) {
  final straight = _exhaustive(pieces, width, limit, false);
  final ragged = straight != null && straight.loose > 0;
  final free = _exhaustive(pieces, width, limit, true);
  final optimum = ragged ? free : straight;
  final plan = bookLines(pieces, width, limit: limit);
  final natural = bookLines(pieces, width, limit: limit, ragged: true);
  final inset = bookLines(pieces, width, limit: limit, reserve: 2);
  final narrower = _exhaustive(pieces, width - 2, limit, false);
  if (narrower == null || narrower.loose > 0) {
    expect(inset == null, natural == null);
    if (natural != null) {
      expect(inset!.ragged, isTrue);
      expect(_shape(inset), _shape(natural));
    }
  }
  expect(natural == null, free == null);
  if (natural != null) {
    expect(natural.ragged, isTrue);
    expect(natural.lines.every((l) => l.stretch == 0), isTrue);
    final score = _score(pieces, width, limit, [
      for (final l in natural.lines) l.end,
    ], true)!;
    expect(score.pairs, free!.pairs);
    expect(score.cost, closeTo(free.cost, 1e-8));
  }
  if (plan != null && plan.ragged) expect(_shape(natural!), _shape(plan));
  if (optimum == null) {
    expect(plan, isNull);
    return;
  }
  final lines = plan!.lines;
  final repeat = bookLines(pieces, width, limit: limit)!;
  expect(repeat.ragged, plan.ragged);
  expect(_shape(repeat), _shape(plan));
  expect(plan.ragged, ragged);
  final covered = <int>[];
  for (final line in lines) {
    final start = covered.length;
    expect(line.end, inInclusiveRange(start + 1, pieces.length));
    final tail = pieces[line.end - 1];
    final last = line.end == pieces.length;
    expect(last || tail.canBreak, isTrue);
    expect(line.hyphen, !last && tail.hyphen > 0);
    if (last) expect(line.stretch, lessThanOrEqualTo(0));
    if (plan.ragged) expect(line.stretch, 0);
    var used = line.hyphen ? tail.hyphen : 0.0;
    for (var i = start; i < line.end; i++) {
      covered.add(i);
      final p = pieces[i];
      used += p.width;
      if (i + 1 < line.end && p.space > 0) {
        expect(
          p.space + line.stretch,
          greaterThanOrEqualTo(0.8 * p.space - 1e-8),
        );
        expect(
          p.space + line.stretch,
          lessThanOrEqualTo(limit * p.space + 1e-8),
        );
        used += p.space + line.stretch;
      }
    }
    expect(used, lessThanOrEqualTo(width + (ragged ? 0 : tail.hang) + 1e-8));
    if ((!last && !plan.ragged) || line.stretch < 0) {
      expect(used, closeTo(width + tail.hang, 1e-8));
    }
  }
  expect(covered, List.generate(pieces.length, (i) => i));
  final score = _score(
    pieces,
    width,
    limit,
    lines.map((l) => l.end).toList(),
    ragged,
  )!;
  expect(score.pairs, optimum.pairs);
  expect(score.loose, optimum.loose);
  expect(score.cost, closeTo(optimum.cost, 1e-8 * optimum.cost));
}

List<(int, double, bool)> _shape(BookPlan plan) => [
  for (final l in plan.lines) (l.end, l.stretch, l.hyphen),
];

void main() {
  test('a space may grow to exactly 1.75 times its natural width', () {
    const pieces = [
      BookPiece(width: 4, space: 4),
      BookPiece(width: 4, space: 4),
      BookPiece(width: 14),
    ];
    final plan = bookLines(pieces, 15)!;
    expect(plan.ragged, isFalse);
    expect(plan.lines.first.stretch, 3);
    expect(bookLines(pieces, 15.01)!.ragged, isTrue);
  });

  test('ragged lines only split a word to fill a short line', () {
    const sample =
        'the morning sunlight is falling across our garden and '
        'we are having a conversation about the beautiful landscape';
    final prose = sample.split(' ');
    var splits = 0;
    for (final size in [180, 8, 12, 16, 22, 31, 40, 53]) {
      for (var offset = 0; offset < 40; offset++) {
        final width = size == 180 ? 420.0 : 200.0 + 12 * offset;
        final pieces = <BookPiece>[];
        for (var i = 0; i < size; i++) {
          final word = prose[(i + offset) % prose.length];
          var start = 0;
          for (final end in englishBreaks(word)) {
            pieces.add(BookPiece(width: (end - start) * 8.0, hyphen: 5));
            start = end;
          }
          pieces.add(BookPiece(width: (word.length - start) * 8.0, space: 4));
        }
        final plan = bookLines(pieces, width, ragged: true)!;
        var start = 0;
        for (final line in plan.lines) {
          if (line.hyphen) {
            splits++;
            var end = line.end;
            while (end > start && pieces[end - 1].space == 0) {
              end--;
            }
            final whole = pieces.sublist(start, end);
            final used = whole.fold<double>(0, (w, p) => w + p.width + p.space);
            expect(used - 4, lessThan(width * .75));
          }
          start = line.end;
        }
      }
    }
    expect(splits, greaterThan(0));
  });

  property(
    'book lines agree with every legal partition of a short paragraph',
    (tc) {
      int draw(int lo, int hi) => tc.draw(integers(min: lo, max: hi));
      final n = draw(1, 9);
      final pieces = <BookPiece>[];
      for (var i = 0; i < n; i++) {
        final width = draw(1, 12).toDouble();
        final hyphen = i + 1 == n ? 0.0 : draw(0, 2).toDouble();
        pieces.add(
          BookPiece(
            width: width,
            space: hyphen > 0 ? 0 : draw(0, 4).toDouble(),
            hyphen: hyphen,
            hang: draw(0, 2) / 2,
            canBreak: draw(0, 4) != 0,
          ),
        );
      }
      _check(pieces, draw(4, 32).toDouble(), draw(2, 6) / 2);
    },
    testCases: 400,
  );

  test('balance the whole paragraph even when four words fit exactly', () {
    final pieces = [
      for (final w in [5, 4, 4, 1, 4, 4, 4, 6])
        BookPiece(width: w.toDouble(), space: 2),
    ];
    _check(pieces, 20, 2);
    final plan = bookLines(pieces, 20)!;
    expect(_shape(plan), [(3, 1.5, false), (7, 1 / 3, false), (8, 0, false)]);
  });

  test('hanging is in the target before the break is chosen', () {
    const pieces = [
      BookPiece(width: 4, space: 2),
      BookPiece(width: 5, space: 2, hang: 1),
      BookPiece(width: 8),
    ];
    expect(_shape(bookLines(pieces, 10)!), [(2, 0, false), (3, 0, false)]);
    expect(hangShare(46), hangShare(44));
    expect(hangShare(45), greaterThan(hangShare(58)));
    expect(hangShare(59), greaterThan(hangShare(0x2014)));
    expect(hangShare(65), 0);
  });

  test('a last line that fits only by shrinking can need a ragged hyphen', () {
    const words = [
      BookPiece(width: 4, space: 2),
      BookPiece(width: 5, hyphen: 1),
      BookPiece(width: 3),
    ];
    expect(bookLines(words, 13.8)!.lines.single.hyphen, isFalse);
    expect(_shape(bookLines(words, 13.8, ragged: true)!), [
      (2, 0, true),
      (3, 0, false),
    ]);
  });

  test('a lone suffix on the last line calls for a ragged paragraph', () {
    const pieces = [
      BookPiece(width: 9, space: 1),
      BookPiece(width: 1, hyphen: 1),
      BookPiece(width: 5),
    ];
    final plan = bookLines(pieces, 12)!;
    expect(plan.ragged, isTrue);
    expect(_shape(plan), [(1, 0, false), (3, 0, false)]);
  });

  test('one over-limit gap makes every line ragged, retaining hyphens', () {
    const pieces = [
      BookPiece(width: 3, space: 1, canBreak: false),
      BookPiece(width: 3, hyphen: 2),
      BookPiece(width: 4, space: 1, canBreak: false),
      BookPiece(width: 3, space: 1),
      BookPiece(width: 9, space: 99),
    ];
    final plan = bookLines(pieces, 10)!;
    expect(plan.ragged, isTrue);
    expect(_shape(plan), [(2, 0, true), (4, 0, false), (5, 0, false)]);
    expect(_shape(bookLines(pieces, 10, limit: 3)!), [
      (2, 1, true),
      (4, 2, false),
      (5, 0, false),
    ]);
  });

  test('a fitting pair beats ragged, but avoid pairs among fitting lines', () {
    const word = BookPiece(width: 4, space: 1);
    const part = BookPiece(width: 4, hyphen: 1);
    const pieces = [word, part, word, part, word, word];
    _check(pieces, 10, 2);
    final plan = bookLines(pieces, 10)!;
    expect(plan.ragged, isFalse);
    expect(_shape(plan), [(2, 0, true), (4, 0, true), (6, 0, false)]);
    const alternative = [
      word,
      part,
      word,
      part,
      BookPiece(width: 0.1, space: 0.5),
      BookPiece(width: 9),
    ];
    _check(alternative, 10, 2);
    // Avoiding the pair needs a 1.9-wide space on the second line.
    expect(
      bookLines(alternative, 10, limit: 2)!.lines.where((l) => l.hyphen).length,
      1,
    );
    _check(alternative, 10, 1.75);
    expect(bookLines(alternative, 10)!.lines.where((l) => l.hyphen).length, 2);
    const forced = [
      BookPiece(width: 8, hyphen: 2),
      BookPiece(width: 9, hyphen: 1),
      word,
    ];
    expect(_shape(bookLines(forced, 10)!), [
      (1, 0, true),
      (2, 0, true),
      (3, 0, false),
    ]);
  });

  test(
    'shrink the last line only when needed and keep at least 80 percent',
    () {
      const pieces = [BookPiece(width: 4, space: 5), BookPiece(width: 4)];
      _check(pieces, 12, 2);
      expect(_shape(bookLines(pieces, 12)!), [(2, -1, false)]);
      expect(_shape(bookLines(pieces, 14)!), [(2, 0, false)]);
      expect(bookLines(pieces, 11.99)!.ragged, isTrue);
      expect(bookLines(pieces, 12, shrink: 0)!.ragged, isTrue);
      expect(bookLines(pieces, 12, shrink: -1), isNull);
    },
  );

  test('ragged replans without hanging or shrinking any line', () {
    const pieces = [
      BookPiece(width: 5, space: 5),
      BookPiece(width: 3, space: 5),
      BookPiece(width: 9, space: 2),
      BookPiece(width: 2, hang: 1, space: 3),
      BookPiece(width: 11, space: 3),
      BookPiece(width: 11),
    ];
    _check(pieces, 12, 2);
    final plan = bookLines(pieces, 12)!;
    expect(plan.ragged, isTrue);
    expect(plan.lines.map((l) => l.end), [1, 2, 3, 4, 5, 6]);
  });

  test('no illegal break or unbounded search', () {
    expect(
      bookLines(const [
        BookPiece(width: 6, canBreak: false),
        BookPiece(width: 6),
      ], 10),
      isNull,
    );
    expect(
      bookLines(const [
        BookPiece(width: 9, hyphen: 2),
        BookPiece(width: 8),
      ], 10),
      isNull,
    );
    expect(bookLines(const [], 10)!.lines, isEmpty);
    expect(bookLines(const [BookPiece(width: double.nan)], 10), isNull);
    expect(
      bookLines(List.filled(1025, const BookPiece(width: 10)), 10),
      isNull,
    );
    expect(bookLines(List.filled(400, const BookPiece(width: 0)), 10), isNull);
  });
}
