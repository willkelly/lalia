// Three real Stores on an Alice—Bob—Carol network. Only Bob can relay.
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/friend_folders_io.dart';
import 'package:lalia/core/network_pairing.dart';
import 'package:lalia/core/network_pairing_io.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/drafts_io.dart';
import 'package:lalia/ui/friend_networks.dart';
import 'package:lalia/ui/inline_image.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/network_profiles.dart';
import 'support/until.dart';

const _general = '#general';
const _safe = '#safe-mode';

Future<(Store, Future<void> Function())> _open(
  NetworkProfile profile, {
  bool restart = false,
  String initial = _general,
  String draft = '',
  List<String> channels = const [],
  String? incomingChannel,
  void Function(Snapshot page)? onOpening,
}) async {
  final core = await ProcessCore.start(
    profile.executable,
    stateFile: profile.dir,
  );
  if (onOpening != null) {
    final subscription = core.opening.listen((page) {
      expect(core.draftDatabase, isNull);
      onOpening(page);
    });
    addTearDown(subscription.cancel);
  }
  // Deliberately reuse client IDs across authors, but not across restarts.
  final store = Store(core, clientId: restart ? 'second' : 'first');
  var stopped = false;
  Future<void> stop() async {
    if (stopped) return;
    stopped = true;
    try {
      await store.close();
    } finally {
      expect(await core.close(), 0);
    }
  }

  addTearDown(stop);
  await until(store, (s) => s.baseline);
  await store.flushChannelPreferences();
  // A live peer can deliver a new channel before preferences finish loading.
  // Channels expected from disk must already be present on restart.
  if (incomingChannel != null) {
    await until(store, (s) => s.core.chats.any((c) => c.id == incomingChannel));
  }
  final s = store.state;
  expect(s.core.simulated, isFalse);
  expect(s.core.networkId, isNotNull);
  expect(s.core.remoteEndpoint, isNull);
  expect(
    s.core.chats.map((c) => c.id),
    unorderedEquals([_general, _safe, ...channels, ?incomingChannel]),
  );
  expect(s.core.defaultChat, _general);
  expect(store.channelError, isNull);
  expect(store.draftError, isNull);
  expect(s.conv(initial).draft, draft);
  expect(s.pending, isEmpty);
  // The window opens the Store's choice after the preferences read.
  final chat = store.initialNetworkChat;
  expect(chat, initial);
  if (s.activeChat == null) store.dispatch(SelectChat(chat!));
  expect(store.state.activeChat, initial);
  return (store, stop);
}

Future<void> _connected(Store store, Map<String, String?> links) async {
  await until(
    store,
    (s) => links.keys.every((id) => s.core.routes[id]?.status == 'online'),
  );
  final s = store.state;
  expect(s.online, isTrue);
  expect(s.core.safeMode, isNull);
  expect(s.core.updateNeeded, isNull);
  expect(s.core.routes.keys, unorderedEquals(links.keys));
  for (final entry in links.entries) {
    final route = s.core.routes[entry.key]!;
    expect(route.safeMode, entry.value == null ? null : 'text_only');
    expect(route.updateNeeded, entry.value);
  }
}

void _queued(Row row) {
  expect(row.status, 'queued');
  expect(row.confirmed, isFalse);
  expect(deliveryLabel(row), 'Queued on this device');
}

Future<Row> _post(
  Store store,
  String chat,
  String text, {
  bool queued = false,
}) async {
  expect(store.state.activeChat, chat);
  store.dispatch(DraftChanged(chat, text, text.length, text.length));
  store.dispatch(Submit(chat));
  final id = store.state.pending.values.single.id;
  await until(store, (s) => s.pending.isEmpty);
  final s = store.state;
  expect(s.lastError, isNull);
  expect(s.conv(chat).draft, isEmpty);
  final row = s.row(chat, id)!;
  expect(row.text, text);
  expect(row.author, localMember);
  expect(row.eventId, isNotNull);
  if (queued) {
    _queued(row);
  } else {
    await until(store, (s) => s.row(chat, id)?.peer == true);
  }
  return row;
}

