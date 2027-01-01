import 'dart:async';
import 'dart:collection';
import 'dart:convert';

import 'package:flutter/foundation.dart' show listEquals;
import 'package:flutter/material.dart';

import '../core/extensions.dart';
import '../core/frb/api/extension_window.dart';
import '../core/outside.dart' show labelControls;
import '../core/protocol.dart' show newActionId;
import 'calendar_time.dart';
import 'hint.dart';
import 'ident.dart';
import 'key_fence.dart';
import 'keys.dart' show mouseHistoryButtons;
import 'model.dart';
import 'pane.dart' show listRowHeight;
import 'person_row.dart';
import 'reader_warning.dart';
import 'store.dart';
import 'theme.dart';

part 'extension_calendar.dart';
part 'extension_directory.dart';

/// Owned by the window alongside the chat controllers. Pane input only
/// lives in memory; it never enters chat draft storage or a guest request.
class PaneDrafts {
  final _fields = <(String, BigInt, int), DraftController>{};
  final _events = <(String, BigInt), _EventDraft>{};

  void follow(Store store) {
    ExtensionChoicesDto? live(String pane, BigInt grant) {
      final run = store.paneHost?.pane(pane);
      return run != null &&
              run.grant == grant &&
              (run.phase == ExtensionPhaseDto.on_ ||
                  run.phase == ExtensionPhaseDto.starting ||
                  run.phase.waitingReason != null) &&
              store.state.isOpen(pane)
          ? run.choices
          : null;
    }

    _retain((pane, grant, _) => live(pane, grant)?.writes == true);
    for (final id in _events.keys.toList()) {
      if (live(id.$1, id.$2)?.records?.save != true) _forgetEvent(id);
    }
  }

  void _forgetEvent((String, BigInt) id) {
    final draft = _events.remove(id);
    if (draft != null) {
      WidgetsBinding.instance.addPostFrameCallback((_) => draft.dispose());
    }
  }

  void _retain(bool Function(String, BigInt, int) keep) {
    _fields.removeWhere((key, field) {
      if (keep(key.$1, key.$2, key.$3)) return false;
      // The last frame still owns the field.
      WidgetsBinding.instance.addPostFrameCallback((_) => field.dispose());
      return true;
    });
  }

  void dispose() {
    for (final field in _fields.values) {
      field.dispose();
    }
    _fields.clear();
    for (final draft in _events.values) {
      draft.dispose();
    }
    _events.clear();
  }
}

class ExtensionPane extends StatefulWidget {
  const ExtensionPane(
    this.store,
    this.id,
    this.focus,
    this.drafts, {
    super.key,
  });
  final Store store;
  final String id;
  final FocusNode focus;
  final PaneDrafts drafts;

  bool get focused => store.state.windowFocused && store.state.activeChat == id;

  bool get visible {
    final s = store.state;
    return !s.windowHidden &&
        s.dialog == null &&
        !s.drawerOpen &&
        s.jump == null &&
        s.visible(id);
  }

  @override
  State<ExtensionPane> createState() => _ExtensionPaneState();

