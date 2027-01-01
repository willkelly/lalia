import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:ui' show SemanticsAction;

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers, lists, oneOf, sampled;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/general_watch.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/player.dart' show Staged;

const _chat = '#general';
final _studio = '#native-${'1' * 64}';
final _other = '#native-${'2' * 64}';
Map<String, Object?> _channels({bool eligible = true}) => {
  'native_channels': true,
  'file_offer_chats': [_chat, if (eligible) _studio, _other],
  'chats': [
    {...generalChannel.toJson(), 'encrypted': true},
    safeChannel.toJson(),
    for (final id in [_studio, _other])
      Chat(
        id: id,
        name: '#Studio (${id.substring(8, 16)})',
        kind: 'channel',
        encrypted: true,
      ).toJson(),
  ],
};
final _me = 'a' * 64;
final _peer = 'b' * 64;
final _revision = 'c' * 64;
final _reviewId = 'd' * 64;
final _file = 'e' * 64;
final _digest = 'f' * 64;
final _address = {'sender': _peer, 'revision': _revision};
final _share = {
  ..._address,
  'name': 'Photos',
  'status': 'listed',
  'online': true,
  'count': 1,
  'bytes': 128,
};
final _mine = {..._share, 'sender': _me};
final _page = {
  ..._address,
  'offset': 0,
  'total': 1,
  'entries': [
    {'path': 'été/תמונה.png', 'size': 128, 'id': _file, 'digest': _digest},
  ],
};
final _follow = {
  'sender': _peer,
  'name': 'Photos',
  'prefix': 'été',
  'path': '/downloads/été',
  'status': 'waiting',
};
Map<String, Object?> _directory(String path, {int count = 1, int size = 128}) =>
    {'directory': true, 'path': path, 'count': count, 'size': size};
Map<String, Object?> _tree(
  String prefix,
  List<Object> entries, {
  int offset = 0,
  int? total,
}) => {
  ..._address,
  'prefix': prefix,
  'offset': offset,
  'total': total ?? entries.length,
  'entries': entries,
};
final _card = {
  'chat': _chat,
  'sender': _peer,
  'recipient': _chat,
  'folder': true,
  'id': _file,
  'filename': 'תמונה.png',
  'outgoing': false,
  'blob': {'id': _digest, 'size': 128},
  'access': 'open',
  'bytes': 0,
  'download': 'offered',
  'retryable': false,
  'sender_online': true,
  'source_status': 'allowed',
  'retention': 'unrequested',
  'recorder': '',
  'can_approve': false,
  'recorder_online': false,
  'controls': ['download'],
};

Map<String, Object?> _review({
  int offset = 0,
  int total = 26,
  String directory = 'Trip',
}) => {
  'id': _reviewId,
  'name': 'Photos',
  'count': total - 1, // One removed file.
  'bytes': (total - 1) * 128,
  'skipped': 3,
  'added': 1,
  'changed': 1,
  'removed': 1,
  'offset': offset,
  'total': total,
  'entries': [
    for (var i = offset; i < offset + 25 && i < total; i++)
      {
        'path': '$directory/$i.png',
        'size': 128,
        'change': switch (i) {
          0 => 'added',
          1 => 'changed',
          2 => 'removed',
          _ => 'unchanged',
        },
      },
  ],
};

class _Network extends Staged {
  _Network({this.legacy = false});
  final bool legacy;

  int rev = 0;
  int get receipt => asked('folder').last.$2;
  List<Object?> get actions => [
    for (final (command, _) in asked('folder')) command.args['action'],
  ];

  void push({
    int? seq,
    int? revision,
    List<Object> shares = const [],
    List<Object> files = const [],
    Map<String, Object?> folders = const {},
    Map<String, Object?> extra = const {},
  }) {
    out.add(
      Snapshot.decode(
        jsonEncode({
          'rev': revision ?? ++rev,
          'seq': seq,
          'online': true,
          'network_id': '1' * 64,
          'local_endpoint': _me,
          'routes': {},
          'rows': [],
          'network_names': {
            _peer: {'self_name': 'Mira'},
          },
          'default_chat': _chat,
          'chats': [
            {...generalChannel.toJson(), 'encrypted': true},
            safeChannel.toJson(),
          ],
          'file_offer_chats': [_chat],
          'library': {'max_bytes': 1024},
          'files': files,
          'watch_chats': [_chat],
          'watch_stream': 'ready',
          'watch_available': true,
          'watch': null,
          'folders': {
            'busy': false,
            'connected': 2,
            'shares': shares,
            if (!legacy) 'reshare': true,
            ...folders,
          },
          ...extra,
        }),
      ),
    );
  }
}

FolderDialog _dialog(Store store) => switch (store.state.dialog) {
  final FolderDialog d => d,
  _ => fail('Expected folder dialog'),
};

FolderAct _act(Store store, FolderAction action) =>
    FolderAct(_dialog(store), store.state.core.folders!, action);

Future<void> _press(WidgetTester tester, String text) async {
  final target = find.text(text);
  await tester.ensureVisible(target);
  await tester.pumpAndSettle();
  await tester.tap(target);
  await tester.pumpAndSettle();
}

Finder _path(String id) =>
    find.descendant(of: byId(id), matching: find.byType(TextField));

bool? _checked(WidgetTester tester, String id) => tester
    .widget<CheckboxListTile>(
      find.descendant(of: byId(id), matching: find.byType(CheckboxListTile)),
    )
    .value;

Future<void> _toggle(WidgetTester tester, String id) async {
  await tester.ensureVisible(byId(id));
  await tester.pumpAndSettle();
  // Check the merged control exposed to assistive technology, rather than
  // counting the tile and its internal checkbox as separate actions.
  final tile = find.descendant(of: byId(id), matching: find.byType(Checkbox));
  final data = tester.getSemantics(tile).getSemanticsData();
  expect(data.hasAction(SemanticsAction.focus), isTrue);
  expect(data.hasAction(SemanticsAction.tap), isTrue);
  expect(data.label, isNotEmpty);
  await click(tester, tile);
  await tester.pumpAndSettle();
}

Future<void> _openFolders(WidgetTester tester, Store store) async {
  await tester.pumpAndSettle();
  store.dispatch(const ShowFolders());
  await tester.pumpAndSettle();
}

