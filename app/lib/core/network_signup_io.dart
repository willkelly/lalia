import 'dart:convert';
import 'dart:io';

import 'package:http/http.dart' as http;

import 'core.dart';
import 'network_pairing.dart';
import 'network_pairing_io.dart';
import 'network_sign_in_io.dart';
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
  if (environment['LALIA_RECOVERY_ORIGIN'] != signInIssuer ||
      EnrollmentService.configured(environment) == null) {
    throw const EnrollmentConfigurationFailure();
  }
  return true;
}

class PeerSignup with LoopbackPicker implements NetworkSignup {
  PeerSignup(this._peer, this.profile, {Map<String, String>? environment})
    : _environment = environment ?? Platform.environment,
      _capabilities = null;
  PeerSignup.service(this._peer, this.profile, String capabilities)
    : _environment = Platform.environment,
      _capabilities = capabilities;
  final String? _capabilities;
  List<String> get _role => [
    if (_capabilities != null) ...['--service-account', _capabilities],
  ];
  final String _peer;
  final Map<String, String> _environment;
  @override
  final String profile;
  EnrollmentService get _service {
    if (!canRegister) throw const EnrollmentConfigurationFailure();
    return EnrollmentService.configured(_environment)!;
  }

  NetworkSignIn? _flow;

  @override
  bool get canRegister =>
      _environment['LALIA_RECOVERY_ORIGIN'] == signInIssuer &&
      isEndpoint(_environment['LALIA_RECOVERY_SERVICE'] ?? '');

  @override
  void cancelRegistration() => _flow?.cancel();

  Future<T> _native<T>(Future<T> Function(NetworkSignIn) operation) async {
    if (!canRegister || _flow != null) {
      throw const EnrollmentConfigurationFailure();
    }
    final flow = _flow = NetworkSignIn();
    try {
      return await operation(flow);
    } finally {
      _flow = null;
    }
  }

  @override
  Future<InviteReview> reviewInvitations() async {
    final result = await NetworkCommands(
      _peer,
      profile,
    ).run('invite-link', arguments: [_service.key]);
    if (jsonDecode(result) case {
      'tip': String tip,
      'removed': List rows,
    } when isEndpoint(tip)) {
      final removed = <String, String?>{};
      for (final row in rows) {
        if (row case {
          'revision': String id,
          'name': String? name,
        } when isEndpoint(id) && !removed.containsKey(id)) {
          removed[id] = name;
        } else {
          throw const FormatException();
        }
      }
      return (tip: tip, removed: removed);
    }
    throw const FormatException();
  }

  @override
  Future<String> signupRevision() async {
    final result = await NetworkCommands(
      _peer,
      profile,
    ).run('admission-revision', arguments: [_service.key]);
    final id = result.trimRight();
    if (!isEndpoint(id)) throw const FormatException();
    return id;
  }

  Future<({String revision, String proof})> serviceProof() async {
    if (_capabilities == null) throw const FormatException();
    final result = await NetworkCommands(
      _peer,
      profile,
    ).run('service-proof', arguments: [_service.key, ..._role]);
    if (jsonDecode(result) case {
      'revision': String revision,
      'proof': Fields proof,
    } when isEndpoint(revision)) {
      return (revision: revision, proof: jsonEncode(proof));
    }
    throw const FormatException();
  }

  @override
  Future<InvitationLink> createInvitation(
    Future<bool> Function(Uri) launch,
    String tip, {
    Readmission? readmit,
    http.Client? client,
    ({String revision, String capabilities, String proof})? serviceGuest,
  }) => _native(
    (flow) => flow.invite(
      (digest) async {
        if (!isEndpoint(tip) ||
            serviceGuest != null &&
                (readmit != null || !isEndpoint(serviceGuest.revision)) ||
            readmit != null &&
                (!isEndpoint(readmit.predecessor) ||
                    !isEndpoint(readmit.guest))) {
          throw const FormatException();
        }
        final result = await NetworkCommands(_peer, profile).run(
          'invite-link',
          beforeInput: [
            _service.key,
            tip,
            digest,
            if (readmit != null) ...[readmit.predecessor, readmit.guest],
            if (serviceGuest != null) ...[
              'service',
              serviceGuest.revision,
              serviceGuest.capabilities,
            ],
          ],
          input: serviceGuest?.proof,
        );
        if (jsonDecode(result) case final Fields packet) return packet;
        throw const FormatException();
      },
      launch,
      client: client,
      serviceGuest: serviceGuest?.revision,
    ),
  );

