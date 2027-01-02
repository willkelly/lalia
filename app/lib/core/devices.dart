import 'dart:async';

import 'package:flutter/foundation.dart';

import 'service.dart';

/// What a person can do something about: a device, or a person.
@immutable
sealed class NetworkTarget {
  const NetworkTarget();
  String get id;
}

/// A device in the network, as the newest roster on this computer has it.
class NetworkDevice extends NetworkTarget {
  const NetworkDevice({
    required this.id,
    required this.code,
    required this.member,
    required this.active,
    required this.confirmed,
    this.approvedBy,
    this.name,
    this.founder = false,
    this.manages = false,
    this.here = true,
    this.keepsFiles = false,
    this.admin = false,
    this.removable = false,
    this.adminSettable = false,
  });

  @override
  final String id;

  /// What a person compares on both screens.
  final String code;
  final String member;
  final bool active;

  /// The first device of the person, or one that a confirmed one approved.
  /// Every other one came by login only.
  final bool confirmed;
  final String? approvedBy;

  /// The person's name, and whether they made this network.
  final String? name;
  final bool founder;

  /// May change channels and members.
  final bool manages;

  /// The person is in the network, is an admin, and this computer may remove
  /// them, or make them an admin or a member again. The core knows the rules.
  final bool here;
  final bool keepsFiles;
  final bool admin;
  final bool removable;
  final bool adminSettable;

  @override
  bool operator ==(Object other) =>
      other is NetworkDevice &&
      other.id == id &&
      other.member == member &&
      other.active == active &&
      other.confirmed == confirmed &&
      other.approvedBy == approvedBy &&
      other.name == name &&
      other.founder == founder &&
      other.manages == manages &&
      other.here == here &&
      other.keepsFiles == keepsFiles &&
      other.admin == admin &&
      other.removable == removable &&
      other.adminSettable == adminSettable;

  @override
  int get hashCode => Object.hash(
    id,
    member,
    active,
    confirmed,
    approvedBy,
    name,
    founder,
    manages,
    here,
    keepsFiles,
    admin,
    removable,
    adminSettable,
  );
}

/// Somebody else in the network, or somebody who was removed.
class NetworkPerson extends NetworkTarget {
  NetworkPerson(List<NetworkDevice> all)
    : _any = all.first,
      devices = [
        for (final d in all)
          if (d.active) d,
      ];

  final NetworkDevice _any;

  /// The active ones.
  final List<NetworkDevice> devices;

  @override
  String get id => _any.member;
  String get name => _any.name ?? _any.code;

  /// Of a confirmed device if there is one: a login that nobody has confirmed
  /// must not change what tells two people of the same name apart.
  String get code =>
      (confirmed.firstOrNull ?? devices.firstOrNull ?? _any).code;
  bool get here => _any.here;
  bool get founder => _any.founder;
  bool get admin => _any.admin;
  bool get removable => _any.removable;
  bool get adminSettable => _any.adminSettable;

  Iterable<NetworkDevice> get confirmed => devices.where((d) => d.confirmed);

  @override
  bool operator ==(Object other) =>
      other is NetworkPerson &&
      other._any == _any &&
      listEquals(other.devices, devices);

  @override
  int get hashCode => Object.hash(_any, Object.hashAll(devices));
}

