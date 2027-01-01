// The devices of one person, the founder and at times another member, with
// every fault that the tables in doc/design/membership.md name under "A second
// device", "The members" and "Making somebody an admin". The profiles are
// real, and the service has its real rules.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/foundation.dart' show setEquals;
import 'package:flutter/material.dart'
    show ButtonStyleButton, Offset, OutlinedButton, Scrollable, Scrollbar, Size;
import 'package:flutter/widgets.dart' show ValueKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/devices.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart' hide Account;
import 'package:lalia/core/service.dart' show Unanswered;
import 'package:lalia/core/sign_in_io.dart';
import 'package:lalia/main.dart' show LaliaStart;
import 'package:lalia/ui/app.dart' show Shell;
import 'package:lalia/ui/devices.dart' show DevicesBar;

import 'support/app_service.dart';
import 'support/hegel.dart';
import 'support/sign_in_service.dart';

/// What a person must read after a refusal.
String _refusal(DeviceAct act, String word) => switch (word) {
  'removed_already' when act.admin => 'was removed from this network.',
  'removed_already' => 'This device was removed already.',
  'device_removed' => 'This device was removed from the network',
  'person_removed' => 'You were removed from this network.',
  'device_unconfirmed' => 'Confirm this device on your other one first.',
  'no_confirmed_device' => 'has no confirmed device yet.',
  'not_allowed' when act.admin =>
    'Only the person who made this network can do this.',
  'not_allowed' => 'Only the person who made this network and its admins can',
  _ => fail('refused: $word'),
};

/// The person with this ID.
int _person(String member) =>
    [0, 1, 2].firstWhere((p) => SignInService.memberHex(p) == member);

/// The network as it should be, from what the service has accepted.
class _Network {
  final online = SignInService();

  /// Of the founder and of the others.
  final Map<String, int> owner = {};
  final Set<int> admins = {};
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

  Set<String> sure(int person) => own(person).intersection(confirmed);

  /// What the owner of [by] may do there. A device by login has no rights.
  bool leads(String by) =>
      confirmed.contains(by) && owner[by] == SignInService.founder;
  bool manages(String by) =>
      leads(by) || confirmed.contains(by) && admins.contains(owner[by]);

  /// What the service would take from [by], in the order of the screen.
  List<DeviceAct> actsOn(int person, String by) => [
    if (!here.contains(person)) ...[
      if (manages(by)) DeviceAct.letIn,
    ] else if (person != SignInService.founder) ...[
      if (leads(by))
        if (admins.contains(person))
          DeviceAct.removeAdmin
        else if (sure(person).isNotEmpty)
          DeviceAct.makeAdmin,
      if (leads(by) || manages(by) && !admins.contains(person))
        DeviceAct.removePerson,
    ],
  ];

  void accepted(DeviceAct act, String by, String target, List<String> seen) {
    switch (act) {
      case DeviceAct.yes:
        if (confirmed.add(target)) approvedBy[target] = by;
      case DeviceAct.notMine || DeviceAct.remove || DeviceAct.leave:
        _removed(target);
      case DeviceAct.removePerson:
        final person = _person(target);
        here.remove(person);
        own(person).forEach(active.remove);
        confirmed.retainAll(active);
        admins.remove(person);
      case DeviceAct.letIn:
        here.add(_person(target));
      case DeviceAct.makeAdmin:
        expect(
          seen.toSet(),
          sure(_person(target)),
          reason: 'only the devices that the question named',
        );
        admins.add(_person(target));
      case DeviceAct.removeAdmin:
        admins.remove(_person(target));
    }
  }

