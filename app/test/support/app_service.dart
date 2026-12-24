import 'dart:async';
import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/service.dart';
import 'package:lalia/core/service_io.dart';
import 'package:lalia/core/sign_in.dart';
import 'package:lalia/core/sign_in_io.dart';

import 'sign_in_service.dart';

enum ServiceFault {
  /// The service was not reached.
  before,

  /// It has happened, and the answer is lost.
  after,

  /// No answer comes at all.
  silent,

  /// The answer comes when the person has already stopped it.
  late,

  /// This computer cannot save the newest roster.
  disk,
}

/// The service as one app reaches it, with a fault now and then.
class FaultyService extends ServiceIo {
  FaultyService(this.online);

  final SignInService online;
  ServiceFault? fault;

  /// How often it was asked.
  int posts = 0;

  /// The last refusal. An old roster is none: the app asks again.
  String? refused;

  /// The roster of an answer, until it is saved.
  Object? brought;

  /// Completes when the app waits for something that may never come.
  Completer<void> waits = Completer();
  Completer<Never>? _silent;
  Completer<void>? _late;

  bool get waiting =>
      _silent?.isCompleted == false || _late?.isCompleted == false;

  /// The service has done what was asked.
  void accepted() {}

  @override
  Future<Map<String, Object?>> post(
    String what,
    Map<String, String> body,
  ) async {
    posts++;
    final fault = this.fault;
    if (fault != ServiceFault.disk) this.fault = null;
    if (fault == ServiceFault.before) {
      throw const Unreached('synthetic: offline.');
    }
    if (fault == ServiceFault.silent) {
      waits.complete();
      return (_silent = Completer()).future;
    }
    final reply = online.post(what, body);
    if (reply['refused'] == null) accepted();
    if (fault == ServiceFault.after) {
      throw const Unanswered('synthetic: lost.');
    }
    if (fault == ServiceFault.late) {
      waits.complete();
      await (_late = Completer()).future;
      return reply;
    }
    final word = reply['refused'] as String?;
    refused = word == 'stale' ? null : word;
    brought = reply['roster'];
    return reply;
  }

  @override
  void abort() {
    if (_late case final late? when !late.isCompleted) late.complete();
    if (_silent case final silent? when !silent.isCompleted) {
      silent.completeError(const Unanswered('synthetic: stopped.'));
    }
  }
}

/// A new device of [person], with its profile in [folder].
Future<FrbCore> joinAs(SignInService online, int person, String folder) async {
  final secret = 'secret'.padRight(43, 'x');
  final code = online.login(person, SignInService.challenge(secret));
  final login = {'code': code['code']!, 'secret': secret};
  final account = Account.of(online.post('ask', login));
  final io = SignInIo(environment: const {'LALIA_V2_LOCAL_ONLY': '1'});
  final prepared = await io.prepare(folder, 'Åsa', account, (_) {});
  final reply = online.post('join', {
    ...login,
    'request': base64Encode(prepared.request!),
  });
  expect(reply['refused'], isNull);
  final roster = base64Decode(reply['roster']! as String);
  return await io.join(folder, account, roster, (_) {}) as FrbCore;
}
