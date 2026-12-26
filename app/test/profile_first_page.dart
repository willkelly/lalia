// Opt-in Linux benchmark. Run real_profile's prepare_app_fixture on a
// disposable copy of the two-chat synthetic writer. The C9 runner opens
// that copy in separate processes with the baseline and candidate APIs:
// tool/test --no-pub --reporter expanded test/profile_first_page.dart
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/ui/model.dart';

String resources() {
  final memory = File('/proc/self/status').readAsLinesSync().where(
    (s) => s.startsWith('VmRSS:') || s.startsWith('VmHWM:'),
  );
  final load = File('/proc/loadavg').readAsStringSync().trim();
  return '${memory.join(' ')} load=$load';
}

void recordResidency(String path) {
  final files =
      Directory(path)
          .listSync(recursive: true, followLinks: false)
          .whereType<File>()
          .map((file) => file.path.substring(path.length + 1))
          .toList()
        ..sort();
  final result = Process.runSync(
    Platform.environment['LALIA_FINCORE'] ?? 'fincore',
    ['--json', '--bytes', '--output', 'FILE,SIZE,PAGES,RES', '--', ...files],
    workingDirectory: path,
  );
  if (result.exitCode != 0 || result.stderr != '') {
    throw StateError('fincore: ${result.exitCode} ${result.stderr}');
  }
  stdout.writeln('C9 residency=${jsonEncode(jsonDecode(result.stdout))}');
}

Map<String, int> counters() {
  final io = File('/proc/self/io').readAsLinesSync();
  final read = io.singleWhere((line) => line.startsWith('read_bytes:'));
  final stat = File('/proc/self/stat').readAsStringSync();
  // Field 12; the process name in parentheses can contain spaces and ')'.
  final fields = stat.substring(stat.lastIndexOf(') ') + 2).split(' ');
  return {
    'read_bytes': int.parse(read.split(':').last.trim()),
    'majflt': int.parse(fields[9]),
  };
}

void main() {
  test('open through the first general screen', () async {
    final path = Platform.environment['LALIA_APP_FIXTURE']!;
    final end = switch (path.split('/').last) {
      'app-smoke' => 700,
      'app-million' => 700000,
      _ => fail('Expected a prepared copy of the two-chat fixture'),
    };
    for (final file in ['identity.cbor', 'lalia.sqlite3', 'docs/docs.redb']) {
      expect(File('$path/$file').existsSync(), isTrue, reason: file);
    }
    var ui = UiState(clientId: 'fixture');
    stdout.writeln('before open: ${resources()}');
    recordResidency(path);
    final before = counters();
    final clock = Stopwatch()..start();
    final core = await FrbCore.openLocal(dataDir: path, localOnly: true);
    final open = clock.elapsed;
    try {
      const chat = '#general';
      // Use the adapter's own initial selection. A separate query could
      // hide a missing frame or bypass channel-list and conversion costs.
      await for (final snapshot in core.snapshots) {
        ui = step(ui, CoreSnapshot(snapshot)).state;
        expect(snapshot.error, isNull);
        if (snapshot.rows.any((r) => r.chat == chat)) break;
        // Fail immediately for an empty or failed window, but allow a
        // channels-only snapshot before the first selection.
        if (snapshot.toJson()['timeline_bounds'] case {chat: _}) break;
      }
      final rows = ui.rowsOf(chat);
      clock.stop();
      final after = counters();
      stdout.writeln('C9 pid=$pid counters=${jsonEncode([before, after])}');
      stdout.writeln(
        'openLocal=$open first screen=${clock.elapsed} '
        'rows=${rows.length} ${resources()}',
      );
      final window = core.adapterState.chatWindow(chat)!;
      expect(window.error, isNull);
      expect(window.window.hasOlder, isTrue);
      expect(rows, hasLength(core.windowLimitFor(chat)));
      expect(rows, isNotEmpty);
      final device = core.opened.deviceIdHex.substring(0, 32);
      for (final (i, row) in rows.indexed) {
        final n = end - rows.length + 1 + i;
        final event = n.toRadixString(16).padLeft(16, '0') + '0' * 16;
        expect(ui.messageId(row), '$device$event');
        expect(row.text, 'post $n');
        expect(row.ts, 1700000000000 + n);
      }
    } finally {
      await core.close();
    }
  }, timeout: Timeout.none);
}
