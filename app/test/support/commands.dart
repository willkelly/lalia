import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'dart:convert';

import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_files.dart';

/// Small pools, so that generated commands collide with each other often.
const chatPool = ['#dev', '@mira', '#general', '#woodworking', '#nope'];
const idPool = ['m1', 'm2', 'm3', 'm4'];
const textPool = [
  'hi',
  'a b',
  'Need a lift?',
  '',
  '  ',
  '\n',
  ' x ',
  'See https://example.org/',
];
const emojiPool = ['❤️', '👍', ''];
const memberPool = ['mira', 'noah', 'will', ' '];
const kindPool = ['peer', 'history', 'device', 'bogus'];

/// Few letters, so that a generated note text often shares runs with
/// the one before it, among them one two units long, marks that join
/// their neighbours into one cluster, and the makings of a title.
const letterPool = ['a', 'b', '\n', '😀', '# ', ' ', '\u0301', '\u200d', '\r'];

String drawNoteText(TestCase tc, {int max = 6}) =>
    tc.draw(lists(sampled(letterPool), maxSize: max)).join();

/// Where a pair of surrogates in [text] would be cut in two at [i].
bool _cuts(String text, int i) =>
    i < text.length && text.codeUnitAt(i) & 0xFC00 == 0xDC00;

/// What an edit may call itself, and what it may not.
const tokenPool = ['t1', 't2', 'A_z-09', '', 'a b', 'é', null];

/// Integers at the edges of what a field may hold: nothing, and the most
/// that 32 bits, a double and 64 bits count without loss.
const extremes = [0, 2147483648, 9007199254740992, 9223372036854775807];

/// Values of the wrong shape for any field.
const junkPool = <Object?>[null, 7, -1, true, '', ' ', 1.5, [], {}];

/// Registrations as `doc/sim-account.md` tells them, and what the
/// simulator makes of misuse.
final accountScripts = <String, List<String>>{
  'registering': [
    '{"op":"snapshot"}',
    '{"op":"register_status","seq":1}',
    '{"op":"register_finish","code":"01234567","seq":2}',
    '{"op":"account_confirm","seq":3}',
    '{"op":"register_begin","seq":4}',
    '{"op":"submit","chat":"#general","id":"m1","text":"hi","seq":5}',
    '{"op":"register_finish","code":"01234567","seq":6}',
    '{"op":"register_status","seq":7}',
    '{"op":"account_confirm","seq":8}',
    '{"op":"register_finish","code":"11111111","seq":9}',
    '{"op":"register_begin","seq":10}',
    '{"op":"account_confirm","seq":11}',
    '{"op":"register_finish","code":"11111111","seq":12}',
    '{"op":"register_finish","code":"11111111","seq":13}',
    '{"op":"register_finish","code":"1111","seq":14}',
    '{"op":"register_finish","code":"11111111","seq":15}',
    '{"op":"register_status","seq":16}',
    '{"op":"register_finish","code":"11111111","seq":17}',
    '{"op":"register_finish","code":"01234567","seq":18}',
    '{"op":"register_status","seq":19}',
    '{"op":"account_confirm","seq":20}',
    '{"op":"register_cancel","seq":21}',
    '{"op":"register_finish","code":"01234567","seq":22}',
    '{"op":"snapshot","limit":2,"seq":23}',
    '{"op":"register_begin","seq":24}',
    '{"op":"register_finish","code":"00000000","seq":25}',
    '{"op":"account_confirm","seq":26}',
    '{"op":"register_cancel","seq":27}',
  ],
  'a request held back, released, cancelled and expired': [
    // The simulator's own example.
    '{"op":"account_hold","seq":10,"request":{"op":"register_begin","seq":11}}',
    '{"op":"register_status","seq":12}',
    '{"op":"submit","chat":"#general","id":"m1","text":"hi","seq":112}',
    '{"op":"account_hold","seq":113,"request":{"op":"register_status","seq":1}}',
    '{"op":"account_confirm","seq":114}',
    '{"op":"register_cancel","seq":13}',
    '{"op":"register_cancel","seq":113}',
    '{"op":"account_hold","seq":14,"request":{"op":"register_status","seq":15}}',
    '{"op":"account_release","seq":16}',
    '{"op":"account_release","seq":17}',
    // What cannot be held: nothing, a cancel, a hold, a request
    // without a number or a code that is none.
    '{"op":"account_hold","seq":18}',
    '{"op":"account_hold","seq":19,"request":{"op":"register_cancel","seq":3}}',
    '{"op":"account_hold","seq":20,"request":{"op":"account_hold","seq":3}}',
    '{"op":"account_hold","seq":21,"request":{"op":"register_status"}}',
    '{"op":"account_hold","seq":22,"request":{"op":"register_status","seq":-1}}',
    '{"op":"account_hold","seq":23,"request":{"op":"register_finish","code":"1","seq":4}}',
    '{"op":"account_hold","seq":-1,"request":{"op":"register_status","seq":4}}',
    '{"op":"account_hold","seq":24,"request":"register_status"}',
    // A begin held back and released gives its page in the completion;
    // a failure asked for waits for the release.
    '{"op":"account_error","error_kind":"rate_limited","retry_after":7,"seq":25}',
    '{"op":"account_hold","seq":26,"request":{"op":"register_begin","seq":27}}',
    '{"op":"register_cancel","seq":28}',
    '{"op":"account_hold","seq":29,"request":{"op":"register_begin","seq":30}}',
    '{"op":"account_release","seq":31}',
    '{"op":"account_hold","seq":32,"request":{"op":"register_begin","seq":33}}',
    '{"op":"account_release","seq":34}',
    '{"op":"account_confirm","seq":35}',
    '{"op":"account_hold","seq":36,"request":{"op":"register_finish","code":"76543210","seq":37}}',
    '{"op":"account_error","error_kind":"transport_error","seq":38}',
    '{"op":"account_expire","seq":39}',
    '{"op":"account_release","seq":40}',
    '{"op":"account_release","seq":41}',
    // The attempt has run out and nobody has been told.
    '{"op":"register_finish","code":"01234567","seq":42}',
    '{"op":"account_expire","seq":43}',
    '{"op":"account_confirm","seq":44}',
    '{"op":"register_begin","seq":45}',
    '{"op":"account_expire","seq":46}',
    '{"op":"register_status","seq":47}',
    '{"op":"register_begin","seq":48}',
    '{"op":"account_confirm","seq":49}',
    '{"op":"account_expire","seq":50}',
    '{"op":"register_finish","code":"01234567","seq":51}',
    '{"op":"register_status","seq":52}',
    // Spent guesses: only a new begin makes a confirmation count.
    '{"op":"register_begin","seq":53}',
    '{"op":"account_confirm","seq":54}',
    for (var i = 0; i < 5; i++)
      '{"op":"register_finish","code":"11111111","seq":${55 + i}}',
    '{"op":"account_confirm","seq":60}',
    '{"op":"register_status","seq":61}',
    '{"op":"register_begin","seq":62}',
    '{"op":"account_confirm","seq":63}',
    '{"op":"register_finish","code":"01234567","seq":64}',
    '{"op":"account_expire","seq":65}',
    '{"op":"account_hold","seq":66,"request":{"op":"register_finish","code":"1","seq":4}}',
    '{"op":"account_hold","seq":67,"request":{"op":"register_status","seq":68}}',
    '{"op":"account_release","seq":69}',
  ],
  'failures asked for': [
    '{"op":"account_error","error_kind":"rate_limited","retry_after":30,"seq":1}',
    '{"op":"account_error","error_kind":"nonsense","seq":2}',
    '{"op":"account_error","error_kind":"transport_error","retry_after":1}',
    '{"op":"account_error","error_kind":"rate_limited","retry_after":null}',
    '{"op":"account_error","error_kind":"rate_limited","retry_after":4294967296}',
    '{"op":"account_error","error_kind":"rate_limited","retry_after":1.0}',
    '{"op":"account_error","seq":3}',
    '{"op":"register_finish","code":"x","seq":4}',
    '{"op":"register_begin","seq":-1}',
    '{"op":"register_begin","seq":"5"}',
    '{"op":"snapshot","seq":6}',
    '{"op":"register_cancel","seq":7}',
    '{"op":"register_cancel","seq":8}',
    '{"op":"account_error","error_kind":"rate_limited","seq":9}',
    '{"op":"account_error","error_kind":"transport_error","seq":10}',
    '{"op":"register_begin","seq":11}',
    '{"op":"register_begin","seq":12}',
    '{"op":"account_confirm","seq":13}',
    '{"op":"account_error","error_kind":"account_disabled","seq":14}',
    '{"op":"register_finish","code":"01234567","seq":15}',
    '{"op":"register_status","seq":16}',
    '{"op":"register_begin","seq":17}',
    '{"op":"account_confirm","seq":18}',
    '{"op":"register_finish","code":"01234567","seq":19}',
    '{"op":"account_error","error_kind":"account_disabled","seq":20}',
    '{"op":"register_cancel","seq":21}',
    '{"op":"register_status","seq":22}',
    '{"op":"account_error","error_kind":"rate_limited","retry_after":4294967295}',
    '{"op":"register_status","seq":9223372036854775807}',
    '{"op":"register_status","seq":1e3}',
    '{"op":"account_confirm","seq":1.5}',
    '{"op":"register_finish","seq":23}',
    '{"op":"register_finish","code":12345678,"seq":24}',
    '{"op":"register_finish","code":"\\ud800","seq":25}',
    '{"op":"register_bogus","seq":26}',
    '{"op":"account_error","error_kind":"rate_limited","retry_after":0}',
    '{"op":"register_status","seq":27}',
  ],
};

