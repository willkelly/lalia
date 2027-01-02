import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/frb/api/extension_window.dart' show ExtensionPhaseDto;
import '../core/outside.dart' show isolated, labelControls;
import 'model.dart';
import 'pane.dart' show Glyph;
import 'store.dart';
import 'theme.dart';

String extensionTitle(ExtensionPage page, Store store) => switch (page) {
  ExtensionLibrary() => 'Extensions',
  LookingForExtension() ||
  CheckingExtension() ||
  ChangingExtension() => 'Extension',
  IncomingExtension() => 'Review extension',
  RemoveExtension() => 'Remove extension?',
  DamagedExtension() => 'Off · Review permissions',
  InstalledExtension() when !store.hasExtensionControls => 'Installed · Off',
  InstalledExtension(:final copy) => switch (store.runFor(copy)?.phase) {
    ExtensionPhaseDto.starting => 'Installed · Starting',
    ExtensionPhaseDto.on_ => 'Installed · On',
    ExtensionPhaseDto.waitingOpen when copy.command != null => 'Installed · On',
    ExtensionPhaseDto.stopping => 'Installed · Stopping',
    ExtensionPhaseDto.waitingHistory ||
    ExtensionPhaseDto.waitingCapacity ||
    ExtensionPhaseDto.waitingOpen => 'On · Waiting',
    null when store.savedChoices?.on_ == true => 'On · Waiting',
    null when store.savedChoices == null => 'Off · Review permissions',
    _ => 'Installed · Off',
  },
  AbsentExtension() => 'Not installed',
  ExtensionProblem(:final changed) =>
    changed ? 'Review needed' : 'Couldn’t finish',
};

const _authors =
    'It can tell which records have the same author and which are yours.';
