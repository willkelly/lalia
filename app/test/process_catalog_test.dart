import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/paired_profiles.dart';
import 'support/until.dart';

CatalogDialog dialog(Store store) => switch (store.state.dialog) {
  CatalogDialog d => d,
  _ => fail('Expected catalog: ${store.state.lastError}'),
};

Future<void> settled(Store store) async {
  await until(
    store,
    (s) => s.dialog is! CatalogDialog || dialog(store).sent == null,
  );
  expect(dialog(store).error, isNull);
  expect(dialog(store).page(store.state), isNotNull);
}

Future<void> open(Store store) async {
  store.dispatch(const ShowFiles('#dev'));
  store.dispatch(const ShowCatalog('#dev'));
  await settled(store);
}

void main() {
  final executable = Platform.environment['LALIA_PEER'];
  test(
    'offline catalog answers in order and allows exactly the configured chats',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-catalog');
      addTearDown(() => root.delete(recursive: true));
      final (:dirs, :ids) = await pairedProfiles(executable!, root);
      final config = File('${dirs.first}/peer.json');
      final pair = jsonDecode(await config.readAsString());
      if (pair is! Map<String, Object?>) fail('Expected a paired profile');
      const chats = ['#music', '#books'];
      pair['chats'] = [
        for (final id in chats) {'id': id, 'name': id, 'kind': 'channel'},
      ];
      await config.writeAsString(jsonEncode(pair));
      final core = await ProcessCore.start(executable, stateFile: dirs.first);
      addTearDown(core.close);
      final replies = core.snapshots
          .where((s) => s.seq != null)
          .takeWhile((s) => s.seq != 6)
          .toList();
      core
        ..send(Command.catalogBrowse('#music'), 1)
        ..send(Command.catalogBrowse('#books'), 2)
        ..send(Command.catalogBrowse('#dev'), 3)
        ..send(Command.catalogUnlist('#dev', 'unknown'), 4)
        ..send(Command.catalogUnlist('#books', 'unknown'), 5)
        ..send(const Command.snapshot(), 6);
      final results = await replies;
      expect(results.map((s) => (s.seq, s.error, s.catalog?.chat)), [
        (1, null, '#music'),
        (2, null, '#books'),
        (3, 'invalid_page', '#books'),
        (4, 'not_allowed', '#books'),
        (5, 'unknown_listing', '#books'),
      ]);
      expect(results.first.remoteEndpoint, ids.last);
      expect(results.first.chats.map((c) => c.id), chats);
    },
    skip: executable == null ? 'LALIA_PEER is not set' : null,
  );

  test(
    'paired catalog advertises metadata, links a separate share and unlists only the title',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-catalog');
      addTearDown(() => root.delete(recursive: true));
      final (:dirs, :ids) = await pairedProfiles(executable!, root);
      Future<Store> start(int i) async {
        final core = await ProcessCore.start(executable, stateFile: dirs[i]);
        final store = Store(core, clientId: 'test$i');
        addTearDown(() async {
          store.dispose();
          await core.close();
        });
        return store;
      }

      final a = await start(0);
      final b = await start(1);
      for (final store in [a, b]) {
        await until(store, (s) => s.online);
        await open(store);
      }
      const CatalogMetadata title = (
        title: 'AC/DC',
        edition: 'Live',
        episode: null,
        category: 'Music',
        offerId: null,
      );
      a.dispatch(StartListing(dialog(a)));
      a.dispatch(ReviewListing(dialog(a), title));
      expect(a.state.core.catalog!.rows, isEmpty);
      a.dispatch(ConfirmListing(dialog(a)));
      await settled(a);
      await until(b, (s) => s.core.catalog!.total == 1);
      final listing = b.state.core.catalog!.rows.single;
      expect(listing.owner, ids.first);
      expect(listing.metadata, title);
      expect(listing.mine, isFalse);
      expect(listing.controls, isEmpty);
      b.dispatch(BrowseCatalog(dialog(b), 0));
      await settled(b);
      for (final store in [a, b]) {
        expect(store.state.core.files, isEmpty);
        expect(store.state.core.filePending, isNull);
        expect(store.state.core.rows, isEmpty);
      }

      // Make a separate offer using the actual chat flow.
      a.dispatch(const Escape());
      expect(a.state.dialog, isNull);
      final file = await File(
        '${dirs.first}/concert.txt',
      ).writeAsString('live');
      a.dispatch(const AttachFile('#dev'));
      a.dispatch(OfferPath(file.path));
      a.dispatch(const ConfirmOffer());
      await until(a, (s) => s.offering.isEmpty);
      final id = a.state.filesOf('#dev').single.id;
      await open(a);
      a.dispatch(
        StartListing(dialog(a), row: a.state.core.catalog!.rows.single),
      );
      a.dispatch(
        ReviewListing(dialog(a), (
          title: title.title,
          edition: null,
          episode: 'One',
          category: title.category,
          offerId: id,
        )),
      );
      a.dispatch(ConfirmListing(dialog(a)));
      await settled(a);
      await until(
        b,
        (s) =>
            s.core.catalog!.rows.single.metadata.offerId == id &&
            s.filesOf('#dev').isNotEmpty,
      );
      final linked = b.state.core.catalog!.rows.single;
      expect(linked.id, listing.id);
      expect(linked.metadata.edition, isNull);
      expect(b.state.linkedFile(linked)?.download, 'offered');
      b.dispatch(CatalogFiles(dialog(b), linked));
      expect(
        b.state.dialog,
        isA<FilesDialog>().having((d) => d.first, 'offer', (
          chat: '#dev',
          sender: ids.first,
          id: id,
        )),
      );
      a.dispatch(
        StartListing(
          dialog(a),
          row: a.state.core.catalog!.rows.single,
          unlist: true,
        ),
      );
      a.dispatch(ConfirmListing(dialog(a)));
      await settled(a);
      await until(b, (s) => s.core.catalog!.total == 0);
      final offer = b.state.filesOf('#dev').single;
      expect(offer.access, 'open');
      expect(offer.download, 'offered');
      expect(offer.bytes, 0);
    },
    skip: executable == null ? 'LALIA_PEER is not set' : null,
  );
}
