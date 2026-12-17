import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/setup.dart';

import 'support/hegel.dart';
import 'support/reference_setup.dart';
import 'support/rust_trace.dart';

Fields _inspect(Object? link) => {'op': 'invite_inspect', 'link': link};

Fields _approve(String link) => {
  'op': 'invite_accept',
  'link_hash': ReferenceSetup.allLinks[link],
  'expected_sender': ReferenceSetup.sender,
  'trusted_origin': link == ReferenceSetup.registered
      ? ReferenceSetup.origin
      : null,
  'bind': link == ReferenceSetup.relay ? null : ReferenceSetup.bind,
};

const _mappedBusy = '[::ffff:127.0.0.1]:48102';
const _direct = {
  'addresses': [ReferenceSetup.bind],
};
const _channel = {'name': 'غرفة', 'kind': 'channel', 'id': '#room'};
const _dm = {'id': '@mira', 'kind': 'dm', 'name': 'Mira'};
const _policies = <Fields?>[
  null,
  _direct,
  {..._direct, 'registration_origin': ReferenceSetup.origin},
  {..._direct, 'registration_origin': 'https://other.invalid'},
  {..._direct, 'expires': 1800000000},
  {..._direct, 'expires': 1802592001},
  {..._direct, 'recorder': true},
  {
    'addresses': ['[::ffff:127.0.0.1]:48101', ReferenceSetup.bind],
  },
  {'relay': 'http://relay.invalid/'},
  {'relay': ReferenceSetup.relayUrl, 'expires': 1802592000},
  {
    ..._direct,
    'chats': [_channel],
  },
  {
    'relay': ReferenceSetup.relayUrl,
    'chats': [_dm, _channel],
  },
  {..._direct, 'chats': []},
  {
    ..._direct,
    'chats': [_dm, _dm],
  },
  {},
];

