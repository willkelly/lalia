// Release-only measurement entry point for the synthetic Discord fixture.
// Run with tool/linux-storage.py; never select a user's default profile.
import 'dart:async';
import 'dart:io';
import 'dart:ui';

import 'package:flutter/widgets.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart' show DiscordDirection;
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/key_fence.dart';
import 'package:lalia/ui/licenses.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/player_channel.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/voice_channel.dart';

const chat = '#discord-987654321-123';

Never fail(Object error, StackTrace? trace) {
  stderr.writeln('storage_check: $error\n$trace');
  exit(1);
}

Future<void> until(Store store, bool Function(UiState) ready) {
  final done = Completer<void>();
  final readOnly = Platform.environment['LALIA_STORAGE_TRIAL'] == 'browse'
      ? 'Synthetic read-only trial'
      : null;
  void check() {
    final state = store.state;
    if (state.coreStopped != null ||
        (state.baseline && state.core.networkReadOnly != readOnly) ||
        state.core.error != null) {
      throw StateError('Failed to open the synthetic network');
    }
    if (!ready(state)) return;
    store.removeListener(check);
    done.complete();
  }

  store.addListener(check);
  check();
  return done.future;
}

Future<void> main() async {
  final binding = WidgetsFlutterBinding.ensureInitialized();
  FlutterError.onError = (details) => fail(details.exception, details.stack);
  PlatformDispatcher.instance.onError = fail;
  registerFontLicenses();
  answerKeyFence();
  final dir = Platform.environment['LALIA_STORAGE_COPY']!;
  final expected = int.parse(Platform.environment['LALIA_STORAGE_ROWS']!);
  final binary = '${File(Platform.resolvedExecutable).parent.path}/lalia-peer';
  final core = await ProcessCore.start(
    binary,
    stateFile: dir,
    voice: const ChannelVoiceRunner(),
  );
  final store = Store(
    core,
    clientId: 'synthetic',
    player: ChannelPlayerDevice(),
  );
  runApp(LaliaApp(store: store));
  await until(store, (s) => s.baseline && s.core.discordChannels != null);
  if (store.state.core.discordChannels![chat]?.count != expected) {
    throw StateError('Unexpected synthetic directory');
  }
  await binding.endOfFrame;
  stdout.writeln('storage: usable');
  store.dispatch(const SelectChat(chat));

  Future<void> window(int end) async {
    await until(store, (s) {
      if (s.activeChat != chat ||
          s.discordHistory == null ||
          s.discordRequest != null) {
        return false;
      }
      final rows = s.core.rows.where((r) => r.chat == chat).toList();
      if (rows.length != 100) throw StateError('Incomplete history window');
      for (final (i, row) in rows.indexed) {
        final id = 1200000000000000000 + ((end - 100 + i) << 22);
        if (row.id != 'discord:987654321:123:$id' ||
            row.discord == null ||
            row.text.isEmpty ||
            row.gap != null) {
          throw StateError('Bad synthetic row');
        }
      }
      return true;
    });
    await binding.endOfFrame;
  }

  await window(expected);
  stdout.writeln('storage: window');
  for (final direction in [DiscordDirection.older, DiscordDirection.latest]) {
    store.dispatch(
      BrowseDiscord(store.state.discordHistory!, direction, chat: chat),
    );
    await window(
      direction == DiscordDirection.older ? expected - 100 : expected,
    );
    stdout.writeln('storage: ${direction.name}');
  }
  // Give the parent a stable sampling point with both processes alive.
  if (stdin.readLineSync() != 'sampled') throw StateError('Missing sampler');
  runApp(const SizedBox.shrink());
  await binding.endOfFrame;
  await store.close();
  exit(await core.close());
}
