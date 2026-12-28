import 'package:flutter/material.dart';

import '../core/app_menu.dart';
import 'key_fence.dart' show usesGtk;

/// The same choice in Settings and when setting up a desktop shortcut.
class AppMenuSetting extends StatefulWidget {
  const AppMenuSetting({super.key, this.below});

  /// Use the same answer for the talk shortcut, including after a change.
  final Widget Function(bool absent)? below;

  @override
  State<AppMenuSetting> createState() => _AppMenuSettingState();
}

class _AppMenuSettingState extends State<AppMenuSetting> {
  AppMenuState _state = AppMenuState.unavailable;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    if (usesGtk) _read();
  }

  Future<void> _read() async {
    final state = await AppMenu.status();
    if (mounted) setState(() => _state = state);
  }

  Future<void> _change(bool enabled) async {
    if (_busy) return;
    setState(() => _busy = true);
    final state = await AppMenu.setEnabled(enabled);
    if (!mounted) return;
    setState(() {
      _state = state;
      _busy = false;
    });
  }

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [_setting(), ?widget.below?.call(_state == AppMenuState.absent)],
  );

  Widget _setting() => switch (_state) {
    AppMenuState.unavailable => const SizedBox(),
    AppMenuState.failed || AppMenuState.conflict => ListTile(
      contentPadding: EdgeInsets.zero,
      title: const Text('Add Lalia to the app menu'),
      subtitle: Text(
        _state == AppMenuState.conflict
            ? 'Another file is in the way. Lalia left it alone.'
            : 'Lalia could not access the app menu.',
      ),
      trailing: TextButton(onPressed: _read, child: const Text('Check again')),
    ),
    AppMenuState.absent || AppMenuState.installed => SwitchListTile(
      contentPadding: EdgeInsets.zero,
      title: const Text('Add Lalia to the app menu'),
      value: _state == AppMenuState.installed,
      onChanged: _busy ? null : _change,
    ),
  };
}
