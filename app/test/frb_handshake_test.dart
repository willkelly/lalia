import 'dart:io';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb/frb_generated.dart';

import 'support/hegel.dart';

String _findApiLibrary() {
  final envPath = Platform.environment['LALIA_API_LIB'];
  if (envPath != null && File(envPath).existsSync()) {
    return envPath;
  }
  final candidates = [
    '../target/debug/liblalia_api.so',
    '../target/release/liblalia_api.so',
    'target/debug/liblalia_api.so',
  ];
  for (final path in candidates) {
    final file = File(path);
    if (file.existsSync()) {
      return file.absolute.path;
    }
  }
  throw StateError(
    'liblalia_api.so not found; run `cargo build -p lalia-api` first.',
  );
}

void main() {
  setUpAll(() async {
    await RustLib.init(
      externalLibrary: ExternalLibrary.open(_findApiLibrary()),
    );
  });

  property('FRB handshakePing round-trips arbitrary UTF-8 strings in-process', (
    TestCase tc,
  ) {
    final msg = tc.draw(text(maxSize: 64));
    expect(handshakePing(message: msg), equals('lalia-v2: $msg'));
  });
}
