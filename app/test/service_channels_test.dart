@TestOn('vm')
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/devices.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';

import 'support/app_service.dart';
import 'support/hegel.dart';
import 'support/sign_in_service.dart';

/// Faults between the app and the service. Those of the disk are in the
/// history of profiles.
const _faults = [
  ServiceFault.before,
  ServiceFault.after,
  ServiceFault.silent,
  ServiceFault.late,
];

/// Names that the core refuses.
final _bad = [' ', 'two\nlines', 'é' * 201];

typedef _Channels = Map<String, ({String name, bool archived})>;

/// The command that the menu entry of a channel leads to on this screen, or null
/// if the entry is not there.
Command? _pressed(Snapshot view, Command command) {
  final args = command.args;
  var s = step(UiState(clientId: 'test'), CoreSnapshot(view)).state;
  final chat = args['chat']! as String;
  final events = switch (args) {
    {'to': final String to} => [
      EditTitle(chat),
      ChannelRenamed(to),
      const SaveTitle(),
    ],
    {'archived': final bool archive} => [
      OpenChannel(chat, archive: archive),
      const SaveChannel(),
    ],
    _ => fail('no entry sends $command'),
  };
  final sent = <Command>[];
  for (final event in events) {
    final next = step(s, event);
    s = next.state;
    sent.addAll(next.effects.whereType<SendCommand>().map((e) => e.command));
  }
  return sent.where((sent) => sent.op == command.op).singleOrNull;
}

/// The service as it was deployed from ea5769509, before members could rename
/// and before names could begin with "#". Its answers were taken from a build
/// of that commit.
class _Older extends FaultyService {
  _Older(super.online);

  @override
  Future<Map<String, Object?>> post(
    String what,
    Map<String, String> body,
  ) async {
    if (what != 'change') return super.post(what, body);
    final request = String.fromCharCodes(base64Decode(body['request']!));
    if (request.contains('#1 fans')) return {'refused': 'channel_name'};
    if (request.contains('tea')) return {'refused': 'not_allowed'};
    return super.post(what, body);
  }
}

/// One computer. The first two belong to the founder, the last to a member.
class _Computer {
  _Computer(this.folder, this.service);

  final String folder;
  FaultyService service;
  late FrbCore core;
  late StreamSubscription<Snapshot> _views;
  late Snapshot view;
  (bool Function(), Completer<void>)? _until;
  final Map<int, Completer<Snapshot>> _answers = {};
  int _seq = 0;

  String get id => core.opened.deviceIdHex;

  Future<void> open(FrbCore opened) async {
    core = opened..service = () => service;
    var shown = false;
    _views = core.snapshots.listen((next) {
      view = next;
      shown = shown || next.devices.isNotEmpty;
      if (next.seq case final seq?) _answers.remove(seq)?.complete(next);
      if (_until case (final holds, final done) when holds()) {
        _until = null;
        done.complete();
      }
    });
    await until(() => shown);
  }

  Future<void> until(bool Function() holds) async {
    if (holds()) return;
    final done = Completer<void>();
    _until = (holds, done);
    await done.future;
  }

  Future<Snapshot> send(Command command) {
    final answer = _answers[++_seq] = Completer();
    core.send(command, _seq);
    return answer.future;
  }

  /// The answer, and whether it was stopped before it came. [stop] gets the
  /// number of the command.
  Future<(Snapshot, bool)> ask(
    Command command,
    Future<void> Function(int seq) stop,
  ) async {
    service
      ..waits = Completer()
      ..refused = null;
    final answer = send(command);
    final seq = _seq;
    final waits = await Future.any([
      answer.then((_) => false),
      service.waits.future.then((_) => true),
    ]);
    if (waits) await stop(seq);
    return (await answer, waits);
  }

  /// Another question than about channels.
  Future<String?> about(DeviceAct? act, [String? target]) =>
      askFor(core, service..fault = null, act, target);

  _Channels get channels => {
    for (final chat in view.chats)
      if (chat.kind == 'channel')
        chat.id: (name: chat.name, archived: chat.archived),
  };

  Future<void> close() async {
    await _views.cancel();
    await core.close();
  }

  Future<void> restart() async {
    await close();
    final (_, again) = await FrbCore.start(dataDir: folder, localOnly: true);
    await open(again!);
  }
}

