// Markdown read as blocks and spans: nothing of the source is lost,
// whatever it is, and ticking a checkbox is one small edit.

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/links.dart';
import 'package:lalia/core/markdown.dart';

import 'support/hegel.dart';

/// Lines that are nearly something, or are two things at once.
const fragments = [
  '', '   ', '\t', '\r', //
  '# Title', '#', '#NoSpace', '## Two ##', '### #', '###### six',
  '####### seven', '   # set in', '    # set in too far', '# a | b',
  '- a', '* b', '+ c', '  - nested', '    - deeper', '\t- tabbed', '-', '-no',
  '1. one', '2) two', '10. ten', '1234567890. long', '1.x', '123456789. big',
  '- [ ] todo', '- [x] done', '- [X] DONE', '  * [ ] nested todo', '+ [x]',
  '- [y] no', '-[ ] no', '- [ ]x', '- [] no', '- [  ] no', '1. [ ] ordered',
  '- [ ] a | b', '- [ ] **bold** [x] `- [ ]`',
  '| a | b |', '|---|---|', '| 1 | 2 |', 'a | b', '--- | ---', ':-: | --:',
  '| a |', '|---|', '| 1 | 2 | 3 |', '|', '||', '| - | x |', '|---|---|---|',
  r'| a \| b | c |', '- | -', '| | |', '|:--|-:|', '| -- | :: |',
  '```', '```dart', '~~~', '~~~~', '````', '``` a`b', '  ```', 'code',
  '> quote', '>', '>> deep', '> - [ ] quoted',
  '---', '***', '_ _ _', '- - -', '--', '**',
  'plain text', 'trailing  ', '**bold** and *it* and _it_', '***both***',
  '`code` and ``co`de``', '**open', '*a **b** c*', '_snake_case_', 'a_b_c',
  '`unclosed', r'\*not\* \', '* *', '*a*b*c**d**', '__strong__',
  '[web](https://example.org/a_(b))', '[doc](lalia:doc/a%20b%3Ac)',
  '[bad](javascript:alert(1))', '[file](file:///etc/passwd)', '[x](', '[x]',
  '[**b** `c`](http://x.test/)', '[doc](lalia:doc/%zz)', '[d](lalia:doc/%ff)',
  '[d](lalia:doc/)', '[a](http://u@x.test/)', '[a](HTTP://X.TEST)',
  '[a [b](https://b.test) c](https://c.test)', '[a](https://x.test/ y)',
  '😀 emoji 🎉', '\uD83D', '\uDE00 lone', 'a\uD800b', 'café',
];

const units = [
  '#', '-', '*', '+', '_', '[', ']', '(', ')', '|', '`', '~', '>', ' ', ' ', //
  '\t', '\n', '\r', 'x', 'X', '1', '.', ':', r'\', 'a', '😀', '\uDC00',
];

String noise(TestCase tc, int max) {
  final length = tc.draw(integers(min: 0, max: max));
  return [for (var i = 0; i < length; i++) tc.draw(sampled(units))].join();
}

/// A document of awkward lines, or now and then of anything at all.
String document(TestCase tc) {
  if (tc.draw(integers(min: 0, max: 5)) == 0) return noise(tc, 30);
  final out = StringBuffer();
  final lines = tc.draw(integers(min: 0, max: 8));
  for (var i = 0; i < lines; i++) {
    out.write(tc.draw(sampled(const ['', '', '', ' ', '  ', '    ', '\t'])));
    out.write(
      tc.draw(integers(min: 0, max: 7)) == 0
          ? noise(tc, 8)
          : tc.draw(sampled(fragments)),
    );
    out.write(tc.draw(sampled(const ['\n', '\n', '\n', '\r\n', ''])));
  }
  return out.toString();
}

String cut(String s, Range r) => s.substring(r.start, r.end);

/// Every range [block] points into its source with, the unit between a
/// checkbox's brackets among them.
List<Range> ranges(Block block) => switch (block) {
  Heading(:final text) ||
  Paragraph(:final text) ||
  Quote(:final text) ||
  BulletItem(:final text) ||
  OrderedItem(:final text) => [text],
  CheckItem(:final text, :final mark) => [(start: mark, end: mark + 1), text],
  TableBlock(:final header, :final rows) => [
    ...header,
    ...rows.expand((r) => r),
  ],
  CodeBlock(:final info, :final text) => [info, text],
  Rule() || Blank() => [],
};

/// What kind [block] is and what it says, wherever it is.
String said(String s, Block block) =>
    '${block.runtimeType} ${ranges(block).map((r) => cut(s, r)).toList()}';

