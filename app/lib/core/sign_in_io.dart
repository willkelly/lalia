import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import '../ui/launch.dart';
import 'core.dart';
import 'frb/api.dart';
import 'frb_core.dart';
import 'open_io.dart';
import 'sign_in.dart';
import 'trust_roots_io.dart';

SignInPort signInPort() => SignInIo();

class SignInIo implements SignInPort {
  SignInIo({Map<String, String>? environment, this.service = signInService})
    : _env = environment ?? Platform.environment;

  @override
  final String service;
  final Map<String, String> _env;
  Completer<void>? _stop;

  /// Larger than any roster in base64.
  static const _largest = 1 << 20;

  @override
  Future<BrowserAnswer> listen(String state) async =>
      Loopback(await HttpServer.bind(InternetAddress.loopbackIPv4, 0), state);

  @override
  Future<bool> launch(Uri page) => launchExternal(page);

  @override
  void abort() {
    if (_stop case final stop? when !stop.isCompleted) stop.complete();
  }

  @override
  Future<Map<String, Object?>> post(
    String what,
    Map<String, String> body,
  ) async {
    final address = Uri.parse('$service/network/$what');
    final host = address.host;
    // Only this post is stopped by the next abort().
    final stop = _stop = Completer<void>();
    final client = HttpClient(context: await linuxTrustRoots());
    unawaited(stop.future.then((_) => client.close(force: true)));
    final int status;
    final Object? reply;
    try {
      final request = await client.postUrl(address);
      request
        ..followRedirects = false
        ..headers.contentType = ContentType('application', 'json')
        ..add(utf8.encode(jsonEncode(body)));
      final response = await request.close();
      final bytes = BytesBuilder(copy: false);
      await for (final chunk in response) {
        if (bytes.length + chunk.length > _largest) {
          throw const FormatException('too long');
        }
        bytes.add(chunk);
      }
      status = response.statusCode;
      reply = jsonDecode(utf8.decode(bytes.takeBytes()));
    } on FormatException {
      throw Unanswered('$host gave an unexpected answer.');
    } on IOException {
      throw Unanswered('Cannot reach $host. Check your connection.');
    } finally {
      client.close(force: true);
    }
    return switch ((status, reply)) {
      (200, final Map<String, Object?> reply) => reply,
      (429, _) => throw Unanswered('$host is busy. Wait a moment.'),
      (503, _) => throw Unanswered('$host cannot answer now.'),
      _ => throw Unanswered('$host gave an unexpected answer ($status).'),
    };
  }

  @override
  Iterable<String> folders(Account account) sync* {
    final start = startProfile(_env);
    yield start;
    // A start with a chosen folder never makes another one.
    if (chosenProfile(_env) != null) return;
    final there = {start, ...savedProfiles(_env)};
    yield* there.skip(1);
    final own = '${profiles(_env)}/${account.member.substring(0, 16)}';
    for (var n = 1; ; n++) {
      final folder = n == 1 ? own : '$own-$n';
      if (!there.contains(folder)) yield folder;
    }
  }

  @override
  Future<({bool fresh, Uint8List? request})> prepare(
    String folder,
    String name,
    Account account,
  ) async {
    final fresh = !hasKeys(folder);
    await ensureFrbInitialized();
    final request = await prepareSignIn(
      dataDir: folder,
      memberName: name,
      memberIdHex: account.member,
      networkIdHex: account.network,
      serviceSignerHex: account.signer,
    );
    return (fresh: fresh, request: request);
  }

  @override
  Future<Core> join(String folder, Account account, Uint8List roster) =>
      FrbCore.join(
        dataDir: folder,
        join: Join(
          networkIdHex: account.network,
          serviceSignerHex: account.signer,
          // Of this device's own: the first channel that it can read.
          defaultChatIdHex: '',
          rosterCbor: roster,
        ),
        localOnly: _env['LALIA_V2_LOCAL_ONLY'] == '1',
      );

  @override
  Future<void> choose(String folder) => chooseProfile(_env, folder);
}

/// Listens on this computer only, for the one answer with the right state.
class Loopback implements BrowserAnswer {
  Loopback(this._server, this._state) {
    _server.listen(_serve);
  }

  final HttpServer _server;
  final String _state;
  final _answer = Completer<Map<String, String>>();
  late final _host = '127.0.0.1:${_server.port}';

  static final _forms = {
    'code': RegExp(r'^[A-Za-z0-9_-]{43}$'),
    'error': RegExp(r'^[a-z_]{1,40}$'),
  };

  @override
  late final int port = _server.port;

  @override
  Future<Map<String, String>> get answer => _answer.future;

  @override
  Future<void> close() async {
    _finish(const {});
    await _server.close(force: true);
  }

  void _finish(Map<String, String> answer) {
    if (!_answer.isCompleted) _answer.complete(answer);
  }

  Future<void> _serve(HttpRequest request) async {
    final answer = _read(request);
    final text = answer == null
        ? 'This is not a sign-in that Lalia waits for.'
        : 'Go back to Lalia. You can close this page.';
    final response = request.response
      ..statusCode = answer == null ? HttpStatus.badRequest : HttpStatus.ok
      ..persistentConnection = false
      ..headers.contentType = ContentType.html
      ..headers.set('Cache-Control', 'no-store')
      ..headers.set('Referrer-Policy', 'no-referrer')
      ..write(
        '<!doctype html><meta charset="utf-8"><title>Lalia</title><p>$text</p>',
      );
    try {
      await response.close();
    } on Exception {
      // The browser has gone. What it brought still counts.
    }
    if (answer != null) _finish(answer);
  }

  Map<String, String>? _read(HttpRequest request) {
    final uri = request.uri;
    final fields = uri.queryParametersAll;
    if (request.method != 'GET' ||
        request.headers[HttpHeaders.hostHeader]?.singleOrNull != _host ||
        uri.path != '/lalia' ||
        fields.length != 2 ||
        fields['state']?.singleOrNull != _state) {
      return null;
    }
    for (final MapEntry(:key, value: form) in _forms.entries) {
      final value = fields[key]?.singleOrNull;
      if (value != null && form.hasMatch(value)) return {key: value};
    }
    return null;
  }
}
