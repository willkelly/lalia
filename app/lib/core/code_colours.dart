/// An optional lexical reading of a whole code block. The caller keeps
/// the text. All ends are exclusive UTF-16 positions in that text.
library;

part 'code_languages.dart';

enum CodeRole {
  plain,
  keyword,
  constant,
  number,
  string,
  comment,
  key,
  variable,
  header,
  added,
  removed,
  call,
  type,
}

typedef CodeRun = ({int end, CodeRole role});
const codeColourLimit = 16384;

/// Return no runs for ordinary ink. Pass [String.codeUnits] so the same
/// reader can also be used with a list that counts visits to each place.
List<CodeRun> codeColours(String tag, List<int> text) {
  if (tag.isEmpty ||
      tag.length > 16 ||
      text.isEmpty ||
      text.length > codeColourLimit) {
    return const [];
  }
  final language = _languages[tag.toLowerCase()];
  if (language == null) return const [];
  // Names and types make many more runs. A long block goes without them
  // before it goes without any colour.
  if (language.names) {
    final runs = _Reader(language, text, true).read();
    if (runs.isNotEmpty) return runs;
  }
  return _Reader(language, text, false).read();
}

bool _space(int c) => c == 32 || c == 9;
bool _break(int c) =>
    c == 10 || c == 13 || c == 0x85 || c == 0x2028 || c == 0x2029;
bool _digit(int c) => c >= 48 && c <= 57;
bool _upper(int c) => c >= 65 && c <= 90;
bool _letter(int c) =>
    _upper(c) || c >= 97 && c <= 122 || c == 95 || c >= 128 && !_break(c);

class _Reader {
  _Reader(this.lang, this.text, this.names);
  final _Language lang;
  final List<int> text;
  final bool names;
  int pos = 0;
  bool first = true;
  bool afterDash = false;

  int at(int i) => i < 0 || i >= text.length ? -1 : text[i];
  int get here => at(pos);
  bool matches(String s) {
    for (var j = 0; j < s.length; j++) {
      if (at(pos + j) != s.codeUnitAt(j)) return false;
    }
    return true;
  }

  List<CodeRun> read() {
    final runs = <CodeRun>[];
    CodeRole? previous;
    while (pos < text.length) {
      final start = pos;
      final c = here;
      final role = lang.diff ? diff() : token(c);
      assert(pos > start && pos <= text.length);
      if (_break(c)) {
        first = true;
        afterDash = false;
      } else if (!_space(c)) {
        afterDash = first && c == 45 && _space(here);
        first = false;
      }
      if (previous != null && previous != role) {
        if (runs.length == 511) return const [];
        runs.add((end: start, role: previous));
      }
      previous = role;
    }
    if (previous != null) runs.add((end: pos, role: previous));
    return runs;
  }

  void line() {
    while (pos < text.length && !_break(here)) {
      pos++;
    }
  }

  CodeRole diff() {
    if (_break(here)) {
      pos++;
      return CodeRole.plain;
    }
    final role =
        matches('@@') ||
            matches('--- ') ||
            matches('+++ ') ||
            matches('diff --git ')
        ? CodeRole.header
        : switch (here) {
            43 => CodeRole.added,
            45 => CodeRole.removed,
            _ => CodeRole.plain,
          };
    line();
    return role;
  }

