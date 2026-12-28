import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/frb/api/extension_window.dart'
    show ExtensionPhaseDto, ExtensionStopDto;
import '../core/outside.dart' show isolated, labelControls;
import 'model.dart';
import 'pane.dart' show Glyph;
import 'store.dart';
import 'theme.dart';

String extensionTitle(ExtensionPage page, Store store) => switch (page) {
  LookingForExtension() => 'Extension',
  IncomingExtension() => 'Review extension',
  RemoveExtension() => 'Remove extension?',
  DamagedExtension() => 'Damaged extension',
  CheckingExtension() || ChangingExtension() => 'Extension',
  InstalledExtension(:final copy) => switch (store.hasExtensionControls
      ? store.runFor(copy)?.phase
      : null) {
    ExtensionPhaseDto.starting => 'Installed · Starting',
    ExtensionPhaseDto.on_ => 'Installed · On',
    ExtensionPhaseDto.stopping => 'Installed · Stopping',
    _ => 'Installed · Off',
  },
  AbsentExtension() => 'Not installed',
  ExtensionProblem(:final changed) =>
    changed ? 'Review needed' : 'Couldn’t finish',
};

String _quoted(String name) {
  final safe = name
      .replaceAll(labelControls, '�')
      .replaceAll(RegExp('[“”]'), '"');
  return '“${isolated(safe)}”';
}

class ExtensionScreen extends StatelessWidget {
  const ExtensionScreen({super.key, required this.store, required this.dialog});
  final Store store;
  final ExtensionDialog dialog;

  void _choose(ExtensionAction action) =>
      store.dispatch(ExtensionDecision(dialog.request, action));

  Widget _confirmation(String label) {
    void confirm() => _choose(ExtensionAction.confirm);
    return dialog.page is IncomingExtension
        ? OutlinedButton(onPressed: confirm, child: Text(label))
        : FilledButton(onPressed: confirm, child: Text(label));
  }

