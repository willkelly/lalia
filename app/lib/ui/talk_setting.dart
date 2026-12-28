import 'package:flutter/material.dart';

import 'key_fence.dart' show usesGtk;
import 'model.dart';
import 'store.dart';
import 'talk_status.dart';
import 'theme.dart';

/// Picking from a list avoids recording unrelated keys. The desktop test
/// observes just the registered action, with local talk disabled throughout.
class TalkSetting extends StatelessWidget {
  const TalkSetting(this.store, {this.needsMenu = false, super.key});
  final Store store;
  final bool needsMenu;

  @override
  Widget build(BuildContext context) {
    final talk = store.talk;
    return ListenableBuilder(
      listenable: talk,
      builder: (context, _) {
        final s = store.state;
        final saved = s.channelPrefs.talk;
        final outside = saved.trigger != null;
        final closed = s.mic == MicShown.off;
        final testing = talk.requesting || talk.assignment != null;
        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: Lalia.gap,
          children: [
            if (!talk.choosing) ...[
              ListTile(
                contentPadding: EdgeInsets.zero,
                title: const Text('Push to talk'),
                subtitle: Text(
                  outside
                      ? '${shortcutWords(s)} during a call'
                      : '${s.talkLabel} · In Lalia',
                ),
                trailing: TextButton(
                  onPressed: talk.saving
                      ? null
                      : talk.changeAction == null
                      ? talk.choose
                      : talk.changeKey,
                  child: Text(talk.changeAction ?? 'Change key'),
                ),
              ),
              if (s.voice?.mine != null) TalkStatus(store, inSettings: true),
              if (outside)
                TextButton(
                  onPressed: talk.saving ? null : talk.useInLaliaOnly,
                  child: const Text('Use in Lalia only'),
                ),
            ] else ...[
              const Text(
                'Push to talk',
                style: TextStyle(fontWeight: FontWeight.bold),
              ),
              if (!closed) TalkStatus(store, inSettings: true),
              const Text(
                'For a mouse button, map it to F19 in your mouse settings.',
              ),
              DropdownButton<int>(
                isExpanded: true,
                value: talk.key,
                items: [
                  for (var i = 2; i <= 24; i++)
                    if (availableTalkKey(i))
                      DropdownMenuItem(value: i, child: Text('F$i')),
                ],
                onChanged: talk.saving
                    ? null
                    : (key) {
                        if (key != null) talk.select(key);
                      },
              ),
              if (usesGtk) ...[
                const Text(
                  'While you are in a call with push to talk, this key opens your microphone even when another app is in front, for up to two minutes at a time. Other apps no longer get this key.',
                ),
                if (needsMenu) const Text('Add Lalia to the app menu first.'),
                if (!closed)
                  const Text('Close your microphone before testing the key.')
                else if (talk.requesting)
                  const Text('Waiting for the desktop…')
                else if (talk.assignment case final actual?) ...[
                  Text('Your desktop gave Lalia: $actual'),
                  Semantics(
                    liveRegion: true,
                    child: Text(
                      talk.confirmed
                          ? 'Released. Save to use this key in other apps.'
                          : talk.held
                          ? 'Held. Release the key.'
                          : 'Hold the key until you see “Held”, then release it.',
                    ),
                  ),
                ] else if (talk.changeAction case final action?)
                  OutlinedButton(onPressed: talk.changeKey, child: Text(action))
                else
                  OutlinedButton(
                    onPressed: talk.saving ? null : talk.testKey,
                    child: const Text('Use in other apps'),
                  ),
              ],
              Wrap(
                spacing: Lalia.gap,
                runSpacing: Lalia.gap,
                children: [
                  FilledButton(
                    onPressed: talk.saving || testing && !talk.confirmed
                        ? null
                        : talk.save,
                    child: Text(testing ? 'Save' : 'Save for Lalia only'),
                  ),
                  if (testing)
                    TextButton(
                      onPressed: () => talk.select(talk.key),
                      child: const Text('Use in Lalia only'),
                    ),
                  TextButton(
                    onPressed: talk.saving
                        ? null
                        : () => talk.select(initialTalkChoice.key),
                    child: const Text('Reset to F9'),
                  ),
                  TextButton(
                    onPressed: talk.saving ? null : talk.cancel,
                    child: const Text('Cancel'),
                  ),
                ],
              ),
            ],
            if (talk.problem case final problem?
                when talk.choosing || s.voice?.mine == null || !s.holdsToTalk)
              Semantics(liveRegion: true, child: Text(problem)),
          ],
        );
      },
    );
  }
}
