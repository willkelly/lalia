import 'dart:async';
import 'dart:math';
import 'dart:ui' show AppExitType;

import 'package:flutter/material.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart' show ServicesBinding;

import 'core/core.dart';
import 'core/open_web.dart' if (dart.library.io) 'core/open_io.dart';
import 'core/preview_web.dart' if (dart.library.io) 'core/preview.dart';
import 'ui/app.dart';
import 'ui/key_fence.dart';
import 'ui/licenses.dart';
import 'ui/player_channel.dart';
import 'ui/private_fonts.dart';
import 'ui/store.dart';
import 'ui/theme.dart';

/// Build with `--dart-define=LALIA_SEMANTICS=true` to keep the semantics
/// tree on from the start, which browser-driven UI tests rely on.
const bool forceSemantics = bool.fromEnvironment('LALIA_SEMANTICS');

/// A fresh prefix for this run's message and operation ids.
String newClientId() {
  final r = Random.secure();
  return [
    for (var i = 0; i < 8; i++)
      r.nextInt(256).toRadixString(16).padLeft(2, '0'),
  ].join();
}

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await loadPrivateFonts();
  registerFontLicenses();
  answerKeyFence();
  onTerminate(
    () => unawaited(
      ServicesBinding.instance.exitApplication(AppExitType.cancelable),
    ),
  );
  if (forceSemantics) SemanticsBinding.instance.ensureSemantics();
  runApp(firstScreen(await openCore(onDraining: _waiting)));
}

/// What a start shows: the chats, or that there is no network yet.
Widget firstScreen(Core? core) => core == null
    ? _plain(const NotJoined())
    : LaliaApp(
        store: Store(
          core,
          clientId: newClientId(),
          preview: loadPreview,
          player: ChannelPlayerDevice(),
        ),
      );

/// The start of a profile that has not joined a network.
class NotJoined extends StatelessWidget {
  const NotJoined({super.key});

  @override
  Widget build(BuildContext context) => const Scaffold(
    body: Center(
      child: Padding(
        padding: EdgeInsets.all(24),
        child: Text(
          'You are not in a network yet.\n'
          'This version of Lalia cannot join one by itself.',
          textAlign: TextAlign.center,
        ),
      ),
    ),
  );
}

Widget _plain(Widget screen) => MaterialApp(
  title: 'Lalia',
  debugShowCheckedModeBanner: false,
  theme: Lalia.theme(),
  home: screen,
);

void _waiting() => runApp(
  _plain(
    const Scaffold(
      body: Center(
        child: Text(
          'This profile is open in another Lalia window.\n'
          'It opens here as soon as that one has closed.',
          textAlign: TextAlign.center,
        ),
      ),
    ),
  ),
);
