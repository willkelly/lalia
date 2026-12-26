import 'package:hegeltest_flutter/hegeltest_flutter.dart';

import 'package:lalia/core/protocol.dart';

/// The card of a link, which only a test hands to the reference core now.
Command previewOf(String chat, String id, LinkPreview card) =>
    Command('preview', {'chat': chat, 'id': id, ...card.toJson()});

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

/// Integers at the edges of what a field may hold: nothing, and the most
/// that 32 bits, a double and 64 bits count without loss.
const extremes = [0, 2147483648, 9007199254740992, 9223372036854775807];

/// Values of the wrong shape for any field.
const junkPool = <Object?>[null, 7, -1, true, '', ' ', 1.5, [], {}];

/// Draws one protocol command as decoded JSON.  Most are well formed and
/// name plausible chats and messages; some are damaged.
///
/// [aim] is the rows that exist.  Most events about a message then name
/// one of them, and usually its current attempt, so that a send is often
/// followed through timeout, retry, rejection and receipt.
///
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
