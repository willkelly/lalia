import 'package:flutter/material.dart';

import '../core/app_menu.dart';
import 'key_fence.dart' show usesGtk;
import 'model.dart';
import 'store.dart';
import 'theme.dart';

/// One silent test in the open Voice settings menu.
class TalkSetting extends StatefulWidget {
  const TalkSetting(this.store, {super.key});
  final Store store;

  @override
  State<TalkSetting> createState() => _TalkSettingState();
}

class _TalkSettingState extends State<TalkSetting> {
  AppMenuState? _menu;
  (String?, bool, bool)? _feedback;

  @override
  void initState() {
    super.initState();
    if (usesGtk && widget.store.talk.canSave) _read();
  }

  Future<void> _read() async {
    final state = await AppMenu.status();
    if (mounted) setState(() => _menu = state);
  }

  Future<void> _test() async {
    final add = _menu == AppMenuState.absent;
    await widget.store.talk.testKey(addToMenu: add);
    if (mounted && add) await _read();
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final store = widget.store;
    final talk = store.talk;
    return ListenableBuilder(
      listenable: talk,
      builder: (context, _) {
        final s = store.state;
        final key = talk.choosing ? 'F${talk.key}' : s.talkLabel;
        final outside = s.globalTalk || talk.restoring;
        final testing = talk.choosing && talk.assignment != null;
        // A button at the bottom of a short menu can have scrolled the
        // answer above its top. Show each new instruction or failure once.
        final feedback = (talk.setupProblem, talk.desktopWindow, testing);
        if (_feedback != feedback &&
            (talk.setupProblem != null || talk.desktopWindow || testing)) {
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (!context.mounted || _feedback != feedback) return;
            final menu = Scrollable.of(context).position;
            menu.ensureVisible(
              context.findRenderObject()!,
              alignmentPolicy: ScrollPositionAlignmentPolicy.keepVisibleAtStart,
            );
          });
        }
        _feedback = feedback;
        final desktop = talk.configuring || testing || talk.requesting;
        final change = talk.choosing && !desktop && !talk.saving;
        final offer =
            !outside &&
            !desktop &&
            !talk.saving &&
            s.channelPrefs.talk.trigger == null &&
            (_menu == AppMenuState.installed || _menu == AppMenuState.absent);
        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: Lalia.gap,
          children: [
            if (talk.setupProblem case final reason?)
              Semantics(
                liveRegion: true,
                child: Text(reason, style: TextStyle(color: look.amber)),
              ),
            if (talk.saving)
              const Text('Saving…')
            else if (talk.configuring && !testing) ...[
              if (talk.desktopKey case final actual?)
                Text('Desktop key: F$actual.')
              else
                Text('Saved key: ${s.talkLabel}.'),
              if (talk.desktopWindow)
                Semantics(
                  liveRegion: true,
                  child: const Text('Choose the key in your desktop’s window.'),
                ),
            ] else if (testing || talk.requesting) ...[
              Semantics(
                liveRegion: true,
                child: Text(switch (talk.assignment) {
                  null => 'Waiting for the desktop…',
                  _ when talk.held => 'Good, let go.',
                  final actual
                      when !talk.configuring && actual.key != talk.key =>
                    'Your desktop keeps F${actual.key} for Lalia. Hold it for a moment.',
                  final actual => 'Now hold F${actual.key} for a moment.',
                }, style: const TextStyle(fontWeight: FontWeight.bold)),
              ),
              if (testing) ...[
                const Text('Nobody hears this.'),
                const Text('If the key doesn’t work, choose another one.'),
              ],
            ] else if (outside) ...[
              if (s.globalTalk)
                Semantics(
                  liveRegion: true,
                  child: Text('$key works in other apps too.'),
                ),
            ] else if (!change)
              const Text('Works only while Lalia is in front.'),
            if (change) ...[
              DropdownButton<int>(
                isExpanded: true,
                value: talk.key,
                items: [
                  for (var i = 2; i <= 24; i++)
                    if (availableTalkKey(i))
                      DropdownMenuItem(value: i, child: Text('F$i')),
                ],
                onChanged: (key) {
                  if (key != null) talk.select(key);
                },
              ),
              const Text(
                'For a mouse button, map it to F19 in your mouse settings.',
              ),
            ],
            if (offer) ...[
              Text(
                '$key can open your microphone in other apps too, for up to '
                'two minutes. They no longer get $key.',
                style: TextStyle(fontSize: 13, color: look.textDim),
              ),
              if (_menu == AppMenuState.absent)
                const Text('This also adds Lalia to your app menu.'),
            ],
            if (!desktop &&
                !outside &&
                talk.setupProblem == null &&
                _menu == AppMenuState.conflict)
              const Text('Another file is in the way. Lalia left it alone.'),
            if (!desktop &&
                !outside &&
                talk.setupProblem == null &&
                _menu == AppMenuState.failed)
              const Text('Lalia could not access the app menu.'),
            if (!talk.saving && s.coreStopped == null)
              Wrap(
                spacing: Lalia.gap,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  if (offer)
                    FilledButton(
                      onPressed: _test,
                      child: const Text('Use in other apps'),
                    ),
                  if (!talk.choosing || testing || talk.canReopen)
                    TextButton(
                      onPressed: talk.choosing
                          ? talk.changeDesktopKey
                          : talk.choose,
                      child: const Text('Change key'),
                    ),
                  if (talk.desktopWindow)
                    TextButton(
                      onPressed: talk.changeDesktopKey,
                      child: const Text('Open again'),
                    ),
                  if (talk.configuring || testing)
                    TextButton(
                      onPressed: talk.saveLocal,
                      child: const Text('Use in Lalia only'),
                    ),
                  if (change)
                    TextButton(
                      onPressed: talk.saveLocal,
                      child: const Text('Only in Lalia'),
                    ),
                  if (talk.choosing)
                    TextButton(
                      onPressed: talk.cancel,
                      child: const Text('Cancel'),
                    ),
                ],
              ),
          ],
        );
      },
    );
  }
}
