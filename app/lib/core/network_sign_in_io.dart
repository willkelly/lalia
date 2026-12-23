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
import 'network_signup.dart';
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
    String? serviceAccount,
  }) => _authorize(launch, client, (send) async {
    if (serviceAccount != null && !isEndpoint(serviceAccount)) throw _failure;
    final packet = await prepare(await send('directory', {}));
    if (packet == null) return null;
    if (serviceAccount != null && packet['account'] != serviceAccount) {
      throw _failure;
    }
    return _receipt(await send('device', {'request': _publicRequest(packet)}));
  }, serviceAccount: serviceAccount);

  Future<InvitationLink> invite(
    Future<Fields> Function(String digest) sign,
    Future<bool> Function(Uri) launch, {
    http.Client? client,
    String? serviceGuest,
  }) async {
    final link = InvitationLink('${InvitationLink.prefix}${_random()}');
    final packet = await sign(link.digest);
    if (packet
        case {
          'network': String network,
          'account': String account,
          'invitation': Fields scope,
          'delegation': String wire,
        }
        when packet.length == 4 &&
            isEndpoint(network) &&
            isEndpoint(account) &&
            wire.length <= 8192 &&
            RegExp(r'^(?:[0-9a-f]{2})+$').hasMatch(wire)) {
      final expires = scope['expires'];
      if (expires is! int ||
          expires <= DateTime.now().millisecondsSinceEpoch ||
          scope.length != 3 ||
          !_matchesInvitation(scope, link.digest, serviceGuest)) {
        throw _failure;
      }
      return _authorize(launch, client, (send) async {
        final result = jsonDecode(await send('invite', {'request': packet}));
        if (result is! Fields ||
            result['digest'] != link.digest ||
            result['expires'] != expires ||
            expires <= DateTime.now().millisecondsSinceEpoch) {
          throw _failure;
        }
        return link;
      });
    }
    throw _failure;
  }

  Future<String> enroll(
    EnrollmentService service,
    Future<String> Function(SignupPin, String) prepare,
    Future<bool> Function(Uri) launch, {
    http.Client? client,
    InvitationLink? invitation,
    bool serviceSignup = false,
  }) => _authorize(
    launch,
    client,
    (send) async {
      final reply = jsonDecode(await send('directory', {'signup': true}));
      if (reply case {
        'admission': {'network_pin': final pin},
        'challenge': final challenge,
      }) {
        final request = service.request(
          await prepare(
            SignupPin(jsonEncode(pin)),
            service.challenge(jsonEncode(challenge)),
          ),
        );
        final result = await send('enroll', {'request': jsonDecode(request)});
        return service.receipt(result, request: request);
      }
      throw _failure;
    },
    invitation: invitation,
    serviceAccount: serviceSignup ? 'new' : null,
  );

  Future<String> admit(
    Fields? pending,
    Future<Fields> Function(String) prepare,
    Future<bool> Function(Uri) launch, {
    http.Client? client,
    bool refresh = false,
    InvitationLink? invitation,
  }) => _authorize(launch, client, (send) async {
    // A committed attempt may have lost its reply before the guest was
    // indexed. Redeem the saved packet itself, even after role loss.
    final packet = pending != null && !refresh
        ? pending
        : await prepare(
            await send('directory', {
              if (pending != null) 'refresh': _publicAdmission(pending),
            }),
          );
    return send('admit', {'request': _publicAdmission(packet)});
  }, invitation: invitation);

  Future<T> _authorize<T>(
    Future<bool> Function(Uri) launch,
    http.Client? client,
    Future<T> Function(Future<String> Function(String, Fields) send) action, {
    InvitationLink? invitation,
    String? serviceAccount,
  }) async {
    if (serviceAccount != null &&
        (invitation != null ||
            (serviceAccount != 'new' && !isEndpoint(serviceAccount)))) {
      throw _failure;
    }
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
          if (invitation != null) 'invitation': invitation.digest,
          'service_account': ?serviceAccount,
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
        if (invitation != null) 'invite': invitation.token,
        'service_account': ?serviceAccount,
      };
      final transport = client;
      return await action((operation, data) async {
        if (_stop.isCompleted) throw _cancelled;
        final response = _exchange(transport, operation, {...proof, ...data});
        // Finish a submitted write even when the browser is dismissed.
        final result = operation == 'directory'
            ? Future.any([
                response,
                _stop.future.then<String>((_) => throw _cancelled),
              ])
            : response;
        final text = await result.timeout(const Duration(minutes: 1));
        if (operation == 'directory' && _stop.isCompleted) throw _cancelled;
        return text;
      });
    } on MultipleNetworks {
      rethrow;
    } on ProfileBusy {
      rethrow;
    } on EarlierTrial {
      rethrow;
    } on DiskFull {
      rethrow;
    } on DiskIoFailure {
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

bool _matchesInvitation(Fields scope, String digest, String? serviceGuest) {
  String? word(Object? bytes) {
    if (bytes is! List || bytes.length != 32) return null;
    final text = StringBuffer();
    for (final b in bytes) {
      if (b is! int || b < 0 || b > 255) return null;
      text.write(b.toRadixString(16).padLeft(2, '0'));
    }
    return text.toString();
  }

  if (word(scope['digest']) != digest) return false;
  final kind = scope['scope'];
  if (kind is! Fields || kind.length != 1) return false;
  if (serviceGuest != null) {
    final fields = kind['Service'];
    return fields is Fields &&
        fields.length == 1 &&
        word(fields['guest']) == serviceGuest;
  }
  final keys = switch (kind.keys.single) {
    'Device' => const ['device', 'path'],
    'Readmit' => const ['predecessor', 'removals', 'guest'],
    _ => null,
  };
  final fields = kind.values.single;
  return keys != null &&
      fields is Fields &&
      keys.length == fields.length &&
      keys.every((key) => word(fields[key]) != null);
}

Fields _publicAdmission(Fields packet) {
  void check(Fields fields, List<String> names, String wire) {
    if (fields.length != names.length + 1) throw _failure;
    for (final name in [...names, wire]) {
      final bytes = fields[name];
      if (bytes is! List ||
          (name == wire
              ? bytes.isEmpty || bytes.length > 8192
              : bytes.length != 32) ||
          bytes.any((b) => b is! int || b < 0 || b > 255)) {
        throw _failure;
      }
    }
  }

  for (final name in ['network', 'account', 'tip']) {
    final id = packet[name];
    if (id is! String || !isEndpoint(id)) throw _failure;
  }
  if (packet case {
    'guest': Fields guest,
  } when packet.length == 4 && guest.length == 4) {
    if (guest['proof'] case Fields proof when proof.length == 3) {
      if (proof['devices'] case [Fields device]) {
        check({...guest}..remove('proof'), ['predicate', 'attempt'], 'wire');
        check({...proof}..remove('devices'), ['root'], 'record');
        check(device, ['incarnation', 'endpoint', 'signing_key'], 'wire');
        return packet;
      }
    }
  }
  throw _failure;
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
  final limit = (operation == 'directory' || operation == 'admit') && !conflict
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
