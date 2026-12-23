import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';
import 'package:http/http.dart' as http;

import 'core.dart';
import 'network_connection.dart';
import 'network_pairing.dart';
import 'network_sign_in_io.dart';
import 'network_signup.dart';
import 'network_signup_io.dart';
import 'process_core.dart';
import 'protocol.dart' show ReplacementAlert, ReplacementPhase, Snapshot;
import 'setup.dart';

Future<PairProfile> pairProfile(
  String path, {
  Map<String, String> environment = const {},
}) async {
  // The signed result may already exist while finish-enrollment still
  // owns the profile. Never launch chat or expose that partial signup.
  if (await checkEnrollment(path, environment: environment)) {
    return PairProfile.enrolling;
  }
  if (await FileSystemEntity.type(
        '$path/network.sign-in',
        followLinks: false,
      ) !=
      FileSystemEntityType.notFound) {
    return PairProfile.signingIn;
  }
  if (await File('$path/network.json').exists()) return PairProfile.installed;
  if (await FileSystemEntity.type(
        '$path/network.pair-request',
        followLinks: false,
      ) !=
      FileSystemEntityType.notFound) {
    return PairProfile.pending;
  }
  if (await File('$path/network.request').exists()) {
    return PairProfile.requested;
  }
  return PairProfile.empty;
}

mixin LoopbackPicker implements LocalAddressPicker {
  @override
  Future<String> localAddress() async {
    final socket = await RawDatagramSocket.bind(
      InternetAddress.loopbackIPv4,
      0,
      reuseAddress: false,
    );
    try {
      return '${socket.address.address}:${socket.port}';
    } finally {
      // The peer, not setup, owns the socket while chat is running.
      socket.close();
    }
  }
}

