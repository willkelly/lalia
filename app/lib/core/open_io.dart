import 'dart:async';
import 'dart:io';

import 'app_log.dart';
import 'core.dart';
import 'drain.dart';
import 'frb/api.dart' show StartStateDto, isProfileInUse, waitForProfile;
import 'frb_core.dart';
import 'protocol.dart';
import 'service.dart';
import 'sign_in.dart';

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

/// The waits for other Lalias. Each keeps a thread until its profile is free,
/// also when nobody wants it any more, so there is one for each profile.
final _free = <String, Future<void>>{};

/// Does [work] on [profile], after the other Lalia that has it open, if there
/// is one. The lock of the profile alone says when: an ending process loses
/// other locks up to 0.1 s earlier. [waiting] hears true when it waits, and
/// false when the profile is free and [work] goes on. [stop] ends the wait
/// with [Unanswered].
Future<T> whenFree<T>(
  String profile,
  Future<T> Function() work, {
  void Function(bool other)? waiting,
  Future<void>? stop,
}) async {
  for (;;) {
    try {
      return await work();
    } on String catch (reason) {
      if (!isProfileInUse(message: reason)) rethrow;
    }
    await cutGoodbye(profile);
    waiting?.call(true);
    final free = _free[profile] ??= waitForProfile(dataDir: profile)
        .whenComplete(() {
          _free.remove(profile);
        });
    final stopped = await Future.any([
      free.then((_) => false),
      ?stop?.then((_) => true),
    ]);
    if (stopped) throw const Unanswered('Stopped.');
    waiting?.call(false);
  }
}

/// A folder that somebody chose for this start.
String? chosenProfile(Map<String, String> environment) {
  final chosen = environment['LALIA_V2_PROFILE'] ?? '';
  return chosen.isEmpty ? null : chosen;
}

/// The name of a folder that can be chosen.
const _name = '[a-z0-9-]{1,80}';

/// The last part of the path of [entry], also with a separator at its end.
String _nameOf(FileSystemEntity entry) =>
    entry.uri.pathSegments.lastWhere((s) => s != '');

/// The names of the saved choices in [all], the one that counts last. One
/// without a number and a folder counts most, so that no start passes it over.
List<({String file, int number, String? folder})> _choices(String all) {
  final form = RegExp('^current-([1-9][0-9]{0,8})-($_name)\$');
  final found = [
    if (Directory(all).existsSync())
      for (final entry in Directory(all).listSync(followLinks: false))
        if (_nameOf(entry) case final file when file.startsWith('current'))
          if (form.firstMatch(file) case final match?)
            (file: file, number: int.parse(match[1]!), folder: match[2])
          else
            (file: file, number: 1 << 30, folder: null),
  ];
  return found..sort((a, b) {
    final order = a.number.compareTo(b.number);
    return order == 0 ? a.file.compareTo(b.file) : order;
  });
}

/// Whether there are keys of a device in [folder].
bool hasKeys(String folder) => File('$folder/identity.cbor').existsSync();

/// The profiles beside each other. Whatever else lies there is not ours.
List<String> savedProfiles(Map<String, String> environment) {
  final all = profiles(environment);
  final form = RegExp('^$_name\$');
  final names = [
    if (Directory(all).existsSync())
      for (final entry in Directory(all).listSync(followLinks: false))
        if (entry is Directory) _nameOf(entry),
  ]..sort();
  // Built as in [startProfile]: Windows lists them with another separator.
  return [
    for (final name in names)
      if (form.hasMatch(name) && hasKeys('$all/$name')) '$all/$name',
  ];
}

/// The profile that a start opens: the one that joined last. An empty file
/// `current-3-NAME` says that the third choice was the folder NAME; without
/// one it is `default`. See doc/design/membership.md, "In the app".
String startProfile(Map<String, String> environment) {
  if (chosenProfile(environment) case final chosen?) return chosen;
  final all = profiles(environment);
  final choices = _choices(all);
  if (choices.isEmpty) return '$all/default';
  final last = choices.last;
  // Never an empty new profile beside the one that this should have named.
  if (last.folder == null || !Directory('$all/${last.folder}').existsSync()) {
    final before = choices.where((c) => c.folder != null && c != last);
    throw CoreFailure(
      'Lalia cannot tell which profile to open, because $all/${last.file} '
      'names none of the folders beside it. Nothing was changed. Rename that '
      'file to current-${(before.lastOrNull?.number ?? 0) + 1}-NAME, with the '
      'name of one of those folders.',
    );
  }
  return '$all/${last.folder}';
}

/// The next start opens [folder]. Making the file is one step: a crash leaves
/// the old choice or the new one, and nobody who reads can be in the way.
Future<void> chooseProfile(
  Map<String, String> environment,
  String folder,
) async {
  // Always so when the folder was chosen for this start.
  if (folder == startProfile(environment)) return;
  final all = profiles(environment);
  final number = (_choices(all).lastOrNull?.number ?? 0) + 1;
  await File('$all/current-$number-${folder.split('/').last}').create();
  if (startProfile(environment) != folder) {
    throw const CoreFailure(
      'Another sign-in on this computer was finished at the same moment, and '
      'Lalia opens that one from now on. Close this window and start Lalia '
      'again.',
    );
  }
  // The one before stays, for a start that lists the folder just now.
  for (final old in _choices(all).where((c) => c.number < number - 1)) {
    try {
      await File('$all/${old.file}').delete();
    } on FileSystemException {
      // It does not count.
    }
  }
}

/// Opens the profile in `LALIA_V2_PROFILE`, or the last one. Null means that
/// it has not joined a network yet, a [LostCore] that it has to join again.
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
    final (state, core) = await whenFree(
      profile,
      () => FrbCore.start(
        dataDir: profile,
        localOnly: env['LALIA_V2_LOCAL_ONLY'] == '1',
      ),
      waiting: (other) {
        if (other) onDraining?.call();
      },
    );
    final opened = state == StartStateDto.databaseLost
        ? LostCore(profile)
        : core;
    log.line(switch (opened) {
      null => 'not joined',
      LostCore() => 'database lost',
      _ => 'open',
    });
    if (core != null) _logRoutes(core, log);
    return opened;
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
