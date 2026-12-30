part of 'code_colours.dart';

enum _Numbers { none, decimal, radix, cpp }

class _Quote {
  const _Quote(
    this.open, {
    String? end,
    this.escape = 92,
    this.multi = false,
    this.doubleClose = false,
  }) : close = end ?? open;
  final String open, close;
  final int? escape;
  final bool multi, doubleClose;
}

class _Keys {
  const _Keys(
    this.sign, {
    this.quoted = false,
    this.anywhere = false,
    this.yaml = false,
  });
  final String sign;
  final bool quoted, anywhere, yaml;
}

class _Language {
  _Language(
    this.tags,
    String keywords, {
    String constants = '',
    String types = '',
    this.lines = const ['//'],
    this.block = ('/*', '*/'),
    this.nests = false,
    this.quotes = _both,
    this.stringPrefixes = const {},
    this.prefixes = const [],
    this.extra = '',
    this.keys,
    this.numbers = _Numbers.radix,
    this.program = true,
    bool names = true,
    this.fold = false,
    this.lineStart = false,
    this.wordStart = false,
    this.valueQuotes = false,
    this.rust = false,
    this.diff = false,
  }) : names = names && program,
       words = {
         for (final s in keywords.split(' '))
           if (s.isNotEmpty) s: CodeRole.keyword,
         for (final s in constants.split(' '))
           if (s.isNotEmpty) s: CodeRole.constant,
         for (final s in types.split(' '))
           if (s.isNotEmpty) s: CodeRole.type,
       } {
    assert(words.keys.every((s) => s.length <= 32));
    assert(quotes.length <= 12 && prefixes.length <= 3 && lines.length <= 2);
    assert(
      [
        for (final q in quotes) ...[q.open, q.close],
        for (final p in prefixes) p.$1,
        ...lines,
        if (block case (final a, final b)) ...[a, b],
      ].every((s) => s.isNotEmpty && s.length <= 5),
    );
    // Such a language can be read twice, and each place only 128 times.
    assert(
      !this.names ||
          [
                for (final q in quotes) q.open,
                for (final p in prefixes) p.$1,
                ...lines,
                if (block case (final a, _)) a,
              ].fold(0, (sum, s) => sum + s.length) <=
              24,
    );
  }
  final String tags, extra;
  final Map<String, CodeRole> words;
  final List<String> lines;
  final (String, String)? block;
  final List<_Quote> quotes;
  final Set<String> stringPrefixes;
  final List<(String, CodeRole)> prefixes;
  final _Keys? keys;
  final _Numbers numbers;
  final bool nests,
      program,
      names,
      fold,
      lineStart,
      wordStart,
      valueQuotes,
      rust,
      diff;
}

const _both = [_Quote('"'), _Quote("'")];
const _triple = [_Quote('"""', multi: true), _Quote("'''", multi: true)];
const _doubled = [
  _Quote("'", escape: null, doubleClose: true),
  _Quote('"', escape: null, doubleClose: true),
];
const _variable = (r'$', CodeRole.variable);
const _values = 'true false null';
const _control =
    'break case continue default do else for if return switch while';
const _c =
    '$_control auto char const double enum extern float goto int long register short signed sizeof static struct typedef union unsigned void volatile';
const _class = '$_control catch class finally this throw try';
const _access = 'abstract interface private protected public';
const _js =
    '$_class as async await const debugger delete export extends from function import in instanceof let new of static super typeof var void with yield';
const _jsQuotes = [_Quote('`', multi: true), ..._both];
const _config = [_Quote("'", escape: null, doubleClose: true), _Quote('"')];