/// What a person can do with a device, or with another person. The tables with
/// the faults are in `doc/design/membership.md`, "A second device" and "The
/// members".
enum DeviceAct {
  yes(
    'Yes, the codes are the same',
    running: 'Confirming…',
    unknown: 'Lalia cannot tell yet whether it is confirmed.',
  ),
  notMine(
    'Not mine',
    question:
        'Remove this device? Somebody has signed in with your Discord '
        'account. Change your Discord password too, or they can sign in '
        'again.',
    confirm: 'Remove',
    running: 'Removing…',
    unknown:
        'Lalia cannot tell yet whether it is removed. Private chats stay '
        'closed to it.',
  ),
  remove(
    'Remove',
    question:
        'Remove this device? It cannot read or write here any more. What is '
        'saved on it stays there.',
    confirm: 'Remove',
    running: 'Removing…',
    unknown: 'Lalia cannot tell yet whether it is removed.',
  ),
  leave(
    'Do not use this computer',
    question:
        'This takes this computer out of the network. What is saved here '
        'stays.',
    confirm: 'Take it out',
    running: 'Taking it out…',
    unknown: 'Lalia cannot tell yet whether this computer is out.',
  ),
  removePerson(
    'Remove from this network',
    question:
        'Remove this person? All their devices are out at once. What they '
        'wrote stays, and what is saved on their devices stays there. If they '
        'are let in again, they sign in once more, and private chats and '
        'settings start afresh there.',
    confirm: 'Remove',
    running: 'Removing…',
    unknown: 'Lalia cannot tell yet whether this person is removed.',
  ),
  letIn(
    'Let in again',
    question:
        'Let this person in again? They will be in every channel, also the '
        'new ones, and have to sign in once more. They can do that if they '
        'still have the role on Discord. They come back as a member, also if '
        'they were an admin.',
    confirm: 'Let in again',
    running: 'Letting in…',
    unknown: 'Lalia cannot tell yet whether this person is in again.',
  ),
  makeAdmin(
    'Make admin',
    question:
        'Make them an admin? They can then manage channels, and remove '
        'members or let them in again. They cannot remove you or other '
        'admins. You can undo this at any time.',
    confirm: 'Make admin',
    running: 'Making them an admin…',
    unknown: 'Lalia cannot tell yet whether this person is an admin.',
  ),
  removeAdmin(
    'Remove as admin',
    question:
        'Remove them as admin? They are then a member like the others. The '
        'channels and names that they changed stay.',
    confirm: 'Remove as admin',
    running: 'Removing them as admin…',
    unknown: 'Lalia cannot tell yet whether this person is still an admin.',
  );

  const DeviceAct(
    this.label, {
    this.question,
    this.confirm,
    required this.running,
    required this.unknown,
  });

  final String label;

  /// Asked before it is done.
  final String? question;
  final String? confirm;
  final String running;

  /// Said when no answer came. All of these can be asked again.
  final String unknown;
}

enum DeviceStep {
  /// The question of the act is open.
  asked,
  running,

  /// No answer. The person can try again.
  stopped,

  /// It is done, or refused for good.
  over,
}

@immutable
class DeviceJob {
  const DeviceJob(
    this.act,
    this.about,
    this.step,
    this.text, {
    this.also = const {},
  });

  final DeviceAct act;
  final NetworkTarget about;
  final DeviceStep step;
  final String text;

  /// Devices that the removed one had confirmed: whether they go too. Null
  /// until the person has chosen.
  final Map<NetworkDevice, bool?> also;

  bool get chosen => !also.containsValue(null);
}

@immutable
class DevicesState {
  const DevicesState({
    this.own = const [],
    this.me,
    this.people = const [],
    this.managers = const [],
    this.later = const {},
    this.job,
    this.gone,
  });

  /// The active devices of the person, this one first.
  final List<NetworkDevice> own;
  final NetworkDevice? me;

  /// Everybody else, also who was removed.
  final List<NetworkPerson> people;

  /// The names of the others who can remove a device of somebody else.
  final List<String> managers;

  /// Notices that the person has put off until the next start.
  final Set<String> later;
  static const _channels = 'first-sync';
  final DeviceJob? job;

  /// The service no longer knows this device: why.
  final String? gone;

  /// New devices that this one can confirm.
  Iterable<NetworkDevice> get questions =>
      me?.confirmed ?? false ? own.where((d) => !d.confirmed) : const [];

  bool get anyConfirmed => own.any((d) => d.confirmed);

  NetworkPerson? person(String id) =>
      people.where((p) => p.id == id).firstOrNull;

  /// The devices of whoever has this one.
  List<NetworkDevice> _beside(NetworkDevice device) =>
      device.member == me?.member
      ? own
      : person(device.member)?.devices ?? const [];

  /// Whether this is still as it was when a question about it was asked.
  bool _has(NetworkTarget about) => switch (about) {
    NetworkDevice() => _beside(about).contains(about),
    NetworkPerson() => person(about.id)?.here == about.here,
  };

  /// The name, with a code if there are two of that name.
  String called(NetworkTarget about) => switch (about) {
    NetworkDevice(:final code) => code,
    NetworkPerson(:final name, :final code) =>
      people.where((p) => p.name == name).length > 1 ? '$name ($code)' : name,
  };

