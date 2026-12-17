import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'package:crypto/crypto.dart';
import 'package:http/http.dart' as http;
import 'package:http/io_client.dart';

import 'core.dart';
import 'network_pairing.dart';
import 'setup.dart';
import 'trust_roots_io.dart';

const signInIssuer = 'https://auth.wilk.dev';
const _failure = CoreFailure('Could not add this device. Sign in again.');
const _cancelled = SignInCancelled();

String _encode(List<int> bytes) => base64Url.encode(bytes).replaceAll('=', '');

String _random() {
  final random = Random.secure();
  return _encode(List.generate(32, (_) => random.nextInt(256)));
}

/// One browser launch, one directory read, at most one redemption.
/// A resumed, already signed addition needs no further receipt.
class NetworkSignIn {
  final _stop = Completer<void>();
  bool _started = false;

  void cancel() {
    if (!_stop.isCompleted) _stop.complete();
  }

  Future<String?> receipt(
    Future<Fields?> Function(String directory) prepare,
    Future<bool> Function(Uri) launch, {
    http.Client? client,
  }) async {
    if (_started || _stop.isCompleted) throw _cancelled;
    _started = true;
    HttpServer? listener;
    try {
      final verifier = _random();
      final state = _random();
      listener = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      if (_stop.isCompleted) throw _cancelled;
      final redirect = Uri.parse('http://127.0.0.1:${listener.port}/lalia');
      final parameters = Uri(
        queryParameters: {
          'client_id': 'lalia-linux',
          'response_type': 'code',
          'redirect_uri': redirect.toString(),
          'state': state,
          'code_challenge_method': 'S256',
          'code_challenge': _encode(
            sha256.convert(ascii.encode(verifier)).bytes,
          ),
        },
      );
      final page = Uri.parse(
        '$signInIssuer/account/native#${parameters.query}',
      );
      final callback = _callback(listener, redirect, state);
      final opened = Future.sync(() => launch(page)).then((ok) {
        if (!ok) throw _failure;
      });
      final code = await Future.any([
        Future.wait<void>([
          callback,
          opened,
        ], eagerError: true).then((_) => callback),
        _stop.future.then<String>((_) => throw _cancelled),
      ]);
      await listener.close(force: true);
      listener = null;
      client ??= IOClient(HttpClient(context: await linuxTrustRoots()));
      if (_stop.isCompleted) throw _cancelled;
      final proof = {
        'code': code,
        'redirect_uri': redirect.toString(),
        'code_verifier': verifier,
      };
      final directory = await Future.any([
        _exchange(client, 'directory', proof),
        _stop.future.then<String>((_) => throw _cancelled),
      ]).timeout(const Duration(minutes: 1));
      if (_stop.isCompleted) throw _cancelled;
      final packet = await prepare(directory);
      if (packet == null) return null;
      if (_stop.isCompleted) throw _cancelled;
      final result = await _exchange(client, 'device', {
        ...proof,
        'request': _publicRequest(packet),
      }).timeout(const Duration(minutes: 1));
      return _receipt(result);
    } on MultipleNetworks {
      rethrow;
    } on ProfileBusy {
      rethrow;
    } on Exception {
      // Network and parser exceptions can quote the browser reply.
      throw _stop.isCompleted ? _cancelled : _failure;
    } finally {
      client?.close();
      await listener?.close(force: true);
    }
  }
}

// Keep installation secrets and recovery material out of the HTTP body
// even if the peer returns a different kind of setup message.
Fields _publicRequest(Fields packet) {
  const ids = ['network', 'account', 'tip', 'attempt'];
  const keys = ['endpoint', 'incarnation', 'recipient', 'signing_key'];
  final device = packet['device'];
  if (packet.length != ids.length + 1 ||
      device is! Fields ||
      device.length != keys.length + 1) {
    throw _failure;
  }
  for (final name in ids) {
    final id = packet[name];
    if (id is! String || !isEndpoint(id)) throw _failure;
  }
  final copy = <String, List<int>>{};
  for (final name in [...keys, 'wire']) {
    final bytes = device[name];
    if (bytes is! List ||
        (name == 'wire'
            ? bytes.isEmpty || bytes.length > 4096
            : bytes.length != 32) ||
        bytes.any((b) => b is! int || b < 0 || b > 255)) {
      throw _failure;
    }
    copy[name] = List<int>.from(bytes);
  }
  return {...packet, 'device': copy};
}

Future<String> _callback(HttpServer server, Uri redirect, String state) async {
  await for (final request in server) {
    final response = request.response
      ..persistentConnection = false
      ..headers.contentType = ContentType.text
      ..headers.set('Cache-Control', 'no-store')
      ..headers.set('Referrer-Policy', 'no-referrer');
    final uri = request.uri;
    final fields = uri.queryParametersAll;
    final code = fields['code']?.singleOrNull;
    if (request.method == 'GET' &&
        request.headers['host']?.singleOrNull == redirect.authority &&
        !uri.hasScheme &&
        !uri.hasAuthority &&
        !uri.hasFragment &&
        uri.path == redirect.path &&
        fields.length == 3 &&
        fields['iss']?.singleOrNull == signInIssuer &&
        fields['state']?.singleOrNull == state &&
        code != null &&
        RegExp(r'^[A-Za-z0-9_-]{43}$').hasMatch(code)) {
      response.write('Return to Lalia to finish signing in.');
      await response.close();
      return code;
    }
    response.statusCode = HttpStatus.badRequest;
    await response.close();
  }
  throw _failure;
}

Future<String> _exchange(
  http.Client client,
  String operation,
  Fields fields,
) async {
  final post =
      http.Request('POST', Uri.parse('$signInIssuer/native/$operation'))
        ..followRedirects = false
        ..headers['Content-Type'] = 'application/json'
        ..body = jsonEncode(fields);
  final reply = await client.send(post);
  final conflict = operation == 'directory' && reply.statusCode == 409;
  if ((!conflict && reply.statusCode != 200) ||
      reply.headers['content-type']?.split(';').first.trim().toLowerCase() !=
          'application/json') {
    throw _failure;
  }
  final limit = operation == 'directory' && !conflict
      ? 11 * 1024 * 1024
      : 16384;
  final bytes = BytesBuilder(copy: false);
  await for (final chunk in reply.stream) {
    if (bytes.length + chunk.length > limit) throw _failure;
    bytes.add(chunk);
  }
  final text = utf8.decode(bytes.takeBytes());
  if (conflict) {
    if (jsonDecode(text) case {'error': 'multiple_networks'}) {
      throw const MultipleNetworks();
    }
    throw _failure;
  }
  // Let the peer parse the exact directory, including large integers.
  return text;
}

String _receipt(String text) {
  final result = jsonDecode(text);
  if (result is Fields && result.length == 1) {
    final receipt = result['receipt'];
    if (receipt is String &&
        receipt.length <= 8192 &&
        RegExp(r'^(?:[a-f0-9]{2})+$').hasMatch(receipt)) {
      return receipt;
    }
  }
  throw _failure;
}
