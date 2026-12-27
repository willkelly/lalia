// Where the profiles are on each system. The workflow for the desktop apps runs
// this on all three, because Windows keeps a file that is open somewhere.
import 'dart:ffi';
import 'dart:io';

import 'package:ffi/ffi.dart';
import 'package:flutter/foundation.dart' show FlutterError, PlatformDispatcher;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/open_io.dart';

// The walk needs FILE_LIST_DIRECTORY. A handle that denies read sharing
// blocks it even when the test process can restore access rules.
Future<void> _hold(Directory folder, Future<void> Function() open) async {
  final kernel = DynamicLibrary.open('kernel32.dll');
  final create = kernel
      .lookupFunction<
        IntPtr Function(
          Pointer<Utf16>,
          Uint32,
          Uint32,
          Pointer<Void>,
          Uint32,
          Uint32,
          IntPtr,
        ),
        int Function(Pointer<Utf16>, int, int, Pointer<Void>, int, int, int)
      >('CreateFileW');
  final close = kernel
      .lookupFunction<Int32 Function(IntPtr), int Function(int)>('CloseHandle');
  const listDirectory = 1, openExisting = 3, backupSemantics = 0x02000000;
  final handle = using(
    (arena) => create(
      folder.path.toNativeUtf16(allocator: arena),
      listDirectory,
      0,
      nullptr,
      openExisting,
      backupSemantics,
      0,
    ),
  );
  expect(handle, isNot(-1));
  try {
    expect(
      folder.listSync,
      throwsA(
        isA<FileSystemException>().having(
          (e) => e.osError?.errorCode,
          'sharing violation',
          32,
        ),
      ),
    );
    await open();
  } finally {
    expect(close(handle), 1);
  }
}

