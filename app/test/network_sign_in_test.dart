import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/network_pairing.dart';
import 'package:lalia/core/network_sign_in_io.dart';

import '../bin/lalia_service.dart' show forwardingCommand, setupService;

const issuer = 'https://auth.wilk.dev';
const directory = '{"confirmed_directory":{"signed":9007199254740995}}';
const jsonHeaders = {'content-type': 'application/json'};
final code = 'A' * 43;
final device = {
  for (final name in ['endpoint', 'incarnation', 'recipient', 'signing_key'])
    name: List.filled(32, 1),
  'wire': [1, 2, 3],
};
final packet = {
  for (final id in ['network', 'account', 'tip', 'attempt']) id: '01' * 32,
  'device': device,
};

class Browser {
  Browser(Uri page) : params = Uri.splitQueryString(page.fragment) {
    expect(page.removeFragment().toString(), '$issuer/account/native');
    expect(params.length, 6);
    expect(params['client_id'], 'lalia-linux');
    expect(params['response_type'], 'code');
    expect(params['code_challenge_method'], 'S256');
    expect(redirect.host, '127.0.0.1');
    expect(redirect.scheme, 'http');
    expect(redirect.path, '/lalia');
    expect(redirect.port, greaterThan(1023));
  }

  final Map<String, String> params;
  late final redirect = Uri.parse(params['redirect_uri']!);
  Uri get reply => redirect.replace(
    queryParameters: {'code': code, 'state': params['state'], 'iss': issuer},
  );

  Future<int> send(Uri uri, {String? host, String method = 'GET'}) async {
    final client = HttpClient()..findProxy = (_) => 'DIRECT';
    try {
      final request = await client.openUrl(method, uri);
      if (host != null) request.headers.set('Host', host);
      final response = await request.close();
      expect(response.headers.value('Cache-Control'), 'no-store');
      expect(await utf8.decodeStream(response), isNot(contains(code)));
      return response.statusCode;
    } finally {
      client.close(force: true);
    }
  }
}

Future<bool> signIn(Uri page) async {
  final browser = Browser(page);
  return await browser.send(browser.reply) == 200;
}

