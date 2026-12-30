import 'package:flutter/material.dart';

import '../core/frb/api/extension_window.dart' show ReaderWarningDto;
import '../core/outside.dart' show labelControls;
import 'hint.dart';
import 'theme.dart';

enum ReaderKind { lists, groups, dated, records }

String _people(List<String> names) {
  final safe = names.map((s) => s.replaceAll(labelControls, '�')).toList();
  if (safe.length == 1) return safe.single;
  return '${safe.take(safe.length - 1).join(', ')} and ${safe.last}';
}

extension ReaderWarning on ReaderWarningDto {
  bool get ask => old.isNotEmpty || unknown.isNotEmpty;

  String question(ReaderKind kind, String channel) {
    final feature = switch (kind) {
      ReaderKind.groups => 'groups',
      ReaderKind.lists => 'shared lists',
      ReaderKind.dated => 'shared calendars',
      ReaderKind.records => 'these shared items',
    };
    final where = channel.replaceAll(labelControls, '�');
    return [
      if (old.length == 1)
        "${_people(old)}'s Lalia is too old to show $feature. "
            '${_people(old)} will see a notice in $where until the next update.'
      else if (old.isNotEmpty)
        '${_people(old)} have older versions of Lalia that can’t show '
            '$feature and will see a notice in $where until the next update.',
      if (unknown.length == 1)
        "We don't know if ${_people(unknown)}'s Lalia can show $feature."
      else if (unknown.isNotEmpty)
        "We don't know if ${_people(unknown)} can see $feature in Lalia.",
    ].join(' ');
  }
}

/// Keep the native confirmation next to Start. A dialog over a pane
/// would withdraw the controls that the person is confirming.
class ConfirmReaders extends StatelessWidget {
  const ConfirmReaders({
    required this.warning,
    required this.kind,
    required this.channel,
    required this.cancel,
    required this.start,
    super.key,
  });

  final ReaderWarningDto warning;
  final ReaderKind kind;
  final String channel;
  final VoidCallback cancel;
  final VoidCallback start;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Semantics(liveRegion: true, child: Text(warning.question(kind, channel))),
      Wrap(
        children: [
          TextButton(onPressed: cancel, child: const Text('Cancel')),
          TextButton(onPressed: start, child: const Text('Start anyway')),
        ],
      ),
    ],
  );
}

class OlderReaders extends StatelessWidget {
  const OlderReaders(this.names, {super.key});
  final List<String> names;

  @override
  Widget build(BuildContext context) {
    if (names.isEmpty) return const SizedBox.shrink();
    final style = TextStyle(color: Look.of(context).dim);
    final people = _people(names);
    if (names.length <= 2) {
      return Text('$people can’t see this yet', style: style);
    }
    return Hint(
      people,
      triggerMode: TooltipTriggerMode.tap,
      child: Text('${names.length} people can’t see this yet', style: style),
    );
  }
}
