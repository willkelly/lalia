import 'package:flutter/material.dart' hide Row;
import 'package:flutter/material.dart' as m show Row;
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';

import '../core/protocol.dart' show WatchRoom;
import 'ident.dart';
import 'media_controls.dart';
import 'model.dart';
import 'pane.dart' show Glyph, iconButtonSize, iconScale;
import 'player.dart';
import 'sidebar.dart' show OffButton, Pressable;
import 'store.dart';
import 'theme.dart';
import 'watch.dart';

// The widgets of watching together (W03).  They draw [watchView] and send
// what is pressed to [watchStep]; they decide nothing.  The picture is
// the texture of this device's player where there is one
// ([playerView]), and else a dark surface that shows where the playhead
// is.

Color _toneColor(Tone tone) => switch (tone) {
  Tone.good => Lalia.accent,
  Tone.attention => Lalia.warning,
  Tone.problem => Lalia.danger,
  Tone.plain => Lalia.soft,
};

/// One of the view's buttons, named `watch-action:<op>`.
class RoomAction extends StatelessWidget {
  const RoomAction({super.key, required this.store, required this.button});

  final Store store;
  final RoomButton button;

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
        child: button.primary
            ? FilledButton(onPressed: onPressed, child: label)
            : OutlinedButton(onPressed: onPressed, child: label),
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
        tooltip: true,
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
        decoration: const BoxDecoration(
          color: Lalia.panelRaised,
          border: Border(bottom: BorderSide(color: Lalia.line)),
        ),
        child: Wrap(
          spacing: 8,
          runSpacing: 4,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            const Glyph(Icons.live_tv_outlined, size: 18, color: Lalia.accent),
            Text(invite.text, style: const TextStyle(color: Lalia.text)),
            if (view.waiting != null)
              Text(view.waiting!, style: const TextStyle(color: Lalia.soft)),
            for (final b in invite.buttons) RoomAction(store: store, button: b),
          ],
        ),
      ),
    );
  }
}

/// The room in the title bar for as long as there is one to return to,
/// its panel open or not: "Alpine Light · In sync".
class RoomChip extends StatelessWidget {
  const RoomChip({super.key, required this.store});

  final Store store;

