import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart' show Size, TargetPlatform, TextField;
import 'package:flutter/services.dart' show MethodCall;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/friend_folders_io.dart';
import 'package:lalia/core/network_pairing.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/desktop_files.dart';
import 'package:lalia/ui/friend_networks.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/player.dart';

final _one = '1' * 64, _two = '${'1' * 8}${'2' * 56}';
final _me = 'a' * 64, _sam = 'b' * 64;
final _here = '3' * 64, _there = '4' * 64;

Snapshot _view(String network, {int rev = 1, bool ringing = false}) =>
    Snapshot.fromJson({
      'network_id': network,
      'local_endpoint': _here,
      'rev': rev,
      'online': false,
      'direct_messages': true,
      'routes': <String, Object?>{},
      'network_members': {_here: _me, _there: _sam},
      'network_names': {
        _here: {'account': _me, 'self_name': network == _one ? 'Lee' : 'Jo'},
        _there: {'account': _sam, 'self_name': 'Sam'},
      },
      'chats': [generalChannel.toJson()],
      'rows': <Object?>[],
      if (ringing) ...{
        'voice_runner': 'connected',
        'voice_call': {'generation': 1, 'phase': 'ringing', 'root': '8' * 64},
      },
    });

class _Profiles implements FriendProfiles {
  @override
  String get profile => 'first';
  Future<Snapshot> saved = Future.value(_view(_two));
  final opened = <FriendProfile>[];
  @override
  Future<Snapshot> friends(String path) => saved;
  @override
  Future<Core> openProfile(FriendProfile expected) async {
    opened.add(expected);
    return Staged();
  }
}

class _Folders implements FriendFolders {
  final stored = <FriendProfile>{};
  bool writable = true;
  bool reset = false;

  @override
  Future<FriendFolderList> read() async {
    final result = (folders: {...stored}, reset: reset);
    reset = false;
    return result;
  }

  @override
  Future<FriendFolderList> save(
    FriendProfile profile, {
    required bool remove,
  }) async {
    if (!writable) throw const FileSystemException();
    if (remove) {
      stored.remove(profile);
    } else {
      stored.add(profile);
    }
    return read();
  }
}