/// [spans] and all the spans inside them.
Iterable<Span> all(List<Span> spans) sync* {
  for (final span in spans) {
    yield span;
    switch (span) {
      case Strong(:final children) ||
          Emphasis(:final children) ||
          Link(:final children):
        yield* all(children);
      case Plain() || Escape() || Code():
    }
  }
}

/// Fails unless [spans] are [start] to [end] with nothing left out,
/// and so on inside each.
void covers(String s, List<Span> spans, int start, int end) {
  var at = start;
  for (final span in spans) {
    expect(span.start, at);
    expect(span.end, greaterThan(span.start));
    at = span.end;
    final text = s.substring(span.start, span.end);
    switch (span) {
      case Plain():
        break;
      case Escape():
        expect(text, hasLength(2));
        expect(text, startsWith(r'\'));
      case Code(text: final inside):
        final ticks = inside.start - span.start;
        expect(ticks, greaterThan(0));
        expect(span.end - inside.end, ticks);
        expect(text, startsWith('`' * ticks));
        expect(text, endsWith('`' * ticks));
      case Strong(:final children):
        expect(text.substring(0, 2), anyOf('**', '__'));
        expect(text, endsWith(text.substring(0, 2)));
        covers(s, children, span.start + 2, span.end - 2);
      case Emphasis(:final children):
        expect(text[0], anyOf('*', '_'));
        expect(text, endsWith(text[0]));
        covers(s, children, span.start + 1, span.end - 1);
      case Link(:final children):
        expect(text, startsWith('['));
        expect(text, endsWith(')'));
        final label = address(s, span).start - 2;
        expect(s.substring(label, label + 2), '](');
        covers(s, children, span.start + 1, label);
    }
  }
  expect(at, end);
}

/// Where the address of [link] is written: after the label, between
/// the round brackets.
Range address(String s, Link link) {
  final labelled = link.children.isEmpty
      ? link.start + 1
      : link.children.last.end;
  return (start: labelled + 2, end: link.end - 1);
}

void main() {
  property('the blocks of any text are all of it, in order, none empty', (tc) {
    final s = document(tc);
    final parts = blocks(s);
    expect([for (final b in parts) s.substring(b.start, b.end)].join(), s);
    var at = 0;
    for (final b in parts) {
      expect(b.start, at, reason: '$parts');
      expect(b.end, greaterThan(b.start));
      at = b.end;
    }
    expect(at, s.length);
  });

  property('whatever a block points at is inside it', (tc) {
    final s = document(tc);
    for (final b in blocks(s)) {
      for (final r in ranges(b)) {
        expect(r.start, inInclusiveRange(b.start, r.end), reason: said(s, b));
        expect(r.end, inInclusiveRange(r.start, b.end), reason: said(s, b));
      }
      switch (b) {
        case Heading(:final level):
          expect(level, inInclusiveRange(1, 6));
          expect(
            s.substring(b.start, b.end).trimLeft(),
            startsWith('#' * level),
          );
        case CheckItem(:final mark, :final checked):
          expect(s[mark], anyOf(' ', 'x', 'X'));
          expect(checked, s[mark] != ' ');
          expect(s.substring(mark - 1, mark + 2), anyOf('[ ]', '[x]', '[X]'));
        case Item(:final depth):
          expect(depth, greaterThanOrEqualTo(0));
        case TableBlock(:final header, :final rows):
          expect(header, isNotEmpty);
          for (final row in [header, ...rows]) {
            for (var i = 1; i < row.length; i++) {
              expect(row[i].start, greaterThan(row[i - 1].end));
            }
          }
        case Paragraph() || CodeBlock() || Quote() || Rule() || Blank():
      }
    }
  });

  property('ticking a checkbox changes one unit and nothing else', (tc) {
    final s = document(tc);
    final before = blocks(s);
    for (var i = 0; i < before.length; i++) {
      final item = before[i];
      if (item is! CheckItem) continue;
      final splice = toggle(s, item);
      expect(splice.delete, 1);
      expect(splice.insert, hasLength(1));
      final ticked = splice.apply(s);
      expect(ticked, hasLength(s.length));
      expect(
        [
          for (var u = 0; u < s.length; u++)
            if (s.codeUnitAt(u) != ticked.codeUnitAt(u)) u,
        ],
        [item.mark],
      );
      final after = blocks(ticked);
      expect(after, hasLength(before.length));
      for (var j = 0; j < before.length; j++) {
        expect(after[j].start, before[j].start);
        expect(after[j].end, before[j].end);
        if (j != i) expect(said(ticked, after[j]), said(s, before[j]));
      }
      final flipped = after[i];
      if (flipped is! CheckItem) fail('no longer a checkbox: $flipped');
      expect(flipped.checked, !item.checked);
      expect(cut(ticked, flipped.text), cut(s, item.text));
      expect(flipped.depth, item.depth);
      // Ticked twice it is the text it was, except that X comes back x.
      final again = toggle(ticked, flipped).apply(ticked);
      expect(
        again,
        s.replaceRange(item.mark, item.mark + 1, s[item.mark].toLowerCase()),
      );
    }
  });

  property('the spans of any text are all of it, in order, none empty', (tc) {
    final s = document(tc);
    final start = tc.draw(integers(min: 0, max: s.length));
    final end = tc.draw(integers(min: start, max: s.length));
    covers(s, spans(s, start, end), start, end);
    covers(s, spans(s, 0, s.length), 0, s.length);
  });

  property('a link goes to a web address or a document and nowhere else', (tc) {
    final s = document(tc);
    for (final span in all(spans(s, 0, s.length))) {
      if (span is! Link) continue;
      final written = cut(s, address(s, span));
      switch (span) {
        case WebLink(:final uri):
          expect(webAddress(written), uri);
          expect(uri.scheme, anyOf('http', 'https'));
        case DocLink(:final doc):
          expect(written, startsWith('lalia:doc/'));
          expect(doc, isNotEmpty);
          expect(Uri.decodeComponent(written.substring(10)), doc);
      }
    }
  });

  test('a document as people write one reads as its parts', () {
    final parts = blocks(weekend);
    expect(
      [
        for (final b in parts)
          if (b is! Blank) said(weekend, b),
      ],
      [
        'Heading [Cabin weekend]',
        'Paragraph [*Three days by the lake, 14–16 June*]',
        'TableBlock [Day, Plan, Driver, Friday, Drive up, light the stove, '
            'Maya, Saturday, Hike to the falls, Ron, Sunday, Clean up, '
            'home by six, Christy]',
        'Heading [Food & supplies]',
        'CheckItem [x, Noodles, tofu and peanut sauce]',
        'CheckItem [ , Coffee for **eight**]',
        'CheckItem [ , Firewood]',
        'CheckItem [X, Board games]',
        'Heading [Still deciding]',
        'BulletItem [Who brings the canoe]',
        'BulletItem [Film for Saturday night: [Forest at dusk]'
            '(https://films.example/forest-at-dusk)]',
        'BulletItem [See the [packing list](lalia:doc/packing%20list)]',
      ],
    );
    final table = parts.whereType<TableBlock>().single;
    expect(table.header, hasLength(3));
    expect(
      [for (final row in table.rows) cut(weekend, row.first)],
      ['Friday', 'Saturday', 'Sunday'],
    );
    expect(
      [
        for (final b in parts)
          if (b is Heading) b.level,
      ],
      [1, 2, 2],
    );
    expect(
      [
        for (final b in parts)
          if (b is CheckItem) b.checked,
      ],
      [true, false, false, true],
    );
    final subtitle = parts.whereType<Paragraph>().single.text;
    expect(
      spans(weekend, subtitle.start, subtitle.end).single,
      isA<Emphasis>(),
    );
  });

  test('a heading has one to six hashes, a space, and its text', () {
    List<Object> heading(String s) => [
      for (final b in blocks(s))
        if (b is Heading) ...[b.level, cut(s, b.text)] else b.runtimeType,
    ];
    expect(heading('# One\n'), [1, 'One']);
    expect(heading('###### Six'), [6, 'Six']);
    expect(heading('## Closed ##  \r\n'), [2, 'Closed']);
    expect(heading('# C# and F#'), [1, 'C# and F#']);
    expect(heading('#'), [1, '']);
    expect(heading('####### Seven'), [Paragraph]);
    expect(heading('#hashtag'), [Paragraph]);
  });

  test('lines of text with no blank line between are one paragraph', () {
    const s = 'one\r\n  two  \nthree\n\nfour';
    final parts = blocks(s);
    expect(
      [for (final b in parts) said(s, b)],
      ['Paragraph [one\r\n  two  \nthree]', 'Blank []', 'Paragraph [four]'],
    );
    expect(
      s.substring(parts[0].start, parts[0].end),
      'one\r\n  two  \nthree\n',
    );
  });

  test('list items nest by how far they are set in', () {
    const s = '- a\n  - b\n      1. c\n  * d\n\n+ e\ntext\n    - f\n';
    expect(
      [
        for (final b in blocks(s))
          if (b is Item) '${b.runtimeType} ${b.depth} ${cut(s, b.text)}',
      ],
      [
        'BulletItem 0 a',
        'BulletItem 1 b',
        'OrderedItem 2 c',
        'BulletItem 1 d',
        'BulletItem 0 e',
        'BulletItem 0 f',
      ],
    );
  });

  test('an ordered item keeps its number', () {
    const s = '1. one\n7) seven\n1.5 is not\n';
    final parts = blocks(s);
    expect(
      [
        for (final b in parts)
          if (b is OrderedItem) b.number,
      ],
      [1, 7],
    );
    expect(parts.last, isA<Paragraph>());
  });

  test('a checkbox is a bullet, a space and one of three boxes', () {
    const s = '- [ ] a\n* [x] b\n+ [X] c\n- [y] d\n-[ ] e\n- [ ]f\n- []\n';
    final parts = blocks(s);
    expect(
      [
        for (final b in parts)
          if (b is CheckItem) '${b.checked} ${s[b.mark]}',
      ],
      ['false  ', 'true x', 'true X'],
    );
    expect(
      [for (final b in parts) b.runtimeType],
      [
        CheckItem, CheckItem, CheckItem, BulletItem, Paragraph, BulletItem, //
        BulletItem,
      ],
    );
  });

  test('ticking writes an x and unticking a space', () {
    const s = 'To do\n- [ ] a\n- [X] b\n';
    final [a, b] = blocks(s).whereType<CheckItem>().toList();
    expect(toggle(s, a).apply(s), 'To do\n- [x] a\n- [X] b\n');
    expect(toggle(s, b).apply(s), 'To do\n- [ ] a\n- [ ] b\n');
  });

  test('a table needs a header and a row of dashes of the same width', () {
    const s = '| a | b |\n|:--|--:|\n| 1 | 2 | 3 |\n| 4 |\nafter\n';
    final [table, after] = blocks(s);
    if (table is! TableBlock) fail('$table');
    expect([for (final c in table.header) cut(s, c)], ['a', 'b']);
    expect(
      [
        for (final row in table.rows) [for (final c in row) cut(s, c)],
      ],
      [
        ['1', '2', '3'],
        ['4'],
      ],
    );
    expect(after, isA<Paragraph>());
    for (final broken in [
      '| a | b |\n|---|\n| 1 | 2 |\n',
      '| a | b |\n| 1 | 2 |\n',
      '| a | b |\n|---|-x-|\n',
      'a\n-\n',
      '| a | b |\n\n|---|---|\n',
    ]) {
      expect(blocks(broken), everyElement(isNot(isA<TableBlock>())));
    }
  });

  test('a pipe after a backslash does not end a cell', () {
    const s =
        r'a \| b | c'
        '\n---|---\n';
    final table = blocks(s).single;
    if (table is! TableBlock) fail('$table');
    expect([for (final c in table.header) cut(s, c)], [r'a \| b', 'c']);
  });

  test('a fence holds its lines until one closes it, or to the end', () {
    const s = '```dart\n# not a heading\n- [ ] not a box\n```\nafter\n';
    final [code, after] = blocks(s);
    if (code is! CodeBlock) fail('$code');
    expect(cut(s, code.info), 'dart');
    expect(cut(s, code.text), '# not a heading\n- [ ] not a box\n');
    expect(after, isA<Paragraph>());

    const open = 'before\n~~~\n```\ncode';
    final unclosed = blocks(open).last;
    if (unclosed is! CodeBlock) fail('$unclosed');
    expect(cut(open, unclosed.text), '```\ncode');
    expect(unclosed.end, open.length);
  });

  test('quotes, rules and blank lines are told apart', () {
    const s = '> said\n>\n\n \n---\n* * *\n- - \n';
    expect(
      [for (final b in blocks(s)) said(s, b)],
      [
        'Quote [said]',
        'Quote []',
        'Blank []',
        'Rule []',
        'Rule []',
        'BulletItem [-]',
      ],
    );
  });

  test('no text has no blocks', () {
    expect(blocks(''), isEmpty);
    expect(spans('', 0, 0), isEmpty);
  });

  test('markers in pairs are spans and markers alone are text', () {
    String read(String s) => [
      for (final span in spans(s, 0, s.length))
        '${span.runtimeType}(${s.substring(span.start, span.end)})',
    ].join(' ');
    expect(read('a **b** c'), 'Plain(a ) Strong(**b**) Plain( c)');
    expect(read('*a* _b_'), 'Emphasis(*a*) Plain( ) Emphasis(_b_)');
    expect(read('`a*b*` ``c`d``'), 'Code(`a*b*`) Plain( ) Code(``c`d``)');
    expect(read('**a *b* c**'), 'Strong(**a *b* c**)');
    expect(read('***a***'), 'Strong(***a***)');
    expect(
      read('snake_case_name 2 * 3 * 4'),
      'Plain(snake_case_name 2 * 3 * 4)',
    );
    expect(read('**a'), 'Plain(**a)');
    expect(read('**a*'), 'Plain(*) Emphasis(*a*)');
    expect(read('`a'), 'Plain(`a)');
    expect(read(r'\*a\*'), r'Escape(\*) Plain(a) Escape(\*)');
    expect(read(r'*a \* b*'), r'Emphasis(*a \* b*)');
    final [strong] = spans('***a***', 0, 7);
    if (strong is! Strong) fail('$strong');
    expect(strong.children.single, isA<Emphasis>());
  });

  test('only web addresses and documents are links', () {
    Object? target(String s) => switch (spans(s, 0, s.length)) {
      [WebLink(:final uri)] => uri,
      [DocLink(:final doc)] => doc,
      final other => [for (final span in other) span.runtimeType],
    };
    expect(
      target('[a](https://example.org/x_(y))'),
      Uri.parse('https://example.org/x_(y)'),
    );
    expect(target('[a](http://example.org)'), Uri.parse('http://example.org'));
    expect(target('[a](lalia:doc/plan)'), 'plan');
    expect(target('[a](lalia:doc/a%20b%3A%F0%9F%98%80)'), 'a b:😀');
    for (final plain in [
      '[a](javascript:alert(1))',
      '[a](file:///etc/passwd)',
      '[a](lalia:doc/)',
      '[a](lalia:doc/%zz)',
      '[a](lalia:doc/%ff)',
      '[a](lalia:chat/x)',
      '[a](https://user@example.org/)',
      '[a](https://example.org/ x)',
      '[a](/relative)',
      '[a](https://example.org',
      '[a] (https://example.org)',
    ]) {
      expect(target(plain), [Plain], reason: plain);
    }
  });

  test('the last marker of a run that opens nothing can still open', () {
    const s = '**a*';
    final found = spans(s, 0, s.length);
    expect(found.map((x) => x.runtimeType), [Plain, Emphasis]);
    expect((found[0].start, found[0].end), (0, 1));
    expect((found[1].start, found[1].end), (1, 4));
    const long = '*****a*';
    final tail = spans(long, 0, long.length).last;
    expect(tail, isA<Emphasis>());
    expect((tail.start, tail.end), (4, 7));
  });

  test('markers a thousand deep and lines a mile long are still read', () {
    for (final s in [
      '${'*_' * 5000}a${'_*' * 5000}',
      '[' * 20000,
      '[x](a' * 5000,
      '${'`' * 9999}a',
      '> ' * 20000,
      '${'  ' * 20000}- a',
      '${'|' * 20000}\n${'|-' * 20000}',
      '*a ' * 20000,
      // Runs that open nothing: read once, not once from every marker.
      '${'*' * 200000}a',
      'a ${'_' * 200000} b',
      '${'*' * 100000}a*',
      // And plain text is not read as a run at all.
      'a' * 200000,
      ' ' * 200000,
      ']' * 200000,
    ]) {
      final parts = blocks(s);
      expect(parts.first.start, 0);
      expect(parts.last.end, s.length);
      covers(s, spans(s, 0, s.length), 0, s.length);
    }
  });
}

/// A plan for a weekend, as in the design: a title and a line under it,
/// a table of three days, things to tick off and things undecided.
const weekend = '''
# Cabin weekend

*Three days by the lake, 14–16 June*

| Day      | Plan                     | Driver  |
|----------|--------------------------|---------|
| Friday   | Drive up, light the stove | Maya    |
| Saturday | Hike to the falls        | Ron     |
| Sunday   | Clean up, home by six    | Christy |

## Food & supplies

- [x] Noodles, tofu and peanut sauce
- [ ] Coffee for **eight**
- [ ] Firewood
- [X] Board games

## Still deciding

- Who brings the canoe
- Film for Saturday night: [Forest at dusk](https://films.example/forest-at-dusk)
- See the [packing list](lalia:doc/packing%20list)
''';