  @override
  Future<void> register(
    Future<bool> Function(Uri) launch,
    RecoveryCode code, {
    String? name,
    InvitationLink? invitation,
    http.Client? client,
  }) => _native((flow) async {
    final state = await status();
    if (state != SignupProfile.empty && state != SignupProfile.enrolling) {
      throw const CoreFailure('This profile already has an account.');
    }
    if (name != null &&
        (!validAccountName(name) || name.contains(InvitationLink.page))) {
      throw const FormatException();
    }
    final pending = state == SignupProfile.enrolling
        ? await _run('enrollment-state')
        : null;
    if (pending?.trim() == 'null') {
      // Already signed. Retry only the local publication with its saved
      // receipt, without spending another login or changing the keys.
      await _run(
        'finish-enrollment',
        enrollment: (service: _service.key, json: 'null'),
        code: code,
      );
    } else {
      if (pending != null) _service.request(pending);
      final receipt = await flow.enroll(
        _service,
        (pin, challenge) async {
          if (state == SignupProfile.empty) {
            return _run(
              'prepare-enrollment',
              enrollment: (service: _service.key, json: challenge),
              address: await localAddress(),
              input: pin.json,
              name: name,
            );
          }
          return _run(
            'renew-enrollment',
            enrollment: (service: _service.key, json: challenge),
            input: pin.json,
          );
        },
        launch,
        client: client,
        invitation: invitation,
        serviceSignup: _capabilities != null,
      );
      await _run(
        'finish-enrollment',
        enrollment: (service: _service.key, json: receipt),
        code: code,
      );
    }
    if (await status() != SignupProfile.requested) {
      throw const CoreFailure('Registration did not finish.');
    }
  });

  @override
  Future<void> joinWithDiscord(
    Future<bool> Function(Uri) launch, {
    bool refresh = false,
    InvitationLink? invitation,
    http.Client? client,
  }) => _native((flow) async {
    if (_capabilities != null && invitation == null) {
      throw const FormatException();
    }
    final commands = NetworkCommands(_peer, profile);
    final saved = jsonDecode(
      await commands.run(
        'pending-admission',
        arguments: [_service.key, ..._role],
      ),
    );
    if (saved != null && saved is! Fields) throw const FormatException();
    final location = await flow.admit(
      saved is Fields ? saved : null,
      (offer) async {
        final response = await _run(
          'prepare-admission',
          enrollment: (service: _service.key, json: offer),
        );
        if (jsonDecode(response) case final Fields packet) return packet;
        throw const FormatException();
      },
      launch,
      client: client,
      refresh: refresh,
      invitation: invitation,
    );
    final output = await _run(
      'finish-admission',
      enrollment: (service: _service.key, json: location),
    );
    if (output.isNotEmpty || await status() != SignupProfile.installed) {
      throw const CoreFailure('Membership did not finish.');
    }
  });

  @override
  Future<SignupProfile> status() async {
    if (await checkEnrollment(profile, environment: _environment)) {
      return SignupProfile.enrolling;
    }
    // Installation publishes network.json last and keeps the signed request.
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
  Future<String?> accountFingerprint() async {
    await checkEnrollment(profile);
    return DeviceReview.fromJson(jsonDecode(await _run('devices'))).fingerprint;
  }

  @override
  Future<RecoveryCode> recoveryCode() =>
      NetworkCommands(_peer, profile).recoveryCode();

  Future<String> _run(
    String command, {
    ({String service, String json})? enrollment,
    String? address,
    String? input,
    String? name,
    RecoveryCode? code,
  }) async {
    try {
      return await NetworkCommands(_peer, profile).run(
        command,
        enrollment: enrollment,
        beforeInput: [
          if (address != null) ...['request', address],
        ],
        input: input,
        arguments: [
          if (name != null) ...['--name', name],
          ..._role,
        ],
        code: code?.printed,
      );
    } on CoreFailure {
      rethrow;
    } on Exception {
      throw const CoreFailure('Network command failed.');
    }
  }
}