class PeerPairing
    with LoopbackPicker
    implements
        NetworkPairing,
        FriendProfiles,
        SignInCapable,
        SignupCapable,
        NetworkDevices,
        NetworkConnections {
  PeerPairing(
    this._peer,
    this.profile,
    this.initial, {
    this.voice,
    this.recoverySource,
    Map<String, String>? environment,
  }) : _recoveryService = {
         for (final name in _serviceSettings)
           name: ?(environment ?? Platform.environment)[name],
       };
  final String _peer;
  final String? recoverySource;
  final VoiceRunner? voice;
  static const _serviceSettings = [
    'LALIA_RECOVERY_ORIGIN',
    'LALIA_RECOVERY_SERVICE',
  ];
  final Map<String, String> _recoveryService;
  NetworkSignIn? _flow;

  @override
  bool get canSignIn =>
      _recoveryService['LALIA_RECOVERY_ORIGIN'] == signInIssuer &&
      isEndpoint(_recoveryService['LALIA_RECOVERY_SERVICE'] ?? '');

  @override
  void cancelSignIn() => _flow?.cancel();

  @override
  Future<void> signIn(
    Future<bool> Function(Uri) launch,
    void Function() installing, {
    http.Client? client,
    String? serviceAccount,
  }) async {
    if (!canSignIn || _flow != null) {
      throw const EnrollmentConfigurationFailure();
    }
    final service = _recoveryService['LALIA_RECOVERY_SERVICE']!;
    final flow = _flow = NetworkSignIn();
    late String location;
    late String attempt;
    Future<String> step(Fields command) => NetworkCommands(_peer, profile).run(
      'sign-in',
      enrollment: (service: service, json: jsonEncode(command)),
      input: location,
      arguments: [?serviceAccount],
    );
    try {
      final receipt = await flow.receipt(
        (directory) async {
          installing();
          location = directory;
          final bind = await localAddress();
          final output = await step({
            if (recoverySource case final source?)
              'recover': {'bind': bind, 'source': source}
            else
              'prepare': bind,
          });
          if (output.isEmpty) return null;
          final packet = jsonDecode(output);
          if (packet case {'attempt': String id} when packet is Fields) {
            attempt = id;
            return packet;
          }
          throw const FormatException();
        },
        launch,
        client: client,
        serviceAccount: serviceAccount,
      );
      if (receipt != null) {
        final output = await step({
          'finish': {'attempt': attempt, 'receipt': receipt},
        });
        if (output.isNotEmpty) throw const FormatException();
      }
      if (await pairProfile(profile) != PairProfile.installed) {
        throw const CoreFailure('Sign-in did not finish.');
      }
    } finally {
      _flow = null;
    }
  }

  @override
  bool get canSendStop => _serviceSettings.every(
    (name) => _recoveryService[name]?.trim().isNotEmpty == true,
  );
  @override
  final String profile;
  @override
  final PairProfile initial;
  @override
  NetworkSignup get signup =>
      PeerSignup(_peer, profile, environment: _recoveryService);

  @override
  Future<ConnectionSettings> connection() async =>
      ConnectionSettings.fromJson(jsonDecode(await _run('connection')));

  @override
  Future<ConnectionSettings> setConnection(
    ConnectionSettings current,
    ConnectionMode mode,
    String? url, {
    required bool members,
  }) async {
    if (current.managed ||
        members && mode == ConnectionMode.direct ||
        members && current.memberLinksFull && !current.members ||
        (mode.needsUrl
            ? url == null || !isRelayUrl(url)
            : url != null || current.customCa)) {
      throw const FormatException();
    }
    final saved = ConnectionSettings.fromJson(
      jsonDecode(
        await _run(
          'set-connection',
          arguments: [
            current.revision,
            mode.wire,
            ?url,
            if (mode != ConnectionMode.direct)
              members ? '--members' : '--no-members',
          ],
        ),
      ),
    );
    if (saved.mode != mode ||
        saved.members != members ||
        saved.managed ||
        current.bind != saved.bind ||
        saved.url != url && (url == null || saved.url != '$url/')) {
      throw const FormatException();
    }
    return saved;
  }

  @override
  Future<DeviceReview> devices() async =>
      DeviceReview.fromJson(jsonDecode(await _run('devices')));

  @override
  Future<void> replaceAccountKey(
    DeviceReview review,
    RecoveryCode previous,
    RecoveryCode fresh,
  ) async {
    if (!review.replaceKey ||
        review.finishKey ||
        previous.printed == fresh.printed) {
      throw const FormatException();
    }
    await NetworkCommands(_peer, profile).run(
      'replace-account-key',
      environment: _recoveryService,
      arguments: [review.tip],
      code: '${previous.printed}\n${fresh.printed}',
    );
  }

  @override
  Future<void> finishAccountKey(DeviceReview review) async {
    if (!review.finishKey) throw const FormatException();
    await NetworkCommands(_peer, profile).run(
      'finish-account-key',
      environment: _recoveryService,
      arguments: [review.tip],
    );
  }

  @override
  Future<RecoveryCode> recoveryCode() =>
      NetworkCommands(_peer, profile).recoveryCode();

  @override
  Future<void> checkRecovery(RecoveryCode code) async {
    await _run('check-recovery', code: code.printed);
  }

  @override
  Future<void> unlockHistory(RecoveryCode code) async {
    await _run('unlock-history', code: code.printed);
  }

  @override
  Future<ReplacementAlert?> replacementAlert() async {
    final row = jsonDecode(await _run('replacement-alert'));
    return row == null ? null : ReplacementAlert.fromJson(row);
  }

  @override
  Future<PairMessage> savedReplacementStatus(ReplacementAlert alert) async =>
      PairMessage(
        await _run('saved-replacement-status', arguments: [alert.binding]),
      );

  @override
  Future<ReplacementAlert> recordReplacementNotice(PairMessage status) async =>
      ReplacementAlert.fromJson(
        jsonDecode(await _run('record-replacement-notice', input: status)),
      );

  @override
  Uri? get recoveryPage {
    try {
      return EnrollmentService.configured(_recoveryService)?.page;
    } on EnrollmentConfigurationFailure {
      // Manual cancellation and verification remain available without a URL.
      return null;
    }
  }

  @override
  Future<ReplacementScope> replacementScope() async {
    if (recoveryPage == null) throw const FormatException();
    final output = await NetworkCommands(
      _peer,
      profile,
    ).run('replacement-scope', environment: _recoveryService);
    return ReplacementScope.fromJson(jsonDecode(output));
  }

  @override
  Future<void> mergeReplacementView(PairMessage view) async {
    final output = await _run('merge-replacement-view', input: view);
    if (output.isNotEmpty) throw const FormatException();
  }

  @override
  Future<ReplacementPlan> replacementPlan() async => ReplacementPlan.fromJson(
    jsonDecode(
      await NetworkCommands(
        _peer,
        profile,
      ).run('replacement-plan', environment: _recoveryService),
    ),
  );

  @override
  Future<ReplacementPackage> replacementPackage(
    int attempt,
    RecoveryCode code,
  ) => _package(attempt, code);

  @override
  Future<ReplacementPackage> approvalPackage(
    int attempt,
    PairMessage status,
    RecoveryCode code,
  ) => _package(attempt, code, status: status);

  Future<ReplacementPackage> _package(
    int attempt,
    RecoveryCode code, {
    PairMessage? status,
  }) async {
    if (attempt < 1 || recoveryPage == null) throw const FormatException();
    final output = await NetworkCommands(_peer, profile).run(
      status == null ? 'replacement-package' : 'approval-package',
      beforeInput: ['$attempt'],
      input: status?.json,
      code: code.printed,
      environment: _recoveryService,
    );
    return ReplacementPackage(output, attempt, approval: status != null);
  }

  @override
  Future<void> installReplacement(PairMessage status, RecoveryCode code) async {
    final output = await _run(
      'install-replacement-status',
      input: status,
      code: code.printed,
    );
    if (output.isNotEmpty) throw const FormatException();
  }

  @override
  Future<PairMessage> stopReplacement(
    ReplacementAlert alert, {
    RecoveryCode? code,
  }) async {
    if (alert.phase != ReplacementPhase.pending) throw const FormatException();
    return PairMessage(
      await _run(
        code == null ? 'stop-replacement' : 'stop-replacement-code',
        arguments: [alert.binding],
        code: code?.printed,
      ),
    );
  }

  @override
  Future<ReplacementAlert> sendStopReplacement(
    ReplacementAlert alert,
    RecoveryCode code,
  ) async {
    if (!canSendStop || alert.phase != ReplacementPhase.pending) {
      throw const FormatException();
    }
    final output = await NetworkCommands(_peer, profile).run(
      'send-stop-replacement-code',
      arguments: [alert.binding],
      code: code.printed,
      environment: _recoveryService,
    );
    final result = ReplacementAlert.fromJson(jsonDecode(output));
    if (result.phase != ReplacementPhase.cancelled ||
        result.binding != alert.binding ||
        result.attempt != alert.attempt) {
      throw const FormatException();
    }
    return result;
  }

  @override
  Future<List<RecoveryAccount>> recoveryAccounts() async {
    if (jsonDecode(await _run('recovery-accounts')) case {
      'accounts': final rows,
    }) {
      return RecoveryAccount.parse(rows);
    }
    throw const FormatException();
  }

  @override
  Future<PairMessage> recoveryOffer(String target) async {
    if (!isEndpoint(target.replaceFirst(RegExp('^revision:'), ''))) {
      throw const FormatException();
    }
    return PairMessage(await _run('recovery-offer', arguments: [target]));
  }

  @override
  Future<RecoveryReview> reviewRecovery(PairMessage offer) async =>
      RecoveryReview.parse(offer, await _run('recovery-review', input: offer));

  @override
  Future<PairMessage> recover({
    required RecoveryReview review,
    required String address,
    required Set<String> survivors,
    required RecoveryCode previous,
    required RecoveryCode fresh,
  }) async {
    if (routeScope(address) == null ||
        !review.canKeep(survivors) ||
        previous.printed == fresh.printed) {
      throw const FormatException();
    }
    return PairMessage(
      await _run(
        'recover',
        address: address,
        input: review.offer,
        arguments: [review.tip, ...survivors],
        code: '${previous.printed}\n${fresh.printed}',
      ),
    );
  }

  @override
  Future<RecoveryReply> savedRecoveryReply() async {
    if (jsonDecode(await _run('saved-recovery-reply')) case {
      'review': final review,
      'reply': String json,
    }) {
      return RecoveryReply.parse(PairMessage(json), review);
    }
    throw const FormatException();
  }

  @override
  Future<RecoveryReply> reviewRecoveryReply(PairMessage message) async =>
      RecoveryReply.parse(
        message,
        jsonDecode(await _run('review-recovery-reply', input: message)),
      );

  @override
  Future<void> acceptRecovery(RecoveryReply reply) async {
    await _run('accept-recovery', input: reply.message);
  }

  @override
  Future<Snapshot> friends(String path) async {
    if (await pairProfile(path) != PairProfile.installed) {
      throw const CoreFailure('Choose an installed Lalia network profile.');
    }
    final data = jsonDecode(await NetworkCommands(_peer, path).run('friends'));
    if (data is! Map<String, Object?>) throw const FormatException();
    return Snapshot.fromJson({
      ...data,
      'rev': 0,
      'online': false,
      'chats': <Object?>[],
      'rows': <Object?>[],
      'routes': <String, Object?>{},
    });
  }

  @override
  Future<Core> openProfile(FriendProfile expected) => ProcessCore.start(
    _peer,
    stateFile: expected.path,
    voice: voice,
    expected: expected,
  );

  @override
  Future<Core> openChat() async {
    // A pending device must never fall through to two-peer initialization.
    try {
      if (await pairProfile(profile) != PairProfile.installed) {
        throw const CoreFailure('Network profile not installed.');
      }
      return await ProcessCore.start(_peer, stateFile: profile, voice: voice);
    } on IOException {
      throw const CoreFailure(
        'Could not start lalia-peer. Check the installation.',
      );
    }
  }

  Future<String> _run(
    String command, {
    String? address,
    PairMessage? input,
    List<String> arguments = const [],
    String? code,
  }) => NetworkCommands(_peer, profile).run(
    command,
    beforeInput: [?address],
    input: input?.json,
    arguments: arguments,
    code: code,
  );
}