Future<void> _exercise(String current, String chat, {String? next}) async {
  final root = await Directory.systemTemp.createTemp('lalia-network-');
  addTearDown(() => root.delete(recursive: true));
  final (:alice, :bob, :carol) = await networkProfiles(
    root,
    current,
    next: next,
  );
  final (a, stopA) = await _open(alice);
  final (c, stopC) = await _open(carol);
  final network = a.state.core.networkId;
  final aid = a.state.core.localEndpoint!;
  final cid = c.state.core.localEndpoint!;
  final posts = <({String author, Row row})>[];

  Future<void> post(Store store, String text, {bool offline = false}) async {
    final row = await _post(store, chat, text, queued: offline);
    posts.add((author: store.state.core.localEndpoint!, row: row));
  }

  Future<void> history(Store store) async {
    // A newer inventory slot can arrive before its predecessor's body.
    await until(
      store,
      (s) => s.rowsOf(chat).where((r) => r.gap == null).length >= posts.length,
    );
    final s = store.state;
    expect(s.core.networkId, network);
    expect(s.lastError, isNull);
    final rows = s.rowsOf(chat);
    expect(rows, hasLength(posts.length));
    expect(s.rowsOf(chat == _safe ? _general : _safe), isEmpty);
    for (final (i, post) in posts.indexed) {
      final row = rows[i];
      final mine = post.author == s.core.localEndpoint;
      expect(row.text, post.row.text);
      expect(row.eventId, post.row.eventId);
      expect(row.replyEvent, post.row.replyEvent);
      expect(row.replyUnavailable, isFalse);
      expect(row.author, mine ? localMember : post.author);
      expect(row.id, mine ? post.row.id : '${post.author}:${post.row.id}');
      expect(row.status, mine ? 'sent' : 'received');
      expect(row.peer, mine);
      expect(row.history, isFalse);
      expect(row.device, isFalse);
      expect(deliveryLabel(row), mine ? 'Sent to a peer' : null);
    }
  }

  // Neither a stale submit nor an incoming post can open the public channel.
  const private = 'not for the network';
  c.dispatch(const DraftChanged(_safe, private, 0, 0));
  c.dispatch(const Submit(_safe));
  expect(c.state.pending, isEmpty);
  expect(c.state.conv(_safe).draft, private);
  if (chat == _safe) a.dispatch(const SelectChat(_safe));
  await post(a, 'Hello Carol', offline: true);

  final (b, stopB) = await _open(bob);
  final bid = b.state.core.localEndpoint!;
  expect({aid, bid, cid}, hasLength(3));
  final bobLinks = {aid: null, cid: next == null ? null : 'local'};
  final carolLinks = {bid: next == null ? null : 'remote'};
  await _connected(a, {bid: null});
  await _connected(b, bobLinks);
  await _connected(c, carolLinks);
  await until(a, (s) => s.row(chat, posts.single.row.id)?.peer == true);
  await history(c);
  expect(c.state.activeChat, _general);
  expect(c.state.conv(_safe).draft, private);
  expect(b.state.activeChat, _general);

  final target = c.state.rowsOf(chat).single;
  expect(c.state.canReact(target), chat == _general);
  if (chat == _general) {
    final toggle = ToggleReaction(chat, target.eventId!, '🎉');
    c.dispatch(toggle);
    await until(c, (s) => s.reacting.isEmpty);
    expect(c.state.lastError, isNull);
    final account = c.state.core.networkNames[cid]!.account!;
    for (final store in [c, b, a]) {
      await until(store, (s) {
        final reaction = s.rowsOf(chat).single.reactions['🎉'];
        return reaction != null && !reaction.pending;
      });
      final reaction = store.state.rowsOf(chat).single.reactions['🎉']!;
      expect(reaction.members, [store == c ? localMember : account]);
    }
    c.dispatch(toggle);
    for (final store in [c, b, a]) {
      await until(store, (s) => s.rowsOf(chat).single.reactions.isEmpty);
    }
  }

  // Bob relays in both directions without submitting his own draft, even
  // when an old private composer sends input for a different destination.
  if (chat == _safe) {
    b.dispatch(const SelectChat(_safe));
    c.dispatch(const SelectChat(_safe));
  }
  b.dispatch(DraftChanged(chat, 'unfinished', 0, 0));
  b.dispatch(const DraftChanged('#dev', private, 0, 0));
  b.dispatch(const Submit('#dev'));
  expect(b.state.pending, isEmpty);
  c.dispatch(Reply(chat, target.eventId!));
  expect(c.state.conv(chat).quote, chat == _general ? target.eventId : null);
  await post(c, 'Hello Alice');
  expect(posts.last.row.replyEvent, chat == _general ? target.eventId : null);
  await history(a);
  await history(b);
  await history(c);
  await stopC();
  await until(b, (s) => s.core.routes[cid]?.status == 'offline');
  expect(b.state.online, isTrue);
  if (chat == _general) a.dispatch(Reply(chat, posts.last.row.eventId!));
  await post(a, 'For Carol when she returns');
  if (chat == _general) {
    expect(posts.last.row.replyEvent, posts[1].row.eventId);
  }
  await history(b);
  expect(b.state.conv(chat).draft, 'unfinished');
  await stopA();
  await stopB();

  // The relay must supply Alice's last post from disk while she is away.
  final (reopenedB, _) = await _open(
    bob,
    restart: true,
    initial: chat,
    draft: 'unfinished',
  );
  expect(reopenedB.state.core.localEndpoint, bid);
  await history(reopenedB);
  final (reopenedC, _) = await _open(carol, restart: true, initial: chat);
  expect(reopenedC.state.core.localEndpoint, cid);
  await history(reopenedC);
  expect(reopenedC.state.activeChat, chat);
  if (chat == _general) expect(reopenedC.state.conv(_safe).draft, private);
  await post(reopenedC, 'Caught up');
  await history(reopenedB);
  await post(reopenedB, 'Welcome back');
  final (reopenedA, _) = await _open(alice, restart: true, initial: chat);
  expect(reopenedA.state.core.localEndpoint, aid);
  await _connected(reopenedA, {bid: null});
  await _connected(reopenedB, bobLinks);
  await _connected(reopenedC, carolLinks);
  for (final store in [reopenedA, reopenedB, reopenedC]) {
    await history(store);
  }
}

Future<LibraryReview> _shareFromFolder(
  Store a,
  File source,
  List<int> bytes,
  String chat,
) async {
  LibraryDialog browser() => switch (a.state.dialog) {
    final LibraryDialog d => d,
    _ => fail('Missing browser: ${a.state.lastError}'),
  };
  Future<void> ask(LibraryAction action) async {
    a.dispatch(LibraryAct(browser(), action));
    expect(browser().sent, isNotNull, reason: action.op);
    await until(
      a,
      (s) => s.dialog is! LibraryDialog || browser().pending == null,
    );
    expect(browser().problem, isNull, reason: action.op);
  }

  Future<LibraryReview> review() async {
    final page = a.state.core.library!.page!;
    expect(page.entry('unshared.txt'), isNotNull);
    await ask(LibraryMeasure(page, 'sample.bin', chat));
    final selected = browser().review!;
    expect(selected.chat, chat);
    expect(selected.recipient, chat);
    expect(selected.retention, 'separate_approval');
    expect(a.state.rowsOf(chat), isEmpty);
    return selected;
  }

  await source.writeAsBytes(bytes.reversed.toList());
  await File('${source.parent.path}/unshared.txt').writeAsString('private');
  expect(a.state.core.filePeer, isNull);
  a.dispatch(const BrowseLibrary());
  await ask(LibraryChoose(await source.parent.resolveSymbolicLinks()));
  final first = await review();
  // A different file of exactly the reviewed size needs fresh consent.
  await source.writeAsBytes(bytes);
  a.dispatch(LibraryAct(browser(), LibraryConfirm(first.id)));
  expect(a.state.offering, isNotEmpty);
  await until(a, (s) => s.offering.isEmpty);
  expect(browser().problem, contains('changed'));
  expect(browser().review, isNull);
  expect(a.state.filesOf(chat), isEmpty);
  await ask(const LibraryRefresh());
  final selected = await review();
  expect(selected.blob.id, isNot(first.blob.id));
  a.dispatch(LibraryAct(browser(), LibraryConfirm(selected.id)));
  return selected;
}

