import 'dart:async';
import 'dart:math';
import 'dart:ui' show AppExitType;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart' show ServicesBinding;

import 'core/core.dart';
import 'core/devices.dart';
import 'core/locked.dart';
import 'core/open_io.dart';
import 'core/sign_in.dart';
import 'core/sign_in_io.dart';
import 'core/version_notice.dart';
import 'ui/app.dart';
import 'ui/channel_choices.dart';
import 'ui/desktop_media.dart';
import 'ui/devices.dart';
import 'ui/key_fence.dart';
import 'ui/licenses.dart';
import 'ui/locked_screen.dart';
import 'ui/model.dart' show Unsent;
import 'ui/player_channel.dart';
import 'ui/private_fonts.dart';
import 'ui/sign_in_screen.dart';
import 'ui/store.dart';
import 'ui/updates.dart';
import 'ui/theme.dart';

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
    () => ServicesBinding.instance.exitApplication(AppExitType.cancelable),
  );
  final core = await openCore(onDraining: () => runApp(waitingScreen()));
  runApp(await firstScreen(core));
}

/// What a start shows: the chats, or the way into a network.
Future<Widget> firstScreen(Core? core) async =>
    LaliaStart(core, choices: await NodeChoices.open(core));

/// Goes between signing in and the chats. Only one of them has a profile open.
class LaliaStart extends StatefulWidget {
  const LaliaStart(
    this.core, {
    super.key,
    this.choices,
    this.port = signInPort,
    this.devices = devicesPort,
    this.open = openCore,
    this.goOn = goOnWithoutIt,
  });

  final Core? core;
  final NodeChoices? choices;
  final SignInPort Function() port;
  final DevicesPort? Function(Core core) devices;

  /// Opens the profile that a start opens.
  final Future<Core?> Function() open;

  /// The same after the person gave up its damaged database.
  final Future<Core?> Function() goOn;

  @override
  State<LaliaStart> createState() => _LaliaStartState();
}

class _LaliaStartState extends State<LaliaStart> {
  Store? _store;
  Devices? _devices;
  bool _usingMedia = false;
  SignIn? _signIn;
  LockedCore? _locked;

  /// What was in the text boxes when the chats went from the screen.
  List<Unsent> _unsent = const [];

  /// Why the question can lead nowhere now.
  String? _notClosed;

  /// The end of the core that had the chats open.
  Future<void> _closed = Future.value();

  /// About the version. It stays until the person closes it.
  VersionNotice? _notice;
  final _noticeScroll = ScrollController();

  /// Whether there were chats before this sign-in.
  bool _again = false;

  @override
  void initState() {
    super.initState();
    _show(widget.core, widget.choices);
  }

  void _show(Core? core, NodeChoices? choices) {
    _locked = null;
    if (core is LockedCore) {
      _signIn = null;
      _locked = core;
    } else if (core is LostCore) {
      _again = false;
      _signIn = SignIn(widget.port(), onJoined: _open, first: core.reason);
    } else if (core == null) {
      _signIn = SignIn(widget.port(), onJoined: _open);
    } else {
      _signIn = null;
      _notice ??= noticeOfVersion(core);
      _store = Store(
        core,
        clientId: newClientId(),
        openingChoices: choices,
        player: DesktopMedia.current.films
            ? ChannelPlayerDevice(log: logFilm)
            : null,
        filmLog: logFilm,
      )..addListener(_showDevices);
      _usingMedia = false;
      _devices = switch (widget.devices(core)) {
        null => null,
        final port => watchDevices(core, port),
      };
    }
  }

  void _showDevices() {
    if (_store!.locked != null) {
      // Not while the store still tells everybody else.
      scheduleMicrotask(_lock);
      return;
    }
    if (_usingMedia != _store!.usingMedia) {
      _usingMedia = _store!.usingMedia;
      updateMedia(_store!.core, _usingMedia);
    }
    final view = _store!.state.core;
    _devices?.show(
      view.devices,
      view.localEndpoint,
      online: view.online,
      relayRefusals: view.relayRefusals,
    );
  }

  Future<void> _closeDevices() async {
    final devices = _devices;
    _devices = null;
    await devices?.close();
  }