/// Delivery stories whose outcome depends on the order of events, as
/// protocol lines.  Each is checked on the reference machine and replayed
/// through the real core.
final deliveryScripts = <String, List<String>>{
  'only the web link beside a note can have a preview': [
    '{"op":"submit","chat":"#dev","id":"m1","text":"lalia:doc/%23dev/notes https://example.org/"}',
    for (final url in ['lalia:doc/%23dev/notes', 'https://example.org/'])
      Command.preview('#dev', 'm1', LinkPreview(url, 'Title', '')).encode(42),
  ],
  'immutable preview metadata': [
    '{"op":"submit","chat":"#dev","id":"m1","text":"See https://example.org/ ftp://example.org/"}',
    for (final (id, url, title) in [
      ('missing', 'https://example.org/', 'Missing'),
      ('m1', 'https://example.net/', 'Not in message'),
      ('m1', 'https://example.org', 'Prefix only'),
      ('m1', 'ftp://example.org/', 'Unsupported'),
      ('m1', 'https://example.org/', ' '),
      ('m1', 'https://example.org/', 'é' * 513),
      ('m1', 'https://example.org/', 'First'),
      ('m1', 'https://example.org/', 'First'),
      ('m1', 'https://example.org/', 'Different'),
    ])
      Command.preview('#dev', id, LinkPreview(url, title, '')).encode(42),
  ],
  'a retry after a late receipt': [
    '{"op":"online","value":true}',
    '{"op":"submit","chat":"#dev","id":"m1","text":"hi","reply":null}',
    '{"op":"timeout","chat":"#dev","id":"m1","attempt":1}',
    '{"op":"receipt","chat":"#dev","id":"m1","kind":"peer"}',
    '{"op":"retry","chat":"#dev","id":"m1"}',
  ],
  'a rejection after a timeout': [
    '{"op":"online","value":true}',
    '{"op":"submit","chat":"#dev","id":"m1","text":"hi","reply":null}',
    '{"op":"timeout","chat":"#dev","id":"m1","attempt":1}',
    '{"op":"reject","chat":"#dev","id":"m1","attempt":1,"reason":"banned"}',
  ],
  'a receipt after a rejection': [
    '{"op":"online","value":true}',
    '{"op":"submit","chat":"#dev","id":"m1","text":"hi","reply":null}',
    '{"op":"reject","chat":"#dev","id":"m1","attempt":1,"reason":"banned"}',
    '{"op":"receipt","chat":"#dev","id":"m1","kind":"peer"}',
  ],
};

String _edit(int base, String text, [String? token]) => Command.edit(
  chat: '#dev',
  id: 'notes',
  base: base,
  text: text,
  editToken: token,
).encode(7);

String _select(int base, int? anchor, int? head) => Command.docSelection(
  chat: '#dev',
  id: 'notes',
  base: base,
  anchor: anchor,
  head: head,
).encode(8);

String _edited(int at, int delete, String insert, {String author = 'mira'}) =>
    Command.edited(
      chat: '#dev',
      id: 'notes',
      author: author,
      at: at,
      delete: delete,
      insert: insert,
    ).encode();

String _docReceipt(int revision, String kind) => Command.docReceipt(
  chat: '#dev',
  id: 'notes',
  revision: revision,
  kind: kind,
).encode();

String _access(bool editable) =>
    Command.docAccess(chat: '#dev', id: 'notes', editable: editable).encode();

