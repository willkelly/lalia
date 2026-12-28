import 'dart:async';
import 'dart:math';

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/player_device.dart';
import 'key_fence.dart';
import 'pane.dart' show Glyph, iconButtonSize;
import 'player_channel.dart';
import 'store.dart';
import 'talk_status.dart';
import 'theme.dart';
import 'watch.dart' show rateLabel;

const _windowChannel = MethodChannel('lalia/window');

/// Whether the window filled the screen already.
Future<bool> _window(bool fullscreen) async {
  try {
    return await _windowChannel.invokeMethod<bool>('fullscreen', fullscreen) ??
        false;
  } on MissingPluginException {
    // Other runners can still fill the app window.
  } on PlatformException {
    // Window manager refused the request. The route still works.
  }
  return false;
}

/// A separate route keeps the shell's early Escape handler and the chat
/// composer out of the way, even when a slider has the keyboard. The table is
/// "Full screen" in 2.5 of `doc/design/watch-together.md`.
Future<void> showFullscreen(BuildContext context, Widget child) async {
  if (ModalRoute.isCurrentOf(context) != true) return;
  movingKeyboard();
  final navigator = Navigator.of(context);
  final route = PageRouteBuilder<void>(
    transitionDuration: Duration.zero,
    reverseTransitionDuration: Duration.zero,
    pageBuilder: (context, _, _) => Material(
      color: Colors.black,
      child: CallbackShortcuts(
        bindings: {
          const SingleActivator(LogicalKeyboardKey.escape): () =>
              exitFullscreen(context),
        },
        child: SizedBox.expand(child: child),
      ),
    ),
  );
  // The system can end it too. Only after it had begun: a word about an
  // earlier full screen may still be on its way.
  var full = false;
  _windowChannel.setMethodCallHandler((call) async {
    if (call.method != 'fullscreen') throw MissingPluginException();
    final now = call.arguments == true;
    if (full && !now) _remove(navigator, route);
    full = now;
  });
  unawaited(_window(true).then((before) => full |= before));
  try {
    await navigator.push(route);
  } finally {
    _windowChannel.setMethodCallHandler(null);
    unawaited(_window(false));
  }
}

/// The picture keeps the whole screen, even when a warning takes several
/// lines. Only the words and buttons take pointer events.
class FullscreenMic extends StatelessWidget {
  const FullscreenMic(this.store, {this.controls = true, super.key});
  final Store store;
  final bool controls;

  @override
  Widget build(BuildContext context) => Align(
    alignment: Alignment.topRight,
    child: ConstrainedBox(
      constraints: BoxConstraints(
        maxHeight: MediaQuery.sizeOf(context).height / 3,
      ),
      child: TalkStatus(
        store,
        pictureControls: controls,
        beforeChange: () => exitFullscreen(context),
      ),
    ),
  );
}

/// Also from under a menu or a dialog.
void _remove(NavigatorState navigator, Route<Object?>? route) {
  if (route == null || !route.isActive) return;
  movingKeyboard();
  navigator.removeRoute(route);
}

void exitFullscreen(BuildContext context) {
  if (ModalRoute.isCurrentOf(context) != true) return;
  movingKeyboard();
  Navigator.of(context).pop();
}

/// The picture or session went away. Don't change the routes during build.
Widget endFullscreen(BuildContext context) {
  WidgetsBinding.instance.addPostFrameCallback((_) {
    if (context.mounted) {
      _remove(Navigator.of(context), ModalRoute.of(context));
    }
  });
  return const SizedBox.shrink();
}

/// How much one notch of the wheel or one key changes the volume.
const volumeStep = 5;

extension SoundKeys on LocalSound {
  void mute() {
    final now = sound?.value;
    if (now != null) volume(now.level, muted: !now.muted);
  }

  /// At nothing it is muted, and keeps the level to come back to.
  void setLevel(int level) {
    final now = sound?.value;
    if (now == null) return;
    volume(level <= 0 ? now.level : min(level, 100), muted: level <= 0);
  }

  void louder(int by) {
    final now = sound?.value;
    if (now == null) return;
    setLevel(now.muted ? (by > 0 ? now.level : 0) : now.level + by);
  }
}

/// The hints of the buttons in [child] stand above what has the key [top].
/// The pointer cannot go through a hint, which stays for as long as it is on
/// it: beside its button it would cover the next ones.
class HintsAbove extends InheritedWidget {
  const HintsAbove({super.key, required this.top, required super.child});
  final GlobalKey top;

  @override
  bool updateShouldNotify(HintsAbove old) => top != old.top;
}

