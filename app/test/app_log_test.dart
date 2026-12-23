// The log is made to be sent to someone else, so it may never quote what a
// person wrote.
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/app_log.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/open_io.dart';

void main() {
  late Directory dir;
  setUp(() => dir = Directory.systemTemp.createTempSync('lalia-log-'));
  tearDown(() => dir.deleteSync(recursive: true));

  test('an error leaves its type and place, but not its words', () {
    final before = (FlutterError.onError, PlatformDispatcher.instance.onError);
    addTearDown(() {
      FlutterError.onError = before.$1;
      PlatformDispatcher.instance.onError = before.$2;
    });
    FlutterError.onError = null;
    final log = AppLog(logPath('${dir.path}/new/profile'));
    log.line('open');
    const words = 'meet me at six';
    FlutterError.onError!(
      FlutterErrorDetails(
        exception: StateError(words),
        stack: StackTrace.current,
      ),
    );
    PlatformDispatcher.instance.onError!(
      const FormatException(words, words),
      StackTrace.empty,
    );
    final text = File('${dir.path}/new/profile-log.txt').readAsStringSync();
    expect(text.split('\n'), hasLength(5));
    expect(text, contains(' app start local ${Platform.operatingSystem} '));
    expect(text, contains(' app open\n'));
    expect(text, contains('error StateError'));
    expect(text, contains('app_log_test.dart'));
    expect(text, contains('error FormatException'));
    expect(text, isNot(contains(words)));
  });

  test('a place that cannot hold a log does not stop the app', () {
    File('${dir.path}/file').createSync();
    AppLog('${dir.path}/file/log.txt')
      ..includeBackend()
      ..line('open');
  });

  test('a plain start finds the data folder of each system', () {
    const home = {'HOME': '/home/a', 'LOCALAPPDATA': r'C:\Users\a\Local'};
    const linux = '/home/a/.local/share/lalia-profiles/default';
    for (final (env, system, path) in [
      (home, 'windows', r'C:\Users\a\Local\Lalia\profile'),
      (home, 'macos', '/home/a/Library/Application Support/Lalia/profile'),
      (home, 'linux', linux),
      ({...home, 'XDG_DATA_HOME': '/d'}, 'linux', '/d/lalia-profiles/default'),
      ({...home, 'XDG_DATA_HOME': 'd'}, 'linux', linux),
    ]) {
      expect(defaultProfile(env, system), path, reason: '$system $env');
    }
    for (final (env, system) in const [
      (<String, String>{}, 'windows'),
      ({'HOME': ''}, 'macos'),
      ({'HOME': ''}, 'linux'),
    ]) {
      expect(
        () => defaultProfile(env, system),
        throwsA(isA<CoreFailure>()),
        reason: '$system $env',
      );
    }
  });
}
