import 'frb/api.dart';
import 'frb/api/extension_window.dart';
import 'protocol.dart';

/// The displayed saved use and the revision of its post travel together.
typedef ExtensionCard = ({int index, FileDto file, ItemRowDto post});

abstract interface class ExtensionHost {
  ExtensionWindow get extensionWindow;
  ExtensionCard? extensionCard(FileUse use);
}

/// One panel per session. Closing waits only for an outstanding open.
/// Confirmations run independently so the host can cancel them.
class ExtensionWindow {
  ExtensionWindow(this.session);
  final BigInt session;
  Future<void> _closed = Future.value();
  Future<BigInt>? _opening;
  BigInt? _unclosed;
  ExtensionRunDto? _run;
  ExtensionRunDto? get run {
    final current = _run;
    if (current == null || current.instance <= _forgotten) return null;
    // Off can finish before the next frame arrives. Keep the choices but
    // never offer another Off on the strength of that delayed frame.
    if (current.instance <= _retired &&
        current.phase != ExtensionPhaseDto.failed) {
      return ExtensionRunDto(
        instance: current.instance,
        copy: current.copy,
        choices: current.choices,
        phase: ExtensionPhaseDto.off,
        marked: const [],
      );
    }
    return current;
  }

  ChannelsViewDto? _channels;
  Map<String, String> _directoryChannels = const {};
  String? directoryChannel(String id) => _directoryChannels[id];
  Map<String, String> get channels => Map.unmodifiable({
    for (final c in _channels?.channels ?? const <ChannelViewDto>[])
      if (c.kind == 'channel' && c.status.state == StateDto.ready)
        c.idHex: c.name,
  });
  Map<(String, String), String> _marks = const {};
  BigInt _retired = BigInt.zero;
  BigInt _forgotten = BigInt.zero;
  final _stopping = <Object, BigInt>{};
  final _shown = <String>{};

  void resume(String key) {
    if (_shown.add(key)) resumeExtension(sessionId: session, key: key).ignore();
  }

  ExtensionRunDto? pane(String key) {
    final current = run;
    if (current == null ||
        current.copy.pane != key ||
        _stopping.containsValue(current.instance)) {
      return null;
    }
    return current;
  }

  // Reserve the following number for withdrawal. If Flutter mounts a new
  // slot before disposing the old one, the late withdrawal loses.
  BigInt _exposure = BigInt.zero;
  BigInt nextExposure() => _exposure += BigInt.two;

  Future<void> expose(
    String key,
    BigInt instance,
    BigInt exposure,
    ExtensionViewDto? view,
  ) => showExtensionPane(
    sessionId: session,
    instance: instance,
    key: key,
    exposure: exposure,
    view: view,
  );

  Future<void> activate(
    String key,
    BigInt instance,
    ExtensionActionDto action,
  ) => activateExtensionControl(
    sessionId: session,
    instance: instance,
    key: key,
    action: action,
  );

  Future<ExtensionDestinationDto?> select(
    String key,
    BigInt instance,
    ExtensionDirectoryPressDto press,
  ) => selectExtensionDestination(
    sessionId: session,
    instance: instance,
    key: key,
    press: press,
  );

  Future<void> calendar(
    String key,
    BigInt instance,
    ExtensionCalendarPressDto press,
  ) => activateExtensionCalendar(
    sessionId: session,
    instance: instance,
    key: key,
    press: press,
  );

  /// Only called for accepted frames, after the adapter fills omitted rows.
  /// A status is complete even when the message page is a delta.
  void accept(SessionFrameDto frame, String Function(String) chat) {
    final next = frame.extensionRun;
    _channels = frame.channels;
    _run = next;
    _directoryChannels =
        next?.choices.sources?.channels == true &&
            next?.phase == ExtensionPhaseDto.on_
        ? {
            for (final c in frame.channels.channels)
              if (c.kind == 'channel' && c.status.state != StateDto.noAccess)
                c.idHex: chat(c.idHex),
          }
        : const {};
    _marks = const {};
    if (next == null ||
        next.phase != ExtensionPhaseDto.on_ ||
        !next.choices.read ||
        !next.choices.mark ||
        next.marked.isEmpty) {
      return;
    }
    final channel = next.choices.channel;
    final shown = chat(channel);
    final ids = next.marked.toSet();
    _marks = {
      for (final window in frame.windows)
        if (window.feature == FeatureDto.chat &&
            window.item == null &&
            window.chatIdHex == channel &&
            window.status.state == StateDto.ready)
          for (final row in window.rows!)
            if (row.status == RowStatusDto.shown &&
                !row.mine &&
                ids.contains(row.id) &&
                row.body.chat != null)
              (shown, row.id): row.body.chat!.text,
    };
  }

