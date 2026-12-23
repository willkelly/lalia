import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/player_device.dart';
import 'key_fence.dart';
import 'pane.dart' show Glyph, iconButtonSize;
import 'player_channel.dart';
import 'theme.dart';

Future<void> _window(bool fullscreen) async {
  try {
    await const MethodChannel(
      'lalia/window',
    ).invokeMethod<void>('fullscreen', fullscreen);
  } on MissingPluginException {
    // Other runners can still fill the app window.
  } on PlatformException {
    // Window manager refused the request. The route still works.
  }
}

/// A separate route keeps the shell's early Escape handler and the chat
/// composer out of the way, even when a slider has the keyboard.
Future<void> showFullscreen(BuildContext context, Widget child) async {
  if (ModalRoute.isCurrentOf(context) != true) return;
  movingKeyboard();
  unawaited(_window(true));
  try {
    await Navigator.of(context).push<void>(
      PageRouteBuilder(
        transitionDuration: Duration.zero,
        reverseTransitionDuration: Duration.zero,
        pageBuilder: (context, _, _) => Material(
          color: Colors.black,
          child: CallbackShortcuts(
            bindings: {
              const SingleActivator(LogicalKeyboardKey.escape): () =>
                  exitFullscreen(context),
            },
            child: child,
          ),
        ),
      ),
    );
  } finally {
    unawaited(_window(false));
  }
}

void exitFullscreen(BuildContext context) {
  if (ModalRoute.isCurrentOf(context) != true) return;
  movingKeyboard();
  Navigator.of(context).pop();
}

/// The picture or session went away. Don't pop the route during build.
Widget endFullscreen(BuildContext context) {
  WidgetsBinding.instance.addPostFrameCallback((_) {
    if (context.mounted) exitFullscreen(context);
  });
  return const SizedBox.shrink();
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

  @override
  Widget build(BuildContext context) {
    final enter = enterFullscreen;
    final player = device;
    return Row(
      mainAxisSize: MainAxisSize.min,
      mainAxisAlignment: MainAxisAlignment.end,
      children: [
        if (player case ChannelPlayerDevice(sound: final sound?))
          Expanded(
            child: ValueListenableBuilder(
              valueListenable: sound,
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
                return Row(
                  mainAxisAlignment: MainAxisAlignment.end,
                  children: [
                    Semantics(
                      identifier: 'watch-mute',
                      container: true,
                      child: IconButton(
                        tooltip: muted ? 'Unmute' : 'Mute',
                        constraints: iconButtonSize(context, 36),
                        padding: EdgeInsets.zero,
                        icon: Glyph(
                          muted ? Icons.volume_off : Icons.volume_up,
                          size: 20,
                        ),
                        onPressed: () => player.volume(level, muted: !muted),
                      ),
                    ),
                    if (enter == null ||
                        MediaQuery.sizeOf(context).width >= 480)
                      Expanded(
                        child: MergeSemantics(
                          child: Semantics(
                            identifier: 'watch-volume',
                            child: Slider(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 10,
                              ),
                              value: muted ? 0 : level.toDouble(),
                              max: 100,
                              label: 'Volume on this device',
                              semanticFormatterCallback: (v) => '${v.round()}%',
                              onChanged: (v) {
                                final next = v.round();
                                player.volume(
                                  next == 0 ? level : next,
                                  muted: next == 0,
                                );
                              },
                            ),
                          ),
                        ),
                      ),
                  ],
                );
              },
            ),
          ),
        Semantics(
          identifier: enter == null
              ? 'watch-exit-fullscreen'
              : 'watch-fullscreen',
          container: true,
          child: IconButton(
            autofocus: autofocus,
            tooltip: enter == null ? 'Exit fullscreen' : 'Fullscreen',
            constraints: iconButtonSize(context, 36),
            padding: EdgeInsets.zero,
            icon: Glyph(
              enter == null ? Icons.fullscreen_exit : Icons.fullscreen,
              size: 24,
            ),
            onPressed: enter ?? () => exitFullscreen(context),
          ),
        ),
      ],
    );
  }
}
