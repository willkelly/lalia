import 'dart:async';
import 'dart:ffi';
import 'dart:io';
import 'dart:ui' show AppExitType;

import 'package:flutter/services.dart' show ServicesBinding;
import 'package:flutter/widgets.dart' show WidgetsBinding;

import 'app_log.dart';
import 'core.dart';
import 'devices.dart';
import 'drain.dart';
import 'frb/api.dart'
    show StartStateDto, isNewerProfile, isProfileInUse, logLine, waitForProfile;
import 'frb/api/updates.dart';
import 'frb_core.dart';
import 'locked.dart';
import 'private_files.dart' show ensurePrivateProfiles;
import 'protocol.dart';
import 'service.dart';
import 'sign_in.dart';
import 'version_mark.dart';
import 'version_notice.dart';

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
String startProfile(
  Map<String, String> environment, {
  void Function()? onAccessFailure,
}) {
  if (chosenProfile(environment) case final chosen?) return chosen;
  final all = profiles(environment);
  if (Platform.isLinux) ensurePrivateProfiles(Directory(all));
  if (Platform.isWindows &&
      !prepareWindowsProfiles(environment['LOCALAPPDATA']!)) {
    // A linked folder is a user choice. Only refuse if the log would
    // otherwise create the missing folder with public permissions.
    if (FileSystemEntity.typeSync(all, followLinks: false) ==
        FileSystemEntityType.notFound) {
      throw const CoreFailure('Could not create a private profiles folder.');
    }
    onAccessFailure?.call();
  }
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

// Like the backend writer, this log lasts across sign-ins.
AppLog? _appLog;
void logFilm(String numbers) => _appLog?.line('film: $numbers');

/// Opens the profile in `LALIA_V2_PROFILE`, or the last one. Null means that
/// it has not joined a network yet, a [LostCore] that it has to join again, a
/// [LockedCore] that the person has to decide first. With [goOn] they did.
Future<Core?> openCore({
  Map<String, String>? environment,
  void Function()? onDraining,
  bool goOn = false,
}) async {
  final env = environment ?? Platform.environment;
  AppLog? log;
  try {
    var accessFailed = false;
    final profile = startProfile(
      env,
      onAccessFailure: () => accessFailed = true,
    );
    log = AppLog(logPath(profile));
    if (accessFailed) log.line('could not restrict profile access');
    await ensureFrbInitialized();
    log.includeBackend();
    _appLog = log;
    final (state, core) = await whenFree(
      profile,
      () => FrbCore.start(
        dataDir: profile,
        localOnly: env['LALIA_V2_LOCAL_ONLY'] == '1',
        goOn: goOn,
      ),
      waiting: (other) {
        if (other) onDraining?.call();
      },
    );
    final opened = switch (state) {
      StartStateDto.open || StartStateDto.notJoined => core,
      StartStateDto.databaseLost => LostCore(profile),
      StartStateDto.databaseUnreadable => LockedCore(profile),
      StartStateDto.founderUnreadable => LockedCore(
        profile,
        damage: Damage.founder,
      ),
      StartStateDto.identityUnreadable => LockedCore(
        profile,
        damage: Damage.keys,
      ),
    };
    log.line(switch (opened) {
      null => 'not joined',
      LostCore() => 'database lost',
      LockedCore(:final damage) => '${damage.name} damaged',
      _ => 'open',
    });
    if (core == null) {
      unawaited(_worksHere(log));
    } else {
      _logRoutes(core, log);
    }
    return opened;
  } on CoreFailure catch (e) {
    log?.line('not opened: CoreFailure');
    return FailedCore(e.reason);
  } on Object catch (e) {
    // It says all, and nothing went wrong. Only the backend throws a String.
    if (e is String && isNewerProfile(message: e)) {
      log?.line('not opened: newer profile');
      return FailedCore(e, newerProfile: true);
    }
    log?.line('not opened: ${e.runtimeType}');
    return FailedCore('Could not start Lalia: $e');
  }
}

/// The person chose to go on without a damaged database.
Future<Core?> goOnWithoutIt() => openCore(goOn: true);

/// The profile has opened, or a person can sign in, and it can be seen.
Future<void> _worksHere(AppLog log) async {
  if (_versions case final versions?) {
    await WidgetsBinding.instance.waitUntilFirstFrameRasterized;
    versions.opened(log.line);
    if (!_judged.isCompleted) _judged.complete();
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
      if (last == null) unawaited(_worksHere(log));
      if (now != last) log.line(now);
      last = now;
    },
    onError: (Object error) => log.line('stream ${error.runtimeType}'),
    onDone: () => log.line('closed'),
  );
}

/// The app asks itself to close when the system asks it to end.
void onTerminate(Future<void> Function() close) {
  if (Platform.isLinux) {
    ProcessSignal.sigterm.watch().listen((_) => unawaited(onSystemExit(close)));
  }
}

