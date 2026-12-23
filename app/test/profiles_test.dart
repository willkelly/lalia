// Where the profiles are on each system. The workflow for the desktop apps runs
// this on all three, because Windows does not replace an open file as Linux does.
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

  test(
    'a choice replaces the last one whole, while a start reads it',
    () async {
      final tmp = await Directory.systemTemp.createTemp('lalia_profiles_');
      addTearDown(() => tmp.delete(recursive: true));
      final env = {'HOME': tmp.path, 'LOCALAPPDATA': tmp.path};
      final all = profiles(env);
      for (final name in ['default', 'ab12', 'cd34']) {
        await File('$all/$name/identity.cbor').create(recursive: true);
      }
      // Beside them lie a log and a folder that is not ours.
      await File('$all/default-log.txt').create();
      await File('$all/Other/identity.cbor').create(recursive: true);
      final saved = savedProfiles(env);
      expect(saved, ['$all/ab12', '$all/cd34', '$all/default']);
      expect(startProfile(env), saved.last);

      await chooseProfile(env, saved[0]);
      expect(startProfile(env), saved[0]);
      final reading = await File('$all/current').open();
      try {
        await chooseProfile(env, saved[1]);
        expect(startProfile(env), saved[1]);
      } finally {
        await reading.close();
      }
      expect(File('$all/current').readAsStringSync(), 'cd34\n');
      expect(File('$all/current.new').existsSync(), isFalse);
    },
  );
}
