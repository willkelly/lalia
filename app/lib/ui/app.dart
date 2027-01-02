import 'dart:async';
import 'dart:math';
import 'dart:ui' show AppExitResponse;

import 'package:flutter/foundation.dart'
    show TargetPlatform, defaultTargetPlatform, kIsWeb;
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart' hide Row, Dialog, Badge;
import 'package:flutter/material.dart' as m show Row;
import 'package:flutter/rendering.dart' show RenderMetaData;
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';

import '../core/core.dart' show CoreFailure, DiskIoFailure;
import '../core/line_core.dart' show HistoryRecovery, RecoveryStatus;
import '../core/network_pairing.dart' show FriendProfile;
import '../core/open_io.dart'
    show askToClose, closeWindow, endOf, finishUpdate, leaveApp;
import '../core/voice.dart' show VoiceCore;
import '../core/protocol.dart'
    show
        generalChannel,
        PaneLayout,
        PeerRoute,
        safeChannel,
        SavedPane,
        Snapshot;
import 'alert_session.dart';
import 'appearance.dart' show TrialBar;
import 'calendar_time.dart' show relativeTime, restOfDay;
import 'desktop_alerts.dart';
import 'desktop_files.dart';
import 'desktop_media.dart';
import 'dialogs.dart';
import 'extension_pane.dart' show ExtensionPane, PaneDrafts;
import 'file_browser.dart';
import 'file_card.dart' show byteSize;
import 'friend_networks.dart';
import 'hint.dart';
import 'ident.dart';
import 'key_fence.dart';
import 'keys.dart';
import 'members.dart';
import 'layout_sides.dart';
import 'message_text.dart';
import 'model.dart';
import 'pane.dart';
import 'replacement.dart';
import 'room.dart';
import 'scenario.dart';
import 'share.dart';
import 'sidebar.dart';
import 'store.dart';
import 'theme.dart';
import 'voice.dart';
import 'windows_notifications.dart';

part 'safe_mode_screen.dart';
part 'title_bar.dart';

/// Widths from the wireframe: at or below [narrowWidth] only the active
/// pane shows; at or below [drawerWidth] the sidebar becomes a drawer.
const double narrowWidth = 955;
const double drawerWidth = 720;

/// A wider window shows two columns side by side, and one more for each
/// [columnWidth] of window it has beyond two of them.
const double columnWidth = 480;

/// How far the pointer scrolls sideways to move the strip by a column.
const double stripNotch = 100;

/// The height of a column's lower edge, where a dragged column is
/// dropped to be stacked under it (N02).
const double stackEdge = 96;

/// How many columns a window [width] wide shows side by side.
int fitFor(double width) =>
    width <= narrowWidth ? 1 : max(2, width ~/ columnWidth);

/// Below the minimum usable width the chat list goes into its normal drawer.
class LayoutFit {
  LayoutFit(BuildContext context, SharedLayout layout, double width) {
    double sideWidth(LayoutColumn column) => column.items.single.collapsed
        ? buttonSize(context, 40)
        : switch (column.width) {
            ColumnWidth.automatic => (width * .2).clamp(216.0, 260.0),
            ColumnWidth.half => 216,
            ColumnWidth.wide => 300,
            ColumnWidth.full => 360,
          };
    final sides = layout.fixed;
    final gap = Look.of(context).gap;
    final needed = sides.fold<double>(
      2 * Lalia.gap, // Outer gutters.
      (sum, c) => sum + sideWidth(c) + gap,
    );
    listOnRight = layout.right.any((c) => c.items.single.key == 'chat-list');
    final show = width > drawerWidth && width - needed >= 400;
    if (show) {
      for (final c in layout.left) {
        left[c.items.single.key] = sideWidth(c);
      }
      for (final c in layout.right) {
        right[c.items.single.key] = sideWidth(c);
      }
    }
    drawer = !left.containsKey('chat-list') && !right.containsKey('chat-list');
    fit = width <= narrowWidth
        ? 1
        : max(1, (width - (show ? needed : 2 * Lalia.gap)) ~/ 360);
  }
  final left = <String, double>{};
  final right = <String, double>{};
  late final bool drawer;
  late final bool listOnRight;
  late final int fit;
}

/// Reserve space for peeks and apply the focused column's width choice.
class StripFit {
  StripFit(
    BuildContext context,
    double width,
    int fit,
    Space space,
    List<Col> columns,
  ) {
    final first = space.columns.indexOf(columns.first);
    peekWidth = 24 * iconScale(context);
    final edge = peekWidth + Look.of(context).gap;
    final edges = fit > 1 && width >= 300 * columns.length + 2 * edge;
    left = edges && first > 0;
    right = edges && first + columns.length < space.columns.length;
    final solo = fit > 1 && space.columns.length == 1;
    final inset = !solo
        ? 0.0
        : switch (space.column!.width) {
            ColumnWidth.automatic || ColumnWidth.full => 0.0,
            ColumnWidth.half => width / 4,
            ColumnWidth.wide => width / 6,
          };
    padding = EdgeInsets.only(
      left: left ? edge : inset,
      right: right ? edge : inset,
    );
  }

  late final double peekWidth;
  late final bool left, right;
  late final EdgeInsets padding;

  static double columnWidth(
    double width,
    double gap,
    List<Col> columns,
    Col? focus,
    int index,
  ) {
    final available = width - (columns.length - 1) * gap;
    if (columns.length != 2 || focus?.width != ColumnWidth.wide) {
      return available / columns.length;
    }
    final neighbour = min(available / 2, max(320.0, available / 3));
    return columns[index] == focus ? available - neighbour : neighbour;
  }
}

/// Leaves the chats of [store] for another screen, the way the window closes:
/// everything is saved before [then], and if something cannot be, they stay
/// until [button] is pressed again. The shell is there as long as [LaliaApp]
/// is, also under a dialog. If the end fails, [restart] says what helps.
Future<void> leaveChats(
  Store store,
  String button,
  VoidCallback then, {
  required String restart,
}) => _shellOf(
  store,
).currentState!._closeForSetup(button, then, restart: restart);

String _reopenButton(Snapshot core) =>
    core.recoveryReady ? 'Resume chat' : 'Check again';

GlobalObjectKey<ShellState> _shellOf(Store store) => GlobalObjectKey(store);

class LaliaApp extends StatelessWidget {
  const LaliaApp({
    super.key,
    required this.store,
    this.passOn = false,
    this.demo = false,
    this.onOpenSetup,
    this.onRecoveryFolder,
    this.onReopenChat,
    this.networks,
    this.around,
    this.look = Look.standard,
  });

  /// Drawn around the whole window, also around its dialogs.
  final TransitionBuilder? around;
  final Look look;

  final Store store;
  final bool demo;
  final void Function({required bool showAlerts})? onOpenSetup;
  final Future<void> Function(String)? onRecoveryFolder;
  final VoidCallback? onReopenChat;
  final FriendNetworks? networks;

  /// Whether what is typed into a composer the keyboard is leaving is
  /// passed on to the active item's: in a browser, where the keys come
  /// through the input that has the page's focus.  Elsewhere the
  /// platform's runner keeps keys in order around a change of focus.
  final bool passOn;

  @override
  Widget build(BuildContext context) => ValueListenableBuilder(
    valueListenable: store.theme,
    builder: (context, theme, home) => MaterialApp(
      title: 'Lalia',
      debugShowCheckedModeBanner: false,
      theme: (theme?.look ?? look).theme(),
      themeAnimationDuration: Duration.zero,
      builder: around,
      home: home,
    ),
    child: Shell(
      key: _shellOf(store),
      store: store,
      passOn: passOn,
      demo: demo,
      onOpenSetup: onOpenSetup,
      onRecoveryFolder: onRecoveryFolder,
      onReopenChat: onReopenChat,
      networks: networks,
    ),
  );
}

/// The window.  It owns what must outlive a pane (each conversation's
/// text controller and focus node) and turns keys, focus and size into
/// events; everything else is drawn from [Store.state].
class Shell extends StatefulWidget {
  const Shell({
    super.key,
    required this.store,
    required this.passOn,
    this.demo = false,
    this.onOpenSetup,
    this.onRecoveryFolder,
    this.onReopenChat,
    this.networks,
  });

  final Store store;
  final bool passOn;
  final bool demo;
  final void Function({required bool showAlerts})? onOpenSetup;
  final Future<void> Function(String)? onRecoveryFolder;
  final VoidCallback? onReopenChat;
  final FriendNetworks? networks;

  @override
  State<Shell> createState() => ShellState();
}

class ShellState extends State<Shell> {
  /// The text box of a chat has one for its draft and one for the message
  /// being edited, so that no late change of one reaches the other.
  final Map<(String chat, String? edit), DraftController> _controllers = {};
  final _paneDrafts = PaneDrafts();
  final Map<String, FocusNode> _focus = {};
  final _headerFocus = FocusNode(debugLabel: 'header');
  // Friends is a workspace, not a modal. Tab must reach the call bar.
  final _friendsFocus = FocusScopeNode(
    traversalEdgeBehavior: TraversalEdgeBehavior.parentScope,
  );
  late final AppLifecycleListener _lifecycle;

