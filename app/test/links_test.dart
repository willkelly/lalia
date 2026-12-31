import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart' show FontWeight, Text;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart' hide text;
import 'package:lalia/core/links.dart';
import 'package:lalia/core/markup.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/search.dart' show snippet;
import 'package:lalia/ui/calendar_time.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/theme.dart';

import 'support/app.dart';
import 'support/commands.dart';
import 'support/hegel.dart';

void main() {
  test('look up only canonical writer IDs outside inline and fenced code', () {
    const last = '18446744073709551615';
    const bad =
        '<@0> <@012> <@+1> <@-7> <@18446744073709551616> <@!> <@&02> '
        '<:x:18446744073709551616> <:bad-name:2> <::4> <t:0:G> <t:> '
        '<t:8640000000001> <t:-8640000000001:T> <t:9223372036854775808>';
    const code = '`<@1> <#7>` `` `<@!2>` `` ```dart\n<@3> <t:0:t> `\n```';
    const words = '<@1> <#7>  `<@!2>`  <@3> <t:0:t> `';
    const text = '$bad $code <@4> <@!$last> <@&4> ||<@5>|| <@4> ||<@6>';
    expect(mentionedWriters(text), ['4', last, '5', '4', '6']);
    expect(mentionedWriters(text, hideSpoilers: true), ['4', last, '4']);
    final message = MessageText(
      text,
      channels: const {'<#7>': 'here'},
      writers: const {'4': 'Ada', last: null, '5': '', '6': '\u2068\u202e'},
      time: (_, _) => 'unexpected time',
    );
    expect(
      message.read(),
      '$bad $words @Ada @someone @role ||@someone|| @Ada ||@someone',
    );
    expect(
      message.read(hideSpoilers: true),
      '$bad $words @Ada @someone @role (spoiler) @Ada (spoiler)',
    );
    // Copying just the sign must retain the context of both delimiters.
    final at = text.indexOf('<@1>');
    expect(message.read(start: at, end: at + 4), '<@1>');
    expect(mentionedWriters('||`|| <@4>` <@5>', hideSpoilers: true), ['5']);
  });

  test('only open spoilers ask for names in a row', () {
    const text = '😺 ||<@1>|| <@2> ||<@3> `<@4>`|| ||<@5>';
    final at = text.indexOf('||<@3>');
    expect(mentionedWriters(text, spoilerOpen: (_) => false), ['2', '5']);
    expect(mentionedWriters(text, spoilerOpen: (i) => i == at), [
      '2',
      '3',
      '5',
    ]);
    expect(mentionedWriters(text, hideSpoilers: true), ['2']);
  });

  test('no range cuts through a closed spoiler or a sign', () {
    const text = 'a||secret <@1>||b<@2>c';
    const message = MessageText(text, writers: {'1': 'Ada', '2': 'Bea'});
    final middle = text.indexOf('b');
    for (var i = 0; i <= text.length; i++) {
      for (var j = i; j <= text.length; j++) {
        String expected(String spoiler) => i == j
            ? ''
            : [
                if (i == 0) 'a',
                if (i < middle && j > 1) spoiler,
                if (i <= middle && j > middle) 'b',
                if (i < text.length - 1 && j > middle + 1) '@Bea',
                if (j == text.length) 'c',
              ].join();
        expect(
          message.read(start: i, end: j),
          expected('||secret @Ada||'),
          reason: 'copy $i..$j',
        );
        expect(
          message.read(start: i, end: j, hideSpoilers: true),
          expected('(spoiler)'),
          reason: 'hidden $i..$j',
        );
      }
    }
    expect(
      message.read(start: 3, end: 9, spoilerOpen: (at) => at == 1),
      'secret',
    );
    expect(
      const MessageText(
        'x ||secret',
      ).read(start: 5, end: 6, hideSpoilers: true),
      '(spoiler)',
    );
  });

  test('a copied label cannot add or move a spoiler mark at either edge', () {
    const text = '<@1>||secret|| <@1>| <@1> <#2>| <@3>';
    final message = MessageText(
      text,
      channels: const {'<#2>': 'room'},
      channel: (_) => '#one||two|',
      writers: const {'1': 'A|B|', '3': 'A|||B|'},
    );
    final copy = message.read(copying: true);
    expect(copy, text);
    expect(
      MessageText(copy).read(hideSpoilers: true),
      '<@1>(spoiler) <@1>| <@1> <#2>| <@3>',
    );
    expect(
      message.read(start: text.indexOf(' '), copying: true),
      ' @A|B∣| @A|B∣ #one∣∣two∣| @A∣∣∣B∣',
    );
    expect(message.read(end: 4, copying: true), '@A|B∣');
  });

  test('adjacent copied labels protect both edges and keep internal bars', () {
    expect(copiedLabel('A|') + copiedLabel('|B'), 'A∣∣B');
    expect(copiedLabel('|A|B|'), '∣A|B∣');
    const message = MessageText('<@1><@2>', writers: {'1': 'A|', '2': '|B'});
    expect(message.read(), '@A|@|B');
    // The second @ puts the following bar inside its label.
    expect(message.read(copying: true), '@A∣@|B');
  });

  test('all time styles use the log clock at the target instant', () {
    String read(String text, {int now = 0}) => MessageText(
      text,
      writers: const {},
      time: (ms, style) =>
          messageTime(ms, style, (at) => (at < 0 ? -1 : 2) * 3600000, now),
    ).read();
    expect(
      read('<t:-1:t> <t:-1:T> <t:-1:d> <t:-1:D>'),
      '22:59 22:59:59 1969-12-31 31 December 1969',
    );
    expect(
      read('<t:0> / <t:0:f> / <t:0:F>'),
      '1 January 1970 02:00 / 1 January 1970 02:00 / Thursday, 1 January 1970 02:00',
    );
    expect(read('<t:0:R> <t:60:R> <t:7200:R>'), 'now in 1 minute in 2 hours');
    expect(read('<t:0:R>', now: 3 * 86400000), '3 days ago');
  });

  property('a writer name is one inert label, even beside links and spoilers', (
    tc,
  ) {
    final name = tc
        .draw(
          lists(
            sampled([
              '||',
              '<@8>',
              '<#7>',
              '`',
              'https://example.org/',
              '😺',
              'שלום',
              '\u202e',
            ]),
            maxSize: 6,
          ),
        )
        .join();
    final safe = 'A$name'
        .replaceAll('\u202e', '')
        .replaceAll('<', '‹')
        .replaceAll('>', '›');
    const text = '<@1>||hide <@8>||<#7> <:cat:3><a:dog_2:5> <@!2>';
    const channels = {'<#7>': 'chat'};
    final message = MessageText(
      text,
      writers: {'1': 'A$name', '8': 'secret'},
      channels: channels,
      channel: (_) => '#room',
    );
    expect(
      message.read(hideSpoilers: true),
      '@$safe(spoiler)#room :cat::dog_2: @…',
    );
    expect(message.read(), '@$safe||hide @secret||#room :cat::dog_2: @…');
    expect(message.signs().map((s) => s.link).nonNulls.map(channelAt), [
      'chat',
    ]);
    expect(previewLinks(text), isEmpty);
    expect(
      const MessageText(text, channels: channels).read(),
      '<@1>||hide <@8>||chat <:cat:3><a:dog_2:5> <@!2>',
    );
  });

  const url = 'http://example.org/read?one=2&two=3#part';
  property('a named link keeps its destination only in a mixed copy', (tc) {
    final parts = tc.draw(
      lists(
        sampled([
          'a',
          'two words',
          '[in brackets]',
          '[[deep]]',
          '  ',
          'שלום',
          '🍒',
          '**typed**',
          '<@8>',
          '<#7>',
          '<:cat:3>',
          '<t:1:R>',
          '\u202e',
        ]),
        maxSize: 8,
      ),
    );
    final label = 'see @Ada https://inner.example/ ${parts.join(' ')} here';
    final visible = label.replaceAll('\u202e', '');
    const address = 'https://one.example/wiki/Test_(a(b))/@Bea';
    final target = tc.draw(booleans()) ? address : '<$address>';
    final link = '[$label]($target)';
    final text = '**a $link b**';
    final message = MessageText(
      text,
      writers: const {'8': 'Ada'},
      channels: const {'<#7>': 'chat'},
    );
    final at = text.indexOf('[');
    final after = at + link.length;
    final parsed = message.addresses().single;
    expect(
      (parsed.start, parsed.end, parsed.text, parsed.label, parsed.uri),
      (at, after, address, visible, Uri.parse(address)),
    );
    expect(previewLinks(text), [parsed]);
    expect(messageLinks(text, channels: message.channels), [parsed]);
    expect(mentionedWriters(text), isEmpty);
    expect(relativeTimes(text), isEmpty);
    expect(message.read(hideSpoilers: true), 'a $visible b');
    final excerpt = snippet(message, []).map((p) => p.text).join();
    expect(
      excerpt.replaceAll(RegExp(' +'), ' '),
      'a $visible b'.replaceAll(RegExp(' +'), ' '),
    );
    expect(message.linkWords().where((w) => w.first).length, 1);
    expect(
      message.linkWords().map((w) => w.label),
      visible.split(' ').where((s) => s.isNotEmpty),
    );
    final begin = tc.draw(integers(min: 0, max: label.runes.length - 1));
    final end = tc.draw(integers(min: begin + 1, max: label.runes.length));
    int boundary(int n) =>
        at + 1 + String.fromCharCodes(label.runes.take(n)).length;
    String copy(int i, int j) => message.read(start: i, end: j, copying: true);
    expect(
      copy(boundary(begin), boundary(end)),
      text.substring(boundary(begin), boundary(end)).replaceAll('\u202e', ''),
    );
    expect(copy(0, boundary(end)), 'a $link');
    expect(copy(boundary(begin), text.length), '$link b');
    expect(message.read(copying: true, transcript: true), 'a $link b');
    final masked = outsideLinksAndCode('🍒 $link $address @Cam');
    expect(masked, '🍒 ${' ' * link.length} ${' ' * address.length} @Cam');
    final guarded = '`$link` ||$link||';
    expect(previewLinks(guarded), isEmpty);
    expect(MessageText(guarded).read(hideSpoilers: true), '$link (spoiler)');
    expect(
      MessageText(
        guarded,
      ).read(copying: true, start: guarded.lastIndexOf('@Ada')),
      '||$link||',
    );
  });

  test('incomplete and deep brackets leave the next link readable', () {
    final deep = '[' * 10000;
    final label = '$deep words ${']' * 10000}';
    final text = '$deep [$label]($url)';
    expect(MessageText(text).read(), '$deep $label');
    expect(messageLinks(text).single.label, label);
  });

  test('visible links match the shared whole-token examples', () {
    final file = File('../doc/vectors/links.json');
    final Object? vectors = jsonDecode(file.readAsStringSync());
    if (vectors is! List<Object?> || vectors.isEmpty) {
      fail('expected link examples in ${file.path}');
    }
    for (final example in vectors) {
      if (example case {
        'text': final String text,
        'tokens': final List<Object?> tokens,
      }) {
        expect(
          messageLinks(text).map((link) => link.text),
          tokens,
          reason: text,
        );
      } else {
        fail('not a link example: $example');
      }
    }
  });

  test('local addresses are clickable', () {
    for (final ip in [
      '127.0.0.1',
      '192.168.2.1',
      '10.1.2.3',
      '172.16.3.4',
      '169.254.1.1',
      '::1',
      '::ffff:127.0.0.1',
      'fd00::1',
      'fe80::1',
    ]) {
      final address = InternetAddress(ip);
      expect(
        webAddress(
          Uri.http(
            address.type == InternetAddressType.IPv6 ? '[$ip]' : ip,
          ).toString(),
        ),
        isNotNull,
      );
    }
  });

  property('only a valid visible web link requests a launch', (tc) {
    final scheme = tc.draw(
      sampled(['http', 'HTTPS', 'file', 'javascript', 'ftp', 'data']),
    );
    final s = UiState(clientId: 'x')
      ..drawerOpen = tc.draw(booleans())
      ..dialog = tc.draw(booleans()) ? const OverviewDialog() : null;
    final target = '$scheme://example.org/t_(a)?a=1&b=2#c';
    final web = ['http', 'HTTPS'].contains(scheme);
    for (final literal in [
      '[]($url)',
      '[  ]($url)',
      '[two\nlines]($url)',
      '![photo]($url)',
      '[words]($url "title")',
      '[words](../here)',
      '[words][reference]',
      '[words](http://user@example.org)',
      '[words](not a link)',
      if (!web) '[words]($target)',
    ]) {
      final addresses = [if (literal.contains(url)) url];
      expect(MessageText(literal).read(), literal);
      expect(messageLinks(literal).map((l) => l.text), addresses);
      expect(previewLinks(literal).map((l) => l.text), addresses);
    }
    expect(messageLinks('[words]($target)').map((l) => l.text), [
      if (web) target,
    ]);
    final result = step(s, OpenLink(target));
    final allowed = web && s.dialog == null && !s.drawerOpen;
    expect(result.effects.whereType<LaunchLink>().map((e) => e.uri), [
      if (allowed) Uri.parse(target),
    ]);
    expect(result.state.toJson(), s.toJson());
  });

  testWidgets('chat links and previews expose enabled actions', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    say(store, '#general', 'received', url);
    store.dispatch(
      Inject(
        previewOf(
          '#general',
          'received',
          const LinkPreview(url, 'Page title', ''),
        ),
      ),
    );
    await tester.pumpAndSettle();
    for (final label in [url, 'Page title']) {
      expect(
        tester.getSemantics(find.text(label)),
        isSemantics(isLink: true, isEnabled: true, hasTapAction: true),
        reason: label,
      );
    }
    // Told apart by weight and ink, without a line under it.
    final link = tester.widget<Text>(find.text(url)).style!;
    expect(link.decoration, isNull);
    expect(link.fontWeight, FontWeight.w600);
    expect(link.color, Look.standard.accent);
    handle.dispose();
  });

  testWidgets('preview URLs must match a whole link, not just a prefix', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    say(store, '#general', 'other', 'http://example.org.evil.example/');
    store.dispatch(
      Inject(
        previewOf(
          '#general',
          'other',
          const LinkPreview('http://example.org', 'Misleading', ''),
        ),
      ),
    );
    await tester.pump();
    expect(find.text('Misleading'), findsNothing);
    expect(find.text('http://example.org.evil.example/'), findsOneWidget);
  });
}
