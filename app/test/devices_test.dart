// The devices of one person, and the founder who can remove them, with every
// fault that the tables in doc/design/membership.md name under "A second
// device" and "The members". The profiles are
// real, and the service has its real rules.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/foundation.dart' show setEquals;
import 'package:flutter/widgets.dart' show Size;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/devices.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart' hide Account;
import 'package:lalia/core/sign_in_io.dart';
import 'package:lalia/main.dart' show LaliaStart;

import 'support/app_service.dart';
import 'support/hegel.dart';
import 'support/sign_in_service.dart';

/// What a person must read after a refusal.
const _refusals = {
  'removed_already': 'This device was removed already.',
  'device_removed': 'This device was removed from the network',
  'person_removed': 'You were removed from this network.',
  'device_unconfirmed': 'Confirm this device on your other one first.',
};

/// The network as it should be, from what the service has accepted.
class _Network {
  final online = SignInService();

  /// Of the founder and of one other person.
  final Map<String, int> owner = {};
  final Set<int> here = {};
  final Set<String> active = {};
  final Set<String> confirmed = {};
  final Map<String, String> approvedBy = {};

  Set<String> own(int person) => {
    for (final d in active)
      if (owner[d] == person) d,
  };

  void joined(String device, int person) {
    here.add(person);
    owner[device] = person;
    if (own(person).isEmpty) confirmed.add(device);
    active.add(device);
  }

  void accepted(DeviceAct act, String by, String target) {
    switch (act) {
      case DeviceAct.yes:
        if (confirmed.add(target)) approvedBy[target] = by;
      case DeviceAct.notMine || DeviceAct.remove || DeviceAct.leave:
        _removed(target);
      case DeviceAct.removePerson:
        expect(target, SignInService.memberHex(1));
        here.remove(1);
        own(1).forEach(active.remove);
        confirmed.retainAll(active);
      case DeviceAct.letIn:
        expect(target, SignInService.memberHex(1));
        here.add(1);
    }
  }

  void _removed(String device) {
    active.remove(device);
    confirmed.remove(device);
    // Only one is left, so there is nothing to compare it with.
    final left = own(owner[device]!);
    if (left.length == 1) confirmed.addAll(left);
  }
}

class _Service extends FaultyService {
  _Service(this.network, this.device) : super(network.online);

  final _Network network;
  final String device;
  NetworkAsk? asked;

  @override
  void accepted() {
    if (asked case (act: final act?, target: final other?)) {
      network.accepted(act, device, other);
    }
  }
}

class _Port extends DevicesIo {
  _Port(BigInt session, this.service) : super(session, service);
  final _Service service;

  @override
  Future<({Uint8List? request, String? refused})> ask(NetworkAsk ask) {
    service.asked = ask;
    return super.ask(ask);
  }

  @override
  Future<void> take(Uint8List roster) async {
    if (service.brought == base64Encode(roster)) service.brought = null;
    if (service.fault == ServiceFault.disk) {
      service.fault = null;
      throw const FileSystemException('synthetic: the disk failed');
    }
    await super.take(roster);
  }
}

/// One computer of the person, or the one of the founder.
class _Computer {
  _Computer._(this.folder, this.network, this.person);

  final String folder;
  final int person;
  final _Network network;
  late FrbCore core;
  late _Service service;
  late Devices devices;
  late StreamSubscription<Snapshot> _views;
  late Snapshot _view;
  (bool Function(), Completer<void>)? _until;

  String get id => core.opened.deviceIdHex;
  DevicesState get state => devices.state.value;

  static Future<_Computer> join(
    String folder,
    _Network network, [
    int person = 1,
  ]) async {
    final computer = _Computer._(folder, network, person);
    final core = await joinAs(network.online, person, folder);
    network.joined(core.opened.deviceIdHex, person);
    await computer._open(core);
    return computer;
  }

  /// Until the start has asked for the newest roster.
  Future<void> _open(FrbCore opened) async {
    var shown = false;
    core = opened;
    service = _Service(network, id);
    devices = Devices(_Port(core.opened.sessionId, service));
    _views = core.snapshots.listen((view) {
      _view = view;
      devices.show(view.devices, view.localEndpoint, online: view.online);
      shown = shown || view.devices.isNotEmpty;
      if (_until case (final holds, final done) when holds()) {
        _until = null;
        done.complete();
      }
    });
    await until(() => shown);
    await devices.ended;
  }

