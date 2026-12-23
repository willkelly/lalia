import 'dart:io';

import 'app_log.dart';
import 'core.dart';
import 'drain.dart';
import 'frb/api.dart' show StartStateDto, waitForProfile;
import 'frb_core.dart';
import 'protocol.dart';

/// Where a plain start keeps its profile on [system], one of the names of
/// [Platform.operatingSystem]. On Linux the folder `lalia` next to it belongs
/// to earlier versions and is never touched.
String defaultProfile(Map<String, String> environment, String system) {
  final home = environment['HOME'];
  final data = environment['XDG_DATA_HOME'];
  return switch (system) {
    'windows' => switch (environment['LOCALAPPDATA']) {
      final base? when base.isNotEmpty => '$base\\Lalia\\profile',
      _ => throw const CoreFailure('Set LOCALAPPDATA to a folder.'),
    },
    'macos' when home != null && home.startsWith('/') =>
      '$home/Library/Application Support/Lalia/profile',
    'macos' => throw const CoreFailure('Set HOME to an absolute path.'),
    _ when data != null && data.startsWith('/') =>
      '$data/lalia-profiles/default',
    _ when home != null && home.startsWith('/') =>
      '$home/.local/share/lalia-profiles/default',
    _ => throw const CoreFailure(
      'Set HOME or XDG_DATA_HOME to an absolute path.',
    ),
  };
}

/// Opens [profile], after the other Lalia that has it open, if there is one.
/// The lock of the profile alone says when: an ending process loses other
/// locks up to 0.1 s earlier.
Future<Core?> _openWhenFree(
  String profile,
  void Function()? waiting, {
  required bool localOnly,
}) async {
  for (;;) {
    final (state, core) = await FrbCore.start(
      dataDir: profile,
      localOnly: localOnly,
    );
    if (state != StartStateDto.inUse) return core;
    await cutGoodbye(profile);
    waiting?.call();
    await waitForProfile(dataDir: profile);
  }
}

/// Opens the profile in `LALIA_V2_PROFILE`, or the default one. Null means
/// that it has not joined a network yet.
Future<Core?> openCore({
  Map<String, String>? environment,
  void Function()? onDraining,
}) async {
  final env = environment ?? Platform.environment;
  AppLog? log;
  try {
    final chosen = env['LALIA_V2_PROFILE'] ?? '';
    final profile = chosen.isEmpty
        ? defaultProfile(env, Platform.operatingSystem)
        : chosen;
    log = AppLog(logPath(profile));
    await ensureFrbInitialized();
    log.includeBackend();
    final core = await _openWhenFree(
      profile,
      onDraining,
      localOnly: env['LALIA_V2_LOCAL_ONLY'] == '1',
    );
    log.line(core == null ? 'not joined' : 'open');
    if (core != null) _logRoutes(core, log);
    return core;
  } on CoreFailure catch (e) {
    log?.line('not opened: CoreFailure');
    return FailedCore(e.reason);
  } on Object catch (e) {
    log?.line('not opened: ${e.runtimeType}');
    return FailedCore('Could not start Lalia: $e');
  }
}

/// How many devices are connected and how, each time that changes.
void _logRoutes(Core core, AppLog log) {
  String? last;
  core.snapshots.listen(
    (snapshot) {
      final paths = snapshot.routes.values.map((route) => route.path);
      final direct = paths.where((path) => path == 'direct').length;
      final now = 'connected ${paths.length} direct $direct';
      if (now != last) log.line(now);
      last = now;
    },
    onError: (Object error) => log.line('stream ${error.runtimeType}'),
    onDone: () => log.line('closed'),
  );
}

/// The app asks itself to close when the system asks it to end.
void onTerminate(void Function() close) {
  if (Platform.isLinux) ProcessSignal.sigterm.watch().listen((_) => close());
}

Future<void> closeWindow(Core core, Future<void> Function() hide) async {
  if (core case FrbCore(:final dataDir)) {
    return drainProfile(
      dataDir,
      save: core.save,
      hide: hide,
      close: (asked) => Future.any([core.close(), asked]),
    );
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
