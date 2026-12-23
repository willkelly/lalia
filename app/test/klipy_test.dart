import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:lalia/ui/klipy.dart';
import 'package:lalia/ui/gif_picker.dart';
import 'package:lalia/ui/model.dart' show SetExternalMedia, Submit;

import 'support/app.dart';

void main() {
  const url = 'https://static.klipy.com/ii/test/river.gif?x=A%2FB&y=3';
  const small = 'https://static2.klipy.com/ii/test/small.gif';
  Map<String, Object?> item(String title, String link) => {
    'title': title,
    'file': {
      'sm': {
        'gif': {'url': small},
      },
      'md': {
        'gif': {'url': link},
      },
    },
  };

  test(
    'direct searches preserve result order and exact delivery URLs',
    () async {
      final source = Klipy('fixture');
      for (final query in ['', 'waves & water']) {
        final client = MockClient((request) async {
          expect(request.method, 'GET');
          expect(request.url.host, 'api.klipy.com');
          expect(
            request.url.path,
            '/api/v1/fixture/gifs/${query.isEmpty ? 'trending' : 'search'}',
          );
          expect(
            request.url.queryParameters['q'],
            query.isEmpty ? null : query,
          );
          expect(
            request.url.queryParameters.containsKey('customer_id'),
            isFalse,
          );
          return http.Response(
            jsonEncode({
              'result': true,
              'data': {
                'data': [item('Waves', url), item('Calm', small)],
              },
            }),
            200,
          );
        });
        final results = await source.search(client, query);
        expect(results.map((gif) => gif.title), ['Waves', 'Calm']);
        expect(results.first.thumbnail, small);
        expect(results.first.url, url);
      }
    },
  );

  test('malformed media cannot redirect a result to another host', () async {
    for (final link in [
      'http://static.klipy.com/ii/a.gif',
      'https://static.klipy.com.example.org/ii/a.gif',
      'https://static.klipy.com@other.example/ii/a.gif',
      'https://static.klipy.com:8080/ii/a.gif',
      'https://api.klipy.com/ii/a.gif',
      'https://static.klipy.com/ii/a.gif.exe',
    ]) {
      final client = MockClient(
        (_) async => http.Response(
          jsonEncode({
            'result': true,
            'data': {
              'data': [item('Waves', url), item('Other', link)],
            },
          }),
          200,
        ),
      );
      await expectLater(
        Klipy('fixture').search(client, ''),
        throwsFormatException,
      );
    }
  });

  test(
    'a media request rejects redirects and excessive canvas dimensions',
    () async {
      final source = Klipy('');
      final gif = base64Decode(
        'R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==',
      );
      for (final (status, bytes) in [
        (302, gif),
        (200, [0, 1, 2]),
        (200, [...gif.take(6), 1, 8, ...gif.skip(8)]),
        (200, [...gif.take(8), 0, 0, ...gif.skip(10)]),
      ]) {
        final client = MockClient((request) async {
          expect(request.followRedirects, isFalse);
          expect(request.url.toString(), url);
          return http.Response.bytes(bytes, status);
        });
        await expectLater(source.media(client, url), throwsFormatException);
      }
      final client = MockClient((_) async => http.Response.bytes(gif, 200));
      expect(await source.media(client, url), gif);
    },
  );

  testWidgets('a missing key or opt-out never starts a search', (tester) async {
    for (final off in [false, true]) {
      final source = Klipy(
        off ? 'fixture' : '',
        client: () => fail('Unexpected request'),
      );
      final store = await pumpApp(tester, key: off, klipy: source);
      if (off) {
        store.dispatch(SetExternalMedia(store.state.channelScope, false));
        say(store, '#general', 'incoming', url);
        await tester.pumpAndSettle();
        expect(find.text(url), findsOneWidget);
        expect(find.byType(KlipyImage), findsNothing);
      }
      if (!off) {
        expect(byId('gif:#general'), findsNothing);
        continue;
      }
      await tester.tap(byId('gif:#general'));
      await tester.pumpAndSettle();
      expect(find.textContaining('in Settings'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(find.text('Powered by KLIPY'), findsNothing);
    }
  });

  testWidgets('search inserts a URL into the draft; only sending renders it', (
    tester,
  ) async {
    final requests = <Uri>[];
    final source = Klipy(
      'fixture',
      client: () => MockClient((request) async {
        requests.add(request.url);
        if (request.url.host != 'api.klipy.com') return http.Response('', 404);
        final query = request.url.queryParameters['q'];
        return http.Response(
          jsonEncode({
            'result': true,
            'data': {
              'data': [if (query == 'water') item('Waves', url)],
            },
          }),
          200,
        );
      }),
    );
    final store = await pumpApp(
      tester,
      klipy: source,
      size: const Size(420, 680),
    );
    await tester.enterText(composer('#general'), 'Look');
    await tester.tap(byId('gif:#general'));
    await tester.pumpAndSettle();
    expect(find.text('No GIFs found'), findsOneWidget);
    expect(find.text('Search KLIPY'), findsOneWidget);
    await tester.enterText(
      find.descendant(
        of: find.byType(Dialog),
        matching: find.byType(TextField),
      ),
      'water',
    );
    await tester.testTextInput.receiveAction(TextInputAction.search);
    await tester.pumpAndSettle();
    expect(requests.last.toString(), small);
    await tester.tap(find.byType(KlipyImage));
    await tester.pumpAndSettle();
    expect(store.state.conv('#general').draft, 'Look $url');
    expect(store.state.rowsOf('#general'), isEmpty);
    expect(requests, hasLength(3));
    store.dispatch(const Submit('#general'));
    await tester.pumpAndSettle();
    expect(requests.last.toString(), url);
    expect(find.byType(KlipyImage), findsOneWidget);
    store.dispatch(SetExternalMedia(store.state.channelScope, false));
    await tester.pumpAndSettle();
    expect(find.byType(KlipyImage), findsNothing);
    expect(find.text(url), findsOneWidget);
    expect(requests, hasLength(4));
  });
}
