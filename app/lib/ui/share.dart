import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart' show PlatformException;

import '../core/share.dart';
import '../core/voice.dart';
import 'desktop_media.dart';
import 'hint.dart';
import 'ident.dart';
import 'media_controls.dart';
import 'model.dart';
import 'pane.dart' show Glyph;
import 'store.dart';
import 'talk_status.dart';
import 'theme.dart';

/// What leaves this computer, and who sees it.
String shareWords(MyShareDto share) {
  if (share.picking) {
    return 'Choose what to share in the dialog of your desktop';
  }
  final names = share.viewers;
  final who = switch (names.length) {
    0 => 'nobody watches',
    1 => '${names.single} watches',
    _ => '${names.take(names.length - 1).join(', ')} and ${names.last} watch',
  };
  return 'You are sharing · $who';
}

const _headphones = 'Use headphones, or others may hear the app twice.';

/// 0 to 200 %, 100 as it was sent.
class VolumeSlider extends StatelessWidget {
  const VolumeSlider({
    super.key,
    required this.percent,
    required this.onChanged,
  });
  final int percent;
  final ValueChanged<int> onChanged;

  @override
  Widget build(BuildContext context) {
    String words(double v) => '${v.round()} %';
    return Row(
      children: [
        Expanded(
          child: Slider(
            max: 200,
            divisions: 40,
            value: percent.toDouble(),
            semanticFormatterCallback: words,
            onChanged: (v) => onChanged(v.round()),
          ),
        ),
        Text(words(percent.toDouble()), style: const TextStyle(fontSize: 13)),
      ],
    );
  }
}

/// The app that is heard with my screen.
class _ShareSound extends StatefulWidget {
  const _ShareSound({
    super.key,
    required this.capture,
    required this.store,
    required this.sound,
    required this.window,
    required this.menu,
  });
  final AppCapture capture;
  final Store store;
  final MySoundDto? sound;
  final MenuController menu;

  /// The Mac picker keeps its offer after a choice. Other windows offer once.
  final SharedWindowDto? window;

  @override
  State<_ShareSound> createState() => _ShareSoundState();
}

class _ShareSoundState extends State<_ShareSound> {
  MenuController get _menu => widget.menu;
  bool get _includesChildren => widget.capture == AppCapture.tree;
  String _tree(String name) => 'Sound of $name and programs it starts';

  /// When the menu was opened. Null: this version cannot record them.
  List<ListedApp>? _apps = const [];

  /// It asks the sound server, which may never answer. One at a time.
  Future<void>? _looking;

  /// The sound server is not there.
  var _failed = false;

  /// The list has opened without a click. Then it leaves the keys to the text
  /// that somebody is writing.
  var _byItself = false;

  /// A choice for this share has left. The core may not have it yet, and may
  /// still tell of the window. The next share has a state of its own.
  var _chosen = false;

  /// Nobody knows whose window it is, and there is no room to open the list
  /// beside what the person does. The button asks instead.
  var _asks = false;

  @override
  void initState() {
    super.initState();
    if (widget.window != null) unawaited(_offer());
  }

  @override
  void didUpdateWidget(_ShareSound old) {
    super.didUpdateWidget(old);
    if (widget.window != null && old.window == null) unawaited(_offer());
  }

  void _choose(SoundAppDto? app, {String? picked}) {
    _chosen = true;
    widget.store.dispatch(DoVoice(ShareSound(app, picked: picked)));
  }

  /// Once for a window: its own app if that is sure, else the list if there is
  /// something to hear, else no sound.
  Future<void> _offer() async {
    if (widget.capture == AppCapture.picked) {
      final app = widget.window?.picked;
      if (app == null || widget.sound?.app.program == app.program) return;
      // Choosing tells the store, so wait until the tile is built.
      await WidgetsBinding.instance.endOfFrame;
      if (!mounted) return;
      final last = widget.store.state.pickedChoice;
      if (last != null && (last.off || last.key == app.program)) return;
      return _choose(app, picked: app.program);
    }
    await _look();
    // The person was faster, or shares nothing any more.
    if (!mounted || widget.window == null || _chosen || _menu.isOpen) return;
    final apps = _apps ?? const [];
    final own = [
      for (final it in apps)
        if (it.window) it.app,
    ];
    if (!_includesChildren && own.length == 1) return _choose(own.single);
    if (!apps.any((it) => it.plays)) return _choose(null);
    if (widget.store.state.narrow) return setState(() => _asks = true);
    setState(() => _byItself = true);
    _menu.open();
  }