  /// Waits for a view of the core after which [holds].
  Future<void> until(bool Function() holds) async {
    if (holds()) return;
    final done = Completer<void>();
    _until = (holds, done);
    await done.future;
  }

  Future<void> close() async {
    await devices.close();
    await _views.cancel();
    await core.close();
  }

  Future<void> restart() async {
    await close();
    final (_, again) = await FrbCore.start(dataDir: folder, localOnly: true);
    await _open(again!);
  }

  /// Until the app has done all it can.
  Future<void> run(void Function() work) async {
    service
      ..waits = Completer()
      ..refused = null;
    final (ended, before) = (devices.ended, state.job);
    final (posts, stops) = (service.posts, before?.step == DeviceStep.running);
    final was = {...network.active};
    work();
    if (service.waiting) {
      // Only the app's own question for the newest roster may go on, and only
      // while the person opens or closes something.
      expect(devices.ended, same(ended), reason: 'one thing at a time');
      expect(before?.step, isNot(DeviceStep.running), reason: 'it was stopped');
      return;
    }
    final waits = await Future.any([
      devices.ended.then((_) => false),
      service.waits.future.then((_) => true),
    ]);
    if (!waits) expect(service.brought, isNull, reason: 'it saves the newest');
    if (stops) expect(service.posts, posts, reason: 'a stopped one asks on');
    final job = state.job;
    expect(
      job?.step == DeviceStep.running,
      waits && service.asked?.act != null,
      reason: 'it says that something runs, and only then',
    );
    if (job?.step == DeviceStep.asked) {
      final about = job!.about;
      expect(
        {for (final d in job.also.keys) d.id},
        about is NetworkDevice && job.act == DeviceAct.remove
            ? {
                for (final d
                    in about.member == state.me?.member
                        ? state.own
                        : state.person(about.member)!.devices)
                  if (d.confirmed &&
                      d.id != id &&
                      network.approvedBy[d.id] == about.id)
                    d.id,
              }
            : isEmpty,
        reason: 'it asks about each device that this one had confirmed',
      );
      warns();
    }
    // An older message can stand there while the app asks for the roster.
    if (job == null || identical(job, before)) return;
    expect(job.text.trim(), isNotEmpty);
    if (job.step == DeviceStep.over) {
      if (service.refused case final word?) {
        expect(job.text, startsWith(_refusals[word] ?? fail('refused: $word')));
      } else {
        if (job.about is NetworkPerson) {
          expect(network.here.contains(1), job.act == DeviceAct.letIn);
        } else {
          expect(network.confirmed.contains(job.about.id), job.act.yes);
        }
        for (final MapEntry(key: device, value: goes) in job.also.entries) {
          if (goes!) {
            expect(network.active, isNot(contains(device.id)));
          } else if (was.contains(device.id)) {
            expect(network.active, contains(device.id), reason: 'it is kept');
          }
        }
      }
    } else if (job.step == DeviceStep.stopped) {
      expect(job.text, contains(job.act.unknown));
      expect(service.refused, isNull, reason: 'a refusal is not a fault');
    }
  }

  /// The question names the device that becomes the confirmed one by this.
  void warns() {
    final job = state.job;
    if (job == null || job.step != DeviceStep.asked || !_newest(_shown)) return;
    final about = job.about;
    if (about is! NetworkDevice || network.owner[about.id] == person) return;
    final left = network.own(network.owner[about.id]!)
      ..removeWhere(
        (d) =>
            d == about.id ||
            job.also.entries.any((e) => e.key.id == d && e.value == true),
      );
    final none = left.isNotEmpty && !left.any(network.confirmed.contains);
    expect(
      job.text.contains('becomes the confirmed one'),
      none && left.length == 1,
    );
    expect(job.text.contains('They have to choose'), none && left.length > 1);
  }

  /// Until the core shows the newest roster, and then so does the screen.
  Future<void> current() async {
    // Otherwise this would wait for a view that never comes.
    final online = network.online;
    const did = 'the service did what the person asked for';
    expect(online.devices.keys.toSet(), network.active, reason: did);
    for (final person in network.owner.values) {
      expect(online.active(person), network.here.contains(person), reason: did);
    }
    // Without a device the other person can still be let in or removed.
    await until(
      () =>
          _newest(_view.devices.where((d) => d.active)) &&
          _view.devices.every(
            (d) => d.here == network.here.contains(network.owner[d.id]),
          ),
    );
    expect(_newest(_shown), isTrue, reason: 'as the core has it');
    if (person != SignInService.founder) {
      for (final other in state.people) {
        expect(state.acts(other), isEmpty, reason: 'a plain member');
        expect(other.devices.expand(state.acts), isEmpty);
      }
      return;
    }
    final other = state.person(SignInService.memberHex(1));
    if (other == null) return;
    // Every button is there that the service would take, and no other.
    final here = network.here.contains(1);
    expect(state.acts(other), [
      here ? DeviceAct.removePerson : DeviceAct.letIn,
    ]);
    for (final device in other.devices) {
      expect(state.acts(device), [
        if (other.devices.length > 1) DeviceAct.remove,
      ]);
    }
  }

