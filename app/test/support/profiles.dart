import 'dart:ffi';
import 'dart:io';

import 'package:ffi/ffi.dart';
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart';

import 'until.dart';

/// An isolated home and the directory where a start should put its data.
/// Keep the expectation independent of the app's profile lookup.
(String, Map<String, String>) testHome(String home, {String? xdg}) {
  final local = '$home/AppData/Local';
  final data = switch (Platform.operatingSystem) {
    'windows' => local,
    'macos' => '$home/Library/Application Support',
    _ => xdg != null && xdg.startsWith('/') ? xdg : '$home/.local/share',
  };
  final environment = {
    'HOME': home,
    'XDG_DATA_HOME': ?xdg,
    if (Platform.isWindows) 'LOCALAPPDATA': local,
    'LALIA_V2_LOCAL_ONLY': '1',
  };
  return (data, environment);
}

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
  String? member,
  int limit = 200,
  String? downloads,
}) async {
  final (_, join) = await admitNew(
    founder.opened,
    dir,
    memberName: memberName,
    member: member,
  );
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
    downloads: downloads,
  );
  connect(founder, core);
  return core;
}

/// Waits until what [core] shows is [right], if it is not so already.
Future<void> sees(FrbCore core, bool Function(Snapshot) right) async {
  if (!right(core.adapterState.lastSnapshot)) {
    await core.snapshots.awaitWhere(right);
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
  String? member,
}) async {
  final request = await prepareJoin(
    dataDir: dir,
    memberName: memberName,
    existingMemberIdHex: member,
    join: await exportJoin(sessionId: founder.sessionId),
  );
  final join = await admitMemberDevice(
    sessionId: founder.sessionId,
    request: request,
  );
  return (request, join);
}

// Needs a library built with `--features test-support`.
final _library = DynamicLibrary.open(
  Platform.environment['LALIA_API_LIB'] ?? '../target/debug/liblalia_api.so',
);

/// Without relays the two cannot find each other, also after a restart.
void connect(FrbCore a, FrbCore b) => connectSessions(a.opened, b.opened);

void connectSessions(SessionOpenDto a, SessionOpenDto b) {
  final connect = _library
      .lookupFunction<Bool Function(Uint64, Uint64), bool Function(int, int)>(
        'lalia_test_connect_sessions',
      );
  if (!connect(a.sessionId.toInt(), b.sessionId.toInt())) {
    throw StateError('could not connect');
  }
}

// backend/api/film.h. These tests only hold the film open.
typedef _Ask = Bool Function(Pointer<Void>, Uint64, Uint32);
typedef _Receive = Bool Function(Pointer<Void>, Pointer<Uint8>, Uint32);
typedef _Stop = Void Function(Pointer<Void>);

final class _FilmStream extends Struct {
  external Pointer<Void> state;
  external Pointer<NativeFunction<_Ask>> request;
  external Pointer<NativeFunction<_Receive>> receiveExact;
  external Pointer<NativeFunction<_Stop>> interrupt;
  external Pointer<NativeFunction<_Stop>> release;
}

/// Takes a film as the player of the runner does. The answer lets it go.
void Function() takeFilm(int session, int id) {
  if (Platform.isMacOS && _library.providesSymbol('lalia_take_film_stream')) {
    final take = _library
        .lookupFunction<
          _FilmStream Function(Uint64, Uint32),
          _FilmStream Function(int, int)
        >('lalia_take_film_stream');
    final stream = take(session, id);
    if (stream.state == nullptr) throw StateError('The film is gone.');
    final release = stream.release.asFunction<void Function(Pointer<Void>)>();
    return () => release(stream.state);
  }
  final socket = _library
      .lookupFunction<Int32 Function(Uint64, Uint32), int Function(int, int)>(
        'lalia_take_film',
      )(session, id);
  if (socket < 0) throw StateError('The film is gone.');
  final close = DynamicLibrary.process()
      .lookupFunction<Int32 Function(Int32), int Function(int)>('close');
  return () => close(socket);
}

/// Sets the clock that every node of this process reads.
void setNodeClock(int ms) =>
    _library.lookupFunction<Void Function(Int64), void Function(int)>(
      'lalia_test_clock',
    )(ms);

/// How far the node has come. Its app shows that much a little later.
BigInt nodeState(FrbCore core) {
  final state = _library
      .lookupFunction<Uint64 Function(Uint64), int Function(int)>(
        'lalia_test_state',
      );
  return BigInt.from(state(core.opened.sessionId.toInt()));
}

/// How many entries of the person's settings no other device has yet.
int unsentSettingsOf(FrbCore core) =>
    _library.lookupFunction<Uint64 Function(Uint64), int Function(int)>(
      'lalia_test_unsent_settings',
    )(core.opened.sessionId.toInt());

/// The roster that a node holds, as a number to compare.
int rosterOf(FrbCore core) =>
    _library.lookupFunction<Uint64 Function(Uint64), int Function(int)>(
      'lalia_test_roster',
    )(core.opened.sessionId.toInt());

/// Runs one statement on the store of a profile behind the node's back: a
/// fault, or a count. Returns the first number that it finds, or 0.
int storeSql(String dir, String sql) => using((arena) {
  final run = _library
      .lookupFunction<
        Int64 Function(Pointer<Utf8>, Pointer<Utf8>),
        int Function(Pointer<Utf8>, Pointer<Utf8>)
      >('lalia_test_sql');
  final found = run(
    '$dir/lalia.sqlite3'.toNativeUtf8(allocator: arena),
    sql.toNativeUtf8(allocator: arena),
  );
  return found < 0 ? throw StateError('Failed: $sql') : found;
});

/// What the search of the core says about made-up folders: the lines of
/// `view_trial.rs` go in, and an answer in lines comes back.
String tryFolderView(String question) => using((arena) {
  final ask = _library
      .lookupFunction<
        Pointer<Utf8> Function(Pointer<Utf8>),
        Pointer<Utf8> Function(Pointer<Utf8>)
      >('lalia_test_folder_view');
  return ask(question.toNativeUtf8(allocator: arena)).toDartString();
});
