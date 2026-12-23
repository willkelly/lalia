import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart' hide text;
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:lalia/core/links.dart';
import 'package:lalia/core/preview.dart';
import 'package:lalia/core/preview_io.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/hegel.dart';

void main() {
  const url = 'http://example.org/read?one=2&two=3#part';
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

  test('public page metadata is text and cannot replace the target', () async {
    final preview = await loadPreview(
      url,
      client: MockClient((request) async {
        expect(request.url.toString(), 'http://example.org/read?one=2&two=3');
        return http.Response(
          '''
        <title>Fallback</title>
        <meta property="og:title" content="Tea &amp; Coffee">
        <meta property="og:url" content="https://elsewhere.example">
        <meta name="description" content=" A   quiet
        place ">
        <body>Ignore this
      ''',
          200,
          headers: {'content-type': 'text/html; charset=UTF-8'},
        );
      }),
    );
    expect(preview?.url, url);
    expect(preview?.title, 'Tea & Coffee');
    expect(preview?.description, 'A quiet place');
  });

  test('limits and unsupported responses leave plain links usable', () async {
    for (final (status, type, body) in [
      (200, 'text/html', '${' ' * 65536}<title>Too late</title>'),
      (200, 'image/png', '<title>Not HTML</title>'),
      (404, 'text/html', '<title>Not found</title>'),
      (200, 'text/html; charset=windows-1252', '<title>Wrong encoding</title>'),
      (
        200,
        'text/html',
        '<meta charset="Shift_JIS"><title>Wrong encoding</title>',
      ),
      (
        200,
        'text/html',
        '<meta http-equiv="Content-Type" content="text/html; charset=latin1"><title>Wrong encoding</title>',
      ),
    ]) {
      final client = MockClient(
        (_) async =>
            http.Response(body, status, headers: {'content-type': type}),
      );
      expect(await loadPreview(url, client: client), isNull);
    }
    expect(
      await loadPreview(
        url,
        client: MockClient((_) async => throw http.ClientException('offline')),
      ),
      isNull,
    );
  });

  test('local addresses are clickable but never published as metadata', () {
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
      expect(publicAddress(address), isFalse, reason: ip);
      expect(
        webAddress(
          Uri.http(
            address.type == InternetAddressType.IPv6 ? '[$ip]' : ip,
          ).toString(),
        ),
        isNotNull,
      );
    }
    expect(publicAddress(InternetAddress('1.1.1.1')), isTrue);
    expect(publicAddress(InternetAddress('2606:4700:4700::1111')), isTrue);
  });

  property('only a valid visible web link requests a launch', (tc) {
    final scheme = tc.draw(
      sampled(['http', 'HTTPS', 'file', 'javascript', 'ftp', 'data']),
    );
    final s = UiState(clientId: 'x')
      ..drawerOpen = tc.draw(booleans())
      ..dialog = tc.draw(booleans()) ? const OverviewDialog() : null;
    final target = '$scheme://example.org/t_(a)?a=1&b=2#c';
    final result = step(s, OpenLink(target));
    final allowed =
        ['http', 'HTTPS'].contains(scheme) && s.dialog == null && !s.drawerOpen;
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
        Command.preview(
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
    handle.dispose();
  });

  testWidgets('only the sender fetches; slow metadata never blocks sending', (
    tester,
  ) async {
    final requests = <String>[];
    final opened = <Uri>[];
    final pending = Completer<LinkPreview?>();
    final store = await pumpApp(
      tester,
      size: const Size(360, 640),
      preview: (address) {
        requests.add(address);
        return pending.future;
      },
      launch: (uri) async {
        opened.add(uri);
        return true;
      },
    );
    say(store, '#general', 'received', url);
    await tester.enterText(composer('#general'), 'Read ($url).');
    await tester.pump();
    expect(requests, isEmpty);
    store.dispatch(const Submit('#general'));
    await tester.pump();
    expect(store.state.rowsOf('#general').last.text, 'Read ($url).');
    expect(requests, [url]);
    await tester.enterText(composer('#general'), 'next message');
    pending.complete(const LinkPreview(url, 'Page title', 'Description'));
    await tester.pumpAndSettle();
    expect(find.text('Page title'), findsOneWidget);
    expect(find.text('example.org'), findsOneWidget);
    expect(opened, isEmpty);
    await tester.tap(find.text('Page title'));
    await tester.pump();
    expect(opened, [Uri.parse(url)]);
    expect(requests, [url]);
    expect(store.state.conv('#general').draft, 'next message');
    expect(store.state.dialog, isNull);
  });

  testWidgets(
    'Settings stops new previews and drops a late response even after re-enabling',
    (tester) async {
      final requests = <String>[];
      final pending = Completer<LinkPreview?>();
      final store = await pumpApp(
        tester,
        preview: (address) {
          requests.add(address);
          return pending.future;
        },
      );
      Future<void> send() async {
        await tester.enterText(composer('#general'), url);
        store.dispatch(const Submit('#general'));
        await tester.pumpAndSettle();
      }

      Future<void> toggle() async {
        await tester.tap(byId('settings'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('Load external previews & GIFs'));
        await tester.pumpAndSettle();
        store.dispatch(const Escape());
        await tester.pumpAndSettle();
      }

      await send();
      expect(requests, [url]);
      await toggle();
      await send();
      expect(requests, [url]);
      await toggle();
      pending.complete(const LinkPreview(url, 'Late title', ''));
      await tester.pumpAndSettle();
      expect(find.text('Late title'), findsNothing);
      await send();
      expect(requests, [url, url]);
      expect(find.text('Late title'), findsOneWidget);
    },
  );

  testWidgets('preview URLs must match a whole link, not just a prefix', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    say(store, '#general', 'other', 'http://example.org.evil.example/');
    store.dispatch(
      Inject(
        Command.preview(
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