  Future<void> _open(Core? core) async {
    final choices = await NodeChoices.open(core);
    if (!mounted) {
      await core?.close();
      return;
    }
    setState(() => _show(core, choices));
  }

  /// The database turned out to be damaged. The question comes at once.
  void _lock() {
    final old = _store;
    if (!mounted || old == null) return;
    setState(() {
      _store = null;
      _locked = old.locked;
      _unsent = old.unsent;
    });
    old.dispose();
    _closed = () async {
      await _closeDevices();
      await old.core.close();
    }()..ignore();
  }

  /// Goes on from the question, when nobody has the files open any more: only
  /// then can they be moved.
  Future<void> _decided(Future<Core?> Function() next) async {
    final locked = _locked;
    setState(() => _locked = null);
    try {
      await _closed;
    } on Object catch (e) {
      if (!mounted) return;
      setState(() {
        _locked = locked;
        _notClosed =
            'Lalia could not close the damaged database: $e\n\n'
            'Nothing was changed. Close this window and open Lalia again to '
            'choose once more.';
      });
      return;
    }
    await _open(await next());
  }

  /// The profile closes first, since signing in may need its folder.
  Future<void> _signInAgain() async {
    final old = _store!;
    await leaveChats(
      old,
      signInAgain,
      () => unawaited(_toSignIn(old.core)),
      restart: 'Restart Lalia to sign in again.',
    );
  }

  Future<void> _toSignIn(Core left) async {
    setState(() => _store = null);
    await _closeDevices();
    // One that stopped by itself is not closed yet.
    await left.close();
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
    _noticeScroll.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (_store case final store?) {
      return DevicesScope(
        devices: _devices,
        signIn: _signInAgain,
        child: UpdateWindow(
          key: ObjectKey(store),
          handle: updatesFor(store.core),
          restart: () => restartForUpdate(store.core),
          child: LaliaApp(store: store, around: _around),
        ),
      );
    }
    if (_signIn case final signIn?) {
      return _plain(
        SignInScreen(signIn: signIn, onBack: _again ? _back : null),
      );
    }
    if (_locked case final locked?) {
      return _plain(
        LockedScreen(
          core: locked,
          unsent: _unsent,
          problem: _notClosed,
          onContinue: () => _decided(widget.goOn),
          onSignIn: () => _decided(() async => null),
        ),
      );
    }
    return _plain(const Scaffold(body: Center(child: Text('One moment…'))));
  }

  /// What has to be said about the devices and the version stands above the
  /// chats. However much it is, half of the window stays theirs.
  Widget _around(BuildContext context, Widget? child) => ListenableBuilder(
    listenable: _store!,
    child: child,
    builder: (context, child) => LayoutBuilder(
      builder: (context, window) => Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          ConstrainedBox(
            constraints: BoxConstraints(maxHeight: window.maxHeight / 2),
            // The bar tells that a button can be further down.
            child: Scrollbar(
              controller: _noticeScroll,
              thumbVisibility: true,
              child: SingleChildScrollView(
                controller: _noticeScroll,
                child: _notices(context),
              ),
            ),
          ),
          Expanded(child: child!),
        ],
      ),
    ),
  );

  Widget _notices(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      DevicesBar(store: _store!),
      if (_notice case final notice?)
        noticeBar(context, [
          Text(notice.text),
          if (notice.choose case final choose?)
            FilledButton(
              onPressed: () =>
                  setState(() => _notice = VersionNotice(choose())),
              child: Text(notice.choice!),
            ),
          TextButton(
            onPressed: () => setState(() => _notice = null),
            child: const Text('Close'),
          ),
        ]),
    ],
  );
}

Widget _plain(Widget screen) => MaterialApp(
  title: 'Lalia',
  debugShowCheckedModeBanner: false,
  theme: Look.standard.theme(),
  themeAnimationDuration: Duration.zero,
  home: screen,
);

/// What a start shows while another Lalia still has the profile.
Widget waitingScreen() => _plain(
  const Scaffold(
    body: Center(child: Text(waitsForOther, textAlign: TextAlign.center)),
  ),
);
