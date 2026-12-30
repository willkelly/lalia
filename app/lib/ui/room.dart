import 'dart:math';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/material.dart' as m show Row;
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';

import '../core/protocol.dart' show WatchRoom;
import 'hint.dart';
import 'ident.dart';
import 'media_controls.dart';
import 'model.dart';
import 'pane.dart' show Glyph, iconButtonSize, iconScale, lineScale;
import 'player.dart';
import 'sidebar.dart' show OffButton, Pressable;
import 'store.dart';
import 'talk_status.dart';
import 'theme.dart';
import 'watch.dart';

// The widgets of watching together (W03).  They draw [watchView] and send
// what is pressed to [watchStep]; they decide nothing.  The picture is
// the texture of this device's player where there is one
// ([playerView]), and else a dark surface that shows where the playhead
// is.

Color _toneColor(BuildContext context, Tone tone) => switch (tone) {
  Tone.good => Look.of(context).accent,
  Tone.attention => Look.of(context).warning,
  Tone.problem => Look.of(context).danger,
  Tone.plain => Look.of(context).soft,
};

Widget _playbackButton({
  required String label,
  required VoidCallback? onPressed,
  required bool play,
  IconData? scope,
}) => Hint.button(
  label,
  m.Row(
    mainAxisSize: MainAxisSize.min,
    children: [
      Glyph(play ? Icons.play_arrow : Icons.pause, size: 24),
      if (scope != null) Glyph(scope, size: 16),
    ],
  ),
  onPressed,
);

/// One of the view's buttons, named `watch-action:<op>`.
class RoomAction extends StatelessWidget {
  const RoomAction({
    super.key,
    required this.store,
    required this.button,
    this.scope,
  });

  final Store store;
  final RoomButton button;
  final IconData? scope;

  @override
  Widget build(BuildContext context) {
    final room = store.watch.room;
    final onPressed = button.enabled
        ? () => store.watching(
            ActionPressed(button.op, nowMs: store.now(), member: button.member),
            observed: room,
          )
        : null;
    final label = Text(button.label);
    final control = switch (button.op) {
      'play' || 'pause' || 'pause_for_me' || 'rejoin' => _playbackButton(
        label: button.label,
        onPressed: onPressed,
        play: button.op == 'play' || button.op == 'rejoin',
        scope: scope,
      ),
      'set_rate' => SpeedButton(
        enabled: button.enabled,
        speeds: rates,
        speed: room?.rateMilli ?? 1000,
        choose: (speed) => store.watching(
          ActionPressed('set_rate', nowMs: store.now(), rateMilli: speed),
          observed: room,
        ),
      ),
      'cancel' ||
      'request' ||
      'release' ||
      'reclaim' => TextButton(onPressed: onPressed, child: label),
      'leave' => TextButton(
        onPressed: onPressed,
        style: TextButton.styleFrom(foregroundColor: Look.of(context).danger),
        child: label,
      ),
      _ =>
        button.primary
            ? FilledButton(onPressed: onPressed, child: label)
            : OutlinedButton(onPressed: onPressed, child: label),
    };
    return Semantics(
      // A press begun on one requester must not finish on another when
      // a membership update moves the buttons under the pointer.
      key: store.watch.network
          ? ValueKey((
              room?.session,
              room?.chat,
              room?.mediaId,
              room?.revision,
              button.op,
              button.member,
            ))
          : null,
      identifier: ident('watch-action', button.op, button.member),
      container: true,
      child: OffButton(
        off: onPressed == null,
        label: button.label,
        child: control,
      ),
    );
  }
}

/// Open the room or choose a title from the sidebar's foot.
class WatchFoot extends StatelessWidget {
  const WatchFoot({super.key, required this.store});

  final Store store;