void main() {
  test(
    'service setup refuses exposed or linked secrets before login',
    () async {
      final dir = await Directory.systemTemp.createTemp('service-');
      addTearDown(() => dir.delete(recursive: true));
      final secret = File('${dir.path}/link');
      await secret.writeAsString('https://auth.wilk.dev/invite#${'A' * 43}');
      final alias = await Link('${dir.path}/alias').create(secret.path);
      Future<void> join(String path) => setupService(
        ['join', 'home', '${dir.path}/host', 'blind_custody', path],
        'unused',
        (_) => fail('unexpected login'),
      );
      expect((await Process.run('chmod', ['644', secret.path])).exitCode, 0);
      await expectLater(join(secret.path), throwsFormatException);
      expect((await Process.run('chmod', ['600', secret.path])).exitCode, 0);
      await expectLater(join(alias.path), throwsFormatException);
      await expectLater(
        setupService(
          ['code', secret.path],
          'unused',
          (_) => fail('unexpected output'),
        ),
        throwsA(isA<CoreFailure>()),
      );
      expect(
        await secret.readAsString(),
        'https://auth.wilk.dev/invite#${'A' * 43}',
      );
    },
    skip: !Platform.isLinux,
  );

  test(
    'a failed SSH bind can be cancelled without spending the service login',
    () async {
      final flow = NetworkSignIn();
      final launched = Completer<Uri>();
      final revision = '02' * 32;
      final result = flow.receipt(
        (_) async => fail('prepared a device'),
        (page) async {
          launched.complete(page);
          return true;
        },
        serviceAccount: revision,
        client: MockClient((_) async => fail('unexpected request')),
      );
      final page = await launched.future;
      final params = Uri.splitQueryString(page.fragment);
      expect(params['service_account'], revision);
      expect(params.containsKey('invitation'), isFalse);
      final port = Uri.parse(params['redirect_uri']!).port;
      final socket = '127.0.0.1:$port';
      expect(
        forwardingCommand('user@home', page),
        'ssh -N -o ExitOnForwardFailure=yes -L $socket:$socket user@home',
      );
      for (final host in [
        '-oProxyCommand=x',
        'user@host; echo',
        'host\nnext',
        'host name',
      ]) {
        expect(() => forwardingCommand(host, page), throwsFormatException);
      }
      await expectLater(
        ServerSocket.bind(InternetAddress.loopbackIPv4, port),
        throwsA(isA<SocketException>()),
      );
      flow.cancel();
      await expectLater(result, throwsA(isA<SignInCancelled>()));
      final replacement = await ServerSocket.bind(
        InternetAddress.loopbackIPv4,
        port,
      );
      await replacement.close();
    },
  );

  test('unexpected setup material never leaves the app', () async {
    for (final bad in [
      {...packet, 'recovery': 'private'},
      {
        ...packet,
        'device': {...device, 'secret': 'private'},
      },
      {
        ...packet,
        'device': {
          ...device,
          'wire': ['private'],
        },
      },
    ]) {
      await expectLater(
        NetworkSignIn().receipt(
          (_) async => bad,
          signIn,
          client: MockClient((post) async {
            expect(post.url.path, '/native/directory');
            return http.Response(directory, 200, headers: jsonHeaders);
          }),
        ),
        throwsA(isA<CoreFailure>()),
      );
    }
  });

  test(
    'only the exact browser return releases a lookup and one bound redemption',
    () async {
      final flow = NetworkSignIn();
      late Browser browser;
      var posts = 0;
      final client = MockClient((request) async {
        posts++;
        expect(
          request.url.toString(),
          '$issuer/native/${posts == 1 ? "directory" : "device"}',
        );
        expect(request.method, 'POST');
        expect(request.followRedirects, isFalse);
        final body = jsonDecode(request.body);
        final verifier = body['code_verifier'];
        final digest = sha256.convert(ascii.encode(verifier));
        expect(
          base64Url.encode(digest.bytes).replaceAll('=', ''),
          browser.params['code_challenge'],
        );
        expect(browser.params.values, isNot(contains(verifier)));
        expect(body, {
          'code': code,
          'redirect_uri': browser.redirect.toString(),
          'code_verifier': verifier,
          if (posts == 2) 'request': packet,
        });
        return http.Response(
          posts == 1 ? directory : '{"receipt":"abcd"}',
          200,
          headers: {'content-type': 'application/json'},
        );
      });
      final result = await flow.receipt(
        (value) async {
          expect(value, directory);
          expect(posts, 1);
          return packet;
        },
        (page) async {
          browser = Browser(page);
          final reply = browser.reply;
          for (final invalid in [
            reply.replace(path: '/elsewhere'),
            reply.replace(
              query: '${reply.query}&state=${browser.params['state']}',
            ),
            reply.replace(query: '${reply.query}&other=1'),
            for (final field in ['state', 'iss', 'code'])
              reply.replace(
                queryParameters: {...reply.queryParameters, field: 'wrong'},
              ),
          ]) {
            expect(await browser.send(invalid), 400);
          }
          expect(
            await browser.send(reply, host: 'localhost:${reply.port}'),
            400,
          );
          expect(await browser.send(reply, method: 'POST'), 400);
          expect(posts, 0);
          expect(await browser.send(reply), 200);
          return true;
        },
        client: client,
      );
      expect(result, 'abcd');
      expect(posts, 2);
      await expectLater(
        browser.send(browser.reply),
        throwsA(isA<SocketException>()),
      );
      await expectLater(
        flow.receipt((_) async => packet, (_) async => true),
        throwsA(isA<CoreFailure>()),
      );
    },
  );

  test(
    'cancelling closes the listener and a new launch has independent state and challenge',
    () async {
      final browsers = <Browser>[];
      for (var i = 0; i < 2; i++) {
        final flow = NetworkSignIn();
        final launched = Completer<Browser>();
        final result = flow.receipt((_) async => fail('prepared'), (
          page,
        ) async {
          launched.complete(Browser(page));
          return true;
        });
        final browser = await launched.future;
        browsers.add(browser);
        flow.cancel();
        await expectLater(result, throwsA(isA<CoreFailure>()));
        await expectLater(
          browser.send(browser.reply),
          throwsA(isA<SocketException>()),
        );
      }
      for (final name in ['state', 'code_challenge']) {
        expect(browsers.first.params[name], isNot(browsers.last.params[name]));
      }
    },
  );

  test('exchange errors never show credentials or retry redemption', () async {
    for (final reply in [
      http.Response('', 307, headers: {'location': 'https://example.org/'}),
      http.Response(
        '{"receipt":"abcd","other":true}',
        200,
        headers: {'content-type': 'application/json'},
      ),
      http.Response(
        '{"receipt":"${'aa' * 4097}"}',
        200,
        headers: {'content-type': 'application/json'},
      ),
      http.Response(code, 200, headers: {'content-type': 'application/json'}),
    ]) {
      var posts = 0;
      final result = NetworkSignIn().receipt(
        (_) async => packet,
        signIn,
        client: MockClient((_) async {
          posts++;
          return posts == 1
              ? http.Response(directory, 200, headers: jsonHeaders)
              : reply;
        }),
      );
      await expectLater(
        result,
        throwsA(
          isA<CoreFailure>().having(
            (e) => e.reason,
            'reason',
            'Could not add this device. Sign in again.',
          ),
        ),
      );
      expect(posts, 2);
    }
  });

  test(
    'a resumed addition needs only the directory, never another receipt',
    () async {
      final result = await NetworkSignIn().receipt(
        (value) async {
          expect(value, directory);
          return null;
        },
        signIn,
        client: MockClient((request) async {
          expect(request.url.path, '/native/directory');
          return http.Response(directory, 200, headers: jsonHeaders);
        }),
      );
      expect(result, isNull);
    },
  );

  test('an ambiguous or failed lookup never prepares a writer', () async {
    for (final error in ['multiple_networks', 'advance_required']) {
      final result = NetworkSignIn().receipt(
        (_) async => fail('prepared'),
        signIn,
        client: MockClient(
          (_) async => http.Response(
            jsonEncode({'error': error}),
            409,
            headers: jsonHeaders,
          ),
        ),
      );
      await expectLater(
        result,
        throwsA(
          error == 'multiple_networks'
              ? isA<MultipleNetworks>()
              : isA<CoreFailure>().having(
                  (e) => e.reason,
                  'message',
                  isNot(contains(error)),
                ),
        ),
      );
    }
  });
}
