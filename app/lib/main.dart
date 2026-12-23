import 'dart:async';
import 'dart:math';
import 'dart:ui' show AppExitType;

import 'package:flutter/material.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart' show ServicesBinding;

import 'core/core.dart';
import 'core/open_web.dart' if (dart.library.io) 'core/open_io.dart';
import 'core/preview_web.dart' if (dart.library.io) 'core/preview.dart';
import 'core/sign_in.dart';
import 'core/sign_in_web.dart' if (dart.library.io) 'core/sign_in_io.dart';
import 'ui/app.dart';
import 'ui/key_fence.dart';
import 'ui/licenses.dart';
import 'ui/player_channel.dart';
import 'ui/private_fonts.dart';
import 'ui/sign_in_screen.dart';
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
  runApp(
    firstScreen(await openCore(onDraining: () => runApp(waitingScreen()))),
  );
}

/// What a start shows: the chats, or the way into a network.
Widget firstScreen(Core? core) => LaliaStart(core);

/// Goes between signing in and the chats. Only one of them has a profile open.
class LaliaStart extends StatefulWidget {
  const LaliaStart(
    this.core, {
    super.key,
    this.port = signInPort,
    this.open = openCore,
  });

  final Core? core;
  final SignInPort Function() port;

  /// Opens the profile that a start opens.
  final Future<Core?> Function() open;

  @override
  State<LaliaStart> createState() => _LaliaStartState();
}

class _LaliaStartState extends State<LaliaStart> {
  Store? _store;
  SignIn? _signIn;

  /// Whether there were chats before this sign-in.
  bool _again = false;

  @override
  void initState() {
    super.initState();
    _show(widget.core);
  }

  void _show(Core? core) {
    if (core == null) {
      _signIn = SignIn(widget.port(), onJoined: (core) => _open(core));
    } else {
      _signIn = null;
      _store = Store(
        core,
        clientId: newClientId(),
        preview: loadPreview,
        player: ChannelPlayerDevice(),
      );
    }
  }

  Future<void> _open(Core? core) async {
    if (!mounted) {
      await core?.close();
      return;
    }
    setState(() => _show(core));
  }

  /// The profile closes first, since signing in may need its folder.
  Future<void> _signInAgain() async {
    final old = _store!;
    setState(() => _store = null);
    old.dispose();
    await old.core.close();
    _again = true;
    await _open(null);
  }

  Future<void> _back() async {
    final signIn = _signIn!;
    setState(() => _signIn = null);
    await signIn.close();
    await _open(await widget.open());
  }

  @override
  void dispose() {
    if (_signIn case final signIn?) unawaited(signIn.close());
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (_store case final store?) {
      return LaliaApp(store: store, around: _around);
    }
    if (_signIn case final signIn?) {
      return _plain(
        SignInScreen(signIn: signIn, onBack: _again ? _back : null),
      );
    }
    return _plain(const Scaffold(body: Center(child: Text('One moment…'))));
  }

  /// A device that is not in the network any more says so, with the way back.
  Widget _around(BuildContext context, Widget? child) => ListenableBuilder(
    listenable: _store!,
    child: child,
    builder: (context, child) => Column(
      children: [
        if (_store?.state.core.networkReadOnly case final reason?)
          Material(
            color: Lalia.panelRaised,
            child: SafeArea(
              bottom: false,
              child: Padding(
                padding: const EdgeInsets.all(Lalia.gap),
                child: Wrap(
                  alignment: WrapAlignment.center,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  spacing: Lalia.pad,
                  children: [
                    Text(reason),
                    FilledButton(
                      onPressed: _signInAgain,
                      child: const Text('Sign in again'),
                    ),
                  ],
                ),
              ),
            ),
          ),
        Expanded(child: child!),
      ],
    ),
  );
}

Widget _plain(Widget screen) => MaterialApp(
  title: 'Lalia',
  debugShowCheckedModeBanner: false,
  theme: Lalia.theme(),
  home: screen,
);

/// What a start shows while another Lalia still has the profile.
Widget waitingScreen() => _plain(
  const Scaffold(
    body: Center(
      child: Text(
        'This profile is open in another Lalia window.\n'
        'It opens here as soon as that one has closed.',
        textAlign: TextAlign.center,
      ),
    ),
  ),
);
