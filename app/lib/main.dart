import 'dart:async';
import 'dart:math';
import 'dart:ui' show AppExitType;

import 'package:flutter/material.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart' show ServicesBinding;

import 'core/core.dart';
import 'core/devices.dart';
import 'core/open_web.dart' if (dart.library.io) 'core/open_io.dart';
import 'core/preview_web.dart' if (dart.library.io) 'core/preview.dart';
import 'core/sign_in.dart';
import 'core/sign_in_web.dart' if (dart.library.io) 'core/sign_in_io.dart';
import 'ui/app.dart';
import 'ui/devices.dart';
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
    this.devices = devicesPort,
    this.open = openCore,
  });

  final Core? core;
  final SignInPort Function() port;
  final DevicesPort? Function(Core core) devices;

  /// Opens the profile that a start opens.
  final Future<Core?> Function() open;

  @override
  State<LaliaStart> createState() => _LaliaStartState();
}

class _LaliaStartState extends State<LaliaStart> {
  Store? _store;
  Devices? _devices;
  SignIn? _signIn;

  /// Whether there were chats before this sign-in.
  bool _again = false;

  @override
  void initState() {
    super.initState();
    _show(widget.core);
  }

  void _show(Core? core) {
    if (core is LostCore) {
      _again = false;
      _signIn = SignIn(widget.port(), onJoined: _open, first: core.reason);
    } else if (core == null) {
      _signIn = SignIn(widget.port(), onJoined: _open);
    } else {
      _signIn = null;
      _store = Store(
        core,
        clientId: newClientId(),
        preview: loadPreview,
        player: ChannelPlayerDevice(),
      )..addListener(_showDevices);
      _devices = switch (widget.devices(core)) {
        null => null,
        final port => Devices(port),
      };
    }
  }

  void _showDevices() {
    final view = _store!.state.core;
    _devices?.show(view.devices, view.localEndpoint, online: view.online);
  }

  Future<void> _closeDevices() async {
    final devices = _devices;
    _devices = null;
    await devices?.close();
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
    await _closeDevices();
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
    unawaited(_closeDevices());
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (_store case final store?) {
      return DevicesScope(
        devices: _devices,
        signIn: _signInAgain,
        child: LaliaApp(store: store, around: _around),
      );
    }
    if (_signIn case final signIn?) {
      return _plain(
        SignInScreen(signIn: signIn, onBack: _again ? _back : null),
      );
    }
    return _plain(const Scaffold(body: Center(child: Text('One moment…'))));
  }

  /// What has to be said about the devices stands above the chats.
  Widget _around(BuildContext context, Widget? child) => ListenableBuilder(
    listenable: _store!,
    child: child,
    builder: (context, child) => Column(
      children: [
        DevicesBar(store: _store!),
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
    body: Center(child: Text(waitsForOther, textAlign: TextAlign.center)),
  ),
);