  @override
  Widget build(BuildContext context) {
    final watch = store.watch;
    // The way back to a room there is, or in where one can be hosted.
    if (!watch.watches ||
        (watch.network || watch.room == null) &&
            !watch.hostsIn(store.state.activeChat)) {
      return const SizedBox.shrink();
    }
    void open() {
      if (store.state.drawerOpen) store.dispatch(const DrawerChanged(false));
      store.watching(PanelOpened(store.state.activeChat));
    }

    return Padding(
      padding: const EdgeInsets.only(left: Lalia.gap),
      child: Pressable(
        identifier: 'watch-open',
        label: 'Watch together',
        showHint: true,
        onTap: open,
        radius: Lalia.radius,
        child: Padding(
          padding: EdgeInsets.all(4 * iconScale(context)),
          child: const Glyph(Icons.live_tv_outlined, size: 16),
        ),
      ),
    );
  }
}

/// The invitation in the conversation it is for: who is watching what,
/// with Join and Dismiss, or the way back to a preview put away.  Shown
/// while the panel is closed; the panel says the same when open.
class RoomInvite extends StatelessWidget {
  const RoomInvite({super.key, required this.store, required this.chat});

  final Store store;
  final String chat;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final watch = store.watch;
    if (watch.open || watch.room?.chat != chat) return const SizedBox.shrink();
    final view = watchView(watch, nowMs: store.now());
    final invite = view.invite;
    if (invite == null) return const SizedBox.shrink();
    return Semantics(
      identifier: ident('watch-invite', chat),
      container: true,
      explicitChildNodes: true,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
        decoration: BoxDecoration(
          color: look.panelRaised,
          border: Border(bottom: BorderSide(color: look.line)),
        ),
        child: Wrap(
          spacing: 8,
          runSpacing: 4,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            Glyph(Icons.live_tv_outlined, size: 18, color: look.accent),
            Text(invite.text, style: TextStyle(color: look.text)),
            if (view.waiting != null)
              Text(view.waiting!, style: TextStyle(color: look.soft)),
            for (final b in invite.buttons) RoomAction(store: store, button: b),
          ],
        ),
      ),
    );
  }
}

/// Return to a hidden room from the title bar.
class RoomChip extends StatelessWidget {
  const RoomChip({super.key, required this.store});

  final Store store;