/// Stories of a shared note, as protocol lines.  Each is checked on the
/// reference machine and replayed through the real core.
final noteScripts = <String, List<String>>{
  'the contract\'s note commands': [
    _edit(0, 'Bring a cable'),
    _edited(13, 0, '\nMeet at six'),
    _docReceipt(1, 'peer'),
    _access(false),
  ],
  'insertions at one place': [
    _edit(0, 'ab'),
    _edited(1, 0, 'R'),
    _edit(1, 'aLb'),
    _edit(1, 'aKb'),
    _edited(1, 0, 'S'),
    _edit(0, 'first'),
    _edit(0, 'first'),
  ],
  'a draft that keeps one of two equal letters': [
    _edit(0, 'aa'),
    _edited(1, 0, 'X'),
    _edit(1, 'a'),
    _edit(1, 'aaa'),
    _edited(0, 1, 'a'),
    _edit(4, 'XY'),
  ],
  'removing what has been removed': [
    _edit(0, 'ab'),
    _edited(0, 1, ''),
    _edit(1, 'b'),
    _edit(1, 'ab'),
    _edit(3, 'b'),
    _edited(0, 0, ''),
    _edited(1, 0, ''),
    _edited(2, 0, ''),
  ],
  'clusters of several characters': [
    _edit(0, 'e\u0301😀\u200d😀\r\n'),
    _edited(1, 0, 'X'),
    _edited(5, 0, 'Y'),
    _edit(1, 'e😀\n'),
    _edited(1, 1, ''),
    _edited(2, 0, 'Z'),
    _edited(3, 2, ''),
  ],
  'titles': [
    for (final (base, text) in [
      '# Title',
      '\n \n# Trip plan  \nbody',
      ' # Indented',
      '#No space',
      '## Second level',
      '# ',
      '#  \t',
      'body\n# Late',
      '\u00a0\n\u3000\r\n# After blank lines\r\n',
      '\ufeff\n# After a mark that is not blank',
      '# \ufeff',
      '# A\rB',
      '',
    ].indexed)
      _edit(base, text),
    _edited(0, 0, '# Theirs\n'),
  ],
  'note receipts': [
    _docReceipt(0, 'peer'),
    _docReceipt(1, 'peer'),
    _edit(0, 'a'),
    _edited(1, 0, 'b'),
    _edit(2, 'abc'),
    _edit(3, 'abcd'),
    _docReceipt(2, 'peer'),
    _docReceipt(2, 'history'),
    _docReceipt(4, 'history'),
    _docReceipt(3, 'device'),
    _docReceipt(3, 'bogus'),
    _docReceipt(3, 'history'),
    _docReceipt(1, 'history'),
    _docReceipt(1, 'peer'),
    _docReceipt(3, 'peer'),
    _docReceipt(5, 'peer'),
  ],
  'note access and refusals': [
    _edit(0, 'a😀'),
    _access(false),
    _edit(1, 'x'),
    _edit(9, 'x'),
    _edited(3, 0, 'theirs'),
    _access(true),
    _edit(3, 'x'),
    _edit(-1, 'x'),
    Command.edit(chat: '#dev', id: 'other', base: 0, text: 'x').encode(1),
    Command.edit(chat: '#nope', id: 'notes', base: 0, text: 'x').encode(2),
    Command.edit(chat: '#nope', id: 'notes', base: -1, text: 'x').encode(3),
    Command.docAccess(chat: '#dev', id: 'other', editable: false).encode(4),
    Command.docReceipt(
      chat: '#nope',
      id: 'notes',
      revision: 1,
      kind: 'peer',
    ).encode(5),
    '{"op":"edit","chat":"#dev","id":"notes","text":"x","seq":6}',
    '{"op":"edit","chat":"#dev","id":"notes","base":1,"seq":7}',
    r'{"op":"edit","chat":"#dev","id":"notes","base":2,"text":"\ud83d","seq":8}',
    r'{"op":"submit","chat":"#dev","id":"m1","text":"\ude00","seq":9}',
    '{"op":"doc_access","chat":"#dev","id":"notes","editable":1}',
    // Out of the text, and through the middle of 😀.
    for (final (at, delete) in [(10, 0), (9, 1), (-1, 1), (1, -1), (2, 0)])
      _edited(at, delete, 'x'),
    _edited(1, 1, 'x'),
    for (final author in ['will', 'noah', ' '])
      _edited(0, 0, 'x', author: author),
    Command.edited(
      chat: '@noah',
      id: 'notes',
      author: 'noah',
      at: 0,
      delete: 0,
      insert: 'x',
    ).encode(),
    Command.edit(chat: '@noah', id: 'notes', base: 0, text: 'x').encode(),
  ],
  'tokens that tell whether an edit went in': [
    _edit(0, 'a', 'draft-1'),
    // Kept through other people's edits, receipts and refusals.
    _edited(1, 0, 'b'),
    _docReceipt(1, 'peer'),
    _edit(9, 'x', 'draft-2'),
    _access(false),
    _edit(2, 'x', 'draft-3'),
    _access(true),
    // An edit that changes nothing went in all the same, and its token
    // is as used as any.
    _edit(2, 'ab', 'draft-4'),
    _edit(2, 'ab', 'draft-4'),
    // One without a token forgets the last, changing the text or not.
    _edit(2, 'ab'),
    _edit(2, 'abc', 'A_z-09'),
    _edit(3, 'abcd'),
    _edit(4, 'abcd', 'x' * 128),
    for (final bad in ['', ' ', 'a b', 'é', 'a.b', 'x' * 129])
      _edit(4, 'no', bad),
    // A bad token is looked at after the note and before permission.
    Command.edit(
      chat: '#dev',
      id: 'other',
      base: 0,
      text: 'x',
      editToken: '',
    ).encode(),
    _access(false),
    _edit(4, 'no', ''),
    _access(true),
    '{"op":"edit","chat":"#dev","id":"notes","base":4,"text":"abcd","edit_token":null}',
    '{"op":"edit","chat":"#dev","id":"notes","base":4,"text":"abcd","edit_token":7}',
    Command.edit(
      chat: '@mira',
      id: 'notes',
      base: 0,
      text: '',
      editToken: 'theirs',
    ).encode(),
  ],
  'a token used again': [
    _edit(0, 'a', 'once'),
    // The same draft again, from either base, and another one.
    _edit(0, 'a', 'once'),
    _edit(1, 'a', 'once'),
    _edit(1, 'changed', 'once'),
    // It is still the last one after somebody else's edit,
    _edited(1, 0, 'b'),
    _edit(2, 'ab', 'once'),
    _edit(1, 'changed', 'once'),
    // and is looked at after the note and before permission, the base
    // and the size.
    _access(false),
    _edit(2, 'x', 'once'),
    _edit(2, 'x', 'other'),
    Command.edit(
      chat: '#dev',
      id: 'other',
      base: 0,
      text: 'x',
      editToken: 'once',
    ).encode(),
    _access(true),
    _edit(9, 'x', 'once'),
    _edit(2, 'x' * 16385, 'once'),
    // A refused edit has used no token.
    _edit(9, 'x', 'next'),
    _edit(2, 'abc', 'next'),
    _edit(3, 'abc', 'next'),
    // An edit without one forgets the last, even if it changes nothing,
    // and then that token names a new edit.
    _edit(3, 'abc'),
    _edit(3, 'abc', 'next'),
    _edit(3, 'abcd', 'once'),
    _edit(4, 'abcd'),
    _edit(4, 'abcde', 'once'),
    // Every note has its own.
    Command.edit(
      chat: '@mira',
      id: 'notes',
      base: 0,
      text: 'theirs',
      editToken: 'once',
    ).encode(),
    Command.edit(
      chat: '@mira',
      id: 'notes',
      base: 0,
      text: 'theirs',
      editToken: 'once',
    ).encode(),
  ],
  'lines with half a surrogate pair': [
    // Unreadable, but answered by the number each says once, at the
    // top and readably.
    r'{"op":"edit","chat":"#dev","id":"notes","base":0,"text":"\ud800","seq":41}',
    r'{"seq":42,"op":"submit","text":"\udfff"}',
    r'{"seq":43,"a":{"b":"\ud800"},"c":["\ud800",{"seq":1}]}',
    r'{"s\u0065q" : 44 , "text":"\ud83d\ude00\ude00","x":"seq"}',
    r'{"seq":45,"a":{"\ud800":1},"text":"\"}\\\ud800"}',
    r'{"seq":46,"op":"file_offer","id":"\ud800"}',
    // Said below the top, twice, not at all, or not as a number.
    r'{"op":"edit","text":"\ud800","draft":{"seq":47}}',
    r'{"seq":48,"text":"\ud800","seq":49}',
    r'{"text":"\ud800"}',
    r'["\ud800"]',
    for (final seq in ['-1', '1.5', '"7"', 'null', 'true'])
      '{"seq":$seq,"text":"\\ud800"}',
    // Under a name that is itself unreadable, and in a line cut short.
    r'{"\ud800":1,"seq":50}',
    r'{"seq":51,"text":"\ud800"',
    // Nothing of any of them was done.
    '{"op":"snapshot","seq":52}',
  ],
  'selections that are checked and forgotten': [
    _edit(0, 'a😀b'),
    for (final (anchor, head) in [
      (0, 0),
      (4, 0),
      (1, 3),
      (null, null),
      // Past the end, through the middle of 😀, and half said.
      (5, 0),
      (0, 5),
      (2, 3),
      (1, 2),
      (null, 0),
      (0, null),
      (-1, 0),
    ])
      _select(1, anchor, head),
    // Offsets are places in the text of the base, not of the text now.
    _edited(0, 3, ''),
    _select(2, 1, 1),
    _select(2, 2, 0),
    _select(1, 4, 3),
    _select(0, 0, 0),
    _select(0, 1, 1),
    _select(3, 0, 0),
    _select(3, null, null),
    // The same note, base and permission checks as for an edit.
    Command.docSelection(
      chat: '#dev',
      id: 'other',
      base: 9,
      anchor: 9,
      head: null,
    ).encode(),
    _access(false),
    _select(9, 9, null),
    _select(2, 0, 0),
    _select(2, null, null),
    _access(true),
    '{"op":"doc_selection","chat":"#dev","id":"notes","base":2,"anchor":0}',
    '{"op":"doc_selection","chat":"#dev","id":"notes","base":2,"head":0}',
    '{"op":"doc_selection","chat":"#dev","id":"notes","base":2}',
    '{"op":"doc_selection","chat":"#dev","id":"notes","base":2,"anchor":"0","head":0}',
    '{"op":"doc_selection","chat":"#dev","id":"notes","base":2,"anchor":0.5,"head":0}',
    for (final n in extremes) ...[
      _select(n, n, n),
      _select(2, n, 0),
      _select(2, 0, n),
    ],
  ],
  'a large draft, alone and over somebody else\'s edit': [
    _edit(0, 'abcdefghij' * 30),
    _edited(150, 0, 'M'),
    // Beyond what the core promises to compare letter by letter, and
    // made against a text that has changed since: the merged text is
    // the core's to choose.
    _edit(1, 'ABCDEFGHIJ' * 30, 'big-1'),
    // What comes after is merged from that text by both again.
    _edited(0, 1, ''),
    _edit(3, 'short'),
    _edit(4, '${'ABCDEFGHIJ' * 30}!'),
    // As large, but against the text as it is: the draft is the text.
    _edit(6, 'q' * 600, 'big-2'),
    _edited(600, 0, '.'),
    _edit(7, 'q' * 599),
  ],
  'integers at their extremes': [
    _edit(0, 'a😀b'),
    '{"op":"submit","chat":"#dev","id":"m1","text":"hi"}',
    '{"op":"online","value":true}',
    for (final n in extremes) ...[
      _edited(1, n, 'x'),
      _edited(n, 1, 'x'),
      _edited(n, n, ''),
      _edit(n, 'q'),
      _docReceipt(n, 'peer'),
      '{"op":"timeout","chat":"#dev","id":"m1","attempt":$n}',
      '{"op":"reject","chat":"#dev","id":"m1","attempt":$n,"reason":"r"}',
      '{"op":"submit","chat":"#dev","id":"t$n","text":"hi","ts":$n,"seq":$n}',
      '{"op":"snapshot","limit":$n}',
      '{"op":"snapshot","chat":"#dev","before":"m1","limit":$n}',
      '{"op":"snapshot"}',
    ],
  ],
  'the size of a note': [
    _edit(0, 'x' * 16385),
    _edit(1, 'x' * 16385),
    _edit(0, 'x' * 16384),
    _edited(0, 0, 'ab'),
    _edited(99999, 0, 'x' * 16385),
    _edited(0, 1, 'y'),
    _edited(0, 1, 'é'),
    _edited(0, 2, 'é'),
    _edited(0, 1, ''),
    _edited(0, 0, 'y'),
    // A draft from before merges into more than a draft may hold,
    // which can then be made shorter but not longer.
    _edit(0, 'é${'x' * 16383}'),
    _edit(0, 'é${'x' * 16382}'),
    _edit(3, 'é${'x' * 16382}zzzzzzzzzz'),
    _edit(3, 'é${'x' * 16382}${'z' * 20000}'),
    _edited(0, 0, ''),
    _edited(0, 0, 'y'),
    _edited(0, 1, 'y'),
    _edited(0, 2, 'y'),
  ],
};

/// BLAKE3 digests as the real core gave them, in lowercase hex, by
/// what they are of.  The reference machine has no BLAKE3; where a
/// story names a post by its id, the id is made of these, and
/// differential_test.dart checks them against the core.
const blake3Vectors = {
  'case': 'f354e74c49d40914422e7be9b1e30a7f9df1cfe6b6ba786642b3e30e98b1f540',
  'q': 'f003db3c8fddc3611cd75cdcb05108606923e0bc137e99f53a83bfdd5c8fd6d6',
  '25165824:case.zip':
      'c2ba19d8f99ad87f7d4879aa86e4c2e5020ae5e3982cf7b3fcf481094ce51b81',
};

/// The digests the stories need, and for anything else a stand-in.
String vectorDigest(String input) =>
    blake3Vectors[input] ?? standInDigest(input);

/// The id of the post of Mira's sample file.
final casePost = filePostId('mira', blake3Vectors['case']!);