  Widget _content(ExtensionWindow? host, ExtensionRunDto? run) {
    final status = switch (run?.phase) {
      null => 'Unavailable',
      ExtensionPhaseDto.waitingHistory ||
      ExtensionPhaseDto.waitingOpen ||
      ExtensionPhaseDto.waitingCapacity =>
        'On · Waiting\n${run!.phase.waitingReason}',
      ExtensionPhaseDto.starting => 'Starting…',
      ExtensionPhaseDto.stopping || ExtensionPhaseDto.off => 'Off',
      ExtensionPhaseDto.failed => switch (run?.reason) {
        ExtensionStopDto.tooSlow => 'Off · The extension took too long.',
        ExtensionStopDto.crashed => 'Off · The extension stopped unexpectedly.',
        _ => 'Off · Check the extension in Settings.',
      },
      ExtensionPhaseDto.on_ =>
        run!.choices.records?.read == true ||
                run.choices.sources != null && run.choices.enabled
            ? null
            : 'Permission needed',
    };
    void settings() {
      store.dispatch(const OpenSettings());
      store.dispatch(OpenExtensionSettings(run?.copy));
    }

    void activate() {
      if (visible && store.state.activeChat != id && focus.context != null) {
        store.dispatch(FocusItem(id));
      }
    }

    return Listener(
      onPointerDown: (e) {
        if (e.buttons & mouseHistoryButtons == 0) activate();
      },
      child: Focus(
        focusNode: focus,
        onFocusChange: (focused) {
          if (focused) activate();
        },
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: Lalia.pad),
          // In a short window the channel and Settings can fill the
          // viewport by themselves. Scroll them with the controls.
          child: LayoutBuilder(
            builder: (context, box) => SingleChildScrollView(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Wrap(
                    alignment: WrapAlignment.spaceBetween,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      Text(
                        run?.copy.sources != null
                            ? run!.copy.name
                            : store.extensionChannels[run?.choices.channel] ??
                                  (run?.copy.requestsDate == true
                                      ? 'Shared calendar'
                                      : run?.copy.name ?? 'Shared items'),
                        style: TextStyle(color: Look.of(context).dim),
                        overflow: TextOverflow.ellipsis,
                      ),
                      if (host != null)
                        TextButton(
                          onPressed: settings,
                          child: const Text('Settings'),
                        ),
                    ],
                  ),
                  if (status == null && run?.space != null)
                    Wrap(
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: [
                        Text(
                          run!.space == ExtensionSpaceDto.full
                              ? 'This extension has used its ${run.choices.spaceMb} MB here.'
                              : 'This extension has used at least 80% of its ${run.choices.spaceMb} MB here.',
                        ),
                        TextButton(
                          onPressed: settings,
                          child: const Text('Allow more'),
                        ),
                      ],
                    ),
                  if (status != null || host == null || run == null)
                    Text(status ?? 'Unavailable')
                  else if (box.maxHeight >= 1 && box.maxWidth >= 1)
                    _Drawing(
                      this,
                      host,
                      run,
                      ExtensionViewDto(
                        width: box.maxWidth.floor(),
                        height: box.maxHeight.floor(),
                        scale:
                            (MediaQuery.textScalerOf(context).scale(16) *
                                    1000 /
                                    16)
                                .round(),
                        dark: Theme.of(context).brightness == Brightness.dark,
                        focused: focused,
                      ),
                      key: ValueKey((host, id, run.instance)),
                    ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _ExtensionPaneState extends State<ExtensionPane> {
  ExtensionWindow? _shown;
  Widget? _child;
  Record? _inputs;
  List<_Place?>? _places;

  @override
  void initState() {
    super.initState();
    widget.store.addListener(_check);
  }

  void _hide() {
    _shown?.visible(widget.id, this, false);
    _shown = null;
    _child = null;
  }

  void _check() {
    // Minimize can suspend builds, and a temporary cover expires actions
    // even if the next frame shows this pane in the same position.
    if (!widget.visible || _shown != widget.store.paneHost) _hide();
  }

  @override
  void didUpdateWidget(ExtensionPane old) {
    super.didUpdateWidget(old);
    if (old.store != widget.store || old.id != widget.id) {
      old.store.removeListener(_check);
      _shown?.visible(old.id, this, false);
      _shown = null;
      _child = null;
      widget.store.addListener(_check);
    }
  }

  @override
  void dispose() {
    widget.store.removeListener(_check);
    _hide();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final store = widget.store;
    final host = store.paneHost;
    if (!widget.visible || ModalRoute.isCurrentOf(context) == false) {
      _hide();
      return const SizedBox.shrink();
    }
    if (_shown != host) {
      _hide();
      _shown = host;
      host?.visible(widget.id, this, true);
    }
    final run = host?.pane(widget.id);
    final inputs = (
      host,
      widget.focus,
      widget.focused,
      widget.drafts,
      run,
      store.extensionChannels[run?.choices.channel],
      store.calendarOffset,
    );
    final directory = run?.drawing?.directory;
    final places = directory == null
        ? null
        : [
            for (final entry in directory.entries)
              _destination(store, host!, run!, entry),
          ];
    // Preserve the identical subtree for an acknowledged, unchanged view.
    // Native directory labels can change independently of a guest drawing.
    if (_child == null || inputs != _inputs || !listEquals(places, _places)) {
      _inputs = inputs;
      _places = places;
      _child = widget._content(host, run);
    }
    return _child!;
  }
}

class _Drawing extends StatefulWidget {
  const _Drawing(
    this.pane,
    this.host,
    this.run,
    this.view, {
    required super.key,
  });
  final ExtensionPane pane;
  final ExtensionWindow host;
  final ExtensionRunDto run;
  final ExtensionViewDto view;

  @override
  State<_Drawing> createState() => _DrawingState();
}

abstract class _PaneState extends State<_Drawing> {
  late BigInt _exposure;
  BigInt? _sent;
  ExtensionDrawingDto? _held;
  String? _error;
  bool _withdrawn = false;
}

class _PendingCreate {
  _PendingCreate(this.key, this.field, this.checked) : text = field?.text;

  final int key;
  final DraftController? field;
  final String? text;
  final bool? checked;
}

class _DrawingState extends _PaneState with _Directory, _Calendar {
  _PendingCreate? _confirm;

  // Controls can move between rows when an earlier change arrives.
  // Keep their native focus with the control, even across parents.
  final _controls = <int, GlobalKey>{};
  var _leaves = <int, ExtensionLeafDto>{};

  @override
  void initState() {
    super.initState();
    widget.pane.store.addListener(_visibilityChanged);
    _show();
  }

  // Minimize can suspend frames before Flutter unmounts this widget.
  // Expire the ticket immediately, even for a cover shorter than one frame.
  void _visibilityChanged() {
    if (!widget.pane.visible) _withdraw();
  }

  void _withdraw() {
    if (_withdrawn) return;
    _withdrawn = true;
    _resetCalendar();
    _confirm = null;
    _held = null;
    _leaves.clear();
    unawaited(_report(_exposure + BigInt.one, null));
  }

  @override
  void didUpdateWidget(_Drawing old) {
    super.didUpdateWidget(old);
    if (_withdrawn || old.view != widget.view) {
      // Reflow the last tree while waiting for the new view. The field
      // keeps focus, but the old exposure can no longer submit anything.
      final before = old.view, after = widget.view;
      if (_held?.rows.isEmpty == true &&
          (before.width != after.width ||
              before.height != after.height ||
              before.scale != after.scale ||
              before.dark != after.dark)) {
        _held = null;
      }
      _show();
    }
    final drawing = widget.run.drawing;
    _checkCalendar(drawing);
    if (drawing == null || drawing.exposure != _exposure) {
      if (widget.run.choices.sources != null) _held = null;
      _confirm = null;
      return;
    }
    final shown = drawing == _held
        ? _leaves
        : {
            for (final row in drawing.rows)
              for (final leaf in row)
                if (leaf.key != 0) leaf.key: leaf,
          };
    // A Chat frame can decode the same control and audience into fresh lists.
    if (_confirm case final pending?) {
      final before = _held?.records?.readers, after = drawing.records?.readers;
      final key = pending.key;
      if (!widget.run.choices.writes ||
          pending.field?.text != pending.text ||
          _held?.revision != drawing.revision ||
          !listEquals(before?.old, after?.old) ||
          !listEquals(before?.unknown, after?.unknown) ||
          drawing.error != null ||
          _leaves[key] != shown[key]) {
        _confirm = null;
      }
    }
    if (drawing == _held) return;
    _held = drawing;
    _leaves = shown;
    // Only a new drawing can retire a field. A later control may reuse
    // the key, never the draft.
    _controls.removeWhere((key, _) => !shown.containsKey(key));
    widget.pane.drafts._retain(
      (pane, run, key) =>
          pane != widget.pane.id ||
          run != widget.run.grant ||
          shown[key]?.role == ExtensionRoleDto.field,
    );
  }

  void _show() {
    _withdrawn = false;
    _resetCalendar();
    _confirm = null;
    _error = null;
    final number = _exposure = widget.host.nextExposure();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted &&
          !_withdrawn &&
          number == _exposure &&
          widget.pane.visible) {
        unawaited(_report(number, widget.view));
      }
    });
  }

  Future<void> _report(BigInt number, ExtensionViewDto? view) async {
    try {
      await widget.host.expose(
        widget.pane.id,
        widget.run.instance,
        number,
        view,
      );
    } on ExtensionFailureDto {
      if (mounted && !_withdrawn && number == _exposure) {
        setState(() {
          _held = null;
          _leaves.clear();
          _confirm = null;
          _error = 'Unavailable';
        });
      }
    }
  }

  @override
  void dispose() {
    widget.pane.store.removeListener(_visibilityChanged);
    _withdraw();
    super.dispose();
  }

  Future<void> _activate(
    ExtensionDrawingDto drawing,
    int key, {
    DraftController? field,
    bool? checked,
    ExtensionRecordsActionDto? records,
  }) async {
    if (!mounted) return;
    final run = widget.host.pane(widget.pane.id);
    final sharedControl = drawing.records != null && records == null;
    final paging = records == .more || records == .first;
    if (_withdrawn ||
        !widget.pane.visible ||
        ModalRoute.of(context)?.isCurrent == false ||
        !widget.view.focused ||
        !widget.pane.focused ||
        run == null ||
        run.instance != widget.run.instance ||
        run.phase != ExtensionPhaseDto.on_ ||
        (sharedControl ? _held != drawing : run.drawing != drawing) ||
        drawing.exposure != _exposure ||
        _sent == drawing.revision ||
        (!paging &&
            (drawing.error != null ||
                key <= 0 ||
                _leaves[key]?.role != .page && !run.choices.writes))) {
      return;
    }
    final fields = widget.pane.drafts._fields;
    final id = _fieldId(key);
    if (field != null &&
        (fields[id] != field ||
            field.beforePreedit != null ||
            field.value.composing.isValid)) {
      return;
    }
    final text = field?.text;
    if (text != null &&
        (text.length > 1024 || utf8.encode(text).length > 1024)) {
      setState(
        () => _error = 'Too long. Keep the text within 1,024 UTF-8 bytes.',
      );
      return;
    }
    if (records == null &&
        _leaves[key]?.creates == true &&
        drawing.records?.readers?.ask == true) {
      if (run.drawing != drawing) return;
      setState(() {
        _error = null;
        _confirm = _PendingCreate(key, field, checked);
      });
      return;
    }
    setState(() {
      _confirm = null;
      _sent = drawing.revision;
      _error = null;
    });
    try {
      await widget.host.activate(
        widget.pane.id,
        widget.run.instance,
        ExtensionActionDto(
          actionId: newActionId(),
          exposure: _exposure,
          revision: drawing.revision,
          control: key,
          records: records,
          text: text,
          checked: checked,
        ),
      );
      if (field != null && fields[id] == field && field.text == text) {
        field.clear();
      }
    } on ExtensionFailureDto catch (reason) {
      if (!mounted || _withdrawn || _exposure != drawing.exposure) return;
      if (drawing.records != null && reason == ExtensionFailureDto.changed) {
        setState(() => _error = 'This changed just now. Look again.');
      } else if (drawing.records == null ||
          reason == ExtensionFailureDto.unavailable) {
        setState(() => _error = 'This control changed. Check the pane again.');
      }
    }
  }

  Widget _question(ExtensionDrawingDto drawing, _PendingCreate pending) =>
      ConfirmReaders(
        warning: drawing.records!.readers!,
        kind: ReaderKind.records,
        channel:
            widget.pane.store.extensionChannels[widget.run.choices.channel] ??
            'this channel',
        cancel: () => setState(() => _confirm = null),
        start: () async {
          if (_confirm != pending || pending.field?.text != pending.text) {
            return;
          }
          await _activate(
            drawing,
            pending.key,
            field: pending.field,
            checked: pending.checked,
            records: ExtensionRecordsActionDto.createAnyway,
          );
        },
      );

  @override
  Widget build(BuildContext context) {
    final drawing = _held;
    if (drawing == null) {
      return Text(_error ?? 'Opening…');
    }
    final records = drawing.records;
    final notice = records?.notice ?? drawing.calendar?.notice;
    final error = switch (drawing.error) {
      ExtensionDrawingErrorDto.newer => 'This pane needs a newer Lalia.',
      ExtensionDrawingErrorDto.invalid =>
        drawing.calendar?.notice == null
            ? 'Lalia couldn’t display this pane.'
            : null,
      ExtensionDrawingErrorDto.tooMuch => 'Too much to show here',
      null =>
        notice != null || widget.run.space == ExtensionSpaceDto.full
            ? null
            : _error,
    };
    Widget button(String label, ExtensionRecordsActionDto action) => TextButton(
      key: ValueKey(action),
      onPressed: () => _activate(drawing, 0, records: action),
      child: Text(label),
    );
    // The host can recheck a pressed leaf through one redraw. Native
    // paging and confirmation need the exact frame.
    return IgnorePointer(
      ignoring:
          _sent == drawing.revision ||
          drawing.exposure != _exposure ||
          (records == null && widget.run.drawing != drawing),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (notice != null) Semantics(liveRegion: true, child: Text(notice)),
          if (error != null) Semantics(liveRegion: true, child: Text(error)),
          if (drawing.directory case final directory?)
            ..._directory(drawing, directory),
          if (drawing.calendar case final calendar?)
            ..._calendar(drawing, calendar),
          if (records?.readers case final readers?)
            OlderReaders(readers.inline),
          if (records != null && records.missing > 0)
            Text(
              records.missing == 1
                  ? "1 change can't be shown yet."
                  : "${records.missing} changes can't be shown yet.",
            ),
          if (drawing.rows.isNotEmpty) _tree(drawing),
          if (records != null && (records.back || records.more))
            Wrap(
              children: [
                if (records.back) button('First', .first),
                if (records.more) button('More', .more),
              ],
            ),
        ],
      ),
    );
  }