  Store get store => widget.store;
  UiState get state => store.state;
  bool _closing = false;
  Map<int, PendingDrop> _drops = const {};
  bool _missedDrop = false;
  final _soundMenu = MenuController();
  String? _closeError;
  bool _switching = false;

  Future<void> _switchNetwork(FriendProfile target, String recipient) async {
    final networks = widget.networks!;
    final source = friendProfile(networks.profiles.profile, state);
    final dialog = state.dialog;
    if (_closing ||
        source == null ||
        !state.inFriends ||
        dialog is! MembersDialog ||
        dialog.review != null ||
        dialog.scope != state.memberScope ||
        !networks.listed.contains(target) ||
        store.usingMedia) {
      return;
    }
    _switching = true;
    _stopInput();
    try {
      final closed = await _exitForSetup('Switch network');
      if (!mounted) return;
      if (!closed) {
        _switching = false;
        _resumeInput();
        return;
      }
      await networks.switchTo(source, target, recipient, dialog.query);
    } on Object catch (error, stack) {
      _trace(error, stack);
      if (mounted) {
        setState(
          () => _closeError =
              'Could not switch networks or reopen chat. Restart Lalia.',
        );
      }
    }
  }

  Future<void> _openSetup() async {
    final dialog = state.dialog;
    if (_closing || dialog is! NetworkSetupDialog) return;
    await _closeForSetup(
      setupButton(alerts: dialog.alerts),
      () => widget.onOpenSetup!(showAlerts: dialog.alerts),
    );
  }

  /// From here on the window takes nothing that could not be saved, and it
  /// shows that. A field would take letters until the next frame.
  void _stopInput() {
    setState(() => _closing = true);
    _announce();
    FocusManager.instance
      ..primaryFocus?.unfocus()
      ..applyFocusChangesIfNeeded();
  }