  /// What the person has to know before this is done.
  String _question(
    DeviceAct act,
    NetworkTarget about,
    Map<NetworkDevice, bool?> also,
  ) {
    final question = act.question ?? '';
    if (about case NetworkPerson(
      admin: true,
    ) when act == DeviceAct.removePerson) {
      return '$question They are an admin. If they are let in again, they come '
          'back as a member, and only the person who made this network can '
          'make them an admin again.';
    }
    if (about case NetworkPerson(
      :final confirmed,
    ) when act == DeviceAct.makeAdmin) {
      final codes = [for (final d in confirmed) d.code]..sort();
      final are = codes.length > 1 ? 'devices are' : 'device is';
      return '$question Their confirmed $are ${codes.join(', ')}. Ask them '
          'first, outside Lalia: somebody else could have signed in with '
          'their Discord account.';
    }
    if (about is! NetworkDevice) return question;
    if (about.member == me?.member) {
      return [
        question,
        // Nobody can know whether the others have fetched everything.
        if (act == DeviceAct.remove)
          'Notes that only that device has may be lost. If you still have it, '
              'open Lalia on it first, so that this one can fetch them.',
        // Only a device by login has this button, so there are others.
        if (act == DeviceAct.leave)
          'Your other devices no longer get notes that only this one has.',
      ].join(' ');
    }
    final who = person(about.member)!;
    final left = who.devices.where((d) => d != about && also[d] != true);
    return [
      if (who.admin && !left.any((d) => d.confirmed))
        '${called(who)} is then no longer an admin.',
      'This is a device of ${called(who)}.',
      question,
      if (left.isNotEmpty && !left.any((d) => d.confirmed))
        left.length > 1
            ? 'None of their devices is confirmed then. They have to choose '
                  'one.'
            : '${left.single.code} is then their only device and becomes the '
                  'confirmed one: new private chats open on it. Remove this '
                  'one only if they told you that it is lost. Somebody else '
                  'could have signed in with their Discord account.',
    ].join(' ');
  }

  List<DeviceAct> acts(NetworkTarget about) => switch (about) {
    NetworkPerson(here: true) => [
      if (about.adminSettable)
        about.admin ? DeviceAct.removeAdmin : DeviceAct.makeAdmin,
      if (about.removable) DeviceAct.removePerson,
    ],
    NetworkPerson() => [if (me?.manages ?? false) DeviceAct.letIn],
    NetworkDevice() => _deviceActs(about),
  };

  List<DeviceAct> _deviceActs(NetworkDevice device) => switch (me) {
    null => const [],
    // Without the only device a person could sign in again at once.
    final me when device.member != me.member => [
      if (device.removable && _beside(device).length > 1) DeviceAct.remove,
    ],
    final me when device == me => me.confirmed ? const [] : [DeviceAct.leave],
    final me when !me.confirmed => const [],
    _ when device.confirmed => const [DeviceAct.remove],
    _ => const [DeviceAct.yes, DeviceAct.notMine],
  };

  /// Said in a network from before the first devices were written down: only
  /// there the one device of a person is not confirmed.
  String? get _old => me?.confirmed == false && own.length == 1
      ? 'This network was made by an earlier version of Lalia. Its members '
            "and channels can't be changed right now."
      : null;

  /// What helps a person whose confirmed device is gone, on a new one.
  String? get lost {
    final me = this.me;
    if (me == null || me.confirmed) return null;
    if (_old case final old?) return old;
    final gone = own.where((d) => d.confirmed);
    if (gone.isEmpty) {
      return 'None of your devices is confirmed. Keep one of these: '
          '${own.map((d) => d == me ? '${d.code} (this one)' : d.code).join(', ')}. '
          'Take the others out, each on its own screen. The last one is '
          'then confirmed by itself.';
    }
    final codes = gone.map((d) => d.code).join(' or ');
    final way = me.founder
        ? 'remove it at the service, in the folder “cloudflare”: '
              '${gone.map((d) => 'node founder.mjs --remove ${d.code}').join('; ')}. '
              'Until then this device cannot manage the network.'
        : managers.isEmpty
        ? 'ask the person who made this network to remove $codes.'
        : 'ask ${managers.join(' or ')} to remove $codes.';
    return 'If your other device is gone, $way Without it, private chats from '
        'before cannot be opened here yet. A later version of Lalia can ask '
        'the other person. Your earlier settings cannot be recovered. You can '
        'write in channels and start new settings now.';
  }

  static const _quiet =
      'Until then there are no unread counts or '
      'notifications here.';

  /// The effect of a missing read history stays visible after Later. The
  /// button beside it still opens the instructions for a lost device.
  String? readNotice(bool waiting) {
    final me = this.me;
    if (!waiting || me == null || gone != null) return null;
    if (me.confirmed) return 'Waiting for your other device. $_quiet';
    return anyConfirmed
        ? 'Confirm this device to see what you’ve read. $_quiet'
        : 'Choose which device you keep. $_quiet';
  }

