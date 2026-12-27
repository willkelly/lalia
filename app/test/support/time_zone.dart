import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/desktop_files.dart';

final zonePlatforms = TargetPlatformVariant({
  TargetPlatform.windows,
  TargetPlatform.macOS,
});

Future<void> signalZone(WidgetTester t) =>
    t.binding.defaultBinaryMessenger.handlePlatformMessage(
      desktopPaths.name,
      desktopPaths.codec.encodeMethodCall(const MethodCall('timeZoneChanged')),
      null,
    );