final _imageBytes = base64Decode(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABAQAAAAA3bvkk'
  'AAAACklEQVR4nGNgAAAAAgABSK+kcQAAAABJRU5ErkJggg==',
);

Future<void> _sharePrivateImage(String current) async {
  final root = await Directory.systemTemp.createTemp('lalia-private-image-');
  addTearDown(() => root.delete(recursive: true));
  final (:alice, :bob, :carol) = await networkProfiles(root, current);
  final (a, stopA) = await _open(alice);
  final (b, _) = await _open(bob);
  final (c, _) = await _open(carol);
  final aid = a.state.core.localEndpoint!;
  final bid = b.state.core.localEndpoint!;
  await _connected(b, {aid: null, c.state.core.localEndpoint!: null});
  final peer = a.state.core.networkMembers![bid]!;
  final toBob = '@$peer';
  final toAlice = '@${b.state.core.networkMembers![aid]}';
  a.dispatch(const OpenMembers());
  a.dispatch(MessageMember(a.state.memberScope, peer));
  expect(a.state.activeChat, toBob);
  expect(a.state.canAttachIn(toBob), isTrue);
  expect(a.state.core.fileOfferChats, [_general]);
  a.dispatch(DraftChanged(toBob, 'unfinished', 1, 2));
  final source = File('${root.path}/private.png');
  await source.writeAsBytes(_imageBytes);
  a.dispatch(AttachFile(toBob));
  a.dispatch(OfferPath(source.path));
  a.dispatch(const ConfirmOffer());
  expect(a.state.diskBusy, isFalse);
  if (a.state.dialog case CourierDialog d) {
    expect(d.offer?.chat, toBob);
    a.dispatch(UseCouriers(d, true));
  } else {
    fail('Missing first-send disclosure');
  }
  await until(a, (s) => !s.savingCouriers && !s.diskBusy);
  expect(a.state.dialog, isNull);
  expect(a.state.conv(toBob).draft, 'unfinished');
  final offer = a.state.filesOf(toBob).single;
  expect(offer.download, 'cached');
  await source.delete();
  final key = (chat: toAlice, sender: aid, id: offer.id);
  await until(b, (s) => s.rowsOf(toAlice).isNotEmpty);
  final card = b.state.core.fileOf(b.state.rowsOf(toAlice).single)!;
  expect(card.filename, 'private.png');
  expect(card.download, 'offered');
  expect(b.state.canPlayFile(card), isFalse);
  expect(b.state.hasFolders(toAlice), isFalse);
  b.dispatch(FileAct(key, 'download'));
  await until(b, (s) => s.file(key)?.download == 'cached');
  await stopA();
  await _previewAndSave(b, key, root, _imageBytes, preview: true);
  b.dispatch(const SelectChat(_general));
  final marker = await _post(b, _general, 'public completion');
  await until(c, (s) => s.core.rows.any((r) => r.eventId == marker.eventId));
  expect(c.state.core.files, isEmpty);
  expect(c.state.dms, isEmpty);
  final view = jsonEncode(c.state.core);
  for (final secret in [offer.id, offer.blob.id, offer.filename]) {
    expect(view, isNot(contains(secret)));
  }
}

