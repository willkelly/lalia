// What a start of the app does with the folder that it finds.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/material.dart'
    show Color, EditableText, Material, Scrollable, Size, SizedBox, Widget;
import 'package:flutter/services.dart' show LogicalKeyboardKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/locked.dart';
import 'package:lalia/core/open_io.dart';
import 'package:lalia/core/protocol.dart' hide Account;
import 'package:lalia/core/sign_in.dart';
import 'package:lalia/core/sign_in_io.dart';
import 'package:lalia/main.dart' show LaliaStart, firstScreen, waitingScreen;
import 'package:lalia/ui/app.dart' show LaliaApp, Shell, TitleBar;
import 'package:lalia/ui/devices.dart' show signInAgain;
import 'package:lalia/ui/dialogs.dart' show setupButton;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/theme.dart';

import 'support/app.dart' show byId, composer;
import 'support/hegel.dart';
import 'support/profiles.dart';

enum _Found { nothing, prepared, profile, damaged, newer, inUse }

/// A profile whose device is in the network, or not.
class _Profile implements Core {
  _Profile({required bool removed, int rev = 1})
    : _view = Snapshot(
        rev: rev,
        online: true,
        chats: const [generalChannel],
        rows: const [],
        defaultChat: generalChannel.id,
        localEndpoint: '1' * 64,
        networkId: '2' * 64,
        networkReadOnly: removed ? notInNetwork : null,
      );

  final Snapshot _view;
  bool closed = false;

  @override
  Stream<Snapshot> get snapshots => Stream.value(_view);

  @override
  void send(Command command, int seq) {}

  /// Whether it can be closed.
  bool ends = true;

  @override
  Future<void> close() async =>
      ends ? closed = true : throw const FileSystemException();
}

/// One that also keeps drafts, as fast as [disk] lets it.
class _Writer extends _Profile implements DraftStore {
  _Writer() : super(removed: false);

  final _news = StreamController<Snapshot>();

  /// Taken out of the network while the app runs.
  void remove() => _news.add(_Profile(removed: true, rev: 2)._view);

  @override
  Stream<Snapshot> get snapshots async* {
    yield _view;
    yield* _news.stream;
  }

  Future<void> disk = Future.value();
  void breakDisk() =>
      disk = Future<void>.error(const CoreFailure('The disk is full.'))
        ..ignore();
  final kept = <String>[];
  Completer<List<SavedDraft>>? drafts;
  Completer<void>? reading;
  List<int>? settings;
  int reads = 0;
  int writes = 0;
  bool refuse = false;

  @override
  Future<List<SavedDraft>> loadDrafts() async =>
      await drafts?.future ?? const [];

  @override
  Future<void> saveDrafts(String chat, List<SavedDraft> drafts) async {
    await disk;
    if (closed) throw StateError('saved after the end');
    kept
      ..clear()
      ..addAll([for (final draft in drafts) draft.text]);
  }

  @override
  Future<List<int>?> loadSettings() async {
    reads++;
    await reading?.future;
    if (refuse) throw const FileSystemException();
    return settings;
  }

  @override
  Future<void> saveSettings(List<int> settings, {required bool keepOld}) async {
    writes++;
    this.settings = settings;
  }

  @override
  Future<bool> settled([Future<void> Function()? last]) async {
    await last?.call();
    return true;
  }
}

/// Every path under [root] with its kind, mode, last change and content.
Future<Map<String, String>> _tree(Directory root) async {
  final tree = <String, String>{};
  await for (final entry in root.list(recursive: true, followLinks: false)) {
    final stat = await entry.stat();
    final content = entry is File ? await entry.readAsBytes() : null;
    // Windows directory listings can append backslashes to a mixed path.
    final tail = entry.path.substring(root.path.length);
    tree[root.path + tail.replaceAll(Platform.pathSeparator, '/')] =
        '${stat.type} ${stat.modeString()} '
        '${stat.modified.microsecondsSinceEpoch} $content';
  }
  return tree;
}

