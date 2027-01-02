import 'dart:ui' show SemanticsAction, Tristate;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart' show integers;
import 'package:lalia/core/frb/api/extension_window.dart'
    show ExtensionNoticeDto, ExtensionSlotDto;
import 'package:lalia/core/protocol.dart' show Snapshot;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/fonts.dart';
import 'support/hegel.dart';

const _copy = ExtensionCopy(
  requestsRandom: false,
  requestsDate: false,
  cleanup: false,
  requestsPost: false,
  name: 'friends',
  publisher:
      'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA',
  digest: '312d413ae44bb787510c00271101020320768184bb1d5c118a02f6d21cf02985',
  bytes: 1944,
  pane: null,
);
const _incoming = IncomingExtension(
  _copy,
  poster: (name: 'Mira', device: '00a3cc9267001ee9023512fea31346ad'),
  allowed: true,
);
const _cleanup = 'permanently delete changes it saved from this device';
final _older = ExtensionCopy(
  requestsRandom: false,
  requestsDate: false,
  cleanup: false,
  requestsPost: false,
  name: _copy.name,
  publisher: _copy.publisher,
  digest: 'a' * 64,
  bytes: _copy.bytes,
  pane: null,
);

ExtensionDialog _dialog(Store store) {
  if (store.state.dialog case ExtensionDialog d) return d;
  fail('Expected an extension dialog');
}