  void _resumeInput() {
    // The save may have held frames back. Record the current one before
    // reattaching; none of those arrivals is a new call.
    if (_usesSessions) _announce();
    setState(() => _closing = false);
    _onState();
    if (_missedDrop) {
      _missedDrop = false;
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(
          content: Text('The file was not added while closing. Try again.'),
        ),
      );
    }
  }

  /// The window stays, for what comes next.
  Future<bool> _exitForSetup(String button) => store.requestExit(
    button: button,
    closeWindow: () => closeWindow(store.core, () async {}),
  );

  Future<void> _closeForSetup(
    String button,
    VoidCallback afterClose, {
    String restart = _restartSetup,
  }) async {
    if (_closing) return;
    _stopInput();
    try {
      final closed = await _exitForSetup(button);
      if (!mounted) return;
      if (closed) {
        afterClose();
      } else {
        _resumeInput();
      }
    } on Object catch (error, stack) {
      _failedClose(error, stack, restart);
    }
  }

  /// For the log that a person can send, as for a fault that nobody caught:
  /// its kind and place. The words stay out, also of the console of a finished
  /// app, as they can hold what somebody wrote.
  static void _trace(Object error, StackTrace stack) =>
      FlutterError.reportError(
        FlutterErrorDetails(exception: error, stack: stack, silent: true),
      );

  static const _restartSetup = 'Restart Lalia in Network setup.';

  void _failedClose(
    Object error,
    StackTrace stack, [
    String restart = _restartSetup,
  ]) {
    _trace(error, stack);
    if (!mounted) return;
    setState(() {
      _closing = true;
      _closeError = switch (error) {
        CoreFailure(:final reason) => reason,
        _ when state.core.recoveryHold =>
          'Lalia couldn’t confirm the recovery. Keep this folder and reopen it to check recovery.',
        _ => 'Could not close chat cleanly. $restart',
      };
    });
    _announce();
  }

  Future<AppExitResponse> _requestExit() async {
    final answer = await _answerExit();
    if (answer == AppExitResponse.cancel) {
      await finishUpdate(store.core, leaving: false);
    }
    return answer;
  }

  Future<AppExitResponse> _answerExit() async {
    if (_switching && _closeError == null) return AppExitResponse.cancel;
    final wasClosing = _closing;
    if (!wasClosing) _stopInput();
    try {
      if (await store.requestExit(
        closeWindow: () => closeWindow(store.core, () => _window('drain')),
      )) {
        await finishUpdate(store.core, leaving: true);
        if (_mac) {
          await _window('exitCode', endOf(store.core) ?? 0);
        } else if (endOf(store.core) case final code? when _windows) {
          await _window('exitCode', code);
        }
        leaveApp(store.core);
        return AppExitResponse.exit;
      }
      if (mounted && !wasClosing) _resumeInput();
      return AppExitResponse.cancel;
    } on Object catch (error, stack) {
      // Saving or starting the new version can fail after the window hid.
      await _window('show');
      _failedClose(error, stack);
      return AppExitResponse.cancel;
    }
  }

  @override
  void initState() {
    super.initState();
    desktopPaths.setMethodCallHandler(_desktopEvent);
    if (usesGtk) {
      _listenToAlerts();
    } else if (_windows) {
      _notify.setMethodCallHandler(_windowsEvent);
    }
    store.addListener(_onState);
    // An early handler, so that a key it takes never also reaches the
    // focused composer: Enter during a jump must not send.
    FocusManager.instance.addEarlyKeyEventHandler(_onKey);
    FocusManager.instance.addListener(_onFocus);
    void lifecycleChanged(AppLifecycleState s) => store.dispatch(
      WindowFocusChanged(
        s == AppLifecycleState.resumed,
        hidden:
            s != AppLifecycleState.resumed && s != AppLifecycleState.inactive,
      ),
    );
    _lifecycle = AppLifecycleListener(
      onExitRequested: _requestExit,
      onResume: _checkNotifications,
      onStateChange: lifecycleChanged,
    );
    // The listener only reports changes; the window may start unfocused.
    final lifecycle = SchedulerBinding.instance.lifecycleState;
    if (lifecycle != null && lifecycle != AppLifecycleState.resumed) {
      lifecycleChanged(lifecycle);
    }
    _onState();
  }

  static const _notify = OptionalMethodChannel('lalia/notify');
  final _windows = !kIsWeb && defaultTargetPlatform == TargetPlatform.windows;
  final _mac = !kIsWeb && defaultTargetPlatform == TargetPlatform.macOS;
  bool get _usesSessions => _windows || _mac;
  late var _alerts = DesktopAlerts(bindItem: _usesSessions);
  WindowsNotifications? _notifications;
  AlertSession? _session;
  ChannelScope? _profile;
  bool _inSettings = false;
  // Another profile can take this one's place in the same window.
  bool _gone = false;

  void _checkNotifications() {
    _notifications?.check();
    _session?.check();
  }

  void _notificationSession() {
    if (state.baseline && _profile != state.channelScope) {
      if (_profile != null) {
        _detachNotifications();
        _alerts = DesktopAlerts(bindItem: true);
      }
      _profile = state.channelScope;
    }
    if (_closing || _gone || store.closed || state.coreStopped != null) {
      _detachNotifications();
      return;
    }
    final settings = state.dialog is SettingsDialog;
    if (_windows && _notifications == null) {
      _notifications = WindowsNotifications();
    } else if (_mac && _session == null) {
      _session = AlertSession(_openAlert);
    } else if (settings && !_inSettings) {
      _checkNotifications();
    }
    _inSettings = settings;
  }

  void _detachNotifications() {
    _notifications?.dispose();
    _notifications = null;
    _session?.dispose();
    _session = null;
  }

  int _windowMentions = 0;

  void _announce() {
    // The old shell releases the window in deactivate, before a replacement
    // can publish its count. Focus and notification permission don't affect it.
    if (!kIsWeb && (usesGtk || _usesSessions)) {
      final count =
          _gone || _closing || store.closed || state.coreStopped != null
          ? 0
          : state.unreadMentions ?? 0;
      if (count != _windowMentions) {
        _windowMentions = count;
        unawaited(_window('mentions', count));
      }
    }
    if (_usesSessions) _notificationSession();
    final now = state.core.alerts;
    if (now == null || !store.alertPreferencesReady) {
      _notifications?.withdraw();
      _session?.withdraw();
    }
    if (now == null || !usesGtk && !_usesSessions) return;
    // Consume numbers and rings even while detached or awaiting permission.
    // A refused exit resumes with a new session.
    final calls = _alerts.follow(
      now,
      open: _usesSessions || !_closing && !_gone,
      describe:
          !_usesSessions ||
          store.alertPreferencesReady &&
              (_notifications?.setup == NotificationSetup.ready ||
                  _session?.status.permission == AlertPermission.ready),
      sound: state.channelPrefs.messageSound,
      showText: state.channelPrefs.messageText,
      title: state.alertTitle,
      channel: state.channelLabel,
      writers: state.core.writerNames,
      time: store.signTime,
    );
    if (_usesSessions) {
      if (store.alertPreferencesReady) {
        _notifications?.deliver(calls, listed: state.listed);
        _session?.deliver(calls, state.listed);
      }
      return;
    }
    for (final call in calls) {
      unawaited(switch (call) {
        CloseAlert(:final chat) => _notify.invokeMethod<void>('close', {
          'chat': chat,
        }),
        ShowAlert(
          :final chat,
          :final title,
          :final body,
          :final fresh,
          :final ring,
        ) =>
          _notify.invokeMethod<void>('show', {
            'chat': chat,
            'title': title,
            'body': body,
            'fresh': fresh,
            'ring': ring,
          }),
      });
    }
  }

  Future<Object?> _windowsEvent(MethodCall call) async {
    if (!const {'opened', 'dismissed', 'failed'}.contains(call.method)) {
      throw MissingPluginException();
    }
    final target = _notifications?.take(call.arguments);
    if (call.method == 'failed') {
      if (target != null) _notifications?.check();
      return null;
    }
    if (call.method == 'dismissed') return null;
    return target != null &&
        _openAlert(target.chat, target.number, target.item);
  }

  bool _openAlert(String chat, int number, String item) {
    if (!mounted ||
        _closing ||
        _gone ||
        store.closed ||
        !store.alertPreferencesReady ||
        !state.listed(chat) ||
        state.core.alerts?.chats.any(
              (a) => a.chat == chat && a.number == number && a.item == item,
            ) !=
            true) {
      return false;
    }
    Navigator.of(context).popUntil((route) => route.isFirst);
    store.dispatch(OpenMessage(chat, item));
    return true;
  }

  void _listenToAlerts() {
    _notify.setMethodCallHandler(_alertCall);
    unawaited(_askSound());
  }

  /// Whatever the runner told before this shell listened.
  Future<void> _askSound() async {
    final silent = await _notify.invokeMethod<bool>('silent');
    if (mounted && silent != null) {
      store.dispatch(SoundReported(silent: silent));
    }
  }

  Future<void> _alertCall(MethodCall call) async {
    if (call case MethodCall(method: 'silent', arguments: final bool silent)) {
      store.dispatch(SoundReported(silent: silent));
      return;
    }
    if (_closing) return;
    if (call.method != 'opened') throw MissingPluginException();
    if (call.arguments case final String chat) {
      // Menus and pages of their own, also a film that fills the screen.
      Navigator.of(context).popUntil((route) => route.isFirst);
      final about = state.core.alerts?.chats.where((a) => a.chat == chat);
      store.dispatch(OpenMessage(chat, about?.firstOrNull?.item));
    }
  }

  Future<void> _window(String method, [int? count]) async {
    try {
      await const OptionalMethodChannel(
        'lalia/window',
      ).invokeMethod<void>(method, count);
    } on PlatformException {
      // Keep the window visible until normal shutdown on an older runner.
    }
  }

  @override
  void deactivate() {
    // A profile switch mounts the next shell before disposing this one.
    // Release the window channel before the new shell registers its handler.
    if (usesGtk || _usesSessions) {
      _gone = true;
      _announce();
      if (usesGtk || _windows) _notify.setMethodCallHandler(null);
    }
    desktopPaths.setMethodCallHandler(null);
    _drops = const {};
    super.deactivate();
  }

  @override
  void activate() {
    super.activate();
    desktopPaths.setMethodCallHandler(_desktopEvent);
    if (usesGtk || _usesSessions) {
      _gone = false;
      if (_windows) _notify.setMethodCallHandler(_windowsEvent);
      _announce();
      if (usesGtk) _listenToAlerts();
    }
  }

  @override
  void dispose() {
    _dateChange?.cancel();
    _lifecycle.dispose();
    _friendsFocus.dispose();
    _headerFocus.dispose();
    FocusManager.instance.removeEarlyKeyEventHandler(_onKey);
    FocusManager.instance.removeListener(_onFocus);
    store.removeListener(_onState);
    _paneDrafts.dispose();
    for (final c in _controllers.values) {
      c.dispose();
    }
    for (final f in _focus.values) {
      f.dispose();
    }
    super.dispose();
  }

  Future<int?> _desktopEvent(MethodCall call) async {
    if (call.method == 'finishDrop') {
      if (call.arguments case [int id, List<Object?> files]) {
        final drop = _drops[id];
        if (drop == null) return null;
        setState(() => _drops = Map.of(_drops)..remove(id));
        if (_closing) {
          _missedDrop = true;
        } else {
          drop.finish(files);
        }
      }
      return null;
    }
    if (_closing) return null;
    if (call.method == 'timeZoneChanged') {
      store.timeZoneChanged();
      return null;
    }
    // A window can contain several independent conversations. Target the
    // pane under the pointer, never a different one with keyboard focus.
    String? target(num x, num y) {
      if (!_onTop || _covered) return null;
      final hit = HitTestResult();
      WidgetsBinding.instance.hitTestInView(
        hit,
        Offset(x.toDouble(), y.toDouble()),
        View.of(context).viewId,
      );
      for (final entry in hit.path) {
        if (entry.target case RenderMetaData(
          metaData: (fileChat: String chat),
        )) {
          return chat;
        }
      }
      return null;
    }

    switch ((call.method, call.arguments)) {
      case ('drop', [num x, num y, Object? data]):
        dropped(context, store, target(x, y), data);
      case ('startDrop', [num x, num y]):
        final chat = target(x, y);
        if (chat == null || !state.canCompose(chat)) {
          dropped(context, store, null, null);
          return null;
        }
        final drop = PendingDrop(context, store, chat);
        setState(() => _drops = {..._drops, drop.id: drop});
        return drop.id;
      default:
        throw MissingPluginException();
    }
    return null;
  }

  DraftController controller(String chat) {
    final edit = state.conv(chat).editing?.msg;
    return _controllers.putIfAbsent((chat, edit), () {
      // With the draft it already has: one passed on to an item that
      // has not been on screen yet, say.
      final c = ComposerController();
      _show(chat, edit, c);
      c.addListener(() => _onTyped(chat, edit, c));
      return c;
    });
  }

  /// What the controller of [edit], or of the draft, shows.
  Draft? _text(String chat, String? edit) {
    final conv = state.conv(chat);
    if (edit == null) return conv.composer.draft;
    return conv.editing?.msg == edit ? conv.editing!.draft : null;
  }

  FocusNode focusNode(String chat) =>
      _focus.putIfAbsent(chat, () {
          final node = FocusNode(debugLabel: 'compose:$chat');
          // Whatever is being written in is the active item, however
          // the keyboard came to it: so that what is typed next, and
          // Enter, go where the caret is.  The keyboard leads only from
          // where the state had put it: while it is on its way to an
          // item the state has just made active, or is given back to
          // an earlier one by a menu that closes, the state leads.
          node.addListener(() {
            if (!node.hasFocus) return;
            if (chat == _focusTarget) {
              _arrived = true;
            } else if (_arrived && _onTop && state.isOpen(chat)) {
              store.dispatch(FocusItem(chat));
            }
          });
          return node;
        })
        // Tab moves within the active pane; a click activates another.
        ..skipTraversal = chat != state.activeChat;

  void _onTyped(String chat, String? edit, DraftController c) {
    final now = _text(chat, edit);
    if (now == null) return;
    final sel = c.selection;
    if (chat == _leaving) {
      // The undo stack belongs to the old field, never the new chat.
      if (c.replaying) {
        _heard = c.value;
        return;
      }
      _passOn(c.value);
      return;
    }
    if (c.beforePreedit != null && !widget.passOn) {
      if (edit == null && state.conv(chat).awaitingName) {
        store.dispatch(DraftPreedit(chat));
      }
      return;
    }
    final base = sel.isValid ? sel.baseOffset : now.base;
    final extent = sel.isValid ? sel.extentOffset : now.extent;
    if (c.text == now.text && base == now.base && extent == now.extent) return;
    store.dispatch(
      DraftChanged(
        chat,
        c.text,
        base,
        extent,
        edit: edit,
        replaying: c.replaying,
      ),
    );
  }

  /// What is typed before the keyboard has followed the active item
  /// arrives in the composer it is leaving, and is meant for the item
  /// the person has gone to, however many they went through.  The rule:
  /// every edit made in the composer being left is made instead in the
  /// active item's draft, at its caret, as if the keyboard were already
  /// there, and the draft being left stays as it was.  The platform
  /// reports the whole text and selection of the input it is attached
  /// to, so that input is left as the platform has it until the
  /// keyboard moves, and each report is read against the one before:
  /// what it put in replaces the selection there, what it deleted
  /// before the caret or after it is deleted there before or after the
  /// caret, which first takes back what was passed on.
  void _passOn(TextEditingValue now) {
    // What is still being composed is passed on when it is committed.
    if (now.composing.isValid && !now.composing.isCollapsed) return;
    final was = _heard;
    _heard = now;
    final a = was.text;
    final b = now.text;
    final to = state.activeChat;
    if (a == b || to == null || !state.canCompose(to)) return;
    final start = was.selection.isValid ? was.selection.start : a.length;
    final end = was.selection.isValid ? was.selection.end : a.length;
    // Match outside the old selection and on either side of the new
    // caret. Between identical characters only the new caret tells
    // BackSpace from Delete.
    final at = now.selection.isValid && now.selection.isCollapsed
        ? now.selection.start
        : null;
    final maxHead = min(start, at ?? b.length);
    var head = 0;
    while (head < maxHead && a.codeUnitAt(head) == b.codeUnitAt(head)) {
      head++;
    }
    final maxTail = min(a.length - end, b.length - (at ?? head));
    var tail = 0;
    while (tail < maxTail &&
        a.codeUnitAt(a.length - 1 - tail) ==
            b.codeUnitAt(b.length - 1 - tail)) {
      tail++;
    }
    // Never half of a character that takes two code units.
    bool high(int at) => b.codeUnitAt(at) & 0xFC00 == 0xD800;
    if (head > 0 && head < b.length && high(head - 1)) head--;
    if (tail > 0 && b.length - tail > head && high(b.length - tail - 1)) {
      tail--;
    }
    final put = b.substring(head, b.length - tail);
    var back = a.substring(head, start).characters.length;
    var forth = a.substring(end, a.length - tail).characters.length;
    final there = state.conv(to).box;
    final from = min(there.base, there.extent);
    final until = max(there.base, there.extent);
    // A key that only deletes deletes the selection here and no more;
    // a selection deleted there is, with none here, a character deleted.
    if (put.isEmpty && from != until) {
      back = forth = 0;
    } else if (put.isEmpty && back == 0 && forth == 0) {
      back = 1;
    }
    final before = there.text
        .substring(0, from)
        .characters
        .skipLast(back)
        .toString();
    final after = there.text.substring(until).characters.skip(forth);
    final caret = before.length + put.length;
    final text = '$before$put$after';
    store.dispatch(
      DraftChanged(to, text, caret, caret, edit: state.conv(to).editing?.msg),
    );
  }

  /// Moves the keyboard to [target]'s composer, if that is still where
  /// it should be, and ends the passing on once it has left the
  /// composer it was in.
  void _follow(String target, FocusNode node) {
    if (!mounted) return;
    final moving =
        _focusTarget == target &&
        _onTop &&
        !node.hasFocus &&
        node.context != null &&
        node.canRequestFocus;
    // The composer being left shows its own draft again while it still
    // has the keyboard, so that the platform hears of it.
    final left = _leaving;
    if (left != null &&
        (moving ||
            left == _focusTarget ||
            _focus[left]?.hasPrimaryFocus != true)) {
      _leaving = null;
      _show(left, state.conv(left).editing?.msg, controller(left));
    }
    if (moving) {
      node.requestFocus();
      // Now, not in a microtask: see where this is called from.
      FocusManager.instance.applyFocusChangesIfNeeded();
    }
  }

  /// Makes [c] show what the model has for [chat].
  void _show(String chat, String? edit, DraftController c) {
    final now = _text(chat, edit);
    if (now == null) return;
    // Keep composing through unrelated updates. During a switch let
    // GTK finish the replacement before sending the draft back to it.
    final before = c.beforePreedit;
    if (before != null &&
        (c.resettingPreedit || (!_covered && state.activeChat == chat)) &&
        before.text == now.text &&
        before.selection.baseOffset == now.base &&
        before.selection.extentOffset == now.extent) {
      return;
    }
    // Typing the selected text changes only the selection.
    if (before != null ||
        c.text != now.text ||
        c.selection.baseOffset != now.base ||
        c.selection.extentOffset != now.extent) {
      c.value = TextEditingValue(
        text: now.text,
        selection: TextSelection(
          baseOffset: now.base,
          extentOffset: now.extent,
        ),
      );
    }
  }

  /// Wake when a relative time changes or the day line stops saying "Today".
  /// Recompute after sleep, a change of the clock or a new set of messages.
  Timer? _dateChange;
  void _awaitDateChange() {
    _dateChange?.cancel();
    final now = store.wallClock();
    var delay = restOfDay(now, store.calendarOffset).inMilliseconds;
    for (final ms in store.changingTimes) {
      delay = min(delay, relativeTime(ms, now).until - now);
    }
    _dateChange = Timer(Duration(milliseconds: delay), store.dayChanged);
  }

  void _onState() {
    _paneDrafts.follow(store);
    _announce();
    _awaitDateChange();
    // No button has the keyboard when a dialog or the drawer comes to
    // cover it.  One that loses it while covered goes on telling the
    // semantics tree that it cannot take focus after it is uncovered,
    // and a click on it in a browser then loses what is typed next.
    if (_covered && _onButton) _inputTarget?.requestFocus();
    // Part of a notch turned in one space is not owed to the next.
    if (state.space != _space) _scrolled = 0;
    _space = state.space;
    final chat = state.activeChat;
    final target = _covered || state.typesInHeader ? null : chat;
    final moved = target != _focusTarget;
    _focusTarget = target;
    // They lie over a dialog too, and would cover its buttons.
    if (moved && _covered) ScaffoldMessenger.of(context).clearSnackBars();
    _inputTarget = target != null
        ? focusNode(target)
        : state.typesInHeader
        ? _headerFocus
        : null;
    // Capture the IM's cursor before _show replaces the preview.
    if (moved) movingKeyboard();
    for (final MapEntry(key: (chat, edit), value: c)
        in _controllers.entries.toList()) {
      if (_text(chat, edit) == null) {
        _controllers.remove((chat, edit));
        // The box has it until the next frame.
        SchedulerBinding.instance.addPostFrameCallback((_) => c.dispose());
      } else if (chat != _leaving) {
        _show(chat, edit, c);
      }
    }
    if (moved) _arrived = target != null && focusNode(target).hasFocus;
    if (target != null && _onTop && !_closing) {
      final node = focusNode(target);
      // Focus follows the active conversation.  Otherwise it is only
      // brought back from nowhere or from another composer: a button the
      // person has tabbed to keeps it when, say, a message arrives.
      final current = FocusManager.instance.primaryFocus;
      final elsewhere =
          current != null &&
          current.context?.widget is! FocusScope &&
          !_focus.values.contains(current);
      if (!node.hasFocus && (moved || !elsewhere)) {
        // Until the keyboard has moved, the composer it is in passes
        // on what is typed into it.
        if (widget.passOn && _leaving == null) {
          for (final e in _focus.entries) {
            if (e.value.hasPrimaryFocus && e.key != target) {
              _leaving = e.key;
              _heard = controller(e.key).value;
            }
          }
        }
        // It moves at the start of the next frame, before the frame is
        // built, and Flutter's focus is changed there and then rather
        // than in a microtask: a browser stops listening to the old
        // input when Flutter's focus leaves it and listens to the new
        // one when the frame's semantics name it, so both must happen
        // in one frame, or what is typed between two is lost.  This
        // waits for the frame, however long it takes, not for time.
        // An input that the frame builds or uncovers takes the keyboard
        // after it.
        SchedulerBinding.instance.scheduleFrameCallback(
          (_) => _follow(target, node),
        );
        SchedulerBinding.instance.addPostFrameCallback(
          (_) => _follow(target, node),
        );
        SchedulerBinding.instance.ensureVisualUpdate();
      }
    }
    setState(() {});
  }

  /// The conversation whose composer should have the keyboard, if any,
  /// and whether the keyboard has been there since it became that one.
  String? _focusTarget;
  FocusNode? _inputTarget;
  bool _arrived = false;

  /// The conversation whose composer the platform is still typing into
  /// while the keyboard is on its way to the active item's, and what
  /// the platform last reported for it.
  String? _leaving;
  TextEditingValue _heard = TextEditingValue.empty;

  /// The keys that move the keyboard to a button or press it there.
  static final _focusKeys = {
    LogicalKeyboardKey.tab,
    LogicalKeyboardKey.arrowUp,
    LogicalKeyboardKey.arrowDown,
    LogicalKeyboardKey.arrowLeft,
    LogicalKeyboardKey.arrowRight,
    LogicalKeyboardKey.enter,
    LogicalKeyboardKey.numpadEnter,
    LogicalKeyboardKey.space,
    LogicalKeyboardKey.escape,
  };

  /// Whether the keyboard is on a button of the window itself, rather
  /// than in an input, a menu or nowhere.
  bool get _onButton {
    final now = FocusManager.instance.primaryFocus?.context;
    return _inputTarget != null &&
        _onTop &&
        now != null &&
        now.widget is! FocusScope &&
        MenuController.maybeOf(now)?.isOpen != true &&
        now.findAncestorWidgetOfExactType<ExtensionPane>() == null &&
        now.findAncestorWidgetOfExactType<EditableText>() == null;
  }

  /// The button a click put the keyboard on, until it is taken back.
  FocusNode? _clicked;

  /// The person can always type.  A click leaves the keyboard on what
  /// was clicked only in a browser, where the page's focus goes to the
  /// button and Flutter's follows it; it is given back to the active
  /// composer, unless what took it is another input.  Focus that a key
  /// moved stays where the person put it.
  void _onFocus() {
    resetPreedit();
    if (!_onButton) return;
    final now = FocusManager.instance.primaryFocus;
    // A menu the click opened gives the keyboard back to its button
    // when it closes, whatever closes it.
    if (now != _clicked &&
        HardwareKeyboard.instance.logicalKeysPressed.any(_focusKeys.contains)) {
      _clicked = null;
      return;
    }
    _clicked = now;
    // After a frame, not at once: a browser listens to the composer
    // again only when the semantics tree has shown the keyboard leave it.
    // And from a timer, the only thing sure to run after the timer the
    // browser's engine started when the composer lost the page's focus
    // (safeBlur), which moves the page's focus off the composer if it
    // finds it there; the engine tells nobody when that one has run.
    // The keyboard is taken back only from where this click left it:
    // not from where a key or a later click has put it since.
    SchedulerBinding.instance.addPostFrameCallback((_) {
      Timer.run(() {
        if (!mounted) return;
        if (_clicked == now &&
            FocusManager.instance.primaryFocus == now &&
            _onButton) {
          _clicked = null;
          _inputTarget!.requestFocus();
        }
      });
    });
    SchedulerBinding.instance.ensureVisualUpdate();
  }

  /// Whether a dialog or the drawer covers the panes.
  bool get _covered => state.dialog != null || state.drawerOpen;

  /// Whether this is the topmost route: false under a popup menu, which
  /// then owns the keyboard.
  bool get _onTop => _route?.isCurrent ?? true;
  ModalRoute<Object?>? _route;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _route = ModalRoute.of(context);
    // A switch underneath a popup can unmount the button that would
    // have received focus on dismissal. Finish that pending move now.
    final target = _focusTarget;
    if (_onTop && target != null && !_arrived) {
      final node = focusNode(target);
      SchedulerBinding.instance.addPostFrameCallback(
        (_) => _follow(target, node),
      );
    }
  }

  void _mouseDown(PointerDownEvent event) {
    if (event.kind != PointerDeviceKind.mouse ||
        event.synthesized ||
        !_onTop ||
        _closing ||
        _gone ||
        state.drawerOpen ||
        state.choosingTalk ||
        state.talking != null) {
      return;
    }
    final forward = event.buttons == kForwardMouseButton;
    if (!forward && event.buttons != kBackMouseButton) return;
    final notice = store.historyRecovery;
    if (notice != null && notice.status != RecoveryStatus.restored) return;
    // A driver may send the assigned function key as well as the button.
    if (state.holdsToTalk &&
        HardwareKeyboard.instance.physicalKeysPressed.contains(
          talkKey(state.channelPrefs.talk.key),
        )) {
      return;
    }
    if (state.dialog case FolderDialog(panel: FolderPanel.browse)) {
      store.dispatch(FolderHistory(forward: forward));
    } else if (state.dialog == null) {
      store.dispatch(
        state.jump != null
            ? const JumpCancel()
            : Navigate(forward ? Nav.forward : Nav.back),
      );
    }
  }

  KeyEventResult _onKey(KeyEvent event) {
    final notice = store.historyRecovery;
    final (:result, action: e) = eventForKey(
      state,
      event,
      KeyContext.current(),
      talk:
          state.talking is PhysicalKeyboardKey ||
          state.voice?.mine != null && state.holdsToTalk,
      closing: _closing,
      recovering: notice != null && notice.status != RecoveryStatus.restored,
      onTop: _onTop,
    );
    if (e == null) return result;
    // Talk takes priority, even during preedit. Otherwise Escape dismisses
    // suggestions before cancelling the reply or edit under them.
    if (state.talking == null && e is! HoldTalk) {
      if (focusedController case final ComposerController input) {
        if (input.mentionShortcut(e) case final answer?) return answer;
      }
    }
    if (event.logicalKey == LogicalKeyboardKey.escape) {
      final focus = FocusManager.instance.primaryFocus?.context;
      if (state.talking == null && focus != null) {
        final menu = MenuController.maybeOf(focus);
        if (menu != null && menu.isOpen) {
          menu.close();
          return KeyEventResult.handled;
        }
      }
      // Last: it opens by itself, and the key belongs to what the person does.
      if (state.talking == null && !state.takesEscape && _soundMenu.isOpen) {
        _soundMenu.close();
        return KeyEventResult.handled;
      }
      resetPreedit();
    }
    if (e is FindInChat && state.finding != null) {
      _headerFocus.requestFocus();
    } else {
      store.dispatch(e);
    }
    return result;
  }

  @override
  Widget build(BuildContext context) => Stack(
    children: [
      // It stays below, so that all is as it was after a refused close. And
      // Flutter asks every text field about the exit, one after the other:
      // none may go meanwhile.
      ExcludeSemantics(
        excluding: _closing,
        child: ExcludeFocus(
          excluding: _closing,
          child: Listener(
            onPointerDown: _mouseDown,
            child: PendingDrops(drops: _drops, child: _content()),
          ),
        ),
      ),
      if (_closing)
        Positioned.fill(
          child: Material(
            color: Theme.of(context).scaffoldBackgroundColor,
            child: Center(
              child: switch (_closeError) {
                // It can hold words that are nowhere else.
                final message? => SingleChildScrollView(
                  padding: const EdgeInsets.all(Lalia.pad),
                  child: SelectableText(message),
                ),
                // A disk can take long. There is no time after which a text
                // may be lost, so the window says what it waits for.
                null => const Column(
                  mainAxisSize: MainAxisSize.min,
                  spacing: Lalia.gap,
                  children: [
                    CircularProgressIndicator(),
                    Text('Saving before closing…'),
                  ],
                ),
              },
            ),
          ),
        ),
    ],
  );

  Widget _content() => Scaffold(
    bottomNavigationBar: switch (state.appearanceTrial) {
      final trial? => ExcludeFocus(
        excluding: _covered,
        child: IgnorePointer(
          ignoring: _covered,
          child: ExcludeSemantics(
            excluding: _covered,
            child: LaliaColours(
              child: TrialBar(store, trial, key: ObjectKey(trial)),
            ),
          ),
        ),
      ),
      null => null,
    },
    body: LayoutBuilder(
      builder: (context, box) {
        if (store.historyRecovery case final notice?
            when notice.status != RecoveryStatus.restored) {
          return _historyRecovery(notice);
        }
        final layout = state.activeSpace.layout;
        final sides = layout == null
            ? null
            : LayoutFit(context, layout, box.maxWidth);
        final mentions =
            sides != null &&
            !layout!.folded('mentions') &&
            (sides.left.containsKey('mentions') ||
                sides.right.containsKey('mentions'));
        final fit = sides?.fit ?? fitFor(box.maxWidth);
        final drawer = sides?.drawer ?? box.maxWidth <= drawerWidth;
        // Keep the last readable line and the full reply status at large
        // accessibility sizes before spending space on the outer gutter.
        final line = lineHeight * lineScale(context);
        final inset = EdgeInsets.symmetric(
          horizontal: box.maxWidth < 6 * line ? 0 : Lalia.gap,
          vertical: box.maxHeight < 8 * line ? 0 : Lalia.gap,
        );
        if (!drawer && state.drawerOpen) {
          SchedulerBinding.instance.addPostFrameCallback((_) {
            if (mounted) store.dispatch(const DrawerChanged(false));
          });
        }
        final sidebar = Sidebar(store: store);
        Widget side(MapEntry<String, double> col) => SizedBox(
          key: ValueKey(col.key),
          width: col.value,
          child: SideColumn(
            store: store,
            layout: layout!,
            part: col.key,
            composer: _focusTarget == state.composeChat ? _inputTarget : null,
            onLeft: sides!.left.containsKey(col.key),
          ),
        );
        final friends = state.inFriends;
        final gap = Look.of(context).gap;
        final chats = m.Row(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            // Scrolling to a sidebar button must not reorder it among
            // the log and composer on Shift+Tab.
            if (sides != null)
              for (final col in sides.left.entries) ...[
                side(col),
                SizedBox(width: gap),
              ]
            else if (!drawer) ...[
              FocusTraversalGroup(child: sidebar),
              SizedBox(width: gap),
            ],
            Expanded(
              key: const ValueKey('strip'),
              child: _withRoom(fit, drawer, mentions),
            ),
            if (sides != null)
              for (final col in sides.right.entries) ...[
                SizedBox(width: gap),
                side(col),
              ],
          ],
        );
        final dialog = DialogLayer(
          store: store,
          notifications: _notifications,
          alerts: _session,
          onOpenSetup: widget.onOpenSetup == null ? null : _openSetup,
        );
        final workspace = Stack(
          children: [
            // What a dialog or the drawer covers is not offered to
            // assistive technology, which in a browser means the page.
            Padding(
              padding: inset,
              child: ExcludeSemantics(
                excluding: _covered && !friends,
                child: ExcludeFocus(
                  excluding: _covered && !friends,
                  child: Column(
                    children: [
                      TitleBar(store: store, friends: friends),
                      if (state.coreStopped case final reason?)
                        _stopped(reason),
                      Expanded(
                        child: Stack(
                          fit: StackFit.expand,
                          children: [
                            ExcludeFocus(
                              excluding: friends,
                              child: Offstage(offstage: friends, child: chats),
                            ),
                            if (state.dialog case MembersDialog directory
                                when friends)
                              _friends(directory),
                          ],
                        ),
                      ),
                      if (state.core.simulated) ScenarioBar(store: store),
                    ],
                  ),
                ),
              ),
            ),
            if (drawer && state.drawerOpen) ...[
              Positioned.fill(
                child: ModalBarrier(
                  color: Look.of(context).scrim,
                  semanticsLabel: 'Close conversations',
                  onDismiss: () => store.dispatch(const DrawerChanged(false)),
                ),
              ),
              Positioned(
                left: sides?.listOnRight == true ? null : Lalia.gap,
                right: sides?.listOnRight == true ? Lalia.gap : null,
                top: Lalia.gap,
                bottom: Lalia.gap,
                child: sidebar,
              ),
            ],
            if (state.dialog != null && !friends)
              state.dialog is AppearanceDialog
                  ? LaliaColours(child: dialog)
                  : dialog,
          ],
        );
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _NetworkNotices(
              store: store,
              chooseFolder: widget.onRecoveryFolder == null || _choosingFolder
                  ? null
                  : _chooseRecoveryFolder,
              folderError: _folderError,
              reopen: widget.onReopenChat == null || _choosingFolder
                  ? null
                  : () => _closeForSetup(
                      _reopenButton(state.core),
                      widget.onReopenChat!,
                    ),
              demo: widget.demo,
              fit: fit,
              height: box.maxHeight,
            ),
            if (_session case final session?)
              ListenableBuilder(
                listenable: session,
                builder: (_, _) => _notificationOffer(session, box.maxHeight),
              ),
            // A drawer or dialog hides only what its barrier covers.
            Expanded(
              child: Semantics(
                container: true,
                explicitChildNodes: true,
                child: workspace,
              ),
            ),
            if (state.downloads != null ||
                state.folderBatch != null ||
                state.completedDownload != null)
              DownloadProgress(store: store),
            if (store.core case final VoiceCore core)
              if (state.voice?.mine != null)
                ScreenTiles(
                  store: store,
                  pictures: DesktopMedia.current.screens ? core.pictures : null,
                  appSound: DesktopMedia.current.appSound,
                  height: box.maxHeight * .3,
                  soundMenu: _soundMenu,
                ),
            if (state.voice?.mine != null ||
                state.voiceNotice != null ||
                state.filmHidden)
              ConstrainedBox(
                constraints: BoxConstraints(maxHeight: box.maxHeight * .33),
                child: VoiceBar(store: store),
              ),
          ],
        );
      },
    ),
  );

  Widget _notificationOffer(AlertSession session, double height) {
    final scope = state.channelScope;
    bool current() =>
        session == _session &&
        session.offering &&
        !store.closed &&
        store.alertPreferencesReady &&
        state.channelScope == scope &&
        !state.channelPrefs.hideNotificationOffer &&
        state.core.alerts != null &&
        !_covered;
    if (!current()) return const SizedBox.shrink();
    return ConstrainedBox(
      constraints: BoxConstraints(maxHeight: height / 4),
      child: SingleChildScrollView(
        primary: false,
        child: Wrap(
          alignment: WrapAlignment.center,
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: Lalia.gap,
          children: [
            const Text('Get desktop alerts for new messages.'),
            TextButton(
              onPressed: session.checking
                  ? null
                  : () {
                      if (current()) session.enable();
                    },
              child: const Text('Enable notifications'),
            ),
            TextButton(
              onPressed: () {
                if (current()) {
                  store.dispatch(SetMessageAlerts(scope, hideOffer: true));
                }
              },
              child: const Text('Don’t ask again'),
            ),
          ],
        ),
      ),
    );
  }

  Widget _friends(MembersDialog directory) => FocusScope(
    node: _friendsFocus,
    autofocus: true,
    child: Center(
      child: Container(
        constraints: const BoxConstraints(maxWidth: 720),
        padding: const EdgeInsets.all(Lalia.pad),
        decoration: BoxDecoration(
          color: Look.of(context).dialog,
          borderRadius: Look.of(context).tileCorners,
        ),
        child: directory.scope != state.memberScope || state.coreStopped != null
            ? const Text('This network’s directory is unavailable.')
            : MemberList(
                state: state,
                directory: directory,
                dispatch: store.dispatch,
                networks: widget.networks,
                switchNetwork: store.usingMedia ? null : _switchNetwork,
              ),
      ),
    ),
  );

  /// The strip, and the old watch room while its panel is open: as one more
  /// column beside the chat where two fit, and above the chat where one
  /// does.  The strip is the same child either way, so no pane is built
  /// anew when the room comes or goes.
  Widget _withRoom(int fit, bool drawer, bool mentions) {
    final look = Look.of(context);
    final open = store.watch.open;
    final beside = fit > 1;
    Widget panel() => RoomPanel(store: store);
    return LayoutBuilder(
      builder: (context, box) => Flex(
        direction: beside ? Axis.horizontal : Axis.vertical,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (open && !beside) ...[
            SizedBox(
              key: const ValueKey('room'),
              // By the window: when somebody comes and the bar of voice grows,
              // the chat gives way, and the film's buttons stay.
              // In a short window, or with large text, its buttons need more.
              height: min(
                max(
                  MediaQuery.sizeOf(context).height * .46,
                  320 * lineScale(context),
                ),
                max(0, box.maxHeight - look.gap) * .66,
              ),
              child: ClipRRect(borderRadius: look.tileCorners, child: panel()),
            ),
            SizedBox(height: look.gap),
          ],
          Expanded(
            key: const ValueKey('strip'),
            child: _strip(open && beside ? fit - 1 : fit, drawer, mentions),
          ),
          if (open && beside) ...[
            SizedBox(width: look.gap),
            SizedBox(
              key: const ValueKey('room'),
              // Give the picture spare width, leaving a readable column
              // for each chat. A short window needs less room for video.
              width: max(
                (box.maxWidth - look.gap) / fit,
                min(
                  box.maxHeight * 4 / 3,
                  box.maxWidth - look.gap - 360 * (fit - 1),
                ),
              ),
              child: ClipRRect(borderRadius: look.tileCorners, child: panel()),
            ),
          ],
        ],
      ),
    );
  }

  bool _choosingFolder = false;
  String? _folderError;

  Future<void> _chooseRecoveryFolder() async {
    if (_choosingFolder) return;
    setState(() {
      _choosingFolder = true;
      _folderError = null;
    });
    try {
      final path = await choosePath(
        context,
        store.state,
        store.dispatch,
        PathChoice.folder,
      );
      if (mounted && path != null) await widget.onRecoveryFolder!(path);
    } on Object catch (error, stack) {
      if (store.closed) {
        _failedClose(error, stack);
      } else {
        _trace(error, stack);
        _folderError = error is CoreFailure
            ? error.reason
            : 'Couldn’t open that folder. Choose another empty folder.';
      }
    } finally {
      if (mounted) setState(() => _choosingFolder = false);
    }
  }

  Widget _historyRecovery(HistoryRecovery notice) {
    final choosing = notice.status == RecoveryStatus.locked;
    final space = notice.requiredBytes;
    final reason = switch (notice.check) {
      'permissions' => 'The saved device permissions couldn’t be verified.',
      'index' => 'The saved message index couldn’t be verified.',
      _ => 'The saved history doesn’t match its verification record.',
    };
    final detail = switch (notice.status) {
      RecoveryStatus.locked =>
        '$reason\n\nContinue checks the original records and rebuilds the message index. '
            'Lalia will keep the original in a private, dated backup inside this profile folder. '
            'If a message body is damaged, Lalia will look for a verified copy on another device.\n\n'
            'If some records are missing, you can read recovered messages and edit drafts while sending is paused. '
            'If Lalia can’t verify this device, the profile will stay locked.',
      RecoveryStatus.kept =>
        'Your original history is untouched. Reopen this profile to review the choice again.',
      RecoveryStatus.rebuilding =>
        'Checking saved records and rebuilding history…',
      RecoveryStatus.full =>
        'There isn’t enough free space. Free space and reopen this profile.',
      RecoveryStatus.io => DiskIoFailure.message,
      RecoveryStatus.unverified =>
        'Lalia couldn’t verify enough of the original history to use this device safely. '
            'Keep this folder for recovery. Sign in to a new folder to sync available messages. '
            'Local-only Safe messages, drafts, unsent work, settings and labels may be unavailable there.',
      RecoveryStatus.failed => switch (notice.check) {
        'unsupported' => 'This version of Lalia can’t rebuild this profile.',
        'access' => 'Lalia needs permission to read and write this folder.',
        'replacement' => 'Lalia couldn’t finish replacing the damaged history.',
        _ =>
          'Lalia lost contact with the peer. Keep the folder and reopen it to check recovery.',
      },
      RecoveryStatus.restored => '',
    };
    return Center(
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(24),
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 480),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                notice.status == RecoveryStatus.rebuilding
                    ? 'Rebuilding history'
                    : 'History locked',
                style: Theme.of(context).textTheme.headlineSmall,
              ),
              const SizedBox(height: 16),
              Semantics(liveRegion: true, child: Text(detail)),
              if (space != null &&
                  (choosing || notice.status == RecoveryStatus.full)) ...[
                const SizedBox(height: 12),
                Text(
                  'Free space needed: ${byteSize(space)}',
                  style: TextStyle(color: Look.of(context).soft),
                ),
              ],
              if (choosing) ...[
                const SizedBox(height: 24),
                Wrap(
                  spacing: 12,
                  runSpacing: 8,
                  children: [
                    OutlinedButton(
                      autofocus: true,
                      onPressed: () => store.decideRecovery(rebuild: false),
                      child: const Text('Keep locked'),
                    ),
                    FilledButton(
                      onPressed: () => store.decideRecovery(rebuild: true),
                      child: const Text('Continue'),
                    ),
                  ],
                ),
              ] else if (notice.status == RecoveryStatus.rebuilding) ...[
                const SizedBox(height: 16),
                const LinearProgressIndicator(),
              ] else if ((notice.status == RecoveryStatus.unverified ||
                      notice.status == RecoveryStatus.failed) &&
                  widget.onRecoveryFolder != null) ...[
                if (notice.status == RecoveryStatus.failed)
                  const Text(
                    'Keep this folder for recovery. You can sign in to a new folder to sync available messages. Local-only work may be unavailable there.',
                  ),
                const SizedBox(height: 16),
                FilledButton(
                  onPressed: _choosingFolder ? null : _chooseRecoveryFolder,
                  child: const Text('Choose an empty folder…'),
                ),
                if (_folderError case final problem?)
                  Semantics(liveRegion: true, child: Text(problem)),
              ],
            ],
          ),
        ),
      ),
    );
  }

  String? get _chatToRestore {
    if (state.activeItem != null ||
        state.coreStopped != null ||
        !_onTop ||
        _covered ||
        state.jump != null) {
      return null;
    }
    // Someone may already have tabbed to a choice in the empty window.
    final focus = FocusManager.instance.primaryFocus;
    if (focus != null && focus is! FocusScopeNode) return null;
    return store.initialNetworkChat;
  }

  /// What is on the screen stays, so that its text can be copied.
  Widget _stopped(String reason) => Semantics(
    identifier: 'core-stopped',
    container: true,
    liveRegion: true,
    child: Wrap(
      alignment: WrapAlignment.center,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Text(reason, style: TextStyle(color: Look.of(context).amber)),
        TextButton(onPressed: askToClose, child: const Text('Close')),
      ],
    ),
  );

  Widget _openingStrip(PaneLayout layout, int fit) {
    final focus = layout.panes.singleWhere((pane) => pane.chat == layout.focus);
    final first = max(0, focus.column - fit + 1);
    Widget item(SavedPane pane) {
      final look = Look.of(context);
      final page = store.openingPage(pane.chat);
      final active = pane == focus;
      return Expanded(
        key: ValueKey(pane.chat),
        flex: pane.weight,
        child: ClipRRect(
          borderRadius: look.tileCorners,
          child: ColoredBox(
            color: active ? look.bg : look.inactivePane,
            child: page == null
                ? Center(
                    child: Text('Loading…', style: TextStyle(color: look.soft)),
                  )
                : Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      Flexible(
                        flex: 0,
                        child: Padding(
                          padding: const EdgeInsets.all(Lalia.gap),
                          child: Text(
                            page.state.core.chats.single.name,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              color: active ? look.accent : look.textDim,
                              fontWeight: FontWeight.bold,
                            ),
                          ),
                        ),
                      ),
                      Expanded(
                        child: Log(
                          store: page,
                          chat: pane.chat,
                          openingAtBottom: pane.anchor == null,
                        ),
                      ),
                    ],
                  ),
          ),
        ),
      );
    }

    return ExcludeFocus(
      child: IgnorePointer(
        child: m.Row(
          spacing: Look.of(context).gap,
          children: [
            for (
              var i = first;
              i < first + fit && i <= layout.panes.last.column;
              i++
            )
              Expanded(
                child: Column(
                  spacing: Look.of(context).gap,
                  children: [
                    for (final pane in layout.panes)
                      if (pane.column == i && (fit > 1 || pane.selected))
                        item(pane),
                  ],
                ),
              ),
          ],
        ),
      ),
    );
  }

  Widget _emptyStrip(int fit) {
    if (store.openingLayout case final layout?) {
      return _openingStrip(layout, fit);
    }
    // A partial directory may gain the saved chat on a later push.
    // Recheck after layout in case the person has started choosing.
    if (_chatToRestore case final chat?) {
      SchedulerBinding.instance.addPostFrameCallback((_) {
        if (mounted && _chatToRestore == chat) {
          store.dispatch(
            state.initialPane == chat ? const RestorePanes() : SelectChat(chat),
          );
        }
      });
    }
    if (state.coreStopped != null) return const SizedBox.shrink();
    if (state.chats.isEmpty) {
      return Center(
        child: SingleChildScrollView(
          child: Text(
            state.core.networkId == null
                ? 'Starting…'
                : 'No conversations available.',
            style: TextStyle(color: Look.of(context).soft),
          ),
        ),
      );
    }
    // In a narrow window there is no pane header to open the sidebar.
    Widget choice(String label, UiEvent event) => TextButton(
      onPressed: state.jump == null ? () => store.dispatch(event) : null,
      child: Text(label, textAlign: TextAlign.center),
    );
    final safe = state.hasSafeChannel;
    return Center(
      child: SingleChildScrollView(
        child: Column(
          children: [
            if (safe) choice('Open Safe mode', SelectChat(safeChannel.id)),
            if (!safe || state.chats.length > 1)
              choice('Find a conversation', const OpenPicker()),
          ],
        ),
      ),
    );
  }

  /// The active space: the columns of its strip that fit, starting
  /// where the model has scrolled it to.
  Widget _strip(int fit, bool drawer, bool mentions) => LayoutBuilder(
    builder: (context, box) {
      // This frame's own measurement: after a resize the model hears of
      // it only once the frame is over.
      // In lines of the log at the person's text size.
      final scale = lineScale(context);
      final chat = state.composeChat;
      final composing = chat != null;
      // Also for a chat that is folded away in its stack: whether there is
      // room for it must not depend on whether the input line is there.
      final reserves =
          composing ||
          fit > 1 &&
              state
                  .columnsFor(fit)
                  .any((c) => c.items.any((item) => state.composes(item.chat)));
      final input = reserves ? ComposerBar.minimum(context, state) : 0.0;
      final reason = reserves ? ComposerBar.reasonHeight(state, scale) : 0.0;
      // A strip that is a whole number of lines but for the rounding
      // of the division still has them all.
      // A stack's smallest item must still have six lines after
      // reserving the header and composer touch targets.
      final unit =
          lineHeight * scale +
          extraChrome(context, scale) / (minItemLines + itemChromeLines);
      final lines = max(
        0,
        ((box.maxHeight - input - reason) / unit + 1e-9).floor() -
            itemChromeLines,
      );
      if (fit != state.fit ||
          lines != state.lines ||
          mentions != state.mentionsColumn) {
        SchedulerBinding.instance.addPostFrameCallback((_) {
          if (mounted) {
            store.dispatch(
              ViewportChanged(fit: fit, lines: lines, mentions: mentions),
            );
          }
        });
      }
      if (state.activeItem == null) return _emptyStrip(fit);
      final columns = state.columnsFor(fit);
      final space = state.activeSpace;
      final first = space.columns.indexOf(columns.first);
      final after = first + columns.length;
      final StripFit(:peekWidth, :left, :right, :padding) = StripFit(
        context,
        box.maxWidth,
        fit,
        space,
        columns,
      );
      // Fold only on resize, never as a draft grows. Shrinking the
      // strip scales all the weighted shares by the same factor. Limit
      // that shrinkage by the smallest pane in any visible column.
      final smallest = fit == 1
          ? lines
          : columns
                .map((c) => state.heights(c, lines)?.reduce(min) ?? lines)
                .reduce(min);
      final reserved =
          unit *
          (lines + itemChromeLines) *
          (minItemLines + itemChromeLines) /
          (max(minItemLines, smallest) + itemChromeLines);
      final minimum = composing ? input + reason : 0.0;
      // A single log can scroll when the window is short. A visible
      // stack must keep its six lines per item and its divider positions.
      final stacked =
          fit > 1 &&
          columns.any(
            (c) => c.items.length > 1 && state.heights(c, lines) != null,
          );
      final accessories = composing && !stacked
          ? ComposerBar.quoteHeight(context, state, chat) +
                (reason == 0 && state.networkTextCount(chat) != null
                    ? lineHeight * scale
                    : 0)
          : 0.0;
      final showWork =
          composing &&
          !stacked &&
          (state.conv(chat).commandError != null ||
              state.privateCard != null ||
              state.candidates(chat).isNotEmpty ||
              state.fileWork(chat) != null ||
              state.conv(chat).otherDrafts.isNotEmpty ||
              state.canTransferIn(chat) && state.attachNotice != null);
      final logSpace = showWork
          ? min(reserved, (headerHeight + lineHeight) * scale)
          : reserved;
      final maxInput = max(minimum + accessories, box.maxHeight - logSpace);
      return AtLeast(
        height: minimum + accessories,
        alignment: Alignment.bottomCenter,
        builder: (context, _) => Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Expanded(
              child: LayoutBuilder(
                builder: (context, extent) {
                  final panes = extent.deflate(padding);
                  final glide = columns.length == 1
                      ? 64.0
                      : (panes.maxWidth + Look.of(context).gap) /
                            columns.length;
                  // Keep taking wheel events over the whole viewport even
                  // while the next panes are gliding under the pointer.
                  return Listener(
                    behavior: HitTestBehavior.opaque,
                    onPointerSignal: _onStripSignal,
                    child: Stack(
                      fit: StackFit.expand,
                      children: [
                        Padding(
                          padding: padding,
                          child: ClipRect(
                            child: TweenAnimationBuilder<double>(
                              duration:
                                  MediaQuery.disableAnimationsOf(context) ||
                                      fit == 1
                                  ? Duration.zero
                                  : const Duration(milliseconds: 170),
                              curve: Curves.easeOutCubic,
                              tween: Tween(end: first.toDouble()),
                              builder: (context, position, child) =>
                                  Transform.translate(
                                    offset: Offset(
                                      (first - position).clamp(-1.0, 1.0) *
                                          glide,
                                      0,
                                    ),
                                    child: child,
                                  ),
                              child: _panes(
                                columns,
                                panes,
                                fit,
                                drawer,
                                scale,
                                lines,
                              ),
                            ),
                          ),
                        ),
                        if (left)
                          _peek(
                            space.columns[first - 1],
                            peekWidth,
                            left: true,
                          ),
                        if (right)
                          _peek(space.columns[after], peekWidth, left: false),
                      ],
                    ),
                  );
                },
              ),
            ),
            if (composing)
              Padding(
                padding: padding,
                child: MetaData(
                  metaData: (fileChat: chat),
                  // A side button belongs to the active pane, even over a
                  // neighbouring chat's composer.
                  child: Listener(
                    onPointerDown: (e) {
                      if (e.buttons & mouseHistoryButtons == 0) {
                        ComposerBar.activate(store, chat);
                      }
                    },
                    child: ConstrainedBox(
                      constraints: BoxConstraints(maxHeight: maxInput),
                      child: ComposerBar(
                        key: ValueKey(chat),
                        store: store,
                        chat: chat,
                        passOn: widget.passOn,
                        controller: controller(chat),
                        focusNode: focusNode(chat),
                      ),
                    ),
                  ),
                ),
              ),
          ],
        ),
      );
    },
  );

  /// Show a sliver of the neighbour's chrome, not a mounted transcript:
  /// a peek must never read a message or connect another editor.
  Widget _peek(Col column, double width, {required bool left}) {
    final look = Look.of(context);
    final id = column.item.chat;
    return Positioned(
      left: left ? 0 : null,
      right: left ? null : 0,
      top: 0,
      bottom: 0,
      width: width,
      child: Material(
        color: look.inactivePane,
        borderRadius: look.tileCorners,
        child: Pressable(
          identifier: ident('peek', id),
          label: state.labelName(id),
          showHint: true,
          radius: Lalia.radius,
          onTap: () => store.dispatch(FocusItem(id)),
          child: Center(
            child: Glyph(
              left ? Icons.chevron_left : Icons.chevron_right,
              size: 18,
              color: look.soft,
            ),
          ),
        ),
      ),
    );
  }

  // All panes stay siblings so moving one keeps its log.
  Widget _panes(
    List<Col> columns,
    BoxConstraints box,
    int fit,
    bool drawer,
    double scale,
    int lines,
  ) {
    final focused = state.activeSpace.column;
    final gap = Look.of(context).gap;
    double width(int j) =>
        StripFit.columnWidth(box.maxWidth, gap, columns, focused, j);
    double left(int j) => j * (width(0) + gap);
    final unit = box.maxHeight / (lines + itemChromeLines);
    return Stack(
      children: [
        for (final (j, column) in columns.indexed)
          ..._column(
            column,
            fit == 1 ? null : state.heights(column, lines),
            Rect.fromLTWH(left(j), 0, width(j), box.maxHeight),
            unit,
            scale,
            fit > 1,
            drawer,
          ),
        // N02: a column dragged by a header and dropped on another's
        // lower edge is stacked under it.  Until one is held over it
        // the edge is empty, and what is under it takes the pointer.
        if (fit > 1)
          for (final (j, column) in columns.indexed)
            Positioned(
              key: ValueKey(ident('stack-under', column.items.last.chat)),
              left: left(j),
              width: width(j),
              bottom: 0,
              height: stackEdge,
              child: _lowerEdge(column),
            ),
      ],
    );
  }

  Widget _lowerEdge(Col column) {
    final under = column.items.last.chat;
    return DragTarget<String>(
      onWillAcceptWithDetails: (d) =>
          column.items.length < maxStack &&
          column.items.every((item) => item.chat != d.data),
      onAcceptWithDetails: (d) =>
          store.dispatch(StackColumn(d.data, under: under)),
      builder: (context, candidates, _) => candidates.isEmpty
          ? const SizedBox.expand()
          : DragLabel('Stack under ${state.labelName(under)}'),
    );
  }

  /// How far the pointer has scrolled the strip beyond the columns
  /// already moved.
  double _scrolled = 0;

  /// The space [_scrolled] was turned in.
  int _space = 0;

  /// A wheel turned sideways, or with the key that turns it sideways
  /// held, scrolls the strip; a log takes only what scrolls it.
  void _onStripSignal(PointerSignalEvent event) {
    if (event is! PointerScrollEvent) return;
    final sideways =
        event.kind == PointerDeviceKind.mouse &&
        HardwareKeyboard.instance.logicalKeysPressed.any(
          ScrollConfiguration.of(context).pointerAxisModifiers.contains,
        );
    final delta = sideways ? event.scrollDelta.dy : event.scrollDelta.dx;
    if (delta == 0) return;
    GestureBinding.instance.pointerSignalResolver.register(event, (_) {
      _scrolled += delta;
      final columns = (_scrolled / stripNotch).truncate();
      if (columns == 0) return;
      _scrolled -= columns * stripNotch;
      store.dispatch(ScrollStrip(columns));
    });
  }

  /// A column in [box]: its items one above the other at the [heights]
  /// the model gives them, [unit] pixels to the line and each with the
  /// divider above it, or its focused item alone when there are none to
  /// give.
  List<Widget> _column(
    Col column,
    List<int>? heights,
    Rect box,
    double unit,
    double scale,
    bool arrange,
    bool drawer,
  ) {
    Widget pane(LayoutItem item, Rect at) => Positioned.fromRect(
      key: ValueKey(ident('item', item.chat)),
      rect: at,
      child: MetaData(
        metaData: (fileChat: item.chat),
        child: ClipRRect(
          borderRadius: Look.of(context).tileCorners,
          child: PaneView(
            key: ValueKey(ident('pane', item.chat)),
            store: store,
            chat: item.chat,
            canOpenSetup: widget.onOpenSetup != null,
            passOn: widget.passOn,
            focusNode: focusNode(item.chat),
            paneDrafts: _paneDrafts,
            headerFocus: _headerFocus,
            showMenu: drawer,
            arrange: arrange,
            folded: heights == null && column.items.length > 1,
          ),
        ),
      ),
    );
    if (heights == null) return [pane(column.item, box)];
    final children = <Widget>[];
    var top = box.top;
    for (final (i, item) in column.items.indexed) {
      // The lines of its log and those of its own header and padding,
      // with the divider above it among the latter.
      final bottom = i == column.items.length - 1
          ? box.bottom
          : top + (heights[i] + itemChromeLines) * unit;
      if (i > 0) {
        final above = column.items[i - 1].chat;
        children.add(
          Positioned(
            key: ValueKey(ident('divider', above)),
            left: box.left,
            top: top,
            width: box.width,
            height: StackDivider.height * scale,
            child: StackDivider(
              store: store,
              above: above,
              below: item.chat,
              lines: heights[i - 1],
              linesBelow: heights[i],
              unit: unit,
            ),
          ),
        );
        top += StackDivider.height * scale;
      }
      children.add(pane(item, Rect.fromLTRB(box.left, top, box.right, bottom)));
      top = bottom;
    }
    return children;
  }
}
