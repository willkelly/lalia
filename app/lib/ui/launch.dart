import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:url_launcher/url_launcher.dart';

Future<bool> launchExternal(Uri uri) async {
  if (!kIsWeb && defaultTargetPlatform == TargetPlatform.linux) {
    // The runner keeps its private IBus overrides out of the opened app.
    const launcher = MethodChannel('lalia/launch');
    return await launcher.invokeMethod<bool>('open', uri.toString()) ?? false;
  }
  return launchUrl(uri, mode: LaunchMode.externalApplication);
}
