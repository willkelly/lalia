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
  List<ExtensionRunDto> _runs = const [];
  Iterable<ExtensionRunDto> get runs sync* {
    for (final current in _runs) {
      if (!_forgotten.contains(current.grant)) yield _status(current);
    }
  }

  ExtensionRunDto _status(ExtensionRunDto current) {
    // Off can finish before the next frame arrives. Keep the choices but
    // never offer another Off on the strength of that delayed frame.
    if (_retired.contains(current.grant) &&
        current.phase != ExtensionPhaseDto.failed) {
      return ExtensionRunDto(
        grant: current.grant,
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
  Map<String, String> _commandChannels = const {};
  String? commandChat(ExtensionRunDto run) =>
      _stopping.containsValue(run.grant) ||
          run.choices.submit != true ||
          !run.choices.on_ ||
          run.phase == ExtensionPhaseDto.off ||
          run.phase == ExtensionPhaseDto.stopping ||
          run.phase == ExtensionPhaseDto.failed ||
          run.phase == ExtensionPhaseDto.waitingHistory
      ? null
      : _commandChannels[run.choices.channel];

  Future<ExtensionAnswerDto?> submit(ExtensionSubmissionDto request) =>
      submitExtensionCommand(sessionId: session, request: request);
  String? directoryChannel(String id) => _directoryChannels[id];
  Map<String, String> get channels => Map.unmodifiable({
    for (final c in _channels?.channels ?? const <ChannelViewDto>[])
      if (c.kind == 'channel' && c.status.state == StateDto.ready)
        c.idHex: c.name,
  });
  final _marks = <BigInt, Map<(String, String), String>>{};
  final _retired = <BigInt>{};
  final _forgotten = <BigInt>{};
  final _stopping = <Object, BigInt>{};
  final _shown = <String, Object>{};
  BigInt _visibility = BigInt.zero;

  // Reparenting can mount a new pane before the old slot is disposed.
  // Replacing its owner preserves its position in the admission queue.
  void visible(String key, Object owner, bool shown) {
    if (shown) {
      final alreadyShown = _shown.containsKey(key);
      _shown[key] = owner;
      if (alreadyShown) return;
    } else {
      if (_shown[key] != owner) return;
      _shown.remove(key);
    }
    resumeExtension(
      sessionId: session,
      exposure: _visibility += BigInt.one,
      keys: _shown.keys.toList(),
    ).ignore();
  }

  ExtensionRunDto? pane(String key) {
    return runs
        .where(
          (run) => run.copy.pane == key && !_stopping.containsValue(run.grant),
        )
        .singleOrNull;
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
    _channels = frame.channels;
    _runs = [for (final entry in frame.extensionRuns) entry.run!];
    final live = _runs.map((run) => run.grant).toSet();
    _retired.retainAll(live);
    _forgotten.retainAll(live);
    _commandChannels = runs.any((run) => run.copy.command != null)
        ? {for (final id in channels.keys) id: chat(id)}
        : const {};
    _directoryChannels =
        runs.any(
          (run) =>
              run.choices.sources?.channels == true &&
              run.phase == ExtensionPhaseDto.on_,
        )
        ? {
            for (final c in frame.channels.channels)
              if (c.kind == 'channel' && c.status.state != StateDto.noAccess)
                c.idHex: chat(c.idHex),
          }
        : const {};
    _marks.clear();
    for (final run in runs) {
      if (run.phase == ExtensionPhaseDto.on_ &&
          run.choices.read &&
          run.choices.mark &&
          run.marked.isNotEmpty) {
        _marks[run.instance] = _markedRows(frame, run, chat);
      }
    }
  }

  Map<(String, String), String> _markedRows(
    SessionFrameDto frame,
    ExtensionRunDto next,
    String Function(String) chat,
  ) {
    final channel = next.choices.channel;
    final shown = chat(channel);
    final ids = next.marked.toSet();
    return {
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

  /// What a chat shows of extensions: which ones take a command, how each
  /// runs, and what [markedBy] says of the messages.
  List<Object?> get shown => [
    for (final run in runs)
      [
        run.copy,
        run.phase,
        _stopping.containsValue(run.grant),
        _marks[run.instance],
      ],
  ];

  String? markedBy(Row row) {
    if (row.gap != null || row.eventId == null || _marks.isEmpty) return null;
    final names = [
      for (final run in runs)
        if (run.phase == ExtensionPhaseDto.on_ &&
            !_stopping.containsValue(run.grant) &&
            _marks[run.instance]?[(row.chat, row.eventId!)] == row.text)
          run.copy.name,
    ];
    return names.isEmpty ? null : names.join(', ');
  }

  /// Dismissal can invalidate the decision before Rust sees it. In that
  /// case a current grant keeps its marks. Never suppress a later run.
  Future<T> _stoppingRun<T>(
    ExtensionCopyDto? copy,
    Future<T> Function() action, {
    required bool forget,
  }) async {
    final grant = runs.where((run) => run.copy == copy).singleOrNull?.grant;
    if (grant == null) return action();
    final token = Object();
    _stopping[token] = grant;
    var retire = true;
    try {
      return await action();
    } on ExtensionFailureDto catch (why) {
      retire = why != ExtensionFailureDto.changed;
      rethrow;
    } finally {
      _stopping.remove(token);
      if (retire && _runs.any((run) => run.grant == grant)) {
        _retired.add(grant);
        if (forget) _forgotten.add(grant);
      }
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

  /// A diagnostic must never open a panel, or change the result of a
  /// completed installation or removal if the panel has already closed.
  Future<ExtensionNoticeDto?> notice() async {
    final opening = _opening;
    if (opening == null) return null;
    try {
      final panel = await opening;
      if (_opening != opening) return null;
      final result = await extensionNotice(sessionId: session, panel: panel);
      return _opening == opening ? result : null;
    } on Object {
      return null;
    }
  }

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
    ExtensionCopyDto? previous,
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

    return _stoppingRun(previous, apply, forget: true);
  }

  Future<List<ExtensionSlotDto>> library() async =>
      extensionLibrary(sessionId: session, panel: await _panel());

  Future<ExtensionSettingsDto> settings(ExtensionCopyDto copy) async =>
      selectExtensionSettings(
        sessionId: session,
        panel: await _panel(),
        copy: copy,
      );

  Future<ExtensionDiscardDto> damaged(String name) async =>
      selectDamagedExtension(
        sessionId: session,
        panel: await _panel(),
        name: name,
      );

  Future<void> change(
    ExtensionCopyDto copy,
    BigInt decision,
    ExtensionChoicesDto choices,
  ) {
    Future<void> apply() async => changeExtension(
      sessionId: session,
      panel: await _panel(),
      decision: decision,
      choices: choices,
    );
    return choices.on_ ? apply() : _stoppingRun(copy, apply, forget: true);
  }

  Future<void> switchRun(ExtensionCopyDto copy, BigInt decision, bool on) {
    Future<void> apply() async => switchExtension(
      sessionId: session,
      panel: await _panel(),
      decision: decision,
      on_: on,
    );
    return on ? apply() : _stoppingRun(copy, apply, forget: false);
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