  String? channelNotice((int, int, bool)? progress) {
    if (progress == null || later.contains(_channels)) return null;
    final (done, total, waiting) = progress;
    final what = waiting
        ? 'Waiting for another computer'
        : 'Getting your messages';
    return '$what: $done of $total '
        '${total == 1 ? 'channel' : 'channels'}';
  }

  /// The question that stands above the chats, or nothing.
  String? get notice {
    final me = this.me;
    if (me == null || gone != null) return null;
    if (questions.where((d) => !later.contains(d.id)).firstOrNull
        case final device?) {
      return 'Is this new device yours? Open Lalia on it: it shows the same '
          'code, ${device.code}.';
    }
    if (me.confirmed || later.contains(me.id)) return null;
    if (_old case final old?) return old;
    return anyConfirmed
        ? 'Open Lalia on your other device and confirm this one: ${me.code}. '
              'Then you can see your private chats, earlier settings and '
              'what you’ve read.'
        : 'None of your devices is confirmed. Choose which one you keep.';
  }

  DevicesState _with({
    Set<String>? later,
    DeviceJob? Function()? job,
    String? Function()? gone,
  }) => DevicesState(
    own: own,
    me: me,
    people: people,
    managers: managers,
    later: later ?? this.later,
    job: job == null ? this.job : job(),
    gone: gone == null ? this.gone : gone(),
  );
}

/// What the network is asked. Absent [target] asks for the newest roster.
/// [seen] are the confirmed devices that the question showed, for whoever is
/// to be an admin: the yes is only for them.
typedef NetworkAsk = ({DeviceAct? act, String? target, List<String> seen});

/// Everything that this needs from outside.
abstract interface class DevicesPort implements ServicePort {
  Future<Asked> ask(NetworkAsk ask);
  Future<void> take(Uint8List roster);
}

String _refusal(DeviceAct act, String word, String called) => switch (word) {
  'removed_already' when _aboutAdmin(act) =>
    '$called was removed from this network.',
  'no_confirmed_device' => '$called has no confirmed device yet.',
  'other_devices' =>
    'The devices of $called have changed. Ask them again, outside Lalia.',
  'removed_already' => 'This device was removed already.',
  'device_removed' || 'device_unknown' when act == DeviceAct.yes =>
    'This device was removed from the network, so it cannot confirm another.',
  'not_allowed' when _aboutAdmin(act) =>
    'Only the person who made this network can do this.',
  'not_allowed' =>
    'Only the person who made this network and its admins can do this, and '
        'only the first of them can remove an admin.',
  _ => askerRefused(word) ?? unknownRefusal(word),
};

bool _aboutAdmin(DeviceAct act) =>
    act == DeviceAct.makeAdmin || act == DeviceAct.removeAdmin;

String? _gone(String? word) => switch (word) {
  'device_removed' || 'device_unknown' =>
    'This device was removed from the network. What is saved here stays.',
  'person_removed' =>
    'You were removed from this network. What is saved here stays. If that '
        'was a mistake, ask to be let in again.',
  _ => null,
};

/// The own devices of a person, and the other people. One thing at a time, and
/// no clock: a wait
/// ends by an answer, an error, or the person.
class Devices {
  Devices(
    this._port, {
    this.offered,
    this.removed,
    this.looking,
    this.noRelease,
  });

  final DevicesPort _port;
  final void Function(Uint8List release)? offered;
  final VoidCallback? removed;
  final void Function(bool now)? looking;
  final void Function(bool reached)? noRelease;
  final state = ValueNotifier(const DevicesState());
  int _run = 0;
  bool _online = false;
  int _relayRefusals = 0;

  /// The service has answered since the relays began to refuse this device.
  /// A refusal while a question runs asks it anew, so no older answer counts.
  bool _told = false;
  bool _started = false;
  Future<void> _ended = Future.value();

  /// When nothing runs any more.
  @visibleForTesting
  Future<void> get ended => _ended;

  Future<void> close() {
    _run++;
    _port.abort();
    return _ended;
  }