  @override
  Widget build(BuildContext context) {
    if (store.watch.open && !store.state.inFriends) {
      return const SizedBox.shrink();
    }
    final view = watchView(
      store.watch,
      nowMs: store.now(),
      player: store.playerShown,
    );
    final chip = view.chip;
    if (chip == null) return const SizedBox.shrink();
    void open() => store.watching(const PanelOpened());
    return Padding(
      padding: const EdgeInsets.only(left: 8),
      // What the pointer is told is shorter than what is heard.
      child: Hint(
        'Return to the room',
        excludeFromSemantics: true,
        child: Pressable(
          identifier: 'watch-chip',
          label: 'Watching $chip, return to the room',
          onTap: open,
          radius: Lalia.radius,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
            child: m.Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Glyph(
                  Icons.live_tv_outlined,
                  size: 14,
                  color: _toneColor(context, view.tone),
                ),
                const SizedBox(width: 5),
                Text(
                  chip,
                  maxLines: 1,
                  style: TextStyle(
                    fontSize: 13,
                    color: _toneColor(context, view.tone),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// The room itself, beside the chat or above it.
class RoomPanel extends StatefulWidget {
  const RoomPanel({super.key, required this.store}) : _session = null;
  const RoomPanel._fullscreen(this.store, this._session);

  final Store store;
  final String? _session;

  @override
  State<RoomPanel> createState() => _RoomPanelState();
}

class _RoomPanelState extends State<RoomPanel>
    with SingleTickerProviderStateMixin {
  /// Redraws the playhead with each frame while it moves.  It decides
  /// nothing: what is drawn is [watchView] at the store's clock.
  late final Ticker _ticker = createTicker((_) => setState(() {}));
  final FocusNode _surface = FocusNode(debugLabel: 'watch-surface');

  /// The view at the start of a pointer drag, even across rebuilds.
  WatchRoom? _dragging;

  Store get store => widget.store;
  bool get _fullscreen => widget._session != null;
  bool _controls = true;

  void _enterFullscreen() {
    final session = store.watch.room?.session;
    if (session == null) return;
    final source = store;
    showFullscreen(
      context,
      ListenableBuilder(
        listenable: source,
        builder: (_, _) => RoomPanel._fullscreen(source, session),
      ),
    );
  }

  @override
  void initState() {
    super.initState();
    // The surface shows that it has the keyboard.
    _surface.addListener(() => setState(() {}));
  }

  @override
  void dispose() {
    _ticker.dispose();
    _surface.dispose();
    super.dispose();
  }

  /// The ticker runs exactly while there is movement to draw.
  void _tick(bool moving) {
    if (moving && !_ticker.isActive) {
      _ticker.start();
    } else if (!moving && _ticker.isActive) {
      _ticker.stop();
    }
  }

  KeyEventResult _onKey(KeyEvent event, WatchRoom? room, VoidCallback? toggle) {
    if (event is KeyUpEvent) return KeyEventResult.ignored;
    final keys = HardwareKeyboard.instance;
    if (keys.isAltPressed || keys.isControlPressed || keys.isMetaPressed) {
      return KeyEventResult.ignored;
    }
    if (event.logicalKey == LogicalKeyboardKey.keyF && toggle != null) {
      if (event is KeyDownEvent) toggle();
      return KeyEventResult.handled;
    }
    if (_fullscreen &&
        !_controls &&
        event.logicalKey == LogicalKeyboardKey.tab) {
      setState(() => _controls = true);
      return KeyEventResult.handled;
    }
    final now = store.now();
    final WatchEvent? pressed = switch (event.logicalKey) {
      LogicalKeyboardKey.space => TogglePressed(nowMs: now),
      LogicalKeyboardKey.arrowLeft => SeekBy(-seekStepMs, nowMs: now),
      LogicalKeyboardKey.arrowRight => SeekBy(seekStepMs, nowMs: now),
      _ => null,
    };
    if (pressed == null) return KeyEventResult.ignored;
    // A held key acts once.
    if (event is KeyDownEvent) store.watching(pressed, observed: room);
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final player = store.playerShown;
    final now = store.now();
    final view = watchView(store.watch, nowMs: now, player: player);
    final note = player?.note, fetch = player?.fetch;
    final unsynced = player?.unsynced;
    final baseline = store.watch.baseline;
    _tick(
      baseline != null &&
          !baseline.manual &&
          (view.playing || view.groupMs != null && baseline.playingAt(now)),
    );
    final explanation = view.explanation;
    final local = view.button('rejoin') ?? view.button('pause_for_me');
    final playback = view.button('play') ?? view.button('pause');
    final speed = view.button('set_rate');
    final solo = store.watch.room?.solo == true;
    final group = playback != null && !solo;
    final personal = group ? Icons.person : null;
    // One local slot in both layouts. Coming back from a private pause
    // follows the group; a stuck decoder needs a fresh player instead.
    final recover =
        player != null &&
        !player.inPlace &&
        (player.canRetry || player.canReload) &&
        local?.op != 'rejoin';
    final transport = [
      if (recover)
        Semantics(
          identifier: player.canRetry
              ? 'watch-player-retry'
              : 'watch-player-reload',
          container: true,
          child: _playbackButton(
            label: 'Retry playback',
            onPressed: player.canRetry
                ? () => store.playing(const RetryPressed())
                : () => store.playing(const ReloadPressed()),
            play: true,
            scope: personal,
          ),
        )
      else if (local != null)
        RoomAction(store: store, button: local, scope: personal),
      if (playback != null && !(solo && recover && playback.op == 'play'))
        RoomAction(
          store: store,
          button: playback,
          scope: group ? Icons.language : null,
        ),
      if (speed != null) RoomAction(store: store, button: speed),
    ];
    final expandable =
        player != null &&
        player.texture != null &&
        !player.ended &&
        !view.ended &&
        !(store.watch.room?.canContinue ?? false);
    if (_fullscreen) {
      if (!store.watch.open ||
          store.watch.room?.session != widget._session ||
          !expandable) {
        return endFullscreen(context);
      }
      return _wideScreen(view, player, transport);
    }
    final others = [
      for (final b in view.buttons)
        if (b != local && b != playback && b != speed) b,
    ];
    final showing =
        view.titles.isEmpty &&
        view.hint == null &&
        view.exists &&
        view.durationMs != null;
    final controls = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (showing) ...[
          _seek(view),
          Wrap(
            alignment: WrapAlignment.spaceBetween,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              if (transport.isNotEmpty)
                Wrap(
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: transport,
                ),
              if (expandable)
                SizedBox(
                  width: MediaQuery.sizeOf(context).width < 480 ? 128 : 216,
                  child: MediaControls(
                    device: store.player,
                    enterFullscreen: _enterFullscreen,
                  ),
                ),
            ],
          ),
        ],
        if (view.banner != null) _banner(view.banner!, view.tone),
        if (explanation != null) _explanation(explanation),
        if (view.titles.isNotEmpty)
          _titles(view)
        else if (view.hint case final hint?)
          Semantics(
            identifier: 'watch-hint',
            container: true,
            child: Text(hint, style: TextStyle(color: look.soft)),
          )
        else if (showing) ...[
          if (note != null && (unsynced == null || view.banner != unsynced))
            Semantics(
              identifier: 'watch-player',
              container: true,
              liveRegion: true,
              child: Text(note, style: TextStyle(color: look.warning)),
            ),
          if (player?.silent ?? false)
            Semantics(
              identifier: 'watch-player-sound',
              container: true,
              child: Text(
                'No sound on this device',
                style: TextStyle(fontSize: 13, color: look.soft),
              ),
            ),
          if (fetch != null)
            _row([
              Semantics(
                identifier: 'watch-fetch',
                container: true,
                child: OutlinedButton(
                  onPressed: () =>
                      store.dispatch(ShowFiles(fetch.chat, first: fetch)),
                  child: const Text('Show the file'),
                ),
              ),
            ]),
        ],
        if (view.asked case final asked?)
          Text(asked, style: TextStyle(color: look.warning)),
        if (view.waiting case final waiting?)
          Text(waiting, style: TextStyle(color: look.soft)),
        if (others.isNotEmpty || view.controlLine.isNotEmpty)
          Container(
            decoration: showing
                ? BoxDecoration(
                    border: Border(top: BorderSide(color: look.line)),
                  )
                : null,
            child: Wrap(
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: 4,
              runSpacing: 4,
              children: [
                if (view.controlLine.isNotEmpty)
                  Text(
                    view.controlLine,
                    style: TextStyle(color: look.soft, fontSize: 13),
                  ),
                for (final b in others) RoomAction(store: store, button: b),
              ],
            ),
          ),
      ],
    );
    final panel = Semantics(
      identifier: 'watch',
      container: true,
      explicitChildNodes: true,
      label: 'Watch together',
      child: Container(
        color: look.panel,
        // Two lines of title can fill a short window. Then the header
        // scrolls away with the rest, so that every control can be reached.
        child: LayoutBuilder(
          builder: (context, panel) => SingleChildScrollView(
            primary: false,
            child: SizedBox(
              height: max(panel.maxHeight, 100 * lineScale(context)),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  _header(view),
                  Expanded(
                    child: LayoutBuilder(
                      builder: (context, box) {
                        final details = SingleChildScrollView(
                          padding: EdgeInsets.fromLTRB(
                            10,
                            showing ? 0 : 10,
                            10,
                            6,
                          ),
                          child: controls,
                        );
                        if (!showing) return details;
                        // Lay out transport and footer first; the picture takes the
                        // remaining height. Long request lists scroll independently.
                        return Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            Expanded(
                              child: _surfaceOf(
                                view,
                                player,
                                expandable ? _enterFullscreen : null,
                              ),
                            ),
                            ConstrainedBox(
                              constraints: BoxConstraints(
                                maxHeight: box.maxHeight * .8,
                              ),
                              child: details,
                            ),
                          ],
                        );
                      },
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
    // Keep Tab in reading order even after scrolling a long list of requests.
    return FocusTraversalGroup(
      policy: WidgetOrderTraversalPolicy(),
      child: panel,
    );
  }

  Widget _wideScreen(RoomView view, PlayerView player, List<Widget> transport) {
    final look = Look.of(context);
    final controls = [
      ?view.button('request'),
      ?view.button('cancel'),
      ?view.button('release'),
      ?view.button('reclaim'),
    ];
    final wide =
        MediaQuery.sizeOf(context).width >=
        64 * MediaQuery.textScalerOf(context).scale(15);
    // Leave the middle of the picture free to hide the controls, even
    // with large type and a narrow window. Keep Exit at the visible end.
    Widget overlay({required bool top, required Widget child}) => Align(
      alignment: top ? Alignment.topCenter : Alignment.bottomCenter,
      child: ConstrainedBox(
        constraints: BoxConstraints(
          maxHeight: MediaQuery.sizeOf(context).height * (top ? .3 : .48),
        ),
        child: DecoratedBox(
          decoration: BoxDecoration(
            gradient: LinearGradient(
              begin: top ? Alignment.topCenter : Alignment.bottomCenter,
              end: top ? Alignment.bottomCenter : Alignment.topCenter,
              colors: const [Colors.black, Colors.black87, Colors.transparent],
              stops: const [0, .62, 1],
            ),
          ),
          child: SingleChildScrollView(
            reverse: !top,
            padding: EdgeInsets.fromLTRB(16, top ? 6 : 26, 16, top ? 30 : 8),
            child: child,
          ),
        ),
      ),
    );
    return Stack(
      fit: StackFit.expand,
      children: [
        _surfaceOf(view, player, () => exitFullscreen(context)),
        if (!_controls) FullscreenMic(store, controls: false),
        if (_controls) ...[
          overlay(
            top: true,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                TalkStatus(store),
                _header(view),
                if (store.watch.room?.localOnly == true && view.banner != null)
                  _banner(view.banner!, view.tone),
              ],
            ),
          ),
          overlay(
            top: false,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                _seek(view),
                Wrap(
                  alignment: WrapAlignment.spaceBetween,
                  spacing: 16,
                  runSpacing: 4,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Wrap(
                      spacing: 8,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: [
                        ...transport,
                        Text(
                          '${view.positionText} / ${view.durationText}',
                          style: Lalia.time.copyWith(color: look.text),
                        ),
                      ],
                    ),
                    if (view.controlLine.isNotEmpty || controls.isNotEmpty)
                      Wrap(
                        spacing: 16,
                        crossAxisAlignment: WrapCrossAlignment.center,
                        children: [
                          if (view.controlLine.isNotEmpty)
                            Text(
                              view.controlLine,
                              style: TextStyle(color: look.text),
                            ),
                          for (final b in controls)
                            RoomAction(store: store, button: b),
                        ],
                      ),
                    m.Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Flexible(
                          child: SizedBox(
                            width: 230,
                            child: MediaControls(device: store.player),
                          ),
                        ),
                        if (wide)
                          Text(
                            'Esc · Back to panes',
                            style: TextStyle(color: look.soft),
                          ),
                      ],
                    ),
                  ],
                ),
              ],
            ),
          ),
        ],
      ],
    );
  }

  Widget _row(List<Widget> children) => Padding(
    padding: const EdgeInsets.only(top: 8),
    child: Wrap(
      spacing: 8,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: children,
    ),
  );

  /// As in the visual reference: the way back, the title, and the state
  /// with the audience.
  Widget _header(RoomView view) {
    final look = Look.of(context);
    final status = [
      if (store.watch.network && view.chat != null)
        store.state.labelName(view.chat!),
      view.statusLine,
    ].join(' · ');
    final narrow = MediaQuery.sizeOf(context).width < 480;
    return Container(
      constraints: const BoxConstraints(minHeight: 38),
      padding: const EdgeInsets.symmetric(horizontal: 6),
      decoration: _fullscreen
          ? null
          : BoxDecoration(
              border: Border(bottom: BorderSide(color: look.line)),
            ),
      child: m.Row(
        children: [
          if (_fullscreen)
            Hint.button(
              'Back to panes (Esc)',
              const Glyph(Icons.arrow_back_ios_new, size: 18),
              () => exitFullscreen(context),
              padding: EdgeInsets.zero,
              constraints: iconButtonSize(context, 32),
            )
          else
            Semantics(
              identifier: ident('watch-action', 'close'),
              container: true,
              child: Hint.button(
                'Return to chat',
                const Glyph(Icons.chevron_left, size: 18),
                () => store.watching(const PanelClosed()),
                padding: EdgeInsets.zero,
                constraints: iconButtonSize(context, 32),
                color: look.soft,
              ),
            ),
          Expanded(
            flex: narrow ? 3 : 1,
            child: Text(
              view.title.isEmpty ? 'Watch together' : view.title,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: 17,
                fontWeight: FontWeight.w600,
                color: look.chrome,
              ),
            ),
          ),
          if (_fullscreen)
            const SizedBox(height: 18, child: VerticalDivider(width: 32))
          else
            const SizedBox(width: 10),
          Expanded(
            flex: 2,
            child: Semantics(
              identifier: 'watch-status',
              container: true,
              liveRegion: true,
              child: Hint(
                status,
                child: Text(
                  narrow ? view.status : status,
                  textAlign: TextAlign.end,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: _fullscreen ? 15 : 13,
                    color: _toneColor(context, view.tone),
                  ),
                ),
              ),
            ),
          ),
          if (!_fullscreen && view.members.isNotEmpty)
            MenuAnchor(
              key: ValueKey(store.watch.room?.session),
              builder: (_, menu, _) => Semantics(
                identifier: 'watch-viewers',
                container: true,
                expanded: menu.isOpen,
                child: Hint.button(
                  menu.isOpen ? 'Hide viewers' : 'Show viewers',
                  const Glyph(Icons.people_outline, size: 18),
                  menu.isOpen ? menu.close : menu.open,
                  padding: EdgeInsets.zero,
                  constraints: iconButtonSize(context, 32),
                ),
              ),
              menuChildren: [
                for (final member in view.members)
                  Semantics(
                    identifier: ident('watch-member', member.id),
                    container: true,
                    child: Padding(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 14,
                        vertical: 6,
                      ),
                      child: Text(
                        [member.label, ...member.roles].join(' · '),
                        style: TextStyle(fontSize: 13, color: look.text),
                      ),
                    ),
                  ),
              ],
            ),
        ],
      ),
    );
  }

  Widget _banner(String text, Tone tone) => Semantics(
    identifier: 'watch-banner',
    container: true,
    liveRegion: true,
    child: Container(
      margin: const EdgeInsets.only(bottom: 8),
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
      decoration: BoxDecoration(
        color: Look.of(context).panelRaised,
        borderRadius: BorderRadius.circular(Lalia.radius),
        border: Border.all(color: _toneColor(context, tone)),
      ),
      child: Text(text, style: TextStyle(color: Look.of(context).text)),
    ),
  );

  Widget _explanation(Explanation e) => Semantics(
    identifier: 'watch-error',
    container: true,
    explicitChildNodes: true,
    liveRegion: true,
    child: Container(
      margin: const EdgeInsets.only(bottom: 8),
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
      decoration: BoxDecoration(
        color: Look.of(context).panelRaised,
        borderRadius: BorderRadius.circular(Lalia.radius),
        border: Border.all(color: Look.of(context).danger),
      ),
      child: Wrap(
        spacing: 8,
        runSpacing: 4,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          Text(e.text, style: TextStyle(color: Look.of(context).text)),
          Semantics(
            identifier: 'watch-dismiss',
            container: true,
            child: TextButton(
              onPressed: () => store.watching(const ProblemDismissed()),
              child: Text(
                'OK',
                style: Lalia.privateFonts
                    ? TextStyle(fontFeatures: Lalia.capitals)
                    : null,
              ),
            ),
          ),
        ],
      ),
    ),
  );

  /// The sample collection: picking a title starts nothing.
  Widget _titles(RoomView view) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      Padding(
        padding: const EdgeInsets.only(bottom: 6),
        child: Text(
          view.titlesLine,
          style: TextStyle(color: Look.of(context).soft),
        ),
      ),
      for (final t in view.titles)
        Pressable(
          identifier: ident('watch-title', t.id),
          selected: view.chosen == t.id,
          label: '${t.title}, ${time(t.durationMs)}',
          onTap: () => store.watching(TitleChosen(t.id)),
          radius: Lalia.radius,
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
            decoration: BoxDecoration(
              // The chosen title is marked by more than its colour.
              border: Border(
                left: BorderSide(
                  width: 3,
                  color: view.chosen == t.id
                      ? Look.of(context).accent
                      : Colors.transparent,
                ),
              ),
            ),
            // Let the duration take its own line rather than squeeze
            // the title out of a narrow room at a large text size.
            child: Wrap(
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: 8,
              children: [
                Text(t.title, style: TextStyle(color: Look.of(context).text)),
                Text(
                  time(t.durationMs),
                  style: Lalia.time.copyWith(color: Look.of(context).soft),
                ),
              ],
            ),
          ),
        ),
    ],
  );

  /// Where the picture is: the player's texture, in its own shape
  /// within the surface's, or where there is none the title, whether it
  /// moves, and the time.  Tab brings the keyboard to it, and then
  /// Space plays or pauses and the arrows seek, each only as far as the
  /// room offers it. A single click in the room never takes the keyboard
  /// from the composer. In fullscreen it hides or shows the controls.
  Widget _surfaceOf(RoomView view, PlayerView? player, VoidCallback? toggle) {
    const look = Look.standard;
    final room = store.watch.room;
    final texture = player?.texture;
    final waiting = texture != null && (player?.waiting ?? false);
    final timeText = Text(
      '${view.positionText} / ${view.durationText}',
      key: const ValueKey('watch-time'),
      style: Lalia.time.copyWith(color: look.text),
    );
    final state = view.ended
        ? 'The end'
        : view.playing
        ? 'Playing'
        : view.status == 'Syncing'
        ? 'Syncing'
        : 'Paused';
    final surface = Semantics(
      identifier: 'watch-surface',
      container: true,
      focusable: true,
      focused: _surface.hasFocus,
      label:
          '${view.title}, ${waiting ? 'Buffering' : state}, '
          '${view.positionText} of ${view.durationText}',
      excludeSemantics: true,
      child: Focus(
        autofocus: _fullscreen,
        focusNode: _surface,
        onKeyEvent: (_, event) => _onKey(event, room, toggle),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onDoubleTap: toggle,
          onTap: _fullscreen
              ? () {
                  _surface.requestFocus();
                  setState(() => _controls = !_controls);
                }
              : null,
          child: Container(
            decoration: BoxDecoration(
              color: Colors.black,
              border: _fullscreen
                  ? null
                  : Border.all(
                      color: _surface.hasFocus ? look.accent : look.line,
                      width: _surface.hasFocus ? 2 : 1,
                    ),
            ),
            child: texture != null
                ? Stack(
                    alignment: Alignment.center,
                    children: [
                      Center(
                        child: AspectRatio(
                          aspectRatio: player?.aspect ?? 16 / 9,
                          child: Texture(textureId: texture),
                        ),
                      ),
                      if (waiting)
                        const SizedBox(
                          width: 32,
                          height: 32,
                          child: CircularProgressIndicator(strokeWidth: 3),
                        ),
                      if (!_fullscreen)
                        Align(
                          alignment: Alignment.bottomLeft,
                          child: FittedBox(
                            fit: BoxFit.scaleDown,
                            child: Container(
                              color: Colors.black87,
                              padding: const EdgeInsets.symmetric(
                                horizontal: 6,
                                vertical: 2,
                              ),
                              child: timeText,
                            ),
                          ),
                        ),
                    ],
                  )
                // Whatever the size of the person's text, all of it shows.
                : FittedBox(
                    fit: BoxFit.scaleDown,
                    child: Padding(
                      padding: const EdgeInsets.all(8),
                      child: Column(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Text(
                            view.title,
                            style: TextStyle(color: look.text, fontSize: 16),
                          ),
                          Text(state, style: TextStyle(color: look.soft)),
                          timeText,
                        ],
                      ),
                    ),
                  ),
          ),
        ),
      ),
    );
    return OnPicture(child: surface);
  }

  /// The seek bar where seeking is offered; otherwise how far along the
  /// playhead is, to read only.
  Widget _seek(RoomView view) {
    final look = Look.of(context);
    final room = store.watch.room;
    final duration = (view.durationMs ?? 0).toDouble();
    final value = '${view.positionText} of ${view.durationText}';
    final track = view.canSeek && duration > 0
        ? Semantics(
            identifier: 'watch-seek',
            container: true,
            child: Slider(
              padding: const EdgeInsets.symmetric(horizontal: 12),
              max: duration,
              value: (view.positionMs ?? 0).toDouble().clamp(0, duration),
              semanticFormatterCallback: (ms) => time(ms.round()),
              onChangeStart: (_) => _dragging = room,
              onChanged: (ms) {
                store.watching(
                  ScrubMoved(ms.round()),
                  observed: _dragging ?? room,
                );
                // An arrow key on the bar is a move and a letting go
                // in one; only a drag has an end of its own.
                if (_dragging == null) {
                  store.watching(const ScrubEnded(), observed: room);
                }
              },
              onChangeEnd: (_) {
                store.watching(const ScrubEnded(), observed: _dragging ?? room);
                _dragging = null;
              },
            ),
          )
        : Semantics(
            identifier: 'watch-seek',
            container: true,
            label: 'Position',
            value: value,
            readOnly: true,
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 8),
              child: LinearProgressIndicator(
                value: view.fraction,
                minHeight: 4,
                color: look.accent,
                backgroundColor: look.line,
              ),
            ),
          );
    final group = view.groupMs;
    if (group == null || duration <= 0) return track;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(
          'Group · ${time(group)}',
          textAlign: TextAlign.end,
          style: Lalia.time.copyWith(color: look.warning),
        ),
        Stack(
          alignment: Alignment.center,
          children: [
            track,
            IgnorePointer(
              child: Padding(
                padding: EdgeInsets.symmetric(
                  horizontal: view.canSeek ? 12 : 0,
                ),
                child: Align(
                  alignment: AlignmentDirectional(2 * group / duration - 1, 0),
                  child: Semantics(
                    identifier: 'watch-group',
                    container: true,
                    label: 'Group position',
                    value: time(group),
                    child: Container(
                      width: 5,
                      height: 14,
                      decoration: BoxDecoration(
                        color: look.warning,
                        border: Border.all(color: look.panel),
                        borderRadius: BorderRadius.circular(3),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ],
        ),
      ],
    );
  }
}