void main() {
  test(
    'private shortcuts survive restart; stale edits preserve other bindings',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-friends-');
      addTearDown(() => root.delete(recursive: true));
      LocalFriendFolders open() => LocalFriendFolders(
        environment: {
          'XDG_STATE_HOME': root.path,
          'HOME': '${root.path}/unused',
        },
      );
      final a = (
        path: '/home/a b/🌲',
        network: _one,
        endpoint: _here,
        account: _me,
      );
      final b = (
        path: '/second',
        network: _two,
        endpoint: _here,
        account: _sam,
      );
      final first = open(), other = open();
      expect((await first.read()).folders, isEmpty);
      expect(await root.list().isEmpty, isTrue);
      await first.save(a, remove: false);
      expect((await open().read()).folders, {a});
      await other.save(b, remove: false);
      await first.save(a, remove: true);
      expect((await open().read()).folders, {b});
      final changed = (
        path: b.path,
        network: b.network,
        endpoint: b.endpoint,
        account: _me,
      );
      await expectLater(
        other.save(changed, remove: false),
        throwsFormatException,
      );
      await other.save(changed, remove: true);
      expect((await open().read()).folders, {b});
      final file = File('${root.path}/lalia/friends.json');
      expect(file.statSync().mode & 0x3f, 0);
      expect(file.parent.statSync().mode & 0x3f, 0);
      final dir = file.parent.path;
      expect((await Process.run('chmod', ['0755', dir])).exitCode, 0);
      expect((await other.read()).folders, {b});
      expect(file.parent.statSync().mode & 0x1ff, 0x1c0);
      await file.writeAsString('[[1]]');
      expect((await first.save(a, remove: false)).reset, isTrue);
      expect((await open().read()).folders, {a});
      final backup = file.parent.listSync().whereType<Directory>().single;
      expect(backup.statSync().mode & 0x3f, 0);
      expect(File('${backup.path}/friends.json').readAsStringSync(), '[[1]]');
      expect((await Process.run('chmod', ['0644', file.path])).exitCode, 0);
      final reset = await open().read();
      expect(reset.reset, isTrue);
      expect(reset.folders, isEmpty);
      expect((await other.read()).reset, isFalse);
      expect(file.existsSync(), isFalse);
      final target = File('${root.path}/separate')
        ..writeAsStringSync('untouched');
      Link(file.path).createSync(target.path);
      expect((await other.save(b, remove: false)).reset, isTrue);
      expect((await first.read()).folders, {b});
      expect(target.readAsStringSync(), 'untouched');
      file.deleteSync();
      Directory(file.path).createSync();
      expect((await first.read()).reset, isTrue);
      expect((await first.save(a, remove: false)).reset, isFalse);
      expect((await other.read()).folders, {a});
      final moved = file.parent.renameSync('$dir-kept');
      expect((await Process.run('chmod', ['0755', moved.path])).exitCode, 0);
      Link(dir).createSync(moved.path);
      await expectLater(first.read(), throwsA(isA<FileSystemException>()));
      expect(moved.statSync().mode & 0x1ff, 0x1ed);
    },
  );

  testWidgets(
    'relaunch rechecks saved folders; Remove forgets only on success',
    (t) async {
      final folders = _Folders()..reset = true;
      final profiles = _Profiles();
      final core = Staged();
      final store = Store(core, clientId: 'a');
      addTearDown(store.dispose);
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        desktopPaths,
        (call) async => 'second',
      );
      Future<void> launch() async {
        final networks = FriendNetworks(
          profiles,
          {},
          (_) => throw StateError('unexpected switch'),
          (_) => fail('unexpected chat'),
          folders: folders,
        );
        await t.pumpWidget(LaliaApp(store: store, networks: networks));
        store.dispatch(const OpenMembers(friends: true));
        await t.pumpAndSettle();
      }

      core.out.add(_view(_one));
      await t.pump();
      await launch();
      final reset = find.text(
        'Saved network folders could not be read and were reset',
      );
      expect(reset, findsOneWidget);
      await t.tap(find.text('Add network…'));
      await t.pumpAndSettle();
      expect(reset, findsNothing);
      expect(folders.stored.single.network, _two);
      store.dispatch(const Escape());
      await t.pumpAndSettle();
      profiles.saved = Future.value(_view('9' * 64));
      folders.stored.add((
        path: 'first/',
        network: _one,
        endpoint: _here,
        account: _me,
      ));
      await launch();
      expect(reset, findsNothing);
      await t.tap(find.text('Remove current network shortcut'));
      await t.pumpAndSettle();
      expect(folders.stored.single.network, _two);
      expect(find.textContaining('Unavailable'), findsOneWidget);
      expect(find.textContaining('Saved roster'), findsNothing);
      folders.writable = false;
      await t.tap(find.text('Remove'));
      await t.pumpAndSettle();
      expect(find.textContaining('Could not remove'), findsOneWidget);
      expect(folders.stored, hasLength(1));
      folders.writable = true;
      await t.tap(find.text('Remove'));
      await t.pumpAndSettle();
      expect(folders.stored, isEmpty);
      expect(find.text('Remove'), findsNothing);
    },
  );

  testWidgets(
    'same name and account in two profiles: switch only the selected row',
    (t) async {
      t.view.devicePixelRatio = 1;
      t.view.physicalSize = const Size(370, 720);
      addTearDown(t.view.reset);
      final profiles = _Profiles();
      final core = Staged();
      final first = Store(core, clientId: 'one');
      final shown = Completer<Store>();
      final networks = FriendNetworks(profiles, {}, (core) {
        final next = Store(core, clientId: 'two');
        if (core is Staged) core.out.add(_view(_two));
        return next;
      }, shown.complete);
      final messenger = t.binding.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(
        desktopPaths,
        (call) async => 'second',
      );
      await t.pumpWidget(LaliaApp(store: first, networks: networks));
      core.out.add(_view(_one));
      first.dispatch(const OpenMembers(friends: true));
      await t.pumpAndSettle();
      await t.tap(find.text('Add network…'));
      await t.pumpAndSettle();
      final target = networks.remembered.single;
      expect(target.network, _two);
      await t.enterText(find.byType(TextField).hitTestable(), 'Sam');
      await t.pumpAndSettle();
      expect(find.text('2 matches'), findsOneWidget);
      expect(
        find.textContaining('Current network · \u2068Lee\u2069'),
        findsOneWidget,
      );
      expect(
        find.textContaining('Network 1 · Saved roster · \u2068Jo\u2069'),
        findsOneWidget,
      );
      final saved = find.byTooltip('Switch network to message \u2068Sam\u2069');
      expect(saved, findsOneWidget);
      core.out.add(_view(_one, rev: 2, ringing: true));
      await t.pumpAndSettle();
      await t.tap(saved);
      expect(profiles.opened, isEmpty);
      core.out.add(_view(_one, rev: 3));
      await t.pumpAndSettle();
      await t.tap(saved);
      await t.pump();
      final next = await shown.future;
      addTearDown(next.dispose);
      await t.pumpWidget(LaliaApp(store: next));
      await t.pumpAndSettle();
      expect(profiles.opened, [target]);
      expect(next.state.activeChat, '@$_sam');
      expect(next.state.core.networkId, _two);
      expect(networks.remembered.single.network, _one);
      expect(core.asked('submit'), isEmpty);
      await messenger.handlePlatformMessage(
        desktopPaths.name,
        desktopPaths.codec.encodeMethodCall(
          const MethodCall('timeZoneChanged'),
        ),
        null,
      );
      expect(next.zoneRevision, 1);
      expect(first.zoneRevision, 0);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('a cancelled visit or a replaced folder cannot offer Message', (
    t,
  ) async {
    final profiles = _Profiles();
    final pending = Completer<Snapshot>();
    profiles.saved = pending.future;
    final networks = FriendNetworks(
      profiles,
      {},
      (_) => throw StateError('unexpected switch'),
      (_) => fail('unexpected chat'),
    );
    final core = Staged();
    final store = Store(core, clientId: 'a');
    addTearDown(store.dispose);
    t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      desktopPaths,
      (call) async => 'second',
    );
    await t.pumpWidget(LaliaApp(store: store, networks: networks));
    core.out.add(_view(_one));
    store.dispatch(const OpenMembers(friends: true));
    await t.pumpAndSettle();
    await t.tap(find.text('Add network…'));
    await t.pumpAndSettle();
    store.dispatch(const Escape());
    await t.pumpAndSettle();
    pending.complete(_view(_two));
    await t.pumpAndSettle();
    expect(networks.remembered, isEmpty);
    networks.remembered.add((
      path: 'second',
      network: _two,
      endpoint: _here,
      account: _me,
    ));
    profiles.saved = Future.value(_view('9' * 64));
    store.dispatch(const OpenMembers(friends: true));
    await t.pumpAndSettle();
    expect(find.textContaining('Unavailable'), findsOneWidget);
    expect(
      find.byTooltip('Switch network to message \u2068Sam\u2069'),
      findsNothing,
    );
    await t.tap(find.text('Remove'));
    await t.pumpAndSettle();
    expect(networks.remembered, isEmpty);
  });
}