// As in backend/api/src/api/extensions/notice.rs.
const _protection = 'Worker protection';
const _cleanup =
    'When space runs low, it can permanently delete changes it saved from this device. This removes them for everyone in the channel.';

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

  List<Widget> _choices(
    BuildContext context,
    ExtensionChoices c,
    Map<String, String> channels,
  ) {
    final copy = dialog.copy!;
    final selected = c.sources != null || channels.containsKey(c.channel);
    void change(ExtensionChoices next) =>
        store.dispatch(ChooseExtensionRights(dialog.request, next));
    Widget right(
      String title,
      bool value,
      ExtensionChoices toggled, {
      bool enabled = true,
    }) => CheckboxListTile(
      contentPadding: EdgeInsets.zero,
      value: value,
      title: Text(title),
      onChanged: selected && enabled ? (_) => change(toggled) : null,
    );
    if (copy.sources case final request?) {
      final s = c.sources ?? noSources;
      final network = store.state.core.networkId;
      return [
        const Text(
          'Only this extension can use these permissions on this device. It can’t read messages, see private chats or save shared changes.',
        ),
        if (network != null) ..._field(context, 'Network', network),
        if (request.people)
          right(
            'Read people’s names in this network',
            s.people,
            c.edit(sources: s.change(people: !s.people)),
          ),
        if (request.presence)
          right(
            'Also show who is online',
            s.presence,
            c.edit(sources: s.change(presence: !s.presence)),
            enabled: s.people,
          ),
        if (request.channels) ...[
          right(
            'Read channel names in this network',
            s.channels,
            c.edit(sources: s.change(channels: !s.channels)),
          ),
          const Text('Includes archived channels and channels you join later.'),
        ],
        if (request.unread)
          right(
            'Also show unread counts',
            s.unread,
            c.edit(sources: s.change(unread: !s.unread)),
            enabled: s.channels,
          ),
        if (!c.enabled)
          const Text('Choose at least one set of names to turn it on.'),
      ];
    }
    return [
      DropdownButton<String>(
        isExpanded: true,
        value: selected ? c.channel : null,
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
        onChanged: (v) {
          if (v == null) return;
          final page = dialog.page;
          final first = page is IncomingExtension && page.installed == null;
          change(c.chooseChannel(v, installing: first));
        },
      ),
      if (copy.command case final word?) ...[
        right(
          'Use the text I submit to /$word in ${selected ? _quoted(channels[c.channel]!) : 'this channel'} and show me the result.',
          c.submit == true,
          c.edit(submit: c.submit != true),
        ),
        if (copy.requestsPost) ...[
          right(
            'May post the answer as my message',
            c.postAnswer,
            c.edit(postAnswer: !c.postAnswer),
            enabled: c.submit == true,
          ),
          Text(
            c.postAnswer
                ? 'When you submit /$word, the extension can post one answer in the chosen channel without asking again.'
                : 'Only you see the result when you submit /$word.',
          ),
        ] else
          const Text(
            'Only you see the result. The extension cannot read Chat or post messages.',
          ),
      ] else if (copy.records case final request?) ...[
        right(
          'Read this extension’s records in this channel',
          c.records?.read == true,
          c.chooseRecords(
            RecordAccess(read: c.records?.read != true, save: false),
          ),
        ),
        const Text(_authors),
        if (copy.requestsDate)
          right(
            'Use my local date',
            c.localDate,
            c.edit(localDate: !c.localDate),
          ),
        if (request.save) ...[
          right(
            'Also save changes when I act',
            c.writes,
            c.chooseRecords(RecordAccess(read: true, save: !c.writes)),
            enabled: c.records?.read == true,
          ),
          const Text(
            'Everyone in the channel can see what you submit. Typing stays private until you submit. Turning it off keeps shared changes.',
          ),
          if (copy.cleanup) const Text(_cleanup),
        ],
      ],
      if (copy.requestsRandom)
        right(
          'Use random numbers',
          c.random,
          c.edit(random: !c.random),
          enabled: c.submit == true || c.records?.read == true,
        ),
      if (c.writes) ...[
        TextFormField(
          initialValue: '${c.spaceMb}',
          enabled: selected,
          keyboardType: TextInputType.number,
          inputFormatters: [FilteringTextInputFormatter.digitsOnly],
          decoration: InputDecoration(
            labelText: 'Space for my changes here (MB)',
            errorText: c.validSpace
                ? null
                : 'Enter a whole number of MB, at least 1.',
          ),
          onChanged: (v) => change(c.edit(spaceMb: int.tryParse(v) ?? 0)),
        ),
        if (dialog.page is InstalledExtension &&
            c.channel == store.savedChoices?.channel) ...[
          if ((store.extensionOwnBytes, store.extensionTotalBytes) case (
            final own?,
            final total?,
          )) ...[
            Text('My entries from this device: about ${_space(own)}'),
            Text('Everyone’s entries, including mine: about ${_space(total)}'),
            const Text(
              'Only my entries from this device count toward the limit.',
            ),
          ] else if (store.savedChoices?.writes == true)
            const Text(
              'Space used is unavailable while this channel catches up.',
            ),
        ],
      ] else if (copy.pane == null && copy.command == null) ...[
        right(
          'Read messages shown to you in this channel',
          c.read,
          c.edit(read: !c.read),
        ),
        const Text('Includes older messages when you scroll back.'),
        right('Mark messages on this device', c.mark, c.edit(mark: !c.mark)),
        if (!c.enabled)
          const Text('Both permissions are needed to turn it on.'),
      ],
    ];
  }

  @override
  Widget build(BuildContext context) {
    final page = dialog.page;
    VoidCallback? choose(ExtensionAction? action) => action == null
        ? null
        : () => store.dispatch(ExtensionDecision(dialog.request, action));
    Widget link(String label, ExtensionAction action) =>
        TextButton(onPressed: choose(action), child: Text(label));
    Widget button(String label, ExtensionAction? action) =>
        OutlinedButton(onPressed: choose(action), child: Text(label));
    Widget primary(String label, ExtensionAction? action) =>
        FilledButton(onPressed: choose(action), child: Text(label));

    final pane = dialog.copy?.pane;
    final details = <Widget>[];
    const others = 'Your other extensions keep running.';
    const newer = 'This extension needs a newer Lalia.';
    const stays =
        'Removing it clears its permissions. Messages, saved files and shared changes stay. $others';
    String summary;
    String? note, confirm;
    ExtensionChoices? choices;
    final run = page is InstalledExtension ? store.runFor(page.copy) : null;
    final saved = store.savedChoices;
    final channels = store.extensionChannels;
    final waiting =
        run?.phase == ExtensionPhaseDto.waitingOpen && run?.copy.command != null
        ? 'Submit /${run!.copy.command} in the chosen channel to start it.'
        : run?.phase.waitingReason ??
              (run == null && saved?.on_ == true
                  ? ExtensionPhaseDto.waitingOpen.waitingReason
                  : null);
    final raising =
        page is InstalledExtension &&
        run?.choices == saved &&
        page.edit?.increasesSpaceOnly(saved) == true;
    final running = run == null
        ? saved?.on_ == true
        : waiting != null ||
              run.phase == ExtensionPhaseDto.on_ ||
              run.phase == ExtensionPhaseDto.starting;
    switch (page) {
      case ExtensionLibrary():
        summary = page.slots.any((s) => s.installed != null || s.damage != null)
            ? 'Choose an extension to review its permissions.'
            : 'No extensions are available to review.';
      case LookingForExtension():
        summary = 'Reading the extension…';
      case IncomingExtension(:final copy, :final poster, :final installed):
        final who = poster == null
            ? 'You chose ${_quoted(copy.name)} from a local file.'
            : '${_quoted(poster.name)} shared the extension ${_quoted(copy.name)}.';
        summary = who;
        if (page.allowed && page.matches) {
          confirm = installed == null ? 'Install only' : 'Replace';
          choices = page.choices;
        }
        note = [
          if (installed != null && installed.name == copy.name && !page.matches)
            'Remove the extension with this name before installing one from a different publisher.'
          else if (installed != null) ...[
            installed.publisher == copy.publisher
                ? 'The publisher keys match.'
                : 'The publisher key is different.',
            if (copy.name != installed.name) 'The name is different.',
          ],
          if (!page.matches && installed?.name != copy.name)
            'This file can’t replace your copy.'
          else if (page.matches && !page.allowed)
            newer
          else if (page.matches) ...[
            'Choices are saved on this device. $others',
            if (installed != null)
              page.staysOn ? 'It will stay on.' : 'It will be off.',
          ],
        ].join(' ');
        if (copy.command case final word?) {
          summary += ' /$word asks to use the text you submit.';
        } else if (pane == null) {
          summary +=
              ' It asks to read messages shown to you in this channel and mark them on this device.'
              ' It cannot read other channels, send messages or change your notifications.';
        }
        if (copy.sources case final sources?) {
          final requested = [
            if (sources.people) 'people’s names',
            if (sources.presence) 'online status',
            if (sources.channels) 'channel names',
            if (sources.unread) 'unread counts',
          ];
          summary += ' It requests: ${requested.join(', ')}.';
        }
        if (copy.records case final request?) {
          summary += request.save
              ? ' It requests access to read its records and save changes when you act.'
              : ' It requests access to read its records.';
          if (choices == null) {
            summary += ' $_authors';
            if (copy.cleanup) summary += ' $_cleanup';
          }
          if (copy.requestsDate) {
            summary += ' It requests your local date.';
          }
        }
        if (copy.requestsRandom) {
          summary += ' It requests random numbers.';
        }
        if (copy.requestsPost) {
          summary += ' Posting as you requires separate permission.';
        }
        summary +=
            ' It can only use the access you allow and can’t open files, '
            'connect to the internet or access other extensions.';
        details.addAll([
          if (pane == null && copy.command == null)
            const Text(
              'This includes older messages when you open the channel or '
              'scroll back. It skips your own messages and spoilers.',
            ),
          if (installed == null)
            ..._details(context, 'New copy', copy)
          else
            _comparison(copy, installed),
          if (poster != null)
            ..._field(context, 'Posting device', _quoted(poster.device)),
        ]);
      case RemoveExtension(:final copy):
        summary = 'Remove ${_quoted(copy.name)} from this device?';
        note = stays;
        confirm = 'Remove';
        details.addAll(_details(context, 'Installed copy', copy));
      case DamagedExtension(:final name, :final reason):
        final why = switch (reason) {
          .invalid => 'The file didn’t pass verification.',
          .wrongName => 'The name inside the file is different.',
          .tooLarge => 'The file is too large to check.',
          .unreadable => 'Lalia can’t read the file.',
        };
        summary = '${_quoted(name)} won’t run. $why';
        note = 'Remove the damaged copy from this device? $stays';
        confirm = 'Remove';
      case CheckingExtension(:final review):
        final operation = switch (review) {
          IncomingExtension(installed: null) => 'installation',
          IncomingExtension() => 'replacement',
          RemoveExtension() || DamagedExtension() => 'removal',
        };
        final damaged = review is DamagedExtension
            ? 'the damaged copy of '
            : '';
        summary = 'Checking $damaged${_quoted(review.name)} before $operation…';
        note =
            'Closing this window won’t undo a change. Open it again to '
            'see the result.';
      case ChangingExtension():
        summary = 'Updating the extension…';
      case InstalledExtension(:final copy):
        summary = '${_quoted(copy.name)} is installed on this device.';
        if (store.hasExtensionControls) {
          choices = page.edit ?? saved ?? copy.review('', copy, null);
          note =
              waiting ??
              switch (run == null ? store.savedStop : run.reason) {
                .accessLost when copy.sources != null =>
                  'Access to this network was lost. Choose permissions again.',
                .accessLost =>
                  'Access to this channel was lost. Choose permissions again.',
                .saveFailed => 'Couldn’t save. Previous settings may return.',
                .cleanup =>
                  '${copy.name} is off. Turn on will try to finish closing the previous worker.',
                .missingWorker =>
                  '${copy.name} is off. Lalia couldn’t find or read its worker.',
                .invalidWorker => 'Lalia couldn’t verify the extension worker.',
                .damagedCopy =>
                  'The installed copy changed. Review the file again.',
                .unavailable => '${copy.name} is unavailable and is off.',
                .crashed =>
                  'The extension worker stopped unexpectedly. ${copy.name} is off.',
                .tooSlow => '${copy.name} was too slow and is off.',
                null when saved == null && copy.sources != null =>
                  'No matching permissions. Choose permissions again.',
                null when saved == null =>
                  'No matching permissions. Check the copy and channel, then choose permissions again.',
                null when copy.sources != null || copy.command != null =>
                  running ? 'Changing access turns it off.' : null,
                null =>
                  running && !raising
                      ? 'Changing access or lowering the limit turns it off.'
                      : null,
              };
        } else {
          note = '$newer You can remove it.';
        }
        details.addAll(_details(context, 'Installed copy', copy));
      case AbsentExtension(:final name):
        summary = name == null
            ? 'No extensions are installed on this device.'
            : '${_quoted(name)} isn’t installed on this device.';
      case ExtensionProblem(:final reason):
        summary = switch (reason) {
          .changed =>
            'The file or your access changed. Review it again before continuing.',
          .uncertain =>
            'Couldn’t save. Previous settings may return. Look again.',
          .removalUncertain =>
            'Lalia couldn’t confirm removal. Open Extensions again to check.',
          .workerMissing => 'Lalia couldn’t find or read the extension worker.',
          .unavailable =>
            'Lalia couldn’t check the extension. Review it again.',
          .invalid => 'This file is not an extension Lalia can read.',
          .newer => newer,
          .chooseAgain =>
            'The saved file changed or is no longer shown. '
                'Close this window and choose a saved file again.',
        };
    }
    final notice = dialog.notice;
    if (notice != null) {
      if (notice.cleanup && page is AbsentExtension) {
        const cleanup =
            'Lalia will finish cleaning up in Windows the next time it starts.';
        note = page.removed ? 'Extension removed. $cleanup' : cleanup;
      }
      if (notice.step case final step?) {
        if (page is! AbsentExtension || !page.removed) {
          final message = switch ((notice.record, step)) {
            (true, 'Save worker-profile') =>
              'Lalia cannot save its record of the protected space for extensions.',
            (true, _) =>
              'Lalia cannot read its record of the protected space for extensions.',
            (false, _protection) =>
              'Extensions cannot run safely on this computer.',
            (false, _) =>
              'Windows did not let Lalia set up its protected space for extensions.',
          };
          if (page is ExtensionProblem) {
            summary = message;
          } else if (page is AbsentExtension ||
              run == null ||
              run.reason == .crashed ||
              run.reason == .unavailable) {
            note = message;
          }
        }
        details.addAll([
          Text(step),
          if (notice.record && !step.contains('worker-profile'))
            const Text('worker-profile'),
          if (notice.code case final code?)
            Text(step == _protection ? 'Code $code' : 'Windows error $code'),
        ]);
      }
    }
    final valid =
        choices != null &&
        choices.valid &&
        (choices.sources != null || channels.containsKey(choices.channel));
    final canStart = valid && choices.canStart(dialog.copy!);
    final install =
        page is IncomingExtension && page.installed == null && choices != null;
    final accept = choices == null || valid ? ExtensionAction.confirm : null;
    final confirmButton = page is IncomingExtension ? button : primary;
    final save = raising
        ? 'Allow more'
        : running
        ? 'Save and turn off'
        : 'Save';
    return SingleChildScrollView(
      child: _column([
        Semantics(
          identifier: 'extension-status',
          liveRegion: true,
          child: _column([
            Text(summary),
            if (note != null)
              Text(
                note,
                style: TextStyle(color: Look.of(context).soft, fontSize: 13),
              ),
          ]),
        ),
        if (page is ExtensionLibrary)
          for (final slot in page.slots)
            ListTile(
              title: Text(_quoted(slot.name)),
              subtitle: Text(switch (slot.state) {
                .ready => slot.installed!.publisher,
                .damaged => 'Off · Review permissions',
                .unavailable => 'Unavailable',
                .newer => newer,
              }),
              onTap: slot.installed == null && slot.damage == null
                  ? null
                  : () => store.dispatch(ChooseExtension(dialog.request, slot)),
            ),
        if (choices != null) ...[
          if (page is IncomingExtension &&
              page.installed != null &&
              saved != null)
            ..._changes(saved, choices, channels, page),
          ..._choices(context, choices, channels),
        ],
        Wrap(
          spacing: Lalia.gap,
          children: [
            OutlinedButton(
              autofocus: true,
              onPressed: choose(.close),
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
                child: Wrap(
                  spacing: Lalia.gap,
                  children: [
                    if (install)
                      primary(
                        'Install and turn on',
                        canStart ? .installOn : null,
                      ),
                    confirmButton(confirm, accept),
                  ],
                ),
              ),
            if (page is IncomingExtension && page.installed != null)
              link('Show installed copy', .showInstalled),
            if (page is InstalledExtension) ...[
              if (page.edit != null)
                primary(save, valid ? .save : null)
              else if (choices != null &&
                  run?.phase != ExtensionPhaseDto.stopping)
                if (running)
                  button('Turn off', .turnOff)
                else
                  button('Turn on', canStart ? .turnOn : null),
              if (pane != null && choices != null && page.edit == null)
                FilledButton(
                  onPressed: () => store.dispatch(ShowPage(pane)),
                  child: const Text('Open beside chat'),
                ),
              link('Review removal', .removal),
            ],
            if (page is ExtensionProblem &&
                page.reason != ExtensionFailure.chooseAgain)
              link('Look again', .again),
          ],
        ),
        if (details.isNotEmpty)
          TextButton.icon(
            onPressed: choose(.details),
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
      ]),
    );
  }
}

