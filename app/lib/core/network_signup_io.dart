import 'dart:convert';
import 'dart:io';

import 'core.dart';
import 'network_pairing.dart';
import 'network_pairing_io.dart';
import 'network_signup.dart';
import 'setup.dart';

/// Only the configured setup launcher may resume an unfinished enrollment.
Future<bool> checkEnrollment(
  String profile, {
  Map<String, String> environment = const {},
}) async {
  if (await FileSystemEntity.type(
        '$profile/network.enrollment',
        followLinks: false,
      ) ==
      FileSystemEntityType.notFound) {
    return false;
  }
  if (EnrollmentService.configured(environment) == null) {
    throw const EnrollmentConfigurationFailure();
  }
  return true;
}

class PeerSignup with LoopbackPicker implements NetworkSignup {
  PeerSignup(this._peer, this.profile, {Map<String, String>? environment})
    : _environment = environment ?? Platform.environment;
  final String _peer;
  final Map<String, String> _environment;
  @override
  final String profile;
  @override
  late final EnrollmentService? enrollment = EnrollmentService.configured(
    _environment,
  );

  EnrollmentService get _service =>
      enrollment ?? (throw const EnrollmentConfigurationFailure());

  @override
  Future<SignupProfile> status() async {
    if (await checkEnrollment(profile, environment: _environment)) {
      return SignupProfile.enrolling;
    }
    // join installs network.json but leaves the original request in place.
    if (await File('$profile/network.json').exists()) {
      return SignupProfile.installed;
    }
    if (await File('$profile/network.request').exists()) {
      return SignupProfile.requested;
    }
    final dir = Directory(profile);
    if (await dir.exists() && !await dir.list().isEmpty) {
      throw const CoreFailure('Choose an empty network profile.');
    }
    return SignupProfile.empty;
  }

  @override
  Future<SignupPin> pin() async {
    await checkEnrollment(profile);
    // Existing members can re-send the original pin. Never pass the profile
    // itself (routes, directory, local bind address) to the clipboard.
    try {
      final text = await File('$profile/network.json').readAsString();
      if (jsonDecode(text) case {'pin': final pin}) {
        return SignupPin(jsonEncode(pin));
      }
    } on FormatException {
      // Discard the decoder's source snippet.
    }
    throw const CoreFailure('Could not read the network pin.');
  }

  @override
  Future<String?> accountFingerprint() async {
    await checkEnrollment(profile);
    return DeviceReview.fromJson(jsonDecode(await _run('devices'))).fingerprint;
  }

  @override
  Future<SignupContact> pending() async {
    if (await status() != SignupProfile.requested) {
      throw const CoreFailure('No pending request.');
    }
    return SignupContact.request(
      await File('$profile/network.request').readAsString(),
    );
  }

  @override
  Future<RecoveryCode> recoveryCode() =>
      NetworkCommands(_peer, profile).recoveryCode();

  @override
  Future<String> prepareEnrollment(
    String address,
    String challenge, {
    SignupPin? pin,
    String? name,
  }) async => _service.request(
    await _run(
      'prepare-enrollment',
      enrollment: (service: _service.key, json: _service.challenge(challenge)),
      address: address,
      input: pin?.json,
      name: name,
    ),
  );

  @override
  Future<String?> pendingEnrollment() async {
    final service = _service;
    final output = await _run('enrollment-state');
    if (output == 'null\n' || output == 'null') return null;
    return service.request(output);
  }

  @override
  Future<String> renewEnrollment(String challenge) async => _service.request(
    await _run(
      'renew-enrollment',
      enrollment: (service: _service.key, json: _service.challenge(challenge)),
    ),
  );

  @override
  Future<SignupResult> finishEnrollment(
    String receipt,
    RecoveryCode code,
  ) async {
    final output = await _run(
      'finish-enrollment',
      enrollment: (service: _service.key, json: _service.receipt(receipt)),
      code: code,
    );
    return switch (await status()) {
      SignupProfile.installed => SignupPin(output),
      SignupProfile.requested => SignupContact.request(output),
      _ => throw const CoreFailure('Enrollment incomplete.'),
    };
  }

  @override
  Future<SignupPin> create(
    String address,
    RecoveryCode code, {
    String? name,
  }) async =>
      SignupPin(await _run('create', address: address, name: name, code: code));

  @override
  Future<SignupContact> request(
    String address,
    SignupPin pin,
    RecoveryCode code, {
    String? name,
  }) async => SignupContact.request(
    await _run(
      'request',
      address: address,
      input: pin.json,
      name: name,
      code: code,
    ),
  );

  @override
  Future<SignupContact> invite(SignupContact request) async =>
      SignupContact.invitation(await _run('invite', input: request.json));

  @override
  Future<void> join(SignupContact invitation) async {
    if ((await _run('join', input: invitation.json)).isNotEmpty) {
      throw const FormatException();
    }
  }

  Future<String> _run(
    String command, {
    ({String service, String json})? enrollment,
    String? address,
    String? input,
    String? name,
    RecoveryCode? code,
  }) async {
    if (command == 'create' || command == 'request') {
      if (this.enrollment != null) {
        throw const CoreFailure('Recovery enrollment required.');
      }
      await checkEnrollment(profile);
    }
    if (address != null && routeScope(address) == null ||
        name != null && !validAccountName(name)) {
      throw const FormatException();
    }
    try {
      return await NetworkCommands(_peer, profile).run(
        command,
        enrollment: enrollment,
        beforeInput: [
          if (command == 'prepare-enrollment')
            input == null ? 'create' : 'request',
          ?address,
        ],
        input: input,
        arguments: [
          if (name != null) ...['--name', name],
        ],
        code: code?.printed,
      );
    } on Exception {
      throw const CoreFailure('Network command failed.');
    }
  }
}