/// What a button does. Within [HintsAbove] or [beside] it covers no other one.
class Hint extends StatelessWidget {
  const Hint(this.words, {super.key, this.beside = false, required this.child});
  final String words;

  /// It stands to the left of the button, where no other one is.
  final bool beside;
  final Widget child;

  Offset _place(BuildContext context, TooltipPositionContext at) {
    if (beside) {
      final size = at.tooltipSize;
      return Offset(
        max(0, at.target.dx - at.targetSize.width / 2 - size.width - 4),
        at.target.dy - size.height / 2,
      );
    }
    final usual = positionDependentBox(
      size: at.overlaySize,
      childSize: at.tooltipSize,
      target: at.target,
      verticalOffset: at.verticalOffset,
      preferBelow: at.preferBelow,
    );
    final bar = context.getInheritedWidgetOfExactType<HintsAbove>()?.top;
    final box = bar?.currentContext?.findRenderObject();
    if (box is! RenderBox) return usual;
    final overlay = Overlay.of(context).context.findRenderObject();
    final top = box.localToGlobal(Offset.zero, ancestor: overlay).dy;
    return Offset(usual.dx, max(0, top - at.tooltipSize.height - 4));
  }

  @override
  Widget build(BuildContext context) => Tooltip(
    message: words,
    positionDelegate: (at) => _place(context, at),
    child: child,
  );
}

/// How wide [text] is on one line.
double textWidth(BuildContext context, String text, TextStyle style) {
  final painter = TextPainter(
    text: TextSpan(
      text: text,
      style: DefaultTextStyle.of(context).style.merge(style),
    ),
    textDirection: Directionality.of(context),
    textScaler: MediaQuery.textScalerOf(context),
  )..layout();
  final width = painter.width;
  painter.dispose();
  return width;
}

/// One of [all], in the room of the widest, so that a change moves nothing
/// beside it. It stays on one line, and gets smaller where that has no room.
class SteadyText extends StatelessWidget {
  const SteadyText(
    this.text, {
    super.key,
    required this.all,
    required this.style,
  });
  final String text;
  final Iterable<String> all;
  final TextStyle style;

  @override
  Widget build(BuildContext context) => FittedBox(
    fit: BoxFit.scaleDown,
    child: ConstrainedBox(
      constraints: BoxConstraints(
        minWidth: all
            .map((each) => textWidth(context, each, style))
            .fold(0, max),
      ),
      child: Text(text, style: style),
    ),
  );
}

/// The present speed, and a menu of all of them above it.
class SpeedButton extends StatelessWidget {
  const SpeedButton({
    super.key,
    required this.speeds,
    required this.speed,
    required this.choose,
    this.enabled = true,
    this.volume,
    this.more = const [],
  });

  /// In a narrow place the volume is in the menu too, and what else there is.
  final Widget? volume;
  final List<PopupMenuEntry<void>> more;
  final List<int> speeds;
  final int speed;
  final ValueChanged<int> choose;
  final bool enabled;

  static const _height = 40.0;

  @override
  Widget build(BuildContext context) => Hint(
    volume == null
        ? 'Playback speed'
        : more.isEmpty
        ? 'Speed and volume'
        : 'Speed, volume and more',
    child: PopupMenuButton<void>(
      enabled: enabled || volume != null,
      // It has the one around it.
      tooltip: '',
      menuPadding: EdgeInsets.zero,
      offset: Offset(
        0,
        -(speeds.length + (volume == null ? 0 : 1)) * _height -
            more.fold(0, (sum, each) => sum + each.height) -
            6,
      ),
      itemBuilder: (_) => [
        ...more,
        if (volume case final volume?) _MenuPart(volume),
        for (final each in speeds)
          PopupMenuItem<void>(
            height: _height,
            enabled: enabled,
            onTap: () => choose(each),
            child: Semantics(
              checked: each == speed,
              child: Row(
                children: [
                  SizedBox(
                    width: 24,
                    child: each == speed
                        ? const Glyph(Icons.check, size: 16)
                        : null,
                  ),
                  Text(rateLabel(each)),
                ],
              ),
            ),
          ),
      ],
      child: volume != null
          ? ConstrainedBox(
              constraints: iconButtonSize(context, 36),
              child: const Glyph(Icons.more_vert, size: 20),
            )
          : Padding(
              padding: const EdgeInsets.all(8),
              child: SteadyText(
                rateLabel(speed),
                all: speeds.map(rateLabel),
                style: Lalia.time,
              ),
            ),
    ),
  );
}

