import 'dart:io';

import 'core.dart';
import 'drain.dart';
import 'embedded_core.dart';
import 'friend_folders_io.dart';
import 'network_pairing.dart';
import 'network_pairing_io.dart';
import 'process_core.dart';
import 'protocol.dart';

/// The core executable shipped beside the app.
const String coreName = 'lalia-core';
const FriendFolders friendFolders = LocalFriendFolders();

String _sibling(String name) =>
    '${File(Platform.resolvedExecutable).parent.path}${Platform.pathSeparator}$name';

String _peer(Map<String, String> env) =>
    env['LALIA_PEER'] ?? _sibling('lalia-peer');

/// A running network chat already identified an installed profile. This
/// handle does no I/O until the chat process has released the directory.
NetworkPairing? pairingForChat(Core core, {VoiceRunner? voice}) =>
    switch (core) {
      ProcessCore(stateFile: final path?) when Platform.isLinux => PeerPairing(
        _peer(Platform.environment),
        path,
        PairProfile.installed,
        voice: voice,
      ),
      _ => null,
    };

/// A plain Linux launch owns one network profile. Don't touch it from a
/// launcher targeting a different profile or an explicit simulator.
Future<NetworkPairing?> openDefaultNetwork({
  VoiceRunner? voice,
  void Function()? onDraining,
  Map<String, String>? environment,
}) async {
  final env = environment ?? Platform.environment;
  if (!Platform.isLinux ||
      const {
        'LALIA_PAIR_PROFILE',
        'LALIA_PROFILE',
        'LALIA_CORE',
        'LALIA_STATE',
        'LALIA_SIMULATE_SETUP',
        'LALIA_EMBEDDED_SIM',
      }.any(env.containsKey)) {
    return null;
  }
  final data = env['XDG_DATA_HOME'];
  final home = env['HOME'];
  final String base;
  if (data != null && data.startsWith('/')) {
    base = data;
  } else if (home != null && home.startsWith('/')) {
    base = '$home/.local/share';
  } else {
    throw const CoreFailure('Set HOME or XDG_DATA_HOME to an absolute path.');
  }
  final path = '$base/lalia/default';
  try {
    final parent = await FileSystemEntity.type(
      '$base/lalia',
      followLinks: false,
    );
    if (parent != FileSystemEntityType.notFound &&
        parent != FileSystemEntityType.directory) {
      throw CoreFailure('Expected a local directory at $base/lalia.');
    }
    final type = await FileSystemEntity.type(path, followLinks: false);
    if (type != FileSystemEntityType.notFound &&
        (type != FileSystemEntityType.directory ||
            await FileSystemEntity.type(
                  '$path/peer.json',
                  followLinks: false,
                ) !=
                FileSystemEntityType.notFound)) {
      throw CoreFailure('Cannot recognize the network profile at $path.');
    }
    final pairing = await _pairing(env, path, voice, onDraining);
    // Never offer a fresh identity on top of an interrupted installation.
    if (type == FileSystemEntityType.directory &&
        pairing.initial == PairProfile.empty &&
        !await Directory(path).list().isEmpty) {
      throw CoreFailure(
        'Incomplete network profile at $path. Check your files before continuing.',
      );
    }
    return pairing;
  } on IOException {
    throw CoreFailure('Cannot read the network profile at $path.');
  }
}

/// The offline demo has no state path, setup stream or network driver.
Future<Core> openDemo({String? executable}) async {
  try {
    final path = executable ?? _sibling(coreName);
    if (await FileSystemEntity.identical(path, Platform.resolvedExecutable)) {
      throw const CoreFailure('The simulator points to Lalia itself.');
    }
    return await ProcessCore.start(path);
  } on IOException {
    throw const CoreFailure(
      'Could not start the offline demo. Check lalia-core.',
    );
  }
}

