import 'dart:convert';

import 'package:crypto/crypto.dart';

import 'core.dart';
import 'network_pairing.dart';
import 'setup.dart';

/// Only the public exchange goes on the clipboard. Keep the original signed
/// evidence intact for the peer to verify, and never quote it in an error.
Fields _object(String json) {
  try {
    if (jsonDecode(json) case final Fields fields) return fields;
  } on FormatException {
    // A decoder exception can include the source text.
  }
  throw const FormatException();
}

String _comparison(String kind, List<String> fields) {
  final input = jsonEncode(['lalia/signup', kind, ...fields]);
  final digest = sha256.convert(utf8.encode(input)).toString();
  return [for (var i = 0; i < 24; i += 4) digest.substring(i, i + 4)].join(' ');
}

class EnrollmentConfigurationFailure extends CoreFailure {
  const EnrollmentConfigurationFailure()
    : super(
        'For recovery enrollment, reopen with LALIA_PAIR_PROFILE and set '
        'LALIA_RECOVERY_ORIGIN to the trusted HTTPS origin (no trailing slash) '
        'and LALIA_RECOVERY_SERVICE to its public key (64 lowercase hex digits).',
      );
}

/// Never take the browser destination or trust pin from an exchange message.
class EnrollmentService {
  EnrollmentService._(this.page, this.key);
  final Uri page;
  final String key;

  static EnrollmentService? configured(Map<String, String> environment) {
    final origin = environment['LALIA_RECOVERY_ORIGIN'];
    final key = environment['LALIA_RECOVERY_SERVICE'];
    if (origin == null && key == null) return null;
    if (origin == null ||
        !isHttpsOrigin(origin) ||
        key == null ||
        !isEndpoint(key)) {
      throw const EnrollmentConfigurationFailure();
    }
    return EnrollmentService._(Uri.parse('$origin/account#recovery'), key);
  }

  // Only these fixed-size public fields may cross the clipboard/file boundary.
  // The peer verifies the signatures and exact binding to the local draft.
  static const _account = ['network', 'root', 'revision', 'link'];

  Fields _message(String json, List<String> ids) {
    final fields = _object(json);
    final signature = fields['signature'];
    if (fields.length != ids.length + 2 ||
        fields['service'] != key ||
        signature is! String ||
        !RegExp(r'^[0-9a-f]{128}$').hasMatch(signature)) {
      throw const FormatException();
    }
    for (final id in ids) {
      final value = fields[id];
      if (value is! String || !isEndpoint(value)) throw const FormatException();
    }
    return fields;
  }

  String challenge(String json, {String? previousRequest}) {
    final challenge = _message(json, const ['nonce']);
    if (previousRequest != null &&
        challenge['nonce'] == _object(previousRequest)['nonce']) {
      throw const FormatException();
    }
    return jsonEncode(challenge);
  }

  String request(String json) =>
      jsonEncode(_message(json, const [..._account, 'nonce']));

  String receipt(String json, {String? request}) {
    final receipt = _message(json, _account);
    if (request != null) {
      final draft = _object(request);
      if (_account.any((id) => draft[id] != receipt[id])) {
        throw const FormatException();
      }
    }
    return jsonEncode(receipt);
  }
}

sealed class SignupResult {}

class SignupPin extends SignupResult {
  SignupPin._(this.json, this.genesis, this.comparison);
  final String json, genesis, comparison;

  factory SignupPin(String json) {
    final fields = _object(json);
    if (fields.length != 4) throw const FormatException();
    final genesis = _id(fields['genesis']);
    return SignupPin._(
      json.trim(),
      genesis,
      _comparison('pin', [
        _id(fields['network']),
        genesis,
        _id(fields['safe_conversation']),
        _id(fields['initial_key']),
      ]),
    );
  }

  static String _id(Object? bytes) {
    if (bytes is! List<Object?> || bytes.length != 32) {
      throw const FormatException();
    }
    return bytes.map((b) {
      if (b is! int || b < 0 || b > 255) throw const FormatException();
      return b.toRadixString(16).padLeft(2, '0');
    }).join();
  }
}

/// The endpoint and address are unverified until the peer accepts the message.
class SignupContact extends SignupResult {
  SignupContact._(this.json, this.endpoint, this.address);
  final String json, endpoint, address;
  String get comparison => _comparison('contact', [endpoint, address]);

  factory SignupContact.request(String json) {
    final fields = _object(json);
    if (fields.length != 3 || fields['account'] is! Fields) {
      throw const FormatException();
    }
    SignupPin(jsonEncode(fields['pin']));
    return SignupContact._parse(json, fields['contact']);
  }

  factory SignupContact.invitation(String json) {
    final fields = _object(json);
    if (fields.length != 2 || fields['directory'] is! Fields) {
      throw const FormatException();
    }
    return SignupContact._parse(json, fields['contact']);
  }

  factory SignupContact._parse(String json, Object? contact) {
    if (contact case {
      'endpoint': String endpoint,
      'address': String address,
      'signature': String _,
    } when isEndpoint(endpoint) && routeScope(address) != null) {
      return SignupContact._(json.trim(), endpoint, address);
    }
    throw const FormatException();
  }
}

enum SignupProfile { empty, enrolling, requested, installed }

abstract interface class SignupCapable {
  NetworkSignup get signup;
}

/// Offline commands for a stopped profile. No chat or setup stream is open.
abstract interface class NetworkSignup {
  String get profile;
  EnrollmentService? get enrollment;
  Future<SignupProfile> status();
  Future<String> prepareEnrollment(
    String address,
    String challenge, {
    SignupPin? pin,
    String? name,
  });

  /// Only a confirmed signed signup returns null. A failed read must throw.
  Future<String?> pendingEnrollment();
  Future<String> renewEnrollment(String challenge);
  Future<SignupResult> finishEnrollment(String receipt, RecoveryCode code);
  Future<SignupPin> pin();
  Future<String?> accountFingerprint();
  Future<SignupContact> pending();
  Future<RecoveryCode> recoveryCode();
  Future<SignupPin> create(String address, RecoveryCode code, {String? name});
  Future<SignupContact> request(
    String address,
    SignupPin pin,
    RecoveryCode code, {
    String? name,
  });
  Future<SignupContact> invite(SignupContact request);
  Future<void> join(SignupContact invitation);
}
