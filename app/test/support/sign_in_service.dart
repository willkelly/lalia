import 'dart:convert';
import 'dart:ffi';
import 'dart:io';

import 'package:crypto/crypto.dart';

/// The service at auth.wilk.dev for tests: its own rules, built from
/// `backend/service`, around a model of the logins in `cloudflare/network.mjs`.
/// `cloudflare/tests/logins.json` holds the two together. Build both
/// libraries with
/// `cargo build -p lalia-service && cargo build -p lalia-service --example devices`
/// into the folder of `LALIA_API_LIB`.
class SignInService {
  static final _rules = _Library('liblalia_service.so');
  static final _devices = _Library('libdevices.so');
  static final network = List.filled(32, 7);

  /// Of the seed that is all zero.
  static const signer =
      '3b6a27bcceb6a42d62a3a8d02a6f0d73653215771de243a63ac048a18b59da29';

  List<int> roster = const [];
  final Map<String, _Login> _logins = {};

  /// People who have the role at Discord.
  final Set<int> role = {};

  static const founder = 0;

  static List<int> member(int person) =>
      sha256.convert(utf8.encode('member $person')).bytes;

  static String memberHex(int person) => _hex(member(person));

  /// The device that asks in [request].
  static String device(List<int> request) => _hex(_rules.call(8, request).$2);

  /// A sign-in with the account of [person], as the browser brings it back.
  Map<String, String> login(int person, String challenge) {
    final access = person == founder
        ? 0
        : role.contains(person)
        ? 1
        : 2;
    final refused = _ask(access, person).$2;
    if (refused != null) return {'error': refused};
    final code = _word('code ${_logins.length} $person $challenge');
    // One open sign-in for each person.
    _logins.removeWhere((_, login) => login.person == person);
    _logins[code] = _Login(person, access, challenge);
    return {'code': code};
  }

  static String challenge(String secret) => _word(secret);

  /// What a device of [person] sends that only tests have.
  String request(int device, int person, String name) => base64Encode(
    _devices.call(0, [
      device,
      ...network,
      ...member(person),
      ...utf8.encode(name),
    ]).$3,
  );

  /// Somebody joins with a device that never appears.
  void absent(int person, String name) {
    role.add(person);
    final secret = _word('$person');
    final code = login(person, challenge(secret))['code']!;
    final body = {'request': request(person, person, name)};
    final reply = post('join', {...body, 'code': code, 'secret': secret});
    if (reply['refused'] case final word?) throw StateError('$word');
  }

  void expire() => _logins.clear();

  Map<String, Object?> post(String what, Map<String, String> body) {
    if (what == 'read' || what == 'change') {
      final request = base64Decode(body['request']!);
      final refused = _step(what == 'read' ? 4 : 3, request);
      return {
        'refused': ?refused,
        if (refused == null || refused == 'stale')
          'roster': base64Encode(roster),
      };
    }
    final login = _logins[body['code']];
    if (login == null || login.challenge != _word(body['secret']!)) {
      return {'refused': 'expired'};
    }
    if (what == 'ask') {
      final (name, refused) = _ask(login.access, login.person);
      if (refused != null) return {'refused': refused};
      return {
        'network': _hex(network),
        'signer': signer,
        'member': _hex(member(login.person)),
        'account': 'discord-${login.person}',
        'name': name!.isEmpty ? null : name,
      };
    }
    final request = base64Decode(body['request']!);
    final asking = device(request);
    if (login.device != null && login.device != asking) {
      return {'refused': 'expired'};
    }
    final refused = _step(2, [
      login.access,
      ...member(login.person),
      ...request,
    ]);
    if (refused != null) return {'refused': refused};
    login.device = asking;
    return {'roster': base64Encode(roster)};
  }

  /// The founder makes the network with a device that only tests have.
  void found() {
    final refused = _step(2, [
      0,
      ...member(founder),
      ..._devices.call(0, [
        0,
        ...network,
        ...member(founder),
        ...utf8.encode('founder'),
      ]).$3,
    ]);
    if (refused != null) throw StateError(refused);
  }

  /// The founder removes a person, or lets them in again.
  void change(int person, {required bool letIn}) =>
      _founder(2, [letIn ? 1 : 0, ...member(person)]);

  /// The founder removes a device that somebody has lost.
  void lost(String device) => _founder(9, _unhex(device));