/// The id of the post of the local member's file of the same id.
final ownCasePost = filePostId(localMember, blake3Vectors['case']!);

/// What a file's card is asked to do, as a protocol line.
String fileAction(
  String op, {
  String chat = '#dev',
  String id = 'case',
  Object? sender,
  Object? path,
  int? seq,
}) => jsonEncode({
  'op': 'file',
  'action': {
    'op': op,
    'chat': chat,
    'id': id,
    'sender': ?sender,
    'path': ?path,
  },
  'seq': ?seq,
});

const _mb = 1024 * 1024;

/// The whole of W02, "A shared file", and its check: cancelled once at
/// 8 MB, started again, the source lost and back without cancelling,
/// and finished from 8 MB.
final w02Script = <String>[
  Command.fileOffer().encode(1),
  fileAction('download', seq: 2),
  Command.fileProgress(bytes: 8 * _mb).encode(3),
  Command.fileSource(reachable: false).encode(4),
  fileAction('cancel', sender: 'mira', seq: 5),
  fileAction('download', sender: 'mira', seq: 6),
  Command.fileSource(reachable: true).encode(7),
  Command.fileProgress(bytes: 8 * _mb).encode(8),
  Command.fileSource(reachable: false).encode(9),
  // Receive file again: the same post and card.
  Command.fileOffer().encode(10),
  Command.fileSource(reachable: true).encode(11),
  Command.fileProgress(bytes: 24 * _mb).encode(12),
  fileAction('open', sender: 'mira', seq: 13),
  fileAction('export', sender: 'mira', path: 'case.zip', seq: 14),
];

/// The post of a file of one's own refused by the other side, which
/// its card then says, until word comes that the post arrived after
/// all.  Mira's file of the same id beside it is never touched.
final ownPostScript = <String>[
  Command.fileOffer(sender: 'will', filename: 'out.zip', size: 100).encode(1),
  Command.fileOffer().encode(2),
  // Offline the post is not on its way: nothing to refuse.
  Command.reject(
    chat: '#dev',
    id: ownCasePost,
    attempt: 1,
    reason: 'no',
  ).encode(3),
  '{"op":"online","value":true,"seq":4}',
  // Another attempt than the current one, and somebody else's post.
  Command.reject(
    chat: '#dev',
    id: ownCasePost,
    attempt: 2,
    reason: 'no',
  ).encode(5),
  Command.reject(
    chat: '#dev',
    id: casePost,
    attempt: 1,
    reason: 'no',
  ).encode(6),
  Command.reject(
    chat: '#dev',
    id: ownCasePost,
    attempt: 1,
    reason: 'no',
  ).encode(7),
  // The offer does not depend on its post, and may be withdrawn.
  fileAction('approve', seq: 8),
  fileAction('revoke', seq: 9),
  Command.fileOffer(sender: 'will', filename: 'out.zip', size: 100).encode(10),
  '{"op":"retry","chat":"#dev","id":${jsonEncode(ownCasePost)},"seq":11}',
  '{"op":"receipt","chat":"#dev","id":${jsonEncode(ownCasePost)},'
      '"kind":"peer","seq":12}',
  '{"op":"snapshot","seq":13}',
];