Future<void> _shareFile(
  String current, {
  bool fromFolder = false,
  bool native = false,
}) async {
  final root = await Directory.systemTemp.createTemp('lalia-network-file-');
  addTearDown(() => root.delete(recursive: true));
  final (:alice, :bob, :carol) = await networkProfiles(root, current);
  final (a, _) = await _open(alice);
  final (b, stopB) = await _open(bob);
  final (c, _) = await _open(carol);
  final aid = a.state.core.localEndpoint!;
  final bid = b.state.core.localEndpoint!;
  final cid = c.state.core.localEndpoint!;
  await _connected(a, {bid: null});
  await _connected(b, {aid: null, cid: null});
  await _connected(c, {bid: null});

  expect(a.state.core.fileOfferChats, [_general]);
  a.dispatch(const AttachFile(_safe));
  expect(a.state.dialog, isNull);
  if (native) {
    a.dispatch(const OpenNewChannel());
    a.dispatch(const ChannelNameChanged('Studio'));
    a.dispatch(const CreateChannel());
    await until(a, (s) => s.creation.sent == null);
    expect(isNativeChannel(a.state.activeChat!), isTrue);
  }
  final chat = a.state.activeChat!;
  expect(a.state.canAttachIn(chat), isTrue);
  final bytes = fromFolder ? List.generate(256, (i) => i) : _imageBytes;
  final name = fromFolder ? 'sample.bin' : 'sample.png';
  final folder = await Directory('${root.path}/private-folder').create();
  final source = File('${folder.path}/$name');
  a.dispatch(AttachFile(chat));
  LibraryReview? review;
  if (fromFolder) {
    review = await _shareFromFolder(a, source, bytes, chat);
  } else {
    await source.writeAsBytes(bytes);
    a.dispatch(OfferPath(source.path));
    a.dispatch(const ConfirmOffer());
  }
  expect(a.state.diskBusy, isTrue);
  await until(a, (s) => !s.diskBusy && s.browsing.isEmpty);
  expect(a.state.dialog, isNull);
  expect(a.state.lastError, isNull);
  await source.delete();
  final post = a.state.rowsOf(chat).single;
  final key = (chat: chat, sender: aid, id: post.eventId!);
  final offered = a.state.file(key)!;
  expect(offered.download, 'cached');
  expect(offered.filename, name);
  expect(offered.blob.size, bytes.length);
  if (review != null) {
    expect(a.state.core.library!.page, isNull);
    expect(a.state.core.library!.review, isNull);
    expect(offered.blob.id, isNot(review.blob.id));
  }

  // Both receive the signed post and a choice to download, not a copy.
  for (final store in [b, c]) {
    await until(store, (s) => s.file(key) != null);
    final s = store.state;
    final card = s.filesOf(chat).single;
    if (native) {
      expect(s.rowsOf(_general), isEmpty);
      expect(s.filesOf(_general), isEmpty);
      expect(s.core.watchChats, contains(chat));
    }
    expect(card.postId, '$aid:${post.id}');
    expect(card.recipient, chat);
    expect(card.blob.id, offered.blob.id);
    if (review != null) {
      final remote = jsonEncode(s.core);
      for (final secret in ['private-folder', 'unshared.txt', review.blob.id]) {
        expect(remote, isNot(contains(secret)));
      }
    }
    expect(card.download, 'offered');
    expect(card.bytes, 0);
    expect(card.controls, contains('download'));
    expect(s.rowsOf(_safe), isEmpty);
  }
  await until(a, (s) => s.row(chat, post.id)?.peer == true);

  final destination = await Directory('${root.path}/downloads').create();
  final existing = File('${destination.path}/$name');
  await existing.writeAsString('keep me');
  await _chooseDownloads(c, destination.path);
  c.dispatch(DownloadFiles([c.state.file(key)!]));
  expect(c.state.filing, isNotEmpty);
  await until(c, (s) => s.downloads == null);
  expect(c.state.lastError, isNull);
  final saved = c.state.savedPath(c.state.file(key)!);
  expect(saved, '${destination.path}/sample (2).${name.split('.').last}');
  expect(await File(saved!).readAsBytes(), bytes);
  expect(await existing.readAsString(), 'keep me');
  await _previewAndSave(c, key, root, bytes, preview: !fromFolder);

  expect(b.state.file(key)!.download, 'offered');
  expect(b.state.file(key)!.bytes, 0);
  await stopB();
  // Check the whole closed profile, including any staging or journal files.
  final payload = latin1.decode(bytes);
  await for (final entry in Directory(bob.dir).list(recursive: true)) {
    if (entry is! File) continue;
    final contents = await entry.readAsString(encoding: latin1);
    expect(contents.contains(payload), isFalse, reason: entry.path);
  }
}

Future<void> _chooseDownloads(Store store, String path) async {
  store.dispatch(const OpenSettings());
  store.dispatch(const OpenDownloads());
  store.dispatch(FolderPath(path));
  final s = store.state;
  if (s.dialog case final FolderDialog dialog) {
    store.dispatch(FolderAct(dialog, s.core.folders!, FolderDestination(path)));
  }
  await until(store, (s) => s.folderSeq == null);
  expect(store.state.core.folders!.destination, path);
  store.dispatch(const Escape());
}

Future<void> _previewAndSave(
  Store c,
  FileKey key,
  Directory root,
  List<int> bytes, {
  required bool preview,
}) async {
  final cached = c.state.file(key)!;
  expect(cached.download, 'cached', reason: cached.failure);
  expect(cached.bytes, bytes.length);
  expect(cached.controls, contains('export'));
  if (preview) {
    expect(c.state.imageFor(cached), isNull);
    c.dispatch(ShowFileImage(cached));
    expect(c.state.diskBusy, isTrue);
    await until(c, (s) => !s.diskBusy);
    expect(c.state.lastError, isNull);
    final preview = c.state.imageFor(cached)!;
    final frame = (await decodeInlineImage(preview.hex!, () => true))!;
    addTearDown(frame.dispose);
    expect((frame.width, frame.height), (1, 1));
    c.dispatch(HideFileImage(preview.seq));
    expect(c.state.imageFor(cached), isNull);
  }
  final copy = File('${root.path}/copy.bin');
  c.dispatch(FileAct(key, 'export'));
  c.dispatch(ExportPath(copy.path));
  c.dispatch(const ConfirmExport());
  expect(c.state.diskBusy, isTrue);
  await until(c, (s) => !s.diskBusy);
  expect(c.state.dialog, isNull);
  expect(c.state.lastError, isNull);
  expect(await copy.readAsBytes(), bytes);
}