void main() {
  test('the profiles are in the data folder of each system', () {
    const home = {'HOME': '/home/a', 'LOCALAPPDATA': r'C:\Users\a\Local'};
    const linux = '/home/a/.local/share/lalia-profiles';
    for (final (env, system, path) in [
      (home, 'windows', r'C:\Users\a\Local/lalia-profiles'),
      (home, 'macos', '/home/a/Library/Application Support/lalia-profiles'),
      (home, 'linux', linux),
      ({...home, 'XDG_DATA_HOME': '/d'}, 'linux', '/d/lalia-profiles'),
      ({...home, 'XDG_DATA_HOME': 'd'}, 'linux', linux),
    ]) {
      expect(profiles(env, system), path, reason: '$system $env');
    }
    for (final (env, system) in const [
      (<String, String>{}, 'windows'),
      ({'HOME': ''}, 'macos'),
      ({'HOME': ''}, 'linux'),
    ]) {
      expect(
        () => profiles(env, system),
        throwsA(isA<CoreFailure>()),
        reason: '$system $env',
      );
    }
  });

  final needsWindows = Platform.isWindows
      ? false
      : 'needs Windows profile permissions';
  test('Windows protects profiles before the log opens', () async {
    final tmp = Directory.systemTemp.createTempSync('lalia_profiles_');
    addTearDown(() => tmp.deleteSync(recursive: true));
    final parent = Directory('${tmp.path}\\data')..createSync();
    final view = Link('${tmp.path}\\view')..createSync(parent.path);
    final local = '${view.path}\\Local';
    final script = File(
      '../backend/api/tests/support/profile-rights.ps1',
    ).readAsStringSync();
    void rights(String entries) {
      final result = Process.runSync(
        'powershell.exe',
        ['-NoProfile', '-NonInteractive', '-Command', script],
        environment: {'LALIA_TEST_LOCAL': local, 'LALIA_TEST_ENTRIES': entries},
      );
      expect(result.exitCode, 0, reason: '$entries: ${result.stderr}');
    }

    rights('create');
    final env = {'LOCALAPPDATA': local, 'LALIA_V2_LOCAL_ONLY': '1'};
    final other = Directory('$local\\other')..createSync();
    final explicit = {'LALIA_V2_PROFILE': other.path};
    expect(startProfile({...env, ...explicit}), other.path);
    expect(startProfile(explicit), other.path);
    expect(other.listSync(), isEmpty);
    final all = '$local/lalia-profiles';
    expect(Directory(all).existsSync(), isFalse);
    rights('shared:other');

    final before = (FlutterError.onError, PlatformDispatcher.instance.onError);
    addTearDown(() {
      FlutterError.onError = before.$1;
      PlatformDispatcher.instance.onError = before.$2;
    });
    Future<void> opensWithWarning(String cause, String entries) async {
      expect(await openCore(environment: env), isNull, reason: cause);
      // Check what actually happened to the permissions independently of
      // the log. In particular, the blocked child must have stopped the
      // repair of the root, but not the repair of its sibling.
      rights(entries);
      final log = File('$all/default-log.txt').readAsStringSync();
      expect(log.contains(' app start '), isTrue, reason: '$cause: log start');
      expect(
        'could not restrict profile access'.allMatches(log),
        hasLength(1),
        reason: cause,
      );
      expect(log, isNot(contains('blocked')));
      expect(log, isNot(contains(local)));
    }

    expect(startProfile(env), '$all/default');
    expect(Directory(all).listSync(), isEmpty);
    rights('lalia-profiles');
    File('$all/nested/file').createSync(recursive: true);
    rights('lalia-profiles/nested;lalia-profiles/nested/file');
    Directory(all).deleteSync(recursive: true);
    final redirected = Link(all)..createSync(other.path);
    try {
      await opensWithWarning(
        'linked root',
        'shared:other;shared:other/default-log.txt',
      );
    } finally {
      redirected.deleteSync();
    }
    // Refuse the first entry in the directory's own enumeration order.
    File('$all/blocked-a/file').createSync(recursive: true);
    File('$all/blocked-b/file').createSync(recursive: true);
    final [blocked, next] = Directory(all).listSync();
    String name(FileSystemEntity dir) =>
        dir.uri.pathSegments.lastWhere((part) => part.isNotEmpty);
    final first = 'lalia-profiles/${name(blocked)}';
    final second = 'lalia-profiles/${name(next)}';
    final unchanged = 'shared:lalia-profiles;shared:$first;shared:$first/file';
    rights('$unchanged;shared:$second;shared:$second/file');
    await _hold(
      Directory(blocked.path),
      () => opensWithWarning(
        'blocked child',
        'shared:lalia-profiles;$second;$second/file',
      ),
    );
    rights(unchanged);
    final old = File('$all/default/backup-old/data')
      ..createSync(recursive: true);
    final link = Link('$all/elsewhere')..createSync(other.path);
    try {
      expect(startProfile(env), '$all/default');
      rights(
        'shared:other;lalia-profiles;$first;$first/file;'
        'lalia-profiles/default/backup-old/data',
      );
      expect(old.existsSync(), isTrue);
    } finally {
      link.deleteSync();
    }
    Directory('$all/second').createSync();
    await chooseProfile(env, '$all/second');
    rights(
      'lalia-profiles;lalia-profiles/default;lalia-profiles/default-log.txt;'
      'lalia-profiles/default/lalia.sqlite3.writer;lalia-profiles/current-1-second',
    );
  }, skip: needsWindows);

  test('only the default profiles directory becomes private', () {
    final home = Directory.systemTemp.createTempSync('lalia_profiles_');
    addTearDown(() => home.deleteSync(recursive: true));
    final env = {'HOME': home.path};
    final all = Directory(profiles(env));
    final outside = Directory('${home.path}/other')..createSync();
    void chmod(String mode, String path) {
      expect(Process.runSync('chmod', [mode, path]).exitCode, 0);
    }

    chmod('0755', outside.path);
    final chosen = '${outside.path}/mine';
    expect(startProfile({...env, 'LALIA_V2_PROFILE': chosen}), chosen);
    expect(outside.statSync().mode & 0x1ff, 0x1ed); // 0755
    expect(all.existsSync(), isFalse);

    expect(startProfile(env), '${all.path}/default');
    expect(all.statSync().mode & 0x1ff, 0x1c0); // 0700
    final log = File('${all.path}/default-log.txt')..writeAsStringSync('old');
    chmod('0644', log.path);
    chmod('0755', all.path);
    expect(startProfile(env), '${all.path}/default');
    expect(all.statSync().mode & 0x1ff, 0x1c0);
    expect(log.readAsStringSync(), 'old');
    expect(log.statSync().mode & 0x1ff, 0x1a4); // 0644
  }, skip: !Platform.isLinux);

  test('a failed mkdir does not stop profile selection', () {
    final home = Directory.systemTemp.createTempSync('lalia_profiles_');
    addTearDown(() => home.deleteSync(recursive: true));
    final data = File('${home.path}/data')..writeAsStringSync('old');
    final env = {'XDG_DATA_HOME': data.path};
    expect(startProfile(env), '${profiles(env)}/default');
    expect(data.readAsStringSync(), 'old');
  }, skip: !Platform.isLinux);

  group('a choice', () {
    late Map<String, String> env;
    late String all;
    setUp(() async {
      final tmp = await Directory.systemTemp.createTemp('lalia_profiles_');
      addTearDown(() => tmp.delete(recursive: true));
      env = {'HOME': tmp.path, 'LOCALAPPDATA': tmp.path};
      all = profiles(env);
      for (final name in ['default', 'ab12', 'cd34']) {
        await File('$all/$name/identity.cbor').create(recursive: true);
      }
      // Beside them lie a log and a folder that is not ours.
      await File('$all/default-log.txt').create();
      await File('$all/Other/identity.cbor').create(recursive: true);
    });

    List<String> choices() => [
      for (final entry in Directory(all).listSync())
        if (entry.uri.pathSegments.last case final name
            when name.startsWith('current'))
          name,
    ]..sort();

    test('is what the next start opens, and old ones go away', () async {
      final saved = savedProfiles(env);
      expect(saved, ['$all/ab12', '$all/cd34', '$all/default']);
      expect(startProfile(env), saved.last);
      for (final (folder, left) in [
        (saved[0], ['current-1-ab12']),
        (saved[1], ['current-1-ab12', 'current-2-cd34']),
        // The same again is no new choice.
        (saved[1], ['current-1-ab12', 'current-2-cd34']),
        (saved[2], ['current-2-cd34', 'current-3-default']),
        (saved[0], ['current-3-default', 'current-4-ab12']),
      ]) {
        await chooseProfile(env, folder);
        expect(startProfile(env), folder);
        expect(choices(), left);
      }
      expect(savedProfiles(env), saved);
    });

    test('works while another program has the old ones open', () async {
      await File('$all/current-1-ab12').create();
      await File('$all/current-2-cd34').create();
      final open = [
        for (final name in choices()) await File('$all/$name').open(),
      ];
      try {
        await chooseProfile(env, '$all/default');
        expect(startProfile(env), '$all/default');
        await chooseProfile(env, '$all/ab12');
        expect(startProfile(env), '$all/ab12');
      } finally {
        for (final file in open) {
          await file.close();
        }
      }
      // What Windows kept until now goes with the next choice.
      await chooseProfile(env, '$all/cd34');
      expect(choices(), ['current-4-ab12', 'current-5-cd34']);
    });

    test('counts by its number, not by its letters', () async {
      await File('$all/current-9-ab12').create();
      await File('$all/current-10-cd34').create();
      expect(startProfile(env), '$all/cd34');
    });

    test('that loses against one of the same moment says so', () async {
      // Both read the folder before either has made its file.
      final said = <String, String>{};
      Future<void> choose(String name) async {
        try {
          await chooseProfile(env, '$all/$name');
        } on CoreFailure catch (e) {
          said[name] = e.reason;
        }
      }

      await Future.wait([choose('ab12'), choose('cd34')]);
      expect(choices(), ['current-1-ab12', 'current-1-cd34']);
      expect(startProfile(env), '$all/cd34');
      expect(said['cd34'], isNull);
      // The first of the two may have looked before the other was there.
      expect(said['ab12'], anyOf(isNull, contains('at the same moment')));

      await File('$all/current-2-cd34').create();
      final late = chooseProfile(env, '$all/ab12');
      // At once, before the other one can look again.
      File('$all/current-3-default').createSync();
      await expectLater(
        late,
        throwsA(
          isA<CoreFailure>().having(
            (e) => e.reason,
            'reason',
            contains('same'),
          ),
        ),
      );
      expect(startProfile(env), '$all/default');
    });
  });
}