  Iterable<NetworkDevice> get _shown =>
      state.own.followedBy(state.people.expand((p) => p.devices));

  bool _newest(Iterable<NetworkDevice> shown) =>
      setEquals({for (final d in shown) d.id}, network.active) &&
      shown.every(
        (d) =>
            d.confirmed == network.confirmed.contains(d.id) &&
            (!d.confirmed || d.approvedBy == network.approvedBy[d.id]),
      );

  Future<void> refresh() async {
    service.fault = null;
    if (state.job != null) {
      await run(devices.dismiss);
      if (state.job != null) await run(devices.dismiss);
    }
    await run(devices.refresh);
    if (network.active.contains(id)) {
      await current();
      expect(state.gone, isNull);
      _says();
    } else {
      expect(state.gone, isNotNull, reason: service.refused);
    }
  }

  /// What stands on the screen, from the newest roster.
  void _says() {
    final own = network.own(person);
    final sure = network.confirmed.contains(id);
    final none = !own.any(network.confirmed.contains);
    expect(
      {for (final d in state.questions) d.id},
      sure ? own.difference(network.confirmed) : isEmpty,
      reason: 'only a confirmed device can confirm another',
    );
    expect(state.lost, switch ((sure, none)) {
      (true, _) => isNull,
      (false, true) => contains('Keep one of these'),
      (false, false) => contains('If your other device is gone'),
    });
    if (state.later.isNotEmpty) return;
    expect(state.notice, switch ((sure, none)) {
      (true, _) when state.questions.isEmpty => isNull,
      (true, _) => startsWith('Is this new device yours?'),
      (false, true) => startsWith('None of your devices is confirmed.'),
      (false, false) => startsWith('Open Lalia on your other device'),
    });
    if (!sure) expect(state.acts(state.me!), [DeviceAct.leave]);
  }

  /// The founder has seen the newest list, and removes a device there.
  Future<void> removes(String device) async {
    await refresh();
    final other = state.person(SignInService.memberHex(1))!;
    await press(
      DeviceAct.remove,
      other.devices.firstWhere((d) => d.id == device),
    );
  }

  /// The founder removes the person, or lets them in again.
  Future<void> person1({required bool letIn}) async {
    await refresh();
    if (network.here.contains(1) == letIn) return;
    await press(
      letIn ? DeviceAct.letIn : DeviceAct.removePerson,
      state.person(SignInService.memberHex(1))!,
    );
  }

  /// One press, and whatever it asks.
  Future<void> press(DeviceAct act, NetworkTarget about) async {
    await run(() => devices.act(act, about));
    for (final other in [...?state.job?.also.keys]) {
      devices.choose(other, goes: false);
      warns();
    }
    if (state.job!.step == DeviceStep.asked) await run(devices.goOn);
    expect(state.job!.step, DeviceStep.over, reason: state.job!.text);
    expect(service.refused, isNull);
    await run(devices.dismiss);
  }
}

extension on DeviceAct {
  bool get yes => this == DeviceAct.yes;
}

