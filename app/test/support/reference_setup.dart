import 'dart:convert';
import 'dart:io';

import 'package:lalia/core/protocol.dart' show Chat;
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/core/setup.dart';

/// Test model of `lalia-core --setup` through the handoff to simulated chat.
/// The digests are fixed BLAKE3 test vectors, not answers read from the core.
class ReferenceSetup {
  ReferenceSetup({bool other = false}) : endpoint = other ? sender : local;

  final String endpoint;
  static final local = 'ab' * 32;
  static final sender = 'cd' * 32;
  static const origin = 'https://registry.invalid';
  static const address = '127.0.0.1:48102';
  static const bind = '127.0.0.1:48101';
  static const demo = 'lalia:invite/demo';
  static const registered = 'lalia:invite/registered';
  static const expired = 'lalia:invite/expired';
  static const expiresOnAccept = 'lalia:invite/expires-on-accept';
  static const storage = 'lalia:invite/storage';
  static const noIdentity = 'lalia:invite/no-identity';
  static const alreadyPaired = 'lalia:invite/already-paired';
  static const mixed = 'lalia:invite/mixed';
  static const relay = 'lalia:invite/relay';
  static const relayUrl = 'https://relay.invalid/';
  static const _mixedChats = [
    Chat(id: '#dev', name: 'تطوير', kind: 'channel'),
    Chat(id: '@mira', name: 'Mira', kind: 'dm'),
  ];

  // The setup UI property draws only the basic direct fixtures.
  static const links = {
    demo: '3ae7c44037b9079a5ff128721d877fadf4f1c496af3beb48d57acdf7a956d851',
    registered:
        '19ecad09a4a98411296bcda4d5cc09d0c53409bbe0d5df513a1c429432c08f25',
    expired: '9861558ceff007a4917c1a5cf9329017d6366926e3480aac2dee950cf97fe61c',
  };
  static const allLinks = {
    ...links,
    expiresOnAccept:
        '2436ad50d3e5fcb5eea5cdd2bd9f63b37aaf217802b1d9b491fb766c26177731',
    storage: 'b9cc909c5a9d309cb954c59bdef6fa07b0526dc81c6169b6ba93e22f694ee62e',
    noIdentity:
        'cc226f20b746701c651668d738afee7882ef3f34eedec50a2c5f40efd0c5b71f',
    alreadyPaired:
        'c7214f76766d5693b198c1bf507a04ed75d58a6fe9425b43b4d0c584d6f92a92',
    mixed: 'f8e47f89b5de5e77a4581b7f5a8463c69df3159a0842fdaf78c6f4fbb990c854',
    relay: 'b4e89f1763004d63ea8e0b69c032ccd6a93df838578a236efc306a993c5571d1',
  };
  static const inspectErrors = {
    'lalia:invite/invalid': 'invalid_link',
    'lalia:invite/invalid-signature': 'invalid_signature',
    'lalia:invite/missing-expiry': 'missing_expiry',
    'lalia:invite/invalid-policy': 'invalid_policy',
    'lalia:invite/expiry-too-far': 'expiry_too_far',
    'lalia:invite/clock': 'clock',
  };
  static const _now = 1800000000;
  static const _tomorrow = _now + 86400;
  static const _latest = _now + 30 * 86400;

  late final ReferenceMachine _chat;
  final _oneShot = {noIdentity, alreadyPaired, storage};
  bool _storageError = false;
  String? _review;
  Fields? _saved;
  int _rev = 0;

  bool get paired => _saved != null;
  String? get _origin => _review == registered ? origin : null;
  Fields get _sharedPolicy => {
    'registration_origin': _origin,
    'relay': _review == relay || _review == mixed ? relayUrl : null,
    'chats': _review == mixed
        ? [for (final c in _mixedChats) c.toJson()]
        : null,
  };

