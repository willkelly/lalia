import 'dart:convert';
import 'dart:io';

import 'package:lalia/core/network_connection.dart';
import 'package:lalia/core/network_pairing.dart';
import 'package:lalia/core/network_pairing_io.dart';

class NetworkProfile {
  const NetworkProfile(this.executable, this.dir);

  final String executable;
  final String dir;

  Future<String> signup(
    String address, {
    String? pin,
    String? displayName,
  }) async {
    final output = await _network([
      pin == null ? 'create' : 'request',
      address,
      ?pin,
      if (displayName != null) ...['--name', displayName],
    ], code: await _network(['recovery-code']));
    // A guest doesn't have an installed profile until join.
    if (pin == null) await _direct();
    return output;
  }

  // Only exchanged loopback contacts may connect. Save the choice before
  // starting chat: a launcher override leaves `lalia` on disk for old readers.
  Future<void> _direct() async {
    final peer = PeerPairing(executable, dir, PairProfile.installed);
    await peer.setConnection(
      await peer.connection(),
      ConnectionMode.direct,
      null,
      members: false,
    );
  }

  Future<String> _network(List<String> args, {String? code}) async {
    final process = await Process.start(executable, [dir, 'network', ...args]);
    if (code != null) process.stdin.write(code);
    final (status, output, error, _) = await (
      process.exitCode,
      process.stdout.transform(utf8.decoder).join(),
      process.stderr.transform(utf8.decoder).join(),
      process.stdin.close(),
    ).wait;
    if (status != 0) {
      final private = code != null || args.first == 'recovery-code';
      throw StateError(
        '$dir network $args: ${private ? 'exit $status' : error}',
      );
    }
    return output;
  }
}

/// Exchange only the public CLI artifacts. Alice and Carol share the
/// genesis pin, but neither gets a direct route to the other.
Future<({NetworkProfile alice, NetworkProfile bob, NetworkProfile carol})>
networkProfiles(
  Directory root,
  String current, {
  String? next,
  String? displayName,
}) async {
  final alice = NetworkProfile(current, '${root.path}/alice');
  final bob = NetworkProfile(current, '${root.path}/bob');
  final carol = NetworkProfile(next ?? current, '${root.path}/carol');
  final pin = File('${root.path}/pin.json');
  final request = File('${root.path}/request.json');
  final invitation = File('${root.path}/invitation.json');

  // Reserve distinct loopback ports until all three profiles are ready.
  final sockets = <RawDatagramSocket>[];
  Future<String> address() async {
    final socket = await RawDatagramSocket.bind(
      InternetAddress.loopbackIPv4,
      0,
      reuseAddress: false,
    );
    sockets.add(socket);
    return '127.0.0.1:${socket.port}';
  }

  try {
    await pin.writeAsString(
      await alice.signup(await address(), displayName: displayName),
    );
    for (final (host, guest) in [(alice, bob), (bob, carol)]) {
      await request.writeAsString(
        await guest.signup(
          await address(),
          pin: pin.path,
          displayName: displayName,
        ),
      );
      await invitation.writeAsString(
        await host._network(['invite', request.path]),
      );
      await guest._network(['join', invitation.path]);
      await guest._direct();
    }
  } finally {
    for (final socket in sockets) {
      socket.close();
    }
  }
  return (alice: alice, bob: bob, carol: carol);
}
