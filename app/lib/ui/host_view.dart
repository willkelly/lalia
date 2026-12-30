import 'package:flutter/material.dart';

import 'media_controls.dart';
import 'model.dart';
import 'sidebar.dart' show OffButton;
import 'store.dart';
import 'theme.dart';
import 'watch.dart' show generalTitleLabel, time;

/// Asks whether to watch a file together, with what the person is
/// agreeing to before them: the title the room will have, the chat it
/// will be in, and how long this device measured the video to be, over
/// its first picture, standing.  Nothing is hosted until they say yes.
class HostConfirm extends StatelessWidget {
  const HostConfirm({super.key, required this.store});

  final Store store;

  Widget _preview(
    BuildContext context,
    int texture,
    double aspect, {
    bool fullscreen = false,
  }) {
    void expand() => showFullscreen(
      context,
      ListenableBuilder(
        listenable: store,
        builder: (context, _) => store.hostShown?.texture == texture
            ? _preview(context, texture, aspect, fullscreen: true)
            : endFullscreen(context),
      ),
    );
    return Stack(
      fit: StackFit.expand,
      children: [
        GestureDetector(
          excludeFromSemantics: true,
          onDoubleTap: fullscreen ? () => exitFullscreen(context) : expand,
          child: ColoredBox(
            color: Colors.black,
            child: Center(
              child: AspectRatio(
                aspectRatio: aspect,
                child: Texture(textureId: texture),
              ),
            ),
          ),
        ),
        if (fullscreen) FullscreenMic(store),
        Align(
          alignment: Alignment.bottomRight,
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 280),
            child: ColoredBox(
              color: Colors.black87,
              child: MediaControls(
                device: store.player,
                enterFullscreen: fullscreen ? null : expand,
                autofocus: fullscreen,
              ),
            ),
          ),
        ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final view = store.hostShown;
    final network = store.state.core.networkId != null;
    final confirm = network ? 'Host watch party' : 'Watch together';
    final access = store.state.core.watchStreaming
        ? 'They can stream the video on demand or download it separately.'
        : 'They need their own copy to watch. Hosting sends no file.';
    final texture = view?.texture, length = view?.durationMs;
    final note = view == null
        ? 'This file or room is no longer available to host. Close this '
              'preview and check the conversation.'
        : view.note;
    Widget line(String identifier, String label, String value) => Semantics(
      identifier: identifier,
      container: true,
      child: Padding(
        padding: const EdgeInsets.only(bottom: 4),
        child: Text.rich(
          TextSpan(
            children: [
              TextSpan(
                text: '$label ',
                style: TextStyle(color: Look.of(context).soft),
              ),
              TextSpan(
                text: value,
                style: TextStyle(color: Look.of(context).text),
              ),
            ],
          ),
        ),
      ),
    );
    return SingleChildScrollView(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (view != null) ...[
            line(
              'host-title',
              'Title',
              network ? generalTitleLabel(view.title) : view.title,
            ),
            line('host-chat', 'In', store.state.labelName(view.chat)),
          ],
          if (length != null)
            line(
              'host-length',
              'Length',
              length % 1000 == 0
                  ? time(length)
                  : '${time(length)}.${(length % 1000).toString().padLeft(3, '0')}',
            ),
          if (texture != null && view != null)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 6),
              child: SizedBox(
                height: 160,
                child: _preview(context, texture, view.aspect),
              ),
            ),
          if (note != null)
            Semantics(
              identifier: 'host-note',
              container: true,
              liveRegion: true,
              child: Padding(
                padding: const EdgeInsets.only(bottom: 4),
                child: Text(
                  note,
                  style: TextStyle(
                    color: view == null || view.failed
                        ? look.warning
                        : look.soft,
                  ),
                ),
              ),
            ),
          if (view?.canConfirm ?? false)
            Text(
              network
                  ? 'Network members can see the invitation. Others choose whether to join. $access'
                  : 'This offers the other person an invitation. They need their own '
                        'copy to watch. Hosting sends no file.',
              style: TextStyle(fontSize: 13, color: look.soft),
            ),
          const SizedBox(height: 8),
          Wrap(
            alignment: WrapAlignment.end,
            spacing: 8,
            runSpacing: 6,
            children: [
              Semantics(
                identifier: 'host-cancel',
                container: true,
                child: TextButton(
                  autofocus: true,
                  onPressed: () => store.dispatch(const Escape()),
                  child: const Text('Cancel'),
                ),
              ),
              Semantics(
                identifier: 'host-confirm',
                container: true,
                child: OffButton(
                  off: !(view?.canConfirm ?? false),
                  label: confirm,
                  child: FilledButton(
                    onPressed: (view?.canConfirm ?? false)
                        ? store.confirmHost
                        : null,
                    child: Text(confirm),
                  ),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}