/// Stories of Mira's files, as protocol lines.  Each is checked on the
/// reference machine and replayed through the real core.
final fileScripts = <String, List<String>>{
  'a file offered to Mira and kept by her': [
    // The simulator's own example, and the same id the other way.
    Command.fileOffer(sender: 'will', filename: 'out.zip', size: 100).encode(1),
    fileAction('approve', sender: 'will', seq: 2),
    Command.fileRecorder('progress', bytes: 40).encode(3),
    Command.fileRecorder('source_denied').encode(4),
    fileAction('approve', seq: 5),
    Command.fileRecorder('progress', bytes: 100, lease: 1).encode(6),
    Command.fileRecorder('retained', lease: 0).encode(7),
    Command.fileRecorder('retained').encode(8),
    Command.fileOffer().encode(9),
    fileAction('open', sender: 'will', seq: 10),
    fileAction('open', sender: 'mira', seq: 11),
    fileAction('export', sender: 'will', path: 'p', seq: 12),
    fileAction('download', sender: 'will', seq: 13),
    fileAction('approve', sender: 'mira', seq: 14),
    fileAction('approve', seq: 15),
    Command.fileRecorder('progress', bytes: 1).encode(16),
    Command.fileRecorder('retained').encode(17),
    Command.fileRecorder('expired').encode(18),
    fileAction('approve', seq: 19),
    Command.fileSource(reachable: false).encode(20),
    Command.fileRecorder('progress', bytes: 1).encode(21),
    Command.fileSource(reachable: true).encode(22),
    Command.fileRecorder('progress', bytes: 60, lease: 2).encode(23),
    Command.fileRecorder('progress', bytes: 59).encode(24),
    Command.fileRecorder('progress', bytes: 101).encode(25),
    Command.fileRecorder('progress', bytes: 101, lease: 1).encode(26),
    Command.fileRecorder('progress', bytes: 5, lease: 7).encode(27),
    '{"op":"file_recorder","report":"progress","seq":28}',
    '{"op":"file_recorder","seq":29}',
    '{"op":"file_recorder","report":"retained","lease":"2","seq":30}',
    '{"op":"file_recorder","report":"retained","sender":"mira","seq":31}',
    Command.fileRecorder('retained', id: 'nope').encode(32),
    Command.fileRecorder('cancelled').encode(33),
    fileAction('approve', seq: 34),
    Command.fileRecorder('retained').encode(35),
    // The same offer again changes nothing; another name is another.
    Command.fileOffer(
      sender: 'will',
      filename: 'out.zip',
      size: 100,
      ts: 9,
    ).encode(36),
    Command.fileOffer(sender: 'will', filename: 'in.zip', size: 100).encode(37),
    Command.fileOffer(sender: 'noah').encode(38),
    '{"op":"online","value":true,"seq":39}',
    Command.fileOffer(
      sender: 'will',
      id: 'b',
      chat: '#general',
      size: 0,
    ).encode(40),
    fileAction('approve', chat: '#general', id: 'b', seq: 41),
    Command.fileRecorder('retained', chat: '#general', id: 'b').encode(42),
    Command.fileRecorder('revoked', chat: '#general', id: 'b').encode(43),
    fileAction('revoke', chat: '#general', id: 'b', seq: 44),
    fileAction('expire', chat: '#general', id: 'b', seq: 45),
    fileAction('approve', chat: '#general', id: 'b', seq: 46),
    fileAction('open', chat: '#general', id: 'b', sender: 'will', seq: 47),
    fileAction('approve', seq: 48),
    fileAction('expire', seq: 49),
    Command.fileRecorder('retained').encode(50),
    fileAction('revoke', id: 'nope', seq: 51),
    fileAction('offer', path: 'p', seq: 52),
    '{"op":"file","action":{"op":"cancel_pending","seq":5},"seq":53}',
    '{"op":"file","action":{"op":"cancel_pending"},"seq":54}',
  ],
  'a source that refuses, and is asked again': [
    Command.fileOffer(size: 10).encode(1),
    Command.fileDeny().encode(2),
    fileAction('download', seq: 3),
    Command.fileProgress(bytes: 4).encode(4),
    Command.fileDeny().encode(5),
    Command.fileDeny().encode(6),
    Command.fileSource(reachable: false).encode(7),
    Command.fileSource(reachable: true).encode(8),
    fileAction('download', seq: 9),
    // Offered again, it may be asked for once more, and goes on.
    Command.fileOffer(size: 10, ts: 3).encode(10),
    fileAction('download', seq: 11),
    Command.fileDeny(attempt: 1).encode(12),
    Command.fileProgress(bytes: 10, attempt: 1).encode(13),
    Command.fileProgress(bytes: 3, attempt: 1).encode(14),
    Command.fileProgress(bytes: 3).encode(15),
    Command.fileProgress(bytes: 11, attempt: 1).encode(16),
    Command.fileDeny(attempt: 2).encode(17),
    // Given up while refused: nothing to ask for until it is offered.
    fileAction('cancel', seq: 18),
    fileAction('download', seq: 19),
    fileAction('cancel', seq: 20),
    Command.fileOffer(size: 10).encode(21),
    fileAction('download', seq: 22),
    Command.fileProgress(bytes: 10, attempt: 9).encode(23),
    '{"op":"file_progress","bytes":10,"attempt":-1,"seq":24}',
    '{"op":"file_deny","attempt":"1","seq":25}',
    Command.fileProgress(bytes: 10).encode(26),
    fileAction('verify', seq: 27),
    fileAction('verify', sender: 'will', seq: 28),
    Command.fileDeny().encode(29),
    Command.fileExpire().encode(30),
    Command.fileExpire().encode(31),
    Command.fileOffer(id: 'x', size: 10).encode(32),
    fileAction('verify', id: 'x', seq: 33),
    fileAction('download', id: 'x', seq: 34),
    Command.fileDeny(id: 'x').encode(35),
    Command.fileExpire(id: 'x').encode(36),
    Command.fileOffer(id: 'x', size: 10).encode(37),
    Command.fileExpire(id: 'nope').encode(38),
    '{"op":"file_source","reachable":true,"sender":"will","seq":39}',
    '{"op":"file_source","reachable":true,"chat":7,"seq":40}',
  ],
  'W02, a shared file': w02Script,
  'a file of one\'s own whose post is refused': ownPostScript,
  'files in several chats, each on its own': [
    Command.fileOffer(
      chat: '#general',
      id: 'g',
      filename: 'a.txt',
      size: 10,
    ).encode(),
    Command.fileOffer(chat: '@mira', id: 'n', filename: 'b', size: 0).encode(),
    Command.fileOffer().encode(),
    Command.fileOffer(chat: '#dev', id: 'Z', filename: 'z', size: 3).encode(),
    Command.fileOffer(chat: '#dev', id: 'é', filename: 'é', size: 3).encode(),
    Command.fileOffer(chat: '#dev', id: '😀', filename: 'z', size: 3).encode(),
    Command.fileOffer(
      chat: '#dev',
      id: '\uffee',
      filename: 'z',
      size: 3,
    ).encode(),
    // The same id in another chat is another file, of the same bytes.
    Command.fileOffer(chat: '#general').encode(),
    fileAction('download', chat: '#general', id: 'g'),
    fileAction('download', chat: '@mira', id: 'n'),
    // Mira is gone for all of them; an empty file needs no source.
    Command.fileSource(reachable: false).encode(),
    fileAction('download'),
    Command.fileOffer(chat: '#music', id: 'late', size: 5).encode(),
    fileAction('download', chat: '#music', id: 'late'),
    Command.fileProgress(bytes: 0, chat: '@mira', id: 'n').encode(),
    Command.fileProgress(bytes: 4, chat: '#general', id: 'g').encode(),
    Command.fileSource(reachable: true).encode(),
    Command.fileProgress(bytes: 4, chat: '#general', id: 'g').encode(),
    Command.fileProgress(bytes: 4, chat: '#general', id: 'g').encode(),
    Command.fileProgress(bytes: 3, chat: '#general', id: 'g').encode(),
    Command.fileProgress(bytes: 11, chat: '#general', id: 'g').encode(),
    Command.fileProgress(bytes: 10, chat: '#general', id: 'g').encode(),
    Command.fileProgress(bytes: 10, chat: '#general', id: 'g').encode(),
    fileAction('cancel', chat: '#general', id: 'g'),
    fileAction('cancel', chat: '#music', id: 'late'),
    fileAction('cancel', chat: '#music', id: 'late'),
    fileAction('cancel'),
  ],
  'an offer withdrawn, before and after the file has come': [
    Command.fileOffer().encode(),
    Command.fileOffer(id: 'kept', filename: 'k', size: 2).encode(),
    fileAction('download', id: 'kept'),
    Command.fileProgress(bytes: 2, id: 'kept').encode(),
    fileAction('download'),
    Command.fileProgress(bytes: 5).encode(),
    Command.fileRevoke().encode(1),
    Command.fileRevoke(id: 'kept').encode(2),
    // Both stay as they are, whatever is asked.
    Command.fileRevoke().encode(3),
    fileAction('download', seq: 4),
    fileAction('cancel', seq: 5),
    fileAction('open', sender: 'mira', seq: 6),
    fileAction('export', path: 'p', seq: 7),
    Command.fileProgress(bytes: 5).encode(8),
    Command.fileProgress(bytes: 0).encode(8),
    Command.fileSource(reachable: false).encode(),
    Command.fileSource(reachable: true).encode(),
    fileAction('open', id: 'kept', sender: 'mira', seq: 9),
    fileAction('export', id: 'kept', path: 'p', seq: 10),
    fileAction('download', id: 'kept'),
    fileAction('cancel', id: 'kept'),
    Command.fileProgress(bytes: 2, id: 'kept').encode(),
    // Offered again, they are the cards they were.
    Command.fileOffer().encode(),
    Command.fileOffer(id: 'kept', filename: 'k', size: 2).encode(),
  ],
  'file commands that are refused': [
    for (final line in _fileRefusals) line,
    Command.fileOffer().encode(),
    for (final line in _fileRefusals) line,
    fileAction('download'),
    for (final line in _fileRefusals) line,
  ],
  'a post and what is in its way': [
    Command.fileOffer(chat: '#general').encode(),
    // The same post over again, and what only looks like it.
    Command.fileOffer(chat: '#general').encode(),
    Command.fileOffer(chat: '#general', ts: 0).encode(),
    Command.fileOffer(chat: '#general', ts: 5).encode(7),
    Command.fileOffer(chat: '#general', filename: 'other.zip').encode(),
    Command.fileOffer(chat: '#general', size: 1).encode(),
    // An ordinary message under the id of a post keeps the offer out.
    for (final (chat, author) in [('#dev', 'mira'), ('#music', 'noah')])
      Command.incoming(
        chat: chat,
        id: casePost,
        author: author,
        text: 'case.zip',
        ts: 0,
      ).encode(),
    Command.fileOffer().encode(8),
    Command.fileOffer(chat: '#music').encode(9),
    fileAction('download'),
    Command.submit(chat: '@mira', id: casePost, text: 'mine').encode(),
    Command.fileOffer(chat: '@mira').encode(10),
    // A post is a message like another: answered, reacted to, and not
    // to be sent again as one.
    Command.submit(
      chat: '#general',
      id: 'r1',
      text: 're',
      reply: casePost,
    ).encode(),
    Command.react(
      chat: '#general',
      msg: casePost,
      emoji: '👍',
      want: true,
      opid: 'o1',
    ).encode(),
    Command.incoming(
      chat: '#general',
      id: casePost,
      author: 'mira',
      text: 'case.zip',
      ts: 0,
    ).encode(),
    Command.receipt(chat: '#general', id: casePost, kind: 'peer').encode(),
  ],
  'files and history windows': [
    '{"op":"submit","chat":"#dev","id":"a","text":"a"}',
    '{"op":"receipt","chat":"#dev","id":"a","kind":"peer"}',
    '{"op":"snapshot","limit":1}',
    Command.fileOffer().encode(1),
    '{"op":"submit","chat":"#dev","id":"b","text":"b"}',
    '{"op":"receipt","chat":"#dev","id":"b","kind":"peer"}',
    // The card changes; its post, outside the window, is not sent again.
    fileAction('download', seq: 2),
    Command.fileProgress(bytes: 9).encode(3),
    Command.fileOffer().encode(4),
    Command.fileOffer(size: 1).encode(5),
    Command.fileOffer(id: 'q').encode(6),
    Command.page(
      chat: '#dev',
      limit: 1,
      before: filePostId('mira', blake3Vectors['q']!),
    ).encode(7),
    Command.page(chat: '#dev', limit: 2, before: casePost).encode(8),
    Command.react(
      chat: '#dev',
      msg: casePost,
      emoji: '👍',
      want: true,
      opid: 'o1',
    ).encode(9),
    Command.fileRevoke().encode(10),
    '{"op":"snapshot","limit":0}',
    '{"op":"snapshot"}',
  ],
  'the page a card says its post is on': [
    '{"op":"incoming","chat":"#dev","id":"a","author":"mira","text":"a"}',
    Command.fileOffer(ts: 7).encode(1),
    '{"op":"incoming","chat":"#dev","id":"b","author":"mira","text":"b"}',
    '{"op":"incoming","chat":"#dev","id":"c","author":"mira","text":"c"}',
    '{"op":"incoming","chat":"#general","id":"g","author":"mira","text":"g"}',
    // The post has left the window; the card still says where it is.
    '{"op":"snapshot","limit":1,"seq":2}',
    Command.pageThrough(chat: '#dev', limit: 1, through: casePost).encode(3),
    Command.pageThrough(chat: '#dev', limit: 2, through: casePost).encode(4),
    Command.pageThrough(chat: '#dev', limit: 50, through: casePost).encode(5),
    Command.pageAfter(chat: '#dev', limit: 1, after: casePost).encode(6),
    Command.pageAfter(chat: '#dev', limit: 50, after: casePost).encode(7),
    Command.pageAfter(chat: '#dev', limit: 3, after: 'c').encode(8),
    Command.pageThrough(chat: '#dev', limit: 3, through: 'a').encode(9),
    // The subscription is as it was.
    '{"op":"snapshot","limit":1,"seq":10}',
    // Not a page: a row of another chat, no row, two cursors, no limit.
    Command.pageThrough(
      chat: '#general',
      limit: 2,
      through: casePost,
    ).encode(11),
    Command.pageThrough(chat: '#dev', limit: 2, through: 'nope').encode(12),
    Command.pageAfter(chat: '#nope', limit: 2, after: casePost).encode(13),
    jsonEncode({
      'op': 'snapshot',
      'chat': '#dev',
      'limit': 2,
      'through': casePost,
      'before': casePost,
      'seq': 14,
    }),
    jsonEncode({
      'op': 'snapshot',
      'chat': '#dev',
      'limit': 2,
      'after': casePost,
      'through': 'nope',
      'seq': 15,
    }),
    '{"op":"snapshot","chat":"#dev","through":"a","seq":16}',
    '{"op":"snapshot","chat":"#dev","limit":2,"through":null,"seq":17}',
    '{"op":"snapshot","chat":"#dev","limit":2,"after":7,"seq":18}',
    '{"op":"snapshot","limit":2,"after":"a","seq":19}',
    '{"op":"snapshot","chat":"#dev","limit":0,"after":"a","seq":20}',
    // A limit as large as a count can be.
    '{"op":"snapshot","chat":"#dev","limit":9223372036854775807,'
        '"after":"a","seq":21}',
    '{"op":"snapshot","chat":"#dev","limit":9223372036854775807,'
        '"through":"a","seq":22}',
    '{"op":"snapshot","seq":23}',
  ],
};