List<Widget> _changes(
  ExtensionChoices old,
  ExtensionChoices next,
  Map<String, String> channels,
  IncomingExtension page,
) {
  Set<String> rights(ExtensionChoices c, bool cleanup) => {
    if (c.read) 'Read',
    if (c.mark) 'Mark',
    if (c.localDate) 'Local date',
    if (c.random) 'Random numbers',
    if (c.submit == true) 'Submitted command text',
    if (c.postAnswer) 'Post the answer as my message',
    if (c.records?.read == true) 'Read records',
    if (c.writes) 'Save changes',
    if (cleanup && c.writes) 'Automatic deletion',
    if (c.sources?.people == true) 'People',
    if (c.sources?.presence == true) 'Online status',
    if (c.sources?.channels == true) 'Channels',
    if (c.sources?.unread == true) 'Unread counts',
  };
  String describe(ExtensionChoices c, Set<String> labels) => [
    if (c.sources == null) _quoted(channels[c.channel] ?? 'Unavailable'),
    if (labels.isEmpty) 'No access' else ...labels,
    if (c.writes) '${c.spaceMb} MB',
  ].join(' · ');
  Set<String> asks(ExtensionCopy copy) =>
      rights(copy.review('', null, null), copy.cleanup);
  final installed = page.installed!;
  final added = asks(page.copy).difference(asks(installed));
  final current = rights(old, installed.cleanup);
  final proposed = rights(next, page.copy.cleanup);
  final more =
      page.requestsMore ||
      next.channel != old.channel ||
      !current.containsAll(proposed) ||
      next.spaceMb > old.spaceMb;
  return [
    if (added.isNotEmpty) Text('New requests: ${added.join(', ')}.'),
    if (more)
      const Text('Check the increased limits or new access before replacing.'),
    Wrap(
      spacing: Lalia.gap,
      children: [
        Text('Current: ${describe(old, current)}'),
        Text('Proposed: ${describe(next, proposed)}'),
      ],
    ),
  ];
}

String _space(BigInt bytes) {
  if (bytes < BigInt.from(1000)) return '$bytes bytes';
  if (bytes < BigInt.from(1000000)) {
    return '${(bytes.toDouble() / 1000).toStringAsFixed(1)} kB';
  }
  return '${(bytes.toDouble() / 1000000).toStringAsFixed(1)} MB';
}

Widget _column(List<Widget> children) => Column(
  crossAxisAlignment: CrossAxisAlignment.start,
  spacing: Lalia.gap,
  children: children,
);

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
                child: _column(_details(context, label, copy)),
              ),
          ],
        );
      },
    );

List<Widget> _details(BuildContext context, String title, ExtensionCopy copy) =>
    [
      Text(
        '$title · ${_quoted(copy.name)}',
        style: TextStyle(color: Look.of(context).accent),
      ),
      Text('Component size: ${copy.bytes} bytes'),
      ..._field(context, 'Publisher key', copy.publisher),
      ..._field(context, 'Package SHA-256', copy.digest),
    ];

List<Widget> _field(BuildContext context, String label, String value) => [
  Text(label, style: TextStyle(color: Look.of(context).soft)),
  SelectableText(value, style: Lalia.code, textDirection: TextDirection.ltr),
];
