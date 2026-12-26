/// The commands of notes for the app.
library;

import 'dart:math' show max, min;
import 'dart:typed_data';

import 'frb/api.dart';
import 'notes.dart' show Origin, Splice, splits, visit;

/// The numbers of the core for [splice] in [seen]. The core counts Unicode
/// scalar values and Dart counts UTF-16. This is the only place that converts.
({int at, int out}) scalars(String seen, Splice splice) {
  assert(!splits(seen, splice.at) && !splits(seen, splice.end));
  return (
    at: seen.substring(0, splice.at).runes.length,
    out: seen.substring(splice.at, splice.end).runes.length,
  );
}

/// [origins] once [part] has replaced `out` characters at `at` by a text of
/// the entry [entry]. All of them count Unicode scalar values.
List<StretchDto> withPart(
  List<StretchDto> origins,
  String entry, {
  required int at,
  required int out,
  required String text,
}) {
  final now = <StretchDto>[];
  void add(StretchDto s, int from, int to) {
    if (from < to) {
      now.add(
        StretchDto(entry: s.entry, first: s.first + from, len: to - from),
      );
    }
  }

  void put() {
    final len = text.runes.length;
    if (len > 0) now.add(StretchDto(entry: entry, first: 0, len: len));
  }

  final end = at + out;
  var from = 0;
  var done = false;
  for (final s in origins) {
    add(s, 0, min(s.len, at - from));
    if (!done && from + s.len >= at) {
      put();
      done = true;
    }
    add(s, max(0, end - from), s.len);
    from += s.len;
  }
  if (!done) put();
  return now;
}

/// Where each unit of [next] is in [now], going by the names of the
/// characters, or -1 for what is new. What stayed has kept its order; should
/// another content of an entry ever break that, the character counts as new.
Origin originOf(
  String now,
  List<StretchDto> names,
  String next,
  List<StretchDto> nextNames,
) {
  assert(visit(now.length + next.length));
  // The first unit of each character of [now].
  final units = Int32List(now.length + 1);
  var count = 0;
  for (var i = 0; i < now.length; i += splits(now, i + 1) ? 2 : 1) {
    units[count++] = i;
  }
  final there = <String, List<(StretchDto, int)>>{};
  var at = 0;
  for (final s in names) {
    (there[s.entry] ??= []).add((s, at));
    at += s.len;
  }
  assert(at == count);

  final from = Origin(next.length)..fillRange(0, next.length, -1);
  final read = <String, int>{};
  var unit = 0;
  var last = -1;
  for (final s in nextNames) {
    final same = there[s.entry] ?? const [];
    var i = read[s.entry] ?? 0;
    for (var number = s.first; number < s.first + s.len; number++) {
      final two = splits(next, unit + 1);
      while (i < same.length && same[i].$1.first + same[i].$1.len <= number) {
        i++;
      }
      if (i < same.length && same[i].$1.first <= number) {
        final here = units[same[i].$2 + number - same[i].$1.first];
        if (here > last &&
            now.codeUnitAt(here) == next.codeUnitAt(unit) &&
            (!two || now.codeUnitAt(here + 1) == next.codeUnitAt(unit + 1))) {
          from[unit] = last = here;
          if (two) from[unit + 1] = last = here + 1;
        }
      }
      unit += two ? 2 : 1;
    }
    read[s.entry] = i;
  }
  assert(unit == next.length);
  return from;
}

/// Save what a person typed in [seen]. That is the text of the row whose
/// `changed` was [base], together with their own [entries] since then.
Future<AnswerDto> editNote({
  required BigInt sessionId,
  required String chatIdHex,
  required String opId,
  required String noteHex,
  required int base,
  required List<String> entries,
  required String seen,
  required Splice splice,
}) {
  final (:at, :out) = scalars(seen, splice);
  return doEditNote(
    sessionId: sessionId,
    chatIdHex: chatIdHex,
    opId: opId,
    noteHex: noteHex,
    base: base,
    entries: entries,
    at: at,
    out: out,
    text: splice.insert,
  );
}
