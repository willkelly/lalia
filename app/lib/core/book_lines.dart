import 'dart:math' as math;

/// A measured piece of a word. All distances are logical pixels.
///
/// [width] excludes the adjustable [space] after the piece. At a break
/// omit that space, add [hyphen] if positive, and allow [hang] of the
/// final mark (including a drawn hyphen) outside the column.
class BookPiece {
  const BookPiece({
    required this.width,
    this.space = 0,
    this.canBreak = true,
    this.hyphen = 0,
    this.hang = 0,
  });

  final double width, space, hyphen, hang;
  final bool canBreak;
}

class BookLine {
  const BookLine(this.end, this.stretch, this.hyphen);

  /// Exclusive piece index.
  final int end;

  /// Pixels to add to each positive space inside the line. May be negative.
  final double stretch;
  final bool hyphen;
}

class BookPlan {
  const BookPlan(this.lines, this.ragged);

  final List<BookLine> lines;
  final bool ragged;
}

/// Maximum ratio of a stretched space to its natural width.
const spaceLimit = 1.75;

/// Hanging punctuation as a fraction of the mark's measured advance.
double hangShare(int rune) => switch (rune) {
  0x2d || 0x2010 || 0x2e || 0x2c => 0.7, // hyphen, full stop, comma
  0x22 || 0x27 || 0x2019 || 0x201d || 0x3a || 0x3b => 0.4,
  0x2013 || 0x2014 => 0.2,
  _ => 0,
};

// Knuth–Plass. The last piece fixes whether a break
// has a hyphen. So all paths to that break have the same future costs:
// we need just the cheapest prefix, even for consecutive hyphens.
class _Path {
  const _Path(this.start, this.pairs, this.cost, this.extra);

  final int start, pairs;
  final double cost, extra;

  bool beats(_Path? other) {
    if (other == null) return true;
    if (pairs != other.pairs) return pairs < other.pairs;
    return cost < other.cost;
  }
}

/// Allow spaces up to [limit] times natural width and avoid a last line
/// with just the end of a split word. Among such settings, minimize
/// consecutive hyphens, then total demerits. Spaces can lose at most
/// [shrink] of their width. The last line may shrink but never stretches.
///
/// If a line would still be too loose, plan the whole paragraph again
/// with natural spaces and no hanging punctuation for a ragged edge,
/// returning the [reserve] for hanging marks to the available width.
/// Set [ragged] to ask for that second setting directly. It minimizes
/// squared shortfalls and only splits a word on a line below 75% full.
///
/// Null means use ordinary wrapping. At most 1,024 pieces and two
/// passes of 65,536 candidate spans each, with one path per piece.
BookPlan? bookLines(
  List<BookPiece> pieces,
  double width, {
  double limit = spaceLimit,
  double shrink = 0.2,
  double reserve = 0,
  bool ragged = false,
}) {
  if (pieces.length > 1024 ||
      !width.isFinite ||
      width <= 0 ||
      !reserve.isFinite ||
      reserve < 0 ||
      !limit.isFinite ||
      limit < 1 ||
      !shrink.isFinite ||
      shrink < 0 ||
      shrink > 1) {
    return null;
  }
  if (!ragged && width > reserve) {
    final straight = _plan(
      pieces,
      width - reserve,
      limit,
      shrink,
      ragged: false,
    );
    if (straight != null) return straight;
  }
  return _plan(pieces, width, limit, 0, ragged: true);
}

BookPlan? _plan(
  List<BookPiece> pieces,
  double width,
  double limit,
  double shrink, {
  required bool ragged,
}) {
  final n = pieces.length;
  final best = List<_Path?>.filled(n + 1, null);
  best[0] = const _Path(0, 0, 0, 0);
  var budget = 65536;
  for (var end = 1; end <= n; end++) {
    final last = pieces[end - 1];
    if (!last.width.isFinite ||
        last.width < 0 ||
        !last.space.isFinite ||
        last.space < 0 ||
        !last.hyphen.isFinite ||
        last.hyphen < 0 ||
        !last.hang.isFinite ||
        last.hang < 0) {
      return null;
    }
    final finalLine = end == n;
    if (!last.canBreak && !finalLine) continue;
    final hyphen = !finalLine && last.hyphen > 0;
    final target = ragged ? width : width + last.hang;
    if (!target.isFinite) return null;
    var length = hyphen ? last.hyphen : 0.0;
    double? suffix;
    var spaces = 0;
    var smallest = double.infinity;
    for (var start = end - 1; start >= 0; start--) {
      if (--budget < 0) return null;
      final piece = pieces[start];
      if (ragged && hyphen && piece.canBreak && piece.hyphen == 0) {
        // From the last whole word up to and including the added dash.
        suffix ??= length + piece.space;
      }
      length += piece.width;
      if (start < end - 1 && piece.space > 0) {
        length += piece.space;
        spaces++;
        smallest = math.min(smallest, piece.space);
      }
      // Adding a piece can only increase the minimum line length:
      // the narrowest gap can never grow, and a new gap adds at
      // least as much width as the extra shrink it permits.
      final allowance = spaces == 0 ? 0.0 : smallest * shrink * spaces;
      if (length > target + allowance) break;
      // Leave a ragged line alone if the whole words already fill it
      // reasonably well. Earlier starts can only fill more of the line.
      if (suffix != null && length - suffix >= .75 * width) break;
      final prefix = best[start];
      if (prefix == null) continue;
      final slack = finalLine && length <= target ? 0.0 : target - length;
      final afterHyphen = start > 0 && pieces[start - 1].hyphen > 0;
      var extra = 0.0;
      double cost;
      if (ragged) {
        final shortfall = slack / width;
        cost = shortfall * shortfall + (hyphen ? .02 : 0);
      } else {
        extra = spaces == 0 ? 0.0 : slack / spaces;
        // Equal additions stretch the narrowest space most.
        final change = extra / smallest;
        if (spaces == 0 && (slack > 0 || finalLine && afterHyphen)) continue;
        if (change > limit - 1) continue;
        final ratio = change < 0 ? -change / shrink : change;
        final badness = 100 * ratio * ratio * ratio;
        cost = (1 + badness) * (1 + badness) + (hyphen ? 625 : 0);
        if (finalLine && afterHyphen) cost += 5000;
      }
      final path = _Path(
        start,
        prefix.pairs + (hyphen && afterHyphen ? 1 : 0),
        prefix.cost + cost,
        extra,
      );
      if (path.beats(best[end])) best[end] = path;
    }
  }
  if (best[n] == null) return null;
  final lines = <BookLine>[];
  for (var end = n; end > 0;) {
    final path = best[end]!;
    lines.add(BookLine(end, path.extra, end < n && pieces[end - 1].hyphen > 0));
    end = path.start;
  }
  return BookPlan(lines.reversed.toList(growable: false), ragged);
}