void main() {
  property('every device of a person ends confirmed, or is out', (tc) async {
    HttpOverrides.global = null;
    final tmp = await Directory.systemTemp.createTemp('lalia_devices_');
    final network = _Network()..online.role.add(1);
    final computers = <_Computer>[];
    Future<void> join() async => computers.add(
      await _Computer.join('${tmp.path}/${computers.length}', network),
    );
    late final _Computer founder;
    try {
      founder = await _Computer.join(
        '${tmp.path}/founder',
        network,
        SignInService.founder,
      );
      await join();
      // Often one confirmed and one by login: then a removal by the founder
      // changes which one is confirmed.
      if (tc.draw(booleans())) await join();
      final steps = tc.draw(integers(min: 1, max: 24));
      for (var i = 0; i < steps; i++) {
        final what = tc.draw(
          sampled(const [
            'join', 'join', 'act', 'act', 'act', 'act', 'act', 'answer', //
            'answer', 'answer', 'answer', 'fault', 'fault', 'dismiss', 'later',
            'refresh', 'refresh', 'restart', 'person', 'lost', 'lost',
            'meanwhile', 'meanwhile',
          ]),
        );
        final computer = tc.draw(sampled([founder, ...computers]));
        final room = computers.length < 5 && network.here.contains(1);
        final state = computer.state;
        final devices = computer.devices;
        final job = state.job;
        Future<void> answer() async {
          for (final device in job!.also.keys) {
            if (tc.draw(integers(min: 0, max: 4)) > 0) {
              devices.choose(device, goes: tc.draw(booleans()));
              computer.warns();
            }
          }
          final ready = devices.state.value.job!;
          if (!ready.chosen || ready.step == DeviceStep.over) {
            devices.goOn();
            expect(devices.state.value.job, same(ready));
          } else {
            await computer.run(devices.goOn);
          }
        }

        // Half of the time what a person would do next, and often with a
        // fault. Random steps alone seldom find a button that is there.
        if (tc.draw(booleans())) {
          if (tc.draw(booleans())) {
            computer.service.fault = tc.draw(sampled(ServiceFault.values));
          }
          final offered = [
            for (final about in <NetworkTarget>[
              ...state.own,
              ...state.people,
              ...state.people.expand((p) => p.devices),
            ])
              for (final act in state.acts(about)) (act, about),
          ];
          switch (job?.step) {
            case DeviceStep.asked || DeviceStep.stopped:
              await answer();
            case DeviceStep.running || DeviceStep.over:
              await computer.run(devices.dismiss);
            case null when offered.isNotEmpty:
              final (act, about) = tc.draw(sampled(offered));
              await computer.run(() => devices.act(act, about));
            case null when room:
              await join();
              await computer.refresh();
            case null:
              await computer.refresh();
          }
          continue;
        }
        switch (what) {
          case 'join' when room:
            await join();
          case 'act' when state.own.isNotEmpty:
            final about = tc.draw(
              sampled(<NetworkTarget>[
                ...state.own,
                ...state.people,
                ...state.people.expand((p) => p.devices),
              ]),
            );
            final act = tc.draw(sampled(DeviceAct.values));
            final offered = state.acts(about).contains(act);
            if (offered && job?.step != DeviceStep.running) {
              await computer.run(() => devices.act(act, about));
            } else {
              devices.act(act, about);
              expect(devices.state.value, same(state));
            }
          case 'answer' when job != null && job.step != DeviceStep.running:
            await answer();
          case 'fault':
            computer.service.fault = tc.draw(sampled(ServiceFault.values));
          case 'dismiss':
            await computer.run(devices.dismiss);
          case 'later':
            devices.later();
            expect(devices.state.value.notice, isNull);
          case 'refresh' when job?.step != DeviceStep.running:
            await computer.run(devices.refresh);
          case 'restart':
            await computer.restart();
          case 'lost' when network.own(1).length > 1:
            await founder.removes(tc.draw(sampled(network.own(1).toList())));
            if (tc.draw(booleans())) await computer.refresh();
          case 'meanwhile' when room && network.own(1).length > 1:
            // Another device comes in while the founder reads the question.
            await founder.refresh();
            final person = founder.state.person(SignInService.memberHex(1))!;
            final about = tc.draw(sampled(person.devices));
            await founder.run(
              () => founder.devices.act(DeviceAct.remove, about),
            );
            final alone = founder.state.job!.text.contains('their only device');
            await join();
            await founder.run(founder.devices.refresh);
            await founder.current();
            expect(
              founder.state.job == null,
              alone,
              reason: 'it is asked anew only if it would say something else',
            );
            if (alone) {
              await founder.run(
                () => founder.devices.act(DeviceAct.remove, about),
              );
            }
            founder.warns();
          case 'person':
            await founder.person1(letIn: false);
            if (tc.draw(booleans())) await computer.refresh();
            await founder.person1(letIn: true);
        }
      }

      // Whoever is out can always come back.
      await founder.person1(letIn: true);
      if (tc.draw(booleans())) {
        // Every confirmed one is lost while others are still new.
        for (var more = tc.draw(integers(min: 0, max: 2)); more > 0; more--) {
          await join();
        }
        for (final device in network.own(1).intersection(network.confirmed)) {
          if (network.own(1).length == 1) break;
          await founder.removes(device);
        }
      }

      // Never stuck: whoever does what the screens say comes to an end.
      if (network.own(1).isEmpty) await join();
      for (final computer in computers) {
        await computer.refresh();
        if (tc.draw(booleans())) await computer.restart();
      }
      var there = [
        for (final c in computers)
          if (network.active.contains(c.id)) c,
      ];
      if (!network.own(1).any(network.confirmed.contains)) {
        // The one to keep stays, the others go, each on its own.
        for (final computer in there.skip(1)) {
          expect(computer.state.lost, contains('Keep one of these'));
          final me = computer.state.me!;
          await computer.press(DeviceAct.leave, me);
        }
        there = [there.first];
      }
      await there.first.refresh();
      for (var more = tc.draw(integers(min: 0, max: 2)); more > 0; more--) {
        // The network changes while the first one still asks its question.
        await join();
        there.add(computers.last);
      }
      for (final computer in there) {
        if (computer != there.first || computer.state.questions.isEmpty) {
          await computer.refresh();
        }
        // A yes changes the list, so it is read again.
        for (;;) {
          final device = computer.state.questions.firstOrNull;
          if (device == null) break;
          await computer.press(DeviceAct.yes, device);
          await computer.current();
        }
      }
      for (final computer in there) {
        await computer.refresh();
        expect(computer.state.me!.confirmed, isTrue);
        expect(computer.state.notice, isNull);
        expect(computer.state.lost, isNull);
      }
      expect(network.confirmed, network.active);

      // The first one is given away. It had confirmed others.
      if (there.length > 1) {
        final [first, ..., last] = there;
        final device = last.state.own.firstWhere((d) => d.id == first.id);
        await last.run(() => last.devices.act(DeviceAct.remove, device));
        for (final other in last.state.job!.also.keys) {
          final asked = last.state;
          last.devices.goOn();
          expect(last.state, same(asked), reason: 'each has to be chosen');
          last.devices.choose(other, goes: tc.draw(booleans()));
        }
        await last.run(last.devices.goOn);
        expect(last.state.job!.step, DeviceStep.over);
        await last.refresh();
        await first.refresh();
      }
    } finally {
      for (final computer in [founder, ...computers]) {
        await computer.close();
      }
      await tmp.delete(recursive: true);
    }
  }, testCases: 60);

  testWidgets('the question about a new device can be answered', (t) async {
    final port = _Screen();
    await t.pumpWidget(LaliaStart(port, devices: (_) => port));
    await t.pumpAndSettle();
    expect(find.textContaining('it shows the same code, new0'), findsOneWidget);
    await t.tap(find.text('Not mine'));
    await t.pumpAndSettle();
    expect(find.textContaining('Change your Discord password'), findsOneWidget);
    expect(port.asked, [null]);
    await t.tap(find.text('Back'));
    await t.pumpAndSettle();
    await t.tap(find.text('Yes, the codes are the same'));
    await t.pumpAndSettle();
    expect(port.asked, [null, DeviceAct.yes]);
    expect(find.textContaining('new0 is confirmed.'), findsOneWidget);
    await t.tap(find.text('Close'));
    await t.pumpAndSettle();
    await t.tap(find.text('Later'));
    await t.pumpAndSettle();
    expect(find.textContaining('Is this new device yours?'), findsNothing);
  });

  testWidgets('a new device says what to do', (t) async {
    final port = _Screen(fresh: true);
    await t.pumpWidget(LaliaStart(port, devices: (_) => port));
    await t.pumpAndSettle();
    expect(find.textContaining('confirm this one: new0'), findsOneWidget);
    await t.tap(find.text('Your devices'));
    await t.pumpAndSettle();
    expect(find.textContaining('ask Bo to remove old0'), findsOneWidget);
    await t.tap(find.text('Do not use this computer'));
    await t.pumpAndSettle();
    port.refused = 'busy';
    await t.tap(find.text('Take it out'));
    await t.pumpAndSettle();
    expect(find.textContaining('refused this (busy)'), findsOneWidget);
  });

  testWidgets('a network from before the first devices says so', (t) async {
    final port = _Screen(old: true);
    await t.pumpWidget(LaliaStart(port, devices: (_) => port));
    await t.pumpAndSettle();
    final said = find.text(
      'This network was made by an earlier version of Lalia. Its members and '
      "channels can't be changed right now.",
    );
    expect(said, findsOneWidget);
    await t.tap(find.text('Your devices'));
    await t.pumpAndSettle();
    expect(find.text('Not confirmed'), findsOneWidget);
    expect(said, findsOneWidget);
  });

  testWidgets('the founder removes a device and lets somebody in', (t) async {
    t.view.physicalSize = const Size(1400, 1400);
    t.view.devicePixelRatio = 1;
    addTearDown(t.view.reset);
    final port = _Screen(boss: true);
    await t.pumpWidget(LaliaStart(port, devices: (_) => port));
    await t.pumpAndSettle();
    await t.tap(find.bySemanticsIdentifier('members'));
    await t.pumpAndSettle();
    await t.tap(find.textContaining('\u2068Al\u2069'));
    await t.pumpAndSettle();
    expect(find.text('old0 · Confirmed'), findsOneWidget);
    expect(find.text('new0 · Not confirmed'), findsOneWidget);
    // One beside each device. The person has a button with other words.
    await t.ensureVisible(find.text('Remove').first);
    await t.pumpAndSettle();
    await t.tap(find.text('Remove').first);
    await t.pumpAndSettle();
    expect(
      find.textContaining('new0 is then their only device and becomes the '),
      findsOneWidget,
    );
    expect(port.asked, [null]);
    await t.tap(find.text('Remove').last);
    await t.pumpAndSettle();
    expect(port.asked, [null, DeviceAct.remove]);
    await t.tap(find.text('Close'));
    await t.pumpAndSettle();
    expect(find.text('Removed from this network'), findsOneWidget);
    await t.ensureVisible(find.text('Let in again'));
    await t.pumpAndSettle();
    await t.tap(find.text('Let in again'));
    await t.pumpAndSettle();
    expect(find.textContaining('Cy: Let this person in again?'), findsOne);
    port.refused = 'not_allowed';
    await t.tap(find.text('Let in again').first);
    await t.pumpAndSettle();
    expect(
      find.textContaining('Only the person who made this network'),
      findsOneWidget,
    );
  });
}