/// File commands that are refused wherever they come, and a few that
/// are not.
final _fileRefusals = <String>[
  // Names that are no names.
  Command.fileOffer(id: ' ').encode(1),
  Command.fileOffer(id: '\u00a0\ufeff').encode(),
  Command.fileOffer(id: 'a\u0001').encode(),
  Command.fileOffer(id: 'a\u0085').encode(),
  Command.fileOffer(id: 'é' * 513).encode(),
  Command.fileOffer(chat: ' ', filename: '/').encode(),
  Command.fileOffer(chat: '#nope', filename: '/').encode(),
  Command.fileOffer(chat: '#nope', id: 'n').encode(),
  Command.fileOffer(chat: '@noah', id: 'n').encode(),
  for (final name in [
    '',
    ' ',
    '.',
    '..',
    'a/b',
    r'a\b',
    'a:b',
    'a\nb',
    'a\u009fb',
    'a\u202eb',
    'a\u061cb',
    'a\u2066b',
    'é' * 128,
  ])
    Command.fileOffer(id: 'named', filename: name).encode(2),
  // Sizes, and times that are none.
  Command.fileOffer(id: 'big', size: 8 * 1024 * _mb + 1).encode(3),
  for (final n in extremes.skip(1))
    Command.fileOffer(id: 'huge', size: n).encode(),
  '{"op":"file_offer","id":"s","size":-1}',
  '{"op":"file_offer","id":"s","size":1.0}',
  '{"op":"file_offer","id":"s","size":null}',
  '{"op":"file_offer","id":"s","size":"1"}',
  '{"op":"file_offer","id":"s","ts":1.5}',
  '{"op":"file_offer","id":"s","ts":null}',
  '{"op":"file_offer","id":7}',
  '{"op":"file_offer","id":null}',
  '{"op":"file_offer","chat":7}',
  '{"op":"file_offer","filename":7}',
  '{"op":"file_offer","seq":"x"}',
  '{"op":"file_offer","seq":1.5}',
  '{"op":"file_offer","seq":-1}',
  // Everything else about the scenario.
  '{"op":"file_source"}',
  '{"op":"file_source","reachable":1}',
  '{"op":"file_source","reachable":null,"seq":4}',
  '{"op":"file_source","chat":7,"reachable":true}',
  '{"op":"file_source","id":7,"reachable":true}',
  '{"op":"file_progress"}',
  '{"op":"file_progress","bytes":-1}',
  '{"op":"file_progress","bytes":1.5}',
  '{"op":"file_progress","bytes":"1"}',
  '{"op":"file_progress","bytes":0,"seq":5}',
  '{"op":"file_progress","bytes":25165825}',
  for (final n in extremes.skip(1)) Command.fileProgress(bytes: n).encode(),
  Command.fileProgress(bytes: 1, id: 'nope').encode(),
  Command.fileProgress(bytes: 1, chat: '#general').encode(),
  Command.fileRevoke(id: 'nope').encode(6),
  Command.fileRevoke(chat: '#nope').encode(),
  '{"op":"file_revoke","chat":7}',
  // A card's actions.
  '{"op":"file"}',
  '{"op":"file","seq":7}',
  '{"op":"file","action":null}',
  '{"op":"file","action":[]}',
  '{"op":"file","action":"download"}',
  '{"op":"file","action":{}}',
  '{"op":"file","action":{"chat":"#dev","id":"case"}}',
  '{"op":"file","action":{"op":7,"chat":"#dev","id":"case"}}',
  '{"op":"file","action":{"op":"download","id":"case"}}',
  '{"op":"file","action":{"op":"download","chat":"#dev"}}',
  '{"op":"file","action":{"op":"download","chat":7,"id":"case"}}',
  '{"op":"file","action":{"op":"download","chat":"#dev","id":"case","x":1}}',
  '{"op":"file","chat":7,"action":{"op":"cancel","chat":"#dev","id":"case"}}',
  '{"op":"file","id":7,"action":{"op":"cancel","chat":"#dev","id":"case"}}',
  for (final op in ['bogus', 'download', 'cancel', 'open', 'export']) ...[
    fileAction(
      op,
      id: 'nope',
      sender: 'mira',
      path: op == 'export' ? 'p' : null,
    ),
    fileAction(op, chat: '#nope', sender: 'mira', path: 'p'),
    fileAction(op),
    fileAction(op, path: 'p', seq: 8),
    for (final Object sender in ['mira', 'will', 'noah', 7])
      fileAction(op, sender: sender, path: op == 'export' ? 'p' : null),
  ],
  fileAction('export', path: 7),
  // What only the sender may do, and nobody may here.
  for (final op in ['approve', 'revoke', 'expire']) ...[
    fileAction(op, seq: 9),
    fileAction(op, id: 'nope'),
    fileAction(op, sender: 'will'),
    fileAction(op, sender: 'mira'),
    fileAction(op, path: 'p'),
  ],
  fileAction('offer', path: '/x'),
  fileAction('offer', path: '/x', sender: 'will'),
  fileAction('offer', path: '/x', sender: 'mira'),
  fileAction('offer'),
];

/// A story of history windows, as protocol lines: two rows, the second a
/// reply and both unsent; a subscription to the latest one; the page
/// before it; requests that are refused; and full snapshots again.
const windowScript = [
  '{"op":"submit","chat":"#dev","id":"a","text":"hi","seq":1}',
  '{"op":"submit","chat":"#dev","id":"b","text":"yo","reply":"a","seq":2}',
  '{"op":"snapshot","limit":1,"seq":3}',
  '{"op":"snapshot","chat":"#dev","limit":1,"before":"b","seq":4}',
  '{"op":"snapshot","limit":0,"seq":5}',
  '{"op":"snapshot","before":null}',
  '{"op":"snapshot","limit":1.0}',
  '{"op":"snapshot","limit":2,"chat":null,"before":null}',
  '{"op":"snapshot","limit":2,"chat":7}',
  '{"op":"snapshot","chat":"#dev","limit":2}',
  '{"op":"snapshot","before":"b","limit":2}',
  '{"op":"snapshot","chat":"#dev","before":"nope","limit":2}',
  '{"op":"receipt","chat":"#dev","id":"a","kind":"peer"}',
  '{"op":"incoming","chat":"#dev","id":"c","author":"mira","text":"ok"}',
  '{"op":"snapshot","limit":1}',
  '{"op":"receipt","chat":"#dev","id":"b","kind":"history"}',
  '{"op":"snapshot","limit":1}',
  '{"op":"snapshot"}',
];

/// The chats that [drawHistoryCommand] writes to.
const historyChats = ['#dev', '@mira', '@noah'];

/// A well-formed command and what it is: an `event`, which changes the
/// chats; a request for `full` snapshots; one to `subscribe` to windows;
/// one for a `page`; or a windowed request that must be `refused`.
typedef HistoryCommand = ({Map<String, Object?> command, String kind});

