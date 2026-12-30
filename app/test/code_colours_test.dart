import 'dart:collection';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart' show lists, sampled;
import 'package:lalia/core/code_colours.dart';
import 'package:lalia/core/markup.dart';

import 'support/hegel.dart';

class _Counted extends ListBase<int> {
  _Counted(this.text) : reads = List.filled(text.length, 0);
  final String text;
  final List<int> reads;
  @override
  int get length => text.length;
  @override
  int operator [](int i) {
    reads[i]++;
    return text.codeUnitAt(i);
  }

  @override
  set length(int value) => throw UnsupportedError('read only');
  @override
  void operator []=(int i, int value) => throw UnsupportedError('read only');
}

// One reading compares at most 24 places of openers with a position: each
// opener starts once at each place, so its length bounds them. Another 38
// cover token dispatch, word/number reads, the previous token's end, and
// one look ahead across a space run. A block with too many names is read
// twice: 2 * (24 + 38) = 124. Count even the unsuccessful comparisons.
// A limit on the sum alone misses a hot spot.
List<(String, CodeRole)> read(String tag, String s) {
  final input = _Counted(s);
  final runs = codeColours(tag, input);
  final over = input.reads.indexWhere((n) => n > 128);
  if (over >= 0) fail('$tag read position $over ${input.reads[over]} times');
  expect(
    input.reads.fold<int>(0, (a, b) => a + b),
    lessThanOrEqualTo(s.length * 128),
  );
  var at = 0;
  final pieces = <(String, CodeRole)>[];
  for (final (:end, :role) in runs) {
    expect(end, greaterThan(at));
    expect(role, isNot(pieces.lastOrNull?.$2));
    pieces.add((s.substring(at, end), role));
    at = end;
  }
  if (runs.isNotEmpty) expect(pieces.map((p) => p.$1).join(), s);
  return pieces;
}

const examples = {
  'rust rs': 'let',
  'dart': 'final',
  'c': 'int',
  'cpp c++': 'constexpr',
  'csharp cs c#': 'using',
  'java': 'package',
  'go': 'func',
  'swift': 'guard',
  'javascript js': 'const',
  'typescript ts': 'type',
  'python py': 'def',
  'bash sh shell': 'then',
  'json jsonl': 'true',
  'sql': 'SeLeCt',
  'diff patch': '+new',
  'yaml yml': 'yes',
  'toml': 'true',
  'ini': 'off',
  'lua': 'local',
  'kotlin kt kts': 'val',
  'php': 'echo',
  'ruby rb': 'def',
  'powershell ps1': 'FoReAcH',
  'scheme scm': 'define',
  'lisp cl': 'defun',
  'nix': 'inherit',
  'html htm': '<span',
  'xml': '</name',
  'css': 'inherit',
};