/// What earlier versions left in the folder `lalia`.
Future<void> _oldData(TestCase tc, String data) async {
  for (final name in const [
    'default/network.json',
    'default/identity',
    'default/identity.cbor',
    'default/lalia.sqlite3',
    'default/network.draining',
    'discord-history/general.json',
  ]) {
    if (!tc.draw(booleans())) continue;
    final file = await File('$data/lalia/$name').create(recursive: true);
    await file.writeAsBytes(tc.draw(bytes(maxSize: 40)));
  }
}

/// The identity of nobody, as a later version writes it: with a key 200, which
/// none will ever use. The checksum in it is right.
const _newer =
    '825874a500982001010101010101010101010101010101010101010101010101010101'
    '0101010101982002020202020202020202020202020202020202020202020202020202'
    '0202020202582003030303030303030303030303030303030303030303030303030303'
    '030303030365616c69636518c802982018501857185c18d318230118d7184218ba187f'
    '160a1878189418971850188a18771891188818de1844183d18a718fe18a818a918de18'
    'd118a218bb18a0';

/// Not every byte matters, so a start can also open it. It never only fails.
const _damagedPage = 'are damaged';

/// Spoils one file so that it cannot pass for what it was.
/// Returns what the reason of the failed start has to say.
Future<String> _damage(TestCase tc, String profile) async {
  final identity = File('$profile/identity.cbor');
  final store = File('$profile/lalia.sqlite3');
  switch (tc.draw(
    sampled(const ['gone', 'cut', 'byte', 'store', 'page', 'lost', 'empty']),
  )) {
    case 'gone':
      await identity.delete();
    case 'cut':
      final bytes = await identity.readAsBytes();
      final kept = tc.draw(integers(min: 0, max: bytes.length - 1));
      await identity.writeAsBytes(bytes.sublist(0, kept));
    case 'byte':
      final bytes = Uint8List.fromList(await identity.readAsBytes());
      final at = tc.draw(integers(min: 0, max: bytes.length - 1));
      bytes[at] ^= 1 << tc.draw(integers(min: 0, max: 7));
      await identity.writeAsBytes(bytes);
    case 'store':
      final bytes = Uint8List.fromList(await store.readAsBytes());
      bytes.fillRange(0, 16, 0x2a);
      await store.writeAsBytes(bytes);
      return 'on this computer are damaged';
    case 'page':
      final bytes = Uint8List.fromList(await store.readAsBytes());
      final at = tc.draw(integers(min: 0, max: 4095));
      final end = at + tc.draw(integers(min: 1, max: 64));
      for (var i = at; i < end; i++) {
        bytes[i] ^= 1 << tc.draw(integers(min: 0, max: 7));
      }
      await store.writeAsBytes(bytes);
      return _damagedPage;
    case 'lost':
      await store.delete();
      return 'missing or empty';
    case 'empty':
      await store.writeAsBytes(const []);
      return 'missing or empty';
  }
  return 'is damaged or gone';
}

/// As a later version leaves a profile. Returns what the start has to say.
Future<String> _update(String profile) async {
  await File('$profile/identity.cbor').writeAsBytes([
    for (var i = 0; i < _newer.length; i += 2)
      int.parse(_newer.substring(i, i + 2), radix: 16),
  ]);
  // Nothing may replay it into the database.
  await File('$profile/lalia.sqlite3-wal').writeAsString('newer');
  return 'Update Lalia to open it';
}

Future<void> _prepare(String root, String profile) async {
  final founder = await foundCore('$root/founder', memberName: 'bob');
  try {
    await prepareJoin(
      dataDir: profile,
      memberName: 'alice',
      join: await exportJoin(sessionId: founder.opened.sessionId),
    );
  } finally {
    await founder.close();
  }
}

