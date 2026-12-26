import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/foundation.dart';

import 'service.dart';
import 'trust_roots_io.dart';

/// The time in the `Date` lines of an answer, if there is exactly one and it
/// has the one form that a server may write today.
@visibleForTesting
DateTime? timeOf(List<String>? lines) {
  if (lines case [final line]) {
    try {
      final time = HttpDate.parse(line);
      if (HttpDate.format(time) == line && time.millisecondsSinceEpoch > 0) {
        return time;
      }
    } on Exception {
      // As if there were none.
    }
  }
  return null;
}

/// Asks the service over HTTPS.
class ServiceIo implements ServicePort {
  ServiceIo({this.service = signInService});

  /// The address of the service.
  final String service;
  Completer<void>? _stop;

  /// Larger than any roster in base64.
  static const _largest = 1 << 20;

  /// The next [abort], which stops only what waits for this.
  @protected
  Future<void> stopped() => (_stop = Completer<void>()).future;

  @override
  void abort() {
    if (_stop case final stop? when !stop.isCompleted) stop.complete();
  }

  @override
  Future<Map<String, Object?>> post(
    String what,
    Map<String, String> body,
  ) async => (await timedPost(what, body)).reply;

  /// The same with what the clock of the service said in this answer. Null if
  /// it said nothing that can be read, never what this computer thinks.
  Future<TimedReply> timedPost(String what, Map<String, String> body) async {
    final address = Uri.parse('$service/network/$what');
    final host = address.host;
    final stop = stopped();
    final client =
        windowsHttpClient() ?? HttpClient(context: await linuxTrustRoots());
    unawaited(stop.then((_) => client.close(force: true)));
    final int status;
    final Object? reply;
    final DateTime? time;
    var connected = false;
    try {
      final request = await client.postUrl(address);
      connected = true;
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
      time = timeOf(response.headers['date']);
      reply = jsonDecode(utf8.decode(bytes.takeBytes()));
    } on FormatException {
      throw Unanswered('$host gave an unexpected answer.');
    } on IOException {
      final reason = 'Cannot reach $host. Check your connection.';
      throw connected ? Unanswered(reason) : Unreached(reason);
    } finally {
      client.close(force: true);
    }
    return switch ((status, reply)) {
      (200, final Map<String, Object?> reply) => (reply: reply, time: time),
      (429, _) => throw Unanswered('$host is busy. Wait a moment.'),
      (503, _) => throw Unanswered('$host cannot answer now.'),
      _ => throw Unanswered('$host gave an unexpected answer ($status).'),
    };
  }
}