  bool marked(Row row) {
    final instance = _run?.instance;
    return instance != null &&
        instance > _retired &&
        !_stopping.containsValue(instance) &&
        row.gap == null &&
        row.eventId != null &&
        _marks[(row.chat, row.eventId!)] == row.text;
  }

  /// Dismissal can invalidate the decision before Rust sees it. In that
  /// case a current grant keeps its marks. Never suppress a later run.
  Future<T> _stoppingRun<T>(
    Future<T> Function() action, {
    required bool forget,
  }) async {
    final instance = run?.instance;
    if (instance == null) return action();
    final token = Object();
    _stopping[token] = instance;
    var retire = true;
    try {
      return await action();
    } on ExtensionFailureDto catch (why) {
      retire = why != ExtensionFailureDto.changed;
      rethrow;
    } finally {
      _stopping.remove(token);
      if (retire && instance > _retired) _retired = instance;
      if (retire && forget && instance > _forgotten) _forgotten = instance;
    }
  }

  Future<bool> available() => extensionsAvailable(sessionId: session);

  Future<BigInt> _open() async {
    await _closed;
    // If a dismissal lost its reply, finish it on the next explicit
    // inspection. The id can never identify a different panel.
    if (_unclosed case final id?) {
      await closeExtension(sessionId: session, panel: id);
      _unclosed = null;
    }
    return openExtension(sessionId: session);
  }

  Future<BigInt> _panel() async {
    final opening = _opening ??= _open();
    try {
      final id = await opening;
      if (_opening != opening) throw ExtensionFailureDto.changed;
      return id;
    } on Object {
      if (_opening == opening) _opening = null;
      rethrow;
    }
  }

  Future<ExtensionReviewDto> inspect(ExtensionCard card) async =>
      inspectExtension(
        sessionId: session,
        panel: await _panel(),
        index: card.index,
        file: card.file,
        changed: card.post.changed,
      );

  Future<ExtensionCopyDto?> status(String name) async =>
      extensionStatus(sessionId: session, panel: await _panel(), name: name);

  Future<ExtensionRemovalDto> removal(String name, String digest) async =>
      reviewExtensionRemoval(
        sessionId: session,
        panel: await _panel(),
        name: name,
        pin: digest,
      );

  Future<ExtensionCopyDto?> confirm(
    BigInt decision,
    ExtensionChoicesDto? choices,
    String name,
  ) {
    Future<ExtensionCopyDto?> apply() async {
      final panel = await _panel();
      if (choices != null) {
        return installExtension(
          sessionId: session,
          panel: panel,
          decision: decision,
          choices: choices,
        );
      }
      return confirmExtension(
        sessionId: session,
        panel: panel,
        decision: decision,
      );
    }

    return name == run?.copy.name ? _stoppingRun(apply, forget: true) : apply();
  }

  Future<ExtensionSettingsDto?> settings() async =>
      reviewExtensionSettings(sessionId: session, panel: await _panel());

  Future<ExtensionDiscardDto> damaged() async =>
      reviewDamagedExtension(sessionId: session, panel: await _panel());

  Future<void> change(BigInt decision, ExtensionChoicesDto choices) {
    Future<void> apply() async => changeExtension(
      sessionId: session,
      panel: await _panel(),
      decision: decision,
      choices: choices,
    );
    return choices.on_ ? apply() : _stoppingRun(apply, forget: true);
  }

  Future<void> switchRun(BigInt decision, bool on) {
    Future<void> apply() async => switchExtension(
      sessionId: session,
      panel: await _panel(),
      decision: decision,
      on_: on,
    );
    return on ? apply() : _stoppingRun(apply, forget: false);
  }

  void dismiss() {
    final opening = _opening;
    if (opening == null) return;
    _opening = null;
    _closed = _dismiss(opening);
  }

  Future<void> _dismiss(Future<BigInt> opening) async {
    try {
      final id = await opening;
      _unclosed = id;
      await closeExtension(sessionId: session, panel: id);
      _unclosed = null;
    } on Object {
      // A failed open never supplied a panel. Session shutdown also
      // invalidates any panel whose close could not be delivered.
    }
  }
}