void main() {
  var newer = 0;
  tearDownAll(() => expect(newer, isPositive, reason: 'none was newer'));

  /// Two starts beside what is in the folder, drawn or [only] this.
  Future<void> starts(TestCase tc, [_Found? only]) async {
    final tmp = await Directory.systemTemp.createTemp('lalia_start_');
    final open = <Core>[];
    try {
      final home = '${tmp.path}/home';
      final where = tc.draw(sampled(const ['home', 'relative', 'xdg']));
      final xdg = switch (where) {
        'xdg' => '${tmp.path}/My Data',
        'relative' => 'data',
        _ => null,
      };
      final (data, environment) = testHome(home, xdg: xdg);
      final profile = '$data/lalia-profiles/default';
      final old = await Directory('$data/lalia').create(recursive: true);
      await _oldData(tc, data);
      final before = await _tree(old);

      final _Found found = only ?? tc.draw(sampled(_Found.values));
      var reason = '';
      switch (found) {
        case _Found.nothing:
          break;
        case _Found.prepared:
          await _prepare(tmp.path, profile);
        case _Found.profile || _Found.damaged || _Found.newer || _Found.inUse:
          final core = await foundCore(profile, memberName: 'alice');
          open.add(core);
          if (found != _Found.inUse) await core.close();
          if (found == _Found.damaged) reason = await _damage(tc, profile);
          if (found == _Found.newer) reason = await _update(profile);
      }
      final folder = Directory(profile);
      final spoiled = reason.isEmpty ? null : await _tree(folder);

      // A second start must find what the first one found.
      twice:
      for (var start = 0; start < 2; start++) {
        final waiting = Completer<void>();
        final opening = openCore(
          environment: environment,
          onDraining: waiting.complete,
        );
        if (found == _Found.inUse) {
          // A start that fails instead of waiting must not hang here.
          await Future.any([waiting.future, opening]);
          expect(waiting.isCompleted, isTrue);
          await open.last.close();
        }
        final core = await opening;
        expect(waiting.isCompleted, found == _Found.inUse);
        if (core != null) open.add(core);
        switch (found) {
          case _Found.nothing:
            expect(core, isNull);
            final files = await folder.list().toList();
            expect(files.single.uri, File('$profile/lalia.sqlite3.writer').uri);
          case _Found.prepared:
            expect(core, isNull);
          case _Found.profile || _Found.inUse:
            expect(core, isA<FrbCore>());
            final frames = <Snapshot>[];
            final heard = core!.snapshots.listen(frames.add);
            final view = await core.snapshots.first;
            expect(view.chats.map((c) => c.id), contains('#general'));
            // In use: the next start waits for this one.
            if (found == _Found.profile) await core.close();
            await heard.cancel();
            // Never said at an ordinary start, not even for a moment.
            expect(frames, isNotEmpty);
            expect(frames.map((f) => f.networkReadOnly), everyElement(isNull));
          case _Found.damaged when reason == _damagedPage && core is FrbCore:
            await core.close();
            // This start has written, so there is nothing left to compare.
            break twice;
          case _Found.damaged || _Found.newer:
            final said = switch (core) {
              // The way back is the sign-in.
              LostCore(:final reason) => reason,
              LockedCore(:final reason) => reason,
              FailedCore(:final reason) => reason,
              _ => null,
            };
            expect(said, contains(reason));
            expect(isNewerProfile(message: said!), found == _Found.newer);
            expect(core is LostCore, reason == 'missing or empty');
            expect(core is LockedCore, reason.contains('damaged'));
            // The version before could not open what a newer one has used.
            if (core is FailedCore) {
              expect(endOf(core) == 0, found == _Found.newer);
            }
            final after = await _tree(folder);
            final database = '$profile/lalia.sqlite3';
            for (final MapEntry(:key, :value) in spoiled!.entries) {
              // What is left of a lost database moves into a dated folder.
              final moved =
                  core is LostCore &&
                  const [
                    '',
                    '-wal',
                    '-shm',
                    '-journal',
                  ].any((suffix) => key == '$database$suffix');
              final places = moved
                  ? after.keys.where(
                      (k) =>
                          k.startsWith('$profile/backup-') &&
                          k.endsWith(key.substring(profile.length)),
                    )
                  : [key];
              expect(places.map((k) => after[k]), [value], reason: key);
            }
            if (found == _Found.newer) {
              newer++;
              expect(after, spoiled);
              // The sign-in stops too. It must not take another folder.
              final asked = SignInIo(environment: environment).prepare(
                profile,
                'alice',
                Account(
                  member: '01' * 32,
                  network: '02' * 32,
                  signer: '03' * 32,
                  discord: '1',
                  known: null,
                ),
                (_) {},
              );
              await expectLater(
                asked,
                throwsA(
                  predicate((Object e) => '$e'.contains(reason), 'says why'),
                ),
              );
              expect(await _tree(folder), after);
            }
        }
      }
      if (open.lastOrNull case final LockedCore locked) {
        // It founded its network or lacks its keys, so only a copy helps.
        expect(locked.wayBack, isFalse);
        final next = await openCore(environment: environment, goOn: true);
        expect(next, isA<LockedCore>());
        final after = await _tree(folder);
        for (final MapEntry(:key, :value) in spoiled!.entries) {
          expect(after[key], value, reason: key);
        }
      }
      expect(await _tree(old), before);
    } finally {
      for (final core in open) {
        await core.close();
      }
      await tmp.delete(recursive: true);
    }
  }

  property(
    'a start opens its own profile and leaves the old folder alone',
    starts,
    testCases: 40,
  );

  // Forty draws can miss this one.
  property(
    'a start leaves the profile of a newer Lalia as it is',
    (tc) => starts(tc, _Found.newer),
    testCases: 1,
  );

  test('a start without any folder says what is missing', () async {
    final missing = Platform.isWindows ? 'LOCALAPPDATA' : 'HOME';
    expect(
      await openCore(environment: const {'XDG_DATA_HOME': 'data'}),
      isA<FailedCore>().having((c) => c.reason, 'reason', contains(missing)),
    );
  });

  property('the last choice says which profile opens, or the start stops', (
    tc,
  ) async {
    final tmp = await Directory.systemTemp.createTemp('lalia_current_');
    try {
      final (data, environment) = testHome(tmp.path, xdg: tmp.path);
      final all = Directory('$data/lalia-profiles');
      await all.create(recursive: true);
      // Let the first start restrict the directory before comparing modes.
      expect(startProfile(environment), '${all.path}/default');
      const names = ['default', 'ab12', 'ab12-2'];
      for (final name in names) {
        if (tc.draw(booleans())) await Directory('${all.path}/$name').create();
      }
      final choices = <(int, String)>[];
      for (var n = tc.draw(integers(min: 0, max: 3)); n > 0; n--) {
        final choice = (
          tc.draw(sampled(const [1, 2, 9, 10])),
          tc.draw(sampled(names)),
        );
        choices.add(choice);
        await File('${all.path}/current-${choice.$1}-${choice.$2}').create();
      }
      // Use a different number for AB12: on a case-insensitive volume it
      // must not reuse a valid choice of ab12.
      final damaged = tc.draw(
        sampled(const [
          null, null, 'current', 'current-', 'current-0-ab12', //
          'current--ab12', 'current-1', 'current-3-AB12', 'current.new',
          'current-1-ab12 (1)', 'current-1234567890-ab12',
        ]),
      );
      if (damaged != null) await File('${all.path}/$damaged').create();
      // The highest number counts, and of two the later name.
      final last = choices.fold<(int, String)?>(
        null,
        (a, b) =>
            a == null || b.$1 > a.$1 || b.$1 == a.$1 && b.$2.compareTo(a.$2) > 0
            ? b
            : a,
      );
      final wrong = damaged ?? 'current-${last?.$1}-${last?.$2}';
      final before = await _tree(tmp);
      if (damaged == null && last == null) {
        expect(startProfile(environment), '${all.path}/default');
      } else if (damaged == null &&
          Directory('${all.path}/${last!.$2}').existsSync()) {
        expect(startProfile(environment), '${all.path}/${last.$2}');
      } else {
        final core = await openCore(environment: environment);
        expect(
          core,
          isA<FailedCore>().having(
            (c) => c.reason,
            'reason',
            contains('${all.path}/$wrong names'),
          ),
        );
      }
      expect(await _tree(tmp), before);
      // A folder chosen for one start does not need it.
      environment['LALIA_V2_PROFILE'] = '${tmp.path}/mine';
      expect(startProfile(environment), '${tmp.path}/mine');
    } finally {
      await tmp.delete(recursive: true);
    }
  });

  List<int> saved(String colour) {
    final theme = utf8.encode(
      '{"name":"Lake","colours":{"background":"$colour"}}',
    );
    return utf8.encode(jsonEncode({'theme': base64Encode(theme)}));
  }

  testWidgets('the first chat frame uses one settings read before drafts', (
    t,
  ) async {
    for (final (bytes, background, error) in [
      (saved('#E4EFE9'), Look.light.background, null),
      (saved('#101820'), const Color(0xff101820), null),
      (null, Look.standard.background, null),
      (utf8.encode('{"theme":"?"}'), Look.standard.background, 'theme'),
      (utf8.encode('{'), Look.standard.background, 'cannot be read'),
      (null, Look.standard.background, 'Cannot load'),
    ]) {
      final core = _Writer()
        ..drafts = Completer<List<SavedDraft>>()
        ..settings = bytes
        ..refuse = error == 'Cannot load';
      final screen = await firstScreen(core);
      expect(core.reads, 1);
      final shell = find.byType(Shell);
      await t.pumpWidget(screen);
      final store = t.widget<LaliaApp>(find.byType(LaliaApp)).store;
      expect(store.state.baseline, isFalse);
      expect(core.reads, 1);
      expect(core.writes, 0);
      expect(Look.of(t.element(shell)).background, background);
      expect(store.alertPreferencesReady, isFalse);
      core.drafts!.complete([]);
      await t.pumpAndSettle();
      expect(store.state.baseline, isTrue);
      expect(Look.of(t.element(shell)).background, background);
      expect(store.state.channelPrefs.unreadableTheme, error == 'theme');
      if (error != null && error != 'theme') {
        expect(store.channelError, contains(error));
      } else {
        expect(store.channelError, isNull);
      }
      // Saving the initial chat rereads the file to preserve unknown fields.
      expect(core.reads, 1 + core.writes);
      if (core.refuse) expect(core.writes, 0);
      await t.pumpWidget(const SizedBox());
      await store.close();
      await core.close();
    }
  });

  testWidgets('the wait for another Lalia ends in the saved look', (t) async {
    await t.pumpWidget(waitingScreen());
    expect(find.text(waitsForOther), findsOneWidget);
    final core = _Writer()..settings = saved('#E4EFE9');
    await t.pumpWidget(await firstScreen(core));
    expect(find.text(waitsForOther), findsNothing);
    expect(
      Look.of(t.element(find.byType(Shell))).background,
      Look.light.background,
    );
    final store = t.widget<LaliaApp>(find.byType(LaliaApp)).store;
    await t.pumpAndSettle();
    store.dispatch(const UseLaliaLook());
    await store.flushChannelPreferences();
    expect(store.state.visibleTheme, isNull);
    store.dispatch(const UndoTheme());
    await store.flushChannelPreferences();
    await t.pumpAndSettle();
    expect(
      Look.of(t.element(find.byType(Shell))).background,
      Look.light.background,
    );
    await t.pumpWidget(const SizedBox());
    await store.close();
    await core.close();
  });

  testWidgets('a late settings answer belongs to the closed profile', (
    t,
  ) async {
    final old = _Writer()
      ..reading = Completer<void>()
      ..settings = saved('#101820');
    await t.pumpWidget(
      LaliaStart(const LockedCore('/home/a/default'), goOn: () async => old),
    );
    await t.ensureVisible(find.text('Continue'));
    await t.tap(find.text('Continue'));
    await t.pumpAndSettle();
    expect(old.reads, 1);
    expect(find.byType(Shell), findsNothing);
    await t.pumpWidget(const SizedBox());
    final next = _Writer()..settings = saved('#E4EFE9');
    await t.pumpWidget(await firstScreen(next));
    old.reading!.complete();
    await t.pumpAndSettle();
    expect(old.closed, isTrue);
    expect(old.writes, 0);
    expect(
      Look.of(t.element(find.byType(Shell))).background,
      Look.light.background,
    );
    final store = t.widget<LaliaApp>(find.byType(LaliaApp)).store;
    await t.pumpWidget(const SizedBox());
    await store.close();
    await next.close();
  });

  testWidgets('without a network the window offers to sign in', (t) async {
    await t.pumpWidget(await firstScreen(null));
    expect(find.text('Sign in with Discord'), findsOneWidget);
    expect(find.byType(EditableText), findsOneWidget);
    expect(find.text('Back to your chats'), findsNothing);
  });

  testWidgets('a lost database leads to the sign-in', (t) async {
    await t.pumpWidget(await firstScreen(LostCore('/home/a/default')));
    expect(find.textContaining('backup-'), findsOneWidget);
    expect(find.textContaining('/home/a/default'), findsOneWidget);
    expect(find.text('Sign in with Discord'), findsOneWidget);
    expect(find.text('Back to your chats'), findsNothing);
  });

  testWidgets('with a damaged database the person decides', (t) async {
    var asked = 0;
    Widget start(LockedCore core) => LaliaStart(
      core,
      goOn: () async {
        asked++;
        return LostCore('/home/a/default');
      },
    );
    await t.pumpWidget(start(const LockedCore('/home/a/default')));
    await t.pump();
    expect(find.text('Lalia cannot read its database'), findsOneWidget);
    expect(find.textContaining('in /home/a/default'), findsOneWidget);
    expect(find.textContaining('Starting it again'), findsNothing);
    expect(find.text('Sign in with Discord'), findsNothing);
    // It has the focus, so a key that was meant for something else is safe.
    await t.sendKeyEvent(LogicalKeyboardKey.enter);
    await t.pumpAndSettle();
    expect(find.text(LockedCore.kept), findsOneWidget);
    expect(find.text('Continue'), findsNothing);
    expect(asked, 0);

    await t.pumpWidget(const SizedBox());
    await t.pumpWidget(start(const LockedCore('/home/a/default')));
    await t.ensureVisible(find.text('Continue'));
    await t.tap(find.text('Continue'));
    await t.pumpAndSettle();
    expect(asked, 1);
    expect(find.text('Sign in with Discord'), findsOneWidget);

    // Nobody can bring these back, but the person can go on elsewhere.
    for (final (damage, title, copy, back) in const [
      (
        Damage.founder,
        'Lalia cannot read its database',
        'Only a copy of lalia.sqlite3 helps',
        'no other device can bring its database back',
      ),
      (
        Damage.keys,
        'Lalia cannot read the keys of this device',
        'If you have a copy of identity.cbor',
        // A new device does not get the private chats by itself.
        'come back only if you also use Lalia on another device',
      ),
    ]) {
      await t.pumpWidget(const SizedBox());
      final core = LockedCore('/home/a/default', damage: damage);
      await t.pumpWidget(start(core));
      expect(find.text(title), findsOneWidget);
      expect(find.textContaining(copy), findsOneWidget);
      expect(find.textContaining(back), findsOneWidget);
      expect(find.text('Continue'), findsNothing);
      await t.ensureVisible(find.text('Sign in to a new profile'));
      await t.tap(find.text('Sign in to a new profile'));
      await t.pumpAndSettle();
      expect(find.text('Sign in with Discord'), findsOneWidget);
      expect(asked, 1, reason: 'the profile stays in its place');
    }
  });

  testWidgets('a removed device can sign in again or go back', (t) async {
    final first = _Profile(removed: true);
    final next = _Profile(removed: false);
    await t.pumpWidget(
      LaliaStart(
        first,
        port: () {
          expect(
            first.closed,
            isTrue,
            reason: 'signing in may need its folder',
          );
          return SignInIo(environment: const {});
        },
        open: () async => next,
      ),
    );
    await t.pumpAndSettle();
    expect(find.text(notInNetwork), findsOneWidget);
    // The bar goes from edge to edge also where its words do not fill a line.
    t.view.physicalSize = const Size(12000, 1800);
    addTearDown(t.view.reset);
    await t.pumpAndSettle();
    final words = find.text(notInNetwork);
    final bar = find.ancestor(of: words, matching: find.byType(Material)).first;
    final window = t.getRect(find.byType(LaliaStart)).width;
    expect(t.getRect(words).width, lessThan(window / 2));
    expect(t.getRect(bar).width, window, reason: 'the bar is too narrow');
    await t.tap(find.text('Sign in again'));
    await t.pumpAndSettle();
    expect(find.text('Sign in with Discord'), findsOneWidget);
    await t.tap(find.text('Back to your chats'));
    await t.pumpAndSettle();
    expect(find.text('Sign in with Discord'), findsNothing);
    // In the network there is nothing to say.
    expect(find.text('Sign in again'), findsNothing);
    expect(next.closed, isFalse);
    await t.pumpWidget(const SizedBox());
  });

  testWidgets('signing in again waits until the typed text is saved', (
    t,
  ) async {
    final core = _Writer();
    final disk = Completer<void>();
    await t.pumpWidget(LaliaStart(core));
    await t.pumpAndSettle();
    core.disk = disk.future;
    await t.enterText(composer(generalChannel.id), 'not sent yet');
    core.remove();
    await t.pumpAndSettle();
    await t.tap(find.text('Sign in again'));
    await t.pump();
    await t.pump();
    expect(find.text('Saving before closing…'), findsOneWidget);
    expect(core.closed, isFalse);
    // Pressed again, it still closes once.
    await t.tap(find.text('Sign in again'));
    disk.complete();
    await t.pumpAndSettle();
    expect(core.kept, ['not sent yet']);
    expect(core.closed, isTrue);
    expect(find.text('Sign in with Discord'), findsOneWidget);
  });

  testWidgets('a text that cannot be saved keeps its chat open', (t) async {
    final core = _Writer();
    await t.pumpWidget(LaliaStart(core));
    await t.pumpAndSettle();
    core.breakDisk();
    await t.enterText(composer(generalChannel.id), 'not sent yet');
    core.remove();
    await t.pumpAndSettle();
    await t.tap(find.text('Sign in again'));
    await t.pumpAndSettle();
    expect(core.closed, isFalse);
    expect(find.text('Sign in with Discord'), findsNothing);
    expect(find.textContaining('not sent yet'), findsWidgets);
    // The person can copy it, or make room and leave: that saves it.
    core.disk = Future.value();
    expect(core.kept, isEmpty);
    await t.tap(find.text('Sign in again'));
    await t.pumpAndSettle();
    expect(core.kept, ['not sent yet']);
    expect(core.closed, isTrue);
    expect(find.text('Sign in with Discord'), findsOneWidget);
  });

  testWidgets('a disk that works again gets what is typed next', (t) async {
    final core = _Writer();
    await t.pumpWidget(LaliaStart(core));
    await t.pumpAndSettle();
    final store = t.widget<LaliaApp>(find.byType(LaliaApp)).store;
    final activity = find.descendant(
      of: find.byType(TitleBar),
      matching: find.byType(Scrollable),
    );
    final field = composer(generalChannel.id);
    final before = (t.getRect(activity), t.getRect(field));
    final disk = Completer<void>();
    core.disk = disk.future;
    await t.enterText(field, 'one');
    await t.pumpAndSettle();
    expect(store.savingDrafts, isTrue);
    expect(byId('status'), findsNothing);
    expect((t.getRect(activity), t.getRect(field)), before);
    disk.completeError(const CoreFailure('The disk is full.'));
    await t.pumpAndSettle();
    expect(core.kept, isEmpty);
    expect(store.draftError, isNotNull);
    final status = t.getSemantics(byId('status')).getSemanticsData();
    expect(status.label, store.draftError);
    await t.enterText(field, 'one two');
    await t.pumpAndSettle();
    expect(store.draftError, isNotNull, reason: 'still not saved');
    core.disk = Future.value();
    await t.enterText(field, 'one two three');
    await t.pumpAndSettle();
    expect(core.kept, ['one two three'], reason: 'the person only typed on');
    expect(store.draftError, isNull);
    expect(byId('status'), findsNothing);
    expect((t.getRect(activity), t.getRect(field)), before);
  });

  testWidgets('a disk that never works again does not bar the sign-in', (
    t,
  ) async {
    final core = _Writer();
    await t.pumpWidget(LaliaStart(core));
    await t.pumpAndSettle();
    core.breakDisk();
    await t.enterText(composer(generalChannel.id), 'not sent yet');
    core.remove();
    await t.pumpAndSettle();
    await t.tap(find.text(signInAgain));
    await t.pumpAndSettle();
    expect(core.closed, isFalse);
    expect(find.textContaining('not sent yet'), findsWidgets);
    expect(
      find.text(
        'Lalia could not save what you typed last. '
        'Press “Sign in again” once more to go on without it.',
      ),
      findsOneWidget,
    );
    await t.tap(find.text(signInAgain));
    await t.pumpAndSettle();
    expect(core.closed, isTrue);
    expect(find.text('Sign in with Discord'), findsOneWidget);
  });

  testWidgets('a disk that never works again does not bar the setup', (
    t,
  ) async {
    final core = _Writer();
    final store = Store(core, clientId: 'a');
    var setups = 0;
    await t.pumpWidget(
      LaliaApp(store: store, onOpenSetup: ({required showAlerts}) => setups++),
    );
    await t.pumpAndSettle();
    core.breakDisk();
    await t.enterText(composer(generalChannel.id), 'not sent yet');
    Future<void> press() async {
      store.dispatch(const OpenNetworkSetup());
      await t.pumpAndSettle();
      await t.tap(find.text(setupButton(alerts: false)));
      // Once it has left, it shows that it is closing, until the setup comes.
      for (var i = 0; i < 5; i++) {
        await t.pump();
      }
    }

    await press();
    expect(setups, 0);
    expect(core.closed, isFalse);
    expect(find.textContaining('Press “Open account setup”'), findsOneWidget);
    store.dispatch(const Escape());
    await press();
    expect(setups, 1);
    expect(core.closed, isTrue);
  });

  testWidgets('signing in again that fails says what helps', (t) async {
    final core = _Writer()..ends = false;
    await t.pumpWidget(LaliaStart(core));
    await t.pumpAndSettle();
    core.remove();
    await t.pumpAndSettle();
    await t.tap(find.text(signInAgain));
    await t.pumpAndSettle();
    expect(
      t.takeException(),
      isA<FileSystemException>(),
      reason: 'for the log',
    );
    expect(
      find.text(
        'Could not close chat cleanly. Restart Lalia to sign in again.',
      ),
      findsOneWidget,
    );
  });

  property('no way out loses words that it did not name before', (tc) async {
    // The first is the window itself.
    final ways = [
      null,
      signInAgain,
      setupButton(alerts: false),
      'Switch network',
    ];
    final core = _Writer();
    final store = Store(core, clientId: 'a');
    await store.flushDrafts();
    final chat = generalChannel.id;
    store.dispatch(SelectChat(chat));
    var typed = '';
    // The way that was refused since the last typing.
    (String?,)? named;
    // Mostly there is something to lose, or the first way out is the end.
    if (tc.draw(integers(min: 0, max: 3)) != 0) core.breakDisk();
    const deeds = [
      ...['type', 'type', 'type', 'leave', 'leave', 'leave'],
      ...['clear', 'break', 'mend'],
    ];
    for (var i = 0; i < 20 && !core.closed; i++) {
      switch (i == 0 ? 'type' : tc.draw(sampled(deeds))) {
        case 'type':
          typed = 'text $i';
          named = null;
          store.dispatch(DraftChanged(chat, typed, 0, 0));
        case 'clear':
          typed = '';
          named = null;
          store.dispatch(DraftChanged(chat, typed, 0, 0));
        case 'break':
          core.breakDisk();
        case 'mend':
          core.disk = Future.value();
        case 'leave':
          final way = tc.draw(sampled(ways));
          final left = await store.requestExit(
            button: way,
            closeWindow: core.close,
          );
          final lost = typed.isNotEmpty && !core.kept.contains(typed);
          expect(left, !lost || named == (way,), reason: '$way: "$typed"');
          expect(core.closed, left);
          if (left) break;
          named = (way,);
          expect(store.state.dialog, isA<DraftsDialog>());
          expect(store.state.conv(chat).draft, typed);
          expect(
            store.exitWarning,
            contains(way == null ? 'Close the window' : 'Press “$way”'),
          );
      }
    }
    await store.close();
  });

  testWidgets('a failed start shows its reason', (t) async {
    await t.pumpWidget(
      await firstScreen(FailedCore('Could not start Lalia: why')),
    );
    await t.pump();
    expect(find.textContaining('Could not start Lalia: why'), findsOneWidget);
    // Nothing here leads to another profile.
    expect(find.textContaining('Sign in'), findsNothing);
  });
}