  /// What the newest roster on this computer says.
  void show(
    List<NetworkDevice> all,
    String? local, {
    required bool online,
    required int relayRefusals,
  }) {
    final me = all.where((d) => d.id == local && d.active).firstOrNull;
    final own = [
      ?me,
      for (final d in all)
        if (me != null && d.active && d.member == me.member && d != me) d,
    ];
    final others = <String, List<NetworkDevice>>{};
    for (final d in all) {
      if (d.member != me?.member) (others[d.member] ??= []).add(d);
    }
    final people = [for (final devices in others.values) NetworkPerson(devices)]
      ..sort((a, b) => '${a.name}\n${a.id}'.compareTo('${b.name}\n${b.id}'));
    final managers = {
      for (final d in all)
        if (d.active && d.manages && d.member != me?.member) ?d.name,
    }.toList()..sort();
    final now = state.value;
    if (!listEquals(own, now.own) ||
        me != now.me ||
        !listEquals(people, now.people) ||
        !listEquals(managers, now.managers)) {
      final next = DevicesState(
        own: own,
        me: me,
        people: people,
        managers: managers,
        later: now.later,
        job: now.job,
        gone: now.gone,
      );
      state.value = _stillAsked(next) ? next : next._with(job: () => null);
    }
    // Once at the start, then whenever the connection comes or goes. The
    // others leave a removed device, so it would never come back there. Was
    // it offline then, the relays refuse it once it is back, and each time
    // that they try it again, until the service has said why.
    final begins = !_started && all.isNotEmpty;
    _started = _started || begins;
    final came = online != _online;
    if (relayRefusals == 0) _told = false;
    final refused = relayRefusals > 0 && relayRefusals != _relayRefusals;
    _online = online;
    _relayRefusals = relayRefusals;
    if (begins || _started && (came || refused && !_told)) refresh();
  }

  /// A question stays open only while it can still be asked, in these words.
  bool _stillAsked(DevicesState now) {
    final job = now.job;
    if (job?.step != DeviceStep.asked) return true;
    final DeviceJob(:act, :about, :also) = job!;
    final same = about is NetworkPerson ? now.person(about.id) : about;
    return same != null &&
        now._has(about) &&
        now.acts(same).contains(act) &&
        setEquals(also.keys.toSet(), _confirmedBy(now, act, about).toSet()) &&
        now._question(act, same, also) == job.text;
  }

  Iterable<NetworkDevice> _confirmedBy(
    DevicesState now,
    DeviceAct act,
    NetworkTarget about,
  ) => about is NetworkDevice && act == DeviceAct.remove
      ? now._beside(about).where((d) => d.approvedBy == about.id && d != now.me)
      : const [];

  /// Asks for the newest roster, unless a person waits for something else.
  void refresh() {
    if (state.value.job?.step == DeviceStep.running) return;
    _go((run) async {
      looking?.call(true);
      try {
        final word = await _ask(run, (act: null, target: null, seen: const []));
        _check(run);
        _set(run, state.value._with(gone: () => _gone(word)));
        _told = _relayRefusals > 0;
      } on Unanswered {
        // It goes on with what it knows, and asks again when online.
        if (run == _run) noRelease?.call(false);
      } on _Over {
        rethrow;
      } on Object catch (e) {
        debugPrint('The newest roster was not taken: $e');
      } finally {
        looking?.call(false);
      }
    });
  }

  void later() {
    final now = state.value;
    state.value = now._with(
      later: {...now.later, ?now.me?.id, for (final d in now.questions) d.id},
    );
  }

  void channelsLater() {
    final now = state.value;
    state.value = now._with(later: {...now.later, DevicesState._channels});
  }

  /// A button beside [about].
  void act(DeviceAct act, NetworkTarget about) {
    final now = state.value;
    if (now.job?.step == DeviceStep.running ||
        !now._has(about) ||
        !now.acts(about).contains(act)) {
      return;
    }
    final also = {for (final d in _confirmedBy(now, act, about)) d: null};
    final job = DeviceJob(
      act,
      about,
      DeviceStep.asked,
      now._question(act, about, also),
      also: also,
    );
    state.value = now._with(job: () => job);
    if (act.question == null) goOn();
  }

  /// Whether [device] goes with the one that had confirmed it.
  void choose(NetworkDevice device, {required bool goes}) {
    final job = state.value.job;
    if (job?.step != DeviceStep.asked || !job!.also.containsKey(device)) return;
    final also = {...job.also, device: goes};
    final text = state.value._question(job.act, job.about, also);
    _job(job, DeviceStep.asked, text, also: also);
  }