// A fallback must put a failed version aside before looking for ready copies.
final _judged = Completer<void>();

Future<Updates?> _updates(FrbCore core) async {
  if (_versions != null) await _judged.future;
  return openUpdates(sessionId: core.opened.sessionId, service: signInService);
}

/// The same handle that receives the signed answers from Devices.
Future<Updates?>? updatesFor(Core core) =>
    core is FrbCore ? core.updates : null;

/// Report in order without delaying the roster or turning an update error
/// into a network failure.
Devices watchDevices(Core core, DevicesPort port) {
  if (core is! FrbCore) return Devices(port);
  final handle = core.updates ??= _updates(core);
  var reported = Future<void>.value();
  void report(Future<void> Function(Updates) send) {
    reported = reported
        .then((_) async {
          if (await handle case final updates?) await send(updates);
        })
        .catchError((Object _) {
          _appLog?.line('could not report the update check');
        });
  }

  return Devices(
    port,
    looking: (now) => report((u) => u.looking(now: now)),
    noRelease: (reached) => report((u) => u.noRelease(reached: reached)),
    offered: (bytes) => report((u) => u.answer(release: bytes)),
    removed: () => report((u) => u.removed()),
  );
}

/// Asks the engine for the ordinary close, which asks Lalia.
Future<void> askToClose() =>
    ServicesBinding.instance.exitApplication(AppExitType.cancelable);

/// The ordinary exit can be refused. Only what Lalia itself answers to it
/// counts, see [finishUpdate]: the engine of Windows says "cancel" here at
/// once, before it has asked.
Future<void> restartForUpdate(
  Core core, {
  Future<void> Function() askToClose = askToClose,
}) async {
  if (core is! Updating) return;
  final handle = await core.updates;
  if (handle == null || !await handle.restart()) return;
  core.restarting = handle;
  try {
    await askToClose();
  } on Object {
    await finishUpdate(core, leaving: false);
    rethrow;
  }
}

void updateMedia(Core core, bool busy) {
  if (core is FrbCore) {
    unawaited(core.updates?.then((u) => u?.busy(media: busy)));
  }
}

/// Every answer to an exit ends the click on "Restart now": [leaving], after
/// everything is saved, commits its choice, and a refusal forgets it.
Future<void> finishUpdate(Core core, {required bool leaving}) async {
  if (core is! Updating) return;
  final handle = core.restarting;
  core.restarting = null;
  try {
    await handle?.closed(accepted: leaving && !terminating);
  } on String catch (reason) {
    throw CoreFailure(reason);
  }
}

Future<void> closeWindow(Core core, Future<void> Function() hide) async {
  if (core case FrbCore(:final dataDir)) {
    return drainProfile(
      dataDir,
      save: core.save,
      hide: () async {
        await hide();
        logLine(text: 'closing');
      },
      close: (asked) => Future.any([core.close(), asked]),
    );
  }
  await core.close();
}

/// A line above the chats about the version, if there is something to say.
VersionNotice? noticeOfVersion(Core core) =>
    _versions?.notice(failed: endOf(core));

/// A newer version that did not start here, for the settings.
VersionNotice? versionPutAside() => _versions?.putAsideNotice();

String? get updatesOff {
  if (!Platform.isMacOS) return null;
  if (Platform.environment['LALIA_DRAG'] == '1') {
    return 'Drag Lalia into Applications first.';
  }
  if (Platform.environment['LALIA_UPDATES_OFF'] == '1') {
    return 'Updates are off in this run: Lalia could not read its versions.';
  }
  return null;
}

/// One for the whole run, because it judges once.
final _versions = VersionMarks.of(
  Platform.resolvedExecutable,
  Platform.environment,
);

/// What the app ends with if the profile of [core] never opened. The window has
/// said why, and for the starter that is no end in order: it opens the version
/// before, if there is one. That one could not open the profile of a newer
/// Lalia either, so such an end is in order.
int? endOf(Core core) => switch (core) {
  FailedCore(newerProfile: true) => 0,
  FailedCore(:final reason) => codeOf(reason),
  _ => null,
};

/// The window closes for good. `exit` would end Flutter's threads first.
void leaveApp(Core core) {
  if (endOf(core) case final code? when Platform.isLinux) _exit(code);
}

@Native<Void Function(Int)>(symbol: '_exit')
external void _exit(int code);

/// A core that never ran.  Its one event is the reason.
class FailedCore implements Core {
  FailedCore(this.reason, {this.newerProfile = false});

  final String reason;

  /// Whether a newer Lalia has used the profile.
  final bool newerProfile;

  @override
  Stream<Snapshot> get snapshots => Stream.error(reason);

  @override
  void send(Command command, int seq) {}

  @override
  Future<void> close() async {}
}