Future<void> _upgrade(String current, String next) async {
  final root = await Directory.systemTemp.createTemp('lalia-network-upgrade-');
  addTearDown(() => root.delete(recursive: true));
  final (:alice, :bob, :carol) = await networkProfiles(
    root,
    current,
    next: next,
  );
  final (a, stopA) = await _open(alice);
  final (b, stopB) = await _open(bob);
  final (c, stopC) = await _open(carol);
  final aid = a.state.core.localEndpoint!;
  final bid = b.state.core.localEndpoint!;
  final cid = c.state.core.localEndpoint!;
  await _connected(a, {bid: null});
  await _connected(b, {aid: null, cid: 'local'});
  await _connected(c, {bid: 'remote'});

  // Only the Alice–Bob link can carry General. Carol is online, but
  // cannot get a receipt for her post over the text-only link.
  final left = await _post(a, _general, 'From Alice');
  final right = await _post(c, _general, 'From Carol', queued: true);
  const draft = 'stay in General';
  c.dispatch(const DraftChanged(_general, draft, 0, 0));
  expect(c.state.rowsOf(_safe), isEmpty);

  // Round-trip explicit public posts before checking isolation.
  a.dispatch(const SelectChat(_safe));
  final question = await _post(a, _safe, 'Can we update?');
  await until(c, (s) => s.row(_safe, '$aid:${question.id}') != null);
  expect(c.state.activeChat, _general);
  c.dispatch(const SelectChat(_safe));
  expect(c.state.conv(_safe).draft, isEmpty);
  final answer = await _post(c, _safe, 'Yes');
  for (final store in [a, b]) {
    await until(store, (s) => s.row(_safe, '$cid:${answer.id}') != null);
    expect(store.state.rowsOf(_general).single.eventId, left.eventId);
  }
  expect(b.state.activeChat, _general);

  void checkSafe(Store store) {
    expect(store.state.rowsOf(_safe).map((r) => (r.eventId, r.text)), [
      (question.eventId, question.text),
      (answer.eventId, answer.text),
    ]);
  }

  for (final store in [a, b, c]) {
    checkSafe(store);
  }
  expect(c.state.rowsOf(_general).single.eventId, right.eventId);
  _queued(c.state.rowsOf(_general).single);
  expect(c.state.conv(_general).draft, draft);
  c.dispatch(const SelectChat(_general));
  await stopC();
  await stopB();
  await stopA();

  // Recover the queue before a full link exists. Upgrade in place;
  // neither an explicit retry nor a move to Safe mode is needed.
  final (reopened, _) = await _open(carol, restart: true, draft: draft);
  final saved = reopened.state.rowsOf(_general).single;
  _queued(saved);
  expect(saved.eventId, right.eventId);
  final (relay, _) = await _open(NetworkProfile(next, bob.dir), restart: true);
  final (upgraded, _) = await _open(
    NetworkProfile(next, alice.dir),
    restart: true,
    initial: _safe,
  );
  await _connected(reopened, {bid: null});
  await _connected(relay, {aid: null, cid: null});
  await _connected(upgraded, {bid: null});
  await until(reopened, (s) => s.row(_general, right.id)?.peer == true);
  final sent = reopened.state.row(_general, right.id)!;
  expect(sent.eventId, right.eventId);
  expect(sent.status, 'sent');
  expect(deliveryLabel(sent), 'Sent to a peer');
  for (final store in [reopened, relay, upgraded]) {
    await until(
      store,
      (s) => s.rowsOf(_general).where((r) => r.gap == null).length >= 2,
    );
    // The two General posts were concurrent; Safe's reply was causal.
    expect(
      store.state.rowsOf(_general).map((r) => (r.eventId, r.text)),
      unorderedEquals([(left.eventId, left.text), (right.eventId, right.text)]),
    );
    checkSafe(store);
  }
  expect(upgraded.state.activeChat, _safe);
  expect(reopened.state.activeChat, _general);
  expect(reopened.state.conv(_general).draft, draft);
}