  /// The answer to the question, or "Try again".
  void goOn() {
    final job = state.value.job;
    if (job == null ||
        !job.chosen ||
        (job.step != DeviceStep.asked && job.step != DeviceStep.stopped)) {
      return;
    }
    _job(job, DeviceStep.running, job.act.running);
    final called = state.value.called(job.about);
    _go((run) async {
      try {
        final targets = [
          job.about,
          for (final MapEntry(:key, :value) in job.also.entries)
            if (value!) key,
        ];
        final seen = switch (job.about) {
          NetworkPerson(:final confirmed) => [for (final d in confirmed) d.id],
          NetworkDevice() => const <String>[],
        };
        for (final target in targets) {
          final word = await _ask(run, (
            act: job.act,
            target: target.id,
            seen: seen,
          ));
          if (word == null) continue;
          _set(run, state.value._with(gone: () => _gone(word)));
          _over(run, job, _refusal(job.act, word, called));
          // The buttons came from an older roster.
          if (word == 'not_allowed') refresh();
          return;
        }
        _over(run, job, switch (job.act) {
          DeviceAct.yes =>
            '$called is confirmed. Private chats open there once '
                'both devices are online at the same time.',
          DeviceAct.leave =>
            'This computer is out of the network. What is saved here stays.',
          DeviceAct.notMine || DeviceAct.remove =>
            '${targets.map(state.value.called).join(', ')}: removed.',
          DeviceAct.removePerson => '$called is removed.',
          DeviceAct.letIn =>
            '$called is in again and can sign in, if they still have the role '
                'on Discord.',
          DeviceAct.makeAdmin => '$called is an admin.',
          DeviceAct.removeAdmin => '$called is a member now.',
        });
        if (job.act == DeviceAct.leave) refresh();
      } on Unanswered catch (e) {
        _stopped(run, job, e.reason);
      } on _Over {
        rethrow;
      } on Object catch (e) {
        _stopped(run, job, 'Lalia could not finish this on your computer: $e');
      }
    });
  }

  /// "Back", "Stop", or the end of a message.
  void dismiss() {
    final job = state.value.job;
    if (job == null) return;
    if (job.step != DeviceStep.running) {
      state.value = state.value._with(job: () => null);
      return;
    }
    _run++;
    _port.abort();
    _job(job, DeviceStep.stopped, 'Stopped.\n${job.act.unknown}');
  }

  void _job(
    DeviceJob job,
    DeviceStep step,
    String text, {
    Map<NetworkDevice, bool?>? also,
  }) => state.value = state.value._with(
    job: () =>
        DeviceJob(job.act, job.about, step, text, also: also ?? job.also),
  );

  void _stopped(int run, DeviceJob job, String reason) {
    if (run == _run) {
      _job(job, DeviceStep.stopped, '$reason\n${job.act.unknown}');
    }
  }

  void _over(int run, DeviceJob job, String text) {
    if (run == _run) _job(job, DeviceStep.over, text);
  }

  void _set(int run, DevicesState next) {
    if (run == _run) state.value = next;
  }

  void _go(Future<void> Function(int run) work) {
    final run = ++_run;
    _port.abort();
    final before = _ended;
    _ended = () async {
      await before;
      try {
        _check(run);
        await work(run);
      } on _Over {
        return;
      }
    }();
  }

  void _check(int run) {
    if (run != _run) throw const _Over();
  }

  Future<String?> _ask(int run, NetworkAsk ask) async {
    var received = false;
    final word = await askService(
      _port,
      ask.act == null ? 'read' : 'change',
      ask: () => _port.ask(ask),
      take: _port.take,
      check: () => _check(run),
      offered: (bytes) {
        received = true;
        offered?.call(bytes);
      },
    );
    _check(run);
    if (_gone(word) != null) {
      removed?.call();
    } else if (ask.act == null && !received) {
      noRelease?.call(true);
    }
    return word;
  }
}

/// A newer action has taken over.
class _Over implements Exception {
  const _Over();
}

/// Only add a device number when two labels would be identical.
Map<String, String> deviceLabels(
  Iterable<String> ids,
  String Function(String) name,
) {
  final groups = <String, List<String>>{};
  for (final id in ids.toSet().toList()..sort()) {
    (groups[name(id).toLowerCase()] ??= []).add(id);
  }
  return {
    for (final group in groups.values)
      for (final (i, id) in group.indexed)
        id: group.length == 1 ? name(id) : '${name(id)} · Device ${i + 1}',
  };
}