  Widget _choices(ExtensionChoices choices, bool hasPane) {
    final channels = store.extensionChannels;
    final selected = channels.containsKey(choices.channel)
        ? choices.channel
        : null;
    void change({String? channel, bool? read, bool? mark, bool? pane}) {
      store.dispatch(
        ChooseExtensionRights(dialog.request, (
          channel: channel ?? choices.channel,
          read: read ?? choices.read,
          mark: mark ?? choices.mark,
          pane: pane ?? choices.pane,
        )),
      );
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        DropdownButton<String>(
          isExpanded: true,
          value: selected,
          hint: Text(
            channels.isEmpty ? 'No channel available' : 'Choose a channel',
          ),
          items: [
            for (final e in channels.entries)
              DropdownMenuItem(
                value: e.key,
                child: Text(_quoted(e.value), overflow: TextOverflow.ellipsis),
              ),
          ],
          onChanged: (channel) => change(channel: channel),
        ),
        if (hasPane) ...[
          CheckboxListTile(
            contentPadding: EdgeInsets.zero,
            value: choices.pane,
            title: const Text(
              'Show a pane and share list changes in this channel',
            ),
            onChanged: selected == null ? null : (pane) => change(pane: pane),
          ),
          const Text(
            'The extension can read its lists here. People in this channel can see '
            'what you submit and the changes you make. Typing stays private until '
            'you submit. Turning it off keeps shared changes. Permission lasts '
            'until you close Lalia. While this permission is active: up to '
            '30 changes in a minute and 300 in 24 hours.',
          ),
        ] else ...[
          CheckboxListTile(
            contentPadding: EdgeInsets.zero,
            value: choices.read,
            title: const Text('Read messages shown to you in this channel'),
            subtitle: const Text(
              'Includes older messages when you scroll back.',
            ),
            onChanged: selected == null ? null : (read) => change(read: read),
          ),
          CheckboxListTile(
            contentPadding: EdgeInsets.zero,
            value: choices.mark,
            title: const Text('Mark messages on this device'),
            onChanged: selected == null ? null : (mark) => change(mark: mark),
          ),
          const Text(
            'Both permissions are needed to turn it on. They last until you close Lalia.',
          ),
        ],
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    final page = dialog.page;
    final pane = switch (page) {
      IncomingExtension(:final copy) ||
      InstalledExtension(:final copy) => copy.pane,
      _ => null,
    };
    final details = <Widget>[];
    const others = 'Your other extensions keep running.';
    const stops =
        'This extension turns off and loses its permissions, even if '
        'the change fails. $others';
    const stays = 'Your messages and saved files will stay. $stops';
    String summary;
    String? note, confirm;
    ExtensionChoices? choices;
    final run = page is InstalledExtension ? store.runFor(page.copy) : null;
    final running =
        run?.phase == ExtensionPhaseDto.on_ ||
        run?.phase == ExtensionPhaseDto.starting;
    switch (page) {
      case LookingForExtension():
        summary = 'Reading the extension…';
      case IncomingExtension(:final copy, :final poster, :final installed):
        final who = poster == null
            ? 'You chose ${_quoted(copy.name)} from a local file.'
            : '${_quoted(poster.name)} shared the extension ${_quoted(copy.name)}.';
        summary = '$who Lalia does not know who made it.';
        note = '';
        if (installed != null) {
          note += installed.publisher != copy.publisher
              ? ' The publisher key is different.'
              : ' The publisher keys match.';
          if (copy.name != installed.name) note += ' The name is different.';
        }
        if (!page.matches) {
          note += ' This file can’t replace your copy.';
        } else if (!page.allowed) {
          note += ' You can only inspect this file.';
        } else {
          confirm = installed == null ? 'Install' : 'Replace';
          choices = page.choices;
          if (choices != null &&
              !store.extensionChannels.containsKey(choices.channel)) {
            confirm = null;
          }
          final effect = installed == null ? others : stops;
          note += ' Installing does not turn it on. $effect';
        }
        note = note.trimLeft();
        if (pane == null) {
          details.add(
            const Text(
              'This includes older messages when you open the channel or '
              'scroll back. It skips your own messages and spoilers.',
            ),
          );
        }
        if (installed == null) {
          details.addAll(_details('New copy', copy));
        } else {
          details.add(_comparison(copy, installed));
        }
        if (poster != null) {
          details.addAll(_field('Posting device', _quoted(poster.device)));
        }
        details.add(
          const Text(
            'Compare the publisher key and SHA-256 with the author '
            'over a trusted channel. The sender may have forwarded the file.',
          ),
        );
      case RemoveExtension(:final copy):
        summary = 'Remove ${_quoted(copy.name)} from this device?';
        note = stays;
        confirm = 'Remove';
        details.addAll(_details('Installed copy', copy));
      case DamagedExtension(:final name, :final reason):
        final why = switch (reason) {
          ExtensionDamage.invalid => 'The file didn’t pass verification.',
          ExtensionDamage.wrongName => 'The name inside the file is different.',
          ExtensionDamage.tooLarge => 'The file is too large to check.',
          ExtensionDamage.unreadable => 'Lalia can’t read the file.',
        };
        summary = '${_quoted(name)} won’t run. $why';
        note = 'Remove the damaged copy from this device? $stays';
        confirm = 'Remove';
      case CheckingExtension(:final review):
        summary = switch (review) {
          IncomingExtension(:final copy, installed: null) =>
            'Checking ${_quoted(copy.name)} before installation…',
          IncomingExtension(:final copy) =>
            'Checking ${_quoted(copy.name)} before replacement…',
          RemoveExtension(:final copy) =>
            'Checking ${_quoted(copy.name)} before removal…',
          DamagedExtension(:final name) =>
            'Checking the damaged copy of ${_quoted(name)} before removal…',
        };
        note =
            'Closing this window won’t undo a change. Open it again to '
            'see the result.';
      case ChangingExtension():
        summary = 'Updating the extension…';
      case InstalledExtension(:final copy):
        summary = '${_quoted(copy.name)} is installed on this device.';
        if (store.hasExtensionControls) {
          final saved = run?.choices;
          choices = (
            channel: saved?.channel ?? '',
            read: saved?.read ?? false,
            mark: saved?.mark ?? false,
            pane: saved?.pane ?? false,
          );
          note = switch (run?.reason) {
            ExtensionStopDto.cleanup =>
              '${copy.name} is off. Turn on will try to finish closing the previous worker.',
            ExtensionStopDto.missingWorker =>
              '${copy.name} is off. Lalia couldn’t find or read its worker.',
            ExtensionStopDto.invalidWorker =>
              'Lalia couldn’t verify the extension worker.',
            ExtensionStopDto.damagedCopy =>
              'The installed copy changed. Review the file again.',
            ExtensionStopDto.unavailable =>
              '${copy.name} is unavailable and is off.',
            ExtensionStopDto.crashed =>
              'The extension worker stopped unexpectedly. ${copy.name} is off.',
            ExtensionStopDto.tooSlow => '${copy.name} was too slow and is off.',
            null => running ? 'Changing these settings turns it off.' : null,
          };
        } else {
          note = 'You can review removal here.';
        }
        details.addAll(_details('Installed copy', copy));
      case AbsentExtension(:final name):
        summary = name == null
            ? 'No extensions are installed on this device.'
            : '${_quoted(name)} isn’t installed on this device.';
      case ExtensionProblem(:final reason):
        summary = switch (reason) {
          ExtensionFailure.changed =>
            'The file or your access changed. Review it again before continuing.',
          ExtensionFailure.uncertain =>
            'Lalia could not tell whether this worked. Look again.',
          ExtensionFailure.workerMissing =>
            'Lalia couldn’t find or read the extension worker.',
          ExtensionFailure.unavailable =>
            'Lalia couldn’t check the extension. Review it again.',
          ExtensionFailure.invalid =>
            'This file is not an extension Lalia can read.',
          ExtensionFailure.chooseAgain =>
            'The saved file changed or is no longer shown. '
                'Close this window and choose a saved file again.',
        };
    }
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: Lalia.gap,
        children: [
          Semantics(
            identifier: 'extension-status',
            liveRegion: true,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: Lalia.gap,
              children: [
                Text(summary),
                if (page is IncomingExtension) ...[
                  if (pane != null)
                    const Text(
                      'It cannot read chat, send messages or change notifications.',
                    )
                  else ...[
                    if (choices == null)
                      const Text(
                        'It can: read messages shown to you in this channel '
                        'and mark them on this device.',
                      ),
                    const Text(
                      'It cannot: read other channels, send anything, '
                      'or change your notifications.',
                    ),
                  ],
                ],
                if (note != null)
                  Text(
                    note,
                    style: const TextStyle(color: Lalia.soft, fontSize: 13),
                  ),
              ],
            ),
          ),
          if (choices != null) _choices(choices, pane != null),
          Wrap(
            spacing: Lalia.gap,
            children: [
              OutlinedButton(
                autofocus: true,
                onPressed: () => _choose(ExtensionAction.close),
                child: Text(confirm == null ? 'Close' : 'Cancel'),
              ),
              if (confirm != null)
                Focus(
                  canRequestFocus: false,
                  onKeyEvent: (_, event) =>
                      event.logicalKey == LogicalKeyboardKey.enter ||
                          event.logicalKey == LogicalKeyboardKey.numpadEnter
                      ? KeyEventResult.handled
                      : KeyEventResult.ignored,
                  child: _confirmation(confirm),
                ),
              if (page is IncomingExtension && page.installed != null)
                TextButton(
                  onPressed: () => _choose(ExtensionAction.showInstalled),
                  child: const Text('Show installed copy'),
                ),
              if (page is InstalledExtension && store.hasExtensionControls)
                if (running)
                  OutlinedButton(
                    onPressed: () => _choose(ExtensionAction.turnOff),
                    child: const Text('Turn off'),
                  )
                else if (choices != null &&
                    run?.phase != ExtensionPhaseDto.stopping)
                  OutlinedButton(
                    onPressed:
                        (pane == null
                                ? choices.read && choices.mark
                                : choices.pane) &&
                            store.extensionChannels.containsKey(choices.channel)
                        ? () => _choose(ExtensionAction.turnOn)
                        : null,
                    child: const Text('Turn on'),
                  ),
              if (page is InstalledExtension &&
                  pane != null &&
                  store.hasExtensionControls)
                FilledButton(
                  onPressed: () => store.dispatch(ShowPage(pane)),
                  child: const Text('Open beside chat'),
                ),
              if (page is InstalledExtension)
                TextButton(
                  onPressed: () => _choose(ExtensionAction.removal),
                  child: const Text('Review removal'),
                ),
              if (page is ExtensionProblem &&
                  page.reason != ExtensionFailure.chooseAgain)
                TextButton(
                  onPressed: () => _choose(ExtensionAction.again),
                  child: const Text('Look again'),
                ),
            ],
          ),
          if (details.isNotEmpty)
            TextButton.icon(
              onPressed: () => _choose(ExtensionAction.details),
              icon: Glyph(
                dialog.details ? Icons.expand_less : Icons.expand_more,
                size: 18,
              ),
              label: Semantics(
                expanded: dialog.details,
                child: const Text('Details'),
              ),
            ),
          if (dialog.details) ...details,
        ],
      ),
    );
  }
}

Widget _comparison(ExtensionCopy incoming, ExtensionCopy installed) =>
    LayoutBuilder(
      builder: (context, size) {
        final wide =
            size.maxWidth >= MediaQuery.textScalerOf(context).scale(520);
        return Wrap(
          spacing: Lalia.gap,
          runSpacing: Lalia.gap,
          children: [
            for (final (label, copy) in [
              ('New copy', incoming),
              ('Installed copy', installed),
            ])
              SizedBox(
                width: wide ? (size.maxWidth - Lalia.gap) / 2 : size.maxWidth,
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: Lalia.gap,
                  children: _details(label, copy),
                ),
              ),
          ],
        );
      },
    );

List<Widget> _details(String title, ExtensionCopy copy) => [
  Text(
    '$title · ${_quoted(copy.name)}',
    style: const TextStyle(color: Lalia.accent),
  ),
  Text('Component size: ${copy.bytes} bytes'),
  ..._field('Publisher key', copy.publisher),
  ..._field('Package SHA-256', copy.digest),
];

List<Widget> _field(String label, String value) => [
  Text(label, style: const TextStyle(color: Lalia.soft)),
  SelectableText(value, style: Lalia.code, textDirection: TextDirection.ltr),
];