  @override
  Widget build(BuildContext context) {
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
      child: Tooltip(
        message: 'Return to the room',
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
                  color: _toneColor(view.tone),
                ),
                const SizedBox(width: 5),
                Text(
                  chip,
                  maxLines: 1,
                  style: TextStyle(fontSize: 13, color: _toneColor(view.tone)),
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
    final player = store.playerShown;
    final view = watchView(store.watch, nowMs: store.now(), player: player);
    final note = player?.note, fetch = player?.fetch;
    final unsynced = player?.unsynced;
    _tick(view.playing);
    final explanation = view.explanation;
    final transport = [
      for (final op in const ['play', 'pause', 'set_rate']) ?view.button(op),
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
      return _wideScreen(view, player, [
        ...transport,
        ?view.button('pause_for_me'),
        ?view.button('rejoin'),
      ]);
    }
    final others = [
      for (final b in view.buttons)
        if (!transport.contains(b)) b,
    ];
    final panel = Semantics(
      identifier: 'watch',
      container: true,
      explicitChildNodes: true,
      label: 'Watch together',
      child: Container(
        color: Lalia.panel,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _header(view),
            Expanded(
              child: SingleChildScrollView(
                padding: const EdgeInsets.all(12),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    if (view.banner != null) _banner(view.banner!, view.tone),
                    if (explanation != null) _explanation(explanation),
                    if (view.titles.isNotEmpty)
                      _titles(view)
                    else if (view.hint case final hint?)
                      Semantics(
                        identifier: 'watch-hint',
                        container: true,
                        child: Text(
                          hint,
                          style: const TextStyle(color: Lalia.soft),
                        ),
                      )
                    else if (view.exists && view.durationMs != null) ...[
                      _surfaceOf(
                        view,
                        player,
                        expandable ? _enterFullscreen : null,
                      ),
                      if (expandable)
                        MediaControls(
                          device: store.player,
                          enterFullscreen: _enterFullscreen,
                        ),
                      // Said once: while syncing the banner has it.
                      if (note != null &&
                          (unsynced == null || view.banner != unsynced))
                        Semantics(
                          identifier: 'watch-player',
                          container: true,
                          liveRegion: true,
                          child: Padding(
                            padding: const EdgeInsets.only(top: 6),
                            child: Text(
                              note,
                              style: const TextStyle(color: Lalia.warning),
                            ),
                          ),
                        ),
                      if (player?.silent ?? false)
                        Semantics(
                          identifier: 'watch-player-sound',
                          container: true,
                          child: const Padding(
                            padding: EdgeInsets.only(top: 6),
                            child: Text(
                              'No sound on this device',
                              style: TextStyle(fontSize: 13, color: Lalia.soft),
                            ),
                          ),
                        ),
                      if (player != null &&
                          (player.canReload || player.canRetry))
                        _reload(player),
                      if (fetch != null)
                        _row([
                          Semantics(
                            identifier: 'watch-fetch',
                            container: true,
                            child: OutlinedButton(
                              onPressed: () => store.dispatch(
                                ShowFiles(fetch.chat, first: fetch),
                              ),
                              child: const Text('Show the file'),
                            ),
                          ),
                        ]),
                      _seek(view),
                      if (transport.isNotEmpty || view.controlLine.isNotEmpty)
                        _row([
                          for (final b in transport)
                            RoomAction(store: store, button: b),
                          if (view.controlLine.isNotEmpty)
                            Text(
                              view.controlLine,
                              style: const TextStyle(color: Lalia.soft),
                            ),
                        ]),
                    ],
                    if (view.asked != null)
                      Padding(
                        padding: const EdgeInsets.only(top: 8),
                        child: Text(
                          view.asked!,
                          style: const TextStyle(color: Lalia.warning),
                        ),
                      ),
                    if (view.waiting != null)
                      Padding(
                        padding: const EdgeInsets.only(top: 8),
                        child: Text(
                          view.waiting!,
                          style: const TextStyle(color: Lalia.soft),
                        ),
                      ),
                    if (others.isNotEmpty)
                      _row([
                        for (final b in others)
                          RoomAction(store: store, button: b),
                      ]),
                    if (view.members.isNotEmpty) _members(view),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );
    // Scrolling a long list of requests moves earlier buttons above the
    // fixed header. Keep Tab in reading order regardless of scroll offset.
    return store.watch.network
        ? FocusTraversalGroup(
            policy: WidgetOrderTraversalPolicy(),
            child: panel,
          )
        : panel;
  }

  Widget _wideScreen(
    RoomView view,
    PlayerView player,
    List<RoomButton> buttons,
  ) {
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
        if (_controls) ...[
          overlay(
            top: true,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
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
                        for (final b in buttons)
                          RoomAction(store: store, button: b),
                        Text(
                          '${view.positionText} / ${view.durationText}',
                          style: Lalia.time.copyWith(color: Lalia.text),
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
                              style: const TextStyle(color: Lalia.text),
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
                          const Text(
                            'Esc · Back to panes',
                            style: TextStyle(color: Lalia.soft),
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

  /// The ways to open the file afresh.  "Reload this video" is there,
  /// first and so in one place, for as long as there is a player; "Try
  /// again" beside it keeps its room while it is not offered, so that
  /// nothing moves when it is.
  Widget _reload(PlayerView player) => _row([
    if (player.canReload)
      Semantics(
        identifier: 'watch-player-reload',
        container: true,
        child: OutlinedButton(
          onPressed: () => store.playing(const ReloadPressed()),
          child: const Text('Reload this video'),
        ),
      ),
    Visibility(
      visible: player.canRetry,
      maintainSize: true,
      maintainAnimation: true,
      maintainState: true,
      child: Semantics(
        identifier: 'watch-player-retry',
        container: true,
        child: OutlinedButton(
          // Not offered, it takes neither a press nor the keyboard.
          onPressed: player.canRetry
              ? () => store.playing(const RetryPressed())
              : null,
          child: const Text('Try again'),
        ),
      ),
    ),
  ]);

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
  Widget _header(RoomView view) => Container(
    constraints: const BoxConstraints(minHeight: 38),
    padding: const EdgeInsets.symmetric(horizontal: 6),
    decoration: _fullscreen
        ? null
        : const BoxDecoration(
            border: Border(bottom: BorderSide(color: Lalia.line)),
          ),
    child: m.Row(
      children: [
        if (_fullscreen)
          IconButton(
            tooltip: 'Back to panes (Esc)',
            padding: EdgeInsets.zero,
            constraints: iconButtonSize(context, 32),
            onPressed: () => exitFullscreen(context),
            icon: const Glyph(Icons.arrow_back_ios_new, size: 18),
          )
        else
          Semantics(
            identifier: ident('watch-action', 'close'),
            container: true,
            child: IconButton(
              tooltip: 'Return to chat',
              padding: EdgeInsets.zero,
              constraints: iconButtonSize(context, 32),
              color: Lalia.soft,
              onPressed: () => store.watching(const PanelClosed()),
              icon: const Glyph(Icons.chevron_left, size: 18),
            ),
          ),
        Flexible(
          child: Text(
            view.title.isEmpty ? 'Watch together' : view.title,
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
            style: const TextStyle(
              fontSize: 17,
              fontWeight: FontWeight.w600,
              color: Lalia.chrome,
            ),
          ),
        ),
        if (_fullscreen)
          const SizedBox(height: 18, child: VerticalDivider(width: 32))
        else
          const SizedBox(width: 10),
        Flexible(
          child: Semantics(
            identifier: 'watch-status',
            container: true,
            liveRegion: true,
            child: Text(
              [
                if (store.watch.network && view.chat != null)
                  store.state.labelName(view.chat!),
                view.statusLine,
                if (view.hostLine.isNotEmpty) view.hostLine,
              ].join(' · '),
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: _fullscreen ? 15 : 13,
                color: _toneColor(view.tone),
              ),
            ),
          ),
        ),
      ],
    ),
  );

  Widget _banner(String text, Tone tone) => Semantics(
    identifier: 'watch-banner',
    container: true,
    liveRegion: true,
    child: Container(
      margin: const EdgeInsets.only(bottom: 8),
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
      decoration: BoxDecoration(
        color: Lalia.panelRaised,
        borderRadius: BorderRadius.circular(Lalia.radius),
        border: Border.all(color: _toneColor(tone)),
      ),
      child: Text(text, style: const TextStyle(color: Lalia.text)),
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
        color: Lalia.panelRaised,
        borderRadius: BorderRadius.circular(Lalia.radius),
        border: Border.all(color: Lalia.danger),
      ),
      child: Wrap(
        spacing: 8,
        runSpacing: 4,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          Text(e.text, style: const TextStyle(color: Lalia.text)),
          Semantics(
            identifier: 'watch-dismiss',
            container: true,
            child: TextButton(
              onPressed: () => store.watching(const ProblemDismissed()),
              child: const Text(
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
        child: Text(view.titlesLine, style: const TextStyle(color: Lalia.soft)),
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
                      ? Lalia.accent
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
                Text(t.title, style: const TextStyle(color: Lalia.text)),
                Text(
                  time(t.durationMs),
                  style: Lalia.time.copyWith(color: Lalia.soft),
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
    final room = store.watch.room;
    final texture = player?.texture;
    final waiting = texture != null && (player?.waiting ?? false);
    final timeText = Text(
      '${view.positionText} / ${view.durationText}',
      key: const ValueKey('watch-time'),
      style: Lalia.time.copyWith(color: Lalia.text),
    );
    final state = view.ended
        ? 'The end'
        : view.playing
        ? 'Playing'
        : view.status == 'Syncing'
        ? 'Syncing'
        : 'Paused';
    final icon = view.ended
        ? Icons.stop_circle_outlined
        : view.playing
        ? Icons.play_circle_outline
        : Icons.pause_circle_outline;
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
                      color: _surface.hasFocus ? Lalia.accent : Lalia.line,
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
                              color: Colors.black54,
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
                            style: const TextStyle(
                              color: Lalia.text,
                              fontSize: 16,
                            ),
                          ),
                          Glyph(icon, size: 56, color: Lalia.text),
                          Text(
                            state,
                            style: const TextStyle(color: Lalia.soft),
                          ),
                          timeText,
                        ],
                      ),
                    ),
                  ),
          ),
        ),
      ),
    );
    return _fullscreen
        ? surface
        : AspectRatio(aspectRatio: 16 / 9, child: surface);
  }

  /// The seek bar where seeking is offered; otherwise how far along the
  /// playhead is, to read only.
  Widget _seek(RoomView view) {
    final room = store.watch.room;
    final duration = (view.durationMs ?? 0).toDouble();
    final value = '${view.positionText} of ${view.durationText}';
    return Padding(
      padding: const EdgeInsets.only(top: 6),
      child: view.canSeek && duration > 0
          ? Semantics(
              identifier: 'watch-seek',
              container: true,
              child: Slider(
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
                  store.watching(
                    const ScrubEnded(),
                    observed: _dragging ?? room,
                  );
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
                  color: Lalia.accent,
                  backgroundColor: Lalia.line,
                ),
              ),
            ),
    );
  }

  Widget _members(RoomView view) => Padding(
    padding: const EdgeInsets.only(top: 10),
    child: Wrap(
      spacing: 6,
      runSpacing: 4,
      children: [
        for (final member in view.members)
          Semantics(
            identifier: ident('watch-member', member.id),
            container: true,
            label: [member.label, ...member.roles].join(', '),
            excludeSemantics: true,
            child: Container(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
              decoration: BoxDecoration(
                color: Lalia.chip,
                borderRadius: BorderRadius.circular(Lalia.radius),
                border: Border.all(color: Lalia.chipLine),
              ),
              child: Text(
                [member.label, ...member.roles].join(' · '),
                style: const TextStyle(fontSize: 13, color: Lalia.text),
              ),
            ),
          ),
      ],
    ),
  );
}
