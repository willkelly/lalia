import 'dart:ffi';
import 'dart:io';

import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart';

/// Founds a network, then opens the profile the way the app does.
Future<FrbCore> foundCore(
  String dir, {
  required String memberName,
  int limit = 200,
}) async {
  await ensureFrbInitialized();
  final created = await createProfile(
    dataDir: dir,
    memberName: memberName,
    localOnly: true,
  );
  await closeSession(sessionId: created.sessionId);
  return FrbCore.openLocal(dataDir: dir, localOnly: true, limit: limit);
}

/// Joins a new device while the founder is open, and connects the two.
Future<FrbCore> joinCore(
  FrbCore founder,
  String dir, {
  required String memberName,
  int limit = 200,
}) async {
  final (_, join) = await admitNew(founder.opened, dir, memberName: memberName);
  final joined = await openJoinedSession(
    dataDir: dir,
    join: join,
    localOnly: true,
  );
  await closeSession(sessionId: joined.sessionId);
  final core = await FrbCore.openLocal(
    dataDir: dir,
    localOnly: true,
    limit: limit,
  );
  connect(founder.opened.sessionId, core.opened.sessionId);
  return core;
}

/// Waits until what [core] shows is [right], if it is not so already.
Future<void> sees(FrbCore core, bool Function(Snapshot) right) async {
  if (!right(core.adapterState.lastSnapshot)) {
    await core.snapshots.firstWhere(right);
  }
}

/// Waits until a chat that somebody else started has arrived.
Future<void> listed(FrbCore core, String chat) =>
    sees(core, (s) => s.chats.any((c) => c.id == chat));

/// Prepares a device in [dir] and lists it in the founder's roster.
Future<(JoinRequest, Join)> admitNew(
  SessionOpenDto founder,
  String dir, {
  required String memberName,
}) async {
  final request = await prepareJoin(
    dataDir: dir,
    memberName: memberName,
    join: await exportJoin(sessionId: founder.sessionId),
  );
  final join = await admitMemberDevice(
    sessionId: founder.sessionId,
    request: request,
  );
  return (request, join);
}

/// Needs a library built with `--features test-support`. Without relays the
/// two cannot find each other.
void connect(BigInt a, BigInt b) {
  final library = DynamicLibrary.open(
    Platform.environment['LALIA_API_LIB'] ?? '../target/debug/liblalia_api.so',
  );
  final connect = library
      .lookupFunction<Bool Function(Uint64, Uint64), bool Function(int, int)>(
        'lalia_test_connect_sessions',
      );
  if (!connect(a.toInt(), b.toInt())) throw StateError('could not connect');
}