  void _closed() {
    if (!mounted) return;
    setState(() => _byItself = false);
    // Closed without a choice is one too, so it does not open again.
    if (widget.window != null && !_chosen) _choose(null);
  }

  Future<void> _toggle() async {
    if (_menu.isOpen) return _menu.close();
    _menu.open();
    await _look();
  }

  Future<void> _look() => _looking ??= _ask();

  Future<void> _ask() async {
    setState(() {
      _apps = const [];
      _failed = false;
    });
    final core = widget.store.core;
    try {
      final apps = core is VoiceCore
          ? await core.soundApps(window: widget.window?.process)
          : null;
      if (mounted) {
        setState(() {
          _apps = _includesChildren && apps != null
              ? [
                  ...apps.where((it) => it.window),
                  ...apps.where((it) => !it.window),
                ]
              : apps;
        });
      }
    } on PlatformException {
      if (mounted) setState(() => _failed = true);
    } finally {
      _looking = null;
      if (mounted) setState(() {});
    }
  }

  Widget _pickedSound() {
    final app = widget.window?.picked;
    if (app == null) return const SizedBox.shrink();
    final on = widget.sound?.app.program == app.program;
    final scope = '${app.name} · includes its other windows';
    return Wrap(
      spacing: Lalia.gap,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Semantics(
          identifier: 'voice:share sound',
          container: true,
          child: TextButton.icon(
            onPressed: () => _choose(on ? null : app, picked: app.program),
            icon: Glyph(
              on ? Icons.volume_off_outlined : Icons.volume_up_outlined,
              size: 18,
            ),
            label: Text(on ? 'No sound' : 'Share sound of $scope'),
          ),
        ),
        if (on) Text('Sound of $scope'),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    if (widget.capture == AppCapture.picked) return _pickedSound();
    final sound = widget.sound;
    final asks = _asks && widget.window != null;
    // A menu is as wide as its widest line, and the window may be narrow.
    Widget narrow(Widget child) => ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 260),
      child: child,
    );
    Widget line(String text) => Padding(
      padding: const EdgeInsets.all(Lalia.gap),
      child: narrow(
        Text(
          text,
          style: TextStyle(color: Look.of(context).textDim, fontSize: 13),
        ),
      ),
    );
    final overflow = _includesChildren
        ? TextOverflow.visible
        : TextOverflow.ellipsis;
    Widget choice(SoundAppDto? app, {bool plays = false}) => MenuItemButton(
      // The choice leaves before the list closes, which would be one too.
      closeOnActivate: false,
      onPressed: () {
        _choose(app);
        _menu.close();
      },
      requestFocusOnHover: !_byItself,
      leadingIcon: Glyph(
        app == sound?.app ? Icons.check : Icons.music_note_outlined,
        size: 18,
      ),
      child: narrow(
        Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Flexible(
              child: Text(switch (app) {
                null => 'No sound',
                allApps => 'All apps',
                _ when _includesChildren => _tree(app.name),
                _ => app.name,
              }, overflow: overflow),
            ),
            if (plays)
              Text(
                ' · playing',
                style: TextStyle(color: Look.of(context).accent),
              ),
          ],
        ),
      ),
    );
    return Wrap(
      spacing: Lalia.gap,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        MenuAnchor(
          controller: _menu,
          onClose: _closed,
          menuChildren: [
            choice(null),
            if (_looking == null && !_failed && _apps != null) choice(allApps),
            for (final it in _apps ?? const <ListedApp>[])
              choice(it.app, plays: it.plays),
            if (_includesChildren && _apps?.isNotEmpty == true)
              line('This includes its other windows and programs it starts.'),
            line(switch (_apps) {
              _ when _looking != null => 'Looking for apps that play a sound…',
              _ when _failed => "Lalia can't reach the sound of this computer.",
              null when _includesChildren =>
                "Windows can't share app sound on this computer.",
              null => "This version of Lalia can't share the sound of an app.",
              [] =>
                'No app plays a sound now. Start it there, then look here again.',
              _ => _headphones,
            }),
          ],
          child: Semantics(
            identifier: 'voice:share sound',
            container: true,
            child: TextButton.icon(
              onPressed: () => unawaited(_toggle()),
              icon: const Glyph(Icons.volume_up_outlined, size: 18),
              style: asks
                  ? TextButton.styleFrom(
                      foregroundColor: Look.of(context).accent,
                    )
                  : null,
              label: Text(
                asks
                    ? 'Choose sound'
                    : sound == null
                    ? 'Add sound'
                    : 'Change sound',
              ),
            ),
          ),
        ),
        if (sound != null)
          Text(switch ((sound.app == allApps, sound.plays)) {
            (true, true) =>
              'Viewers hear everything this computer plays, except Lalia',
            (true, false) => 'No other app plays now',
            (_, true) when _includesChildren => _tree(sound.app.name),
            (_, true) => 'Viewers hear all that ${sound.app.name} plays',
            (_, false) => '${sound.app.name} plays nothing now',
          }),
      ],
    );
  }
}

