import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart' show listEquals;
import 'package:flutter/material.dart';

import '../core/extensions.dart';
import '../core/frb/api/extension_window.dart';
import '../core/outside.dart' show labelControls;
import '../core/protocol.dart' show newActionId;
import 'calendar_time.dart';
import 'key_fence.dart';
import 'model.dart';
import 'pane.dart' show listRowHeight;
import 'reader_warning.dart';
import 'store.dart';
import 'theme.dart';

/// Owned by the window alongside the chat controllers. Pane input only
/// lives in memory; it never enters chat draft storage or a guest request.
class PaneDrafts {
  final _fields = <(String, BigInt, int), DraftController>{};

  void follow(Store store) => _retain((pane, instance, _) {
    final run = store.paneHost?.pane(pane);
    return run != null &&
        run.instance == instance &&
        run.phase == ExtensionPhaseDto.on_ &&
        run.choices.pane &&
        store.state.isOpen(pane);
  });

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
  }
}

class ExtensionPane extends StatelessWidget {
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
  Widget build(BuildContext context) {
    final host = store.paneHost;
    final run = host?.pane(id);
    if (!visible || ModalRoute.isCurrentOf(context) == false) {
      return const SizedBox.shrink();
    }
    if (run == null || run.phase == ExtensionPhaseDto.waitingOpen) {
      host?.resume(id);
    }
    final status = switch (run?.phase) {
      null => 'Unavailable',
      ExtensionPhaseDto.waitingHistory || ExtensionPhaseDto.waitingOpen =>
        'On · Waiting\n${run!.phase.waitingReason}',
      ExtensionPhaseDto.starting => 'Starting…',
      ExtensionPhaseDto.stopping || ExtensionPhaseDto.off => 'Off',
      ExtensionPhaseDto.failed => switch (run?.reason) {
        ExtensionStopDto.tooSlow => 'Off · The extension took too long.',
        ExtensionStopDto.crashed => 'Off · The extension stopped unexpectedly.',
        _ => 'Off · Check the extension in Settings.',
      },
      ExtensionPhaseDto.on_ => run!.choices.pane ? null : 'Permission needed',
    };
    void settings() {
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenExtensionSettings());
    }

    void activate() {
      if (visible && store.state.activeChat != id && focus.context != null) {
        store.dispatch(FocusItem(id));
      }
    }

