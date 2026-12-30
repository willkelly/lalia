import 'dart:async';
import 'dart:io' show Platform;
import 'dart:math' show Random;

import 'package:flutter_test/flutter_test.dart'
    show Timeout, printOnFailure, test;
import 'package:hegeltest_flutter/hegeltest_flutter.dart';

// Every Hegel run goes through these two functions, so that there is one
// place to change how properties are run.

/// The engine's own complaint that inputs come slowly reads the wall
/// clock, so on a busy machine it fails properties that hold.  A widget
/// property pumps a window for every input and is slow by nature.
const _suppressed = {HealthCheck.tooSlow};

/// A property test: [body] must hold for every input it draws.
void property(
  String description,
  FutureOr<void> Function(TestCase tc) body, {
  int? testCases,
  Object? skip,
}) => test(
  description,
  () => checkProperty(body, testCases: testCases, databaseKey: description),
  // Keep hegelFlutterTest's allowance for a whole property.
  timeout: const Timeout(Duration(minutes: 10)),
  skip: skip,
);

/// Runs [body] as a property from inside another test, such as a widget
/// test that needs its tester.
Future<void> checkProperty(
  FutureOr<void> Function(TestCase tc) body, {
  int? testCases,
  int? seed,
  String? databaseKey,
}) {
  // The test can fail after the last draw, e.g. when checking coverage.
  // Attach the seed to the enclosing test before running any cases.
  final given = Platform.environment['HEGEL_SEED'];
  final chosen =
      seed ??
      (given == null || given.isEmpty
          ? Random().nextInt(1 << 31)
          : int.parse(given));
  printOnFailure('HEGEL_SEED=$chosen');
  return HegelRunner().run(
    body,
    testCases: testCases,
    seed: chosen,
    databaseKey: databaseKey,
    suppressHealthChecks: _suppressed,
  );
}

// Build visible names without filtering through the validator under test.
// Include combining marks, supplementary characters and URI punctuation.
final pathComponents = lists(
  oneOf([
    text(minSize: 1, maxSize: 4, minCodepoint: 0x4e00, maxCodepoint: 0x9fff),
    text(minSize: 1, maxSize: 4, minCodepoint: 0x410, maxCodepoint: 0x44f),
    sampled(const ['été', 'e\u0301', 'תמונה', 'صورة', '📷', ' #1?', '100% ']),
  ]),
  minSize: 1,
  maxSize: 4,
).map((parts) => parts.join());

List<String> invalidRelativePaths(TestCase tc) {
  final name = tc.draw(pathComponents);
  final control = tc.draw(
    sampled(const ['\x00', '\t', '\x1f', '\x7f', '\x85']),
  );
  final bidi = tc.draw(sampled(const ['\u061c', '\u200f', '\u202e', '\u2066']));
  return [
    '$name${control}x',
    '$name${bidi}x',
    '$name\nx',
    '$name/../x',
    '/$name',
    '$name//x',
  ];
}
