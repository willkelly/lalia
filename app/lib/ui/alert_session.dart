import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import 'desktop_alerts.dart';

enum AlertPermission { undecided, off, unavailable, ready }

typedef AlertAccess = ({
  AlertPermission permission,
  bool banners,
  bool history,
  bool sound,
});

AlertAccess _access(Object? reply) {
  if (reply case {
    'state': 'ready',
    'banners': bool banners,
    'history': bool history,
    'sound': bool sound,
  } when banners || history) {
    return (
      permission: AlertPermission.ready,
      banners: banners,
      history: history,
      sound: sound,
    );
  }
  return (
    permission: switch (reply) {
      {'state': 'undecided'} => AlertPermission.undecided,
      {'state': 'off'} => AlertPermission.off,
      _ => AlertPermission.unavailable,
    },
    banners: false,
    history: false,
    sound: false,
  );
}

typedef _Id = ({String session, String token});
typedef _Target = ({_Id id, int number, String item});

/// One attachment to the window. The frame comparison belongs to the shell:
/// even while there is no session, it must keep consuming arrivals.
class AlertSession extends ChangeNotifier {
  AlertSession(this._open) {
    _channel.setMethodCallHandler(_called);
    check();
  }

  static const _channel = MethodChannel('lalia/notify');
  static final _random = Random.secure();
  static String _key() =>
      base64Url.encode(List.generate(12, (_) => _random.nextInt(256)));

  final _session = _key();
  final bool Function(String chat, int number, String item) _open;
  final _live = <String, _Target>{};
  bool _attached = true;
  int _request = 0;
  bool _enabling = false;
  bool _checking = false;
  bool get checking => _checking;
  // Only remember that a real call was missed, never its contents or target.
  bool _offer = false;
  bool get offering =>
      _attached && _offer && _status?.permission == AlertPermission.undecided;
  // Null until the first observation completes. A later routine check
  // keeps the previous answer in force.
  AlertAccess? _status;
  AlertAccess get status => _status ?? _access(null);

  static Future<Object?> _ask(String method, Map<String, Object> data) async {
    try {
      return await _channel.invokeMethod<Object>(method, data);
    } on PlatformException {
      return null;
    } on MissingPluginException {
      return null;
    }
  }

  void check() {
    if (_attached && !_enabling) unawaited(_check('status'));
  }

  void enable() {
    if (_attached &&
        !_checking &&
        _status?.permission == AlertPermission.undecided) {
      _offer = false;
      unawaited(_check('enable'));
    }
  }

  Future<void> _check(String method) async {
    final request = ++_request;
    _checking = true;
    _enabling = method == 'enable';
    notifyListeners();
    final reply = await _ask(method, {'session': _session});
    if (!_attached || request != _request) return;
    _checking = _enabling = false;
    final answer = _access(reply);
    _status = answer;
    if (answer.permission != AlertPermission.undecided) _offer = false;
    if (reply != null) {
      for (final id in _missed.toList()) {
        _missed.remove(id);
        unawaited(_close(id));
      }
    }
    if (answer.permission != AlertPermission.ready) withdraw();
    notifyListeners();
  }

  // A channel can go missing across a profile change. Keep only opaque IDs
  // for cleanup when it next answers. Never retry a show.
  static final _missed = <_Id>{};
  static Future<void> _close(_Id id) async {
    if (await _ask('close', {'session': id.session, 'token': id.token}) !=
        true) {
      _missed.add(id);
    }
  }

  void withdraw() {
    final retired = _live.values.toList();
    _live.clear();
    for (final target in retired) {
      unawaited(_close(target.id));
    }
  }

  void deliver(List<DesktopCall> calls, bool Function(String) listed) {
    if (!_attached || _enabling) return;
    for (final chat in _live.keys.where((chat) => !listed(chat)).toList()) {
      unawaited(_close(_live.remove(chat)!.id));
    }
    for (final call in calls) {
      // There is no conditional update on Mac. An add, even with the same
      // identifier, could resurrect a dismissed banner.
      final previous = _live.remove(call.chat);
      if (previous != null) unawaited(_close(previous.id));
      if (call is! ShowAlert || !call.fresh || !listed(call.chat)) continue;
      final permission = _status?.permission;
      if (permission == null || permission == AlertPermission.undecided) {
        if (!_offer) {
          _offer = true;
          if (offering) notifyListeners();
        }
        return;
      }
      if (permission != AlertPermission.ready) continue;
      final id = (session: _session, token: _key());
      _live[call.chat] = (id: id, number: call.number, item: call.item);
      unawaited(_show(call, id));
    }
  }

  Future<void> _show(ShowAlert call, _Id id) async {
    final ok = await _ask('show', {
      'session': id.session,
      'token': id.token,
      'chat': call.chat,
      'title': call.title,
      'body': call.body,
      'fresh': call.fresh,
      'ring': call.ring && status.sound,
    });
    if (ok == true || _live[call.chat]?.id != id) return;
    _live.remove(call.chat);
    unawaited(_close(id));
    check();
  }

  Future<bool> _called(MethodCall call) async {
    if (!_attached || call.method != 'opened') return false;
    final data = call.arguments;
    if (data is! Map<Object?, Object?> || data.length != 2) return false;
    if (data case {
      'session': String session,
      'token': String token,
    } when session == _session) {
      for (final entry in _live.entries) {
        final target = entry.value;
        if (target.id.token != token) continue;
        _live.remove(entry.key);
        return _open(entry.key, target.number, target.item);
      }
    }
    return false;
  }

  @override
  void dispose() {
    _attached = false;
    _channel.setMethodCallHandler(null);
    withdraw();
    unawaited(_ask('detach', {'session': _session}));
    super.dispose();
  }
}