void main() {
  test('only the consumed fence word selects a reader', () {
    for (final end in ['\n', '\r', '\r\n']) {
      for (final word in ['', 'RS', 'C++', 'C#', 'file.ext', 'a_b-3', 'text']) {
        final s = '````$word${end}fn main()$end````';
        final code = codeRanges(s).single;
        expect(code.language(s), word);
        expect(s.substring(code.from, code.to), 'fn main()');
      }
    }
    expect(codeRanges('``dart\nx``'), isEmpty);
    for (final s in [
      '`rust`',
      '``dart``',
      '```rust test\nx```',
      '```json```',
    ]) {
      expect(codeRanges(s).single.language(s), isEmpty);
    }
    expect(codeRanges('```rs\nfn'), isEmpty);
    for (final tag in ['', 'text', 'unknown', 'not.dart']) {
      expect(read(tag, 'let x = 42;'), isEmpty);
    }
  });
  test(
    'each language and alias recognises a word and leaves its lookalike alone',
    () {
      expect(examples.length, 29);
      for (final entry in examples.entries) {
        final word = entry.value;
        final role = switch (word) {
          'true' || 'yes' || 'off' => CodeRole.constant,
          '+new' => CodeRole.added,
          _ => CodeRole.keyword,
        };
        for (final tag in entry.key.split(' ')) {
          expect(read(tag.toUpperCase(), word), [(word, role)], reason: tag);
          final plain = word.startsWith('<')
              ? 'just text'
              : word.startsWith('+')
              ? ' +new'
              : '${word}More';
          expect(read(tag, plain), [(plain, CodeRole.plain)], reason: tag);
        }
      }
    },
  );
  test('quotes, comment boundaries, names and whole numeric tokens', () {
    for (final (tag, text, role) in [
      ('rust', r'r##"one "# /* let */"##', CodeRole.string),
      ('rs', "'a", CodeRole.plain),
      ('rs', "'a'", CodeRole.string),
      ('rs', "'😀'", CodeRole.string),
      ('rust', 'r#let', CodeRole.plain),
      ('dart', '/* x /* y */ final */', CodeRole.comment),
      ('swift', '/* x /* y */ let */', CodeRole.comment),
      ('dart', "'''// foo\nbar'''", CodeRole.string),
      ('python', '""" # hello\n """', CodeRole.string),
      ('py', "rf'''# if\nx'''", CodeRole.string),
      ('js', '`// \${x}`', CodeRole.string),
      ('cpp', "1'000'000", CodeRole.number),
      ('c', '0xA1', CodeRole.number),
      ('go', '0b101', CodeRole.number),
      ('dart', '1_024.25e-3', CodeRole.number),
      ('dart', '1\u0301', CodeRole.number),
      ('rust', '10u32', CodeRole.number),
      ('rust', '0xFFu8', CodeRole.number),
      ('c', '1.5f', CodeRole.number),
      ('java', '10L', CodeRole.number),
      ('css', '2em', CodeRole.number),
      ('css', '10px', CodeRole.number),
      ('yaml', '2026-12-30', CodeRole.number),
      ('toml', '2026-12-30', CodeRole.number),
      ('toml', '1.2.3', CodeRole.number),
      ('cs', '@"he said ""hi"""', CodeRole.string),
      ('lisp', "'name", CodeRole.plain),
      ('scheme', "'name", CodeRole.plain),
      ('scm', '#| outer #| nested |# |#', CodeRole.comment),
      ('nix', "''a\n# b''", CodeRole.string),
      ('lua', '--[[ x\ny ]]', CodeRole.comment),
      ('yaml', "don't", CodeRole.plain),
      ('ini', "don't", CodeRole.plain),
      ('bash', r'${name}', CodeRole.variable),
      ('bash', r'$1', CodeRole.variable),
      ('bash', 'abc#def', CodeRole.plain),
      ('php', r'$echo', CodeRole.variable),
      ('ps1', r'"C:\path\"', CodeRole.string),
      ('sql', r"'C:\path\'", CodeRole.string),
      ('sql', "'it''s -- ok'", CodeRole.string),
      ('html', '<!-- <tag> -->', CodeRole.comment),
      ('xml', '</a:b', CodeRole.keyword),
      ('diff', '@@ -1 +1 @@', CodeRole.header),
      ('diff', '--- a', CodeRole.header),
      ('diff', '-old', CodeRole.removed),
      ('dart', 'ifλ', CodeRole.plain),
    ]) {
      expect(read(tag, text), [(text, role)], reason: '$tag $text');
    }
    for (final tag in ['powershell', 'nix']) {
      expect(read(tag, '5-3'), [
        ('5', CodeRole.number),
        ('-', CodeRole.plain),
        ('3', CodeRole.number),
      ], reason: tag);
    }
    for (final (tag, path, word) in [
      ('ps1', r'"C:\folder\"', 'if'),
      ('sql', r"'C:\folder\'", 'where'),
    ]) {
      expect(read(tag, '$path $word'), [
        (path, CodeRole.string),
        (' ', CodeRole.plain),
        (word, CodeRole.keyword),
      ]);
    }
    expect(read('dart', '"unfinished\\\nfinal'), [
      ('"unfinished\\', CodeRole.string),
      ('\n', CodeRole.plain),
      ('final', CodeRole.keyword),
    ]);
    expect(read('rs', '// let\r\nfn'), [
      ('// let', CodeRole.comment),
      ('\r\n', CodeRole.plain),
      ('fn', CodeRole.keyword),
    ]);
    expect(read('dart', 'Foo (Bar) if ('), [
      ('Foo', CodeRole.call),
      (' (', CodeRole.plain),
      ('Bar', CodeRole.type),
      (') ', CodeRole.plain),
      ('if', CodeRole.keyword),
      (' (', CodeRole.plain),
    ]);
  });
  test('keys use the right sign and position', () {
    for (final (tag, s, keys) in [
      ('json', r'{"key": "value", "k\"2" : true}', ['"key"', r'"k\"2"']),
      ('json', '{bare:2}', <String>[]),
      (
        'yaml',
        'url: http://x\n- name: joe\n  "title":\r\nkey:',
        ['url', 'name', '"title"', 'key'],
      ),
      ('yaml', '- not:a\ntext other: 1', <String>[]),
      ('toml', '[x]\npath.to = "a=b"', ['path.to']),
      ('ini', '  my-key = x = 1', ['my-key']),
      ('css', 'p {\n  font-size: 2em; other: 0;\n}', ['font-size']),
    ]) {
      expect(
        read(tag, s).where((p) => p.$2 == CodeRole.key).map((p) => p.$1),
        keys,
        reason: tag,
      );
    }
  });
  test('calls, types and values are told apart as in the chosen samples', () {
    Iterable<String> of(String tag, String s, CodeRole role) =>
        read(tag, s).where((p) => p.$2 == role).map((p) => p.$1);
    const rust =
        'fn free(used: &[Tile]) -> Option<u32> {\n'
        '  let n = used.iter().sum::<u32>();\n'
        '  if n != 3 { println!("x"); return None; }\n'
        '  let v = Vec::<u8>::new();\n'
        '  Some(vec! [n])\n}';
    expect(of('rust', rust, CodeRole.call), [
      'free',
      'iter',
      'sum',
      'println!',
      'new',
      'vec!',
    ]);
    expect(of('rust', rust, CodeRole.type), [
      'Tile',
      'Option',
      'u32',
      'u32',
      'Vec',
      'u8',
    ]);
    expect(of('rust', rust, CodeRole.constant), ['None', 'Some']);
    const python = 'def roll(dice):\n  return map(int, dice.split("d"))';
    expect(of('python', python, CodeRole.call), ['roll', 'map', 'split']);
    expect(of('python', python, CodeRole.type), ['int']);
    // A bracket or a capital says nothing about a call or a type here.
    for (final tag in ['sh', 'ps1', 'scheme', 'lisp', 'nix', 'json', 'sql']) {
      expect(read(tag, 'Foo (Bar)'), [('Foo (Bar)', CodeRole.plain)]);
    }
  });
  test('a block with too many names keeps its other colours', () {
    final s = 'if a(B) ' * 80;
    expect(read('dart', s).map((p) => p.$2).toSet(), {
      CodeRole.keyword,
      CodeRole.call,
      CodeRole.type,
      CodeRole.plain,
    });
    expect(read('dart', s * 2).map((p) => p.$2).toSet(), {
      CodeRole.keyword,
      CodeRole.plain,
    });
    expect(read('dart', s * 4), isEmpty);
  });
  test('the unit and merged run limits never give a partial reading', () {
    for (final n in [16383, 16384, 16385]) {
      expect(read('dart', 'a' * n).length, n > 16384 ? 0 : 1);
    }
    for (final n in [511, 512, 513]) {
      expect(
        read('dart', ('1 ' * 257).substring(0, n)).length,
        n > 512 ? 0 : n,
      );
    }
  });
  test(
    'each position has bounded work on long words, escapes and near matches',
    () {
      for (final entry in examples.keys) {
        for (final unit in [
          'a',
          '"',
          '\\',
          '(',
          '{}',
          'let n = 12; ',
          '"abc" ',
          '\t',
          '/*',
          '\r\n',
        ]) {
          final s = (unit * (16384 ~/ unit.length + 1)).substring(0, 16384);
          read(entry.split(' ').first, s);
        }
      }
      read('rust', 'r${'#' * 500}"${'"${'#' * 499}' * 30}');
      read('json', '"key"${' ' * 16000}:');
      read('dart', 'Call${'\t' * 16000}(');
      read('rust', 'abc ' * 4096);
    },
  );
  property('truncation and mixed delimiters preserve all places', (tc) {
    final tag = tc.draw(sampled(examples.keys.toList())).split(' ').first;
    final s = tc
        .draw(
          lists(
            sampled([
              'a',
              '0',
              '+',
              '/',
              '*',
              '-',
              '#',
              '\r',
              '\n',
              '\t',
              ' ',
              ':',
              '=',
              "'",
              '"',
              '\\',
              '`',
              '👩🏾‍💻',
              'á',
              'سلام',
              ';',
              '<',
              '>',
              '(',
              r'$',
            ]),
            maxSize: 120,
          ),
        )
        .join();
    expect(read(tag, s).isEmpty, s.isEmpty);
  });
}