void main() {
  property(
    'folder history follows visits, including breadcrumbs and forks',
    (tc) {
      final core = _Network();
      final store = Store(core, clientId: 't');
      final share = {..._share, 'count': 2, 'bytes': 256};
      final visits = [''];
      var index = 0;
      void answer() {
        final path = visits[index];
        expect(core.actions.last, {
          'op': 'browse',
          'chat': _chat,
          ..._address,
          'prefix': path,
          'offset': 0,
        });
        final page = path.isEmpty
            ? _tree('', [_directory('A'), _directory('B')])
            : _tree(path, [
                {
                  'path': '$path/f',
                  'size': 128,
                  'id': _file,
                  'digest': _digest,
                },
              ]);
        core.push(seq: core.receipt, shares: [share], folders: {'page': page});
        expect(_dialog(store).prefix, path);
        expect(_dialog(store).panel, FolderPanel.browse);
      }

      void visit(String path) => store.dispatch(
        _act(store, FolderBrowse(_peer, _revision, 0, prefix: path)),
      );
      try {
        core.push(shares: [share]);
        store.dispatch(const SelectChat(_chat));
        store.dispatch(const ShowFolders());
        visit('');
        answer();
        for (final move in tc.draw(
          lists(
            sampled(['A', 'B', 'back', 'forward']),
            minSize: 6,
            maxSize: 30,
          ),
        )) {
          final sent = core.actions.length;
          if (move == 'back' || move == 'forward') {
            final forward = move == 'forward';
            final next = index + (forward ? 1 : -1);
            store.dispatch(FolderHistory(forward: forward));
            if (next < 0 || next >= visits.length) {
              expect(core.actions, hasLength(sent));
              expect(_dialog(store).panel, FolderPanel.browse);
              expect(_dialog(store).prefix, visits[index]);
              continue;
            }
            index = next;
          } else {
            final path = visits[index].isEmpty ? move : '';
            visit(path);
            visits.removeRange(++index, visits.length);
            visits.add(path);
          }
          // A second press before the reply cannot skip a folder.
          store.dispatch(const FolderHistory(forward: false));
          expect(core.actions, hasLength(sent + 1));
          answer();
        }
        store.dispatch(FolderNavigate(_dialog(store), FolderPanel.home));
        visit('');
        visits[index] = '';
        answer();
        final sent = core.actions.length;
        store.dispatch(const FolderHistory(forward: false));
        store.dispatch(const FolderHistory(forward: true));
        expect(core.actions, hasLength(sent));
        expect(_dialog(store).panel, FolderPanel.browse);
      } finally {
        store.dispose();
      }
    },
    testCases: 40,
  );

  property('only the current review and its chosen policy can be shared', (tc) {
    final core = _Network();
    final store = Store(core, clientId: 't');
    try {
      final total = tc.draw(integers(min: 26, max: 101));
      var id = _reviewId;
      var offset = 0;
      var automatic = false;
      final origin = tc.draw(sampled([_chat, _studio]));
      void review({int? seq}) => core.push(
        seq: seq,
        extra: _channels(),
        folders: {
          'public_channels': true,
          'review_chat': origin,
          'review': {..._review(offset: offset, total: total), 'id': id},
        },
      );
      review();
      store.dispatch(SelectChat(origin));
      store.dispatch(const ShowFolders());
      final expected = <Object>[];
      final stale = <FolderAct>[];
      final steps = tc.draw(integers(min: 1, max: 8));
      for (var i = 0; i < steps; i++) {
        stale.add(_act(store, FolderConfirm(id, autoPublish: automatic)));
        final step = tc.draw(
          sampled(const [
            'toggle',
            'page',
            'replace',
            'withdraw',
            'close',
            'refresh',
          ]),
        );
        switch (step) {
          case 'toggle':
            automatic = !automatic;
            store.dispatch(FolderReviewChoice(_dialog(store), automatic));
          case 'page':
            for (final bad in [offset + 1, (total + 24) ~/ 25 * 25]) {
              store.dispatch(_act(store, FolderReviewPage(id, bad)));
            }
            expect(core.actions, expected);
            offset = tc.draw(
              sampled([
                for (var start = 0; start < total; start += 25)
                  if (start != offset) start,
              ]),
            );
            store.dispatch(_act(store, FolderReviewPage(id, offset)));
            expected.add({
              'op': 'review',
              'chat': origin,
              'id': id,
              'offset': offset,
            });
            expect(core.actions, expected);
            review(seq: core.receipt);
          case 'replace':
          case 'withdraw':
            final previous = id;
            if (step == 'withdraw') {
              core.push(extra: _channels(), folders: {'public_channels': true});
              store.dispatch(stale.last);
            }
            id = '${i + 1}' * 64;
            offset = 0;
            review();
            expect(_dialog(store).panel, FolderPanel.home);
            store.dispatch(FolderNavigate(_dialog(store), FolderPanel.review));
            automatic = false;
            store.dispatch(_act(store, FolderConfirm(previous)));
          case 'close':
            store.dispatch(const Escape());
            store.dispatch(
              SelectChat(tc.draw(sampled([_chat, _studio, _other]))),
            );
            store.dispatch(const ShowFolders());
            automatic = false;
          case 'refresh':
            review();
        }
        for (final old in stale) {
          store.dispatch(old);
        }
        store.dispatch(_act(store, FolderConfirm(id, autoPublish: !automatic)));
        expect(core.actions, expected, reason: 'after $step');
        expect(_dialog(store).panel, FolderPanel.review);
        expect(_dialog(store).autoPublish, automatic);
        expect(store.state.core.folders!.review!.offset, offset);
      }
      final confirm = _act(store, FolderConfirm(id, autoPublish: automatic));
      store.dispatch(confirm);
      store.dispatch(confirm);
      expect(core.actions, [
        ...expected,
        {
          'op': 'confirm',
          'chat': origin,
          'id': id,
          if (automatic) 'auto_publish': true,
        },
      ]);
    } finally {
      store.dispose();
    }
  }, testCases: 48);

  property('an unsafe relative path revokes an open review', (tc) {
    final core = _Network();
    final store = Store(core, clientId: 't');
    try {
      final directory = tc.draw(pathComponents);
      void review(String path) =>
          core.push(folders: {'review': _review(offset: 25, directory: path)});
      for (final bad in invalidRelativePaths(tc)) {
        review(directory);
        store.dispatch(const SelectChat(_chat));
        store.dispatch(const ShowFolders());
        expect(_dialog(store).panel, FolderPanel.review);
        expect(
          store.state.core.folders!.review!.entries.single.path,
          '$directory/25.png',
        );
        final confirm = _act(store, FolderConfirm(_reviewId));
        review(bad);
        expect(store.state.hasFolders(_chat), isFalse, reason: jsonEncode(bad));
        expect(store.state.dialog, isNull);
        store.dispatch(confirm);
        expect(core.actions, isEmpty);
      }
    } finally {
      store.dispose();
    }
  }, testCases: 16);

  property('a lost or replaced listing invalidates every live action, even '
      'when the same folder returns', (tc) {
    final core = _Network();
    final store = Store(core, clientId: 't');
    try {
      var revision = _revision;
      var reshare = tc.draw(booleans());
      // Another publisher may have the same folder name and revision.
      final count = tc.draw(integers(min: 0, max: 3));
      final others = [for (var i = 0; i < count; i++) '${i + 6}' * 64];
      final position = tc.draw(integers(min: 0, max: count));
      List<Object> shares(Map<String, Object?>? target) => [
        for (final sender in others.take(position))
          {..._share, 'sender': sender},
        ?target,
        for (final sender in others.skip(position))
          {..._share, 'sender': sender},
      ];
      void list({int? seq}) => core.push(
        seq: seq,
        shares: shares({..._share, 'revision': revision}),
        folders: {'reshare': reshare},
      );
      list();
      store.dispatch(const SelectChat(_chat));
      store.dispatch(const ShowFolders());
      final expected = <Object>[];
      final steps = tc.draw(integers(min: 1, max: 5));
      for (var i = 0; i < steps; i++) {
        final actions = [
          FolderFollow(_peer, revision, ''),
          FolderDownload(_peer, revision, '', file: false),
          FolderBrowse(_peer, revision, 0),
        ];
        final stale = [for (final a in actions) _act(store, a)];
        final toggle = _act(store, FolderReshare(!reshare));
        final old = {..._share, 'revision': revision};
        final rev = core.rev;
        final loss = tc.draw(
          sampled(const ['withdraw', 'replace', 'peer offline', 'offline']),
        );
        if (loss == 'replace') revision = '${i + 1}' * 64;
        core.push(
          shares: shares(
            loss == 'withdraw'
                ? null
                : {
                    ...old,
                    'revision': revision,
                    'online': loss != 'peer offline',
                  },
          ),
          extra: {'online': loss != 'offline'},
          folders: {'reshare': reshare},
        );
        // Even a late snapshot carrying the complete old listing cannot
        // make those commands current again.
        core.push(revision: rev, shares: shares(old));
        expect(
          store.state.liveFolder(_peer)?.revision,
          loss == 'replace' ? revision : null,
        );
        for (final a in actions) {
          store.dispatch(_act(store, a));
        }
        for (final event in [...stale, toggle]) {
          store.dispatch(event);
        }
        expect(core.actions, expected, reason: loss);
        expect(
          store.state.liveFolders.map((f) => f.sender),
          unorderedEquals([
            if (loss != 'offline') ...others,
            if (loss == 'replace') _peer,
          ]),
        );
        if (others.isNotEmpty && loss != 'offline') {
          final other = tc.draw(sampled(others));
          store.dispatch(
            _act(store, FolderDownload(other, _revision, '', file: false)),
          );
          expected.add({
            'op': 'download',
            'chat': _chat,
            'sender': other,
            'revision': _revision,
            'prefix': '',
            'file': false,
          });
          expect(core.actions, expected, reason: 'other publisher after $loss');
          list(seq: core.receipt);
        } else {
          list();
        }
        for (final event in [...stale, toggle]) {
          store.dispatch(event);
        }
        store.dispatch(_act(store, FolderReshare(reshare)));
        expect(core.actions, expected);
        reshare = !reshare;
        final change = _act(store, FolderReshare(reshare));
        store.dispatch(change);
        store.dispatch(change);
        expected.add({'op': 'reshare', 'chat': _chat, 'enabled': reshare});
        expect(core.actions, expected);
        list(seq: core.receipt);
        expect(store.state.core.folders!.reshare, reshare);
      }
      store.dispatch(_act(store, FolderBrowse(_peer, revision, 0)));
      expect(core.actions, [
        ...expected,
        {
          'op': 'browse',
          'chat': _chat,
          'sender': _peer,
          'revision': revision,
          'prefix': '',
          'offset': 0,
        },
      ]);
    } finally {
      store.dispose();
    }
  }, testCases: 40);

  property('only files on the current page can be downloaded', (tc) {
    final core = _Network();
    final store = Store(core, clientId: 't');
    try {
      final total = tc.draw(
        oneOf([
          sampled(const [0, 33, 50, 51, 75]),
          integers(min: 33, max: 100),
        ]),
      );
      // Put all the bytes in one file so even the largest signed size
      // gives a representable listing total.
      const max = 0x7fffffffffffffff;
      final size = total == 0
          ? 0
          : tc.draw(
              oneOf([
                sampled(const [0, 1 << 33, (1 << 53) + 1, max]),
                integers(min: 0, max: max),
              ]),
            );
      final large = total == 0 ? -1 : tc.draw(integers(min: 0, max: total - 1));
      final name = tc.draw(pathComponents);
      final share = {..._share, 'count': total, 'bytes': size};
      final files = [
        for (var i = 0; i < total; i++)
          (
            path: '$name-${i.toString().padLeft(2, '0')}',
            size: i == large ? size : 0,
            id: i.toRadixString(16).padLeft(64, '0'),
          ),
      ];
      core.push(shares: [share]);
      store.dispatch(const SelectChat(_chat));
      store.dispatch(const ShowFolders());
      final expected = <Object>[];
      FolderAct? previous;
      for (var offset = 0; offset == 0 || offset < total; offset += 25) {
        store.dispatch(_act(store, FolderBrowse(_peer, _revision, offset)));
        expected.add({
          'op': 'browse',
          'chat': _chat,
          ..._address,
          'prefix': '',
          'offset': offset,
        });
        expect(core.actions, expected);
        final slice = files.skip(offset).take(25);
        final page = _tree(
          '',
          [
            for (final f in slice)
              {'path': f.path, 'size': f.size, 'id': f.id, 'digest': _digest},
          ],
          offset: offset,
          total: total,
        );
        void answer() => core.push(
          seq: core.receipt,
          shares: [share],
          folders: {'page': page},
        );
        answer();
        final dialog = _dialog(store);
        expect(dialog.target!.bytes, size);
        final shown = dialog.pageIn(store.state.core.folders!)!;
        expect(shown.offset, offset);
        expect(shown.total, total);
        expect(
          shown.entries.map((f) => (f.path, f.size, f.id)),
          slice.map((f) => (f.path, f.size, f.id)),
        );
        for (final bad in [offset + 1, if (offset + 25 >= total) offset + 25]) {
          store.dispatch(_act(store, FolderBrowse(_peer, _revision, bad)));
        }
        if (previous != null) {
          store.dispatch(previous);
          store.dispatch(_act(store, previous.action));
        } else {
          final missing = total == 0 ? name : files.last.path;
          store.dispatch(
            _act(store, FolderDownload(_peer, _revision, missing, file: true)),
          );
        }
        expect(core.actions, expected);
        if (slice.isEmpty) continue;
        // A separate "Keep in Lalia" card has to match the exact byte
        // count, even when the difference is below double precision.
        final file = slice.contains(files[large])
            ? files[large]
            : tc.draw(sampled(slice.toList()));
        final path = file.path;
        final key = (chat: _chat, sender: _peer, id: file.id);
        void card(int bytes) => core.push(
          shares: [share],
          folders: {'page': page},
          files: [
            {
              ..._card,
              'id': file.id,
              'filename': path,
              'blob': {'id': _digest, 'size': bytes},
            },
          ],
        );
        card(file.size ^ 1);
        expect(store.state.file(key), isNull);
        card(file.size);
        expect(store.state.file(key)?.blob.size, file.size);
        final download = FolderDownload(_peer, _revision, path, file: true);
        store.dispatch(_act(store, download));
        expected.add({
          'op': 'download',
          'chat': _chat,
          ..._address,
          'prefix': path,
          'file': true,
        });
        expect(core.actions, expected);
        answer();
        previous = _act(store, download);
      }
      expect(core.asked('file'), isEmpty);
    } finally {
      store.dispose();
    }
  }, testCases: 32);

  property('only listed children of the selected directory can be browsed, '
      'followed or downloaded', (tc) {
    final core = _Network();
    final store = Store(core, clientId: 't');
    try {
      final parts = tc.draw(lists(pathComponents, minSize: 2, maxSize: 5));
      final count = parts.length + 1;
      final share = {..._share, 'count': count, 'bytes': count * 128};
      core.push(shares: [share]);
      store.dispatch(const SelectChat(_chat));
      store.dispatch(const ShowFolders());
      final expected = <Object>[];
      var prefix = '';
      final follows = <String>{};
      for (final (i, name) in parts.indexed) {
        final dir = prefix.isEmpty ? name : '$prefix/$name';
        final file = '$dir.png';
        final remaining = count - i - 1;
        final page = _tree(prefix, [
          _directory(dir, count: remaining, size: remaining * 128),
          {'path': file, 'size': 128, 'id': '${i + 1}' * 64, 'digest': _digest},
        ]);
        void answer() => core.push(
          seq: core.receipt,
          shares: [share],
          folders: {
            'page': page,
            'follows': [
              for (final path in follows)
                {..._follow, 'prefix': path, 'path': '/downloads/Photos/$path'},
            ],
          },
        );
        store.dispatch(
          _act(store, FolderBrowse(_peer, _revision, 0, prefix: prefix)),
        );
        expected.add({
          'op': 'browse',
          'chat': _chat,
          ..._address,
          'prefix': prefix,
          'offset': 0,
        });
        expect(core.actions, expected);
        answer();
        expect(_dialog(store).prefix, prefix);
        for (final invalid in [
          if (follows.contains(prefix)) FolderFollow(_peer, _revision, prefix),
          FolderFollow(_peer, _revision, file),
          FolderBrowse(_peer, _revision, 0, prefix: file),
          FolderDownload(_peer, _revision, dir, file: true),
          FolderDownload(_peer, _revision, file, file: false),
          FolderFollow(_peer, _revision, '$dir/unlisted'),
          FolderBrowse(_peer, _revision, 0, prefix: '$dir/unlisted'),
          FolderDownload(_peer, _revision, '$dir/unlisted', file: false),
          const FolderReshare(false),
        ]) {
          store.dispatch(_act(store, invalid));
        }
        expect(core.actions, expected);
        final follow = tc.draw(booleans());
        final target = tc.draw(
          sampled([
            if (!follow || !follows.contains(prefix)) prefix,
            dir,
            if (!follow) file,
          ]),
        );
        final action = follow
            ? FolderFollow(_peer, _revision, target)
            : FolderDownload(_peer, _revision, target, file: target == file);
        final stale = [
          _act(store, FolderBrowse(_peer, _revision, 0, prefix: dir)),
          _act(store, FolderDownload(_peer, _revision, file, file: true)),
          _act(store, FolderFollow(_peer, _revision, dir)),
        ];
        store.dispatch(_act(store, action));
        expected.add({
          'op': follow ? 'follow' : 'download',
          'chat': _chat,
          ..._address,
          'prefix': target,
          if (!follow) 'file': target == file,
        });
        expect(core.actions, expected);
        if (follow) follows.add(target);
        if (remaining == 1) {
          // Withdrawal overtakes the receipt for the last selection.
          final rev = core.rev;
          core.push();
          core.push(
            revision: rev,
            seq: core.receipt,
            shares: [share],
            folders: {'page': page},
          );
          expect(store.state.folderSeq, isNull);
          expect(_dialog(store).panel, FolderPanel.home);
        } else {
          answer();
        }
        for (final event in stale) {
          store.dispatch(event);
        }
        expect(core.actions, expected);
        prefix = dir;
      }
      expect(core.asked('file'), isEmpty);
    } finally {
      store.dispose();
    }
  }, testCases: 40);

  testWidgets(
    'a public channel opens the network directory; the review stays pinned',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.push(extra: _channels());
      expect(store.state.hasFolders(_studio), isFalse);
      void push({int? seq, bool review = false, bool eligible = true}) {
        core.push(
          seq: seq,
          extra: _channels(eligible: eligible),
          folders: {
            'public_channels': true,
            if (review) ...{'review_chat': _studio, 'review': _review()},
          },
        );
      }

      push();
      store.dispatch(SelectChat(_studio));
      await tester.pumpAndSettle();
      expect(store.state.hasFolders(safeChannel.id), isFalse);
      expect(store.state.hasFolders('@${'f' * 64}'), isFalse);
      store.dispatch(ShowFolders.header(_other, choose: true));
      expect(store.state.dialog, isNull);
      await chooseAttachment(tester, _studio, 'Share folder…');
      await tester.pumpAndSettle();
      final scope = find.textContaining(
        'everyone in this network, not just this channel',
      );
      expect(scope, findsNothing);
      await tester.enterText(_path('folder-source-path'), '/local/Books');
      await tester.pumpAndSettle();
      await clickButton(tester, 'folder-source-save');
      expect(core.actions.single, {
        'op': 'choose',
        'chat': _studio,
        'path': '/local/Books',
      });
      push(seq: core.receipt, review: true);
      await tester.pumpAndSettle();
      expect(scope, findsOneWidget);
      expect(_dialog(store).panel, FolderPanel.review);
      store.dispatch(const Escape());
      store.dispatch(SelectChat(_other));
      store.dispatch(ShowFolders.header(_other));
      final stale = _act(store, FolderConfirm(_reviewId));
      push(review: true, eligible: false);
      expect(store.state.dialog, isNull);
      push();
      store.dispatch(ShowFolders.header(_other));
      store.dispatch(stale);
      expect(core.actions, hasLength(1));
      expect(_dialog(store).panel, FolderPanel.home);
      await tester.pumpAndSettle();
      expect(scope, findsNothing);
    },
  );

  testWidgets(
    'General opens the private folder chooser directly and keeps the draft',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(
        tester,
        core: core,
        size: const Size(340, 540),
      );
      core.push();
      await tester.pumpAndSettle();
      await tester.enterText(composer(_chat), 'draft');
      await chooseAttachment(tester, _chat, 'Share folder…');
      await tester.pumpAndSettle();
      expect(_dialog(store).panel, FolderPanel.choose);
      expect(byId('folder-source-path'), findsOneWidget);
      expect(core.actions, isEmpty);
      store.dispatch(const Escape());
      core.push(shares: [_mine]);
      await tester.pumpAndSettle();
      expect(store.state.conv(_chat).draft, 'draft');
      await chooseAttachment(tester, _chat, 'Shared folders…');
      await tester.pumpAndSettle();
      expect(_dialog(store).panel, FolderPanel.home);
      expect(find.text('Stop sharing…'), findsOneWidget);
      expect(core.actions, isEmpty);
    },
  );

  testWidgets(
    'a folder that is chosen too late says why it was not taken',
    (tester) async {
      const opened = 'No folder was taken, because something else was opened.';
      const lost =
          'Nothing was taken: that conversation cannot take it any more.';
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.push();
      await tester.pumpAndSettle();
      late Completer<String?> chosen;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        const MethodChannel('lalia/path'),
        (_) => chosen.future,
      );
      for (final (meanwhile, sentence) in [
        (() => store.dispatch(const FindInChat(_chat)), opened),
        (() => store.dispatch(SelectChat(safeChannel.id)), opened),
        (() => store.dispatch(const OpenSettings()), opened),
        (() => core.push(extra: {'file_offer_chats': <String>[]}), lost),
      ]) {
        chosen = Completer();
        await chooseAttachment(tester, _chat, 'Share folder…');
        meanwhile();
        await tester.pumpAndSettle();
        final UiState(:activeChat, :finding, :dialog) = store.state;
        chosen.complete('/local/Photos');
        await tester.pumpAndSettle();
        expect(find.text(sentence), findsOneWidget);
        expect(core.actions, isEmpty);
        // The person stays where they are.
        expect(store.state.activeChat, activeChat);
        expect(store.state.finding, finding);
        expect(store.state.dialog, dialog);
        ScaffoldMessenger.of(
          tester.element(find.byType(Scaffold).first),
        ).clearSnackBars();
        store.dispatch(const Escape());
        store.dispatch(const SelectChat(_chat));
        await tester.pumpAndSettle();
      }
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'GTK picks a private scan, never consent to publish',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.push();
      await tester.pumpAndSettle();
      String? choice;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        const MethodChannel('lalia/path'),
        (call) async {
          expect(call.method, 'folder');
          return choice;
        },
      );
      await chooseAttachment(tester, _chat, 'Share folder…');
      expect(store.state.dialog, isNull);
      expect(core.actions, isEmpty);
      choice = '/local/Photos';
      await chooseAttachment(tester, _chat, 'Share folder…');
      expect(core.actions.single, {
        'op': 'choose',
        'chat': _chat,
        'path': '/local/Photos',
      });
      core.push(seq: core.receipt, folders: {'busy': true});
      await tester.pumpAndSettle();
      expect(find.text('Cancel scan'), findsOneWidget);
      core.push(folders: {'review': _review()});
      await tester.pumpAndSettle();
      expect(find.textContaining('3 skipped'), findsOneWidget);
      expect(
        find.textContaining('2 other accounts linked now'),
        findsOneWidget,
      );
      expect(find.textContaining('relay'), findsOneWidget);
      expect(find.textContaining('3.1 KB'), findsOneWidget);
      expect(find.text('\u2068Trip/0.png\u2069'), findsOneWidget);
      expect(_checked(tester, 'folder-review-auto-publish'), isFalse);
      expect(core.actions, hasLength(1));
      await _press(tester, 'Next');
      expect(core.actions.last, {
        'op': 'review',
        'chat': _chat,
        'id': _reviewId,
        'offset': 25,
      });
      core.push(seq: core.receipt, folders: {'review': _review(offset: 25)});
      await tester.pumpAndSettle();
      expect(find.text('\u2068Trip/25.png\u2069'), findsOneWidget);
      final old = _act(store, FolderConfirm(_reviewId));
      await _press(tester, 'Share folder with network');
      store.dispatch(old);
      expect(core.actions, hasLength(3));
      expect(core.actions.last, {
        'op': 'confirm',
        'chat': _chat,
        'id': _reviewId,
      });
      core.push(seq: core.receipt, shares: [_mine]);
      await tester.pumpAndSettle();
      expect(find.text('Share a folder…'), findsNothing);
      await _press(tester, 'Stop sharing…');
      expect(core.actions, hasLength(3));
      expect(find.textContaining('can’t recall'), findsOneWidget);
      await _press(tester, 'Stop sharing');
      expect(core.actions.last, {
        'op': 'stop',
        'chat': _chat,
        'revision': _revision,
      });
      expect(core.asked('file'), isEmpty);
      expect(core.asked('library'), isEmpty);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'private scan grows, measures within a file and can be cancelled',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(
        tester,
        core: core,
        size: const Size(340, 460),
      );
      core.push(shares: [_mine]);
      await _openFolders(tester, store);
      await _press(tester, 'Rescan');
      final scan = {
        'phase': 'discover',
        'name': 'Photos',
        'path': 'Trip',
        'count': 3,
        'bytes': 2 << 30,
        'done': 0,
        'done_bytes': 0,
      };
      core.push(
        seq: core.receipt,
        shares: [_mine],
        folders: {'busy': true, 'scan': scan},
      );
      await tester.pump();
      await tester.pump();
      expect(find.text('Finding files…'), findsOneWidget);
      expect(find.text('3 files · 2 GB found so far'), findsOneWidget);
      expect(find.text('\u2068Photos/Trip\u2069'), findsOneWidget);
      final measure = {
        ...scan,
        'phase': 'measure',
        'count': 5,
        'bytes': 12 << 30,
        'path': 'Trip/תמונה.mov',
        'done': 1,
        'done_bytes': 3 << 30,
        'seconds': 122,
      };
      void update(Map<String, Object?> report) =>
          core.push(shares: [_mine], folders: {'busy': true, 'scan': report});
      update(measure);
      await tester.pumpAndSettle();
      expect(find.text('Preparing files · 25%'), findsOneWidget);
      expect(find.text('1 of 5 files · 3 GB of 12 GB'), findsOneWidget);
      expect(find.text('About 2 min left'), findsOneWidget);
      expect(find.text('\u2068Photos/Trip/תמונה.mov\u2069'), findsOneWidget);
      expect(store.state.folderNotice(_chat), 'Scanning shared folder');
      expect(find.bySemanticsLabel('Preparing files'), findsOneWidget);
      final tail = 'e\u0301${'a' * 62}';
      update({
        ...measure,
        'done_bytes': 6 << 30,
        'seconds': 34,
        'path': 'Trip/$tail',
      });
      await tester.pumpAndSettle();
      expect(find.text('Preparing files · 50%'), findsOneWidget);
      expect(find.text('1 of 5 files · 6 GB of 12 GB'), findsOneWidget);
      expect(find.text('\u2068…$tail\u2069'), findsOneWidget);
      expect(find.bySemanticsLabel('Preparing files'), findsOneWidget);
      expect(find.text('Share reviewed changes'), findsNothing);
      expect(core.actions, hasLength(1));
      update({...measure, 'path': '../private'});
      await tester.pumpAndSettle();
      expect(find.textContaining('private'), findsNothing);
      await _press(tester, 'Cancel scan');
      expect(core.actions.last, {'op': 'cancel', 'chat': _chat});
    },
  );

  testWidgets(
    'restart review is visible outside the modal; cancel leaves the share',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(
        tester,
        core: core,
        size: const Size(340, 420),
      );
      core.push(shares: [_mine], folders: {'review': _review()});
      await tester.pumpAndSettle();
      expect(store.state.dialog, isNull);
      expect(core.actions, isEmpty);
      await click(tester, await headerAction(tester, _chat, 'folder-notice'));
      expect(find.text('Share reviewed changes'), findsOneWidget);
      await _press(tester, 'Cancel review');
      expect(core.actions.single, {'op': 'cancel', 'chat': _chat});
      core.push(seq: core.receipt, shares: [_mine]);
      await tester.pumpAndSettle();
      await _press(tester, 'Rescan');
      expect(core.actions.last, {'op': 'rescan', 'chat': _chat});
      core.push(seq: core.receipt, shares: [_mine], folders: {'busy': true});
      core.push(
        shares: [_mine],
        folders: {'problem': 'Could not read this folder.'},
      );
      await tester.pumpAndSettle();
      expect(find.text('Could not read this folder.'), findsOneWidget);
      expect(find.text('Stop sharing…'), findsOneWidget);
      expect(core.actions, hasLength(2));
    },
  );

  testWidgets('browse only while linked; explicit file commands and no watch', (
    tester,
  ) async {
    final core = _Network();
    final store = await pumpApp(tester, core: core);
    core.push(shares: [_share]);
    await click(tester, await headerAction(tester, _chat, 'files'));
    await clickButton(tester, 'folders-open');
    expect(find.textContaining('\u2068Mira\u2069'), findsOneWidget);
    await clickButton(tester, 'folder-browse:$_peer');
    expect(core.actions.single, {
      'op': 'browse',
      'chat': _chat,
      ..._address,
      'prefix': '',
      'offset': 0,
    });
    core.push(
      seq: core.receipt,
      shares: [_share],
      files: [_card],
      folders: {'page': _page},
    );
    await tester.pumpAndSettle();
    expect(find.text('\u2068été/תמונה.png\u2069'), findsOneWidget);
    expect(store.state.filesOf(_chat), isEmpty);
    expect(store.state.core.folders!.page!.entries.single.digest, _digest);
    expect(core.asked('file'), isEmpty);
    final download = 'folder-download:$_peer:été/תמונה.png';
    expectButtonName(tester, byId(download), 'Download été/תמונה.png');
    await clickButton(tester, download);
    expect(core.actions.last, {
      'op': 'download',
      'chat': _chat,
      ..._address,
      'prefix': 'été/תמונה.png',
      'file': true,
    });
    final cached = {
      ..._card,
      'download': 'cached',
      'bytes': 128,
      'controls': ['open', 'export'],
    };
    core.push(
      seq: core.receipt,
      shares: [_share],
      files: [cached],
      folders: {'page': _page},
    );
    await tester.pumpAndSettle();
    expect(store.state.core.generalMediaFiles, isEmpty);
    expect(find.text('Watch together'), findsNothing);
    final more = byId('shared-file-actions:$_chat:$_peer:$_file');
    await tester.ensureVisible(more);
    await tester.pumpAndSettle();
    await tester.tap(more);
    await tester.pumpAndSettle();
    await _press(tester, 'Save as…');
    expect(
      tester.widget<TextField>(_path('file-export-path')).controller!.text,
      isEmpty,
    );
    core.push(files: [cached], folders: {'page': _page});
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull);
    expect(core.asked('file'), isEmpty);
    expect(store.state.filesOf(_chat), isEmpty);
    // The driver may list a cached card independently of a selected page.
    core.push(shares: [_share], files: [cached]);
    store.dispatch(const ShowFolders());
    await tester.pumpAndSettle();
    expect(find.text('Individual downloads'), findsOneWidget);
    await tester.ensureVisible(more);
    await tester.pumpAndSettle();
    await tester.tap(more);
    await tester.pumpAndSettle();
    await _press(tester, 'Save as…');
    store.dispatch(const ExportPath('/local/saved.png'));
    store.dispatch(const ConfirmExport());
    expect(core.asked('file').last.$1.args['action'], {
      'op': 'export',
      'chat': _chat,
      'sender': _peer,
      'id': _file,
      'path': '/local/saved.png',
    });
  });

  testWidgets('legacy cores keep flat browsing and manual controls only', (
    tester,
  ) async {
    final core = _Network(legacy: true);
    final store = await pumpApp(tester, core: core);
    core.push(shares: [_share, _mine]);
    await _openFolders(tester, store);
    expect(byId('folder-reshare'), findsNothing);
    expect(byId('folder-auto-publish'), findsNothing);
    expect(find.text('Change downloads folder…'), findsNothing);
    expect(find.text('Follow'), findsNothing);
    expect(find.text('Download folder'), findsNothing);
    expect(find.text('Stop sharing…'), findsOneWidget);
    store.dispatch(FolderNavigate(_dialog(store), FolderPanel.downloads));
    expect(_dialog(store).panel, FolderPanel.home);
    for (final action in [
      const FolderReshare(false),
      FolderAutoPublish(_revision, true),
      FolderDownload(_peer, _revision, '', file: false),
      FolderFollow(_peer, _revision, ''),
    ]) {
      store.dispatch(_act(store, action));
    }
    expect(core.actions, isEmpty);
    await clickButton(tester, 'folder-browse:$_peer');
    expect(core.actions.single, {
      'op': 'browse',
      'chat': _chat,
      ..._address,
      'offset': 0,
    });
    core.push(
      seq: core.receipt,
      shares: [_share],
      files: [_card],
      folders: {'page': _page},
    );
    await tester.pumpAndSettle();
    expect(find.text('Download file'), findsNothing);
    expect(find.text('Follow'), findsNothing);
    expect(find.text('Download'), findsOneWidget);
    expect(find.text('Save folder as…'), findsOneWidget);
    await _press(tester, 'Shared folders');
    core.push(folders: {'review': _review()});
    await tester.pumpAndSettle();
    await _press(tester, 'Review changes');
    expect(byId('folder-review-auto-publish'), findsNothing);
    store.dispatch(FolderReviewChoice(_dialog(store), true));
    await _press(tester, 'Share folder with network');
    expect(core.actions.last, {
      'op': 'confirm',
      'chat': _chat,
      'id': _reviewId,
    });
  });

  testWidgets(
    'the publisher’s review policy follows its share into subfolders',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      final automatic = {..._share, 'auto_publish': true};
      final notice = find.text('Updates published without review');
      core.push(shares: [_share, _mine], folders: {'auto_publish': true});
      await _openFolders(tester, store);
      expect(notice, findsNothing);
      core.push(shares: [automatic, _mine], folders: {'reshare': false});
      await tester.pumpAndSettle();
      expect(notice, findsOneWidget);
      expect(_checked(tester, 'folder-auto-publish'), isFalse);
      expect(byId('folder-reshare'), findsNothing);
      await clickButton(tester, 'folder-browse:$_peer');
      core.push(
        seq: core.receipt,
        shares: [automatic],
        folders: {
          'page': _tree('', [_directory('été')]),
        },
      );
      await tester.pumpAndSettle();
      expect(notice, findsOneWidget);
      await clickButton(tester, 'folder-browse:$_peer:été');
      final child = {..._page, 'prefix': 'été'};
      core.push(
        seq: core.receipt,
        shares: [automatic],
        folders: {'page': child},
      );
      await tester.pumpAndSettle();
      expect(notice, findsOneWidget);
      core.push(
        shares: [
          {..._share, 'auto_publish': false},
        ],
        folders: {'page': child},
      );
      await tester.pumpAndSettle();
      expect(notice, findsNothing);
      expect(_dialog(store).prefix, 'été');
      await _press(tester, '\u2068Photos\u2069');
      expect(core.actions.last, {
        'op': 'browse',
        'chat': _chat,
        ..._address,
        'prefix': '',
        'offset': 0,
      });
    },
  );

  testWidgets('future publication needs opt-in; it can be turned off offline', (
    tester,
  ) async {
    final core = _Network();
    final store = await pumpApp(tester, core: core);
    core.push(folders: {'review': _review()});
    await _openFolders(tester, store);
    store.dispatch(_act(store, FolderConfirm(_reviewId, autoPublish: true)));
    await _toggle(tester, 'folder-review-auto-publish');
    expect(core.actions, isEmpty);
    await _press(tester, 'Next');
    core.push(seq: core.receipt, folders: {'review': _review(offset: 25)});
    await tester.pumpAndSettle();
    expect(_checked(tester, 'folder-review-auto-publish'), isTrue);
    await _press(tester, 'Share folder with network');
    expect(core.actions.last, {
      'op': 'confirm',
      'chat': _chat,
      'id': _reviewId,
      'auto_publish': true,
    });
    core.push(
      seq: core.receipt,
      shares: [_mine],
      folders: {'auto_publish': true},
      extra: {'online': false},
    );
    await tester.pumpAndSettle();
    expect(_checked(tester, 'folder-auto-publish'), isTrue);
    await _toggle(tester, 'folder-auto-publish');
    expect(core.actions.last, {
      'op': 'auto_publish',
      'chat': _chat,
      'revision': _revision,
      'enabled': false,
    });
    core.push(seq: core.receipt, shares: [_mine]);
    await tester.pumpAndSettle();
    expect(_checked(tester, 'folder-auto-publish'), isFalse);
    await _toggle(tester, 'folder-auto-publish');
    expect(core.actions.last, {
      'op': 'auto_publish',
      'chat': _chat,
      'revision': _revision,
      'enabled': true,
    });
  });

  for (final origin in ['General', 'DM']) {
    testWidgets('Settings changes downloads without leaving $origin', (
      tester,
    ) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      final account = '2' * 64;
      final extra = {
        'direct_messages': true,
        'network_members': {_me: '1' * 64, _peer: account},
      };
      core.push(extra: extra);
      if (origin == 'DM') store.dispatch(SelectChat('@$account'));
      await tester.pumpAndSettle();
      final active = store.state.activeChat;
      if (origin == 'DM') expect(active, '@$account');
      await tester.tap(byId('settings'));
      await tester.pumpAndSettle();
      expect(find.text('~/Downloads/Lalia'), findsOneWidget);
      await _press(tester, 'Downloads folder');
      final field = _path('folder-downloads-path');
      await tester.enterText(field, '/discarded');
      await tester.pumpAndSettle();
      final stale = _act(store, const FolderDestination('/discarded'));
      await tester.tap(byHint('Back to Settings'));
      await tester.pumpAndSettle();
      await _press(tester, 'Downloads folder');
      store.dispatch(stale);
      expect(core.actions, isEmpty);
      expect(_dialog(store).path, isEmpty);
      await tester.enterText(field, '/new');
      await tester.pumpAndSettle();
      await clickButton(tester, 'folder-downloads-save');
      expect(core.actions.single, {
        'op': 'destination',
        'chat': _chat,
        'path': '/new',
      });
      core.push(seq: core.receipt, extra: {...extra, 'error': 'invalid_path'});
      await tester.pumpAndSettle();
      expect(find.textContaining('Check the folder name'), findsOneWidget);
      expect(_dialog(store).path, '/new');
      await tester.enterText(field, '/accepted');
      await tester.pumpAndSettle();
      await clickButton(tester, 'folder-downloads-save');
      core.push(
        seq: core.receipt,
        extra: extra,
        folders: {'destination': '/accepted'},
      );
      await tester.pumpAndSettle();
      expect(find.text('Settings'), findsOneWidget);
      expect(find.text('/accepted'), findsOneWidget);
      expect(store.state.activeChat, active);
      expect(core.actions, hasLength(2));
    });
  }

  testWidgets(
    'a late directory choice cannot cross a closed dialog or profile',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.push();
      final chosen = Completer<String?>();
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        const MethodChannel('lalia/path'),
        (_) => chosen.future,
      );
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenDownloads());
      await tester.pumpAndSettle();
      await _press(tester, 'Browse folders…');
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenDownloads());
      chosen.complete('/old');
      await tester.pumpAndSettle();
      expect(_dialog(store).path, isEmpty);
      store.dispatch(const FolderPath('/new'));
      final save = _act(store, const FolderDestination('/new'));
      core.push(extra: {'network_id': '3' * 64});
      store.dispatch(save);
      expect(store.state.coreStopped, isNotNull);
      expect(core.actions, isEmpty);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'download preferences use a directory picker and the saved values',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      core.push(folders: {'destination': null, 'free_bytes': null});
      store.dispatch(const OpenSettings());
      await tester.pumpAndSettle();
      expect(_checked(tester, 'folder-reshare'), isTrue);
      expect(find.textContaining('Watch Together blocks'), findsOneWidget);
      expect(find.textContaining('public channel downloads'), findsOneWidget);
      expect(find.text('~/Downloads/Lalia'), findsOneWidget);
      await _toggle(tester, 'folder-reshare');
      expect(core.actions.single, {
        'op': 'reshare',
        'chat': _chat,
        'enabled': false,
      });
      core.push(seq: core.receipt, folders: {'reshare': false});
      await tester.pumpAndSettle();
      await _press(tester, 'Downloads folder');
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        const MethodChannel('lalia/path'),
        (call) async {
          expect(call.method, 'folder');
          return '/disk/Shared downloads';
        },
      );
      await tester.enterText(_path('folder-downloads-path'), '../unsafe');
      await tester.pumpAndSettle();
      expect(focusActions(tester, 'folder-downloads-save'), 0);
      await _press(tester, 'Browse folders…');
      expect(core.actions, hasLength(1));
      await clickButton(tester, 'folder-downloads-save');
      expect(core.actions.last, {
        'op': 'destination',
        'chat': _chat,
        'path': '/disk/Shared downloads',
      });
      core.push(
        seq: core.receipt,
        folders: {
          'destination': '/disk/Shared downloads',
          'reshare': false,
          'free_bytes': 3 << 39,
        },
      );
      await tester.pumpAndSettle();
      expect(store.state.dialog, isA<SettingsDialog>());
      store.dispatch(const Escape());
      store.dispatch(const OpenSettings());
      await tester.pumpAndSettle();
      expect(find.textContaining('/disk/Shared downloads'), findsOneWidget);
      expect(_checked(tester, 'folder-reshare'), isFalse);
      await _press(tester, 'Downloads folder');
      expect(find.textContaining('1.5 TB free'), findsOneWidget);
      expect(
        tester
            .widget<TextField>(_path('folder-downloads-path'))
            .controller!
            .text,
        '/disk/Shared downloads',
      );
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  for (final stop in [
    'complete',
    'cancel',
    'early cancel',
    'withdraw',
    'replace',
    'refuse',
    'wrong source',
    'unconfirmed',
    'stale',
  ]) {
    testWidgets('folder selection waits for each saved file: $stop', (
      tester,
    ) async {
      final core = _Network();
      final store = await pumpApp(
        tester,
        core: core,
        size: const Size(370, 720),
      );
      final share = {..._share, 'count': 4, 'bytes': 512};
      final page = _tree('', [
        _directory('Lake trip', count: 1, size: 128),
        for (final (i, name) in ['Lake.png', 'Map.pdf', 'Lake.jpg'].indexed)
          {'path': name, 'size': 128, 'id': '$i' * 64, 'digest': _digest},
      ]);
      core.push(shares: [share]);
      await _openFolders(tester, store);
      await clickButton(tester, 'folder-browse:$_peer');
      core.push(
        seq: core.receipt,
        shares: [share],
        folders: {
          'page': page,
          if (stop == 'stale') 'saved': '/downloads/Lake.png',
        },
      );
      await tester.pumpAndSettle();
      await tester.enterText(
        find.descendant(of: byId('dialog'), matching: find.byType(TextField)),
        'lake',
      );
      await tester.pumpAndSettle();
      expect(byId('select:Map.pdf'), findsNothing);
      for (final name in ['Lake.png', 'Lake.jpg']) {
        await tester.ensureVisible(byId('select:$name'));
        await tester.pumpAndSettle();
        await tester.tap(byId('select:$name'));
        await tester.pumpAndSettle();
      }
      await _press(tester, 'Download 2 files');
      expect(core.actions, hasLength(2));
      expect(core.actions.last, containsPair('prefix', 'Lake.png'));
      if (stop == 'early cancel') {
        await tester.tap(byHint('Cancel download queue'));
        expect(core.actions, hasLength(2));
      }
      core.push(
        seq: core.receipt,
        shares: [share],
        folders: {
          'page': page,
          'save': {
            ..._address,
            if (stop == 'wrong source') 'sender': _me,
            'name': 'Lake.png',
            'done': 0,
            'count': 1,
          },
        },
      );
      await tester.pumpAndSettle();
      if (stop == 'wrong source') {
        expect(store.state.folderBatch, isNull);
        expect(core.actions, hasLength(2));
        return;
      }
      if (stop == 'early cancel') {
        expect(core.actions.last, containsPair('op', 'cancel_save'));
        expect(store.state.folderBatch, isNull);
        return;
      }
      expect(find.textContaining('1 of 2'), findsOneWidget);
      expect(core.actions, hasLength(2));
      if (stop == 'complete') {
        await clickButton(tester, 'folder-browse:$_peer:Lake trip');
        core.push(
          seq: core.receipt,
          shares: [share],
          folders: {
            'page': _tree('Lake trip', [
              {
                'path': 'Lake trip/Lake.jpg',
                'size': 128,
                'id': '4' * 64,
                'digest': _digest,
              },
            ]),
            'save': {..._address, 'name': 'Lake.png', 'done': 0, 'count': 1},
          },
        );
        await tester.pumpAndSettle();
        expect(_dialog(store).prefix, 'Lake trip');
        await _press(tester, 'Shared folders');
        expect(_dialog(store).panel, FolderPanel.home);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(store.state.dialog, isNull);
        expect(find.textContaining('1 of 2'), findsOneWidget);
      }
      if (stop == 'cancel') {
        await tester.tap(byHint('Cancel download queue'));
        expect(core.actions.last, containsPair('op', 'cancel_save'));
      }
      core.push(
        shares: [if (stop != 'withdraw') share],
        folders: {
          if (stop != 'complete') 'page': page,
          if (stop == 'replace') 'destination': '/elsewhere',
          if (stop == 'refuse')
            'problem': 'Not enough space'
          else if (stop != 'unconfirmed')
            'saved': '/downloads/Lake.png',
        },
      );
      if (stop == 'complete') {
        expect(core.actions.last, containsPair('prefix', 'Lake.jpg'));
        core.push(
          seq: core.receipt,
          shares: [share],
          folders: {'page': page, 'saved': '/downloads/Lake.jpg'},
        );
      }
      await tester.pumpAndSettle();
      expect(store.state.folderBatch, isNull);
      if (stop == 'complete') {
        expect(find.text('Saved 2 files'), findsOneWidget);
        final receipt = store.state.completedDownload!;
        final reveal = step(store.state, FinishDownload(receipt, reveal: true));
        expect(reveal.effects.whereType<OpenFile>().single.path, '/downloads/');
        expect(
          step(reveal.state, FinishDownload(receipt, reveal: true)).effects,
          isEmpty,
        );
        await _openFolders(tester, store);
        await clickButton(tester, 'folder-browse:$_peer');
        core.push(seq: core.receipt, shares: [share], folders: {'page': page});
        await tester.pumpAndSettle();
        expect(byHint('Open Lake.png'), findsOneWidget);
        final entry = store.state.core.folders!.page!.entries.singleWhere(
          (entry) => entry.path == 'Lake.png',
        );
        final open = OpenFolderCopy(_dialog(store), entry);
        expect(
          step(store.state, open).effects.whereType<OpenFile>().single.path,
          '/downloads/Lake.png',
        );
        core.push();
        expect(step(store.state, open).effects, isEmpty);
        return;
      }
      expect(store.state.completedDownload, isNull);
      expect(core.actions, hasLength(stop == 'cancel' ? 3 : 2));
    });
  }

  testWidgets('one click downloads the listed tree, directory or file', (
    tester,
  ) async {
    final core = _Network();
    final store = await pumpApp(tester, core: core);
    final share = {..._share, 'bytes': 12 << 30};
    final root = _tree('', [_directory('été', size: 12 << 30)]);
    final child = _tree('été', [
      {
        'path': 'été/תמונה.png',
        'size': 12 << 30,
        'id': _file,
        'digest': _digest,
      },
    ]);
    void push([Object? page]) => core.push(
      seq: core.actions.isEmpty ? null : core.receipt,
      shares: [share],
      folders: {
        'destination': '/downloads',
        'free_bytes': 15 << 30,
        'page': page,
      },
    );
    Future<void> download(String prefix, {bool file = false}) async {
      await clickButton(tester, 'folder-download:$_peer:$prefix');
      expect(core.actions.last, {
        'op': 'download',
        'chat': _chat,
        ..._address,
        'prefix': prefix,
        'file': file,
      });
    }

    push();
    await _openFolders(tester, store);
    expect(find.textContaining('12 GB'), findsOneWidget);
    expect(find.textContaining('15 GB free'), findsNothing);
    await download('');
    push();
    await tester.pumpAndSettle();
    await clickButton(tester, 'folder-browse:$_peer');
    push(root);
    await tester.pumpAndSettle();
    final stale = _act(
      store,
      FolderDownload(_peer, _revision, 'été', file: false),
    );
    await download('été');
    push(root);
    await tester.pumpAndSettle();
    await clickButton(tester, 'folder-browse:$_peer:été');
    expect(core.actions.last, {
      'op': 'browse',
      'chat': _chat,
      ..._address,
      'prefix': 'été',
      'offset': 0,
    });
    push(child);
    await tester.pumpAndSettle();
    expect(find.textContaining('12 GB'), findsNWidgets(2));
    expect(find.textContaining('15 GB free'), findsNothing);
    store.dispatch(stale);
    store.dispatch(
      _act(store, FolderDownload(_peer, _revision, 'été', file: true)),
    );
    store.dispatch(
      _act(store, FolderFollow(_peer, _revision, 'été/תמונה.png')),
    );
    store.dispatch(
      _act(store, FolderDownload(_peer, _revision, 'another.png', file: true)),
    );
    expect(core.actions, hasLength(4));
    await download('été/תמונה.png', file: true);
    expect(core.asked('file'), isEmpty);
  });

  testWidgets(
    'paging and breadcrumbs preserve nested positions on a narrow screen',
    (tester) async {
      tester.platformDispatcher.textScaleFactorTestValue = 2;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final core = _Network();
      final store = await pumpApp(
        tester,
        core: core,
        size: const Size(340, 480),
      );
      final share = {..._share, 'count': 99};
      final root = _tree('', [_directory('été', count: 99)]);
      final second = _tree(
        'été',
        [
          {
            'path': 'été/תמונה.png',
            'size': 128,
            'id': _file,
            'digest': _digest,
          },
          _directory('été/Trip', count: 73),
        ],
        offset: 25,
        total: 27,
      );
      Future<void> answer(Map<String, Object?> page) async {
        expect(core.actions.last, {
          'op': 'browse',
          'chat': _chat,
          ..._address,
          'prefix': page['prefix'],
          'offset': page['offset'],
        });
        core.push(seq: core.receipt, shares: [share], folders: {'page': page});
        await tester.pumpAndSettle();
      }

      core.push(shares: [share]);
      await _openFolders(tester, store);
      await clickButton(tester, 'folder-browse:$_peer');
      await answer(root);
      await clickButton(tester, 'folder-browse:$_peer:été');
      await answer(
        _tree('été', [
          for (var i = 0; i < 25; i++) _directory('été/$i'),
        ], total: 27),
      );
      await _press(tester, 'Next page');
      await answer(second);
      final trip = byId('folder-browse:$_peer:été/Trip');
      expect(
        tester.getTopLeft(trip).dy,
        lessThan(tester.getTopLeft(find.text('\u2068תמונה.png\u2069')).dy),
      );
      final deep = _tree('été/Trip', [
        _directory('été/Trip/${'a' * 240}', count: 73),
      ]);
      await clickButton(tester, 'folder-browse:$_peer:été/Trip');
      await answer(deep);
      await _press(tester, '\u2068été\u2069');
      await answer(second);
      await clickButton(tester, 'folder-browse:$_peer:été/Trip');
      await answer(deep);
      await _press(tester, '\u2068Photos\u2069');
      await answer(root);
      Future<void> mouse(int buttons) => tester.tapAt(
        const Offset(150, 210),
        kind: PointerDeviceKind.mouse,
        buttons: buttons,
      );
      await mouse(kBackMouseButton);
      await answer(deep);
      await mouse(kBackMouseButton);
      await answer(second);
      await mouse(kForwardMouseButton);
      await answer(deep);
      await mouse(kForwardMouseButton);
      await answer(root);
      final sent = core.actions.length;
      await mouse(kForwardMouseButton);
      expect(core.actions, hasLength(sent));
      expect(_dialog(store).panel, FolderPanel.browse);
      expect(find.text('Back'), findsNothing);
    },
  );

  testWidgets(
    'check finds local removals; restore one relative path or all available',
    (tester) async {
      tester.platformDispatcher.textScaleFactorTestValue = 2;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final core = _Network();
      final store = await pumpApp(
        tester,
        core: core,
        size: const Size(340, 480),
      );
      const path = 'Day/תמונה.png';
      const first = {'path': 'Day/A', 'available': true};
      const last = {'path': path, 'available': true};
      const gone = {'path': 'Day/B', 'available': false};
      final target = {'chat': _chat, ..._address, 'prefix': 'été'};
      void push(List<Object> removed) => core.push(
        seq: core.actions.isEmpty ? null : core.receipt,
        shares: [
          {..._share, 'count': 2},
        ],
        folders: {
          'can_restore': true,
          'follows': [
            {..._follow, 'status': 'current', 'removed': removed},
          ],
        },
      );

      push([]);
      await _openFolders(tester, store);
      expect(find.text('Removed here'), findsNothing);
      expect(find.textContaining('only affects this device'), findsOneWidget);
      expect(core.actions, isEmpty);
      await clickButton(tester, 'folder-check:$_peer:Photos:été');
      expect(core.actions.single, {'op': 'check', ...target});
      push([
        first,
        gone,
        for (var i = 0; i < 100; i++) {'path': 'Day/$i', 'available': false},
        last,
      ]);
      await tester.pumpAndSettle();
      expect(find.text('Removed here'), findsOneWidget);
      expect(find.text('\u2068Day/B\u2069'), findsOneWidget);
      expect(find.text('Unavailable'), findsWidgets);
      expect(find.text('Get it again'), findsOneWidget);
      expect(find.text('Restore all removed'), findsOneWidget);
      expect(find.text('\u2068$path\u2069'), findsNothing);
      final stale = _act(
        store,
        FolderRestore(_peer, _revision, 'été', 'Day/A'),
      );
      await _press(tester, 'Last');
      expect(find.text('\u2068$path\u2069'), findsOneWidget);
      expect(find.text('\u2068Day/A\u2069'), findsNothing);
      store.dispatch(stale);
      store.dispatch(_act(store, stale.action));
      expect(core.actions, hasLength(1));
      await clickButton(tester, 'folder-restore:$_peer:été:$path');
      expect(core.actions.last, {'op': 'restore', ...target, 'path': path});
      push([first, gone]);
      await tester.pumpAndSettle();
      expect(find.text('\u2068Day/A\u2069'), findsOneWidget);
      expect(find.text('Get it again'), findsOneWidget);
      expect(find.text('Restore all removed'), findsNothing);
      store.dispatch(_act(store, FolderRestore.all(_peer, _revision, 'été')));
      push([first, gone, last]);
      await tester.pumpAndSettle();
      expect(find.text('Get it again'), findsNWidgets(2));
      expect(core.actions, hasLength(2));
      await clickButton(tester, 'folder-restore-all:$_peer:Photos:été');
      expect(core.actions.last, {'op': 'restore', ...target});
      push([gone]);
      await tester.pumpAndSettle();
      expect(find.text('Unavailable'), findsOneWidget);
      expect(find.text('Get it again'), findsNothing);
      expect(find.text('Restore all removed'), findsNothing);
      expect(core.actions, hasLength(3));
    },
  );

  testWidgets(
    'only getting the subfolder again resumes new files, even with none offered',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(tester, core: core);
      const folder = 'Nested/Trip';
      const first = {'path': '$folder/A', 'available': true};
      const target = {'chat': _chat, 'prefix': 'été'};
      Future<void> push(
        List<Object> removed, {
        List<String> folders = const [folder],
        String? revision,
      }) async {
        core.push(
          seq: core.actions.isEmpty ? null : core.receipt,
          shares: [
            {..._share, 'revision': revision ?? _revision, 'count': 3},
          ],
          folders: {
            'can_restore': true,
            'can_restore_folder': true,
            'follows': [
              {
                ..._follow,
                'status': 'current',
                'removed': removed,
                'removed_folders': folders,
              },
            ],
          },
        );
        await tester.pumpAndSettle();
      }

      await push([first]);
      await _openFolders(tester, store);
      expect(find.textContaining('skip new files'), findsOneWidget);
      expect(find.textContaining('syncs new files'), findsOneWidget);
      expect(find.text('Get folder again'), findsOneWidget);
      expect(find.text('Restore all removed'), findsNothing);
      await _press(tester, 'Get it again');
      expect(core.actions.single, {
        'op': 'restore',
        ..._address,
        ...target,
        'path': '$folder/A',
      });
      await push([]);
      expect(find.text('Get it again'), findsNothing);
      expect(find.text('Get folder again'), findsOneWidget);

      await push([
        {'path': '$folder/new', 'available': true},
        {'path': '$folder/Day/B', 'available': true},
      ], revision: _reviewId);
      expect(find.text('\u2068$folder/new\u2069'), findsOneWidget);
      expect(find.text('Get it again'), findsNWidgets(2));
      await _press(tester, 'Restore all removed');
      final latest = {...target, 'sender': _peer, 'revision': _reviewId};
      expect(core.actions.last, {'op': 'restore', ...latest});

      await push([], revision: _reviewId);
      expect(find.text('Removed here'), findsOneWidget);
      expect(find.text('Restore all removed'), findsNothing);
      await clickButton(tester, 'folder-restore-folder:$_peer:été:$folder');
      expect(core.actions.last, {
        'op': 'restore_folder',
        ...latest,
        'path': folder,
      });
      await push([], folders: [], revision: _reviewId);
      expect(find.text('Removed here'), findsNothing);
      expect(core.actions, hasLength(3));
    },
  );

  testWidgets('only visible removed folders and files can be restored', (
    tester,
  ) async {
    final core = _Network();
    final store = await pumpApp(tester, core: core, size: const Size(340, 480));
    void push(List<String> folders) => core.push(
      shares: [_share],
      folders: {
        'can_restore': true,
        'can_restore_folder': true,
        'follows': [
          {
            ..._follow,
            'status': 'current',
            'removed_folders': folders,
            'removed': [
              for (var i = 0; i < 5; i++) {'path': 'Day/$i', 'available': true},
            ],
          },
        ],
      },
    );
    push(['A', 'B', 'C', 'D', 'E', 'Day']);
    await _openFolders(tester, store);
    expect(find.text('1–5 of 11'), findsOneWidget);
    expect(find.text('Get folder again'), findsNWidgets(5));
    expect(find.text('Get it again'), findsNothing);
    final stale = _act(
      store,
      FolderRestoreSubfolder(_peer, _revision, 'été', 'A'),
    );
    final day = FolderRestoreSubfolder(_peer, _revision, 'été', 'Day');
    store.dispatch(_act(store, day));
    await _press(tester, 'Next');
    expect(find.text('6–10 of 11'), findsOneWidget);
    expect(find.text('Get folder again'), findsOneWidget);
    expect(find.text('Get it again'), findsNWidgets(4));
    expect(find.text('\u2068Day/4\u2069'), findsNothing);
    store.dispatch(stale);
    store.dispatch(_act(store, stale.action));
    store.dispatch(
      _act(store, FolderRestore(_peer, _revision, 'été', 'Day/4')),
    );
    expect(core.actions, isEmpty);
    await _press(tester, 'Next');
    expect(find.text('\u2068Day/4\u2069'), findsOneWidget);
    expect(find.text('Get folder again'), findsNothing);
    store.dispatch(_act(store, day));
    expect(core.actions, isEmpty);
    push(['Day']);
    await tester.pumpAndSettle();
    expect(find.text('1–5 of 6'), findsOneWidget);
    await _press(tester, 'Get folder again');
    expect(core.actions.single, {
      'op': 'restore_folder',
      'chat': _chat,
      ..._address,
      'prefix': 'été',
      'path': 'Day',
    });
  });

  testWidgets('check and restore require a supported, live, current follow', (
    tester,
  ) async {
    final core = _Network();
    final store = await pumpApp(tester, core: core);
    final current = {
      ..._follow,
      'status': 'current',
      'removed_folders': ['Day'],
      'removed': [
        {'path': 'A', 'available': true},
        {'path': 'B', 'available': true},
        {'path': 'C', 'available': false},
      ],
    };
    void push({
      bool? capability = true,
      bool? folderCapability = true,
      Map<String, Object?>? follow,
      Map<String, Object?>? share,
    }) => core.push(
      shares: [share ?? _share],
      folders: {
        'can_restore': ?capability,
        'can_restore_folder': ?folderCapability,
        'follows': [follow ?? current],
      },
    );
    final folder = FolderRestoreSubfolder(_peer, _revision, 'été', 'Day');
    final actions = [
      FolderCheck(_peer, _revision, 'été'),
      FolderRestore(_peer, _revision, 'été', 'A'),
      FolderRestore.all(_peer, _revision, 'été'),
      folder,
    ];
    push();
    await _openFolders(tester, store);
    final stale = [for (final action in actions) _act(store, action)];
    for (final update in [
      () => push(capability: null, folderCapability: null),
      () => push(capability: false, folderCapability: false),
      () => push(follow: {..._follow, 'status': 'current'}),
      () => push(share: {..._share, 'online': false}),
      () => push(share: {..._share, 'name': 'Other'}),
      for (final status in ['waiting', 'syncing', 'failed'])
        () => push(follow: {...current, 'status': status}),
    ]) {
      update();
      await tester.pumpAndSettle();
      expect(find.text('Stop following'), findsOneWidget);
      expect(find.text('Get it again'), findsNothing);
      expect(find.text('Get folder again'), findsNothing);
      expect(find.text('Restore all removed'), findsNothing);
      expect(find.text('Check now'), findsNothing);
      for (final action in actions) {
        store.dispatch(_act(store, action));
      }
      expect(core.actions, isEmpty);
    }
    for (final capability in [null, false]) {
      push(folderCapability: capability);
      await tester.pumpAndSettle();
      expect(find.text('Get it again'), findsNWidgets(2));
      expect(find.text('Get folder again'), findsNothing);
      store.dispatch(_act(store, folder));
      expect(core.actions, isEmpty);
    }
    push();
    await tester.pumpAndSettle();
    expect(find.text('Check now'), findsOneWidget);
    expect(find.text('Get folder again'), findsOneWidget);
    for (final event in stale) {
      store.dispatch(event);
    }
    for (final action in [
      FolderCheck(_peer, _reviewId, 'été'),
      FolderCheck(_peer, _revision, ''),
      FolderRestore.all(_peer, _reviewId, 'été'),
      FolderRestore.all(_peer, _revision, ''),
      FolderRestoreSubfolder(_peer, _reviewId, 'été', 'Day'),
      FolderRestoreSubfolder(_peer, _revision, '', 'Day'),
      for (final path in ['A', 'missing', 'été/Day', 'Day/', ''])
        FolderRestoreSubfolder(_peer, _revision, 'été', path),
      for (final path in ['Day', 'C', 'missing', 'été/A', ''])
        FolderRestore(_peer, _revision, 'été', path),
    ]) {
      store.dispatch(_act(store, action));
    }
    expect(core.actions, isEmpty);
  });

  testWidgets('retry is bound to the failed subtree and its live revision', (
    tester,
  ) async {
    final core = _Network();
    final store = await pumpApp(tester, core: core);
    final failed = {
      'follows': [
        {..._follow, 'status': 'failed'},
      ],
    };
    core.push(shares: [_share], folders: failed);
    await _openFolders(tester, store);
    expect(find.text('Retry sync'), findsNothing);
    core.push(shares: [_share], folders: {...failed, 'can_retry': true});
    await tester.pumpAndSettle();
    expect(find.text('Use this folder…'), findsNothing);
    await clickButton(tester, 'folder-retry:$_peer:Photos:été');
    expect(core.actions.single, {
      'op': 'retry',
      'chat': _chat,
      ..._address,
      'prefix': 'été',
    });
    core.push(
      seq: core.receipt,
      shares: [_share],
      folders: {
        'can_retry': true,
        'follows': [
          {..._follow, 'status': 'current'},
        ],
      },
    );
    await tester.pumpAndSettle();
    expect(find.text('Retry sync'), findsNothing);
    core.push(
      folders: {...failed, 'can_retry': true},
      extra: {'online': false},
    );
    await tester.pumpAndSettle();
    expect(find.text('Retry sync'), findsNothing);
    expect(find.text('Stop following'), findsOneWidget);
  });

  testWidgets('only a confirmed replacement can resume a failed follow', (
    tester,
  ) async {
    final core = _Network();
    final store = await pumpApp(tester, core: core, size: const Size(340, 480));
    const path = '/media/Backup drive/restored/été';
    final token = '01abcdef' * 8;
    void push(String status, Object replacement, {bool retry = true}) =>
        core.push(
          shares: [_share],
          folders: {
            'can_retry': retry,
            'follows': [
              {
                ..._follow,
                'path': path,
                'status': status,
                'replacement': replacement,
              },
            ],
          },
        );
    push('current', token);
    await _openFolders(tester, store);
    expect(find.text('Use this folder…'), findsNothing);
    push('failed', token, retry: false);
    await tester.pumpAndSettle();
    expect(find.text('Use this folder…'), findsNothing);
    for (final invalid in [token.toUpperCase(), token.substring(1), 42]) {
      push('failed', invalid);
      await tester.pumpAndSettle();
      expect(find.text('Retry sync'), findsOneWidget);
      expect(find.text('Use this folder…'), findsNothing);
    }

    push('failed', token);
    await tester.pumpAndSettle();
    expect(find.text('Retry sync'), findsOneWidget);
    expect(find.text('Use this folder…'), findsOneWidget);
    store.dispatch(_act(store, FolderRebind(_peer, _revision, 'été', token)));
    await clickButton(tester, 'folder-rebind:$_peer:Photos:été');
    expect(find.textContaining(path), findsOneWidget);
    expect(
      find.textContaining('The original folder was replaced or moved'),
      findsOneWidget,
    );
    expect(
      find.textContaining('Missing files will download again'),
      findsOneWidget,
    );
    expect(find.textContaining('“Removed here” stay removed'), findsOneWidget);
    expect(find.textContaining('This folder is empty'), findsNothing);
    expect(
      find.textContaining('local edits won’t be overwritten'),
      findsOneWidget,
    );
    expect(find.textContaining(token), findsNothing);
    final canceled = _act(store, _dialog(store).rebind!);
    await _press(tester, 'Cancel');
    expect(find.text('Retry sync'), findsOneWidget);
    await _press(tester, 'Use this folder…');
    store.dispatch(canceled);
    store.dispatch(_act(store, FolderRebind(_peer, _revision, 'été', _digest)));
    expect(core.actions, isEmpty);

    // An unchanged candidate survives a routine snapshot refresh.
    push('failed', token);
    await tester.pumpAndSettle();
    await _press(tester, 'Use this folder');
    expect(core.actions.single, {
      'op': 'rebind',
      'chat': _chat,
      ..._address,
      'prefix': 'été',
      'replacement': token,
    });
  });

  testWidgets('an emptied replacement needs a fresh download confirmation', (
    tester,
  ) async {
    final core = _Network();
    final store = await pumpApp(tester, core: core, size: const Size(340, 480));
    void push(bool empty) => core.push(
      shares: [_share],
      folders: {
        'can_retry': true,
        'follows': [
          {
            ..._follow,
            'status': 'failed',
            'replacement': _digest,
            'replacement_empty': empty,
          },
        ],
      },
    );
    push(false);
    await _openFolders(tester, store);
    await _press(tester, 'Use this folder…');
    expect(
      find.textContaining('Missing files will download again'),
      findsOneWidget,
    );
    expect(find.textContaining('This folder is empty'), findsNothing);
    final stale = _act(store, _dialog(store).rebind!);
    push(true);
    await tester.pumpAndSettle();
    expect(find.text('Use this folder'), findsNothing);
    await _press(tester, 'Use this folder…');
    store.dispatch(stale);
    store.dispatch(_act(store, stale.action));
    expect(core.actions, isEmpty);
    expect(find.textContaining('This folder is empty'), findsOneWidget);
    expect(
      find.textContaining('Check that the correct drive is connected'),
      findsOneWidget,
    );
    expect(
      find.textContaining(
        'download everything again except files and folders already marked “Removed here”',
      ),
      findsOneWidget,
    );
    expect(
      find.textContaining('Missing files will download again'),
      findsNothing,
    );
    expect(find.widgetWithText(FilledButton, 'Cancel'), findsOneWidget);
    expect(find.widgetWithText(TextButton, 'Use this folder'), findsOneWidget);
    await _press(tester, 'Use this folder');
    expect(core.actions.single, {
      'op': 'rebind',
      'chat': _chat,
      ..._address,
      'prefix': 'été',
      'replacement': _digest,
    });
  });

  testWidgets('a replacement confirmation cannot move to another target', (
    tester,
  ) async {
    final core = _Network();
    final store = await pumpApp(tester, core: core);
    void push({
      Map<String, Object?> share = const {},
      Map<String, Object?> follow = const {},
      bool retry = true,
    }) => core.push(
      shares: [
        {..._share, ...share},
      ],
      folders: {
        'can_retry': retry,
        'follows': [
          {..._follow, 'status': 'failed', 'replacement': _digest, ...follow},
        ],
      },
    );
    push();
    await _openFolders(tester, store);
    final view = store.state.core.folders!;
    final stale = FolderReviewReplacement(
      _dialog(store),
      view,
      view.follows.single,
    );
    push(follow: {'replacement': _file});
    await tester.pumpAndSettle();
    store.dispatch(stale);
    expect(_dialog(store).panel, FolderPanel.home);

    for (final change in [
      () => push(follow: {'replacement': _file}),
      () => push(share: {'revision': _reviewId}),
      () => push(follow: {'path': '/different/été'}),
      () => push(follow: {'replacement': null}),
      () => push(follow: {'status': 'current'}),
      () => push(share: {'online': false}),
      () => push(share: {'name': 'Other'}),
      () => push(retry: false),
    ]) {
      push();
      await tester.pumpAndSettle();
      await _press(tester, 'Use this folder…');
      final confirm = _act(store, _dialog(store).rebind!);
      change();
      await tester.pumpAndSettle();
      expect(find.text('Use this folder'), findsNothing);
      expect(find.text('Stop following'), findsOneWidget);
      store.dispatch(confirm);
      store.dispatch(_act(store, confirm.action));
      expect(core.actions, isEmpty);
    }
  });

  testWidgets('existing subscriptions can be stopped even offline', (
    tester,
  ) async {
    final core = _Network();
    final store = await pumpApp(tester, core: core);
    core.push(
      shares: [_share],
      folders: {
        'follows': [
          {..._follow, 'prefix': '', 'status': 'current'},
        ],
      },
    );
    await _openFolders(tester, store);
    expect(find.text('Follow'), findsNothing);
    expect(find.text('Up to date'), findsWidgets);
    await _press(tester, 'Stop following');
    expect(core.actions.last, {
      'op': 'unfollow',
      'chat': _chat,
      'sender': _peer,
      'name': 'Photos',
      'prefix': '',
    });
    core.push(
      seq: core.receipt,
      shares: [_share],
      folders: {
        'follows': [
          {..._follow, 'status': 'syncing'},
        ],
      },
    );
    await tester.pumpAndSettle();
    expect(find.text('Syncing…'), findsOneWidget);
    core.push(
      folders: {
        'follows': [_follow],
      },
      extra: {'online': false},
    );
    await tester.pumpAndSettle();
    expect(find.text('Waiting for source'), findsOneWidget);
    expect(find.textContaining('/downloads/été'), findsOneWidget);
    expect(byId('folder-browse:$_peer'), findsNothing);
    await clickButton(tester, 'folder-stop-follow:$_peer:Photos:été');
    expect(core.actions.last, {
      'op': 'unfollow',
      'chat': _chat,
      'sender': _peer,
      'name': 'Photos',
      'prefix': 'été',
    });
    core.push(seq: core.receipt, extra: {'online': false});
    await tester.pumpAndSettle();
    expect(find.text('Stop following'), findsNothing);
  });

  test(
    'invalid destinations, tree addresses and subscriptions fail closed',
    () {
      for (final extra in [
        {'destination': 'relative'},
        {'free_bytes': -1},
        {
          'page': _tree('été', [_directory('other/Trip')]),
        },
        {
          'page': _tree('été', [_directory('été/../Trip')]),
        },
        {
          'page': _tree('', [_directory('Trip'), _directory('Trip')]),
        },
        {
          'follows': [_follow, _follow],
        },
        {
          'follows': [
            {..._follow, 'prefix': '/été'},
          ],
        },
        {
          'follows': [
            {..._follow, 'status': 'unknown'},
          ],
        },
        for (final folders in [
          [''],
          ['Day/'],
          ['../Day'],
          ['Day', 'Day'],
          [42],
        ])
          {
            'follows': [
              {..._follow, 'removed_folders': folders},
            ],
          },
        for (final removed in [
          [
            {'path': '../A', 'available': true},
          ],
          [
            {'path': 'A'},
          ],
          [
            {'path': 'A', 'available': 'true'},
          ],
          [
            {'path': 'A', 'available': false},
            {'path': 'A', 'available': true},
          ],
        ])
          {
            'follows': [
              {..._follow, 'removed': removed},
            ],
          },
      ]) {
        expect(
          FolderView.decode({
            'busy': false,
            'connected': 1,
            'shares': [_share],
            ...extra,
          }),
          isNull,
          reason: '$extra',
        );
      }
    },
  );

  testWidgets(
    'manual Save as needs a fresh destination and a separate confirmation',
    (tester) async {
      final core = _Network();
      final store = await pumpApp(
        tester,
        core: core,
        size: const Size(340, 460),
      );
      core.push(shares: [_share]);
      await tester.pumpAndSettle();
      store.dispatch(const ShowFolders());
      await tester.pumpAndSettle();
      await clickButton(tester, 'folder-browse:$_peer');
      core.push(
        seq: core.receipt,
        shares: [_share],
        files: [_card],
        folders: {'page': _page},
      );
      await tester.pumpAndSettle();
      await tester.tap(byHint('More folder actions'));
      await tester.pumpAndSettle();
      await _press(tester, 'Save folder as…');
      final field = _path('folder-destination-path');
      expect(tester.widget<TextField>(field).controller!.text, isEmpty);
      Future<void> type(String path) => IOOverrides.runZoned(
        () => tester.enterText(field, path),
        fseGetType: (name, followLinks) async {
          expect(followLinks, isFalse);
          return name == '/taken'
              ? FileSystemEntityType.link
              : FileSystemEntityType.notFound;
        },
      );
      await type('/taken');
      await tester.pumpAndSettle();
      expect(find.textContaining('already exists'), findsOneWidget);
      expect(focusActions(tester, 'folder-destination-save'), 0);
      await type('/new directory');
      await tester.pumpAndSettle();
      await clickButton(tester, 'folder-destination-save');
      expect(find.textContaining('1 file · 128 B'), findsOneWidget);
      expect(find.textContaining('/new directory'), findsOneWidget);
      expect(core.actions, hasLength(1));
      await _press(tester, 'Create directory and download');
      expect(core.actions.last, {
        'op': 'save',
        'chat': _chat,
        ..._address,
        'path': '/new directory',
      });
      core.push(
        seq: core.receipt,
        shares: [_share],
        folders: {
          'save': {..._address, 'name': 'Photos', 'count': 1, 'done': 0},
        },
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('0 of 1'), findsOneWidget);
      await tester.tap(byHint('Cancel download queue'));
      expect(core.actions.last, {'op': 'cancel_save', 'chat': _chat});
      core.push(
        seq: core.receipt,
        shares: [_share],
        folders: {'saved': '/new directory'},
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('Saved to'), findsNothing);
      expect(core.asked('file'), isEmpty);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  test(
    'stale reviews, network changes and malformed views never authorize a share',
    () {
      final core = _Network();
      final store = Store(core, clientId: 't');
      addTearDown(store.dispose);
      final folders = {'review': _review()};
      for (final extra in [
        {'folders': null},
        {'safe_mode': 'text_only'},
        {'network_read_only': 'Upgrade needed'},
        {
          'chats': [safeChannel.toJson()],
        },
        {
          'folders': {
            'connected': 1,
            'busy': false,
            'shares': [],
            'review': {..._review(), 'entries': []},
          },
        },
      ]) {
        core.push(folders: folders);
        store.dispatch(const SelectChat(_chat));
        store.dispatch(const ShowFolders());
        final stale = _act(store, FolderConfirm(_reviewId));
        core.push(folders: folders, extra: extra);
        expect(store.state.hasFolders(_chat), isFalse);
        expect(store.state.hasFolders(safeChannel.id), isFalse);
        store.dispatch(stale);
        core.push(folders: folders);
        store.dispatch(const ShowFolders());
        store.dispatch(stale);
        store.dispatch(const Escape());
      }
      store.dispatch(const ShowFolders());
      final stale = _act(store, FolderConfirm(_reviewId));
      core.push(
        folders: {
          'review': {..._review(), 'id': '9' * 64},
        },
      );
      store.dispatch(stale);
      expect(_dialog(store).panel, FolderPanel.home);
      core.push(folders: folders, extra: {'network_id': '8' * 64});
      store.dispatch(stale);
      expect(store.state.coreStopped, isNotNull);
      expect(core.actions, isEmpty);
    },
  );

  test('stop and download confirmations cannot cross a listing change', () {
    final core = _Network();
    final store = Store(core, clientId: 't');
    addTearDown(store.dispose);
    core.push(shares: [_mine]);
    store.dispatch(const SelectChat(_chat));
    store.dispatch(const ShowFolders());
    void go(FolderPanel panel) =>
        store.dispatch(FolderNavigate(_dialog(store), panel));
    store.dispatch(_act(store, FolderStop(_revision)));
    go(FolderPanel.stop);
    final stop = _act(store, FolderStop(_revision));
    core.push(shares: [_share]);
    store.dispatch(stop);
    expect(core.actions, isEmpty);
    store.dispatch(_act(store, FolderBrowse(_peer, _revision, 0)));
    core.push(seq: core.receipt, shares: [_share], folders: {'page': _page});
    const path = '/local/new';
    final save = FolderSave(_peer, _revision, path);
    go(FolderPanel.destination);
    store.dispatch(const FolderPath(path));
    store.dispatch(_act(store, save));
    go(FolderPanel.save);
    expect(_dialog(store).panel, FolderPanel.save);
    final confirmed = _act(store, save);
    core.push(
      shares: [
        {..._share, 'revision': '2' * 64},
      ],
    );
    expect(_dialog(store).panel, FolderPanel.home);
    store.dispatch(confirmed);
    expect(core.actions, hasLength(1));
  });

  test('no controls for a stale or mismatched card, even in a valid page', () {
    final core = _Network();
    final store = Store(core, clientId: 't');
    addTearDown(store.dispose);
    final key = (chat: _chat, sender: _peer, id: _file);
    for (final files in [
      [
        {..._card, 'filename': 'another.png'},
      ],
      [
        {..._card, 'folder': false},
      ],
      [
        {..._card, 'post_id': 'not-a-folder'},
      ],
      [_card, _card],
    ]) {
      core.push(shares: [_share], files: files, folders: {'page': _page});
      expect(store.state.file(key), isNull);
      expect(store.state.filesOf(_chat), isEmpty);
    }
    core.push(
      shares: [_share],
      files: [_card],
      folders: {'page': _page},
      extra: {'online': false},
    );
    expect(store.state.file(key), isNull);
    expect(store.state.liveFolders, isEmpty);
    expect(core.asked('file'), isEmpty);
  });

  test(
    'overtaken receipt releases busy state without replacing a newer listing',
    () {
      final core = _Network();
      final store = Store(core, clientId: 't');
      addTearDown(store.dispose);
      core.push(shares: [_mine]);
      store.dispatch(const SelectChat(_chat));
      store.dispatch(const ShowFolders());
      store.dispatch(_act(store, const FolderRescan()));
      core.push(shares: [_mine], folders: {'review': _review()});
      expect(store.state.folderSeq, core.receipt);
      core.push(
        revision: 1,
        seq: core.receipt,
        shares: [_mine],
        folders: {'busy': true},
      );
      expect(_dialog(store).panel, FolderPanel.review);
      store.dispatch(_act(store, FolderConfirm(_reviewId)));
      core.push(
        seq: core.receipt,
        shares: [_mine],
        extra: {
          'error_kind': 'folder_changed',
          'error': 'Review the folder again.',
        },
      );
      expect(store.state.folderError, 'Review the folder again.');
      expect(store.state.folderSeq, isNull);
      expect(core.actions, hasLength(2));
    },
  );
}
