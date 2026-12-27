import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import 'desktop_alerts.dart';

enum NotificationSetup { ready, absent, damaged, disabled, policy, unavailable }

typedef _Target = ({String token, int number, String item});

class _Slot {
  _Slot(this.chat);
  final String chat;
  _Target? target;
  ShowAlert? next;
  int sending = 0;
}

/// One attachment of a profile to the Windows runner. The runner orders
/// calls on its window thread. Replies can arrive after a change of profile.
class WindowsNotifications extends ChangeNotifier {
  WindowsNotifications() {
    check();
  }

  static const _channel = MethodChannel('lalia/notify');
  static final _random = Random.secure();
  static String _key() =>
      base64Url.encode(List.generate(12, (_) => _random.nextInt(256)));

  final _session = _key();
  final _slots = <String, _Slot>{};
  final _cleanup = <String>{};
  bool _attached = true;
  int _request = 0;
  bool checking = false;
  bool installed = false;
  bool moved = false;
  NotificationSetup setup = NotificationSetup.unavailable;

  Future<Object?> _call(
    String method, [
    Map<String, Object> fields = const {},
  ]) => _channel.invokeMethod<Object>(method, {'session': _session, ...fields});

  /// Automatic checks can overtake an older answer. A routine check leaves
  /// delivery alone until Windows reports a change.
  void check() => unawaited(_ask('status'));

  void enable() {
    if (checking || setup != NotificationSetup.absent) return;
    unawaited(_ask('enable'));
  }

  void repair() {
    if (checking || !moved) return;
    unawaited(_ask('repair'));
  }

  void remove() {
    if (checking || !installed) return;
    setup = NotificationSetup.unavailable;
    withdraw();
    unawaited(_ask('remove'));
  }

  Future<void> _ask(String method) async {
    if (!_attached) return;
    final request = ++_request;
    checking = true;
    notifyListeners();
    Object? answer;
    try {
      answer = await _call(method);
    } on Exception {
      // Missing runner or service. Do not log channel arguments or errors.
    }
    if (!_attached || request != _request) return;
    checking = false;
    if (answer case {
      'state': String state,
      'installed': bool owned,
      'moved': bool elsewhere,
    }) {
      setup =
          NotificationSetup.values.asNameMap()[state] ??
          NotificationSetup.unavailable;
      installed = owned;
      moved = elsewhere;
      for (final token in _cleanup.toList()) {
        unawaited(_close(token));
      }
    } else {
      setup = NotificationSetup.unavailable;
      installed = false;
      moved = false;
    }
    if (setup != NotificationSetup.ready) withdraw();
    notifyListeners();
  }

  /// DesktopAlerts has already recorded this frame, even if we drop it.
  void deliver(
    List<DesktopCall> calls, {
    required bool Function(String) listed,
  }) {
    if (!_attached || setup != NotificationSetup.ready) return;
    for (final slot in _slots.values) {
      if (!listed(slot.chat)) _retire(slot);
    }
    for (final call in calls) {
      final chat = call.chat;
      switch (call) {
        case CloseAlert():
          if (_slots[chat] case final slot?) _retire(slot);
        case ShowAlert():
          if (!listed(chat)) continue;
          final slot = _slots.putIfAbsent(chat, () => _Slot(chat));
          final pending = slot.next;
          if (call.fresh) {
            _retire(slot);
            slot.next = call;
          } else if (pending != null && pending.fresh) {
            // The new number has not gone out yet. Fold the edit into
            // its creation, keeping the sound decision for that number.
            slot.next = ShowAlert(
              chat,
              call.title,
              call.body,
              number: call.number,
              item: call.item,
              fresh: true,
              ring: pending.ring,
            );
          } else if (slot.target != null) {
            slot.next = call;
          }
          _drain(slot);
      }
    }
  }

  void _drain(_Slot slot) {
    if (slot.sending != 0) return;
    final next = slot.next;
    if (next == null) {
      if (slot.target == null) _slots.remove(slot.chat);
      return;
    }
    slot.next = null;
    if (next.fresh) {
      slot.target = (token: _key(), number: next.number, item: next.item);
    }
    unawaited(_show(slot, slot.target!, next));
  }

  Future<void> _show(_Slot slot, _Target target, ShowAlert show) async {
    slot.sending++;
    Object? result;
    try {
      result = await _call('show', {
        'chat': slot.chat,
        'token': target.token,
        'title': show.title,
        'body': show.body,
        'fresh': show.fresh,
        'ring': show.ring,
      });
    } on Exception {
      // A failed update may have left a stale preview in history.
    }
    if (slot.target != target) {
      if (result == true) unawaited(_close(target.token, slot));
    } else if (result == false) {
      // Missing or withdrawn. Never turn an edit into a new banner.
      slot.target = null;
      slot.next = null;
    } else if (result != true) {
      _retire(slot);
      check();
    }
    slot.sending--;
    _drain(slot);
  }

  void _retire(_Slot slot) {
    slot.next = null;
    final target = slot.target;
    slot.target = null;
    if (target != null) unawaited(_close(target.token, slot));
  }

  Future<void> _close(String token, [_Slot? slot]) async {
    if (slot != null) slot.sending++;
    try {
      await _call('close', {'token': token});
      _cleanup.remove(token);
    } on Exception {
      // A missing handler cannot withdraw anything. Try this exact ID
      // again when a later status check reaches the runner.
      if (_attached) {
        _cleanup.add(token);
        if (slot != null && !checking && setup == NotificationSetup.ready) {
          check();
        }
      }
    }
    if (slot != null) {
      slot.sending--;
      _drain(slot);
    }
  }

  /// Claim before navigation: the same click can arrive by two paths.
  ({String chat, int number, String item})? take(Object? arguments) {
    if (!_attached ||
        arguments is! Map<Object?, Object?> ||
        arguments.length != 2) {
      return null;
    }
    if (arguments['session'] != _session) return null;
    final token = arguments['token'];
    if (token is! String) return null;
    for (final slot in _slots.values) {
      final target = slot.target;
      if (target == null || target.token != token) continue;
      slot.target = null;
      slot.next = null;
      _drain(slot);
      return (chat: slot.chat, number: target.number, item: target.item);
    }
    return null;
  }

  void withdraw() {
    for (final slot in _slots.values) {
      _retire(slot);
    }
  }

  @override
  void dispose() {
    _attached = false;
    withdraw();
    unawaited(_detach());
    super.dispose();
  }

  Future<void> _detach() async {
    try {
      await _call('detach');
    } on Exception {
      // The session has already stopped accepting clicks.
    }
  }
}