Future<void> _press(WidgetTester tester, String label) async {
  final button = find.text(label);
  await tester.ensureVisible(button);
  await tester.tap(button);
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('protection details belong to the displayed review', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(900, 800));
    store.dispatch(const OpenExtension());
    store.dispatch(ExtensionDecision(_dialog(store).request, .unavailable));
    final request = _dialog(store).request;
    const denied = ExtensionNoticeDto(
      step: 'Register',
      code: 5,
      record: false,
      cleanup: false,
    );
    store.dispatch(ExtensionNoticeReceived(request, denied));
    await tester.pumpAndSettle();
    expect(
      find.text(
        'Windows did not let Lalia set up its protected space for extensions.',
      ),
      findsOneWidget,
    );
    expect(find.text('Windows error 5'), findsNothing);
    expect(find.text('Register'), findsNothing);
    await _press(tester, 'Details');
    expect(find.text('Register'), findsOneWidget);
    expect(find.text('Windows error 5'), findsOneWidget);
    expect(_dialog(store).request, same(request));
    await _press(tester, 'Look again');
    store.dispatch(
      ExtensionInspected(
        _dialog(store).request,
        const InstalledExtension(_copy),
      ),
    );
    store.dispatch(ExtensionNoticeReceived(request, denied));
    expect(_dialog(store).notice, isNull);
    store.dispatch(
      ExtensionNoticeReceived(
        _dialog(store).request,
        const ExtensionNoticeDto(
          step: 'Read worker-profile',
          record: true,
          cleanup: false,
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(
      find.text(
        'Lalia cannot read its record of the protected space for extensions.',
      ),
      findsOneWidget,
    );
    expect(find.text('Review removal'), findsOneWidget);
    expect(find.textContaining('worker-profile'), findsNothing);
    await _press(tester, 'Details');
    expect(find.text('Read worker-profile'), findsOneWidget);
    expect(find.text('Windows error 5'), findsNothing);
    store.dispatch(
      ExtensionNoticeReceived(
        _dialog(store).request,
        const ExtensionNoticeDto(
          step: 'Save worker-profile',
          record: true,
          cleanup: false,
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('Read worker-profile'), findsNothing);
    expect(find.text('Save worker-profile'), findsOneWidget);
    expect(
      find.text(
        'Lalia cannot save its record of the protected space for extensions.',
      ),
      findsOneWidget,
    );
    expect(
      _dialog(store).toJson().toString(),
      isNot(contains('worker-profile')),
    );
  });

  testWidgets('a worker that refuses blames the computer with its code', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(900, 800));
    const sentence = 'Extensions cannot run safely on this computer.';
    store.dispatch(const OpenExtension());
    for (final code in [91, 92, 93]) {
      for (final installed in [false, true]) {
        final request = _dialog(store).request;
        store.dispatch(
          installed
              ? ExtensionInspected(request, const InstalledExtension(_copy))
              : ExtensionDecision(request, .unavailable),
        );
        store.dispatch(
          ExtensionNoticeReceived(
            _dialog(store).request,
            ExtensionNoticeDto(
              step: 'Worker protection',
              code: code,
              record: false,
              cleanup: false,
            ),
          ),
        );
        await tester.pumpAndSettle();
        expect(find.text(sentence), findsOneWidget);
        expect(find.textContaining('unexpectedly'), findsNothing);
        expect(find.text('Code $code'), findsNothing);
        await _press(tester, 'Details');
        expect(find.text('Code $code'), findsOneWidget);
        expect(find.textContaining('Windows'), findsNothing);
        store.dispatch(ExtensionDecision(_dialog(store).request, .close));
        store.dispatch(const OpenExtension());
      }
    }
  });

  testWidgets('a failed removal never promises Windows cleanup', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(900, 800));
    Object request() => _dialog(store).request;
    store.dispatch(const OpenExtension());
    store.dispatch(ExtensionInspected(request(), const RemoveExtension(_copy)));
    store.dispatch(ExtensionDecision(request(), .confirm));
    final old = request();
    store.dispatch(ExtensionDecision(old, .failed));
    const pending = ExtensionNoticeDto(record: false, cleanup: true);
    store.dispatch(ExtensionDecision(old, .done, notice: pending));
    await tester.pumpAndSettle();
    expect(
      find.text(
        'Lalia couldn’t confirm removal. Open Extensions again to check.',
      ),
      findsOneWidget,
    );
    expect(find.textContaining('Extension removed.'), findsNothing);
    await _press(tester, 'Look again');
    store.dispatch(
      ExtensionInspected(
        request(),
        const DamagedExtension('friends', .invalid),
      ),
    );
    store.dispatch(ExtensionDecision(request(), .confirm));
    store.dispatch(ExtensionDecision(request(), .done, notice: pending));
    await tester.pumpAndSettle();
    expect(
      find.text(
        'Extension removed. Lalia will finish cleaning up in Windows the next time it starts.',
      ),
      findsOneWidget,
    );
    expect(find.text('Remove'), findsNothing);
    expect(find.textContaining('confirm removal'), findsNothing);
  });

  test('record replacements keep only reviewed record rights', () {
    const request = RecordAccess(read: true, save: true);
    const reader = RecordAccess(read: true, save: false);
    ExtensionCopy list(
      RecordAccess rights, {
      bool random = false,
      bool cleanup = false,
    }) => ExtensionCopy(
      name: 'list',
      publisher: _copy.publisher,
      digest: _copy.digest,
      bytes: _copy.bytes,
      pane: 'extension:${'a' * 64}:list:home',
      records: rights,
      cleanup: cleanup,
      requestsPost: false,
      requestsRandom: random,
      requestsDate: false,
    );
    for (final rights in [reader, request]) {
      for (final random in [true, false]) {
        final copy = list(rights, random: random);
        final offered = copy.review('general', null, null);
        expect(
          offered,
          noAccess.edit(channel: 'general', records: rights, random: random),
        );
        final edited = offered.edit(spaceMb: 7, random: false);
        expect(
          edited.chooseChannel('trips', installing: true),
          edited.edit(channel: 'trips'),
        );
        expect(edited.chooseRecords(noRecords).enabled, isFalse);
        expect(copy.review('', null, null).valid, isFalse);
        expect(copy.review('general', copy, null).enabled, isFalse);
      }
    }
    final reading = list(reader).review('general', null, null).edit(on: true);
    expect(
      list(request, random: true).review('general', list(reader), reading),
      reading.edit(records: request, random: true),
    );
    final copy = list(request);
    final first = copy.review('general', copy, null);
    expect(first.records, noRecords);
    expect(first.enabled, isFalse);
    expect(first.valid, isTrue);
    expect(
      first.edit(records: const RecordAccess(read: false, save: true)).valid,
      isFalse,
    );
    expect(first.edit(random: true).valid, isFalse);
    final other = noAccess.edit(channel: 'general', read: true);
    expect(copy.review('general', copy, other), first);
    final saved = first.edit(records: request, spaceMb: 70, on: true);
    expect(copy.review('general', copy, saved), saved);
    final cleaning = list(request, cleanup: true);
    expect(cleaning.review('general', copy, saved), saved);
    expect(cleaning.review('general', copy, reading), reading);
    expect(saved.chooseChannel('general'), saved);
    final fresh = copy.review('trips', copy, null);
    expect(saved.chooseChannel('trips'), fresh);
    const calendar = ExtensionCopy(
      name: 'dates',
      publisher: 'test',
      digest: 'new',
      bytes: 123,
      records: request,
      cleanup: false,
      requestsPost: false,
      requestsRandom: false,
      requestsDate: true,
    );
    bool staysOn(ExtensionChoices c) =>
        IncomingExtension(calendar, allowed: true, choices: c).staysOn;
    final dated = saved.edit(localDate: true);
    expect(staysOn(dated), isTrue);
    expect(staysOn(dated.edit(localDate: false)), isFalse);
    expect(dated.chooseChannel('trips'), fresh);
    expect(copy.review('trips', copy, saved), fresh);
    expect(fresh.spaceMb, 50);
    expect(fresh.on_, isFalse);
    // Turning saving off hides the input. An unfinished limit must not
    // prevent the user from revoking that permission.
    final unfinished = saved.edit(spaceMb: 0);
    expect(unfinished.valid, isFalse);
    expect(unfinished.chooseRecords(reader).valid, isTrue);
    expect(unfinished.chooseRecords(reader).writes, isFalse);
    final restricted = list(reader).review('general', copy, saved);
    expect(restricted.enabled, isTrue);
    expect(restricted.writes, isFalse);
    expect(restricted.spaceMb, 70);
    expect(copy.review('general', copy, restricted), restricted);
    expect(saved.edit(spaceMb: 80).increasesSpaceOnly(saved), isTrue);
    expect(saved.edit(spaceMb: 80).increasesSpaceOnly(restricted), isFalse);
  });

  testWidgets('directory permissions follow the request and their names', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(900, 800));
    const request = ExtensionSources(
      people: true,
      presence: true,
      channels: true,
      unread: true,
    );
    ExtensionCopy directory(ExtensionSources sources) => ExtensionCopy(
      requestsRandom: false,
      requestsDate: false,
      cleanup: false,
      requestsPost: false,
      name: 'directory',
      publisher: _copy.publisher,
      digest: _copy.digest,
      bytes: _copy.bytes,
      pane: 'extension:${'a' * 64}:directory:home',
      sources: sources,
    );
    final copy = directory(request);
    final fewer = directory(request.change(presence: false));
    bool asksForMore(ExtensionCopy old, ExtensionCopy next) =>
        IncomingExtension(next, installed: old, allowed: true).requestsMore;
    expect(asksForMore(fewer, copy), isTrue);
    expect(asksForMore(copy, fewer), isFalse);
    for (final sources in [
      noSources.change(people: true),
      noSources.change(channels: true),
      request,
    ]) {
      final offered = directory(sources).review('general', null, null);
      expect(offered, noAccess.edit(sources: sources, spaceMb: 0));
      expect(copy.review('', directory(sources), offered).sources, request);
    }
    store.dispatch(const OpenExtension());
    store.dispatch(
      ExtensionInspected(
        _dialog(store).request,
        IncomingExtension(
          copy,
          choices: copy.review('', null, null),
          allowed: true,
        ),
      ),
    );
    await tester.pumpAndSettle();
    ExtensionChoices selected() =>
        (_dialog(store).page as IncomingExtension).choices!;
    const people = 'Read people’s names in this network';
    const presence = 'Also show who is online';
    const channels = 'Read channel names in this network';
    const unread = 'Also show unread counts';
    expect(selected().sources, request);
    expect(selected().on_, isFalse);
    await _press(tester, people);
    await _press(tester, channels);
    expect(selected().sources, noSources);
    expect(selected().valid, isTrue);
    expect(selected().channel, isEmpty);
    expect(selected().spaceMb, 0);
    expect(find.textContaining(_cleanup), findsNothing);
    expect(find.byType(DropdownButton<String>), findsNothing);
    expect(
      tester
          .widget<FilledButton>(
            find.widgetWithText(FilledButton, 'Install and turn on'),
          )
          .onPressed,
      isNull,
    );
    for (final label in [presence, unread]) {
      expect(
        tester
            .widget<CheckboxListTile>(
              find.widgetWithText(CheckboxListTile, label),
            )
            .onChanged,
        isNull,
      );
    }
    for (final label in [people, presence, channels, unread]) {
      await _press(tester, label);
    }
    expect(selected().sources, request);
    expect(selected().writes || selected().read || selected().mark, isFalse);
    await _press(tester, people);
    expect(selected().sources, noSources.change(channels: true, unread: true));
    await _press(tester, people);
    expect(selected().sources!.presence, isFalse);
    final old = selected().edit(on: true);
    final less = directory(request.change(unread: false));
    final replacement = less.review('', copy, old);
    expect(replacement.sources, noSources.change(people: true, channels: true));
    expect(replacement.on_, isTrue);
    await _press(tester, channels);
    expect(selected().sources, noSources.change(people: true));
    await _press(tester, 'Install and turn on');
    expect(_dialog(store).page, isA<CheckingExtension>());
  });

  testWidgets(
    'review, check and remove with the keyboard and a screen reader',
    (tester) async {
      await tester.runAsync(loadPackedFonts);
      await tester.runAsync(loadFontsForPictures);
      final store = await pumpApp(tester, size: const Size(900, 800));
      Object request() => _dialog(store).request;
      void answer(ExtensionAction action) =>
          store.dispatch(ExtensionDecision(request(), action));
      void inspect(ExtensionFinding result) =>
          store.dispatch(ExtensionInspected(request(), result));
      void expectLookup(String? name) {
        if (_dialog(store).page case LookingForExtension(
          :final statusName,
          :final remove,
        )) {
          expect(statusName, name);
          expect(remove, isNull);
        } else {
          fail('Expected a fresh lookup');
        }
      }

      Future<void> see(
        String state,
        String label, {
        String? pictureName,
      }) async {
        await tester.pumpAndSettle();
        expect(_dialog(store).page.status, state);
        expect(find.textContaining(label), findsWidgets);
        await tester.runAsync(
          () => picture(tester, 'extension-${pictureName ?? state}'),
        );
      }

      Future<void> key(LogicalKeyboardKey k) async {
        await tester.sendKeyEvent(k);
        await tester.pumpAndSettle();
      }

      await tester.pumpAndSettle();
      expect(store.state.dialog, isNull);
      await tester.runAsync(() => picture(tester, 'extension-closed'));
      store.dispatch(const OpenExtension());
      await see('looking', 'Reading the extension');
      inspect(_incoming);
      await see('reviewed', 'shared the extension');
      expect(find.textContaining(_cleanup), findsNothing);
      expect(find.text('Show installed copy'), findsNothing);
      answer(ExtensionAction.showInstalled);
      expect(_dialog(store).page, same(_incoming));
      final status = tester.getSemantics(byId('extension-status'));
      expect(
        status.getSemanticsData().flagsCollection.isLiveRegion,
        isTrue,
        reason: 'live status',
      );
      const others = 'Your other extensions keep running.';
      const ends = 'Removing it clears its permissions';
      expect(status.label, contains('Choices are saved on this device.'));
      expect(status.label, contains('messages shown to you in this channel'));
      expect(status.label, contains('change your notifications'));
      expect(status.label, contains(others));
      expect(status.label, isNot(contains(ends)));
      expect(find.textContaining('includes older messages'), findsNothing);
      expect(find.text(_copy.digest), findsNothing, reason: 'hidden digest');
      expect(find.widgetWithText(OutlinedButton, 'Cancel'), findsOneWidget);
      expect(
        find.widgetWithText(OutlinedButton, 'Install only'),
        findsOneWidget,
      );
      expect(
        Focus.of(tester.element(find.text('Cancel'))).hasPrimaryFocus,
        true,
      );
      final ready = request();
      await key(LogicalKeyboardKey.tab);
      final install = find.text('Install only');
      expect(Focus.of(tester.element(install)).hasPrimaryFocus, true);
      for (final enter in [
        LogicalKeyboardKey.enter,
        LogicalKeyboardKey.numpadEnter,
      ]) {
        await key(enter);
        expect(request(), same(ready), reason: 'Enter changed the review');
      }
      await key(LogicalKeyboardKey.tab);
      await key(LogicalKeyboardKey.space);
      await see('reviewed', 'Publisher key', pictureName: 'details');
      expect(find.textContaining('includes older messages'), findsOneWidget);
      final details = tester.getSemantics(find.text('Details'));
      expect(details.getSemanticsData().hasAction(SemanticsAction.tap), true);
      expect(
        details.getSemanticsData().flagsCollection.isExpanded,
        Tristate.isTrue,
      );
      expect(find.text(_copy.publisher), findsOneWidget);
      expect(find.text(_copy.digest), findsOneWidget);
      expect(request(), same(ready), reason: 'details identity');
      await key(LogicalKeyboardKey.space);
      await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      await key(LogicalKeyboardKey.tab);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      await key(LogicalKeyboardKey.space);
      await see('checking', 'before installation');
      final pending = request();
      await key(LogicalKeyboardKey.escape);
      expect(store.state.dialog, isNull);
      store.dispatch(const OpenExtension());
      store.dispatch(ExtensionDecision(pending, ExtensionAction.done));
      expect(_dialog(store).page, isA<LookingForExtension>());
      inspect(const InstalledExtension(_copy));
      await see(
        'installed off',
        'installed on this device',
        pictureName: 'off',
      );
      await _press(tester, 'Review removal');
      inspect(const RemoveExtension(_copy));
      await see('reviewed', 'Remove', pictureName: 'removal');
      expect(find.widgetWithText(FilledButton, 'Remove'), findsOneWidget);
      expect(find.textContaining(others), findsOneWidget);
      expect(find.textContaining(ends), findsOneWidget);
      await key(LogicalKeyboardKey.tab);
      expect(
        Focus.of(tester.element(find.text('Remove'))).hasPrimaryFocus,
        true,
      );
      await key(LogicalKeyboardKey.numpadEnter);
      expect(_dialog(store).page, isA<RemoveExtension>());
      final remove = tester.getSemantics(find.text('Remove'));
      expect(remove.getSemanticsData().hasAction(SemanticsAction.tap), true);
      remove.owner!.performAction(remove.id, SemanticsAction.tap);
      await tester.pumpAndSettle();
      expect(_dialog(store).page, isA<CheckingExtension>());
      answer(ExtensionAction.done);
      expect(store.state.dialog, isNull);
      store.dispatch(const OpenExtension());
      inspect(
        const ExtensionLibrary([
          ExtensionSlotDto(name: 'future', state: .newer),
        ]),
      );
      await tester.pumpAndSettle();
      expect(find.text('This extension needs a newer Lalia.'), findsOneWidget);
      expect(find.text('Remove'), findsNothing);
      final newer = find.widgetWithText(
        ListTile,
        'This extension needs a newer Lalia.',
      );
      expect(tester.widget<ListTile>(newer).onTap, isNull);
      await key(LogicalKeyboardKey.escape);
      store.dispatch(const OpenExtension());
      inspect(const DamagedExtension('friends', ExtensionDamage.tooLarge));
      await see('damaged', 'Remove the damaged copy');
      expect(find.widgetWithText(FilledButton, 'Remove'), findsOneWidget);
      expect(find.textContaining('too large to check'), findsOneWidget);
      expect(find.textContaining(others), findsOneWidget);
      expect(find.textContaining(ends), findsOneWidget);
      await _press(tester, 'Remove');
      expect(_dialog(store).page, isA<CheckingExtension>());
      final removing = request();
      await key(LogicalKeyboardKey.escape);
      store.dispatch(const OpenExtension());
      inspect(const AbsentExtension('friends'));
      store.dispatch(ExtensionDecision(removing, ExtensionAction.failed));
      await see('not installed', 'isn’t installed', pictureName: 'absent');
      expect(find.text('Remove'), findsNothing);
      answer(ExtensionAction.changed);
      await see('changed meanwhile', 'access changed', pictureName: 'changed');
      await _press(tester, 'Look again');
      answer(ExtensionAction.failed);
      await see('failed', 'Couldn’t save');
      await _press(tester, 'Look again');
      expectLookup(null);
      answer(ExtensionAction.chooseAgain);
      await tester.pumpAndSettle();
      expect(find.textContaining('choose a saved file again'), findsOneWidget);
      expect(find.text('Look again'), findsNothing);
      answer(ExtensionAction.again);
      expect(_dialog(store).page, isA<ExtensionProblem>());
      answer(ExtensionAction.close);
      store.dispatch(const OpenExtension());
      answer(ExtensionAction.invalid);
      await tester.pumpAndSettle();
      expect(
        find.text('This file is not an extension Lalia can read.'),
        findsOneWidget,
      );
      await _press(tester, 'Look again');
      expectLookup(null);
      answer(ExtensionAction.newer);
      await tester.pumpAndSettle();
      expect(find.text('This extension needs a newer Lalia.'), findsOneWidget);
      expect(find.text('Install and turn on'), findsNothing);
      await _press(tester, 'Look again');
      expectLookup(null);
      for (final (action, message) in [
        (
          ExtensionAction.workerMissing,
          'Lalia couldn’t find or read the extension worker.',
        ),
        (
          ExtensionAction.unavailable,
          'Lalia couldn’t check the extension. Review it again.',
        ),
        (
          ExtensionAction.refused,
          'The file or your access changed. Review it again before continuing.',
        ),
      ]) {
        inspect(_incoming);
        answer(ExtensionAction.confirm);
        answer(action);
        await tester.pumpAndSettle();
        expect(find.text(message), findsOneWidget);
        await _press(tester, 'Look again');
        expectLookup(null);
      }
      inspect(_incoming);
      await tester.pumpAndSettle();
      await _press(tester, 'Install only');
      final uncertain = request();
      answer(ExtensionAction.changed);
      store.dispatch(ExtensionDecision(uncertain, ExtensionAction.done));
      await tester.pumpAndSettle();
      expect(
        find.textContaining('Previous settings may return'),
        findsOneWidget,
        reason: 'uncertain outcome',
      );
      await _press(tester, 'Look again');
      expectLookup(_copy.name);
      answer(ExtensionAction.failed);
      answer(ExtensionAction.again);
      expectLookup(_copy.name);
      answer(ExtensionAction.unavailable);
      answer(ExtensionAction.again);
      expectLookup(_copy.name);
      inspect(const AbsentExtension('friends'));
      answer(ExtensionAction.close);
      store.dispatch(const OpenExtension());
      final update = IncomingExtension(_copy, installed: _older, allowed: true);
      inspect(update);
      await tester.pumpAndSettle();
      final replacement = request();
      await _press(tester, 'Show installed copy');
      store.dispatch(ExtensionDecision(replacement, ExtensionAction.confirm));
      expectLookup(_older.name);
      expect((_dialog(store).page as LookingForExtension).copy, _older);
      inspect(InstalledExtension(_older));
      await tester.pumpAndSettle();
      await _press(tester, 'Review removal');
      inspect(RemoveExtension(_older));
      answer(ExtensionAction.confirm);
      answer(ExtensionAction.failed);
      answer(ExtensionAction.again);
      expectLookup(_older.name);
      answer(ExtensionAction.close);
      store.dispatch(const OpenExtension());
      inspect(update);
      await tester.pumpAndSettle();
      expect(find.textContaining('publisher keys match'), findsOneWidget);
      expect(find.widgetWithText(OutlinedButton, 'Replace'), findsOneWidget);
      expect(find.textContaining(others), findsOneWidget);
      expect(find.textContaining('It will be off.'), findsOneWidget);
      await _press(tester, 'Details');
      await see('reviewed', 'Installed copy', pictureName: 'compare');
      await _press(tester, 'Replace');
      final replacing = request();
      store.dispatch(ExtensionDecision(pending, ExtensionAction.done));
      expect(request(), same(replacing), reason: 'late completion');
      answer(ExtensionAction.done);
      expect(_dialog(store).page, isA<InstalledExtension>());
      await tester.pumpAndSettle();
      await _press(tester, 'Details');
      expect(
        find.text(_copy.digest),
        findsOneWidget,
        reason: 'replacement digest',
      );
      expect(find.text(_older.digest), findsNothing);
      await key(LogicalKeyboardKey.escape);
      store.dispatch(const OpenExtension());
      inspect(_incoming);
      tester.view.physicalSize = const Size(360, 720);
      await see('reviewed', 'Install only', pictureName: 'narrow');
      expect(install.hitTestable(), findsOneWidget);
      await _press(tester, 'Install only');
      answer(ExtensionAction.done);
      await tester.pumpAndSettle();
      expect(_dialog(store).page, isA<InstalledExtension>());
      await _press(tester, 'Review removal');
      inspect(RemoveExtension(_older));
      expect(_dialog(store).page.status, 'changed meanwhile');
      await tester.pumpAndSettle();
      await tester.tapAt(const Offset(3, 3));
      await tester.pumpAndSettle();
      expect(store.state.dialog, isNull);

      // Before granting list access, the same review must explain cleanup
      // without requiring a trip to Details or an initial save.
      final list = ExtensionCopy(
        records: const RecordAccess(read: true, save: true),
        requestsRandom: false,
        requestsDate: false,
        cleanup: true,
        requestsPost: false,
        name: 'picnic',
        publisher: _copy.publisher,
        digest: 'c' * 64,
        bytes: 8405,
        pane: 'extension:${'a' * 64}:picnic:home',
      );
      store.dispatch(const OpenExtension());
      inspect(
        IncomingExtension(
          list,
          choices: list.review('', null, null),
          allowed: true,
        ),
      );
      await tester.pumpAndSettle();
      final disclosure = find.textContaining(_cleanup);
      expect(
        find.textContaining('same author and which are yours'),
        findsOneWidget,
      );
      expect(disclosure, findsOneWidget);
      await tester.ensureVisible(disclosure);
      await tester.pumpAndSettle();
      expect(tester.getSemantics(disclosure).label, contains(_cleanup));
      await _press(tester, 'Cancel');
      expect(store.state.dialog, isNull);
    },
  );

  testWidgets(
    'large type keeps decisions reachable and stale closes harmless',
    (tester) async {
      tester.platformDispatcher.textScaleFactorTestValue = 2;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final store = await pumpApp(tester, size: const Size(360, 720));
      void open() {
        store.dispatch(const OpenExtension());
        store.dispatch(
          ExtensionInspected(
            _dialog(store).request,
            IncomingExtension(_copy, installed: _older, allowed: true),
          ),
        );
      }

      open();
      await tester.pumpAndSettle();
      final cancel = tester.widget<OutlinedButton>(
        find.widgetWithText(OutlinedButton, 'Cancel'),
      );
      final replace = tester.widget<OutlinedButton>(
        find.widgetWithText(OutlinedButton, 'Replace'),
      );
      final header = tester.widget<IconButton>(
        find.descendant(
          of: byHint('Close').last,
          matching: find.byType(IconButton),
        ),
      );
      final barrier = tester.widget<ModalBarrier>(
        find.byType(ModalBarrier).last,
      );
      store.dispatch(const Escape());
      open();
      final current = _dialog(store);
      for (final close in [
        cancel.onPressed!,
        header.onPressed!,
        barrier.onDismiss!,
      ]) {
        close();
        expect(store.state.dialog, same(current), reason: 'expired dismissal');
      }
      replace.onPressed!();
      expect(store.state.dialog, same(current), reason: 'expired replacement');
      await tester.pumpAndSettle();
      for (final label in ['Replace', 'Show installed copy', 'Details']) {
        await tester.sendKeyEvent(LogicalKeyboardKey.tab);
        await tester.pumpAndSettle();
        final text = find.text(label);
        expect(Focus.of(tester.element(text)).hasPrimaryFocus, true);
        expect(beginningOf(text), findsOneWidget);
      }
      await tester.sendKeyEvent(LogicalKeyboardKey.space);
      await tester.pumpAndSettle();
      for (final digest in [_copy.digest, _older.digest]) {
        final value = find.text(digest);
        await tester.ensureVisible(value);
        await tester.pumpAndSettle();
        expect(value.hitTestable(), findsOneWidget);
      }
    },
  );

  testWidgets('only the displayed copy and a fresh decision can advance', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(360, 720));
    await checkProperty((tc) async {
      if (store.state.dialog != null) store.dispatch(const Escape());
      bool draw() => tc.draw(integers(min: 0, max: 1)) == 1;
      final poster = draw();
      final update = draw();
      final sameName = draw(), sameKey = draw(), allowed = draw();
      final installed = ExtensionCopy(
        requestsRandom: false,
        requestsDate: false,
        cleanup: false,
        requestsPost: false,
        name: sameName ? _copy.name : 'other',
        publisher: sameKey ? _copy.publisher : 'another key',
        digest: 'b' * 64,
        bytes: 1600,
        pane: null,
      );
      final incoming = IncomingExtension(
        _copy,
        poster: poster ? (name: 'אב”\n\u2069\u202eM', device: 'D') : null,
        installed: update ? installed : null,
        allowed: allowed,
      );
      Object current() => _dialog(store).request;
      void act(ExtensionAction action) =>
          store.dispatch(ExtensionDecision(current(), action));
      store.dispatch(const OpenExtension());
      final stale = current();
      store.dispatch(const Escape());
      store.dispatch(const OpenExtension());
      store.dispatch(
        ExtensionInspected(
          stale,
          const DamagedExtension('old', ExtensionDamage.invalid),
        ),
      );
      expect(_dialog(store).page, isA<LookingForExtension>());
      store.dispatch(ExtensionInspected(current(), incoming));
      final old = current();
      act(ExtensionAction.changed);
      await tester.pumpAndSettle();
      await _press(tester, 'Look again');
      store.dispatch(ExtensionInspected(current(), incoming));
      store.dispatch(ExtensionDecision(old, ExtensionAction.confirm));
      await tester.pumpAndSettle();
      expect(_dialog(store).page, same(incoming));
      final provenance = poster ? '“\u2068אב"���M\u2069” shared' : 'local file';
      expect(find.textContaining(provenance), findsOneWidget);
      expect(
        find.textContaining(
          'can’t open files, connect to the internet or access other extensions',
        ),
        findsOneWidget,
      );
      expect(find.text(_copy.publisher), findsNothing);
      final can = allowed && (!update || sameName && sameKey);
      final label = update ? 'Replace' : 'Install only';
      expect(
        find.text(
          'Remove the extension with this name before installing one from a different publisher.',
        ),
        update && sameName && !sameKey ? findsOneWidget : findsNothing,
      );
      expect(find.text(label), can ? findsOneWidget : findsNothing);
      expect(
        find.textContaining('This extension needs a newer Lalia.'),
        !allowed && incoming.matches ? findsOneWidget : findsNothing,
      );
      expect(
        find.text('Show installed copy'),
        update ? findsOneWidget : findsNothing,
      );
      expect(
        find.textContaining('Your other extensions keep running.'),
        can ? findsOneWidget : findsNothing,
      );
      expect(
        find.textContaining('It will be off.'),
        can && update ? findsOneWidget : findsNothing,
      );
      final review = current();
      await _press(tester, 'Details');
      expect(current(), same(review));
      expect(find.text(_copy.digest), findsOneWidget);
      expect(find.text(_copy.publisher), findsWidgets);
      expect(find.textContaining('Compare the publisher'), findsNothing);
      expect(
        find.text(installed.digest),
        update ? findsOneWidget : findsNothing,
      );
      if (can) {
        await _press(tester, label);
        expect(_dialog(store).page, isA<CheckingExtension>());
        final checking = current();
        act(ExtensionAction.confirm);
        expect(current(), same(checking));
        if (draw()) {
          act(ExtensionAction.failed);
          expect(_dialog(store).page.status, 'failed');
        } else {
          store.dispatch(const Escape());
          store.dispatch(const OpenExtension());
          store.dispatch(ExtensionDecision(checking, ExtensionAction.done));
          expect(_dialog(store).page.status, 'looking');
          final committed = draw();
          store.dispatch(
            ExtensionInspected(
              current(),
              committed ? const InstalledExtension(_copy) : incoming,
            ),
          );
          expect(
            _dialog(store).page.status,
            committed ? 'installed off' : 'reviewed',
          );
        }
      } else {
        act(ExtensionAction.confirm);
        expect(current(), same(review));
      }
      store.dispatch(const Escape());
      await tester.pumpAndSettle();
      expect(store.state.dialog, isNull);
    }, testCases: 24);
  });

  test('a blocked change cannot be forced by sending the action', () {
    ExtensionCopy command(bool random, bool post) => ExtensionCopy(
      name: 'units',
      publisher: _copy.publisher,
      digest: _copy.digest,
      bytes: _copy.bytes,
      command: 'units',
      cleanup: false,
      requestsPost: post,
      requestsRandom: random,
      requestsDate: false,
    );
    final all = command(true, true);
    final submit = commandAccess('general').edit(submit: true);
    for (final post in [false, true]) {
      for (final random in [false, true]) {
        final copy = command(random, post);
        final offered = copy.review('general', null, null);
        expect(offered, submit.edit(postAnswer: post, random: random));
        final refused = offered.edit(submit: false);
        expect(refused, commandAccess('general'));
        expect(
          refused.chooseChannel('trips', installing: true),
          commandAccess('trips'),
        );
        expect(all.review('general', copy, refused), refused);
        final saved = offered.edit(on: true);
        expect(
          all.review('general', copy, saved),
          saved.edit(postAnswer: true, random: true),
        );
        expect(all.review('general', all, saved), saved);
        expect(
          copy.review('general', all, all.review('general', null, null)),
          offered,
        );
        expect(copy.review('trips', copy, saved), commandAccess('trips'));
      }
    }
    for (final copy in [
      const IncomingExtension(_copy, allowed: false),
      for (final byName in [true, false])
        IncomingExtension(
          _copy,
          allowed: true,
          installed: ExtensionCopy(
            requestsRandom: false,
            requestsDate: false,
            cleanup: false,
            requestsPost: false,
            name: byName ? 'different' : _copy.name,
            publisher: byName ? _copy.publisher : 'different',
            digest: _older.digest,
            bytes: _older.bytes,
            pane: null,
          ),
        ),
    ]) {
      var s = UiState(clientId: 'a');
      void send(UiEvent event) => s = step(s, event).state;
      send(const OpenExtension());
      if (s.dialog case ExtensionDialog(:final request)) {
        send(ExtensionInspected(request, copy));
      }
      final before = s.dialog;
      if (before is! ExtensionDialog) fail('Expected a review');
      expect(before.page, same(copy));
      send(ExtensionDecision(before.request, ExtensionAction.confirm));
      expect(s.dialog, same(before), reason: 'refused confirmation');
    }
  });

  test('a stopped or different session cannot keep a review', () {
    final opening = step(UiState(clientId: 'a'), const OpenExtension()).state;
    if (opening.dialog case ExtensionDialog(:final request)) {
      final review = step(
        opening,
        ExtensionInspected(request, _incoming),
      ).state;
      final changed = CoreSnapshot(
        const Snapshot(
          rev: 1,
          online: true,
          localEndpoint: 'another',
          chats: [],
          rows: [],
        ),
      );
      for (final event in [changed, const CoreStopped('closed')]) {
        final closed = step(review, event).state;
        expect(closed.dialog, isNull, reason: 'drop previous session');
        if (event is CoreStopped) {
          expect(step(closed, const OpenExtension()).state.dialog, isNull);
        }
      }
    } else {
      fail('Expected a new inspection');
    }
  });
}