/// Draws a command for a machine whose rows are all in [truth], so that
/// events and pages name rows wherever they lie in a chat's history,
/// and delivery events ones they apply to.  [opid] must be new each
/// time.
HistoryCommand drawHistoryCommand(TestCase tc, Snapshot truth, String opid) {
  final op = tc.draw(
    sampled(const [
      'submit', 'submit', 'submit', 'incoming', 'incoming', 'peer', 'history',
      'device', 'timeout', 'reject', 'retry', 'react', 'react', 'reacted',
      'online', 'online', 'subscribe', 'subscribe', 'page', 'page', 'refused',
      'snapshot', //
    ]),
  );
  int limit() => tc.draw(integers(min: 1, max: 4));
  HistoryCommand event(Map<String, Object?> c) => (command: c, kind: 'event');
  HistoryCommand ask(String kind, Map<String, Object?> args) =>
      (command: {'op': 'snapshot', ...args}, kind: kind);
  switch (op) {
    case 'online':
      return event({'op': op, 'value': !truth.online});
    case 'snapshot':
      return ask('full', {});
    case 'subscribe':
      return ask('subscribe', {'limit': limit()});
  }
  final targets = [
    for (final r in truth.rows)
      if (switch (op) {
        'timeout' => r.status == 'sending',
        'reject' => r.status == 'sending' || r.status == 'unconfirmed',
        'retry' => r.status == 'unconfirmed',
        'peer' || 'history' => r.outgoing,
        'device' => r.outgoing && r.chat != '#dev',
        _ => true,
      })
        r,
  ];
  if (op == 'submit' || op == 'incoming' || targets.isEmpty) {
    final chat = tc.draw(sampled(historyChats));
    final ids = [
      for (final r in truth.rows)
        if (r.chat == chat) r.id,
    ];
    // The same ids in every chat, so that a quote from the wrong chat
    // would show.
    final id = '${ids.length}';
    return event({
      'op': op == 'incoming' ? op : 'submit',
      'chat': chat,
      'id': id,
      'text': '$chat:$id',
      'reply': ids.isNotEmpty && tc.draw(booleans())
          ? tc.draw(sampled(ids))
          : null,
      if (op == 'incoming') 'author': 'mira',
    });
  }
  final row = tc.draw(sampled(targets));
  final member = op == 'react' ? localMember : 'mira';
  return switch (op) {
    'page' => ask('page', {
      'chat': row.chat,
      'before': row.id,
      'limit': limit(),
    }),
    'refused' => ask(
      'refused',
      tc.draw(
        sampled(<Map<String, Object?>>[
          {'limit': 0},
          {'limit': -1},
          {'limit': 1.5},
          {'limit': null},
          {'limit': '2'},
          {'before': null},
          {'chat': row.chat, 'before': row.id},
          {'chat': row.chat, 'before': row.id, 'limit': 0},
          {'chat': row.chat, 'limit': 2},
          {'before': row.id, 'limit': 2},
          {'chat': row.chat, 'before': 'missing', 'limit': 2},
          {'chat': '#nope', 'before': row.id, 'limit': 2},
        ]),
      ),
    ),
    'react' || 'reacted' => event({
      'op': op,
      'chat': row.chat,
      'msg': row.id,
      'emoji': '👍',
      'want': !(row.reactions['👍']?.members.contains(member) ?? false),
      'opid': opid,
      if (op == 'reacted') 'member': member,
    }),
    'retry' => event({'op': op, 'chat': row.chat, 'id': row.id}),
    'timeout' || 'reject' => event({
      'op': op,
      'chat': row.chat,
      'id': row.id,
      'attempt': row.attempt,
      if (op == 'reject') 'reason': 'denied',
    }),
    _ => event({'op': 'receipt', 'chat': row.chat, 'id': row.id, 'kind': op}),
  };
}

/// Draws one protocol command as decoded JSON.  Most are well formed and
/// name plausible chats and messages; some are damaged.
///
/// [aim] is the rows that exist.  Most events about a message then name
/// one of them, and usually its current attempt, so that a send is often
/// followed through timeout, retry, rejection and receipt.
///
/// With [notes], the documents that exist, about half of the commands
/// are about shared notes, and most of those name one note at a
/// revision it has had and a place in its text, so that edits against
/// old bases, edits by others and receipts for them meet.
///
/// With [windows], some ask for windowed snapshots and for pages of
/// history, after which [aim] should hold a snapshot's `extra` rows too.
/// What may come as the code of a `register_finish` and is not one.
const codePool = <Object?>[
  '', '1234', '012345678', '0123456a', ' 1234567', '0123456\n', '+1234567',
  '０１２３４５６７', '٠١٢٣٤٥٦٧', '0123456\u0000', 1234567, 12345678, null, true,
  ['01234567'], //
];

/// The failures an `account_error` may name, and some it may not.
const faultPool = <Object?>[
  'transport_error', 'rate_limited', 'rate_limited', 'account_disabled',
  'invalid_code', 'overloaded', 'RATE_LIMITED', '', 7, null, //
];

/// What may come as its `retry_after`.
const delayPool = <Object?>[
  0, 1, 30, 4294967295, 4294967296, -1, 1.5, 30.0, null, '30', true, //
];

Map<String, Object?> drawCommand(
  TestCase tc, {
  List<String> ids = idPool,
  bool damage = true,
  List<Row> aim = const [],
  List<Doc>? notes,
  bool windows = false,
  bool account = false,
  List<FileRow>? files,
}) {
  if (files != null && tc.draw(booleans(p: 0.35))) {
    return _damaged(tc, drawFileCommand(tc, files), damage);
  }
  final op = tc.draw(
    sampled([
      'snapshot', 'submit', 'submit', 'incoming', 'incoming', 'online',
      'timeout', 'retry', 'reject', 'receipt', 'receipt', 'react', 'reacted',
      'preview', 'bogus', //
      if (account) ...const [
        'register_begin', 'register_begin', 'register_status',
        'register_finish', 'register_finish', 'register_finish',
        'register_cancel', 'account_confirm', 'account_confirm',
        'account_error', 'account_expire', 'account_hold', 'account_hold',
        'account_release', 'account_release', 'register_cancel', //
      ],
      if (windows) ...const ['subscribe', 'subscribe', 'page', 'page', 'page'],
      if (notes != null) ...const [
        'edit', 'edit', 'edit', 'edit', 'edit', 'edited', 'edited', 'edited',
        'edited', 'doc_receipt', 'doc_receipt', 'doc_receipt', 'doc_access',
        'doc_selection', 'doc_selection', //
      ],
    ]),
  );
  final adds = op == 'submit' || op == 'incoming';
  // A new message seldom takes the id of one there is, which may be
  // the post of a file.
  final target = aim.isNotEmpty && tc.draw(booleans(p: adds ? 0.05 : 0.7))
      ? tc.draw(sampled(aim))
      : null;
  String chat() => target?.chat ?? tc.draw(sampled(chatPool));
  String id() => target?.id ?? tc.draw(sampled(ids));
  int attempt() => target != null && tc.draw(booleans(p: 0.8))
      ? target.attempt
      : tc.draw(integers(min: 0, max: 3));
  final c = <String, Object?>{'op': op};
  switch (op) {
    case 'submit' || 'incoming':
      c['chat'] = chat();
      c['id'] = id();
      c['text'] = tc.draw(sampled(textPool));
      c['reply'] = tc.draw(nullable(sampled(ids), nullProbability: 0.8));
      if (tc.draw(booleans())) c['ts'] = tc.draw(sampled([null, 0, 1000]));
      if (op == 'incoming') c['author'] = tc.draw(sampled(memberPool));
    case 'online':
      c['value'] = tc.draw(booleans());
    case 'register_finish':
      // The simulator's code, wrong ones, and what is no code at all.
      c['code'] = tc.draw(booleans(p: 0.75))
          ? tc.draw(sampled(const ['01234567', '01234567', '76543210']))
          : tc.draw(sampled(codePool));
    case 'account_hold':
      // A request to hold back: mostly one that can be, numbered.
      final inner = tc.draw(
        sampled(const <Object?>[
          'register_begin', 'register_status', 'register_status',
          'register_finish', 'register_finish', 'register_cancel',
          'account_hold', 'account_confirm', null, //
        ]),
      );
      final request = <String, Object?>{
        'op': ?inner,
        if (inner == 'register_finish')
          'code': tc.draw(sampled(const ['01234567', '76543210', '1'])),
        if (tc.draw(booleans(p: 0.9)))
          'seq': tc.draw(sampled(const <Object?>[70, 71, 72, -1, '7'])),
      };
      c['request'] = tc.draw(booleans(p: 0.95)) ? request : 'register_begin';
    case 'account_error':
      c['error_kind'] = tc.draw(sampled(faultPool));
      if (tc.draw(booleans(p: 0.4))) {
        c['retry_after'] = tc.draw(sampled(delayPool));
      }
    case 'preview':
      c['chat'] = chat();
      c['id'] = id();
      c['url'] = 'https://example.org/';
      c['title'] = tc.draw(sampled(['Example', 'Another', ' ']));
      c['description'] = tc.draw(sampled(['', 'A site']));
    case 'subscribe' || 'page':
      c['op'] = 'snapshot';
      c['limit'] = tc.draw(sampled(const [1, 1, 2, 2, 3, 5, 0]));
      if (op == 'page') {
        c['chat'] = chat();
        // Before a row, up to and with it, or after it; rarely two.
        const cursors = ['before', 'through', 'after'];
        c[tc.draw(sampled(cursors))] = id();
        if (tc.draw(booleans(p: 0.1))) c[tc.draw(sampled(cursors))] = id();
      }
    case 'timeout':
      c['chat'] = chat();
      c['id'] = id();
      c['attempt'] = attempt();
    case 'retry':
      c['chat'] = chat();
      c['id'] = id();
    case 'reject':
      c['chat'] = chat();
      c['id'] = id();
      c['attempt'] = attempt();
      c['reason'] = 'not a member';
    case 'receipt':
      c['chat'] = chat();
      c['id'] = id();
      c['kind'] = tc.draw(sampled(kindPool));
    case 'react' || 'reacted':
      c['chat'] = chat();
      c['msg'] = id();
      c['emoji'] = tc.draw(sampled(emojiPool));
      c['want'] = tc.draw(booleans());
      c['opid'] = tc.draw(sampled(const ['r1', 'r2', 'r3', 'r4', 'r5']));
      if (op == 'reacted') c['member'] = tc.draw(sampled(memberPool));
    case 'edit' || 'edited' || 'doc_receipt' || 'doc_access' || 'doc_selection':
      final chat = tc.draw(booleans(p: 0.8))
          ? chatPool.first
          : tc.draw(sampled(chatPool));
      final doc = (notes ?? const <Doc>[])
          .where((d) => d.chat == chat)
          .firstOrNull;
      // Usually a revision the note has had; sometimes one it has not.
      final revision = tc.draw(
        integers(
          min: tc.draw(booleans(p: 0.1)) ? -1 : 0,
          max: (doc?.revision ?? 0) + (tc.draw(booleans(p: 0.1)) ? 1 : 0),
        ),
      );
      c['chat'] = chat;
      c['id'] = tc.draw(booleans(p: 0.9)) ? 'notes' : tc.draw(sampled(ids));
      switch (op) {
        case 'edit':
          c['base'] = revision;
          if (tc.draw(booleans())) {
            c['edit_token'] = tc.draw(sampled(tokenPool));
          }
          // A text of its own, or the note's with something changed.
          final text = doc?.text ?? '';
          var at = tc.draw(integers(min: 0, max: text.length));
          var end = tc.draw(integers(min: at, max: text.length));
          if (_cuts(text, at)) at--;
          if (_cuts(text, end)) end++;
          c['text'] = tc.draw(booleans())
              ? drawNoteText(tc)
              : text.replaceRange(at, end, drawNoteText(tc, max: 2));
        case 'edited':
          // Any place up to one past the end, pairs split or not.
          final at = tc.draw(
            integers(min: 0, max: (doc?.text.length ?? 0) + 1),
          );
          c['author'] = tc.draw(booleans(p: 0.7))
              ? 'mira'
              : tc.draw(sampled(memberPool));
          c['at'] = at;
          c['delete'] = tc.draw(booleans())
              ? 0
              : tc.draw(
                  integers(min: 0, max: (doc?.text.length ?? 0) + 1 - at),
                );
          c['insert'] = drawNoteText(tc, max: 2);
        case 'doc_receipt':
          c['revision'] = revision;
          c['kind'] = tc.draw(sampled(kindPool));
        case 'doc_access':
          c['editable'] = tc.draw(booleans());
        case 'doc_selection':
          // Places in the text now, which a stale base may not have.
          c['base'] = revision;
          for (final end in const ['anchor', 'head']) {
            c[end] = tc.draw(booleans(p: 0.15))
                ? null
                : tc.draw(integers(min: 0, max: (doc?.text.length ?? 0) + 1));
          }
      }
  }
  return _damaged(tc, c, damage);
}