void main() {
  property('a change of a channel through the service ends, and is said', (
    tc,
  ) async {
    HttpOverrides.global = null;
    final tmp = await Directory.systemTemp.createTemp('lalia_channels_');
    final online = SignInService()..role.add(1);
    final computers = <_Computer>[];
    late final String general;
    _Channels service() => {
      for (final MapEntry(:key, :value) in online.channels.entries)
        key == general ? generalChannel.id : nativeChannelId(key): value,
    };
    try {
      for (final person in [SignInService.founder, SignInService.founder, 1]) {
        final computer = _Computer(
          '${tmp.path}/${computers.length}',
          FaultyService(online),
        );
        await computer.open(await joinAs(online, person, computer.folder));
        computers.add(computer);
      }
      final [first, second, member] = computers;
      general = first.core.opened.defaultChatIdHex;
      var confirmed = false;
      var removed = false;
      final made = <(_Computer, String), String>{};

      /// Sends it, and compares what is said with what the service has.
      Future<bool> change(_Computer computer, Command command) async {
        final before = service();
        final (answer, stopped) = await computer.ask(command, (seq) async {
          if (tc.draw(booleans())) {
            final end = await computer.send(Command.stopChannel(seq));
            expect(end.error, isNull);
          } else {
            expect(await computer.core.settled(), isFalse, reason: 'it ends');
            // It was told, so the next close goes on.
            expect(await computer.core.settled(), isTrue);
          }
        });
        final after = service();
        final args = command.args;
        final error = answer.error;
        final out = computer == second && removed;
        final manages = computer == first || computer == second && confirmed;
        final may = !out && (manages || command.op == 'rename_channel');
        if (!may) {
          // Without an error it held already, which is looked at below.
          expect(after, before, reason: 'somebody without the right');
        }
        if (stopped) expect(error, startsWith('Stopped. '));
        if (error == null) {
          final created = answer.createdChannel;
          final chat = created ?? args['chat'];
          expect(after, contains(chat), reason: '$command is made here');
          final now = after[chat]!;
          switch (command.op) {
            case 'create_channel':
              expect(now.name, args['name']);
              final action = (computer, args['id']! as String);
              expect(made.putIfAbsent(action, () => created!), created);
            case 'rename_channel':
              expect(now.name, args['to']);
            case _:
              expect(now.archived, args['archived']);
          }
          expect(computer.channels, after, reason: 'the newest is saved');
          return true;
        }
        if (error.endsWith(offline)) {
          expect(after, before, reason: 'nobody was asked');
          return false;
        }
        if (error.endsWith(unconfirmed)) {
          expect(computer.service.refused, isNull, reason: 'a clear no');
          return false;
        }
        expect(after, before, reason: 'refused: $error');
        final now = after[args['chat']]?.name;
        final sent = answer.alreadySent;
        expect(error, switch (args) {
          // Known without the service.
          {'chat': '#general', 'archived': _} => "General can't be archived.",
          _ when out => 'This device was removed from the network.',
          // What was asked is looked at first, whoever asks.
          {'name': final String name} || {'to': final String name}
              when _bad.contains(name) =>
            'Use one line of up to 400 bytes for the name of the channel.',
          {'id': _} when sent != null =>
            'An earlier try already made the channel '
                '“${after[nativeChannelId(sent)]?.name}”. '
                'Create again to make this one too.',
          {'from': final from, 'to': final to} when now != from && now != to =>
            contains('has renamed this channel to “$now”'),
          _ when computer == member => contains('and its admins can change'),
          _ when !may => 'Confirm this device on your other one first.',
          _ => fail('refused without a reason: $error'),
        });
        return false;
      }

      final names = sampled([
        ...['tea', 'soup', '#1 fans', 'General', '@native-${'é' * 150}'],
        ..._bad,
      ]);
      Command draw(_Computer computer) {
        final known = computer.channels;
        final what = tc.draw(integers(min: 0, max: 4));
        if (what < 2) {
          final id = 'action ${tc.draw(integers(min: 0, max: 3))}';
          return Command.createChannel(id, tc.draw(names));
        }
        final chat = tc.draw(sampled(known.keys.toList()));
        return what == 4
            ? Command.archiveChannel(chat, archived: tc.draw(booleans()))
            : Command.renameChannel(
                chat,
                from: known[chat]!.name,
                to: tc.draw(names),
              );
      }

      final lost = <(_Computer, Command)>[];
      for (var i = tc.draw(integers(min: 1, max: 20)); i > 0; i--) {
        final computer = tc.draw(sampled([first, first, second, member]));
        switch (tc.draw(integers(min: 0, max: 10))) {
          case 0:
            await computer.about(null);
          case 1:
            await computer.restart();
          case 2 when !confirmed && !removed:
            // It is asked about a device only once it knows it.
            expect(await first.about(null), isNull);
            expect(await first.about(DeviceAct.yes, second.id), isNull);
            confirmed = true;
          case 3 when !removed:
            // The second one hears of it only from the service.
            expect(await first.about(null), isNull);
            final act = confirmed ? DeviceAct.remove : DeviceAct.notMine;
            expect(await first.about(act, second.id), isNull);
            removed = true;
          case _:
            if (tc.draw(booleans())) {
              computer.service.fault = tc.draw(sampled(_faults));
            }
            var command = draw(computer);
            if (command.op != 'create_channel') {
              // Without the entry the core still has to say no.
              command = _pressed(computer.view, command) ?? command;
            }
            final done = await change(computer, command);
            computer.service.fault = null;
            if (!done) lost.add((computer, command));
        }
      }

      // "Try again" ends, with a yes or a clear no.
      for (final (computer, command) in lost) {
        final (answer, _) = await computer.ask(command, (_) => fail('waits'));
        expect(answer.error ?? '', isNot(contains(unconfirmed)));
      }
      for (final computer in computers) {
        if (computer == second && removed) {
          expect(await computer.about(null), 'device_removed');
          continue;
        }
        expect(await computer.about(null), isNull);
        await computer.until(() => mapEquals(computer.channels, service()));
        // The mark and the buttons come in the same view.
        final sure = computer != second || confirmed;
        await computer.until(
          () => computer.view.devices.any(
            (d) => d.id == computer.id && d.confirmed == sure,
          ),
        );
        expect(
          computer.view.changesChannels,
          computer == first || computer == second && confirmed,
          reason: 'who sees the buttons',
        );
        for (final MapEntry(key: chat, value: now)
            in computer.channels.entries) {
          final rename = Command.renameChannel(chat, from: now.name, to: '#x');
          expect(
            _pressed(computer.view, rename)?.args,
            rename.args,
            reason: 'anybody renames',
          );
          expect(
            _pressed(
              computer.view,
              Command.archiveChannel(chat, archived: true),
            ),
            computer.view.changesChannels && chat != generalChannel.id
                ? isNotNull
                : isNull,
            reason: 'who archives',
          );
        }
      }
      final last = Command.createChannel('the last', 'the last');
      expect(await change(first, last), isTrue);
    } finally {
      for (final computer in computers) {
        await computer.close();
      }
      await tmp.delete(recursive: true);
    }
  }, testCases: 60);

  test('closing ends what is asked while it already waits', () async {
    HttpOverrides.global = null;
    final tmp = await Directory.systemTemp.createTemp('lalia_closing_');
    final online = SignInService();
    final service = FaultyService(online);
    final computer = _Computer('${tmp.path}/founder', service);
    try {
      await computer.open(
        await joinAs(online, SignInService.founder, computer.folder),
      );
      service
        ..waits = Completer()
        ..fault = ServiceFault.silent;
      late final Future<Snapshot> answer;
      final leaving = computer.core.settled(() async {
        answer = computer.send(Command.createChannel('tea', 'tea'));
        await service.waits.future;
      });
      expect(await leaving, isFalse);
      expect((await answer).error, startsWith('Stopped. '));
      expect(await computer.core.settled(), isTrue);
    } finally {
      await computer.close();
      await tmp.delete(recursive: true);
    }
  });

  test('a service with older rules refuses, and the app says why', () async {
    HttpOverrides.global = null;
    final tmp = await Directory.systemTemp.createTemp('lalia_older_');
    final online = SignInService()..role.add(1);
    final computers = <_Computer>[];
    try {
      for (final person in [SignInService.founder, 1]) {
        final computer = _Computer('${tmp.path}/$person', _Older(online));
        await computer.open(await joinAs(online, person, computer.folder));
        computers.add(computer);
      }
      final [founder, member] = computers;
      Future<String?> rename(_Computer computer, String to) async {
        final from = computer.channels[generalChannel.id]!.name;
        final typed = Command.renameChannel('#general', from: from, to: to);
        final pressed = _pressed(computer.view, typed)!;
        return (await computer.send(pressed)).error;
      }

      final before = online.channels;
      expect(
        await rename(member, 'tea'),
        'For now the sign-in service lets only the founder and the admins of '
        'the network change this. Nothing was changed.',
      );
      expect(
        await rename(founder, '#1 fans'),
        'The sign-in service does not take this name yet. Nothing was changed. '
        'Try another one.',
      );
      expect(online.channels, before);
      expect(await rename(founder, 'soup'), isNull);
      expect(online.channels.values.single.name, 'soup');
      // Deployed again, the same try goes through.
      member.service = FaultyService(online);
      await member.about(null);
      await member.until(
        () => member.channels[generalChannel.id]!.name == 'soup',
      );
      expect(await rename(member, '#1 fans'), isNull);
      expect(online.channels.values.single.name, '#1 fans');
    } finally {
      for (final computer in computers) {
        await computer.close();
      }
      await tmp.delete(recursive: true);
    }
  });
}
