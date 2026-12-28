import 'package:flutter/services.dart';

/// The Linux app menu entry for this computer.
enum AppMenuState {
  /// This runner or profile cannot manage the entry.
  unavailable,
  absent,
  installed,

  /// Something else is using the name. Leave it alone.
  conflict,
  failed,
}

abstract final class AppMenu {
  static const _channel = MethodChannel('lalia/app_menu');

  static Future<AppMenuState> status() => _ask('status');

  /// Only on request. Returns the state after the change.
  static Future<AppMenuState> setEnabled(bool enabled) =>
      _ask('setEnabled', enabled);

  static Future<AppMenuState> _ask(String method, [bool? enabled]) async {
    try {
      final reply = await _channel.invokeMethod<Object?>(method, enabled);
      for (final state in AppMenuState.values) {
        if (state.name == reply) return state;
      }
      return AppMenuState.failed;
    } on MissingPluginException {
      return AppMenuState.unavailable;
    } on PlatformException {
      return AppMenuState.failed;
    }
  }
}