List<Fields> _trace(TestCase tc) {
  final links = ReferenceSetup.allLinks.keys.toList();
  final invalid = ReferenceSetup.inspectErrors.keys.toList();
  final fault = tc.draw(
    sampled([
      ReferenceSetup.expired,
      ReferenceSetup.expiresOnAccept,
      ReferenceSetup.storage,
    ]),
  );
  const oneShots = [ReferenceSetup.noIdentity, ReferenceSetup.alreadyPaired];
  final once = tc.draw(sampled(oneShots));
  final live = tc.draw(
    sampled([
      ReferenceSetup.demo,
      ReferenceSetup.registered,
      ReferenceSetup.mixed,
      ReferenceSetup.relay,
      if (fault == ReferenceSetup.storage) fault,
      once,
    ]),
  );
  final commands = <Fields>[];
  void send(Fields fields) =>
      commands.add({'seq': 40 + commands.length, ...fields});

  send({'op': 'snapshot', 'limit': 1});
  // Competing refusals exercise the order of checks. In particular, a bad
  // origin reaches no_identity but not already_paired; a bad bind reaches both.
  for (final link in [
    fault,
    once,
    if (tc.draw(booleans())) ...oneShots.where((link) => link != once),
  ]) {
    final approval = _approve(link);
    send(_inspect(link));
    send({...approval, 'expected_sender': ReferenceSetup.local});
    if (link == fault || tc.draw(booleans())) {
      send({
        ...approval,
        'trusted_origin': ReferenceSetup.origin,
        'bind': null,
      });
      send({...approval, 'bind': _mappedBusy});
      if (link == fault) send(approval);
    } else {
      send(approval);
    }
  }
  // A failed inspection clears the review but neither the storage warning
  // nor the process's memory of which one-shot failures were consumed.
  send(_inspect(tc.draw(sampled(invalid))));
  send(_approve(once));
  send(_inspect(once));
  send({..._approve(once), 'bind': null});
  send({
    'op': 'invite_create',
    'policy': {
      if (tc.draw(booleans())) ..._direct,
      'relay': ReferenceSetup.relayUrl,
      if (tc.draw(booleans())) 'registration_origin': ReferenceSetup.origin,
      'chats': [_channel, if (tc.draw(booleans())) _dm],
    },
  });

  var target = tc.draw(sampled(links));
  send(_inspect(target));
  final count = tc.draw(integers(min: 1, max: 16));
  for (var i = 0; i < count; i++) {
    // Aim at the last fixture often enough to exercise checks after the
    // hash comparison, but also try stale approvals after another inspection.
    final link = tc.draw(booleans()) ? target : tc.draw(sampled(links));
    final approval = _approve(link);
    final command = tc.draw(
      sampled<Fields>([
        {'op': 'snapshot'},
        {'op': 'online', 'value': true},
        {'op': 'invite_create', 'policy': tc.draw(sampled(_policies))},
        {'op': 'invite_create'},
        _inspect(tc.draw(sampled(links))),
        _inspect(tc.draw(sampled(invalid))),
        _inspect(null),
        {..._inspect(link), 'seq': -1},
        approval,
        {...approval, 'expected_sender': ReferenceSetup.local},
        {
          ...approval,
          'trusted_origin': link == ReferenceSetup.registered
              ? null
              : ReferenceSetup.origin,
        },
        {
          ...approval,
          'bind': link == ReferenceSetup.relay ? ReferenceSetup.bind : null,
        },
        {...approval, 'bind': ReferenceSetup.address},
        {...approval, 'bind': _mappedBusy},
        {...approval, 'bind': '[::ffff:0.0.0.0]:44'},
        {...approval, 'link': link},
        {...approval}..remove('trusted_origin'),
        {...approval}..remove('bind'),
      ]),
    );
    send(command);
    if (command case {
      'op': 'invite_inspect',
      'link': String name,
    } when ReferenceSetup.allLinks.containsKey(name)) {
      target = name;
    }
  }

  // Even a minimal trace crosses the handoff on this same process. Check
  // that a private creation reply is transient and that pairing is final.
  send(_inspect(live));
  send({..._approve(live), 'bind': _mappedBusy});
  send({
    ..._approve(live),
    'expected_sender': ReferenceSetup.sender.toUpperCase(),
    if (live != ReferenceSetup.relay)
      'bind': tc.draw(sampled([ReferenceSetup.bind, '[::1]:48103'])),
  });
  send({'op': 'snapshot'});
  send({'op': 'submit', 'chat': '#dev', 'id': 'm', 'text': 'hello'});
  send({'op': 'submit', 'chat': '@mira', 'id': 'dm', 'text': 'hi'});
  send({'op': 'invite_create', 'policy': null});
  send({'op': 'snapshot'});
  send(_inspect(live));
  send(_approve(live));
  return commands;
}

Future<ReferenceSetup> _compare(
  String executable,
  List<Fields> commands, {
  bool other = false,
}) async {
  final core = await RustTrace.start(executable, setup: true, other: other);
  try {
    final lines = commands.map(jsonEncode).toList();
    final trace = lines.join('\n');
    core.batch(trace);
    final model = ReferenceSetup(other: other);
    for (final (i, command) in commands.indexed) {
      final reason = 'command ${i + 1} in:\n$trace';
      final reply = await core.send(lines[i], reason);
      expect(jsonDecode(reply), model.answer(command), reason: reason);
    }
    return model;
  } finally {
    await core.close();
  }
}

void main() {
  final executable = childExecutable;
  final skip = executable == null ? 'LALIA_CORE is not set' : null;
  test('--setup --other creates invitations with the other endpoint', () async {
    final model = await _compare(executable!, [
      for (final (i, policy) in _policies.indexed)
        {'op': 'invite_create', 'seq': i, 'policy': policy},
      {'op': 'snapshot'},
      {..._inspect(ReferenceSetup.demo), 'seq': 100},
      {..._approve(ReferenceSetup.demo), 'seq': 101},
    ], other: true);
    expect(model.paired, isFalse);
  }, skip: skip);
  property(
    'lalia-core --setup and the Dart model agree through pairing',
    (tc) async {
      final model = await _compare(executable!, _trace(tc));
      expect(model.paired, isTrue);
    },
    testCases: 200,
    skip: skip,
  );
}