/// Private file and stdin transport for stopped-profile commands.
class NetworkCommands {
  const NetworkCommands(this._peer, this.profile);
  final String _peer, profile;

  static Future<File> createPrivateFile(String path) async {
    final file = await File(path).create(exclusive: true);
    if (using((a) => _chmod(path.toNativeUtf8(allocator: a), 0x180)) != 0) {
      throw const FileSystemException();
    }
    return file;
  }

  Future<RecoveryCode> recoveryCode() async {
    final output = await run('recovery-code');
    final code = RecoveryCode.parse(output.trimRight());
    if (code == null || output != '${code.printed}\n') {
      throw const FormatException();
    }
    return code;
  }

  Future<String> run(
    String command, {
    ({String service, String json})? enrollment,
    List<String> beforeInput = const [],
    String? input,
    List<String> arguments = const [],
    String? code,
    Map<String, String>? environment,
  }) async {
    Directory? temp;
    try {
      Future<String> write(String name, String json) async {
        // mkdtemp creates a private directory. Restrict the file itself too
        // before writing anything, irrespective of the process umask.
        final dir = temp ??= _privateDirectory();
        final file = await createPrivateFile('${dir.path}/$name');
        await file.writeAsString(json);
        return file.path;
      }

      // Neither stream is a log. In particular, do not forward diagnostics
      // which may quote part of a rejected message.
      final process = await Process.start(_peer, [
        profile,
        'network',
        command,
        if (enrollment != null) ...[
          enrollment.service,
          await write('enrollment', enrollment.json),
        ],
        ...beforeInput,
        if (input != null) await write('input', input),
        ...arguments,
      ], environment: environment);
      final output = process.stdout.fold(
        BytesBuilder(copy: false),
        (out, data) => out..add(data),
      );
      final diagnostics = process.stderr.drain<void>();
      // Codes go only to stdin, never into the JSON file or command line.
      if (code != null) process.stdin.writeln(code);
      await process.stdin.close();
      final status = await process.exitCode;
      await diagnostics;
      final bytes = (await output).takeBytes();
      try {
        if (bytes.isEmpty) checkProfileExit(status);
        if (status != 0) throw const CoreFailure('Network command failed.');
        if (command == 'check-recovery' ||
            command == 'unlock-history' ||
            command == 'accept-recovery') {
          if (bytes.isNotEmpty) throw const FormatException();
          return '';
        }
        if (command == 'recovery-code') {
          // The code parsers reject non-ASCII without quoting the input.
          return String.fromCharCodes(bytes);
        }
        return utf8.decode(bytes);
      } finally {
        bytes.fillRange(0, bytes.length, 0);
      }
    } finally {
      await temp?.delete(recursive: true);
    }
  }
}

// Directory.createTemp uses the process umask on Linux. mkdtemp creates
// the directory with mode 0700 even with a permissive umask.
Directory _privateDirectory() => using((arena) {
  final template = '${Directory.systemTemp.absolute.path}/lalia-pair-XXXXXX';
  final path = _mkdtemp(template.toNativeUtf8(allocator: arena));
  if (path == nullptr) throw const FileSystemException();
  return Directory(path.toDartString());
});

@Native<Pointer<Utf8> Function(Pointer<Utf8>)>(symbol: 'mkdtemp')
external Pointer<Utf8> _mkdtemp(Pointer<Utf8> template);

@Native<Int Function(Pointer<Utf8>, Int)>(symbol: 'chmod')
external int _chmod(Pointer<Utf8> path, int mode);
