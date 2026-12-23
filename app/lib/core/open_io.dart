import 'dart:io';

import 'app_log.dart';
import 'core.dart';
import 'drain.dart';
import 'frb/api.dart' show StartStateDto, waitForProfile;
import 'frb_core.dart';
import 'protocol.dart';

/// Where the profiles are on [system], one of the names of
/// [Platform.operatingSystem]: one folder for each sign-in. On Linux the folder
/// `lalia` next to it belongs to earlier versions and is never touched.
String profiles(Map<String, String> environment, [String? system]) {
  final home = environment['HOME'] ?? '';
  final data = environment['XDG_DATA_HOME'] ?? '';
  final local = environment['LOCALAPPDATA'] ?? '';
  final base = switch (system ?? Platform.operatingSystem) {
    // Not the roaming folder, which Windows may copy to other computers.
    'windows' when local.isNotEmpty => local,
    'windows' => throw const CoreFailure('Set LOCALAPPDATA to a folder.'),
    'macos' when home.startsWith('/') => '$home/Library/Application Support',
    'macos' => throw const CoreFailure('Set HOME to an absolute path.'),
    _ when data.startsWith('/') => data,
    _ when home.startsWith('/') => '$home/.local/share',
    _ => throw const CoreFailure(
      'Set HOME or XDG_DATA_HOME to an absolute path.',
    ),
  };
  return '$base/lalia-profiles';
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

/// A folder that somebody chose for this start.
String? chosenProfile(Map<String, String> environment) {
  final chosen = environment['LALIA_V2_PROFILE'] ?? '';
  return chosen.isEmpty ? null : chosen;
}

File _current(Map<String, String> environment) =>
    File('${profiles(environment)}/current');

/// The name of a folder that `current` can hold.
const _name = '[a-z0-9-]{1,80}';

/// Whether there are keys of a device in [folder].
bool hasKeys(String folder) => File('$folder/identity.cbor').existsSync();

/// The profiles beside each other. Whatever else lies there is not ours.
List<String> savedProfiles(Map<String, String> environment) {
  final all = profiles(environment);
  final form = RegExp('^$_name\$');
  final names = [
    if (Directory(all).existsSync())
      for (final entry in Directory(all).listSync(followLinks: false))
        if (entry is Directory)
          entry.uri.pathSegments.lastWhere((s) => s != ''),
  ]..sort();
  // Built as in [startProfile]: Windows lists them with another separator.
  return [
    for (final name in names)
      if (form.hasMatch(name) && hasKeys('$all/$name')) '$all/$name',
  ];
}

/// The profile that a start opens: the one that joined last. A plain line in
/// `current` names its folder; without that file it is `default`.
String startProfile(Map<String, String> environment) {
  if (chosenProfile(environment) case final chosen?) return chosen;
  final all = profiles(environment);
  final file = _current(environment);
  final type = FileSystemEntity.typeSync(file.path, followLinks: false);
  if (type == FileSystemEntityType.notFound) return '$all/default';
  String? name;
  if (type == FileSystemEntityType.file) {
    try {
      final line = RegExp('^($_name)\n\$');
      name = line.firstMatch(file.readAsStringSync())?[1];
    } on FileSystemException {
      // Said below.
    }
  }
  // Never an empty new profile beside the one that this should have named.
  if (name == null || !Directory('$all/$name').existsSync()) {
    throw CoreFailure(
      'Lalia cannot tell which profile to open, because ${file.path} is '
      'damaged. Nothing was changed. Write the name of one of the folders '
      'beside it into that file.',
    );
  }
  return '$all/$name';
}

/// The next start opens [folder]. The change is one step: a crash leaves the
/// old name or the new one.
Future<void> chooseProfile(
  Map<String, String> environment,
  String folder,
) async {
  if (folder == startProfile(environment)) return;
  final file = _current(environment);
  final next = File('${file.path}.new');
  await next.writeAsString('${folder.split('/').last}\n', flush: true);
  await next.rename(file.path);
}

/// Opens the profile in `LALIA_V2_PROFILE`, or the last one. Null means that
/// it has not joined a network yet.
Future<Core?> openCore({
  Map<String, String>? environment,
  void Function()? onDraining,
}) async {
  final env = environment ?? Platform.environment;
  AppLog? log;
  try {
    final profile = startProfile(env);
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