/// Check this before opening any core: `setup` can initialize an empty profile.
Future<NetworkPairing?> openPairing({
  Map<String, String>? environment,
  VoiceRunner? voice,
  void Function()? onDraining,
}) async {
  final env = environment ?? Platform.environment;
  final profile = env['LALIA_PAIR_PROFILE'];
  if (profile == null) return null;
  if (!Platform.isLinux ||
      profile.isEmpty ||
      env['LALIA_PROFILE'] != null ||
      const {'1', '2'}.contains(env['LALIA_SIMULATE_SETUP'])) {
    throw const CoreFailure(
      'On Linux, set LALIA_PAIR_PROFILE to one profile directory. '
      'Unset LALIA_PROFILE and LALIA_SIMULATE_SETUP.',
    );
  }
  return _pairing(env, profile, voice, onDraining);
}

Future<NetworkPairing> _pairing(
  Map<String, String> env,
  String profile,
  VoiceRunner? voice,
  void Function()? onDraining,
) async {
  final peer = _peer(env);
  try {
    if (await FileSystemEntity.identical(peer, Platform.resolvedExecutable)) {
      throw const CoreFailure('LALIA_PEER points to this app.');
    }
    await waitForDrain(profile, onDraining);
    return PeerPairing(
      peer,
      profile,
      await pairProfile(profile, environment: env),
      environment: env,
      voice: voice,
    );
  } on IOException {
    throw const CoreFailure('Check lalia-peer and the profile directory.');
  }
}

/// Starts the core process: `LALIA_CORE` if set, else the executable
/// named [coreName] next to this one.  `LALIA_STATE` names where it
/// keeps its state; without it nothing outlives the process.
Future<Core> openCore({
  Map<String, String>? environment,
  VoiceRunner? voice,
  void Function()? onDraining,
}) async {
  final env = environment ?? Platform.environment;
  final self = Platform.resolvedExecutable;
  final profile = env['LALIA_PROFILE'];
  final simulation = env['LALIA_SIMULATE_SETUP'];
  final simulate = simulation == '1' || simulation == '2';
  if (simulate && profile != null) {
    return FailedCore('Choose either a real profile or simulated pairing.');
  }
  final peer = profile != null;
  // Eliminate the experimental loader from release builds.
  final library = const bool.fromEnvironment('dart.vm.product')
      ? null
      : env['LALIA_EMBEDDED_SIM'];
  if (!peer && library != null) {
    try {
      return EmbeddedCore(
        library,
        stateFile: simulate ? null : env['LALIA_STATE'],
        pairing: simulate,
        otherSimulator: simulation == '2',
      );
    } on Object catch (e) {
      return FailedCore('Could not start the embedded simulator: $e');
    }
  }
  final path = peer ? _peer(env) : env['LALIA_CORE'] ?? _sibling(coreName);
  try {
    var setup = simulate;
    if (profile != null) {
      await waitForDrain(profile, onDraining);
      final state = await pairProfile(profile);
      if (state != PairProfile.empty && state != PairProfile.installed) {
        return FailedCore('Reopen with LALIA_PAIR_PROFILE to finish setup.');
      }
      // Only the original two-peer driver speaks the private setup prefix.
      setup = state == PairProfile.empty;
    }
    if (FileSystemEntity.identicalSync(path, self)) {
      return FailedCore('The core at $path is this app itself.');
    }
    return await ProcessCore.start(
      path,
      stateFile: simulate ? null : profile ?? env['LALIA_STATE'],
      pairing: setup,
      otherSimulator: simulation == '2',
      voice: peer && !setup ? voice : null,
    );
  } on CoreFailure catch (e) {
    return FailedCore(e.reason);
  } on IOException catch (e) {
    return FailedCore('Could not start the core at $path: $e');
  }
}

Future<void> closeWindow(Core core, Future<void> Function() hide) async {
  if (core case ProcessCore(stateFile: final path?) when Platform.isLinux) {
    if (await File('$path/network.json').exists()) {
      try {
        await drainProfile(path, hide: hide, close: core.close);
      } on IOException {
        // A broken pipe after exit was committed cannot reopen the
        // disposed store. ProcessCore has waited for the peer to exit.
        stderr.writeln('The peer could not close normally.');
      }
      return;
    }
  }
  await core.close();
}

/// A core that never ran.  Its one event is the reason.
class FailedCore implements Core {
  FailedCore(this.reason);

  final String reason;

  @override
  Stream<Snapshot> get snapshots => Stream.error(reason);

  @override
  void send(Command command, int seq) {}

  @override
  Future<void> close() async {}
}