  Widget _tree(ExtensionDrawingDto drawing) {
    // The bridge flattens columns into complete, nonempty rows.
    final columns = SplayTreeMap<int, List<List<ExtensionLeafDto>>>();
    for (final row in drawing.rows) {
      (columns[row.first.column ?? 0] ??= []).add(row);
    }
    final gap = Look.of(context).gap;
    final body = Theme.of(context).textTheme.bodyMedium!;
    final em = MediaQuery.textScalerOf(context).scale(body.fontSize!);
    final available = widget.view.width.toDouble();
    final share = (available - (columns.length - 1) * gap) / columns.length;
    final stack = share < 12 * em;
    final width = stack ? available : share;
    final cell = 2 * em + gap / 2;

    Widget line(List<ExtensionLeafDto> row) {
      final fixed = row.where((leaf) => leaf.role == .cell).length;
      final needed = fixed * cell + (row.length - fixed) * 8 * em;
      final wrap = fixed == row.length || needed > width;
      final children = [
        for (final leaf in row)
          if (leaf.role == .cell)
            SizedBox.square(dimension: cell, child: _leaf(drawing, leaf))
          else if (wrap)
            SizedBox(width: width, child: _leaf(drawing, leaf))
          else
            Expanded(
              flex: leaf.role == .button || leaf.role == .page ? 1 : 2,
              child: _leaf(drawing, leaf),
            ),
      ];
      return wrap ? Wrap(children: children) : Row(children: children);
    }

    final pending = _confirm;
    Widget column(List<List<ExtensionLeafDto>> rows) => Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final row in rows) ...[
          line(row),
          if (pending != null && row.any((leaf) => leaf.key == pending.key))
            _question(drawing, pending),
        ],
      ],
    );
    if (columns.length == 1) return column(columns.values.single);
    // Keep Tab and screen readers in one column at a time, even when
    // the tops of controls in different columns happen to line up.
    return Flex(
      direction: stack ? Axis.vertical : Axis.horizontal,
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: gap,
      children: [
        for (final rows in columns.values)
          SizedBox(
            width: width,
            child: Semantics(
              container: true,
              explicitChildNodes: true,
              child: FocusTraversalGroup(child: column(rows)),
            ),
          ),
      ],
    );
  }

  Widget _cell(ExtensionLeafDto leaf, String label) {
    final look = Look.of(context);
    final ink = switch (leaf.tone) {
      1 => look.accent,
      2 => look.warning,
      3 => look.dim,
      _ => look.text,
    };
    return Semantics(
      container: true,
      excludeSemantics: true,
      label: leaf.spoken?.replaceAll(labelControls, '�') ?? label,
      child: Container(
        alignment: Alignment.center,
        margin: EdgeInsets.all(look.gap / 4),
        decoration: BoxDecoration(
          color: look.panelRaised,
          border: Border.all(color: ink),
          borderRadius: look.tileCorners,
        ),
        child: FittedBox(
          fit: BoxFit.scaleDown,
          child: Text(label, style: Lalia.mono.copyWith(color: ink)),
        ),
      ),
    );
  }

  Widget _leaf(ExtensionDrawingDto drawing, ExtensionLeafDto leaf) {
    final enabled =
        (leaf.role == .page || widget.run.choices.writes) &&
        leaf.enabled &&
        drawing.error == null;
    final key = leaf.key;
    final label = key != 0 && leaf.label.trim().isEmpty
        ? '(no name)'
        : leaf.label.replaceAll(labelControls, '�');
    switch (leaf.role) {
      case ExtensionRoleDto.text:
        return Text(label);
      case ExtensionRoleDto.time:
        final stamp = leaf.stampMs;
        if (stamp == null) return const Text('Invalid time');
        return Text(
          eventTime(stamp.toInt(), offset: widget.pane.store.calendarOffset),
        );
      case ExtensionRoleDto.cell:
        return _cell(leaf, label);
      case ExtensionRoleDto.page:
      case ExtensionRoleDto.button:
        return TextButton(
          key: _controls.putIfAbsent(key, GlobalKey.new),
          onPressed: enabled ? () => _activate(drawing, key) : null,
          child: Text(label),
        );
      case ExtensionRoleDto.checkbox:
        return CheckboxListTile(
          key: _controls.putIfAbsent(key, GlobalKey.new),
          minTileHeight: listRowHeight(context),
          contentPadding: EdgeInsets.zero,
          controlAffinity: ListTileControlAffinity.leading,
          title: Text(label),
          value: leaf.checked,
          onChanged: enabled
              ? (v) => _activate(drawing, key, checked: v)
              : null,
        );
      case ExtensionRoleDto.field:
        return _input(drawing, key, label, enabled);
    }
  }

  (String, BigInt, int) _fieldId(int key) =>
      (widget.pane.id, widget.run.grant, key);

  Widget _input(
    ExtensionDrawingDto drawing,
    int key,
    String label,
    bool enabled,
  ) {
    final field = widget.pane.drafts._fields.putIfAbsent(
      _fieldId(key),
      DraftController.new,
    );
    void submit() {
      if (enabled) unawaited(_activate(drawing, key, field: field));
    }

    return Focus(
      key: _controls.putIfAbsent(key, GlobalKey.new),
      canRequestFocus: false,
      onKeyEvent: (_, event) {
        if (editsPreedit(field, event)) {
          return KeyEventResult.skipRemainingHandlers;
        }
        if (!isEnter(field, event)) return KeyEventResult.ignored;
        return enterSends(event, submit);
      },
      child: TextField(
        controller: field,
        enabled: enabled,
        onChanged: (_) {
          if (_confirm?.field == field) setState(() => _confirm = null);
        },
        textInputAction: TextInputAction.done,
        onEditingComplete: () {},
        onSubmitted: (_) => submit(),
        decoration: InputDecoration(
          labelText: label,
          suffixIcon: Hint.button(
            label,
            const Icon(Icons.arrow_forward),
            enabled ? submit : null,
          ),
        ),
      ),
    );
  }
}