  void _removed(String device) {
    active.remove(device);
    confirmed.remove(device);
    // Before a login becomes the first: it must not get the rights.
    if (sure(owner[device]!).isEmpty) admins.remove(owner[device]);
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
    if (asked case (act: final act?, target: final other?, :final seen)) {
      network.accepted(act, device, other, seen);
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
      devices.show(
        view.devices,
        view.localEndpoint,
        online: view.online,
        relayRefusals: view.relayRefusals,
      );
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
    final (active, admins) = ({...network.active}, {...network.admins});
    await _open(again!);
    expect(state.job, isNull);
    expect(service.asked!.act, isNull);
    expect(service.posts, lessThan(3));
    expect(network.active, active, reason: 'nothing is done again by itself');
    expect(network.admins, admins);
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
        expect(job.text, contains(_refusal(job.act, word)));
      } else if (job.text.contains('have changed. Ask them again')) {
        final NetworkPerson(:id, :confirmed) = job.about as NetworkPerson;
        expect({
          for (final d in confirmed) d.id,
        }, isNot(network.sure(_person(id))));
      } else {
        if (job.about case NetworkPerson(:final id)) {
          final now = job.act.admin
              ? network.admins.contains(_person(id))
              : network.here.contains(_person(id));
          expect(
            now,
            job.act == DeviceAct.letIn || job.act == DeviceAct.makeAdmin,
          );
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
    if (job.act == DeviceAct.makeAdmin) {
      final NetworkPerson(:id, :devices) = about as NetworkPerson;
      expect({
        for (final d in devices)
          if (job.text.contains(d.code)) d.id,
      }, network.sure(_person(id)));
    }
    // Only for the own notes, and never as if they were all safe.
    final mine = about is NetworkDevice && network.owner[about.id] == person;
    expect(
      job.text.contains('Notes that only that device has may be lost.'),
      mine && job.act == DeviceAct.remove,
    );
    expect(
      job.text.contains('no longer get notes that only this one has'),
      mine && job.act == DeviceAct.leave,
    );
    if (about is! NetworkDevice) return;
    if (mine) {
      // Only a confirmed device removes another one, and it stays.
      if (job.act == DeviceAct.remove) {
        expect(network.sure(person), contains(id));
      }
      return;
    }
    final left = network.own(network.owner[about.id]!)
      ..removeWhere(
        (d) =>
            d == about.id ||
            job.also.entries.any((e) => e.key.id == d && e.value == true),
      );
    expect(
      job.text.contains('is then no longer an admin'),
      network.admins.contains(network.owner[about.id]) &&
          !left.any(network.confirmed.contains),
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
      expect(
        online.admin(person),
        network.admins.contains(person),
        reason: did,
      );
    }
    // Without a device the other person can still be let in or removed.
    await until(
      () =>
          _newest(_view.devices.where((d) => d.active)) &&
          _view.devices.every(
            (d) =>
                d.here == network.here.contains(network.owner[d.id]) &&
                d.admin == network.admins.contains(network.owner[d.id]),
          ),
    );
    expect(_newest(_shown), isTrue, reason: 'as the core has it');
    // Every button is there that the service would take, and no other.
    for (final other in state.people) {
      final acts = network.actsOn(_person(other.id), id);
      expect(state.acts(other), acts);
      for (final device in other.devices) {
        expect(state.acts(device), [
          if (acts.contains(DeviceAct.removePerson) && other.devices.length > 1)
            DeviceAct.remove,
        ]);
      }
    }
    expect(state.me?.admin, network.admins.contains(person));
  }

  Iterable<NetworkDevice> get _shown =>
      state.own.followedBy(state.people.expand((p) => p.devices));

  bool _newest(Iterable<NetworkDevice> shown) =>
      setEquals({for (final d in shown) d.id}, network.active) &&
      shown.every(
        (d) =>
            d.confirmed == network.confirmed.contains(d.id) &&
            d.admin == network.admins.contains(network.owner[d.id]) &&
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
  bool get admin =>
      this == DeviceAct.makeAdmin || this == DeviceAct.removeAdmin;
  bool get yes => this == DeviceAct.yes;
}

void main() {
  property('every device of a person ends confirmed, or is out', (tc) async {
    HttpOverrides.global = null;
    final tmp = await Directory.systemTemp.createTemp('lalia_devices_');
    final network = _Network()..online.role.addAll([1, 2]);
    final computers = <_Computer>[];
    Future<void> join() async => computers.add(
      await _Computer.join('${tmp.path}/${computers.length}', network),
    );
    late final _Computer founder;
    final others = <_Computer>[];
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
      // An admin meets a member and another admin.
      if (tc.draw(booleans())) {
        others.add(await _Computer.join('${tmp.path}/other', network, 2));
      }
      final steps = tc.draw(integers(min: 1, max: 24));
      for (var i = 0; i < steps; i++) {
        final what = tc.draw(
          sampled(const [
            'join', 'join', 'act', 'act', 'act', 'act', 'act', 'answer', //
            'answer', 'answer', 'answer', 'fault', 'fault', 'dismiss', 'later',
            'refresh', 'refresh', 'restart', 'person', 'lost', 'lost',
            'meanwhile', 'meanwhile', 'admin', 'admin', 'admin',
            'demoted', 'demoted',
          ]),
        );
        final computer = tc.draw(sampled([founder, ...computers, ...others]));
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
            final called = founder.state.called(person);
            await join();
            await founder.run(founder.devices.refresh);
            await founder.current();
            final now = founder.state.called(founder.state.person(person.id)!);
            if (network.sure(1).isNotEmpty) {
              expect(now, called, reason: 'a login does not change it');
            }
            expect(
              founder.state.job == null,
              alone || now != called,
              reason: 'it is asked anew only if it would say something else',
            );
            if (founder.state.job == null) {
              await founder.run(
                () => founder.devices.act(DeviceAct.remove, about),
              );
            }
            founder.warns();
          case 'admin'
              when network.sure(1).isNotEmpty && !network.admins.contains(1):
            // Their devices change while the founder reads the question, or
            // between the press and the answer.
            await founder.refresh();
            final person = founder.state.person(SignInService.memberHex(1))!;
            await founder.run(
              () => founder.devices.act(DeviceAct.makeAdmin, person),
            );
            final seen = network.sure(1);
            final first = computers.firstWhere((c) => seen.contains(c.id));
            if (room && tc.draw(booleans())) {
              await join();
              await first.refresh();
              if (tc.draw(booleans())) {
                await first.press(DeviceAct.yes, first.state.questions.first);
              }
            }
            final same = setEquals(network.sure(1), seen);
            if (tc.draw(booleans())) {
              await founder.run(founder.devices.refresh);
              await founder.current();
              expect(
                founder.state.job != null,
                same,
                reason: 'a yes is for the devices that it names',
              );
            }
            if (founder.state.job != null) {
              founder.service.fault = null;
              await founder.run(founder.devices.goOn);
              expect(network.admins.contains(1), same);
              await founder.run(founder.devices.dismiss);
            }
          case 'demoted'
              when network.sure(1).isNotEmpty &&
                  network.here.contains(2) &&
                  !network.admins.contains(2):
            // The role is taken back while the admin reads a question.
            Future<void> founderSets({required bool admin}) async {
              await founder.refresh();
              if (network.admins.contains(1) == admin) return;
              final person = founder.state.person(SignInService.memberHex(1))!;
              await founder.press(
                admin ? DeviceAct.makeAdmin : DeviceAct.removeAdmin,
                person,
              );
            }

            await founderSets(admin: true);
            final sure = network.sure(1);
            final admin = computers.firstWhere((c) => sure.contains(c.id));
            await admin.refresh();
            final other = admin.state.person(SignInService.memberHex(2))!;
            await admin.run(
              () => admin.devices.act(DeviceAct.removePerson, other),
            );
            expect(admin.state.job!.step, DeviceStep.asked);
            await founderSets(admin: false);
            await admin.run(admin.devices.refresh);
            await admin.current();
            expect(admin.state.job, isNull, reason: 'it would be refused');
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
      for (final computer in [founder, ...computers, ...others]) {
        await computer.close();
      }
      await tmp.delete(recursive: true);
    }
  }, testCases: 60);

  testWidgets('the question about a new device can be answered', (t) async {
    // Wider than any of the messages.
    t.view.physicalSize = const Size(1800, 1000);
    t.view.devicePixelRatio = 1;
    addTearDown(t.view.reset);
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
    // A short message too goes over the whole width.
    final bar = find.byType(DevicesBar);
    expect(t.getSize(bar).width, t.getSize(find.byType(LaliaStart)).width);
    await t.tap(find.text('Close'));
    await t.pumpAndSettle();
    await t.tap(find.text('Later'));
    await t.pumpAndSettle();
    expect(find.textContaining('Is this new device yours?'), findsNothing);
  });

  testWidgets('a new device says what to do', (t) async {
    t.view.physicalSize = const Size(320, 480);
    t.view.devicePixelRatio = 1;
    addTearDown(t.view.reset);
    final port = _Screen(fresh: true)..waitingForMarks = true;
    await t.pumpWidget(LaliaStart(port, devices: (_) => port));
    await t.pumpAndSettle();
    expect(find.textContaining('confirm this one: new0'), findsOneWidget);
    expect(find.textContaining('what you’ve read'), findsOneWidget);
    await t.ensureVisible(find.text('Later'));
    await t.pumpAndSettle();
    await t.tap(find.text('Later'));
    await t.pumpAndSettle();
    expect(find.textContaining('no unread counts or notifications'), findsOne);
    await t.ensureVisible(find.text('Your devices'));
    await t.pumpAndSettle();
    await t.tap(find.text('Your devices'));
    await t.pumpAndSettle();
    expect(find.textContaining('ask Bo to remove old0'), findsOneWidget);
    await t.ensureVisible(find.text('Do not use this computer'));
    await t.pumpAndSettle();
    await t.tap(find.text('Do not use this computer'));
    await t.pumpAndSettle();
    port.refused = 'busy';
    await t.ensureVisible(find.text('Take it out'));
    await t.pumpAndSettle();
    await t.tap(find.text('Take it out'));
    await t.pumpAndSettle();
    expect(find.textContaining('refused this (busy)'), findsOneWidget);
  });

  testWidgets('a removed person is told while the app runs', (t) async {
    final port = _Screen();
    await t.pumpWidget(LaliaStart(port, devices: (_) => port));
    await t.pumpAndSettle();
    final said = find.textContaining('You were removed from this network.');
    expect(said, findsNothing);
    // The others leave whoever was removed.
    port
      ..gone = 'person_removed'
      ..show(online: false);
    await t.pumpAndSettle();
    expect(said, findsOneWidget);
    expect(find.text('Sign in again'), findsOneWidget);
    expect(port.asked, [null, null]);
  });

  testWidgets('the founder makes an admin, who hears when it is over', (
    t,
  ) async {
    t.view.physicalSize = const Size(1400, 1400);
    t.view.devicePixelRatio = 1;
    addTearDown(t.view.reset);
    final boss = _Screen(boss: true);
    await t.pumpWidget(LaliaStart(boss, devices: (_) => boss));
    await t.pumpAndSettle();
    await t.tap(find.bySemanticsIdentifier('members'));
    await t.pumpAndSettle();
    expect(find.textContaining('Made this network'), findsOneWidget);
    await t.tap(find.textContaining('\u2068Al\u2069'));
    await t.pumpAndSettle();
    await t.ensureVisible(find.text('Make admin'));
    await t.pumpAndSettle();
    await t.tap(find.text('Make admin'));
    await t.pumpAndSettle();
    expect(
      find.textContaining('Their confirmed device is old0. Ask them first'),
      findsOneWidget,
    );
    await t.tap(find.text('Make admin').first);
    await t.pumpAndSettle();
    expect(boss.asked, [null, DeviceAct.makeAdmin]);
    expect(find.text('Al is an admin.'), findsOneWidget);
    boss
      ..admin = true
      ..show(online: true);
    await t.pumpAndSettle();
    expect(find.textContaining('Admin'), findsOneWidget);
    expect(find.text('Remove as admin'), findsOneWidget);

    final port = _Screen()..admin = true;
    await t.pumpWidget(
      LaliaStart(key: const ValueKey('Al'), port, devices: (_) => port),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('Later'));
    await t.pumpAndSettle();
    const over = 'You are no longer an admin.';
    expect(find.text(over), findsNothing);
    port
      ..admin = false
      ..show(online: true);
    await t.pumpAndSettle();
    expect(find.text(over), findsOneWidget);
    port.show(online: true);
    await t.pumpAndSettle();
    expect(find.text(over), findsOneWidget);
    await t.tap(find.text('Close'));
    await t.pumpAndSettle();
    expect(find.text(over), findsNothing);
  });

  testWidgets('a person removed while offline is told when they are back', (
    t,
  ) async {
    final port = _Screen();
    await t.pumpWidget(LaliaStart(port, devices: (_) => port));
    await t.pumpAndSettle();
    port.show(online: false);
    await t.pumpAndSettle();
    final said = find.textContaining('You were removed from this network.');
    // Nobody lets them in again, so they stay offline. The relays refuse them.
    port.gone = 'person_removed';
    port.show(online: false);
    await t.pumpAndSettle();
    expect(said, findsNothing);
    port.silent = true;
    port.show(online: false, relayRefusals: 1);
    await t.pumpAndSettle();
    expect(said, findsNothing);
    expect(port.asked, [null, null, null]);
    // Asked again when a relay refuses again, not whenever something shows.
    port.silent = false;
    port.show(online: false, relayRefusals: 1);
    await t.pumpAndSettle();
    expect(port.asked, [null, null, null]);
    port.show(online: false, relayRefusals: 2);
    await t.pumpAndSettle();
    expect(said, findsOneWidget);
    // After an answer no more, however often the relays refuse.
    port.show(online: false, relayRefusals: 3);
    await t.pumpAndSettle();
    expect(port.asked, [null, null, null, null]);
    // Until one of them has admitted the device in between.
    port.show(online: false);
    port.show(online: false, relayRefusals: 1);
    await t.pumpAndSettle();
    expect(port.asked, [null, null, null, null, null]);
  });

  test('only the current accepted read hands a release to the app', () async {
    final port = _Screen();
    final seen = <String>[];
    final devices = Devices(
      port,
      looking: (now) => seen.add(now ? 'looking' : 'done'),
      noRelease: (reached) => seen.add(reached ? 'nothing' : 'offline'),
      offered: (bytes) => seen.add('release ${bytes.single}'),
      removed: () => seen.add('removed'),
    );
    final good = {'roster': 'Ag==', 'release': 'Aw==', 'pass': 'private'};
    port.replies.addAll([
      {...good, 'refused': 'stale', 'release': 'BA=='},
      good,
      {...good, 'release': '%%%'},
      {'roster': 'Ag=='},
      {...good, 'refused': false},
      {...good, 'refused': 'device_removed'},
    ]);
    for (var i = 0; i < 5; i++) {
      devices.refresh();
      await devices.ended;
    }
    port.silent = true;
    devices.refresh();
    await devices.ended;
    port.silent = false;
    port.replies.add(good);
    port.hold = Completer();
    port.decided = Completer();
    devices.refresh();
    await port.decided!.future;
    final ended = devices.close();
    port.hold!.complete();
    await ended;
    expect(port.taken, [2, 2, 2, 2, 2, 2]);
    expect(seen, [
      'looking',
      'release 3',
      'done',
      'looking',
      'nothing',
      'done',
      'looking',
      'nothing',
      'done',
      'looking',
      'offline',
      'done',
      'looking',
      'removed',
      'done',
      'looking',
      'offline',
      'done',
      'looking',
      'done',
    ]);
  });

  test('a refusal while something else runs is asked about later', () async {
    final port = _Screen();
    final devices = Devices(port);
    void show(int refusals) => devices.show(
      port.view.devices,
      port.view.localEndpoint,
      online: true,
      relayRefusals: refusals,
    );
    show(0);
    await devices.ended;
    port.hold = Completer();
    devices.act(DeviceAct.yes, devices.state.value.questions.single);
    show(1);
    expect(devices.state.value.job!.step, DeviceStep.running);
    port.hold!.complete();
    await devices.ended;
    expect(port.asked, [null, DeviceAct.yes]);
    port.gone = 'person_removed';
    show(2);
    await devices.ended;
    expect(port.asked, [null, DeviceAct.yes, null]);
    expect(devices.state.value.gone, startsWith('You were removed'));
  });

  test('an answer from before the first refusal does not count', () async {
    final port = _Screen()..hold = Completer();
    final devices = Devices(port);
    void show(int refusals) => devices.show(
      port.view.devices,
      port.view.localEndpoint,
      online: true,
      relayRefusals: refusals,
    );
    port.decided = Completer();
    show(0);
    await port.decided!.future;
    // The service has decided its answer, and then the device is removed. The
    // question for that gets no answer.
    port
      ..gone = 'person_removed'
      ..silent = true;
    show(1);
    port.hold!.complete();
    await devices.ended;
    expect((devices.state.value.gone, port.asked.length), (null, 2));
    port.silent = false;
    show(2);
    await devices.ended;
    expect(devices.state.value.gone, startsWith('You were removed'));
    show(3);
    await devices.ended;
    expect(port.asked, [null, null, null]);
  });

  testWidgets('confirmation can precede the read marks', (t) async {
    t.view.physicalSize = const Size(320, 480);
    t.view.devicePixelRatio = 1;
    addTearDown(t.view.reset);
    final port = _Screen(fresh: true)
      ..waitingForMarks = true
      ..firstSync = [12, 41, false];
    await t.pumpWidget(LaliaStart(port, devices: (_) => port));
    await t.pumpAndSettle();
    expect(find.textContaining('what you’ve read'), findsOneWidget);
    expect(find.textContaining('Getting your messages'), findsNothing);
    port
      ..confirmed = true
      ..firstSync = [12, 41, true]
      ..show(online: false);
    await t.pumpAndSettle();
    final waiting = find.text(
      'Waiting for your other device. Until then there are no unread counts '
      'or notifications here.',
    );
    expect(waiting, findsOneWidget);
    final offline = find.text(
      'Waiting for another computer: 12 of 41 channels',
    );
    expect(offline, findsNothing);
    expect(t.getRect(waiting).right, lessThanOrEqualTo(320));
    expect(find.text('Your devices').hitTestable(), findsOneWidget);
    port.waitingForMarks = false;
    port.show(online: false);
    await t.pumpAndSettle();
    expect(waiting, findsNothing);
    expect(t.getRect(offline).right, lessThanOrEqualTo(320));
    // Another device connects but cannot supply any remaining channel.
    port.show(online: true);
    await t.pumpAndSettle();
    expect(offline, findsOneWidget);
    port
      ..firstSync = [12, 41, false]
      ..show(online: true);
    await t.pumpAndSettle();
    final progress = find.text('Getting your messages: 12 of 41 channels');
    expect(t.getRect(progress).right, lessThanOrEqualTo(320));
    expect(offline, findsNothing);
    port.firstSync = null;
    port.show(online: true);
    await t.pumpAndSettle();
    expect(progress, findsNothing);
    expect(t.getRect(find.byType(Shell)), Offset.zero & const Size(320, 480));
  });

  testWidgets('Later hides only channel progress until restart', (t) async {
    final port = _Screen()
      ..confirmed = true
      ..firstSync = [40, 41, true];
    final progress = find.text(
      'Waiting for another computer: 40 of 41 channels',
    );
    await t.pumpWidget(LaliaStart(port, devices: (_) => port));
    await t.pumpAndSettle();
    expect(progress, findsOneWidget);
    await t.tap(find.text('Later'));
    await t.pumpAndSettle();
    expect(progress, findsNothing);
    port
      ..waitingForMarks = true
      ..show(online: true);
    await t.pumpAndSettle();
    expect(
      find.textContaining('Waiting for your other device'),
      findsOneWidget,
    );
    port
      ..confirmed = false
      ..show(online: true);
    await t.pumpAndSettle();
    expect(find.textContaining('Is this new device yours?'), findsOneWidget);
    port
      ..confirmed = true
      ..waitingForMarks = false
      ..show(online: true);
    await t.pumpAndSettle();
    expect(progress, findsNothing);
    await t.pumpWidget(
      LaliaStart(key: const ValueKey('restart'), port, devices: (_) => port),
    );
    await t.pumpAndSettle();
    expect(progress, findsOneWidget);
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

  for (final fresh in [true, false]) {
    testWidgets('a low window with large text reaches every button of a notice '
        'and its chats (${fresh ? 'new device' : 'question'})', (t) async {
      const window = Size(360, 640);
      t.view.physicalSize = window;
      t.view.devicePixelRatio = 1;
      t.platformDispatcher.textScaleFactorTestValue = 2;
      addTearDown(t.view.reset);
      addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
      final port = _Screen(fresh: fresh);
      await t.pumpWidget(LaliaStart(port, devices: (_) => port));
      await t.pumpAndSettle();
      expect(
        t.getRect(find.byType(Shell)).height,
        greaterThanOrEqualTo(window.height / 2),
      );
      final buttons = find.descendant(
        of: find.byType(DevicesBar),
        matching: find.byWidgetPredicate((w) => w is ButtonStyleButton),
      );
      expect(buttons, findsAtLeast(2));
      final bar = find.ancestor(
        of: find.byType(DevicesBar),
        matching: find.byWidgetPredicate(
          (w) => w is Scrollbar && w.thumbVisibility == true,
        ),
      );
      expect(bar, findsOneWidget);
      for (var i = 0; i < buttons.evaluate().length; i++) {
        await t.ensureVisible(buttons.at(i));
        await t.pumpAndSettle();
        expect(buttons.at(i).hitTestable(), findsOneWidget);
      }
      await t.ensureVisible(find.text('Later'));
      await t.pumpAndSettle();
      await t.tap(find.text('Later'));
      await t.pumpAndSettle();
      // Without a notice the chats have the whole window.
      expect(t.getRect(find.byType(Shell)), Offset.zero & window);
    });
  }

  testWidgets('a new device promises nothing about private chats', (t) async {
    // Narrow, with text at 200 %.
    t.view.physicalSize = const Size(320, 1280);
    t.view.devicePixelRatio = 1;
    t.platformDispatcher.textScaleFactorTestValue = 2;
    addTearDown(t.view.reset);
    addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
    final port = _Screen(fresh: true);
    await t.pumpWidget(LaliaStart(port, devices: (_) => port));
    await t.pumpAndSettle();
    await t.ensureVisible(find.text('Your devices'));
    await t.pumpAndSettle();
    await t.tap(find.text('Your devices'));
    await t.pumpAndSettle();
    // No screen asks the other person yet.
    expect(find.textContaining('says yes'), findsNothing);
    final said = find.textContaining(
      'private chats from before cannot be opened here yet. A later version '
      'of Lalia can ask the other person.',
    );
    await t.ensureVisible(said);
    await t.pumpAndSettle();
    final place = t.getRect(said);
    expect(place.left, greaterThanOrEqualTo(0));
    expect(place.right, lessThanOrEqualTo(320));
    // Its last line can be reached too.
    await Scrollable.ensureVisible(t.element(said), alignment: 1);
    await t.pumpAndSettle();
    expect(t.getRect(said).bottom, lessThanOrEqualTo(1280));
  });

  testWidgets('the founder removes a device and lets somebody in', (t) async {
    t.view.physicalSize = const Size(1400, 1400);
    t.view.devicePixelRatio = 1;
    addTearDown(t.view.reset);
    final port = _Screen(boss: true)..house = false;
    await t.pumpWidget(LaliaStart(port, devices: (_) => port));
    await t.pumpAndSettle();
    await t.tap(find.bySemanticsIdentifier('members'));
    await t.pumpAndSettle();
    final retention = find.text(
      'Keeps files people send, even after the message is deleted.',
    );
    expect(retention, findsNothing);
    // A declaration alone refreshes Members without another roster read.
    port
      ..house = true
      ..show(online: true);
    await t.pumpAndSettle();
    expect(retention, findsOneWidget);
    expect(port.asked, [null]);
    // The service refreshes on each connection change. The last direct
    // declaration stays visible through both changes.
    port.show(online: false);
    await t.pumpAndSettle();
    expect(retention, findsOneWidget);
    expect(port.asked, [null, null]);
    port.show(online: true);
    await t.pumpAndSettle();
    expect(retention, findsOneWidget);
    expect(port.asked, [null, null, null]);
    t.view.physicalSize = const Size(320, 1400);
    await t.pumpAndSettle();
    expect(t.getRect(retention).right, lessThanOrEqualTo(320));
    t.view.physicalSize = const Size(1400, 1400);
    port
      ..house = false
      ..show(online: true);
    await t.pumpAndSettle();
    expect(retention, findsNothing);
    await t.tap(find.textContaining('\u2068Al\u2069'));
    await t.pumpAndSettle();
    expect(find.text('old0 · Confirmed'), findsOneWidget);
    expect(find.text('new0 · Not confirmed'), findsOneWidget);
    // Also in a narrow window none of the buttons is close to another one.
    for (final width in [1400.0, 420.0]) {
      t.view.physicalSize = Size(width, 1400);
      await t.pumpAndSettle();
      final buttons = [
        for (final e in find.byType(OutlinedButton).evaluate())
          t.getRect(find.byElementPredicate((other) => other == e)),
      ];
      expect(buttons.length, greaterThanOrEqualTo(4));
      for (final (i, one) in buttons.indexed) {
        for (final other in buttons.skip(i + 1)) {
          expect(one.inflate(15).overlaps(other), isFalse, reason: '$width');
        }
      }
    }
    t.view.physicalSize = const Size(1400, 1400);
    await t.pumpAndSettle();
    // One beside each device. The person has a button with other words.
    await t.ensureVisible(find.text('Remove').first);
    await t.pumpAndSettle();
    await t.tap(find.text('Remove').first);
    await t.pumpAndSettle();
    expect(
      find.textContaining('new0 is then their only device and becomes the '),
      findsOneWidget,
    );
    expect(port.asked, [null, null, null]);
    await t.tap(find.text('Remove').last);
    await t.pumpAndSettle();
    expect(port.asked, [null, null, null, DeviceAct.remove]);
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
  bool waitingForMarks = false;
  List<Object>? firstSync;
  bool confirmed = false;

  /// Whether the network names no first devices.
  final bool old;

  /// Whether this is the computer of the founder.
  final bool boss;

  /// Whether Al is an admin.
  bool admin = false;
  bool? house;
  final List<DeviceAct?> asked = [];
  final replies = <Map<String, Object?>>[];
  final taken = <int>[];
  String? refused;

  /// What the service says to whoever asks for the newest roster.
  String? gone;
  late MultiStreamController<Snapshot> _out;
  int _rev = 0;

  void show({required bool online, int relayRefusals = 0}) =>
      _out.add(_snapshot(online, relayRefusals));

  Snapshot get view => _snapshot(true, 0);

  /// Whether the service gives no answer.
  bool silent = false;

  /// The answer to an action or a question waits for this.
  Completer<void>? hold;

  /// Completes when the service knows its answer, which may still be held.
  Completer<void>? decided;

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
    keepsFiles: member == 'House' && house == true,
    here: here,
    confirmed: confirmed,
    name: member,
    founder: member == 'Bo',
    manages: member == 'Bo',
    admin: member == 'Al' && admin,
    adminSettable: boss && here && member == 'Al',
    removable: boss && here && member != 'Bo',
  );

  /// It goes on, because a core whose stream ends has stopped.
  @override
  Stream<Snapshot> get snapshots => Stream.multi((out) {
    _out = out;
    show(online: true);
  });

  Snapshot _snapshot(bool online, int relayRefusals) => Snapshot(
    rev: ++_rev,
    online: online,
    extensions: {
      'relay_refusals': relayRefusals,
      'waiting_for_marks': waitingForMarks,
      'first_sync': ?firstSync,
    },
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
      if (house != null) _device('keep', 'House', true),
      _device('old0', 'Al', !old),
      if (!old) _device('new0', 'Al', confirmed),
      _device('boss', 'Bo', !old),
      if (boss) _device('gone', 'Cy', false, here: false),
    ],
    networkMembers: {
      if (house != null) _hex('keep'): 'House',
      _hex('boss'): 'Bo',
      _hex('old0'): 'Al',
      _hex('new0'): 'Al',
    },
    networkNames: {
      if (house != null)
        _hex('keep'): NetworkName.fromJson({'self_name': 'House'}),
      for (final (id, name) in const [
        ('boss', 'Bo'),
        ('old0', 'Al'),
        ('new0', 'Al'),
      ])
        _hex(id): NetworkName.fromJson({'self_name': name}),
    },
  );

  @override
  Future<({Uint8List? request, String? refused})> ask(NetworkAsk ask) async {
    asked.add(ask.act);
    if (silent) throw const Unanswered('synthetic: no answer.');
    final word = ask.act == null ? gone : refused;
    if (decided case final d? when !d.isCompleted) d.complete();
    await hold?.future;
    return (request: replies.isEmpty ? null : Uint8List(1), refused: word);
  }

  @override
  Future<Map<String, Object?>> post(
    String what,
    Map<String, String> body,
  ) async => replies.removeAt(0);

  @override
  Future<void> take(Uint8List roster) async => taken.add(roster.single);

  @override
  void abort() {}

  @override
  void send(Command command, int seq) {}

  @override
  Future<void> close() async {}
}
