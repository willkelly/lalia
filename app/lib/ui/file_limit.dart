import 'dart:io' show stderr;

import 'package:flutter/material.dart';

import '../core/core.dart' show FileRoom;
import 'theme.dart';

const _gb = 1000 * 1000 * 1000;
const _choices = <int?>[1 * _gb, 5 * _gb, 10 * _gb, 50 * _gb, 100 * _gb, null];

String _label(int? bytes) => switch (bytes) {
  null => 'No limit',
  final n when n % _gb == 0 => '${n ~/ _gb} GB',
  final n => '${(n / _gb).toStringAsFixed(1)} GB',
};

/// Counted like the choices and like a file manager, by thousands.
String _size(int bytes) => bytes >= _gb
    ? '${(bytes / _gb).toStringAsFixed(1)} GB'
    : '${(bytes / (1000 * 1000)).ceil()} MB';

/// How much room files of others may take on this device.
class FileLimitSetting extends StatefulWidget {
  const FileLimitSetting({super.key, required this.core});
  final FileRoom core;

  @override
  State<FileLimitSetting> createState() => _FileLimitSettingState();
}

class _FileLimitSettingState extends State<FileLimitSetting> {
  /// What the device says. It is null until then, and no choice can be made.
  ({int? limit, int own})? _room;
  String? _error;

  @override
  void initState() {
    super.initState();
    _run(() async {});
  }

  /// Shows what is saved afterwards, not what was chosen.
  Future<void> _run(Future<void> Function() change) async {
    ({int? limit, int own})? room;
    String? error;
    try {
      await change();
    } on Object catch (e) {
      error = 'This could not be saved: $e';
    }
    try {
      room = await widget.core.fileRoom();
    } on Object catch (e) {
      stderr.writeln('Read the room for files: $e');
      error ??=
          'This setting cannot be read now. To try again, close the '
          'settings and open them.';
    }
    if (!mounted) return;
    setState(() {
      _room = room;
      _error = error;
    });
  }

  void _choose(int? bytes) {
    setState(() => _room = null);
    _run(() => widget.core.setFileLimit(bytes));
  }

  @override
  Widget build(BuildContext context) {
    final room = _room;
    final limit = room == null ? null : (room.limit,);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Semantics(
          identifier: 'file-limit',
          container: true,
          child: ListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text('Room for files from others'),
            subtitle: const Text(
              'When it is full, the files that you have not opened for longest '
              'are removed from this device. Saved copies stay. Without a limit '
              'nothing is removed, and on a full disk no more files arrive.',
            ),
            trailing: DropdownButton<(int?,)>(
              value: limit,
              items: [
                for (final bytes in {..._choices, if (limit != null) limit.$1})
                  DropdownMenuItem(value: (bytes,), child: Text(_label(bytes))),
              ],
              onChanged: limit == null ? null : (chosen) => _choose(chosen!.$1),
            ),
          ),
        ),
        if (room != null)
          Text('Files you sent: ${_size(room.own)} (always kept)'),
        if (_error case final error?)
          Text(error, style: TextStyle(color: Look.of(context).amber)),
      ],
    );
  }
}