/// Something in a menu that is no choice and leaves it open.
class _MenuPart extends PopupMenuEntry<void> {
  const _MenuPart(this.child);
  final Widget child;

  @override
  double get height => SpeedButton._height;

  @override
  bool represents(void value) => false;

  @override
  State<_MenuPart> createState() => _MenuPartState();
}

class _MenuPartState extends State<_MenuPart> {
  @override
  Widget build(BuildContext context) =>
      Padding(padding: const EdgeInsets.only(right: 12), child: widget.child);
}

/// Local controls, also offered to a viewer with no room controls.
class MediaControls extends StatelessWidget {
  const MediaControls({
    super.key,
    required this.device,
    this.enterFullscreen,
    this.autofocus = false,
  });

  final PlayerDevice? device;
  final VoidCallback? enterFullscreen;
  final bool autofocus;

  /// A narrow window beside the picture has no room for the slider.
  static bool slim(BuildContext context) =>
      MediaQuery.sizeOf(context).width < 480;

  @override
  Widget build(BuildContext context) {
    final enter = enterFullscreen;
    final slider = enter == null || !slim(context);
    return Row(
      mainAxisSize: MainAxisSize.min,
      mainAxisAlignment: MainAxisAlignment.end,
      children: [
        Flexible(
          fit: slider ? FlexFit.tight : FlexFit.loose,
          child: VolumeControl(device, slider: slider),
        ),
        FullscreenButton(enter, autofocus: autofocus),
      ],
    );
  }
}

/// The volume of this device: a button to mute it, and the slider beside it.
class VolumeControl extends StatelessWidget {
  const VolumeControl(this.device, {super.key, required this.slider});
  final PlayerDevice? device;
  final bool slider;

  @override
  Widget build(BuildContext context) {
    final Object? player = device;
    if (player is! LocalSound || player.sound == null) return const SizedBox();
    return ValueListenableBuilder(
      valueListenable: player.sound!,
      builder: (context, value, _) {
        final level = value.level;
        final muted = value.muted;
        if (value.failed) {
          return Semantics(
            liveRegion: true,
            child: const Text(
              'Volume control unavailable on this device',
              style: TextStyle(color: Lalia.warning),
            ),
          );
        }
        return Listener(
          onPointerSignal: (signal) {
            if (signal is! PointerScrollEvent) return;
            GestureBinding.instance.pointerSignalResolver.register(
              signal,
              (_) => player.louder(
                signal.scrollDelta.dy > 0 ? -volumeStep : volumeStep,
              ),
            );
          },
          child: Row(
            mainAxisSize: slider ? MainAxisSize.max : MainAxisSize.min,
            mainAxisAlignment: MainAxisAlignment.end,
            children: [
              Semantics(
                identifier: 'watch-mute',
                container: true,
                child: Hint(
                  muted ? 'Unmute video' : 'Mute video',
                  child: IconButton(
                    constraints: iconButtonSize(context, 36),
                    padding: EdgeInsets.zero,
                    icon: Glyph(
                      muted ? Icons.volume_off : Icons.volume_up,
                      size: 20,
                    ),
                    onPressed: player.mute,
                  ),
                ),
              ),
              if (slider)
                Expanded(
                  child: MergeSemantics(
                    child: Semantics(
                      identifier: 'watch-volume',
                      child: Slider(
                        padding: const EdgeInsets.symmetric(horizontal: 10),
                        value: muted ? 0 : level.toDouble(),
                        max: 100,
                        label: 'Volume on this device',
                        semanticFormatterCallback: (v) => '${v.round()}%',
                        onChanged: (v) => player.setLevel(v.round()),
                      ),
                    ),
                  ),
                ),
            ],
          ),
        );
      },
    );
  }
}

/// Ends the full screen when [enter] is null.
class FullscreenButton extends StatelessWidget {
  const FullscreenButton(this.enter, {super.key, this.autofocus = false});
  final VoidCallback? enter;
  final bool autofocus;

  @override
  Widget build(BuildContext context) => Semantics(
    identifier: enter == null ? 'watch-exit-fullscreen' : 'watch-fullscreen',
    container: true,
    child: Hint(
      enter == null ? 'Exit fullscreen' : 'Fullscreen',
      child: IconButton(
        autofocus: autofocus,
        constraints: iconButtonSize(context, 36),
        padding: EdgeInsets.zero,
        icon: Glyph(
          enter == null ? Icons.fullscreen_exit : Icons.fullscreen,
          size: 24,
        ),
        onPressed: enter ?? () => exitFullscreen(context),
      ),
    ),
  );
}