  Fields answer(Fields request) {
    final raw = request['seq'];
    final seq = raw is int && raw >= 0 ? raw : null;
    final command = {...request}..remove('seq');
    final op = command['op'];
    final setup = <String, Object?>{'state': 'unpaired', 'endpoint': endpoint};
    final view = <String, Object?>{
      if (paired)
        ..._pairedView(request)
      else ...{
        'setup': setup,
        'error': null,
        'simulated': true,
        'online': false,
        'rows': [],
        'docs': [],
        'chats': [],
      },
      'seq': seq,
      'rev': ++_rev,
    };
    if (paired && op != 'invite_create') {
      if (op == 'invite_inspect' || op == 'invite_accept') {
        if (raw != null && seq == null) {
          view['error'] = 'invalid seq';
        } else {
          _refuse(view, 'already_paired');
        }
      }
      return view;
    }

    // Even an undecodable inspection replaces the previous review.
    if (op == 'invite_inspect') _review = null;
    if (seq == null && (raw != null || op != 'snapshot')) {
      _refuse(view, 'invalid_command');
    } else {
      switch (command) {
        case {'op': 'snapshot'} when command.length == 1:
        case {'op': 'snapshot', 'limit': null || (int() && >= 0)}
            when command.length == 2:
          break;
        case {'op': 'invite_create', 'policy': Fields? policy}
            when command.length == 2:
          _create(view, policy ?? _saved);
        case {'op': 'invite_inspect', 'link': String link}
            when command.length == 2:
          if (!allLinks.containsKey(link)) {
            _refuse(view, inspectErrors[link] ?? 'invalid_link');
          } else {
            _review = link;
            setup['invite'] = {
              'sender': sender,
              'link_hash': allLinks[link],
              'addresses': [
                if (link != relay) address,
                if (link == mixed) ...['192.168.1.9:48102', '[fd00::9]:48102'],
              ],
              'expired': link == expired,
              'expires': link == expired ? _now : _tomorrow,
              ..._sharedPolicy,
            };
          }
        case {
              'op': 'invite_accept',
              'link_hash': String hash,
              'expected_sender': String expected,
              'trusted_origin': String? trusted,
              'bind': String? route,
            }
            when command.length == 5:
          final error = _accept(hash, expected, trusted, route);
          if (error != null) {
            _refuse(view, error);
          } else {
            setup['state'] = 'accepted';
          }
        default:
          _refuse(view, 'invalid_command');
      }
    }
    if (_storageError) view['storage_error'] = 'storage';
    setup['reviewed'] = allLinks[_review];
    return view;
  }

  String? _accept(
    String hash,
    String expected,
    String? trusted,
    String? route,
  ) {
    if (hash != allLinks[_review]) return 'link_changed';
    if (expected.toLowerCase() != sender) return 'wrong_sender';
    if (_review == expired || _review == expiresOnAccept) return 'expired';
    // Each fault is consumed only when its check is reached, across reviews.
    if (_review == noIdentity && _oneShot.remove(noIdentity)) {
      return 'no_identity';
    }
    if (trusted != _origin) return 'origin_mismatch';
    if (_review == alreadyPaired && _oneShot.remove(alreadyPaired)) {
      return 'already_paired';
    }
    final addresses = <String>[];
    if (_review == relay) {
      if (route != null) return 'bind_not_allowed';
    } else {
      if (route == null) return 'bind_required';
      final localRoute = _concrete(route);
      if (localRoute == null) return 'bind_invalid';
      addresses.add(localRoute);
    }
    if (endpoint == sender) return 'wrong_sender';
    if (addresses.contains(address)) return 'bind_unavailable';
    if (_review == storage && _oneShot.remove(storage)) {
      _storageError = true;
      return 'storage';
    }
    _storageError = false;
    _saved = {'addresses': addresses, ..._sharedPolicy};
    _chat = ReferenceMachine(
      chats: _review == mixed
          ? _mixedChats
          : const [Chat(id: '#dev', name: '#dev', kind: 'channel')],
    );
    _review = null;
    return null;
  }

  void _refuse(Fields view, String code) {
    view['error'] = view['error_kind'] = code;
  }

