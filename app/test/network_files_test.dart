import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers, sampled;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/desktop_files.dart';
import 'package:lalia/ui/general_watch.dart';
import 'package:lalia/ui/inline_image.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/path_io.dart' show downloadPath;
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/invariants.dart' show checkShared;
import 'support/player.dart' show Staged;

const _chat = '#general';
final _studio = '#native-${'1' * 64}';
final _other = '#native-${'2' * 64}';
Map<String, Object?> _studios({bool listed = true, bool writable = true}) => {
  'native_channels': writable,
  'file_offer_chats': [_chat, if (listed) _studio, _other],
  'chats': [
    {...generalChannel.toJson(), 'encrypted': true},
    for (final id in [if (listed) _studio, _other])
      Chat(
        id: id,
        name: '#Studio (${id.substring(8, 16)})',
        kind: 'channel',
        encrypted: true,
      ).toJson(),
  ],
};
final _local = 'a' * 64;
final _author = 'b' * 64;
final _event = 'c' * 64;
final _key = (chat: _chat, sender: _author, id: _event);
final _peer = '2' * 64;
final _dm = '@$_peer';
final _direct = {
  'direct_messages': true,
  'direct_files': true,
  'network_members': {_local: '1' * 64, _author: _peer},
  'network_names': {
    _author: {'account': _peer, 'self_name': 'Mira'},
  },
  'chats': [
    {...generalChannel.toJson(), 'encrypted': true},
    Chat(id: _dm, name: '@Mira', kind: 'dm', encrypted: true).toJson(),
  ],
  'watch_chats': [_chat, _dm],
  'watch_available': true,
  'watch_stream': 'ready',
  'watch': null,
};

const _folder = {'max_bytes': 2048};
const _listing = {
  ..._folder,
  'page': {
    'revision': 4,
    'offset': 0,
    'limit': 50,
    'sort': 'name',
    'total': 2,
    'stale': false,
    'skipped': 0,
    'breadcrumbs': [],
    'entries': [
      {'kind': 'other', 'name': 'report.zip', 'size': 24, 'modified': 1},
      {'kind': 'folder', 'name': 'Private plans', 'size': 0, 'modified': 2},
    ],
  },
};
final _digest = 'f' * 64;
final _review = {
  'id': 'opaque',
  'chat': _chat,
  'recipient': _chat,
  'filename': 'report.zip',
  'blob': {'id': _digest, 'size': 24},
  'retention': 'separate_approval',
};

LibraryDialog _browser(Store store) => switch (store.state.dialog) {
  final LibraryDialog d => d,
  _ => fail('Expected an open folder'),
};

// The client ID identifies the post in this view; the signed event ID
// identifies the file across views and in every subsequent action.
class _Network extends Staged {
  int rev = 0;

  void push({
    int? seq,
    String chat = _chat,
    bool outgoing = false,
    List<String>? offers = const [_chat],
    List<String>? controls,
    String download = 'offered',
    Map<String, Object?> card = const {},
    Map<String, Object?> extra = const {},
  }) {
    final sender = outgoing ? _local : _author;
    final post = Row(
      chat: chat,
      author: outgoing ? localMember : sender,
      id: outgoing ? 't-1' : '$sender:t-1',
      eventId: _event,
      text: card['filename']?.toString() ?? 'report.zip',
      status: outgoing ? 'queued' : 'received',
      file: FileRef(sender: sender, id: _event),
    );
    out.add(
      Snapshot.decode(
        jsonEncode({
          'rev': ++rev,
          'seq': seq,
          'online': true,
          'network_id': 'd' * 64,
          'local_endpoint': _local,
          'network_names': {
            _author: {'self_name': 'Mira'},
          },
          'default_chat': _chat,
          'chats': [
            {...generalChannel.toJson(), 'encrypted': true},
            safeChannel.toJson(),
          ],
          'routes': {
            _author: {'status': 'online'},
          },
          'rows': [if (controls != null) post.toJson()],
          'file_offer_chats': ?offers,
          'files': [
            if (controls != null)
              {
                'chat': chat,
                'id': _event,
                'post_id': post.id,
                'sender': sender,
                'recipient': chat,
                'outgoing': outgoing,
                'filename': 'report.zip',
                'blob': {'id': 'e' * 64, 'size': 24},
                'access': 'open',
                'download': download,
                'bytes': download == 'cached' ? 24 : 0,
                'retryable': false,
                'sender_online': true,
                'source_status': 'allowed',
                'retention': 'unrequested',
                'recorder': '',
                'can_approve': false,
                'recorder_online': false,
                'controls': controls,
                ...card,
              },
          ],
          ...extra,
        }),
      ),
    );
  }

  List<Object?> get actions => [
    for (final (command, _) in asked('file')) command.args['action'],
  ];

  void image({
    int? seq,
    String? hex,
    String? digest,
    Map<String, Object?> extra = const {},
  }) {
    push(
      seq: seq,
      controls: ['preview', 'open', 'export'],
      download: 'cached',
      card: {
        'filename': 'light.PNG',
        'bytes': _png.length ~/ 2,
        'blob': {'id': digest ?? _digest, 'size': _png.length ~/ 2},
      },
      extra: {'file_preview': ?hex, ...extra},
    );
  }

  List<Object?> get folderActions => [
    for (final (command, _) in asked('library')) command.args['action'],
  ];

  void folder(
    Map<String, Object?> view, {
    int? seq,
    Map<String, Object?> extra = const {},
  }) {
    push(seq: seq, extra: {'library': view, ...extra});
  }

  void measure(Store store, {String chat = _chat}) {
    final directory = chat == _chat ? const <String, Object?>{} : _studios();
    folder(_folder, extra: directory);
    store.dispatch(SelectChat(chat));
    store.dispatch(AttachFile(chat));
    store.dispatch(const BrowseLibrary());
    store.dispatch(
      LibraryAct(_browser(store), const LibraryChoose('/private')),
    );
    folder(_listing, seq: asked('library').last.$2, extra: directory);
    store.dispatch(
      LibraryAct(
        _browser(store),
        LibraryMeasure(store.state.core.library!.page!, 'report.zip', chat),
      ),
    );
    folder(
      {..._listing, 'busy': 'measuring'},
      seq: asked('library').last.$2,
      extra: directory,
    );
  }
}

Finder _path(String kind) => find.descendant(
  of: byId('file-$kind-path'),
  matching: find.byType(TextField),
);

Future<void> _drop(WidgetTester tester, Offset point, String data) async {
  await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
    desktopPaths.name,
    desktopPaths.codec.encodeMethodCall(
      MethodCall('drop', [point.dx.round(), point.dy.round(), data]),
    ),
    null,
  );
  await tester.pumpAndSettle();
}

// Solid black, one bit per pixel. The wide samples differ by one column.
const _png =
    '89504e470d0a1a0a0000000d4948445200000001000000010100000000376ef924'
    '0000000a49444154789c636000000002000148afa4710000000049454e44ae426082';