/// My own share, and the screens of the others in my place.
class ScreenTiles extends StatelessWidget {
  const ScreenTiles({
    super.key,
    required this.store,
    required this.pictures,
    required this.appSound,
    required this.height,
    required this.soundMenu,
  });
  final Store store;
  final PictureDevice? pictures;
  final AppCapture appSound;

  /// Of the list of apps beside my own share.
  final MenuController soundMenu;

  /// At most this much of the window. What does not fit is scrolled.
  final double height;

  List<VoicePersonDto> get _sharing {
    final voice = store.state.voice;
    final people = voice?.places[voice.place] ?? const [];
    return [
      for (final p in people)
        if (p.stream != null) p,
    ];
  }

  StreamTile _tile(
    VoicePersonDto person, {
    VoidCallback? onLarge,
    Widget? microphone,
  }) {
    final stream = person.stream!;
    return StreamTile(
      person: person,
      pictures: pictures,
      onWatch: () =>
          store.dispatch(DoVoice(WatchStream(person.deviceHex, stream.stream))),
      onStop: () => store.dispatch(const DoVoice(StopWatching())),
      onVolume: (percent) =>
          store.dispatch(DoVoice(SetAppVolume(person.deviceHex, percent))),
      height: height / 2,
      onLarge: onLarge,
      microphone: microphone,
    );
  }

