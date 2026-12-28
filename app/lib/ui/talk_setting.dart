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
    final store = widget.store;
    final talk = store.talk;
    return ListenableBuilder(
      listenable: talk,
      builder: (context, _) {
        final s = store.state;
        final key = talk.choosing ? 'F${talk.key}' : s.talkLabel;
        final outside = s.globalTalk || talk.restoring;
        final testing =
            talk.requesting || talk.choosing && talk.assignment != null;
        final change = talk.choosing && !testing && !talk.saving;
        final offer =
            _menu == AppMenuState.installed || _menu == AppMenuState.absent;
        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: Lalia.gap,
          children: [
            if (talk.setupProblem case final reason?)
              Semantics(
                liveRegion: true,
                child: Text(reason, style: const TextStyle(color: Lalia.amber)),
              ),
            if (talk.saving)
              const Text('Saving…')
            else if (testing) ...[
              Semantics(
                liveRegion: true,
                child: Text(switch (talk.assignment) {
                  null => 'Waiting for the desktop…',
                  _ when talk.held => 'Good, let go.',
                  final actual when actual.key != talk.key =>
                    'Your desktop keeps F${actual.key} for Lalia. Hold it for a moment.',
                  _ => 'Now hold $key for a moment.',
                }, style: const TextStyle(fontWeight: FontWeight.bold)),
              ),
              if (!talk.requesting) const Text('Nobody hears this.'),
            ] else if (outside) ...[
              if (s.globalTalk)
                Semantics(
                  liveRegion: true,
                  child: Text('$key works in other apps too.'),
                ),
            ] else if (!change)
              const Text('Works only while Lalia is in front.'),
            if (change) ...[
              if (s.channelPrefs.talk.trigger != null)
                TextButton(
                  onPressed: talk.saveLocal,
                  child: const Text('Use in Lalia only'),
                ),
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
            if (!outside && !testing && !talk.saving && offer) ...[
              Text(
                '$key can open your microphone in other apps too, for up to '
                'two minutes. They no longer get $key.',
                style: const TextStyle(fontSize: 13, color: Lalia.textDim),
              ),
              if (_menu == AppMenuState.absent)
                const Text('This also adds Lalia to your app menu.'),
            ],
            if (!testing &&
                !outside &&
                talk.setupProblem == null &&
                _menu == AppMenuState.conflict)
              const Text('Another file is in the way. Lalia left it alone.'),
            if (!testing &&
                !outside &&
                talk.setupProblem == null &&
                _menu == AppMenuState.failed)
              const Text('Lalia could not access the app menu.'),
            if (!talk.saving && s.coreStopped == null)
              Wrap(
                spacing: Lalia.gap,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  if (!outside && !testing && offer)
                    FilledButton(
                      onPressed: _test,
                      child: const Text('Use in other apps'),
                    ),
                  if (!talk.choosing)
                    TextButton(
                      onPressed: talk.choose,
                      child: const Text('Change key'),
                    ),
                  if (change && s.channelPrefs.talk.trigger == null)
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
            if (change && _menu == AppMenuState.installed)
              const Text(
                'To change a shortcut GNOME remembers, open GNOME Settings → '
                'Apps → Lalia → Global Shortcuts.',
              ),
          ],
        );
      },
    );
  }
}
