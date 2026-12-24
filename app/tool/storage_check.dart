// Release-only measurement of what a person waits for, on a made-up profile.
// Run with tool/linux-storage.py; never select a user's default profile.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:ui';

import 'package:flutter/widgets.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/key_fence.dart';
import 'package:lalia/ui/licenses.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/player_channel.dart';
import 'package:lalia/ui/store.dart';

const sends = 100;

Never fail(Object error, StackTrace? trace) {
  stderr.writeln('storage_check: $error\n$trace');
  exit(1);
}

late final Store store;

/// Ends with the frame that shows the first state that is [ready]. Its
/// pixels come a little later, and that is not measured.
Future<void> painted(bool Function(UiState) ready) async {
  final done = Completer<void>();
  void check() {
    final state = store.state;
    // A chat that is not rebuilt yet says so in the place of an error.
    final error = preparing(state) ? null : state.core.error;
    if (state.coreStopped != null || error != null) {
      throw StateError('The core stopped or failed: $error');
    }
    if (done.isCompleted || !ready(state)) return;
    done.complete();
  }

  store.addListener(check);
  check();
  await done.future;
  store.removeListener(check);
  await WidgetsBinding.instance.endOfFrame;
}

final waits = <String, List<int>>{};

/// Notes how long the person waits after [act] for what is [ready].
Future<void> wait(
  String what,
  UiEvent act,
  bool Function(UiState) ready,
) async {
  if (!waits.containsKey(what)) stdout.writeln('storage: at $what');
  final clock = Stopwatch()..start();
  store.dispatch(act);
  await painted(ready);
  (waits[what] ??= []).add(clock.elapsedMicroseconds);
}

bool preparing(UiState s) => s.core.toJson()['preparing_chats'] != null;

Future<void> open(String what, String chat) => wait(
  what,
  SelectChat(chat),
  (s) => s.activeChat == chat && s.rowsOf(chat).isNotEmpty,
);

/// Types a short message letter by letter and sends it.
Future<void> say(String chat, String text) async {
  for (var end = 1; end <= text.length; end++) {
    final typed = text.substring(0, end);
    await wait('letter', DraftChanged(chat, typed, end, end), (_) => true);
  }
  await wait(
    'send',
    Submit(chat, nowMs: store.wallClock()),
    (s) => s.rowsOf(chat).any((row) => row.text == text),
  );
}

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  FlutterError.onError = (details) => fail(details.exception, details.stack);
  PlatformDispatcher.instance.onError = fail;
  registerFontLicenses();
  answerKeyFence();
  final clock = Stopwatch()..start();
  final core = await FrbCore.openLocal(
    dataDir: Platform.environment['LALIA_STORAGE_COPY']!,
    localOnly: true,
  );
  store = Store(core, clientId: 'synthetic', player: ChannelPlayerDevice());
  // The moment since which every chat is ready.
  int? readyAt;
  store.addListener(() {
    if (!store.state.baseline || preparing(store.state)) {
      readyAt = null;
    } else {
      readyAt ??= clock.elapsedMicroseconds;
    }
  });
  runApp(LaliaApp(store: store));
  // The first chat has messages, so lines and not only a window.
  await painted((s) => s.baseline && s.rowsOf(s.core.defaultChat!).isNotEmpty);
  stdout.writeln('storage: lines');

  final chats = [for (final chat in store.state.core.chats) chat];
  final small = [
    for (final c in chats)
      if (c.name.startsWith('channel ') && c.name != 'channel 29') c.id,
  ];
  final large = chats.singleWhere((c) => c.name == 'channel 29').id;
  for (final chat in small) {
    await open('open', chat);
  }
  for (final chat in small) {
    await open('open again', chat);
  }
  await open('open again', small.first);
  for (var n = 0; n < sends; n++) {
    await say(small.first, 'hello $n');
  }
  final during = preparing(store.state);
  await open('open the largest', large);
  await painted((_) => readyAt != null);
  stdout.writeln(
    'storage: ${jsonEncode({'preparing': during, 'ready_us': readyAt, 'waits': waits})}',
  );
  runApp(const SizedBox.shrink());
  await WidgetsBinding.instance.endOfFrame;
  await store.close();
  await core.close();
  exit(0);
}