void main() {
  final current = Platform.environment['LALIA_PEER'];
  test(
    'EOF saves visible panes and reopens verified history before drafts',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-panes-');
      addTearDown(() => root.delete(recursive: true));
      final profile = NetworkProfile(current!, '${root.path}/member');
      final socket = await RawDatagramSocket.bind(
        InternetAddress.loopbackIPv4,
        0,
      );
      try {
        await profile.signup('127.0.0.1:${socket.port}');
      } finally {
        socket.close();
      }
      final (store, stop) = await _open(profile);
      final post = await _post(store, _general, 'Before close', queued: true);
      store.dispatch(const ViewportChanged(fit: 2, lines: 40));
      store.dispatch(const SelectChat(_safe, beside: true));
      store.dispatch(const DraftChanged(_safe, 'Local draft', 5, 5));
      store.dispatch(const SelectChat(_general));
      await stop();

      final pages = <Snapshot>[];
      final (again, _) = await _open(
        profile,
        restart: true,
        onOpening: pages.add,
      );
      final page = pages.single;
      expect(page.rows.single.eventId, post.eventId);
      expect(page.rows.single.status, 'checking');
      expect(page.paneLayout!.panes.map((p) => p.chat), [_general, _safe]);
      expect(page.paneLayout!.focus, _general);
      expect(page.toJson().toString(), isNot(contains('Local draft')));
      expect(again.openingLayout, isNull);
      expect(again.state.core.paneLayout!.toJson(), page.paneLayout!.toJson());
      expect(again.state.core.rows.single.status, 'queued');
      expect(again.state.conv(_safe).draft, 'Local draft');
    },
    skip: current == null ? 'LALIA_PEER is not set' : null,
  );
  test(
    'SQLite restores private typing after moving a closed network folder',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-sqlite-');
      addTearDown(() => root.delete(recursive: true));
      final profile = NetworkProfile(current!, '${root.path}/member');
      final socket = await RawDatagramSocket.bind(
        InternetAddress.loopbackIPv4,
        0,
      );
      try {
        await profile.signup('127.0.0.1:${socket.port}');
      } finally {
        socket.close();
      }
      final (store, stop) = await _open(profile);
      const typing = 'synthetic private typing 🐈';
      store.dispatch(const DraftChanged(_general, typing, 6, 2));
      await stop();
      expect(store.draftError, isNull);
      final moved = await Directory(profile.dir).rename('${root.path}/moved');
      for (final file in moved.listSync()) {
        expect(file.path, isNot(endsWith('.lock.drafts')));
        expect(file.path, isNot(matches(r'network-[a-f0-9-]+\.lock$')));
      }
      final (again, _) = await _open(
        NetworkProfile(current, moved.path),
        restart: true,
        draft: typing,
      );
      final c = again.state.conv(_general);
      expect((c.selBase, c.selExtent), (6, 2));
      expect(again.state.core.rows, isEmpty);
      expect(again.state.core.toJson().toString(), isNot(contains(typing)));
    },
    skip: current == null ? 'LALIA_PEER is not set' : null,
  );
  test(
    'Friends checks a second network on open and restores the first on refusal',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-friends-');
      addTearDown(() => root.delete(recursive: true));
      final first = await networkProfiles(
        await root.createTemp(),
        current!,
        displayName: 'Sam',
      );
      final second = await networkProfiles(
        await root.createTemp(),
        current,
        displayName: 'Sam',
      );
      final (store, stop) = await _open(first.alice);
      final source = friendProfile(first.alice.dir, store.state)!;
      final profiles = PeerPairing(current, source.path, PairProfile.installed);
      Store? shown;
      addTearDown(() async {
        if (shown case final active?) await active.requestExit(forSetup: true);
      });
      LocalFriendFolders shortcuts() => LocalFriendFolders(
        environment: {'XDG_STATE_HOME': '${root.path}/state'},
      );
      FriendNetworks launch() => FriendNetworks(
        profiles,
        {},
        (core) => Store(core, clientId: 'friends'),
        (s) => shown = s,
        folders: shortcuts(),
      );
      final saved = await launch().read(second.alice.dir);
      final target = friendProfile(second.alice.dir, saved)!;
      final peer = saved.core.networkMembers!.values.singleWhere(
        (id) => id != target.account,
      );
      expect(target.network, isNot(source.network));
      expect(saved.canMessage(peer), isTrue);
      expect(saved.core.rows, isEmpty);
      await shortcuts().save(target, remove: false);
      final preferences = File('${root.path}/state/lalia/friends.json');
      final original = await preferences.readAsBytes();
      store.dispatch(const DraftChanged(_general, 'local only', 10, 10));
      await stop();
      final networks = launch();
      networks.saved = (await networks.folders!.read()).folders;
      await networks.switchTo(source, networks.listed.single, peer, 'Sam');
      final other = shown!;
      expect(other.state.activeChat, '@$peer');
      expect(other.state.core.networkId, target.network);
      expect(other.state.conv(_general).draft, isEmpty);
      expect(other.state.rowsOf('@$peer'), isEmpty);
      expect(networks.remembered, {source});
      expect(await preferences.readAsBytes(), original);
      // The saved row was eligible. Block it before a second activation.
      other.dispatch(const OpenMembers(friends: true));
      other.dispatch(SetDmBlock(other.state.memberScope, peer, blocked: true));
      final dialog = other.state.dialog;
      if (dialog case MembersDialog(review: final review?)) {
        other.dispatch(ConfirmBlocks(review));
      }
      await until(other, (s) => s.core.dmBlocked(peer) && !s.savingBlocks);
      expect(await other.requestExit(forSetup: true), isTrue);
      shown = null;
      final restarted = launch();
      restarted.saved = (await restarted.folders!.read()).folders;
      expect(restarted.listed, {target});
      expect((await restarted.read(target.path)).canMessage(peer), isFalse);
      await restarted.switchTo(source, restarted.listed.single, peer, 'Sam');
      final restored = shown!.state;
      expect(restored.core.networkId, source.network);
      expect(restored.conv(_general).draft, 'local only');
      expect(restored.inFriends, isTrue);
      expect(
        restored.dialog,
        isA<MembersDialog>()
            .having((d) => d.query, 'query', 'Sam')
            .having((d) => d.error, 'reason', isNotNull),
      );
      expect(restored.pending, isEmpty);
      expect(await preferences.readAsBytes(), original);
    },
    skip: current == null ? 'LALIA_PEER is not set' : null,
  );
  final newer = Platform.environment['LALIA_NEXT_PEER'];
  test(
    'retry after signing but before journal append fills one real post',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-draft-');
      addTearDown(() => root.delete(recursive: true));
      // Start without invitations so the first post is ours.
      final alice = NetworkProfile(current!, root.path);
      final socket = await RawDatagramSocket.bind(
        InternetAddress.loopbackIPv4,
        0,
        reuseAddress: false,
      );
      try {
        await alice.signup('127.0.0.1:${socket.port}');
      } finally {
        socket.close();
      }
      final (first, stopFirst) = await _open(alice);
      final stream = File('${alice.dir}/network.stream');
      final empty = await stream.readAsBytes();
      // The driver saves the signing position before appending the body.
      final journal = File('${alice.dir}/network.journal');
      final savedJournal = await journal.rename('${alice.dir}/saved-journal');
      final blocker = await Directory(journal.path).create();
      const text = 'interrupted \ud800';
      first.dispatch(const SelectChat(_safe));
      first.dispatch(const DraftChanged(_safe, text, 0, 0));
      first.dispatch(const Submit(_safe));
      final id = first.state.pending.values.single.id;
      await until(first, (s) => s.pending.isEmpty);
      expect(first.state.core.networkReadOnly, isNotNull);
      expect(first.state.core.rows, isEmpty);
      expect(first.state.conv(_safe).draft, text);
      final profile = first.state.core.identity;
      await stopFirst();
      await blocker.delete();
      await savedJournal.rename(journal.path);
      final signed = await stream.readAsBytes();
      expect(signed, isNot(empty));
      final saved = LocalDraftFile(alice.dir)..open(profile);
      final unconfirmed = saved.read()!;
      saved.close();

      final (retry, stopRetry) = await _open(
        alice,
        restart: true,
        initial: _safe,
        draft: text,
      );
      expect(retry.state.core.rows, isEmpty);
      retry.dispatch(const Submit(_safe));
      await until(retry, (s) => s.pending.isEmpty);
      expect(retry.state.lastError, isNull);
      final row = retry.state.core.rows.single;
      expect(row.id, id);
      expect(row.text, 'interrupted \ufffd');
      expect(row.eventId, isNotNull);
      await stopRetry();
      expect(await stream.readAsBytes(), signed);

      // Simulate losing the successful reply before its next checkpoint.
      LocalDraftFile(alice.dir)
        ..open(profile)
        ..read()
        ..replace(unconfirmed)
        ..close();
      final (again, stopAgain) = await _open(
        alice,
        restart: true,
        initial: _safe,
      );
      expect(again.state.conv(_safe).otherDrafts, isEmpty);
      expect(again.state.core.rows.single.eventId, row.eventId);
      // A client lacking the event ID can explicitly submit again. Verify
      // the real driver's handling of the same ID with and without edits.
      var seq = again.state.nextSeq;
      for (final payload in [row.text, 'edited']) {
        final answer = again.core.snapshots.firstWhere((s) => s.seq == seq);
        again.core.send(
          Command.submit(chat: _safe, id: id, text: payload),
          seq,
        );
        final receipt = await answer;
        expect(receipt.error == null, payload == row.text);
        expect(receipt.rows.single.eventId, row.eventId);
        seq++;
      }
      await stopAgain();
      expect(await stream.readAsBytes(), signed);
    },
    skip: current == null ? 'LALIA_PEER is not set' : null,
  );

  test(
    'A private image is the first DM and stays available offline',
    () => _sharePrivateImage(current!),
    skip: current == null ? 'LALIA_PEER is not set' : null,
  );

  test(
    'query and msg start a private conversation outside the public feed',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-dm-');
      addTearDown(() => root.delete(recursive: true));
      final (:alice, :bob, :carol) = await networkProfiles(root, current!);
      final (a, stopA) = await _open(alice);
      final (b, _) = await _open(bob);
      final (c, _) = await _open(carol);
      final aid = a.state.core.localEndpoint!;
      final bid = b.state.core.localEndpoint!;
      final cid = c.state.core.localEndpoint!;
      await _connected(b, {aid: null, cid: null});

      void enter(Store store, String text) {
        final chat = store.state.activeChat!;
        store.dispatch(DraftChanged(chat, text, text.length, text.length));
        store.dispatch(Submit(chat));
      }

      enter(a, '/nick Alice');
      enter(b, '/nick Bob Lee');
      await until(a, (s) => s.networkName(bid) == 'Bob Lee');
      await until(b, (s) => s.networkName(aid) == 'Alice');
      final toBob = '@${a.state.core.networkMembers![bid]!}';
      final toAlice = '@${b.state.core.networkMembers![aid]!}';
      expect(a.state.dms, isEmpty);
      enter(a, '/query Bob Lee');
      expect(a.state.activeChat, toBob);
      a.dispatch(DraftChanged(toBob, 'unfinished', 2, 4));
      enter(b, '/msg Alice private text');
      expect(b.state.pending, isEmpty);
      if (b.state.dialog case CourierDialog d) {
        expect(d.post?.destination, toAlice);
        b.dispatch(UseCouriers(d, true));
      } else {
        fail('No first-use disclosure');
      }
      await until(a, (s) => s.rowsOf(toBob).isNotEmpty);
      expect(b.state.core.couriersDisclosed, isTrue);
      expect(b.state.activeChat, toAlice);
      expect(a.state.rowsOf(toBob).single.text, 'private text');
      expect(a.state.conv(toBob).draft, 'unfinished');
      expect(a.state.dms.single.id, toBob);
      a.dispatch(const OpenCouriers());
      if (a.state.dialog case CourierDialog d) {
        a.dispatch(UseCouriers(d, false));
        await until(a, (s) => !s.savingCouriers);
        expect(a.state.core.useCouriers, isFalse);
        a.dispatch(const Escape());
      } else {
        fail('Courier settings unavailable');
      }
      await stopA();

      // A public post gives Carol an observable round trip through Bob.
      b.dispatch(const SelectChat(_general));
      final post = await _post(b, _general, 'public text');
      await until(c, (s) => s.core.rows.any((r) => r.eventId == post.eventId));
      expect(c.state.core.rows.map((r) => r.text), ['public text']);
      expect(c.state.dms, isEmpty);
      final (again, _) = await _open(
        alice,
        restart: true,
        initial: toBob,
        channels: [toBob],
        draft: 'unfinished',
      );
      expect(again.state.rowsOf(toBob).single.text, 'private text');
      expect(again.state.core.couriersDisclosed, isTrue);
      expect(again.state.core.useCouriers, isFalse);
      expect(again.state.commandHistory, [
        (text: '/nick Alice', target: null),
        (text: '/query Bob Lee', target: toBob),
      ]);
      expect(c.state.commandHistory, isEmpty);
      final draft = again.state.conv(toBob).composer;
      again.dispatch(RecallCommand(toBob, older: true));
      expect(again.state.conv(toBob).draft, '/query Bob Lee');
      again.dispatch(RecallCommand(toBob, older: false));
      expect(again.state.conv(toBob).composer, draft);
      await _post(again, toBob, 'private reply');
      await until(b, (s) => s.rowsOf(toAlice).length == 2);
      expect(b.state.rowsOf(toAlice).last.text, 'private reply');
      expect(b.state.rowsOf(_general).single.text, 'public text');
    },
    skip: current == null ? 'LALIA_PEER is not set' : null,
  );
  test(
    'a member creates a channel offline, relays through Bob and reopens a private draft',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-channels-');
      addTearDown(() => root.delete(recursive: true));
      final (:alice, :bob, :carol) = await networkProfiles(root, current!);
      final (a, _) = await _open(alice);
      final (c, stopC) = await _open(carol);
      expect(c.state.canCreateChannel, isTrue);
      c.dispatch(const OpenNewChannel());
      c.dispatch(const ChannelNameChanged('Book club'));
      c.dispatch(const CreateChannel());
      await until(c, (s) => s.creation.sent == null);
      expect(c.state.dialog, isNull);
      final id = c.state.activeChat!;
      expect(isNativeChannel(id), isTrue);
      expect(c.state.name(id), '#Book club');
      final post = await _post(c, id, 'Read chapter three', queued: true);
      c.dispatch(DraftChanged(id, 'just here', 9, 9));
      final (b, _) = await _open(bob, incomingChannel: id);
      for (final store in [a, b]) {
        await until(
          store,
          (s) => s.rowsOf(id).any((r) => r.eventId == post.eventId),
        );
        expect(
          store.state.core.chats.map((c) => c.id),
          unorderedEquals([_general, _safe, id]),
        );
        expect(store.state.activeChat, _general);
        expect(
          store.state.rowsOf(_general).where((r) => r.gap == null),
          isEmpty,
        );
        expect(store.state.rowsOf(_safe), isEmpty);
        expect(store.state.rowsOf(id).single.text, post.text);
        expect(store.state.conv(id).draft, isEmpty);
      }
      await until(c, (s) => s.row(id, post.id)?.peer == true);
      await stopC();
      final (again, _) = await _open(
        carol,
        restart: true,
        initial: id,
        channels: [id],
        draft: 'just here',
      );
      expect(again.state.rowsOf(id).single.eventId, post.eventId);
    },
    skip: current == null ? 'LALIA_PEER is not set' : null,
  );
  test(
    'default encrypted General relays posts and recovers offline history through Bob',
    () => _exercise(current!, _general),
    timeout: const Timeout(Duration(minutes: 3)),
    skip: current == null ? 'LALIA_PEER is not set' : null,
  );
  test(
    'Carol downloads, previews and exports a General file through Bob without Bob storing it',
    () => _shareFile(current!),
    timeout: const Timeout(Duration(minutes: 3)),
    skip: current == null ? 'LALIA_PEER is not set' : null,
  );
  test(
    'General rejects a substituted file until a fresh folder review and confirmation',
    () => _shareFile(current!, fromFolder: true),
    timeout: const Timeout(Duration(minutes: 3)),
    skip: current == null ? 'LALIA_PEER is not set' : null,
  );
  for (final folder in [false, true]) {
    test(
      'Public channel file through Bob with ${folder ? "folder review" : "image preview"}',
      () => _shareFile(current!, fromFolder: folder, native: true),
      skip: current == null ? 'LALIA_PEER is not set' : null,
    );
  }
  test(
    'Public channel folder review survives navigation and shares one live listing',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-live-folder-');
      addTearDown(() => root.delete(recursive: true));
      final (:alice, :bob, :carol) = await networkProfiles(root, current!);
      final (a, _) = await _open(alice);
      final (b, _) = await _open(bob);
      final (c, _) = await _open(carol);
      final sender = a.state.core.localEndpoint!;
      a.dispatch(const OpenNewChannel());
      a.dispatch(const ChannelNameChanged('Studio'));
      a.dispatch(const CreateChannel());
      await until(a, (s) => s.creation.sent == null);
      final chat = a.state.activeChat!;
      expect(isNativeChannel(chat), isTrue);
      await until(c, (s) => s.hasFolders(chat));
      await until(a, (s) => s.core.folders?.connected == 1);
      final source = await Directory('${root.path}/album').create();
      await File('${source.path}/score').writeAsString('verse');
      await File('${source.path}/lyrics').writeAsString('chorus');
      final downloads = await Directory('${root.path}/downloads').create();
      await _chooseDownloads(b, downloads.path);
      Future<void> act(Store store, FolderAction action) async {
        final s = store.state;
        if (s.dialog case final FolderDialog dialog) {
          store.dispatch(FolderAct(dialog, s.core.folders!, action));
        }
        expect(store.state.folderSeq, isNotNull, reason: action.op);
        await until(store, (s) => s.folderSeq == null);
        expect(store.state.folderError, isNull);
      }

      a.dispatch(ShowFolders.header(chat, choose: true));
      a.dispatch(FolderPath(source.path));
      await act(a, FolderChoose(source.path));
      await until(a, (s) => !s.core.folders!.busy);
      expect(a.state.core.folders!.reviewChat, chat);
      final review = a.state.core.folders!.review!;
      expect(b.state.liveFolders, isEmpty);
      a.dispatch(const Escape());
      a.dispatch(const SelectChat(_general));
      a.dispatch(const ShowFolders.header(_general));
      await act(a, FolderConfirm(review.id));
      final share = a.state.myFolder!;
      expect(a.state.core.folders!.reviewChat, isNull);
      await until(b, (s) => s.liveFolder(sender) != null);
      expect(b.state.liveFolders.single.revision, share.revision);
      b.dispatch(SelectChat(chat));
      b.dispatch(ShowFolders.header(chat));
      await act(b, FolderBrowse(sender, share.revision, 0));
      final view = b.state.core.folders!;
      final entries = view.page!.entries;
      expect(entries.map((e) => e.path), unorderedEquals(['score', 'lyrics']));
      final entry = entries.first;
      final card = b.state.folderFile((
        chat: _general,
        sender: sender,
        id: entry.id!,
      ))!;
      expect(b.state.canPlayFile(card), isFalse);
      expect(b.state.filesOf(chat), isEmpty);
      expect(b.state.filesOf(_general), isEmpty);
      expect(c.state.liveFolders, isEmpty);
      if (b.state.dialog case final FolderDialog listing) {
        b.dispatch(DownloadSelection(listing, view, entries));
      }
      expect(b.state.folderBatch, isNotNull);
      b.dispatch(const Escape());
      await until(b, (s) => s.folderBatch == null);
      expect(b.state.lastError, isNull);
      expect(b.state.core.folders?.problem, isNull);
      expect(b.state.completedDownload?.count, 2);
      for (final entry in entries) {
        expect(
          b.state.folderCopy(share, entry),
          '${downloads.path}/${entry.path}',
        );
      }
      expect(await File('${downloads.path}/score').readAsString(), 'verse');
      expect(await File('${downloads.path}/lyrics').readAsString(), 'chorus');
      if (a.state.dialog case final FolderDialog dialog) {
        a.dispatch(FolderNavigate(dialog, FolderPanel.stop));
      }
      await act(a, FolderStop(share.revision));
      await until(b, (s) => s.liveFolder(sender) == null);
      expect(b.state.core.folders!.page, isNull);
    },
    skip: current == null ? 'LALIA_PEER is not set' : null,
  );
  test(
    'General queues across a text-only link until upgrade; Safe stays opt-in',
    () => _upgrade(current!, newer!),
    timeout: const Timeout(Duration(minutes: 3)),
    skip: current == null || newer == null
        ? 'Requires LALIA_PEER and an incompatible LALIA_NEXT_PEER'
        : null,
  );
  for (final next in <String?>[null, ?newer]) {
    final versions = next == null ? 'current peers' : 'a newer Carol';
    test(
      'Safe mode keeps authors and delivery across restart with $versions',
      () => _exercise(current!, _safe, next: next),
      timeout: const Timeout(Duration(minutes: 3)),
      skip: current == null ? 'LALIA_PEER is not set' : null,
    );
  }
}
