import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/services.dart' show MethodChannel;

import '../ui/launch.dart';
import 'core.dart';
import 'devices.dart';
import 'frb/api.dart';
import 'frb_core.dart';
import 'open_io.dart';
import 'service.dart';
import 'service_io.dart';
import 'sign_in.dart';

SignInPort signInPort() => SignInIo();

/// Null for a core without devices of its own, as after a failed start.
DevicesPort? devicesPort(Core core) =>
    core is FrbCore ? DevicesIo(core.opened.sessionId, SignInIo()) : null;

/// The session signs, the service answers.
class DevicesIo implements DevicesPort {
  DevicesIo(this._session, this._service);

  final BigInt _session;
  final ServicePort _service;

  @override
  Future<Asked> ask(NetworkAsk ask) async {
    final asked = await askNetwork(
      sessionId: _session,
      ask: switch (ask.act) {
        null => NetworkAskDto.read,
        DeviceAct.yes => NetworkAskDto.approveDevice,
        DeviceAct.notMine ||
        DeviceAct.remove ||
        DeviceAct.leave => NetworkAskDto.removeDevice,
        DeviceAct.removePerson => NetworkAskDto.removeMember,
        DeviceAct.letIn => NetworkAskDto.letIn,
        DeviceAct.makeAdmin => NetworkAskDto.makeAdmin,
        DeviceAct.removeAdmin => NetworkAskDto.removeAdmin,
      },
      targetHex: ask.target ?? '',
      seen: ask.seen,
    );
    return (request: asked.request, refused: asked.refused);
  }

  @override
  Future<void> take(Uint8List roster) =>
      takeRoster(sessionId: _session, rosterCbor: roster);

  @override
  Future<Map<String, Object?>> post(String what, Map<String, String> body) =>
      _service.post(what, body);

  @override
  void abort() => _service.abort();
}

class SignInIo extends ServiceIo implements SignInPort {
  SignInIo({Map<String, String>? environment, super.service})
    : _env = environment ?? Platform.environment;

  final Map<String, String> _env;
  @override
  Future<BrowserAnswer> listen(String state) async =>
      Loopback(await HttpServer.bind(InternetAddress.loopbackIPv4, 0), state);

  @override
  Future<bool> launch(Uri page) => launchExternal(page);

  @override
  Future<void> bringToFront() async {
    if (!Platform.isWindows && !Platform.isMacOS && !Platform.isLinux) return;
    const window = MethodChannel('lalia/window');
    await window.invokeMethod<void>('raise');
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
    void Function(bool other) waiting,
  ) async {
    await ensureFrbInitialized();
    return _whenFree(folder, waiting, () async {
      final fresh = !hasKeys(folder);
      final request = await prepareSignIn(
        dataDir: folder,
        memberName: name,
        memberIdHex: account.member,
        networkIdHex: account.network,
        serviceSignerHex: account.signer,
      );
      return (fresh: fresh, request: request);
    });
  }

  Future<T> _whenFree<T>(
    String folder,
    void Function(bool other) waiting,
    Future<T> Function() work,
  ) => whenFree(folder, work, waiting: waiting, stop: stopped());

  @override
  Future<Core> join(
    String folder,
    Account account,
    Uint8List roster,
    DateTime? time,
    void Function(bool other) waiting,
  ) => _whenFree(
    folder,
    waiting,
    () => FrbCore.join(
      dataDir: folder,
      join: Join(
        networkIdHex: account.network,
        serviceSignerHex: account.signer,
        // Of this device's own: the first channel that it can read.
        defaultChatIdHex: '',
        rosterCbor: roster,
      ),
      serviceTime: time,
      localOnly: _env['LALIA_V2_LOCAL_ONLY'] == '1',
    ),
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
        : 'You can go back to Lalia now.';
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
