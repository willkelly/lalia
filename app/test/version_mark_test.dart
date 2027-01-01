import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/version_mark.dart';
import 'package:lalia/ui/version_setting.dart';

void main() {
  late Directory top;
  late Directory versions;
  final program = switch (Platform.operatingSystem) {
    'macos' => 'Lalia.app/Contents/MacOS/Lalia',
    'windows' => 'lalia.exe',
    _ => 'start.sh',
  };
  final said = <String>[];
  File file(String name) => File.fromUri(versions.uri.resolve(name));
  setUp(() {
    top = Directory.systemTemp.createTempSync('lalia-mark-');
    versions = Directory.fromUri(top.uri.resolve('versions'));
    said.clear();
    for (final version in [7, 8]) {
      file('$version/$program').createSync(recursive: true);
      if (Platform.isWindows) {
        file('$version/lalia-release-number').writeAsStringSync('$version\n');
      }
      if (Platform.isMacOS) {
        file('$version/Lalia.app/Contents/Resources/lalia-release-number')
          ..createSync(recursive: true)
          ..writeAsStringSync('$version\n');
      }
    }
    file('8.chosen').createSync();
  });
  tearDown(() => top.deleteSync(recursive: true));

  VersionMarks seven([String? before, String? older]) =>
      VersionMarks.of(file('7/$program').path, {
        if (Platform.isMacOS) 'LALIA_VERSIONS': versions.path,
        'LALIA_FAILED': ?before,
        'LALIA_OLDER': ?older,
      })!;

  List<String> marks() => [
    for (final entry in versions.listSync())
      if (entry is! Directory) entry.uri.pathSegments.last,
  ]..sort();

  test('the first good run of a version leaves its mark once', () {
    seven().opened(said.add);
    expect(marks(), ['7.opened', '8.chosen']);
    expect(said, ['first run of this version went well']);
    seven().opened(said.add);
    expect(said, hasLength(1));
    if (Platform.isWindows) {
      final app = Directory.fromUri(top.uri.resolve('app'));
      File.fromUri(top.uri.resolve(program)).createSync();
      file('8/lalia-release-number').writeAsStringSync('7\n');
      expect(VersionMarks.of(file('8/$program').path, {}), isNull);
      file('8/lalia-release-number').writeAsStringSync('8\n');
      file('8/$program').parent.renameSync(app.path);
      final exe = File.fromUri(app.uri.resolve(program));
      file('8.chosen').renameSync(file('8.failed').path);
      expect(seven().putAsideNotice()?.number, 8);
      final running = VersionMarks.of(exe.path, {})!;
      running.opened(said.add);
      expect(file('8.opened').existsSync(), isTrue);
      expect(file('app.opened').existsSync(), isFalse);
    }
  });

  test('a program that lies elsewhere has no marks', () {
    if (Platform.isMacOS) {
      expect(VersionMarks.of(file('7/$program').path, {}), isNull);
    }
    for (final place in ['x/$program', '9/$program']) {
      expect(VersionMarks.of(file(place).path, {}), isNull);
    }
  });

  test('a newer version is at fault only when this one opens', () {
    expect(seven('8:1').notice(failed: 1), isNull);
    expect(marks(), ['8.chosen']);
    for (var twice = 0; twice < 2; twice++) {
      seven('8:1').opened(said.add);
      expect(marks(), ['7.opened', '8.failed']);
    }
    final line = seven('8:1').notice()!;
    expect(line.text, contains('Version 8 did not start here.'));
    expect(line.choice, 'Try again');
    expect(line.choose!(), contains('tries version 8 again'));
    expect(marks(), ['7.opened', '8.chosen']);
  });

  test('opening the profile again in the same run judges nothing again', () {
    final run = seven('8:1');
    final line = run.notice()!;
    run.opened(said.add);
    line.choose!();
    run.opened(said.add);
    expect(marks(), ['7.opened', '8.chosen']);
    expect(run.notice(), isNull);
  });

  test('several that failed are all put aside, and only newer ones', () {
    file('9.chosen').createSync();
    file('6.chosen').createSync();
    seven('9:139 8:1 6:1').opened(said.add);
    expect(marks(), ['6.chosen', '7.opened', '8.failed', '9.failed']);
    expect(seven('9:139 8:1').notice()!.text, contains('Version 9 did'));
  });

  test('a newer version that has opened since is not at fault', () {
    file('8.opened').createSync();
    seven('8:1').opened(said.add);
    expect(marks(), ['7.opened', '8.chosen', '8.opened']);
  });

  for (final (code, why) in [(137, 'killed'), (75, 'kept from opening')]) {
    test('a newer version that was $why is tried again, or not', () {
      seven('8:$code').opened(said.add);
      expect(marks(), ['7.opened', '8.chosen']);
      final line = seven('8:$code').notice()!;
      expect(line.text, contains('could not open yet'));
      expect(line.choice, 'Not again');
      expect(line.choose!(), contains('stays at this version'));
      expect(marks(), ['7.opened', '8.failed']);
      // Unpacked again by hand, it is wanted again and can fail again.
      file('8.chosen').createSync();
      seven('8:1').opened(said.add);
      expect(marks(), ['7.opened', '8.failed']);
    });
  }

  testWidgets('the settings offer the highest one that was put aside', (
    tester,
  ) async {
    for (final name in ['9/$program', '9.failed', '10.failed', '6.failed']) {
      file(name).createSync(recursive: true);
    }
    file('8.failed').createSync(); // It is chosen again as well.
    await tester.pumpWidget(
      MaterialApp(
        home: Material(child: VersionSetting(find: seven().putAsideNotice)),
      ),
    );
    expect(find.text('Version 9 did not start here.'), findsOneWidget);
    await tester.tap(find.text('Try again'));
    await tester.pump();
    expect(find.textContaining('tries version 9 again'), findsOneWidget);
    expect(find.text('Try again'), findsNothing);
    expect(marks(), contains('9.chosen'));
    expect(seven().putAsideNotice(), isNull);
  });

  test('a version that cannot open says what comes next', () {
    final line = seven(null, '1').notice(failed: 1)!;
    expect(line.text, contains('the version before opens'));
    expect(line.choose, isNull);
    expect(seven(null, '1').notice(), isNull);
    expect(seven().notice(failed: 1), isNull);
    // An end in order: nothing opens after it.
    expect(seven('8:1', '1').notice(failed: 0), isNull);
  });

  test('a mark that cannot be written does not stop the app', () {
    // Nobody can write here, not even root: the name leads into a file.
    Link(file('7.opened').path).createSync(file('7/$program/x').path);
    seven('8:1').opened(said.add);
    expect(said, [startsWith('versions not marked ')]);
  });

  test('a reason outside of the version asks for another try', () {
    for (final code in [39, 112]) {
      final reason = 'Not enough space (os error $code)';
      expect(codeOf(reason, windows: true), tryAgainCode);
      expect(codeOf(reason, windows: false), 1);
    }
    for (final reason in [
      'Could not start Lalia: No space left on device (os error 28)',
      'Permission denied (os error 13)',
      'Access is denied. (os error 5)',
      'database or disk is full',
      'attempt to write a readonly database',
      DiskFull.message,
      DiskIoFailure.message,
    ]) {
      expect(codeOf(reason), tryAgainCode, reason: reason);
    }
    for (final reason in [
      'File exists (os error 17)',
      'damaged identity',
      EarlierTrial.message,
    ]) {
      expect(codeOf(reason), 1, reason: reason);
    }
  });
}
