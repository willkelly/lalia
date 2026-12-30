import 'package:flutter/material.dart';

import '../core/devices.dart';
import 'model.dart';
import 'store.dart';
import 'theme.dart';

/// Hands the devices of the open profile to the screens below.
class DevicesScope extends InheritedNotifier<ValueNotifier<DevicesState>> {
  DevicesScope({
    super.key,
    required this.devices,
    required this.signIn,
    required super.child,
  }) : super(notifier: devices?.state);

  /// Null if this core has no devices, as in a browser.
  final Devices? devices;

  /// Closes the chats and signs in, perhaps as somebody else.
  final VoidCallback signIn;

  static DevicesScope? of(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<DevicesScope>();
}

/// The name of the button that leaves the chats for the sign-in.
const signInAgain = 'Sign in again';

/// Above everything: what the person has to know or to answer about a device.
class DevicesBar extends StatelessWidget {
  const DevicesBar({super.key, required this.store});

  final Store store;

  @override
  Widget build(BuildContext context) {
    final scope = DevicesScope.of(context)!;
    final devices = scope.devices;
    final state = devices?.state.value;
    final listed = store.state.dialog is NetworkSetupDialog;
    if (store.state.core.networkReadOnly ?? state?.gone case final reason?) {
      return noticeBar(context, [
        Text(reason),
        FilledButton(onPressed: scope.signIn, child: const Text(signInAgain)),
      ]);
    }
    if (devices == null || state == null || listed) return const SizedBox();
    if (state.job case final job?) {
      return noticeBar(context, [_Job(devices, job)]);
    }
    if (store.state.noLongerAdmin) {
      return noticeBar(context, [
        const Text('You are no longer an admin.'),
        TextButton(
          onPressed: () =>
              store.dispatch(NoLongerAdminRead(store.state.channelScope)),
          child: const Text('Close'),
        ),
      ]);
    }
    final notice = state.notice;
    final core = store.state.core;
    final waiting = state.readNotice(core.waitingForMarks);
    if (notice == null && waiting == null) {
      final line = state.channelNotice(core.firstSync);
      if (line == null) return const SizedBox();
      return noticeBar(context, [
        Text(line),
        TextButton(
          onPressed: devices.channelsLater,
          child: const Text('Later'),
        ),
      ]);
    }
    final asks = state.questions
        .where((d) => !state.later.contains(d.id))
        .firstOrNull;
    return noticeBar(context, [
      Text(notice ?? waiting!),
      if (asks != null) ...[
        const Text(
          'It can read the channels. Private chats and settings stay closed '
          'to it until you say yes.',
        ),
        for (final act in state.acts(asks)) _button(devices, act, asks),
      ] else
        FilledButton(
          onPressed: () => store.dispatch(const OpenNetworkSetup()),
          child: const Text('Your devices'),
        ),
      if (notice != null)
        TextButton(onPressed: devices.later, child: const Text('Later')),
    ]);
  }
}

/// A line above the chats.
Widget noticeBar(BuildContext context, List<Widget> children) => SizedBox(
  width: double.infinity,
  child: Material(
    color: Look.of(context).panelRaised,
    child: SafeArea(
      bottom: false,
      child: Padding(
        padding: const EdgeInsets.all(Lalia.gap),
        child: Wrap(
          alignment: WrapAlignment.center,
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: Lalia.pad,
          runSpacing: Lalia.gap,
          children: children,
        ),
      ),
    ),
  ),
);

Widget _button(Devices devices, DeviceAct act, NetworkTarget about) {
  void press() => devices.act(act, about);
  final label = Text(act.label);
  return act == DeviceAct.yes
      ? FilledButton(onPressed: press, child: label)
      : OutlinedButton(onPressed: press, child: label);
}

/// What can be done about another person, or about one of their devices. The
/// question and the answer stand in the [DevicesBar].
class PersonActs extends StatelessWidget {
  const PersonActs(this.person, {super.key, this.device});

  final String person;
  final String? device;

  @override
  Widget build(BuildContext context) {
    final devices = DevicesScope.of(context)?.devices;
    final state = devices?.state.value;
    final who = state?.person(person);
    if (devices == null || state == null || who == null) {
      return const SizedBox();
    }
    final its = who.devices.where((d) => d.id == device).firstOrNull;
    if (device != null && its == null) return const SizedBox();
    final about = its ?? who;
    // One thing at a time.
    final free = state.job == null || state.job!.step == DeviceStep.over;
    final acts = free ? state.acts(about) : const <DeviceAct>[];
    if (its == null && acts.isEmpty) return const SizedBox();
    return Padding(
      // What is for the whole person keeps away from what is for a device.
      padding: EdgeInsets.symmetric(
        vertical: its == null && who.here ? Lalia.pad : 0,
      ),
      child: Wrap(
        crossAxisAlignment: WrapCrossAlignment.center,
        // Nobody should hit a removal when they aim at the button beside it.
        spacing: 2 * Lalia.pad,
        runSpacing: Lalia.pad,
        children: [
          if (its != null)
            Text(
              '${its.code} · ${its.confirmed ? 'Confirmed' : 'Not confirmed'}',
              style: TextStyle(color: Look.of(context).textDim),
            ),
          for (final act in acts) _button(devices, act, about),
        ],
      ),
    );
  }
}

/// Who was removed, for those who can let them in again.
class RemovedPeople extends StatelessWidget {
  const RemovedPeople({super.key});