  void _enlarge(BuildContext context, String device, BigInt number) {
    unawaited(
      showFullscreen(
        context,
        ListenableBuilder(
          listenable: Listenable.merge([store, store.talk]),
          builder: (context, _) {
            for (final person in _sharing) {
              final stream = person.stream!;
              if (person.deviceHex == device &&
                  stream.stream == number &&
                  stream.state != StreamStateDto.offered) {
                final urgent = TalkStatus.urgent(store);
                return Stack(
                  fit: StackFit.expand,
                  children: [
                    _tile(
                      person,
                      microphone: urgent ? null : TalkStatus(store),
                    ),
                    // The controls already speak the ordinary status.
                    ExcludeSemantics(
                      excluding: !urgent,
                      child: FullscreenMic(store, controls: false),
                    ),
                  ],
                );
              }
            }
            return endFullscreen(context);
          },
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final share = store.state.voice?.mine?.share;
    final sharing = _sharing;
    if (share == null && sharing.isEmpty) return const SizedBox.shrink();
    final tiles = [
      for (final person in sharing)
        _tile(
          person,
          onLarge: () =>
              _enlarge(context, person.deviceHex, person.stream!.stream),
        ),
    ];
    return Semantics(
      identifier: 'voice:screens',
      container: true,
      explicitChildNodes: true,
      child: Container(
        constraints: BoxConstraints(maxHeight: height),
        color: look.panelRaised,
        padding: const EdgeInsets.symmetric(horizontal: Lalia.gap),
        child: SingleChildScrollView(
          // With a picture it has its full height, and the picture gets all
          // that the lines above it leave.
          child: ConstrainedBox(
            constraints: BoxConstraints(
              minHeight: tiles.any((tile) => tile.shows) ? height : 0,
            ),
            child: IntrinsicHeight(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  if (share != null)
                    Semantics(
                      identifier: 'voice-share',
                      container: true,
                      liveRegion: true,
                      child: Text(
                        shareWords(share),
                        style: TextStyle(color: look.accent, fontSize: 14),
                      ),
                    ),
                  if (share?.relayLimited == true)
                    Text(
                      'Someone watches through a relay, so you send up to 30 pictures a second.',
                      style: TextStyle(color: look.textDim, fontSize: 13),
                    ),
                  if (share != null &&
                      !share.picking &&
                      appSound != AppCapture.none)
                    _ShareSound(
                      key: appSound == AppCapture.picked
                          ? ValueKey(share.window?.picked?.program)
                          : null,
                      capture: appSound,
                      store: store,
                      sound: share.sound,
                      window: share.window,
                      menu: soundMenu,
                    ),
                  for (final tile in tiles)
                    // The same widget when the pictures come, or a button of
                    // it would lose the focus.
                    Expanded(flex: tile.shows ? 1 : 0, child: tile),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Somebody's screen, small above the voice bar or over the whole window.
/// Until there are pictures it is one line, which says why.
class StreamTile extends StatelessWidget {
  const StreamTile({
    super.key,
    required this.person,
    required this.pictures,
    required this.onWatch,
    required this.onStop,
    required this.onVolume,
    required this.height,
    this.onLarge,
    this.microphone,
  });

  /// With a stream.
  final VoicePersonDto person;

  /// Null: this version cannot show it. Then nothing is asked for, so no
  /// place of the three is taken.
  final PictureDevice? pictures;
  final VoidCallback onWatch, onStop;

  /// Of the app that comes with it.
  final ValueChanged<int> onVolume;

  /// The least of the picture in the small view.
  final double height;

  /// Null in the large view itself.
  final VoidCallback? onLarge;
  final Widget? microphone;

  /// Whether there is a picture, which takes the height that is left.
  bool get shows =>
      pictures != null &&
      switch (person.stream!.state) {
        StreamStateDto.playing || StreamStateDto.stalled => true,
        _ => false,
      };

  @override
  Widget build(BuildContext context) {
    final pictures = this.pictures;
    final large = onLarge == null;
    final stream = person.stream!;
    final state = stream.state;
    final watching = pictures != null && state != StreamStateDto.offered;
    void leave() => exitFullscreen(context);
    final picture = GestureDetector(
      excludeFromSemantics: true,
      onDoubleTap: large ? leave : onLarge,
      child: ColoredBox(
        color: Colors.black,
        child: Center(
          child: AspectRatio(
            aspectRatio: stream.width / stream.height,
            child: pictures != null && shows
                ? _Pictures(
                    key: ValueKey((person.deviceHex, stream.stream)),
                    device: person.deviceHex,
                    stream: stream.stream,
                    pictures: pictures,
                  )
                : null,
          ),
        ),
      ),
    );
    final controls = Wrap(
      alignment: WrapAlignment.spaceBetween,
      spacing: Lalia.gap,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Text(
          watching ? "${person.name}'s stream" : '${person.name} is sharing',
        ),
        if (pictures == null)
          const Text("This version of Lalia can't show what others share.")
        else if (watching && state != StreamStateDto.playing)
          _Words(key: ValueKey(state), state: state),
        if (stream.sound case final volume? when watching)
          SizedBox(
            width: MediaQuery.textScalerOf(context).scale(220),
            child: Row(
              children: [
                const Glyph(Icons.volume_up_outlined, size: 18),
                Expanded(
                  child: VolumeSlider(percent: volume, onChanged: onVolume),
                ),
              ],
            ),
          ),
        Wrap(
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            if (watching)
              TextButton(onPressed: onStop, child: const Text('Stop watching'))
            else if (pictures != null)
              TextButton(onPressed: onWatch, child: const Text('Watch')),
            if (watching && large)
              TextButton(
                // Escape works only while something here has the focus.
                autofocus: true,
                onPressed: leave,
                child: const Text('Back to the chat'),
              )
            else if (shows)
              Hint.button(
                'Large view',
                const Glyph(Icons.fullscreen, size: 20),
                onLarge,
              ),
          ],
        ),
        ?microphone,
        if (stream.sound != null && watching)
          Text(
            _headphones,
            style: TextStyle(color: Look.of(context).textDim, fontSize: 13),
          ),
      ],
    );
    return Semantics(
      identifier: ident('stream', person.deviceHex),
      container: true,
      explicitChildNodes: true,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (large) Expanded(child: picture),
          // Above the small picture, where they are never scrolled away.
          controls,
          if (!large && shows)
            Expanded(
              child: Stack(
                children: [
                  SizedBox(height: height),
                  Positioned.fill(child: picture),
                ],
              ),
            ),
        ],
      ),
    );
  }
}

class _Words extends StatefulWidget {
  const _Words({super.key, required this.state});
  final StreamStateDto state;

  @override
  State<_Words> createState() => _WordsState();
}

class _WordsState extends State<_Words> {
  /// The core says so when the last picture is a second old.
  var _seconds = 1;
  Timer? _clock;

  @override
  void initState() {
    super.initState();
    if (widget.state != StreamStateDto.stalled) return;
    _clock = Timer.periodic(
      const Duration(seconds: 1),
      (_) => setState(() => _seconds++),
    );
  }

  @override
  void dispose() {
    _clock?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => Semantics(
    identifier: 'stream-state',
    container: true,
    // The count would be read out every second.
    liveRegion: widget.state != StreamStateDto.stalled,
    child: Text(switch (widget.state) {
      StreamStateDto.offered || StreamStateDto.playing => '',
      StreamStateDto.starting => 'Starting…',
      StreamStateDto.stalled => 'No new picture for $_seconds s',
      StreamStateDto.undecodable =>
        'Cannot show: this computer cannot read the pictures',
      StreamStateDto.full => 'Full: 3 others watch. It starts when one leaves',
      StreamStateDto.noPath =>
        'Not over this connection. It starts by itself as soon as there is a better one.',
    }),
  );
}

/// Has the texture of one stream, from its first build to its end.
class _Pictures extends StatefulWidget {
  const _Pictures({
    super.key,
    required this.device,
    required this.stream,
    required this.pictures,
  });
  final String device;
  final BigInt stream;
  final PictureDevice pictures;

  @override
  State<_Pictures> createState() => _PicturesState();
}

class _PicturesState extends State<_Pictures> {
  int? _texture;
  bool _failed = false;

  @override
  void initState() {
    super.initState();
    unawaited(_open());
  }

  Future<void> _open() async {
    final pictures = widget.pictures;
    final texture = await pictures.open(widget.device, widget.stream);
    if (mounted) {
      setState(() {
        _texture = texture;
        _failed = texture == null;
      });
    } else if (texture != null) {
      await pictures.close(texture);
    }
  }

  @override
  void dispose() {
    if (_texture case final texture?) unawaited(widget.pictures.close(texture));
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => switch (_texture) {
    final texture? => Texture(textureId: texture),
    null when _failed => const Center(
      child: Text(
        'Cannot show this picture',
        style: TextStyle(color: Colors.white),
      ),
    ),
    null => const SizedBox.expand(),
  };
}