  void _founder(int op, List<int> what) {
    final base = _number(_lines('version').single.single);
    final request = _devices.call(op, [0, ...network, ...base, ...what]).$3;
    final refused = _step(3, request);
    if (refused != null) throw StateError(refused);
  }

  /// Active devices with their person, and whether each person is active.
  Map<String, String> get devices => {
    for (final [id, active, owner] in _lines('device'))
      if (active == 'true') id: owner,
  };

  /// Every channel by its ID.
  Map<String, ({String name, bool archived})> get channels => {
    for (final [id, archived, ...name] in _lines('channel'))
      id: (name: name.join(' '), archived: archived == 'true'),
  };

  bool? active(int person) => _member(person)?.active;

  /// Somebody who was removed keeps the word in the roster, without the right.
  bool admin(int person) => _member(person) == (active: true, role: 'Admin');

  ({bool active, String role})? _member(int person) {
    for (final [id, active, role, ..._] in _lines('member')) {
      if (id == _hex(member(person))) {
        return (active: active == 'true', role: role);
      }
    }
    return null;
  }

  Iterable<List<String>> _lines(String kind) {
    if (roster.isEmpty) return const [];
    final text = utf8.decode(
      _devices.call(4, [0, ...network, ..._unhex(signer), ...roster]).$3,
    );
    if (text.isEmpty) throw StateError('a device would refuse this roster');
    return [
      for (final line in text.split('\n'))
        if (line.split(' ') case [final k, ...final rest] when k == kind) rest,
    ];
  }

  (String?, String?) _ask(int access, int person) {
    final (kind, data, _) = _start().call(1, [access, ...member(person)]);
    return kind == 2 ? (null, utf8.decode(data)) : (utf8.decode(data), null);
  }

  _Library _start() {
    _rules.call(0, [...network, ..._unhex(signer), ...roster]);
    return _rules;
  }

  /// One input. The refusal, or null when it holds.
  String? _step(int op, List<int> input) {
    final rules = _start();
    final (kind, data, _) = rules.call(op, input);
    if (kind == 2) return utf8.decode(data);
    if (kind == 1) {
      final signature = _devices.call(6, [0, ...network, ...data]).$3;
      if (rules.call(5, signature).$1 != 0) throw StateError('not signed');
    }
    roster = rules.call(6, const []).$2;
    return null;
  }
}

class _Login {
  _Login(this.person, this.access, this.challenge);
  final int person;
  final int access;
  final String challenge;
  String? device;
}

/// Little-endian, 8 bytes.
List<int> _number(String text) {
  final n = int.parse(text);
  return [for (var i = 0; i < 8; i++) (n >> (8 * i)) & 0xff];
}

/// A Rust library with `input`, `call` and `output`. No other code of this
/// thread runs between the three.
class _Library {
  _Library(String name)
    : _library = DynamicLibrary.open(
        '${File(Platform.environment['LALIA_API_LIB'] ?? '../target/debug/liblalia_api.so').parent.path}/$name',
      );

  final DynamicLibrary _library;
  late final _input = _library
      .lookupFunction<
        Pointer<Uint8> Function(Size),
        Pointer<Uint8> Function(int)
      >('input', isLeaf: true);
  late final _call = _library
      .lookupFunction<Size Function(Uint32), int Function(int)>('call');
  late final _output = _library
      .lookupFunction<Pointer<Uint8> Function(), Pointer<Uint8> Function()>(
        'output',
        isLeaf: true,
      );

  /// The kind of the answer, its data, and both together.
  (int, List<int>, List<int>) call(int op, List<int> input) {
    if (input.isNotEmpty) {
      _input(input.length).asTypedList(input.length).setAll(0, input);
    } else {
      _input(0);
    }
    final length = _call(op);
    final all = length == 0
        ? const <int>[]
        : List.of(_output().asTypedList(length));
    return all.isEmpty ? (0, all, all) : (all.first, all.sublist(1), all);
  }
}

String _word(String text) => base64UrlEncode(
  sha256.convert(utf8.encode(text)).bytes,
).replaceAll('=', '');

String _hex(List<int> bytes) =>
    bytes.map((b) => b.toRadixString(16).padLeft(2, '0')).join();

List<int> _unhex(String text) => [
  for (var i = 0; i < text.length; i += 2)
    int.parse(text.substring(i, i + 2), radix: 16),
];