  // Model the simple direct and relay policies exercised by the setup UI.
  void _create(Fields view, Fields? policy) {
    if (policy == null) return _refuse(view, 'policy_required');
    const keys = {
      'addresses',
      'relay',
      'registration_origin',
      'expires',
      'chats',
    };
    final routes = policy.containsKey('addresses') ? policy['addresses'] : [];
    final expires = policy['expires'] ?? _tomorrow;
    final registrar = policy['registration_origin'];
    final relay = policy['relay'];
    final rooms = policy['chats'];
    if (!policy.keys.every(keys.contains) ||
        routes is! List ||
        routes.any((r) => r is! String) ||
        registrar is! String? ||
        relay is! String? ||
        rooms is! List? ||
        expires is! int ||
        expires < 0) {
      return _refuse(view, 'invalid_command');
    }
    final chats = <Fields>[];
    final ids = <String>{};
    for (final room in rooms ?? const []) {
      if (room case {
        'id': String id,
        'name': String name,
        'kind': 'channel' || 'dm',
      } when room is Fields && room.length == 3) {
        if (!ids.add(id) || id.trim().isEmpty || name.trim().isEmpty) {
          return _refuse(view, 'invalid_policy');
        }
        chats.add(Chat.fromJson(room).toJson());
      } else {
        return _refuse(view, 'invalid_command');
      }
    }
    final addresses = routes.whereType<String>().map(_concrete).toSet();
    if (addresses.contains(null) ||
        addresses.length != routes.length ||
        addresses.length > 8 ||
        (addresses.isEmpty && relay == null) ||
        (registrar != null && registrar != origin) ||
        (relay != null && !relay.startsWith('https://')) ||
        (rooms != null && (rooms.isEmpty || rooms.length > 64))) {
      return _refuse(view, 'invalid_policy');
    }
    if (expires <= _now) return _refuse(view, 'expired');
    if (expires > _latest) return _refuse(view, 'expiry_too_far');
    // The token encodes the normalized public policy in wire order, even
    // when a field was absent from the request.
    final json = jsonEncode({
      'expires': expires,
      'addresses': addresses.toList(),
      'relay': relay,
      'registration_origin': registrar,
      'chats': rooms == null ? null : chats,
    });
    final hex = utf8
        .encode(json)
        .map((b) => b.toRadixString(16).padLeft(2, '0'))
        .join();
    view['invite_created'] = {
      'link': 'lalia:invite/simulated/$endpoint/$hex',
      'expires': expires,
    };
  }

  String? _concrete(String route) {
    final match = RegExp(
      r'^(?:\[([:\da-fA-F.]+)\]|([\d.]+)):(\d+)$',
    ).firstMatch(route);
    if (match == null) return null;
    final port = int.tryParse(match[3]!);
    var ip = InternetAddress.tryParse(match[1] ?? match[2]!);
    if (ip == null || port == null || port < 1 || port > 65535) return null;
    if (ip.address.startsWith('::ffff:')) {
      ip = InternetAddress.fromRawAddress(ip.rawAddress.sublist(12));
    }
    if (ip.isMulticast ||
        ip.rawAddress.every((b) => b == 0) ||
        ip.address == '255.255.255.255') {
      return null;
    }
    return ip.type == InternetAddressType.IPv4
        ? '${ip.address}:$port'
        : '[${ip.address}]:$port';
  }

  // Invitation operations return the current chat snapshot without changing
  // it. These traces leave the simulator's notes and scenario controls idle.
  Fields _pairedView(Fields request) {
    final chat = _chat.handle(switch (request['op']) {
      'invite_inspect' ||
      'invite_accept' ||
      'invite_create' => {'op': 'snapshot'},
      _ => request,
    });
    // The default simulator always has a registrar; setup only has one
    // if both parties chose it. Keep the reference chat's notes and files.
    final snapshot = chat.toJson()..remove('account');
    return {
      ...snapshot,
      'local_endpoint': endpoint,
      'remote_endpoint': sender,
      if (_saved?['registration_origin'] != null)
        'account': {'origin': origin, 'endpoint': endpoint, 'state': 'unknown'},
      'file_peer': sender,
      'watch': null,
      'watch_chats': [for (final c in chat.chats) c.id],
      'watch_available': true,
      'watch_can_retry': false,
      'watch_stream': 'ready',
    };
  }
}