    return Listener(
      onPointerDown: (_) => activate(),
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
                        store.extensionChannels[run?.choices.channel] ??
                            'Shared list',
                        style: const TextStyle(color: Lalia.dim),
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

class _DrawingState extends State<_Drawing> {
  late BigInt _exposure;
  BigInt? _sent;
  ExtensionDrawingDto? _held;
  ExtensionDrawingDto? _confirm;
  String? _error;

  // Controls can move between rows when an earlier change arrives.
  // Keep their native focus with the control, even across parents.
  final _controls = <int, GlobalKey>{};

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

  bool _withdrawn = false;
  void _withdraw() {
    if (_withdrawn) return;
    _withdrawn = true;
    _confirm = null;
    _held = null;
    unawaited(_report(_exposure + BigInt.one, null));
  }

  @override
  void didUpdateWidget(_Drawing old) {
    super.didUpdateWidget(old);
    if (_withdrawn || old.view != widget.view) {
      // Focus is local and never part of a guest request. Keep the visible
      // field mounted across the handoff, but its old actions stay expired.
      final before = old.view, after = widget.view;
      if (before.width != after.width ||
          before.height != after.height ||
          before.scale != after.scale ||
          before.dark != after.dark) {
        _held = null;
      }
      _show();
    }
    final drawing = widget.run.drawing;
    // The bridge decodes fresh lists even for an unrelated Chat frame.
    // Keep the question only while the control and its audience agree.
    final confirmed = _confirm;
    if (confirmed != null) {
      final before = confirmed.list?.readers;
      final after = drawing?.list?.readers;
      _confirm =
          drawing != null &&
              drawing.exposure == confirmed.exposure &&
              drawing.revision == confirmed.revision &&
              before != null &&
              after != null &&
              listEquals(before.old, after.old) &&
              listEquals(before.unknown, after.unknown)
          ? drawing
          : null;
    }
    if (drawing == null || drawing.exposure != _exposure || drawing == _held) {
      return;
    }
    _held = drawing;
    // Only a new drawing can retire a field. A cover or a pending
    // reply cannot. A later control may reuse the key, never the draft.
    final shown = {
      for (final row in drawing.rows)
        for (final leaf in row)
          if (leaf.role != ExtensionRoleDto.text) leaf.key: leaf.role,
    };
    _controls.removeWhere((key, _) => !shown.containsKey(key));
    widget.pane.drafts._retain(
      (pane, run, key) =>
          pane != widget.pane.id ||
          run != widget.run.instance ||
          shown[key] == ExtensionRoleDto.field,
    );
  }

  void _show() {
    _withdrawn = false;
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
    ExtensionListActionDto? list,
  }) async {
    if (!mounted) return;
    final run = widget.host.pane(widget.pane.id);
    final sharedControl = drawing.list != null && list == null;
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
        (drawing.error != null && list == null)) {
      return;
    }
    if (field?.beforePreedit != null ||
        field?.value.composing.isValid == true) {
      return;
    }
    if (list == ExtensionListActionDto.start &&
        drawing.list?.readers?.ask == true) {
      setState(() => _confirm = drawing);
      return;
    }
    if (list == ExtensionListActionDto.startAnyway && _confirm != drawing) {
      return;
    }
    final text = field?.text;
    final fields = widget.pane.drafts._fields;
    final id = (widget.pane.id, widget.run.instance, key);
    if (text != null &&
        (text.length > 1024 || utf8.encode(text).length > 1024)) {
      setState(
        () => _error = 'Too long. Keep the text within 1,024 UTF-8 bytes.',
      );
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
          list: list,
          text: text,
          checked: checked,
        ),
      );
      if (field != null && fields[id] == field && field.text == text) {
        field.clear();
      }
      if (mounted && _error != null) setState(() => _error = null);
    } on ExtensionFailureDto catch (reason) {
      if (!mounted || _withdrawn || _exposure != drawing.exposure) return;
      if (sharedControl && reason == ExtensionFailureDto.changed) {
        setState(() => _error = 'This changed just now. Look again.');
      } else if (drawing.list == null ||
          reason == ExtensionFailureDto.unavailable) {
        setState(() => _error = 'This control changed. Check the pane again.');
      }
    }
  }

  String _start(ExtensionStartDto start) {
    final author = start.author.replaceAll(labelControls, '�');
    final time = transcriptTime(
      start.stampMs.toInt(),
      widget.pane.store.calendarOffset,
    );
    final when = time == null ? '' : ', ${eventDate(time)} ${shortClock(time)}';
    return 'There is another list here, by $author$when';
  }

  @override
  Widget build(BuildContext context) {
    final drawing = _held;
    if (drawing == null) {
      return Text(_error ?? 'Opening…');
    }
    final list = drawing.list;
    final error = switch (drawing.error) {
      ExtensionDrawingErrorDto.newer => 'This pane needs a newer Lalia.',
      ExtensionDrawingErrorDto.invalid => 'Lalia couldn’t display this pane.',
      ExtensionDrawingErrorDto.tooMuch =>
        list == null ? 'Too much to show here' : 'This list is full',
      null =>
        list?.notice ??
            (widget.run.space == ExtensionSpaceDto.full ? null : _error),
    };
    Widget button(
      String label,
      ExtensionListActionDto action, [
      int index = 0,
    ]) => TextButton(
      onPressed: () => _activate(drawing, index, list: action),
      child: Text(label),
    );
    // Shared controls stay usable through one redraw. The host compares
    // the pressed leaf before acting. Native choices need the exact frame.
    return IgnorePointer(
      ignoring:
          _sent == drawing.revision ||
          drawing.exposure != _exposure ||
          (list == null && widget.run.drawing != drawing),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (error != null) Semantics(liveRegion: true, child: Text(error)),
          if (list != null &&
              (list.selected || list.waiting || list.choices.isNotEmpty) &&
              list.readers != null)
            OlderReaders(list.readers!.inline),
          if (list != null && !list.selected && drawing.error == null)
            Text(
              list.waiting ? 'This list is not here yet.' : 'No list here yet',
            ),
          if (list != null && list.missing > 0)
            Text(
              list.missing == 1
                  ? "1 change can't be shown yet."
                  : "${list.missing} changes can't be shown yet.",
            ),
          for (final row in drawing.rows)
            if (row.length * MediaQuery.textScalerOf(context).scale(118) >
                widget.view.width)
              Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [for (final leaf in row) _leaf(drawing, leaf)],
              )
            else
              Row(
                children: [
                  for (final leaf in row)
                    Expanded(
                      flex: leaf.role == ExtensionRoleDto.button ? 1 : 2,
                      child: _leaf(drawing, leaf),
                    ),
                ],
              ),
          if (list != null) ...[
            for (final (index, start) in list.choices.indexed)
              Row(
                children: [
                  Expanded(child: Text(_start(start))),
                  button('Open', ExtensionListActionDto.open, index),
                ],
              ),
            Wrap(
              children: [
                if (list.back)
                  button('First lists', ExtensionListActionDto.first),
                if (list.more)
                  button('More lists', ExtensionListActionDto.more),
                if (_confirm == drawing && list.readers != null)
                  ConfirmReaders(
                    warning: list.readers!,
                    kind: ReaderKind.lists,
                    channel:
                        widget.pane.store.extensionChannels[widget
                            .run
                            .choices
                            .channel] ??
                        'this channel',
                    cancel: () => setState(() => _confirm = null),
                    start: () => _activate(
                      drawing,
                      0,
                      list: ExtensionListActionDto.startAnyway,
                    ),
                  )
                else
                  button(
                    list.selected || list.waiting ? 'New list' : 'Start',
                    ExtensionListActionDto.start,
                  ),
              ],
            ),
          ],
        ],
      ),
    );
  }

  Widget _leaf(ExtensionDrawingDto drawing, ExtensionLeafDto leaf) {
    final enabled = leaf.enabled && drawing.error == null;
    final label = leaf.label.replaceAll(labelControls, '�');
    final key = leaf.key;
    switch (leaf.role) {
      case ExtensionRoleDto.text:
        return Text(label);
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
        final field = widget.pane.drafts._fields.putIfAbsent((
          widget.pane.id,
          widget.run.instance,
          key,
        ), DraftController.new);
        void submit() => unawaited(_activate(drawing, key, field: field));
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
            textInputAction: TextInputAction.done,
            onEditingComplete: () {},
            onSubmitted: (_) => submit(),
            decoration: InputDecoration(
              labelText: label,
              suffixIcon: IconButton(
                tooltip: label,
                onPressed: enabled ? submit : null,
                icon: const Icon(Icons.arrow_forward),
              ),
            ),
          ),
        );
    }
  }
}