  CodeRole token(int c) {
    if (_space(c) || _break(c)) {
      pos++;
      return CodeRole.plain;
    }
    if (lang.block case (final open, final close)) {
      if (matches(open)) {
        pos += open.length;
        var depth = 1;
        while (depth > 0 && pos < text.length) {
          if (matches(close)) {
            pos += close.length;
            depth--;
          } else if (lang.nests && matches(open)) {
            pos += open.length;
            depth++;
          } else {
            pos++;
          }
        }
        return CodeRole.comment;
      }
    }
    for (final mark in lang.lines) {
      if (matches(mark) &&
          (first ||
              !lang.lineStart &&
                  (!lang.wordStart ||
                      _space(at(pos - 1)) ||
                      ';|&()'.codeUnits.contains(at(pos - 1))))) {
        line();
        return CodeRole.comment;
      }
    }
    if (lang.rust) {
      if (matches('r"') || matches('r#') || matches('br"') || matches('br#')) {
        return rawString();
      }
      final width = (at(pos + 1) & 0xfc00) == 0xd800 ? 2 : 1;
      if (c == 39 && _letter(at(pos + 1)) && at(pos + 1 + width) != 39) {
        pos++;
        word();
        return CodeRole.plain;
      }
    }
    for (final q in lang.quotes) {
      if (matches(q.open) &&
          (!lang.valueQuotes ||
              first ||
              _space(at(pos - 1)) ||
              ':=,[{'.codeUnits.contains(at(pos - 1)))) {
        return quoted(q);
      }
    }
    for (final (prefix, role) in lang.prefixes) {
      if (!matches(prefix)) continue;
      final next = at(pos + prefix.length);
      if (!_letter(next) && !_digit(next)) continue;
      pos += prefix.length;
      word();
      if (prefix.endsWith('{') && here == 125) pos++;
      return role;
    }
    if (_digit(c) && lang.numbers != _Numbers.none) {
      number();
      // Keep suffixes such as u32 and em. In data, keep dates too.
      word(extra: !lang.program);
      return CodeRole.number;
    }
    // A sign before a digit in a program is an operator, even when it
    // can also start a name. Otherwise the minus in 5-3 would take 3.
    if (lang.program && (c == 43 || c == 45) && _digit(at(pos + 1))) {
      pos++;
      return CodeRole.plain;
    }
    if (_letter(c) || lang.extra.codeUnits.contains(c)) {
      final start = pos;
      word();
      if (key(quoted: false)) return CodeRole.key;
      // Index only this word. A ranged iterable conversion can visit
      // the entire prefix again for each word in a counted input.
      if (pos - start <= 32) {
        final s = String.fromCharCodes([
          for (var i = start; i < pos; i++) at(i),
        ]);
        if (lang.stringPrefixes.isNotEmpty &&
            lang.stringPrefixes.contains(s.toLowerCase())) {
          for (final q in lang.quotes) {
            if (matches(q.open)) return quoted(q);
          }
        }
        final role = lang.words[lang.fold ? s.toLowerCase() : s];
        if (role != null && (names || role != CodeRole.type)) return role;
      }
      if (names) {
        if (at(nextNonSpace(pos)) == 40) return CodeRole.call;
        if (lang.rust && !_upper(c)) {
          // `vec![1]` and `sum::<u32>()`. In `a != b` nothing opens.
          if (here == 33 &&
              '([{'.codeUnits.contains(at(nextNonSpace(pos + 1)))) {
            pos++;
            return CodeRole.call;
          }
          if (matches('::<')) return CodeRole.call;
        }
        if (_upper(c)) return CodeRole.type;
      }
      return CodeRole.plain;
    }
    pos++;
    return CodeRole.plain;
  }

  void word({bool extra = true}) {
    while (pos < text.length) {
      final c = here;
      if (!_letter(c) &&
          !_digit(c) &&
          !(extra && lang.extra.codeUnits.contains(c))) {
        break;
      }
      pos++;
    }
  }

  int nextNonSpace(int i) {
    while (_space(at(i))) {
      i++;
    }
    return i;
  }

  bool key({required bool quoted}) {
    final rule = lang.keys;
    if (rule == null ||
        !quoted && rule.quoted ||
        !first && !rule.anywhere && !(rule.yaml && afterDash)) {
      return false;
    }
    final i = nextNonSpace(pos);
    if (at(i) != rule.sign.codeUnitAt(0)) return false;
    final next = at(i + 1);
    return !rule.yaml || next == -1 || _space(next) || _break(next);
  }

  CodeRole quoted(_Quote q) {
    pos += q.open.length;
    while (pos < text.length) {
      if (!q.multi && _break(here)) break;
      if (matches(q.close)) {
        pos += q.close.length;
        if (!q.doubleClose || !matches(q.close)) {
          return key(quoted: true) ? CodeRole.key : CodeRole.string;
        }
        pos += q.close.length;
      } else if (here == q.escape &&
          pos + 1 < text.length &&
          (q.multi || !_break(at(pos + 1)))) {
        pos += 2;
      } else {
        pos++;
      }
    }
    return CodeRole.string;
  }

  // Count hashes once at the opener and consume a failed closer's
  // hashes before looking for another quote. No variable-width search.
  CodeRole rawString() {
    pos += here == 98 ? 2 : 1;
    final start = pos;
    while (here == 35) {
      pos++;
    }
    final hashes = pos - start;
    if (here != 34) {
      word();
      return CodeRole.plain;
    }
    pos++;
    while (pos < text.length) {
      if (at(pos++) != 34) continue;
      var found = 0;
      while (found < hashes && here == 35) {
        pos++;
        found++;
      }
      if (found == hashes) break;
    }
    return CodeRole.string;
  }

  void number() {
    final form = lang.numbers;
    final group = form == _Numbers.cpp
        ? 39
        : form == _Numbers.decimal
        ? -1
        : 95;
    bool digit(int c, int radix) => _digit(c)
        ? c - 48 < radix
        : radix == 16 && (c | 32) >= 97 && (c | 32) <= 102;
    void digits(int radix) {
      while (digit(here, radix) || here == group && digit(at(pos + 1), radix)) {
        pos++;
      }
    }

    if (here == 48 && form != _Numbers.decimal) {
      final radix = switch (at(pos + 1) | 32) {
        120 => 16,
        98 => 2,
        111 => 8,
        _ => 0,
      };
      if (radix != 0 && digit(at(pos + 2), radix)) {
        pos += 2;
        digits(radix);
        return;
      }
    }
    digits(10);
    if (here == 46 && _digit(at(pos + 1))) {
      pos++;
      digits(10);
    }
    if ((here | 32) == 101) {
      var i = pos + 1;
      if (at(i) == 43 || at(i) == 45) i++;
      if (_digit(at(i))) {
        pos = i;
        digits(10);
      }
    }
  }
}