/// An ID as the core has them, 32 bytes in hex.
String _hex(String name) =>
    [for (final byte in utf8.encode(name * 8)) byte.toRadixString(16)].join();

/// A core with two devices of one person, and a service that says yes.
class _Screen implements Core, DevicesPort {
  _Screen({this.fresh = false, this.old = false, this.boss = false});

  /// Whether this is the new one of the two.
  final bool fresh;

  /// Whether the network names no first devices.
  final bool old;

  /// Whether this is the computer of the founder.
  final bool boss;
  final List<DeviceAct?> asked = [];
  String? refused;

  NetworkDevice _device(
    String name,
    String member,
    bool confirmed, {
    bool here = true,
  }) => NetworkDevice(
    id: _hex(name),
    code: name,
    member: member,
    active: here,
    here: here,
    confirmed: confirmed,
    name: member,
    manages: member == 'Bo',
    removable: boss && here && member != 'Bo',
  );

  /// It goes on, because a core whose stream ends has stopped.
  @override
  Stream<Snapshot> get snapshots => Stream.multi(
    (out) => out.add(
      Snapshot(
        rev: 1,
        online: true,
        chats: const [generalChannel],
        rows: const [],
        networkId: '7' * 64,
        localEndpoint: _hex(
          boss
              ? 'boss'
              : fresh
              ? 'new0'
              : 'old0',
        ),
        devices: [
          _device('old0', 'Al', !old),
          if (!old) _device('new0', 'Al', false),
          _device('boss', 'Bo', !old),
          if (boss) _device('gone', 'Cy', false, here: false),
        ],
        networkMembers: {
          _hex('boss'): 'Bo',
          _hex('old0'): 'Al',
          _hex('new0'): 'Al',
        },
        networkNames: {
          for (final (id, name) in const [
            ('boss', 'Bo'),
            ('old0', 'Al'),
            ('new0', 'Al'),
          ])
            _hex(id): NetworkName.fromJson({'self_name': name}),
        },
      ),
    ),
  );

  @override
  Future<({Uint8List? request, String? refused})> ask(NetworkAsk ask) async {
    asked.add(ask.act);
    return (request: null, refused: ask.act == null ? null : refused);
  }

  @override
  Future<Map<String, Object?>> post(String what, Map<String, String> body) =>
      throw UnimplementedError();

  @override
  Future<void> take(Uint8List roster) => throw UnimplementedError();

  @override
  void abort() {}

  @override
  void send(Command command, int seq) {}

  @override
  Future<void> close() async {}
}
