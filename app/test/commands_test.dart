import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/ui/commands.dart';

import 'support/hegel.dart';

void plain(String draft, String expected) {
  expect(
    parseCommand(draft),
    isA<PlainText>().having((c) => c.text, 'text', expected),
    reason: draft,
  );
}

void message(String draft, String target, String body) {
  expect(
    parseCommand(draft),
    isA<MsgCommand>()
        .having((c) => c.target, 'target', target)
        .having((c) => c.text, 'text', body),
    reason: draft,
  );
}

void invalid(String draft) {
  expect(
    parseCommand(draft),
    isA<InvalidCommand>().having((c) => c.message, 'local error', isNotEmpty),
    reason: draft,
  );
}

void main() {
  property('only the submitted argument belongs to a private command', (tc) {
    final tail = tc.draw(text(maxSize: 80));
    final input = '/UnItS\t $tail';
    ComposerCommand parse(String text) =>
        parseCommand(text, extensions: const ['units', 'msg', 'help']);
    invalid(input);
    if (RegExp(r'[\n\v\f\r\x85\u2028\u2029]').hasMatch(tail)) {
      expect(parse(input), isA<InvalidCommand>());
    } else {
      expect(
        parse(input),
        isA<PrivateCommand>()
            .having((c) => c.word, 'word', 'units')
            .having((c) => c.argument, 'argument', ' $tail'),
      );
    }
    expect(parse('/$input'), isA<PlainText>());
    expect(parse('/msg Sam hi'), isA<MsgCommand>());
    expect(parse('/msg'), isA<InvalidCommand>());
    expect(parse('/help units'), isA<HelpCommand>());
    expect(
      parse('/unknown'),
      isA<InvalidCommand>().having(
        (c) => c.message,
        'error',
        'No such command.',
      ),
    );
    expect(
      parseCommand('/units 3 km', extensions: const []),
      isA<InvalidCommand>().having((c) => c.message, 'off', 'No such command.'),
    );
  });

  test('only a slash at the very start introduces a command', () {
    for (final draft in ['', '  ', ' /help ', '\t/msg Sam hi', 'x\n/join #a']) {
      plain(draft, draft);
    }
    plain('//', '/');
    plain('///help', '//help');
    plain('//reply hello  ', '/reply hello  ');
  });

  property('escaping any slash-led text removes exactly one slash', (tc) {
    final tail = tc.draw(text(maxSize: 80));
    plain('//$tail', '/$tail');
    plain('  /$tail', '  /$tail');
  });

  test('a pasted command cannot run or fall through to a public post', () {
    for (final br in [
      '\n',
      '\r',
      '\r\n',
      '\v',
      '\f',
      '\x85',
      '\u2028',
      '\u2029',
    ]) {
      invalid('/nick Sam$br');
      invalid('/msg Sam hi$br/quit');
      invalid('/help${br}msg');
      plain('//msg Sam hi$br/quit', '/msg Sam hi$br/quit');
    }
  });

  test('reply, action and direct message bodies are literal text', () {
    expect(
      parseCommand('/RePlY  /join #general  '),
      isA<ReplyCommand>().having((c) => c.text, 'text', ' /join #general  '),
    );
    expect(
      parseCommand('/me\twaves 👋'),
      isA<MeCommand>().having((c) => c.text, 'text', 'waves 👋'),
    );
    message('/MSG  @Mira\t //"hi"  ', '@Mira', ' //"hi"  ');
    message("/msg O'Connor hi", "O'Connor", 'hi');
    message('/msg "Sam Lee" /nick Sam', 'Sam Lee', '/nick Sam');
    message("/msg 'Sam Lee' hello", 'Sam Lee', 'hello');
    message('/msg “Sam Lee” hello', 'Sam Lee', 'hello');
  });

  property('quoted names and message text cannot run together', (tc) {
    final parts = lists(
      sampled(const [' ', '  ', '"', r'\', "'", '”', '🚀', 'e\u0301', '/msg']),
      maxSize: 10,
    );
    final name = 'A ${tc.draw(parts).join()}B';
    final body = '${tc.draw(parts).join()}!';
    final quoted = name.replaceAll(r'\', r'\\').replaceAll('"', r'\"');
    message('/msg "$quoted" $body', name, body);
    invalid('/msg "$quoted');
    invalid('/msg "$quoted"x $body');
  });

  test('a single name takes the rest of the line, including spaces', () {
    expect(
      parseCommand('/join   #Book  Club '),
      isA<JoinCommand>().having((c) => c.channel, 'channel', '#Book  Club'),
    );
    expect(
      parseCommand('/query @Sam Lee'),
      isA<QueryCommand>().having((c) => c.target, 'target', '@Sam Lee'),
    );
    expect(
      parseCommand(r'/nick "Sam \"Red\" Lee" '),
      isA<NickCommand>().having((c) => c.name, 'name', 'Sam "Red" Lee'),
    );
  });

  test('help accepts only a known topic, with or without a slash', () {
    expect(
      parseCommand('/help  '),
      isA<HelpCommand>().having((c) => c.command, 'command', isNull),
    );
    for (final topic in [
      'reply',
      'msg',
      'join',
      'query',
      'nick',
      'me',
      'poll',
      'help',
    ]) {
      for (final arg in [topic, '/${topic.toUpperCase()}']) {
        expect(
          parseCommand('/HELP $arg '),
          isA<HelpCommand>().having((c) => c.command, 'command', topic),
        );
      }
    }
    invalid('/help unknown');
    invalid('/help msg Sam');
    invalid('/help /');
  });

  test('a poll may start without its question', () {
    for (final (draft, question) in [
      ('/poll', ''),
      ('/POLL  ', ''),
      ('/poll  Lunch at "Sam Lee"? ', 'Lunch at "Sam Lee"?'),
    ]) {
      expect(
        parseCommand(draft),
        isA<PollCommand>().having((c) => c.question, 'question', question),
      );
    }
    invalid('/poll Lunch?\nPizza');
  });

  test('unknown, incomplete and malformed commands fail locally', () {
    for (final word in ['reply', 'msg', 'join', 'query', 'nick', 'me']) {
      invalid('/$word');
      invalid('/$word \t  ');
    }
    for (final draft in [
      '/',
      '/ help',
      '/replying hello',
      '/unknown private text',
      '/msg Sam',
      '/msg Sam \t ',
      '/msg "" hi',
      '/msg "  " hi',
      '/msg "Sam Lee"hi',
      '/msg "Sam Lee hi',
      '/msg “Sam Lee hi',
      '/msg "Sam Lee" ',
      '/msg "unfinished\\',
      r'/msg "Sam\q Lee" hi',
      '/msg Sa"m hello',
      '/msg Sam\x00Lee hello',
      '/nick "Sam" Lee',
      '/join ""',
      '/query "Sam Lee',
    ]) {
      invalid(draft);
    }
  });
}
