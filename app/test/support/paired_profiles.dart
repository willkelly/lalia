import 'dart:convert';
import 'dart:io';

/// Set up private loopback profiles. The caller removes [root] after
/// closing both peers, in a test teardown or the native check's finally.
Future<({List<String> dirs, List<String> ids})> pairedProfiles(
  String executable,
  Directory root,
) async {
  final dirs = ['${root.path}/a', '${root.path}/b'];
  final ids = <String>[];
  for (final dir in dirs) {
    final result = await Process.run(executable, [dir]);
    final id = RegExp(r'Endpoint ID: (\S+)').firstMatch('${result.stderr}');
    if (result.exitCode != 0 || id == null) {
      throw StateError('Cannot create profile: ${result.stderr}');
    }
    ids.add(id.group(1)!);
  }
  if (ids[0] == ids[1]) throw StateError('Duplicate endpoint ID');

  // Hold both ports together so they cannot be the same.
  final sockets = <RawDatagramSocket>[];
  try {
    for (final _ in dirs) {
      sockets.add(
        await RawDatagramSocket.bind(InternetAddress.loopbackIPv4, 0),
      );
    }
    for (final i in [0, 1]) {
      await File('${dirs[i]}/peer.json').writeAsString(
        jsonEncode({
          'bind': '127.0.0.1:${sockets[i].port}',
          'remote': ids[1 - i],
          'address': '127.0.0.1:${sockets[1 - i].port}',
        }),
      );
    }
  } finally {
    for (final socket in sockets) {
      socket.close();
    }
  }
  return (dirs: dirs, ids: ids);
}
