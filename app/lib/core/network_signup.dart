import 'dart:convert';

import 'package:crypto/crypto.dart';

import 'core.dart';
import 'network_pairing.dart';
import 'setup.dart';

/// Keep signed evidence intact for the peer. Never quote it in an error.
Fields _object(String json) {
  try {
    if (jsonDecode(json) case final Fields fields) return fields;
  } on FormatException {
    // A decoder exception can include the source text.
  }
  throw const FormatException();
}

class EnrollmentConfigurationFailure extends CoreFailure {
  const EnrollmentConfigurationFailure()
    : super(
        'For recovery enrollment, set LALIA_RECOVERY_ORIGIN to https://auth.wilk.dev '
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

  // Only these fixed-size public fields may cross the service boundary.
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

  String challenge(String json) => jsonEncode(_message(json, const ['nonce']));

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

class SignupPin {
  SignupPin._(this.json);
  final String json;

  factory SignupPin(String json) {
    final fields = _object(json);
    if (fields.length != 4) throw const FormatException();
    for (final key in [
      'network',
      'genesis',
      'safe_conversation',
      'initial_key',
    ]) {
      final bytes = fields[key];
      if (bytes is! List ||
          bytes.length != 32 ||
          bytes.any((b) => b is! int || b < 0 || b > 255)) {
        throw const FormatException();
      }
    }
    return SignupPin._(json);
  }
}

enum SignupProfile { empty, enrolling, requested, installed }

/// Never use an incoming URL as a browser or HTTP destination.
class InvitationLink {
  InvitationLink._(this.token);
  static const page = 'https://auth.wilk.dev/invite';
  static const prefix = '$page#';
  final String token;
  String get address => '$prefix$token';
  String get digest => sha256.convert(ascii.encode(token)).toString();

  factory InvitationLink(String address) {
    final text = address.trim();
    if (!text.startsWith(prefix)) throw const FormatException();
    final token = text.substring(prefix.length);
    if (!RegExp(r'^[A-Za-z0-9_-]{42}[AEIMQUYcgkosw048]$').hasMatch(token)) {
      throw const FormatException();
    }
    return InvitationLink._(token);
  }
}

typedef InviteReview = ({String tip, Map<String, String?> removed});
typedef Readmission = ({String predecessor, String guest});

abstract interface class SignupCapable {
  NetworkSignup get signup;
}

/// The two logins authorize separate operations. The recovery code is
/// consumed locally and never passed to the browser exchange.
abstract interface class NetworkSignup {
  String get profile;
  Future<SignupProfile> status();
  Future<String?> accountFingerprint();
  Future<RecoveryCode> recoveryCode();
  bool get canRegister;
  void cancelRegistration();
  Future<InviteReview> reviewInvitations();
  Future<InvitationLink> createInvitation(
    Future<bool> Function(Uri) launch,
    String tip, {
    Readmission? readmit,
  });
  Future<String> signupRevision();
  Future<void> register(
    Future<bool> Function(Uri) launch,
    RecoveryCode code, {
    String? name,
    InvitationLink? invitation,
  });
  Future<void> joinWithDiscord(
    Future<bool> Function(Uri) launch, {
    bool refresh = false,
    InvitationLink? invitation,
  });
}
