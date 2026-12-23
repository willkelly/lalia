import 'dart:async';
import 'dart:math';
import 'dart:ui' show AppExitType;

import 'package:flutter/material.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart' show ServicesBinding;

import 'core/core.dart';
import 'core/network_pairing.dart';
import 'core/open_web.dart' if (dart.library.io) 'core/open_io.dart';
import 'core/preview_web.dart' if (dart.library.io) 'core/preview.dart';
import 'core/setup.dart';
import 'ui/app.dart';
import 'ui/desktop_files.dart' show desktopPaths;
import 'ui/friend_networks.dart';
import 'ui/key_fence.dart';
import 'ui/licenses.dart';
import 'ui/network_pairing_screen.dart';
import 'ui/player_channel.dart';
import 'ui/private_fonts.dart';
import 'ui/setup_screen.dart';
import 'ui/store.dart';
import 'ui/theme.dart';
import 'ui/voice_channel.dart';

const _voice = ChannelVoiceRunner();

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

Future<void> main(List<String> arguments) async {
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
  try {
    if (arguments.contains('--offline-demo')) {
      _chat(await openDemo(), demo: true);
      return;
    }
    if (await openPairing(voice: _voice, onDraining: _waiting)
        case final pairing?) {
      _setup(pairing, _chat);
      return;
    }
    if (await openDefaultNetwork(voice: _voice, onDraining: _waiting)
        case final pairing?) {
      await launchDefaultNetwork(pairing);
      return;
    }
  } on CoreFailure catch (error) {
    _show(Scaffold(body: Center(child: Text(error.reason))));
    return;
  }
  await _open();
}

Future<void> launchDefaultNetwork(
  NetworkPairing pairing, {
  Future<Core> Function() demo = openDemo,
}) async {
  if (pairing.initial == PairProfile.installed) {
    _chat(await pairing.openChat());
    return;
  }
  _setup(pairing, _chat, onDemo: () async => _chat(await demo(), demo: true));
}

void _setup(
  NetworkPairing pairing,
  ValueChanged<Core> ready, {
  Future<void> Function()? onDemo,
  bool openFailed = false,
  bool showAlerts = false,
}) => _show(
  NetworkPairingScreen(
    key: ObjectKey(pairing),
    pairing: pairing,
    onReady: ready,
    onDemo: onDemo,
    openFailed: openFailed,
    showAlerts: showAlerts,
    onNewFolder: () async {
      final path = await desktopPaths.invokeMethod<String>('folder');
      if (path == null) return;
      final fresh = await recoveryFolder(
        pairing.profile,
        path,
        held: false,
        voice: _voice,
      );
      _setup(fresh, ready, onDemo: onDemo);
    },
  ),
);

void _show(Widget screen) => runApp(
  MaterialApp(
    title: 'Lalia',
    debugShowCheckedModeBanner: false,
    theme: Lalia.theme(),
    home: screen,
  ),
);

Store _store(Core core, {bool demo = false}) => Store(
  core,
  clientId: newClientId(),
  preview: demo ? null : loadPreview,
  player: ChannelPlayerDevice(),
);

void _chat(Core core, {bool demo = false}) =>
    _showChat(_store(core, demo: demo), {}, demo: demo);

void _showChat(
  Store store,
  Set<FriendProfile> remembered, {
  bool demo = false,
}) {
  final core = store.core;
  final pairing = pairingForChat(core, voice: _voice);
  void resume(Core core) => _showChat(_store(core), remembered);
  runApp(
    LaliaApp(
      demo: demo,
      onRecoveryFolder: pairing == null
          ? null
          : (path) async {
              final held = store.state.core.recoveryHold;
              final fresh = await recoveryFolder(
                pairing.profile,
                path,
                held: held,
                voice: _voice,
              );
              if (await store.requestExit(forSetup: true, keepHeld: held)) {
                _setup(fresh, resume);
              }
            },
      networks: switch (pairing) {
        FriendProfiles profiles => FriendNetworks(
          profiles,
          remembered,
          _store,
          (next) => _showChat(next, remembered),
          folders: friendFolders,
        ),
        _ => null,
      },
      onReconnectVoice: pairing == null
          ? null
          : () async {
              try {
                resume(await pairing.openChat());
              } on CoreFailure {
                _setup(pairing, resume, openFailed: true);
              }
            },
      onOpenSetup: pairing == null
          ? null
          : ({required bool showAlerts}) =>
                _setup(pairing, resume, showAlerts: showAlerts),
      store: store,
    ),
  );
}

void _waiting() => _show(
  const Scaffold(body: Center(child: Text('Closing previous session…'))),
);

Future<void> _open() async {
  final core = await openCore(voice: _voice, onDraining: _waiting);
  if (core case SetupCapable(setup: final connection?)) {
    _show(
      SetupScreen(
        key: ObjectKey(connection),
        connection: connection,
        onReady: () => _chat(core),
        onRestart: _open,
      ),
    );
  } else {
    _chat(core);
  }
}
