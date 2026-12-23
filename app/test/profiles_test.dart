// Where the profiles are on each system. The workflow for the desktop apps runs
// this on all three, because Windows keeps a file that is open somewhere.
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/open_io.dart';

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