/// [c] with, sometimes, a `seq`, a count gone very far, or a field
/// missing or of the wrong shape if [damage].
Map<String, Object?> _damaged(
  TestCase tc,
  Map<String, Object?> c,
  bool damage,
) {
  if (tc.draw(booleans())) c['seq'] = tc.draw(integers(min: 0, max: 99));
  // Any field that counts may count very far.
  final counts = [
    for (final e in c.entries)
      if (e.value is int) e.key,
  ];
  if (counts.isNotEmpty && tc.draw(booleans(p: 0.08))) {
    c[tc.draw(sampled(counts))] = tc.draw(sampled(extremes));
  }
  if (damage && tc.draw(booleans(p: 0.1))) {
    final keys = c.keys.toList();
    final key = tc.draw(sampled([...keys, 'seq', 'extra']));
    if (tc.draw(booleans())) {
      c.remove(key);
    } else {
      c[key] = tc.draw(sampled(junkPool));
    }
  }
  return c;
}

/// What Mira's files are called, where, and how large they are: few of
/// each, so that offers meet, and some that no offer may have.
const fileIdPool = ['case', 'b', 'é😀', ' ', 'a\u0001'];
const fileChatPool = ['#dev', '#dev', '@mira', '#general', '@noah', '#nope'];
const fileNamePool = ['case.zip', 'a.txt', 'ü.bin', '..', 'a/b', ' '];
const fileSizePool = [0, 1, 10, 25165824, 8589934592, 8589934593];

/// Draws a command about files (`doc/sim-files.md`) for a core whose
/// offers are [files]: most name one of them, so that an offer is often
/// repeated, downloaded, interrupted, cancelled, withdrawn and opened,
/// with progress that is allowed and that is not.
Map<String, Object?> drawFileCommand(TestCase tc, List<FileRow> files) {
  final op = tc.draw(
    sampled(const [
      'file_offer', 'file_offer', 'file_offer', 'download', 'download',
      'download', 'cancel', 'file_progress', 'file_progress', 'file_progress',
      'file_progress', 'file_source', 'file_source', 'file_revoke', 'open',
      'open', 'export', 'approve', 'revoke', 'expire', 'offer', 'bogus',
      'file_offer', 'file_deny', 'file_deny', 'file_expire', 'file_recorder',
      'file_recorder', 'file_recorder', 'file_recorder', 'approve', 'approve',
      'verify', 'cancel_pending', //
    ]),
  );
  final target = files.isNotEmpty && tc.draw(booleans(p: 0.8))
      ? tc.draw(sampled(files))
      : null;
  final chat = target?.chat ?? tc.draw(sampled(fileChatPool));
  final id = target?.id ?? tc.draw(sampled(fileIdPool));
  // The sample file is the one that is named by leaving its names out.
  final named = <String, Object?>{
    if (chat != '#dev' || tc.draw(booleans())) 'chat': chat,
    if (id != 'case' || tc.draw(booleans())) 'id': id,
  };
  // Whose file: mostly left to the command to know, sometimes said,
  // rightly or not.
  final whose = <String, Object?>{
    if (tc.draw(booleans(p: 0.15)))
      'sender': tc.draw(sampled(const <Object?>['mira', 'will', 'noah', 7])),
  };
  // Which fetch or which lease a late answer is for.
  Map<String, Object?> numbered(String name) => {
    if (tc.draw(booleans(p: 0.25)))
      name: tc.draw(sampled(const <Object?>[0, 1, 1, 2, 3, -1, '1'])),
  };
  switch (op) {
    case 'file_offer':
      // The same offer again, mostly; or one that differs from it.
      final again = target != null && tc.draw(booleans(p: 0.7));
      final filename = again ? target.filename : tc.draw(sampled(fileNamePool));
      final size = again ? target.blob.size : tc.draw(sampled(fileSizePool));
      // Mira's, or the local member's own.
      final sender = again
          ? target.sender
          : tc.draw(sampled(const ['mira', 'mira', 'will', 'will', 'noah']));
      return {
        'op': op,
        if (sender != 'mira' || tc.draw(booleans(p: 0.2))) 'sender': sender,
        ...named,
        if (filename != 'case.zip' || tc.draw(booleans())) 'filename': filename,
        if (size != 25165824 || tc.draw(booleans())) 'size': size,
        if (tc.draw(booleans(p: 0.2))) 'ts': tc.draw(sampled(const [0, 5])),
      };
    case 'file_source':
      return {'op': op, 'reachable': tc.draw(booleans()), ...whose};
    case 'file_revoke' || 'file_expire':
      return {'op': op, ...named, ...whose};
    case 'file_deny':
      return {'op': op, ...named, ...whose, ...numbered('attempt')};
    case 'file_recorder':
      final size = target?.blob.size ?? 10, had = target?.savedBytes ?? 0;
      final report = tc.draw(
        sampled(const <Object?>[
          'progress', 'progress', 'progress', 'retained', 'retained', 'policy',
          'source_denied', 'cancelled', 'revoked', 'expired', 'bogus', null, //
        ]),
      );
      return {
        'op': op,
        ...named,
        ...whose,
        'report': ?report,
        if (report == 'progress' || tc.draw(booleans(p: 0.05)))
          'bytes': tc.draw(
            sampled(<Object?>[
              size, had, had + 1, had + (size - had) ~/ 2, size + 1, had - 1, //
              0, null,
            ]),
          ),
        ...numbered('lease'),
      };
    case 'cancel_pending':
      return {
        'op': 'file',
        'action': {
          'op': op,
          'seq': ?tc.draw(sampled(const <Object?>[1, 1, -1, 'x', null])),
          if (tc.draw(booleans(p: 0.1))) 'chat': chat,
        },
      };
    case 'file_progress':
      final size = target?.blob.size ?? 10, had = target?.bytes ?? 0;
      return {
        'op': op,
        ...named,
        ...whose,
        // On, to the end, and where it may not go.
        'bytes': tc.draw(
          sampled([
            size, size, had, had + 1, had + (size - had) ~/ 2, size ~/ 3, //
            size + 1, had - 1, 0,
          ]),
        ),
        ...numbered('attempt'),
      };
    default:
      return {
        'op': 'file',
        'action': {
          'op': op,
          'chat': chat,
          'id': id,
          // The card's own sender, somebody else, or nobody.
          if (tc.draw(booleans(p: op == 'open' ? 0.9 : 0.5)))
            'sender': tc.draw(
              sampled(const <Object>['mira', 'mira', 'mira', 'will', 7]),
            ),
          if (tc.draw(
            booleans(p: op == 'export' || op == 'offer' ? 0.9 : 0.05),
          ))
            'path': 'p',
        },
      };
  }
}