  @override
  Widget build(BuildContext context) {
    final state = DevicesScope.of(context)?.devices?.state.value;
    final removed = [
      for (final person in state?.people ?? const <NetworkPerson>[])
        if (!person.here && state!.acts(person).isNotEmpty) person,
    ];
    if (removed.isEmpty) return const SizedBox();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: Lalia.gap,
      children: [
        const Text(
          'Removed from this network',
          style: TextStyle(fontWeight: FontWeight.w600),
        ),
        for (final person in removed)
          Wrap(
            key: ValueKey(person.id),
            crossAxisAlignment: WrapCrossAlignment.center,
            spacing: Lalia.pad,
            children: [Text(state!.called(person)), PersonActs(person.id)],
          ),
      ],
    );
  }
}

/// The own devices, with what can be done about each.
class DeviceList extends StatelessWidget {
  const DeviceList({super.key});

  @override
  Widget build(BuildContext context) {
    final scope = DevicesScope.of(context);
    final devices = scope?.devices;
    if (scope == null || devices == null) return const SizedBox();
    final state = devices.state.value;
    final codes = {for (final d in state.own) d.id: d.code};
    final job = state.job;
    // One thing at a time.
    final free = job == null || job.step == DeviceStep.over;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: Lalia.gap,
      children: [
        if (state.me case NetworkDevice(founder: true))
          const Text('You made this network')
        else if (state.me case NetworkDevice(admin: true))
          const Text('You are an admin'),
        for (final device in state.own)
          Column(
            key: ValueKey(device.id),
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: Lalia.gap / 2,
            children: [
              Text(device == state.me ? 'This device' : 'Your other device'),
              SelectableText(
                device.code,
                textDirection: TextDirection.ltr,
                style: Lalia.mono,
              ),
              Text(switch (device) {
                NetworkDevice(confirmed: false) => 'Not confirmed',
                NetworkDevice(:final approvedBy?) =>
                  'Confirmed by ${codes[approvedBy] ?? 'a removed device'}',
                _ => 'Confirmed: your first device',
              }, style: TextStyle(color: Look.of(context).textDim)),
              if (free)
                Wrap(
                  spacing: Lalia.pad,
                  runSpacing: Lalia.gap,
                  children: [
                    for (final act in state.acts(device))
                      _button(devices, act, device),
                  ],
                ),
            ],
          ),
        if (job != null) _Job(devices, job),
        if (state.lost case final lost?) SelectableText(lost),
        TextButton(
          onPressed: scope.signIn,
          child: const Text('Sign in with another account'),
        ),
      ],
    );
  }
}

/// The question, the wait or the answer.
class _Job extends StatelessWidget {
  const _Job(this.devices, this.job);

  final Devices devices;
  final DeviceJob job;

  @override
  Widget build(BuildContext context) {
    final asked = job.step == DeviceStep.asked;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      spacing: Lalia.gap,
      children: [
        Semantics(
          liveRegion: true,
          child: Text(
            asked
                ? '${devices.state.value.called(job.about)}: ${job.text}'
                : job.text,
          ),
        ),
        if (asked && job.also.isNotEmpty) ...[
          const Text('It also confirmed:'),
          for (final MapEntry(key: device, value: goes) in job.also.entries)
            Wrap(
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: Lalia.gap,
              children: [
                Text(device.code, style: Lalia.mono),
                for (final (label, choice) in const [
                  ('Keep', false),
                  ('Remove', true),
                ])
                  ChoiceChip(
                    label: Text(label),
                    selected: goes == choice,
                    onSelected: (_) => devices.choose(device, goes: choice),
                  ),
              ],
            ),
        ],
        Wrap(
          spacing: Lalia.pad,
          children: [
            if (asked)
              FilledButton(
                onPressed: job.chosen ? devices.goOn : null,
                child: Text(job.act.confirm ?? job.act.label),
              ),
            if (job.step == DeviceStep.stopped)
              FilledButton(
                onPressed: devices.goOn,
                child: const Text('Try again'),
              ),
            TextButton(
              onPressed: devices.dismiss,
              child: Text(switch (job.step) {
                DeviceStep.running => 'Stop',
                DeviceStep.over => 'Close',
                DeviceStep.asked || DeviceStep.stopped => 'Back',
              }),
            ),
          ],
        ),
      ],
    );
  }
}
