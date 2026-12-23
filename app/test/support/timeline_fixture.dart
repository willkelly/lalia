import 'dart:io';

import 'package:lalia/core/frb/api.dart';

import 'profiles.dart';

// Give a real session a second writable chat without connecting a peer.
// The other member joins the roster but never starts a node or a sync.
Future<String> createOfflineDm(SessionOpenDto founder) async {
  final dir = await Directory.systemTemp.createTemp('offline-member-');
  try {
    final (request, _) = await admitNew(
      founder,
      dir.path,
      memberName: 'second',
    );
    final dm = await doCreateDm(
      sessionId: founder.sessionId,
      memberIdsHex: [request.memberIdHex],
    );
    return dm.dmIdHex;
  } finally {
    await dir.delete(recursive: true);
  }
}