// Longest opener first. Each row includes the accepted aliases. An empty
// line comment list or a null block pair switches off the C-style default.
final _languages = {
  for (final language in [
    _Language(
      'rust rs',
      'as async await break const continue crate dyn else enum extern fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait type union unsafe use where while yield',
      constants: 'true false None Some Ok Err',
      types:
          'bool char f32 f64 i8 i16 i32 i64 i128 isize str u8 u16 u32 u64 u128 usize',
      nests: true,
      rust: true,
    ),
    _Language(
      'dart',
      '$_class abstract as assert async await base const covariant deferred dynamic enum export extends extension external factory final get hide implements import in interface is late library mixin new of on operator part required rethrow sealed set show static super sync typedef var void when with yield',
      constants: _values,
      types: 'bool double int num',
      nests: true,
      quotes: const [
        _Quote('r"""', end: '"""', escape: null, multi: true),
        _Quote("r'''", end: "'''", escape: null, multi: true),
        _Quote('r"', end: '"', escape: null),
        _Quote("r'", end: "'", escape: null),
        ..._triple,
        ..._both,
      ],
    ),
    _Language(
      'c',
      '$_c inline restrict _Bool _Static_assert',
      constants: 'true false NULL',
    ),
    _Language(
      'cpp c++',
      '$_c alignas alignof bool catch class concept constexpr consteval constinit decltype delete explicit export friend inline mutable namespace new noexcept operator override private protected public requires template this throw try typename using virtual',
      constants: 'true false nullptr NULL',
      numbers: _Numbers.cpp,
    ),
    _Language(
      'csharp cs c#',
      '$_class $_access as async await base bool byte char const decimal double enum event float foreach get in int is long namespace new out override readonly ref sealed set short static string struct typeof using var virtual void yield',
      constants: _values,
      extra: '@',
      quotes: const [
        _Quote('@"', end: '"', escape: null, doubleClose: true, multi: true),
        ..._both,
      ],
    ),
    _Language(
      'java',
      '$_class $_access assert boolean byte char double enum extends final float implements import instanceof int long native new package record short static super synchronized throws var void volatile',
      constants: _values,
      quotes: const [_Quote('"""', multi: true), ..._both],
    ),
    _Language(
      'go',
      'break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var',
      constants: 'true false nil iota',
      types:
          'any bool byte complex64 complex128 error float32 float64 int int8 int16 int32 int64 rune string uint uint8 uint16 uint32 uint64 uintptr',
      quotes: const [_Quote('`', escape: null, multi: true), ..._both],
    ),
    _Language(
      'swift',
      '$_control actor as async await catch class defer enum extension fileprivate func guard import in init internal is let open private protocol public self static struct throw throws try typealias var where',
      constants: 'true false nil',
      nests: true,
      quotes: const [
        _Quote('#"', end: '"#', escape: null),
        _Quote('"""', multi: true),
        _Quote('"'),
      ],
    ),
    _Language(
      'javascript js',
      _js,
      constants: '$_values undefined NaN Infinity',
      extra: r'$',
      quotes: _jsQuotes,
    ),
    _Language(
      'typescript ts',
      '$_js $_access any boolean declare enum implements keyof never number readonly string type unknown',
      constants: '$_values undefined NaN Infinity',
      extra: r'$',
      quotes: _jsQuotes,
    ),
    _Language(
      'python py',
      'and as assert async await break class continue def del elif else except finally for from global if import in is lambda nonlocal not or pass raise return try while with yield match case',
      stringPrefixes: const {'r', 'u', 'b', 'f', 'br', 'rb', 'fr', 'rf'},
      constants: 'True False None',
      types:
          'bool bytes complex dict float frozenset int list object set str tuple',
      lines: const ['#'],
      block: null,
      quotes: const [..._triple, ..._both],
    ),
    _Language(
      'bash sh shell',
      'case do done elif else esac fi for function if in local then until while export return',
      names: false,
      constants: 'true false',
      lines: const ['#'],
      wordStart: true,
      block: null,
      prefixes: const [(r'${', CodeRole.variable), _variable],
      quotes: const [
        _Quote("'", escape: null, multi: true),
        _Quote('"', multi: true),
        _Quote('`', multi: true),
      ],
    ),
    _Language(
      'json jsonl',
      '',
      constants: _values,
      lines: const [],
      block: null,
      program: false,
      numbers: _Numbers.decimal,
      keys: const _Keys(':', quoted: true, anywhere: true),
      quotes: const [_Quote('"')],
    ),
    _Language(
      'sql',
      'all alter and as asc begin by case commit create delete desc distinct drop else end exists from group having in index inner insert into is join left like limit not on or order outer primary right rollback select set table then union update values when where with',
      constants: _values,
      fold: true,
      lines: const ['--'],
      quotes: _doubled,
      program: false,
      numbers: _Numbers.decimal,
    ),
    _Language('diff patch', '', diff: true, names: false),
    _Language(
      'yaml yml',
      '',
      constants: '$_values yes no',
      fold: true,
      lines: const ['#'],
      wordStart: true,
      block: null,
      extra: '-',
      keys: const _Keys(':', yaml: true),
      program: false,
      valueQuotes: true,
      quotes: _config,
    ),
    _Language(
      'toml',
      '',
      constants: 'true false inf nan',
      lines: const ['#'],
      block: null,
      extra: '-.',
      keys: const _Keys('='),
      program: false,
      quotes: const [..._triple, ..._config],
    ),
    _Language(
      'ini',
      '',
      constants: 'true false yes no on off',
      fold: true,
      lines: const [';', '#'],
      lineStart: true,
      block: null,
      extra: '-.',
      keys: const _Keys('='),
      program: false,
      valueQuotes: true,
      quotes: _doubled,
    ),
    _Language(
      'lua',
      'and break do else elseif end for function goto if in local not or repeat return then until while',
      constants: 'true false nil',
      lines: const ['--'],
      block: ('--[[', ']]'),
      quotes: const [
        _Quote('[[', end: ']]', escape: null, multi: true),
        ..._both,
      ],
    ),
    _Language(
      'kotlin kt kts',
      '$_access as break by catch class continue data do else enum final finally for fun if import in internal is object open operator override package return super suspend this throw try val var when while',
      constants: _values,
      nests: true,
      quotes: const [_Quote('"""', multi: true, escape: null), ..._both],
    ),
    _Language(
      'php',
      '$_class $_access and array as const echo elseif enum extends final foreach function implements include instanceof namespace new or require static use var void yield',
      constants: _values,
      fold: true,
      lines: const ['//', '#'],
      prefixes: const [_variable],
    ),
    _Language(
      'ruby rb',
      'alias and begin break case class def do else elsif end ensure for if in module next not or redo rescue retry return self super then unless until when while yield',
      constants: 'true false nil',
      lines: const ['#'],
      block: null,
      extra: '?!',
      prefixes: const [_variable, ('@', CodeRole.variable)],
    ),
    _Language(
      'powershell ps1',
      'begin break catch class continue do else elseif end finally for foreach function if in param process return switch throw trap try until while',
      names: false,
      fold: true,
      lines: const ['#'],
      block: ('<#', '#>'),
      extra: '-',
      prefixes: const [_variable],
      quotes: const [
        _Quote('"', escape: 96),
        _Quote("'", doubleClose: true, escape: null),
      ],
    ),
    _Language(
      'scheme scm',
      'and begin case cond define define-syntax do else if lambda let let* letrec or quote set! syntax-rules',
      names: false,
      constants: '#t #f',
      lines: const [';'],
      block: ('#|', '|#'),
      nests: true,
      extra: '#!?+-*/<>=',
      quotes: const [_Quote('"')],
    ),
    _Language(
      'lisp cl',
      'and case cond defmacro defun defvar do if lambda let let* loop or progn quote setf setq unless when',
      names: false,
      constants: 't nil',
      fold: true,
      lines: const [';'],
      block: ('#|', '|#'),
      nests: true,
      extra: '!?+-*/<>=',
      quotes: const [_Quote('"')],
    ),
    _Language(
      'nix',
      'assert else if in inherit let or rec then with',
      names: false,
      constants: _values,
      lines: const ['#'],
      extra: "-'",
      quotes: const [
        _Quote("''", multi: true, escape: null),
        _Quote('"', multi: true),
      ],
    ),
    _Language(
      'html htm',
      '',
      lines: const [],
      block: ('<!--', '-->'),
      extra: '-:',
      program: false,
      numbers: _Numbers.none,
      quotes: _attributeValues,
      prefixes: _tags,
    ),
    _Language(
      'xml',
      '',
      lines: const [],
      block: ('<!--', '-->'),
      extra: '-:',
      program: false,
      numbers: _Numbers.none,
      quotes: _attributeValues,
      prefixes: _tags,
    ),
    _Language(
      'css',
      'important inherit initial unset',
      lines: const [],
      extra: '-',
      program: false,
      numbers: _Numbers.decimal,
      keys: const _Keys(':'),
    ),
  ])
    for (final tag in language.tags.split(' ')) tag: language,
};

const _attributeValues = [
  _Quote('="', end: '"', escape: null, multi: true),
  _Quote("='", end: "'", escape: null, multi: true),
];
const _tags = [('</', CodeRole.keyword), ('<', CodeRole.keyword)];
