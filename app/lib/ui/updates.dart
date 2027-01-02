import 'dart:async';

import 'package:flutter/material.dart';

import '../core/devices.dart' show DeviceStep;
import '../core/frb/api/updates.dart';
import '../core/open_io.dart' show updatesOff;
import 'calendar_time.dart';
import 'devices.dart';
import 'hint.dart';
import 'licenses.dart';
import 'model.dart' show CalendarMoment;
import 'release_key.dart';
import 'theme.dart';
import 'version_setting.dart';

/// One subscription for the window. Folding the chat list or opening
/// Settings must not lose a dismissal or start a second download.
class UpdateWindow extends StatefulWidget {
  const UpdateWindow({
    super.key,
    required this.handle,
    required this.restart,
    required this.child,
  });

  final Future<Updates?>? handle;
  final VoidCallback restart;
  final Widget child;

  @override
  State<UpdateWindow> createState() => _UpdateWindowState();
}

class _UpdateWindowState extends State<UpdateWindow> {
  Updates? _updates;
  UpdateView? _view;
  bool _hidden = false;

  @override
  void initState() {
    super.initState();
    unawaited(_watch());
  }

  Future<void> _watch() async {
    final updates = await widget.handle;
    if (updates == null) return;
    _updates = updates;
    var last = BigInt.zero;
    while (mounted) {
      final next = await updates.next(lastNumber: last);
      if (next == null || !mounted) return;
      last = next.number;
      setState(() {
        if (next.problem != null && next.problem != _view?.problem ||
            next.restartProblem != null &&
                next.restartProblem != _view?.restartProblem) {
          _hidden = false;
        }
        _view = next;
      });
    }
  }

  @override
  Widget build(BuildContext context) => UpdateScope(
    updates: _updates,
    view: _view,
    hidden: _hidden,
    hide: () => setState(() => _hidden = true),
    load: () => _updates?.load(),
    cancel: () => _updates?.cancel(),
    restart: widget.restart,
    child: widget.child,
  );
}

class UpdateScope extends InheritedWidget {
  const UpdateScope({
    super.key,
    required this.updates,
    required this.view,
    required this.hidden,
    required this.hide,
    required this.load,
    required this.cancel,
    required this.restart,
    required super.child,
  });

  final Updates? updates;
  final UpdateView? view;
  final bool hidden;
  final VoidCallback hide, load, cancel, restart;

  static UpdateScope? of(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<UpdateScope>();

  @override
  bool updateShouldNotify(UpdateScope old) =>
      view != old.view || hidden != old.hidden;
}

class UpdateLine extends StatelessWidget {
  const UpdateLine({super.key, this.settings = false});

  final bool settings;

  @override
  Widget build(BuildContext context) {
    final scope = UpdateScope.of(context);
    final v = scope?.view;
    if (scope == null || v == null || v.removed || !settings && scope.hidden) {
      return const SizedBox.shrink();
    }
    final ready = v.ready;
    final offered = v.offered;
    final own = v.keys.own == null ? '' : ' (your own release key)';
    final canHide = !settings && !v.loading && !v.closing && !v.busy;
    final loading = v.loading && !v.asking && v.size > BigInt.zero;
    final percent = loading
        ? (v.received * BigInt.from(100) ~/ v.size).toInt()
        : null;
    final look = Look.of(context);
    Widget line(
      String words,
      String? action,
      VoidCallback? press, {
      bool progress = false,
    }) => Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 4,
      children: [
        // Progress stays visible without speaking on every chunk.
        Semantics(
          container: true,
          liveRegion: true,
          label: words,
          excludeSemantics: true,
          child: Text(
            progress && percent != null ? '$words, $percent\u00a0%' : words,
            style: TextStyle(color: look.dim, fontSize: 14),
          ),
        ),
        if (progress && percent != null)
          ExcludeSemantics(
            child: LinearProgressIndicator(value: percent / 100),
          ),
        if (action != null || canHide)
          Row(
            mainAxisAlignment: action == null
                ? MainAxisAlignment.end
                : MainAxisAlignment.spaceBetween,
            children: [
              if (action != null)
                Flexible(
                  child: FilledButton.tonal(
                    onPressed: press,
                    child: Text(action, textAlign: TextAlign.center),
                  ),
                ),
              if (canHide)
                Hint.button(
                  'Hide update',
                  const Icon(Icons.close),
                  scope.hide,
                  iconSize: 16,
                ),
            ],
          ),
      ],
    );

    if (v.closing) {
      return line('Saving, then version $ready starts$own', null, null);
    }
    final lines = [
      // Nothing is left that could start: another window has changed the key.
      if (v.restartProblem case final why? when ready == null)
        line(why, null, null),
      if (ready != null && (!settings || !v.loading))
        if (v.busy)
          line('Version $ready is ready$own', 'After the call', null)
        else
          line(
            v.restartProblem ?? 'Version $ready is ready$own',
            'Restart now',
            v.loading ? null : scope.restart,
          ),
      if (offered != null && !v.busy && (settings || ready == null))
        if (v.loading)
          line(
            'Loading version $offered$own',
            'Cancel',
            scope.cancel,
            progress: true,
          )
        else
          line(
            v.problem ?? 'Version $offered is ready to load$own',
            'Load',
            scope.load,
          ),
    ];
    if (lines.isEmpty) return const SizedBox.shrink();
    return Padding(
      padding: EdgeInsets.symmetric(horizontal: settings ? 0 : 8, vertical: 4),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: lines,
      ),
    );
  }
}

class UpdateSettings extends StatelessWidget {
  const UpdateSettings({super.key, required this.time});

  final CalendarMoment time;

  String _when(int ms) {
    final day = calendarWall(ms, time.offset);
    final today = calendarWall(time.nowMs, time.offset);
    return [
      if (!DateUtils.isSameDay(day, today)) calendarDateLabel(day, today),
      shortClock(day),
    ].join(', ');
  }

  @override
  Widget build(BuildContext context) {
    final scope = UpdateScope.of(context);
    final view = scope?.view;
    final devices = DevicesScope.of(context)?.devices;
    final state = devices?.state.value;
    final removed = view?.removed == true || state?.gone != null;
    final text = Theme.of(context).textTheme;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const Divider(),
        Semantics(
          header: true,
          child: Text('Updates', style: text.titleMedium),
        ),
        if (view == null || removed)
          Text('This is version ${view?.running ?? appVersion}.'),
        if (!removed) ...[
          if (updatesOff case final reason?)
            Text(reason)
          else if (view == null) ...[
            const Text('This build has no updates.'),
            const VersionSetting(),
          ] else ...[
            const UpdateLine(settings: true),
            FilledButton.tonal(
              onPressed:
                  view.looking ||
                      view.keys.damaged ||
                      view.closing ||
                      view.loading ||
                      state?.job?.step == DeviceStep.running
                  ? null
                  : devices?.refresh,
              child: const Text(
                'Look for a new version',
                textAlign: TextAlign.center,
              ),
            ),
            VersionSetting(
              // Another key can take a version away that was put aside.
              key: ValueKey((view.failed, view.keys.own, view.keys.damaged)),
              failed: view.failed,
              answer: view.answer,
            ),
            if (view.lastAnswerMs case final stamp?)
              Text(
                'Last looked: ${_when(stamp.toInt())}',
                style: text.bodySmall,
              ),
            if (scope?.updates case final updates?) ...[
              const SizedBox(height: Lalia.gap),
              ReleaseKeySetting(updates: updates, keys: view.keys),
            ],
          ],
        ],
      ],
    );
  }
}