void main() {
  testWidgets('switching to a file or note uses only the live listing', (
    tester,
  ) async {
    final core = _Network();
    final store = await pumpApp(tester, core: core);
    const note = Doc(
      chat: _chat,
      id: 'notes',
      title: 'Weekend',
      text: 'Ridge trail',
      revision: 1,
      saved: true,
      pending: false,
      shared: 0,
      retained: 0,
      editable: true,
      editTokens: true,
      editors: [],
      from: 1,
    );
    void list() => core.push(
      controls: ['download'],
      extra: {
        'docs': [note.toJson()],
      },
    );
    list();
    await tester.pumpAndSettle();
    await chord(tester, LogicalKeyboardKey.keyK, control: true);
    await tester.pumpAndSettle();
    tester.testTextInput.enterText('report');
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(
      store.state.dialog,
      isA<FilesDialog>().having((d) => d.first, 'first', _key),
    );
    expect(core.actions, isEmpty);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    await chord(tester, LogicalKeyboardKey.keyK, control: true);
    await tester.pumpAndSettle();
    tester.testTextInput.enterText('ridge');
    await tester.pumpAndSettle();
    expect(byId('picker-note:#general:notes'), findsOneWidget);
    core.push();
    await tester.pumpAndSettle();
    expect(find.text('No matches'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    expect(store.state.dialog, isA<PickerDialog>());
    list();
    await tester.pumpAndSettle();
    await tester.tap(byId('picker-note:#general:notes'));
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull);
    expect(store.state.notes[store.state.activeChat]?.text, note.text);
  });

  final linux = TargetPlatformVariant.only(TargetPlatform.linux);
  void singleFileRunner(WidgetTester tester) {
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      desktopPaths,
      (call) async {
        expect(call.method, 'openFiles');
        throw MissingPluginException();
      },
    );
  }

  testWidgets(
    'DM review names the recipient and distinguishes offline offers from downloads',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.push(
        extra: {
          ..._direct,
          'use_couriers': true,
          'couriers_disclosed': false,
          'library': _folder,
        },
      );
      store.dispatch(SelectChat(_dm));
      await tester.pumpAndSettle();
      await tester.enterText(composer(_dm), 'draft');
      await clickButton(tester, 'attach:$_dm');
      expect(find.textContaining('Sharing privately with'), findsOneWidget);
      expect(find.textContaining('Mira', findRichText: true), findsWidgets);
      expect(find.textContaining('Devices on both accounts'), findsOneWidget);
      expect(find.textContaining('Everyone in this network'), findsNothing);
      expect(byId('folders-attach'), findsNothing);
      expect(byId('library-open'), findsNothing);
      await tester.enterText(_path('offer'), '/private/score.png');
      await clickButton(tester, 'file-offer-save');
      expect(
        find.textContaining('Couriers deliver the file offer.'),
        findsOneWidget,
      );
      expect(core.actions, isEmpty);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(store.state.dialog, isNull);
      expect(store.state.conv(_dm).draft, 'draft');
      expect(core.actions, isEmpty);
    },
  );

  testWidgets(
    'a private image waits for its sender, never offers Watch and retires on block',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.push(
        chat: _dm,
        controls: ['cancel'],
        download: 'waiting',
        card: {'sender_online': false},
        extra: _direct,
      );
      store.dispatch(SelectChat(_dm));
      await tester.pumpAndSettle();
      expect(
        find.textContaining(RegExp('Waiting for .*Mira.* to come online')),
        findsOneWidget,
      );
      void cached({int? seq, Map<String, Object?> extra = const {}}) =>
          core.push(
            chat: _dm,
            seq: seq,
            controls: ['preview', 'open', 'export'],
            download: 'cached',
            card: {'filename': 'photo.png'},
            extra: {
              ..._direct,
              if (seq != null) 'file_preview': '00' * 24,
              ...extra,
            },
          );
      cached();
      await tester.pumpAndSettle();
      final card = store.state.filesOf(_dm).single;
      expect(store.state.core.generalMediaFiles, isEmpty);
      expect(store.canHostFile(card), isFalse);
      expect(store.state.generalWatchFile(generalMediaId(card), _dm), isNull);
      expect(store.state.hasFolders(_dm), isFalse);
      cached(
        extra: {
          'network_members': {
            _local: '1' * 64,
            _author: '3' * 64,
            '9' * 64: _peer,
          },
          'network_names': {
            _author: {'account': '3' * 64, 'self_name': 'Mira'},
          },
        },
      );
      expect(store.state.filesOf(_dm), isEmpty);
      cached();
      await tester.pumpAndSettle();
      expect(core.actions.single, {
        'op': 'preview',
        'chat': _dm,
        'sender': _author,
        'id': _event,
      });
      final seq = core.asked('file').single.$2;
      for (final restriction in [
        {
          'blocked_accounts': [_peer],
        },
        {
          'direct_files': false,
          'file_offer_chats': [_dm],
        },
        {'network_read_only': 'Update required'},
        {
          'network_members': {_local: '1' * 64},
        },
      ]) {
        cached(extra: restriction);
        expect(store.state.filesOf(_dm), isEmpty);
        expect(store.state.core.fileOf(store.state.core.rows.single), isNull);
        expect(store.state.canAttachIn(_dm), isFalse);
        store.dispatch(ShowFileImage(card));
      }
      cached(seq: seq);
      expect(store.state.imageFor(card), isNull);
      expect(core.actions, hasLength(1));
      await tester.pumpAndSettle();
      expect(find.byType(InlineImage), findsNothing);
    },
  );
  test('image previews check the header before fitting the first frame', () async {
    const wide =
        '89504e470d0a1a0a0000000d4948445200001000000000010100000000765a56d1'
        '0000000e49444154789c63601805231a000002010001c1a40c080000000049454e44ae426082';
    const over =
        '89504e470d0a1a0a0000000d494844520000100100000001010000000099983def'
        '0000000e49444154789c63601805231b0000020200016595b9e50000000049454e44ae426082';
    for (final (data, width) in [(_png, 1), (wide, 960)]) {
      final image = (await decodeInlineImage(data, () => true))!;
      addTearDown(image.dispose);
      expect((image.width, image.height), (width, 1));
    }
    expect(await decodeInlineImage(wide, () => false), isNull);
    final original = (await decodeInlineImage(
      wide,
      () => true,
      original: true,
    ))!;
    addTearDown(original.dispose);
    expect((original.width, original.height), (4096, 1));
    await expectLater(
      decodeInlineImage(over, () => true, original: true),
      throwsFormatException,
    );
    for (final data in [over, '474946383961', '${_png}xx', 'ffd8ff0']) {
      await expectLater(
        decodeInlineImage(data, () => true),
        throwsFormatException,
      );
    }
  });

  testWidgets(
    'a cached image needs its own receipt; a failed decode keeps Save and Hide',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.image(hex: _png);
      await tester.pumpAndSettle();
      expect(find.byType(InlineImage), findsNothing);
      expect(core.actions.single, {'op': 'preview', ..._commandKey});
      final seq = core.asked('file').single.$2;
      core.image(seq: seq, hex: '0' * _png.length);
      await tester.pumpAndSettle();
      expect(find.text('Image preview unavailable.'), findsOneWidget);
      await tester.longPress(find.text('Image preview unavailable.'));
      await tester.pumpAndSettle();
      expect(find.text('Save as…'), findsOneWidget);
      expect(find.text('Show in folder'), findsNothing);
      await tester.tap(find.text('Hide image'));
      await tester.pumpAndSettle();
      core.image();
      await tester.pumpAndSettle();
      expect(find.byType(InlineImage), findsNothing);
      expect(store.state.dialog, isNull);
      expect(core.actions, hasLength(1));
      await clickButton(tester, 'file-action:preview:$_chat:$_author:$_event');
      expect(core.actions, hasLength(2));
      expect(core.asked('file').last.$2, isNot(seq));
    },
  );

  testWidgets('only a successful export exposes its chosen folder', (
    tester,
  ) async {
    final core = _Network();
    final opened = <Uri>[];
    final store = await pumpApp(
      tester,
      core: core,
      launch: (uri) async {
        opened.add(uri);
        return true;
      },
    );
    core.image();
    await tester.pumpAndSettle();
    core.image(seq: core.asked('file').single.$2, hex: _png);
    await tester.pumpAndSettle();
    final file = store.state.file(_key)!;
    Future<void> menu() async {
      await tester.tap(byId('image-actions:$_chat:$_author:$_event'));
      await tester.pumpAndSettle();
    }

    await menu();
    expect(find.text('Show in folder'), findsNothing);
    await tester.tap(find.text('Save as…'));
    await tester.pumpAndSettle();
    await tester.enterText(_path('export'), '/my pictures/sky.png');
    await tester.pump();
    await clickButton(tester, 'file-export-save');
    expect(store.state.savedPath(file), isNull);
    core.image(
      seq: core.asked('file').last.$2,
      extra: {'file_path': '/other/secret'},
    );
    await tester.pumpAndSettle();
    expect(opened, isEmpty);
    await menu();
    await tester.tap(find.text('Show in folder'));
    await tester.pumpAndSettle();
    expect(opened, [Uri.file('/my pictures/')]);
    expect(jsonEncode(store.state.toJson()), isNot(contains('my pictures')));
    core.push();
    core.image();
    store.dispatch(ShowSavedFolder(file));
    expect(opened, hasLength(1));
  });

  testWidgets(
    'two inline images share the verifier, not their receipts or Hide',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.image();
      final first = store.state.file(_key)!;
      final post = store.state.core.rows.single;
      final second = 'e' * 64;
      final rows = [
        post.toJson(),
        {
          ...post.toJson(),
          'event_id': second,
          'id': 'second',
          'file': FileRef(sender: _author, id: second).toJson(),
        },
      ];
      final files = [
        first.toJson(),
        {
          ...first.toJson(),
          'id': second,
          'post_id': 'second',
          'filename': 'other.png',
        },
      ];
      void frame([int? seq]) => core.image(
        seq: seq,
        hex: _png,
        extra: {'rows': rows, 'files': files},
      );
      frame();
      await tester.pumpAndSettle();
      final request = core.asked('file').single;
      frame(request.$2);
      await tester.pumpAndSettle();
      expect(find.byType(InlineImage), findsOneWidget);
      expect(core.actions, hasLength(2));
      expect(core.actions.last, isNot(core.actions.first));
      frame(core.asked('file').last.$2);
      await tester.pumpAndSettle();
      expect(find.byType(InlineImage), findsNWidgets(2));
      final shown = store.state.imageFor(first)!;
      store.dispatch(HideFileImage(shown.seq));
      frame();
      await tester.pumpAndSettle();
      expect(
        tester.widget<InlineImage>(find.byType(InlineImage)).name,
        'other.png',
      );
      expect(core.actions, hasLength(2));
    },
  );

  test('a withdrawn preview never returns with its card or a late reply', () {
    final core = _Network();
    final store = Store(core, clientId: 't');
    addTearDown(store.dispose);
    core.image();
    final card = store.state.file(_key)!;
    final show = ShowFileImage(card);
    final offered = card.toJson();
    final other = {
      ...offered,
      'blob': {'id': 'a' * 64, 'size': card.blob.size},
    };
    for (final files in [
      [other],
      [offered, other],
      [
        {...offered, 'post_rejected': true},
      ],
      [
        {...offered, 'download': 'fetching'},
      ],
      [
        {...offered, 'bytes': card.bytes - 1},
      ],
      [
        {...offered, 'access': 'unavailable'},
      ],
      [
        {...offered, 'filename': 'light.png.exe'},
      ],
    ]) {
      core.image(extra: {'files': files});
      store.dispatch(show);
      store.dispatch(FileAct(_key, 'preview'));
      expect(core.actions, isEmpty);
    }
    core.image();
    for (final withdraw in <void Function(int)>[
      (_) => core.push(),
      (_) => core.image(digest: 'a' * 64),
      (_) => core.image(extra: {'network_read_only': 'Update required'}),
      (seq) => store.dispatch(HideFileImage(seq)),
    ]) {
      store.dispatch(show);
      final seq = core.asked('file').last.$2;
      expect(store.state.diskBusy, isTrue);
      withdraw(seq);
      core.image();
      core.image(seq: seq, hex: _png);
      expect(store.state.imageFor(card), isNull);
      expect(store.state.diskBusy, isFalse);
    }
    store.dispatch(show);
    final seq = core.asked('file').last.$2;
    core.image(seq: seq + 100, hex: _png);
    expect(store.state.imageFor(card)?.hex, isNull);
    core.image(seq: seq, hex: _png);
    expect(store.state.imageFor(card)?.hex, _png);
    expect(store.state.core.filePreview, isNull);
    expect(jsonEncode(store.state.toJson()), isNot(contains(_png)));
    core.image(seq: seq, hex: '0' * _png.length);
    expect(store.state.imageFor(card)?.hex, _png);
    core.push();
    core.image();
    expect(store.state.imageFor(card), isNull);
    store.dispatch(show);
    core.image(seq: core.asked('file').last.$2, hex: _png);
    store.dispatch(const CoreStopped('closed'));
    expect(store.state.imageFor(card), isNull);
  });
  testWidgets(
    'desktop paste and drop require confirmation of the current selection',
    (tester) async {
      await checkProperty((tc) async {
        final core = _Network();
        final store = await pumpApp(tester, core: core, disposeAtEnd: false);
        try {
          core.push();
          await tester.pumpAndSettle();
          await tester.enterText(composer(_chat), 'unfinished');
          final count = tc.draw(integers(min: 2, max: 4));
          final extension = sampled(const ['txt', 'pdf', 'png']);
          final paths = [
            for (var i = 0; i < count; i++)
              '/local/$i-${tc.draw(pathComponents)}.${tc.draw(extension)}',
          ];
          final uris = paths.map(Uri.file).join('\r\n');
          tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
            desktopPaths,
            (call) async {
              expect(call.method, 'clipboardFiles');
              return 'copy\n$uris\n';
            },
          );
          Future<void> open(bool paste) async {
            if (paste) {
              await chord(tester, LogicalKeyboardKey.keyV, control: true);
              await tester.pumpAndSettle();
            } else {
              await _drop(tester, tester.getCenter(composer(_chat)), uris);
            }
            for (final path in paths) {
              expect(find.text('“$path”'), findsOneWidget);
            }
            await tester.sendKeyEvent(LogicalKeyboardKey.enter);
            store.dispatch(const ConfirmOffer());
            expect(core.actions, isEmpty);
            expect(core.asked('submit'), isEmpty);
          }

          // Replay the actual Share callbacks, including one from a
          // dismissed review with exactly the same files and recipient.
          VoidCallback share() => tester
              .widget<FilledButton>(
                find.descendant(
                  of: byId('file-offer-save'),
                  matching: find.byType(FilledButton),
                ),
              )
              .onPressed!;
          final paste = tc.draw(booleans());
          await open(paste);
          final stale = [share()];
          if (tc.draw(booleans())) {
            core.push(offers: []);
            core.push();
          } else {
            await tester.sendKeyEvent(LogicalKeyboardKey.escape);
          }
          await tester.pumpAndSettle();
          expect(store.state.dialog, isNull);
          await open(!paste);
          stale.single();
          expect(core.actions, isEmpty);
          final remove = tc.draw(integers(min: 1, max: count - 1));
          for (var i = 0; i < remove; i++) {
            stale.add(share());
            final path = paths.removeAt(
              tc.draw(integers(min: 0, max: paths.length - 1)),
            );
            final button = find.byTooltip('Remove ${path.split('/').last}');
            await tester.ensureVisible(button);
            await tester.tap(button);
            await tester.pumpAndSettle();
            expect(find.text('“$path”'), findsNothing);
            for (final old in stale) {
              old();
            }
            expect(core.actions, isEmpty);
          }

          await clickButton(tester, 'file-offer-save');
          final stop = tc.draw(integers(min: 1, max: paths.length));
          final expected = <Object>[];
          for (var i = 0; i < stop; i++) {
            expected.add({
              'op': 'offer',
              'chat': _chat,
              'id': 't-${i + 1}',
              'path': paths[i],
            });
            core.push(); // An unrelated snapshot cannot advance the queue.
            expect(core.actions, expected);
            if (i + 1 == stop && stop < paths.length) {
              await tester.sendKeyEvent(LogicalKeyboardKey.escape);
            }
            core.push(seq: core.asked('file').last.$2);
          }
          await tester.pumpAndSettle();
          expect(core.actions, expected);
          expect(store.state.dialog, isNull);
          expect(store.state.conv(_chat).draft, 'unfinished');
          expect(core.asked('submit'), isEmpty);
        } finally {
          await tester.pumpWidget(const SizedBox());
          store.dispose();
        }
      }, testCases: 12);
    },
    variant: linux,
  );

  testWidgets('paste reviews all 32 files or refuses the entire selection', (
    tester,
  ) async {
    await checkProperty((tc) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core, disposeAtEnd: false);
      try {
        core.push();
        await tester.pumpAndSettle();
        final name = tc.draw(pathComponents);
        final paths = [for (var i = 0; i < 33; i++) '/local/$name/$i.png'];
        final uris = paths.map(Uri.file).toList();
        final scheme = tc.draw(sampled(const ['https', 'ftp', 'smb']));
        final link = '$scheme://example.org/${Uri.encodeComponent(name)}';
        final messenger = tester.binding.defaultBinaryMessenger;
        var selection = link;
        messenger.setMockMethodCallHandler(
          desktopPaths,
          (_) async => selection,
        );
        messenger.setMockMethodCallHandler(
          SystemChannels.platform,
          (call) async =>
              call.method == 'Clipboard.getData' ? {'text': selection} : null,
        );
        Future<void> paste() =>
            chord(tester, LogicalKeyboardKey.keyV, control: true);

        // A non-file URI by itself is ordinary text. Mixing one into
        // a file list must neither paste text nor offer a partial list.
        await paste();
        expect(store.state.conv(_chat).draft, link);
        final mixed = uris.take(31).map((uri) => uri.toString()).toList()
          ..insert(tc.draw(integers(min: 0, max: 31)), link);
        for (selection in [
          mixed.join('\r\n'),
          'copy\n${uris.join('\n')}',
          // Uri.file would normalize away the very '..' we need to test.
          for (final bad in invalidRelativePaths(tc))
            '${uris.first}\nfile:///local/${bad.split('/').map(Uri.encodeComponent).join('/')}',
        ]) {
          await paste();
          expect(store.state.dialog, isNull, reason: selection);
          expect(store.state.conv(_chat).draft, link);
          expect(core.actions, isEmpty);
        }

        selection = 'copy\n${uris.take(32).join('\n')}';
        await paste();
        await tester.pumpAndSettle();
        expect(find.text('Share 32 files'), findsOneWidget);
        expect(
          store.state.dialog,
          isA<FileOfferDialog>().having(
            (d) => d.selection,
            'paths',
            paths.take(32),
          ),
        );
        expect(core.actions, isEmpty);
        await clickButton(tester, 'file-offer-save');
        for (var i = 0; i < 32; i++) {
          expect(core.actions, hasLength(i + 1));
          expect(core.actions.last, {
            'op': 'offer',
            'chat': _chat,
            'id': 't-${i + 1}',
            'path': paths[i],
          });
          core.push(seq: core.asked('file').last.$2);
        }
        expect(core.actions, hasLength(32));
        expect(store.state.dialog, isNull);
        expect(store.state.conv(_chat).draft, link);
        expect(core.asked('submit'), isEmpty);
      } finally {
        await tester.pumpWidget(const SizedBox());
        store.dispose();
      }
    }, testCases: 6);
  }, variant: linux);

  testWidgets(
    'Ctrl+V reviews desktop files and sends only the approved paths in order',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.push(extra: {'file_max_bytes': 0x7fffffffffffffff});
      await tester.pumpAndSettle();
      await tester.enterText(composer(_chat), 'keep draft');
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        desktopPaths,
        (call) async {
          expect(call.method, 'clipboardFiles');
          return 'copy\nfile:///local/a%20%231%25%20caf%C3%A9.zip%20\n'
              'file:///local/skip.png\nfile://localhost/local/b.pdf\n';
        },
      );
      await chord(tester, LogicalKeyboardKey.keyV, control: true);
      await tester.pumpAndSettle();
      expect(find.text('“a #1% café.zip ”'), findsOneWidget);
      expect(find.text('“b.pdf”'), findsOneWidget);
      expect(find.textContaining('Everyone in this network'), findsOneWidget);
      expect(find.textContaining('per file'), findsNothing);
      expect(find.text('Share 3 files'), findsOneWidget);
      final stale = ConfirmOffer(store.state.dialog as FileOfferDialog);
      await tester.tap(find.byTooltip('Remove skip.png'));
      await tester.pumpAndSettle();
      expect(find.text('Share 2 files'), findsOneWidget);
      store.dispatch(stale);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(core.actions, isEmpty);
      await clickButton(tester, 'file-offer-save');
      final first = core.asked('file').single.$2;
      core.push();
      await tester.pumpAndSettle();
      expect(core.actions, [
        {
          'op': 'offer',
          'chat': _chat,
          'id': 't-1',
          'path': '/local/a #1% café.zip ',
        },
      ]);
      core.push(seq: first, outgoing: true, controls: []);
      expect(core.actions.last, {
        'op': 'offer',
        'chat': _chat,
        'id': 't-2',
        'path': '/local/b.pdf',
      });
      core.push(seq: core.asked('file').last.$2);
      await tester.pumpAndSettle();
      expect(store.state.dialog, isNull);
      expect(jsonEncode(store.state.toJson()), isNot(contains('/local/')));
      expect(store.state.conv(_chat).draft, 'keep draft');
      expect(core.asked('submit'), isEmpty);
    },
    variant: linux,
  );

  testWidgets(
    'plain text and web links paste as text; invalid file lists never enter the draft',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.push();
      await tester.pumpAndSettle();
      final messenger = tester.binding.defaultBinaryMessenger;
      String? selection;
      messenger.setMockMethodCallHandler(desktopPaths, (_) async => selection);
      var plain = 'file:///typed/path';
      messenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async =>
            call.method == 'Clipboard.getData' ? {'text': plain} : null,
      );
      store.dispatch(const DraftChanged(_chat, 'aBCd', 3, 1));
      await tester.pumpAndSettle();
      await chord(tester, LogicalKeyboardKey.keyV, control: true);
      expect(store.state.conv(_chat).draft, 'a${plain}d');
      selection = plain = 'https://example.org';
      await chord(tester, LogicalKeyboardKey.keyV, control: true);
      final draft = store.state.conv(_chat).draft;
      expect(draft, 'afile:///typed/path${plain}d');
      for (final bad in [
        'file://host/file',
        'file:///x/%2E%2E/b',
        'file:///bad%0Aname',
        'file:///bad%FF',
      ]) {
        selection = 'file:///local/ok\r\n$bad\r\n';
        await chord(tester, LogicalKeyboardKey.keyV, control: true);
        expect(store.state.dialog, isNull);
        expect(store.state.conv(_chat).draft, draft);
      }
      expect(core.actions, isEmpty);
    },
    variant: linux,
  );

  testWidgets(
    'direct picker cancellation, refusal and closing never start another file',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.push();
      await tester.pumpAndSettle();
      List<String>? paths;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        desktopPaths,
        (call) async {
          expect(call.method, 'openFiles');
          return paths;
        },
      );
      await clickButton(tester, 'attach:$_chat');
      expect(store.state.dialog, isNull);
      paths = ['/local/a', '/local/b'];
      await clickButton(tester, 'attach:$_chat');
      expect(core.actions, isEmpty);
      await clickButton(tester, 'file-offer-save');
      core.push(
        seq: core.asked('file').single.$2,
        extra: {'error': 'invalid_path', 'file_error': 'invalid_path'},
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('ordinary file'), findsOneWidget);
      expect(core.actions, hasLength(1));
      await clickButton(tester, 'file-offer-save');
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      core.push(seq: core.asked('file').last.$2);
      expect(core.actions, hasLength(2));
      expect(core.actions.last, containsPair('path', '/local/a'));
      expect(store.state.dialog, isNull);
    },
    variant: linux,
  );

  testWidgets(
    'a drop targets its own pane, respects overlays and stops on permission loss',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.push();
      await tester.pumpAndSettle();
      store.dispatch(const SelectChat(_chat));
      store.dispatch(SelectChat(safeChannel.id, beside: true));
      store.dispatch(FocusItem(safeChannel.id));
      await tester.pumpAndSettle();
      expect(composer(_chat), findsNothing);
      final point = tester.getCenter(pane(_chat));
      Future<void> drop() => _drop(
        tester,
        point,
        '# comment\r\nfile:///local/a\r\nfile:///local/b\r\n',
      );

      expect(store.state.activeChat, safeChannel.id);
      await drop();
      expect(store.state.activeChat, _chat);
      expect(find.text('Share 2 files'), findsOneWidget);
      final dialog = store.state.dialog;
      await drop();
      expect(store.state.dialog, same(dialog));
      expect(core.actions, isEmpty);
      await clickButton(tester, 'file-offer-save');
      core.push(offers: []);
      core.push(seq: core.asked('file').single.$2);
      expect(core.actions, hasLength(1));
      expect(store.state.dialog, isNull);
    },
    variant: linux,
  );

  testWidgets(
    'a private General folder offers only the file explicitly confirmed',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.folder(
        {'max_bytes': 0x7fffffffffffffff},
        extra: {'file_max_bytes': 0x7fffffffffffffff},
      );
      await tester.pumpAndSettle();
      await tester.enterText(composer(_chat), 'unfinished');
      singleFileRunner(tester);
      await clickButton(tester, 'attach:$_chat');
      await tester.pumpAndSettle();
      expect(find.text('Choose file…'), findsOneWidget);
      expect(find.textContaining('of up to'), findsNothing);
      expect(find.textContaining('ID of the encrypted copy'), findsOneWidget);
      expect(find.textContaining('fingerprint of its contents'), findsNothing);
      expect(find.text('Browse a private folder…'), findsOneWidget);
      await clickButton(tester, 'library-open');
      expect(find.textContaining('Only you see the list'), findsOneWidget);
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        const MethodChannel('lalia/path'),
        (call) async {
          expect(call.method, 'folder');
          return '/private';
        },
      );
      await tester.tap(find.text('Browse folders…'));
      await tester.pumpAndSettle();
      expect(core.folderActions, isEmpty);
      await clickButton(tester, 'library-save');
      core.folder({
        ..._folder,
        'busy': 'scanning',
      }, seq: core.asked('library').single.$2);
      core.folder(_listing);
      await tester.pumpAndSettle();
      expect(find.text('Private plans'), findsOneWidget);
      expect(find.textContaining('Limit:'), findsNothing);
      await clickButton(tester, 'library-entry-0');
      core.folder({
        ..._listing,
        'busy': 'measuring',
      }, seq: core.asked('library').last.$2);
      await tester.pumpAndSettle();
      expect(byId('library-confirm'), findsNothing);
      core.folder({..._listing, 'review': _review});
      await tester.pumpAndSettle();
      checkShared(store.state, 'review in General');
      expect(find.text('Conversation: General'), findsOneWidget);
      expect(
        find.text(
          'Everyone in this network, including future members, can download and keep the file.',
        ),
        findsOneWidget,
      );
      expect(find.textContaining('Private BLAKE3 fingerprint'), findsOneWidget);
      expect(find.text(_digest), findsOneWidget);
      expect(find.textContaining('ID of the encrypted copy'), findsOneWidget);
      for (final text in [
        'Recipient:',
        'paired',
        'withdraw',
        'recorder',
        'Private plans',
      ]) {
        expect(find.textContaining(text), findsNothing);
      }
      expect(store.state.offering, isEmpty);
      final confirm = LibraryAct(
        _browser(store),
        const LibraryConfirm('opaque'),
      );
      await clickButton(tester, 'library-confirm');
      store.dispatch(confirm);
      expect(core.folderActions, [
        {'op': 'choose', 'path': '/private'},
        {'op': 'review', 'revision': 4, 'name': 'report.zip', 'chat': _chat},
        {'op': 'confirm', 'id': 'opaque'},
      ]);
      core.push(
        seq: core.asked('library').last.$2,
        outgoing: true,
        controls: [],
        download: 'cached',
        extra: {'library': _folder},
      );
      await tester.pumpAndSettle();
      expect(core.folderActions.last, {'op': 'close'});
      expect(core.actions, isEmpty);
      expect(core.asked('submit'), isEmpty);
      expect(store.state.dialog, isNull);
      expect(store.state.conv(_chat).draft, 'unfinished');
      expect(store.state.filesOf(_chat).single.blob.id, 'e' * 64);
      expect(jsonEncode(store.state.core), isNot(contains(_digest)));
      expect(find.text('Shared from this device'), findsOneWidget);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'losing access erases a General review even if the driver echoes it',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      final reviewed = {..._listing, 'review': _review};
      for (final change in [
        {'safe_mode': 'text_only'},
        {'network_read_only': 'Update required'},
        {'file_offer_chats': []},
        {'file_offer_chats': null},
        {'library': null},
        {'file_peer': _author},
        {
          'chats': [safeChannel.toJson()],
        },
        {
          'chats': [generalChannel.toJson()],
        },
      ]) {
        core.measure(store);
        core.folder(reviewed);
        await tester.pumpAndSettle();
        expect(byId('library-confirm'), findsOneWidget);
        final stale = LibraryAct(
          _browser(store),
          const LibraryConfirm('opaque'),
        );
        core.folder(reviewed, extra: change);
        store.dispatch(stale);
        await tester.pumpAndSettle();
        expect(store.state.canChooseFolder(_chat), isFalse, reason: '$change');
        expect(byId('library-confirm'), findsNothing);
        expect(find.textContaining('report.zip'), findsNothing);
        expect(find.text(_digest), findsNothing);
        expect(core.folderActions.last, {'op': 'close'});
        core.folder(reviewed, seq: core.asked('library').last.$2);
        store.dispatch(stale);
        expect(store.state.core.library!.page, isNull);
        expect(store.state.core.library!.review, isNull);
        store.dispatch(const Escape());
      }
      expect(
        core.folderActions,
        isNot(contains(containsPair('op', 'confirm'))),
      );
      expect(core.actions, isEmpty);
    },
  );

  test('General rejects a different audience, retention or changed review', () {
    final core = _Network();
    final store = Store(core, clientId: 't');
    addTearDown(store.dispose);
    final reviewed = {..._listing, 'review': _review};
    const confirm = LibraryConfirm('opaque');
    for (final invalid in [
      {..._review, 'recipient': _author},
      {..._review, 'chat': safeChannel.id},
      {..._review, 'retention': 'automatic'},
    ]) {
      core.measure(store);
      core.folder({..._listing, 'review': invalid});
      expect(_browser(store).review, isNull);
      store.dispatch(LibraryAct(_browser(store), confirm));
      store.dispatch(const Escape());
      core.folder(_folder, seq: core.asked('library').last.$2);
    }
    for (final replacement in [
      {
        ...reviewed,
        'controls': ['cancel'],
      },
      {
        ..._listing,
        'review': {..._review, 'id': 'other'},
      },
      {
        ..._listing,
        'review': {
          ..._review,
          'blob': {'id': 'e' * 64, 'size': 24},
        },
      },
    ]) {
      core.measure(store);
      core.folder(reviewed);
      final original = _browser(store);
      expect(original.review, isNotNull);
      core.folder(replacement);
      core.folder(reviewed);
      expect(_browser(store).review, isNull);
      store.dispatch(LibraryAct(original, confirm));
      store.dispatch(LibraryAct(_browser(store), confirm));
      expect(store.state.offering, isEmpty);
      store.dispatch(const Escape());
      core.folder(_folder, seq: core.asked('library').last.$2);
    }
    expect(core.folderActions, isNot(contains(containsPair('op', 'confirm'))));
  });

  testWidgets(
    'choosing a local file only fills the current review',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.folder(_folder);
      await tester.pumpAndSettle();
      singleFileRunner(tester);
      await clickButton(tester, 'attach:$_chat');
      await tester.pumpAndSettle();
      const prior = '/typed/name';
      const chosen = '/local/a #1% café.zip ';
      await tester.enterText(_path('offer'), prior);
      final picker = find.text('Choose file…');
      var reply = Completer<String?>();
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        const MethodChannel('lalia/path'),
        (call) {
          expect(call.method, 'open');
          expect(call.arguments, isNull);
          return reply.future;
        },
      );
      Future<void> choose(String? path) async {
        await tester.tap(picker);
        await tester.pump();
        reply.complete(path);
        await tester.pumpAndSettle();
        reply = Completer<String?>();
        expect(core.actions, isEmpty);
      }

      await choose(null);
      expect(find.text(prior), findsOneWidget);
      await choose('/local/other\nfile');
      expect(find.textContaining('control or direction'), findsOneWidget);
      expect(find.text(prior), findsOneWidget);
      await tester.testTextInput.receiveAction(TextInputAction.done);
      expect(core.actions, isEmpty);
      await tester.tap(picker);
      store.dispatch(const Escape());
      store.dispatch(const AttachFile(_chat));
      reply.complete(chosen);
      await tester.pumpAndSettle();
      expect(find.textContaining(chosen), findsNothing);
      expect(find.text(prior), findsNothing);
      expect(
        store.state.dialog,
        isA<FileOfferDialog>().having((d) => d.path, 'path', isEmpty),
      );
      // Identical empty fields: the question alone distinguishes them.
      reply = Completer<String?>();
      await tester.tap(picker);
      store.dispatch(const Escape());
      store.dispatch(const AttachFile(_chat));
      await tester.pump();
      reply.complete(chosen);
      await tester.pumpAndSettle();
      expect(find.textContaining(chosen), findsNothing);
      expect(core.actions, isEmpty);
      reply = Completer<String?>();
      await choose(chosen);
      expect(find.textContaining('read from “$chosen”'), findsOneWidget);
      expect(
        tester.widget<TextField>(_path('offer')).focusNode!.hasFocus,
        isTrue,
      );
      await clickButton(tester, 'file-offer-save');
      expect(core.actions, [
        {'op': 'offer', 'chat': _chat, 'id': 't-1', 'path': chosen},
      ]);
      expect(picker, findsNothing);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'Save as uses a confirmed local destination',
    (tester) async {
      final core = _Network();
      await pumpApp(tester, core: core);
      core.push(controls: ['export', 'open'], download: 'cached');
      await tester.pumpAndSettle();
      expect(byId('file-action:open:$_chat:$_author:$_event'), findsNothing);
      await tester.tap(byId('file-actions:$_chat:$_author:$_event'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Save as…'));
      await tester.pumpAndSettle();
      const path = '/new/private copy.zip';
      var existing = true;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        const MethodChannel('lalia/path'),
        (call) async {
          expect(call.method, 'save');
          expect(call.arguments, isNull);
          if (existing) throw PlatformException(code: 'exists');
          return path;
        },
      );
      await tester.tap(find.text('Choose destination…'));
      await tester.pumpAndSettle();
      expect(find.textContaining('already exists'), findsOneWidget);
      expect(focusActions(tester, 'file-export-save'), 0);
      expect(core.actions, isEmpty);
      existing = false;
      await tester.tap(find.text('Choose destination…'));
      await tester.pumpAndSettle();
      expect(core.actions, isEmpty);
      expect(find.text('Will be saved as “$path”'), findsOneWidget);
      await clickButton(tester, 'file-export-save');
      expect(core.actions.single, {
        'op': 'export',
        ..._commandKey,
        'path': path,
      });
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'typed destinations reject occupied names and ignore stale answers',
    (tester) async {
      final core = _Network();
      await pumpApp(tester, core: core);
      core.push(controls: ['export'], download: 'cached');
      await tester.pumpAndSettle();
      await tester.longPress(byId('file:$_chat:$_author:$_event'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Save as…'));
      await tester.pumpAndSettle();
      const taken = '/private/taken.zip';
      const link = '/private/link.zip';
      const unreadable = '/private/unreadable/file.zip';
      const fresh = '/private/new.zip';
      final lateReply = Completer<FileSystemEntityType>();
      final checks = <String>[];
      Future<void> type(String path) => IOOverrides.runZoned(
        () => tester.enterText(_path('export'), path),
        fseGetType: (name, followLinks) async {
          checks.add(name);
          expect(followLinks, isFalse);
          return switch (name) {
            taken => FileSystemEntityType.file,
            link => FileSystemEntityType.link,
            unreadable => throw const FileSystemException(),
            fresh => FileSystemEntityType.notFound,
            '/private/slow' => lateReply.future,
            _ => fail('Unexpected destination lookup: $name'),
          };
        },
      );

      await type('relative');
      for (final path in [taken, link]) {
        await type(path);
        await tester.pumpAndSettle();
        expect(find.textContaining('already exists'), findsOneWidget);
        expect(byId('file-export-shown'), findsNothing);
        expect(focusActions(tester, 'file-export-save'), 0);
        await tester.testTextInput.receiveAction(TextInputAction.done);
        expect(core.actions, isEmpty);
      }
      await type(unreadable);
      await tester.pumpAndSettle();
      expect(
        find.textContaining('Cannot check that destination'),
        findsOneWidget,
      );
      expect(focusActions(tester, 'file-export-save'), 0);
      await tester.testTextInput.receiveAction(TextInputAction.done);
      expect(core.actions, isEmpty);
      await type('/private/slow');
      await tester.pump();
      expect(focusActions(tester, 'file-export-save'), 0);
      await tester.testTextInput.receiveAction(TextInputAction.done);
      expect(core.actions, isEmpty);
      await type(fresh);
      await tester.pumpAndSettle();
      lateReply.complete(FileSystemEntityType.directory);
      await tester.pumpAndSettle();
      expect(checks, [taken, link, unreadable, '/private/slow', fresh]);
      expect(find.text('Will be saved as “$fresh”'), findsOneWidget);
      await clickButton(tester, 'file-export-save');
      expect(core.actions.single, {
        'op': 'export',
        ..._commandKey,
        'path': fresh,
      });
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('a namesake cannot take over a private folder review', (
    tester,
  ) async {
    final core = _Network();
    final store = await pumpApp(tester, core: core);
    core.measure(store, chat: _studio);
    final reviewed = {
      ..._listing,
      'review': {..._review, 'chat': _studio, 'recipient': _studio},
    };
    core.folder(reviewed, extra: _studios());
    await tester.pumpAndSettle();
    checkShared(store.state, 'review in Studio');
    expect(find.text('Conversation: #Studio (11111111)'), findsOneWidget);
    expect(byId('library-confirm'), findsOneWidget);
    final stale = LibraryAct(_browser(store), const LibraryConfirm('opaque'));
    core.folder(reviewed, extra: _studios(listed: false));
    core.folder(reviewed, extra: _studios());
    store.dispatch(stale);
    await tester.pumpAndSettle();
    expect(byId('library-confirm'), findsNothing);
    expect(find.text(_digest), findsNothing);
    expect(core.folderActions.last, {'op': 'close'});
    expect(core.folderActions, isNot(contains(containsPair('op', 'confirm'))));
  });

  testWidgets('public channel review and image stay on the original creation', (
    tester,
  ) async {
    final core = _Network();
    final store = await pumpApp(tester, core: core);
    final studio = _studio;
    void push({bool listed = true, bool writable = true, int? seq}) {
      core.push(
        seq: seq,
        chat: studio,
        controls: listed ? ['preview', 'open', 'export'] : null,
        download: 'cached',
        card: {'filename': 'picture.png'},
        extra: {
          ..._studios(listed: listed, writable: writable),
          'watch_chats': [_chat],
          'watch_available': true,
          'watch_stream': 'ready',
          'watch': null,
          if (seq != null) 'file_preview': '00' * 24,
        },
      );
    }

    push(writable: false);
    expect(store.state.canAttachIn(studio), isFalse);
    push();
    store.dispatch(SelectChat(studio));
    await tester.pumpAndSettle();
    expect(store.state.filesOf(_chat), isEmpty);
    expect(store.state.filesOf(_other), isEmpty);
    final card = store.state.filesOf(studio).single;
    expect(store.state.canPlayFile(card), isFalse);
    expect(core.actions.single, containsPair('op', 'preview'));
    expect(core.actions.single, containsPair('chat', studio));
    push(seq: core.asked('file').single.$2);
    await tester.pumpAndSettle();
    await clickButton(tester, 'attach:$studio');
    expect(
      find.textContaining('Sharing in #Studio (11111111)'),
      findsOneWidget,
    );
    expect(find.textContaining('Everyone in this network'), findsOneWidget);
    await tester.enterText(_path('offer'), '/private/file');
    await clickButton(tester, 'file-offer-save');
    expect(core.actions.last, containsPair('chat', studio));
    push(seq: core.asked('file').last.$2);
    await tester.pumpAndSettle();
    await tester.tap(byId('image-actions:$studio:$_author:$_event'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Hide image'));
    await tester.pumpAndSettle();
    await clickButton(tester, 'file-action:preview:$studio:$_author:$_event');
    expect(core.actions.last, containsPair('chat', studio));
    final seq = core.asked('file').last.$2;
    push(listed: false);
    push(seq: seq);
    expect(store.state.imageFor(card), isNull);
    await tester.pumpAndSettle();
    // Relisting starts a new verification. The old bytes cannot satisfy it.
    final fresh = store.state.imageFor(card)!;
    expect(fresh.seq, isNot(seq));
    expect(fresh.hex, isNull);
    expect(find.byType(InlineImage), findsNothing);
  });

  testWidgets('only advertised General offers can leave the path dialog', (
    tester,
  ) async {
    final core = _Network();
    final store = await pumpApp(tester, core: core);
    for (final offers in [
      null,
      <String>[],
      [safeChannel.id],
    ]) {
      core.push(offers: offers);
      await tester.pumpAndSettle();
      expect(byId('attach:$_chat'), findsNothing);
      store.dispatch(const AttachFile(_chat));
      store.dispatch(AttachFile(safeChannel.id));
      store.dispatch(ShowFiles(safeChannel.id));
      expect(store.state.dialog, isNull);
    }
    core.push();
    await tester.pumpAndSettle();
    await tester.enterText(composer(_chat), 'unfinished');
    await clickButton(tester, 'attach:$_chat');
    expect(find.textContaining('Everyone in this network'), findsOneWidget);
    expect(find.textContaining('pairing'), findsNothing);
    expect(byId('library-open'), findsNothing);
    const path = '/private/location/report.zip';
    await tester.enterText(_path('offer'), path);
    core.push(
      extra: {
        'network_read_only': 'Update Lalia to keep sending.',
        'network_receive_only': true,
      },
    );
    store.dispatch(const ConfirmOffer());
    await tester.pumpAndSettle();
    expect(byId('attach:$_chat'), findsNothing);
    expect(core.actions, isEmpty);
    core.push(offers: []);
    store.dispatch(const ConfirmOffer());
    expect(core.actions, isEmpty);
    core.push();
    await tester.pumpAndSettle();
    await clickButton(tester, 'file-offer-save');
    store.dispatch(const ConfirmOffer());
    expect(core.actions, [
      {'op': 'offer', 'chat': _chat, 'id': 't-1', 'path': path},
    ]);
    final seq = core.asked('file').single.$2;
    expect(store.state.diskBusy, isTrue);
    core.push(
      extra: {
        'file_pending': {
          'op': 'offer',
          'seq': seq,
          'chat': _chat,
          'id': 't-1',
          'sender': _local,
          'filename': 'report.zip',
          'phase': 'copying',
          'bytes': 12,
          'total': 24,
        },
      },
    );
    await tester.pumpAndSettle();
    expect(find.textContaining('12 of 24 B'), findsWidgets);
    await clickButton(tester, 'file-offer-stop');
    store.dispatch(StopFileWork(seq));
    expect(core.actions.skip(1), [
      {'op': 'cancel_pending', 'seq': seq},
    ]);
    store.dispatch(const Escape());
    expect(jsonEncode(store.state.toJson()), isNot(contains(path)));
    // The offer finished before the stop reached the driver.
    core.push(seq: seq, outgoing: true, controls: [], download: 'cached');
    await tester.pumpAndSettle();
    expect(store.state.diskBusy, isFalse);
    expect(find.text('Shared from this device'), findsOneWidget);
    expect(find.textContaining('not connected'), findsNothing);
    expect(store.state.conv(_chat).draft, 'unfinished');
    expect(core.asked('submit'), isEmpty);
    expect(byId('watch-open:$_chat'), findsNothing);
    expect(byId('calendar:$_chat'), findsNothing);
  });

  test(
    'download names skip dangling links and missing mounts stay missing',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-download-');
      addTearDown(() => root.delete(recursive: true));
      final missing = '${root.path}/unmounted';
      expect(await downloadPath(missing, 'lake.jpg'), isNull);
      expect(await Directory(missing).exists(), isFalse);
      await Link('${root.path}/lake.jpg').create(missing);
      await Directory('${root.path}/lake (2).jpg').create();
      expect(
        await downloadPath(root.path, 'lake.jpg'),
        '${root.path}/lake (3).jpg',
      );
      expect(await downloadPath(root.path, '../lake.jpg'), isNull);
    },
  );

  test('an early cancel waits for the matching download and never exports', () {
    final core = _Network();
    final store = Store(core, clientId: 't');
    addTearDown(store.dispose);
    core.push(controls: ['download']);
    store.dispatch(DownloadFiles([store.state.file(_key)!]));
    store.dispatch(const CancelDownloads());
    core.push(controls: ['cancel'], download: 'fetching');
    expect(core.actions, hasLength(1));
    core.push(
      seq: core.asked('file').single.$2,
      controls: ['cancel'],
      download: 'fetching',
    );
    expect(core.actions.last, {'op': 'cancel', ..._commandKey});
    expect(store.state.downloads, isNull);
    core.push(
      seq: core.asked('file').last.$2,
      controls: ['open', 'export'],
      download: 'cached',
    );
    expect(store.state.completedDownload, isNull);
    expect(core.actions, hasLength(2));
  });

  test(
    'same-name downloads wait for each export and keep signed identities',
    () {
      final core = _Network();
      final store = Store(core, clientId: 't');
      addTearDown(store.dispose);
      core.push(controls: ['export', 'open'], download: 'cached');
      final first = store.state.file(_key)!;
      final post = store.state.core.rows.single;
      final id = '9' * 64;
      final second = {...first.toJson(), 'id': id, 'post_id': 'second'};
      final other = {
        ...post.toJson(),
        'id': 'second',
        'event_id': id,
        'file': FileRef(sender: _author, id: id).toJson(),
      };
      final both = {
        'rows': [other, post.toJson()],
        'files': [second, first.toJson()],
      };
      core.push(extra: both);
      final files = store.state.filesOf(_chat);
      expect(files, hasLength(2));
      final start = step(store.state, DownloadFiles(files));
      final prepare = start.effects.whereType<PrepareDownload>().single;
      final saving = step(
        start.state,
        DownloadReady(prepare, '/downloads/report.zip'),
      );
      final send = saving.effects.whereType<SendCommand>().single;
      expect(send.command.args['action'], containsPair('id', files.first.id));
      core.push(extra: both);
      final waiting = step(saving.state, CoreSnapshot(store.state.core));
      expect(waiting.effects.whereType<PrepareDownload>(), isEmpty);
      core.push(seq: send.seq, extra: both);
      final next = step(waiting.state, CoreSnapshot(store.state.core));
      final secondPrepare = next.effects.whereType<PrepareDownload>().single;
      expect(next.state.completedDownload, isNull);
      expect(
        step(
          next.state,
          DownloadReady(prepare, '/downloads/report.zip'),
        ).effects,
        isEmpty,
      );
      const otherPath = '/downloads/report (2).zip';
      final saveAgain = step(
        next.state,
        DownloadReady(secondPrepare, otherPath),
      );
      final again = saveAgain.effects.whereType<SendCommand>().single;
      expect(again.command.args['action'], containsPair('id', files.last.id));
      core.push(seq: again.seq, extra: both);
      final done = step(saveAgain.state, CoreSnapshot(store.state.core));
      expect(done.state.savedPath(files.first), '/downloads/report.zip');
      expect(done.state.savedPath(files.last), otherPath);
      expect(done.state.completedDownload?.path, otherPath);
    },
  );

  test(
    'downloads export only the requested offer and open only the confirmed copy',
    () {
      final core = _Network();
      final store = Store(core, clientId: 't');
      addTearDown(store.dispose);
      core.push(controls: ['download']);
      final request = DownloadFiles([store.state.file(_key)!]);
      final start = step(store.state, request);
      final get = start.effects.whereType<SendCommand>().single;
      expect(get.command.args['action'], {'op': 'download', ..._commandKey});
      core.push(controls: ['open', 'export'], download: 'cached');
      final cached = store.state.core.toJson();
      CoreSnapshot answer(
        int seq,
        int rev, [
        Map<String, Object?> extra = const {},
      ]) => CoreSnapshot(
        Snapshot.fromJson({...cached, 'rev': rev, 'seq': seq, ...extra}),
      );
      final ready = step(start.state, answer(get.seq, 2));
      final prepare = ready.effects.whereType<PrepareDownload>().single;
      final directory = DownloadReady(prepare, '/downloads/report.zip');
      final stopped = step(ready.state, const CancelDownloads());
      expect(step(stopped.state, directory).effects, isEmpty);
      final saving = step(ready.state, directory);
      final save = saving.effects.whereType<SendCommand>().single;
      expect(save.command.args['action'], {
        'op': 'export',
        ..._commandKey,
        'path': '/downloads/report.zip',
      });
      final file = saving.state.file(_key)!;
      expect(saving.state.savedPath(file), isNull);
      for (final failure in [
        {'files': []},
        {'error': 'destination_exists', 'file_error': 'destination_exists'},
      ]) {
        final failed = step(saving.state, answer(save.seq, 3, failure));
        expect(failed.state.savedPath(file), isNull);
        expect(failed.state.downloads, isNull);
        expect(failed.effects.whereType<OpenFile>(), isEmpty);
      }
      final saved = step(
        saving.state,
        answer(save.seq, 3, {'file_path': '/private/cache'}),
      );
      expect(saved.state.downloads, isNull);
      expect(saved.effects.whereType<OpenFile>(), isEmpty);
      expect(saved.state.savedPath(file), '/downloads/report.zip');
      expect(jsonEncode(saved.state.toJson()), isNot(contains('/downloads')));
      final open = step(saved.state, FileAct(_key, 'open'));
      expect(
        open.effects.whereType<OpenFile>().single.path,
        '/downloads/report.zip',
      );
      final withdrawn = step(open.state, answer(0, 4, {'files': []}));
      expect(withdrawn.state.savedPath(file), isNull);
      expect(step(withdrawn.state, FileAct(_key, 'open')).effects, isEmpty);
    },
  );

  testWidgets('General list and log use the same advertised file actions', (
    tester,
  ) async {
    final core = _Network();
    final launched = <Uri>[];
    final store = await pumpApp(
      tester,
      core: core,
      launch: (uri) async {
        launched.add(uri);
        return false;
      },
    );
    core.push(
      offers: [],
      controls: ['download', 'approve', 'revoke', 'expire'],
      extra: {'file_free_bytes': 12},
    );
    await tester.pumpAndSettle();
    expect(find.text('24 B'), findsOneWidget);
    expect(find.text('Only 12 B free for downloads'), findsOneWidget);
    expect(store.state.core.unprompted.toJson()['file_free_bytes'], 12);
    final suffix = '$_chat:$_author:$_event';
    expect(byId('attach:$_chat'), findsNothing);
    expect(byId('file:$suffix'), findsOneWidget);
    for (final op in ['approve', 'revoke', 'expire', 'cancel', 'open']) {
      expect(byId('file-action:$op:$suffix'), findsNothing);
      store.dispatch(FileAct(_key, op));
    }
    await click(tester, await headerAction(tester, _chat, 'files'));
    await tester.pumpAndSettle();
    expect(store.state.dialog, isA<FilesDialog>());
    expect(find.text('Only 12 B free for downloads'), findsWidgets);
    expect(find.textContaining('Mira'), findsWidgets);
    expect(byId('catalog:$_chat'), findsNothing);
    expect(exposedIds(tester), contains('shared-file-action:download:$suffix'));
    await clickButton(tester, 'shared-file-action:download:$suffix');
    store.dispatch(FileAct(_key, 'download'));
    expect(core.actions, [
      {'op': 'download', ..._commandKey},
    ]);
    core.push(
      seq: core.asked('file').single.$2,
      controls: ['cancel'],
      download: 'fetching',
      extra: {'file_free_bytes': null},
    );
    await tester.pumpAndSettle();
    expect(find.text('Free space unknown'), findsNothing);
    await clickButton(tester, 'shared-file-action:cancel:$suffix');
    expect(core.actions.last, {'op': 'cancel', ..._commandKey});
    store.dispatch(const Escape());
    core.push(
      seq: core.asked('file').last.$2,
      controls: ['export', 'open'],
      download: 'cached',
    );
    await tester.pumpAndSettle();
    expect(find.text('Free space unknown'), findsNothing);
    expect(byId('file-watch:$suffix'), findsNothing);
    await tester.tap(byId('file-actions:$suffix'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Save as…'));
    await tester.pumpAndSettle();
    const path = '/private/copy.zip';
    await tester.enterText(_path('export'), path);
    await tester.pump();
    await clickButton(tester, 'file-export-save');
    expect(core.actions.last, {'op': 'export', ..._commandKey, 'path': path});
    expect(launched, isEmpty);
    core.push(
      seq: core.asked('file').last.$2,
      controls: ['export', 'open'],
      download: 'cached',
      extra: {'file_path': '/secret/cache', 'file_stamp': 'secret'},
    );
    await tester.pumpAndSettle();
    expect(launched, isEmpty);
    await clickButton(tester, 'file-action:open:$suffix');
    expect(launched, [Uri.file(path)]);
    expect(find.textContaining('could not be opened'), findsOneWidget);
    expect(jsonEncode(store.state.toJson()), isNot(contains('private')));
    expect(jsonEncode(store.state.core.toJson()), isNot(contains('secret')));
  });

  testWidgets('withdrawal before a successful Save prevents a late launch', (
    tester,
  ) async {
    final core = _Network();
    final launched = <Uri>[];
    final store = await pumpApp(
      tester,
      core: core,
      launch: (uri) async {
        launched.add(uri);
        return true;
      },
    );
    void cached([int? seq]) =>
        core.push(seq: seq, controls: ['open', 'export'], download: 'cached');
    for (final returns in [false, true]) {
      cached();
      store.dispatch(FileAct(_key, 'open'));
      store.dispatch(const ExportPath('/private/destination'));
      store.dispatch(const ConfirmExport());
      final seq = core.asked('file').last.$2;
      core.push(seq: returns ? null : seq, extra: {'files': []});
      if (returns) cached(seq);
      expect(store.state.dialog, isNull);
      expect(store.state.diskBusy, isFalse);
      await tester.pumpAndSettle();
      expect(launched, isEmpty);
    }
  });

  test(
    'stale controls and mismatched signed posts cannot authorize actions',
    () {
      final core = _Network();
      final store = Store(core, clientId: 't');
      addTearDown(store.dispose);
      for (final change in [
        {'post_id': 'different'},
        {'outgoing': true},
        {'sender': _local},
        {'id': '1' * 64},
        {'recipient': safeChannel.id},
      ]) {
        core.push(controls: ['download'], card: change);
        final view = store.state.core;
        expect(view.fileOf(view.rows.single), isNull);
        expect(store.state.filesOf(_chat), isEmpty);
        store.dispatch(FileAct(_key, 'download'));
      }
      for (final restriction in [
        {'safe_mode': 'text_only'},
        {'network_read_only': 'Unavailable'},
        {
          'chats': [safeChannel.toJson()],
        },
      ]) {
        core.push(controls: ['download'], extra: restriction);
        expect(store.state.canAttachIn(_chat), isFalse);
        store.dispatch(FileAct(_key, 'download'));
      }
      core.push(controls: ['open', 'export'], download: 'cached');
      store.dispatch(FileAct(_key, 'open'));
      store.dispatch(const ExportPath('/private/destination'));
      core.push(controls: ['export'], download: 'cached');
      expect(store.state.dialog, isNull);
      expect(jsonEncode(store.state.toJson()), isNot(contains('destination')));
      store.dispatch(const ConfirmExport());
      store.dispatch(HostFileOpened(_key));
      store.dispatch(
        Inject(Command.file(op: 'download', chat: _chat, id: _event)),
      );
      expect(store.state.dialog, isNull);
      expect(core.actions, isEmpty);
      core.push(controls: ['verify'], download: 'cached');
      store.dispatch(FileAct(_key, 'verify'));
      expect(store.state.diskBusy, isTrue);
      store.dispatch(const SelectChat(_chat));
      store.dispatch(const AttachFile(_chat));
      store.dispatch(const OfferPath('/private/other'));
      store.dispatch(const ConfirmOffer());
      expect(core.actions.single, {'op': 'verify', ..._commandKey});
    },
  );
}

final _commandKey = {'chat': _chat, 'sender': _author, 'id': _event};
