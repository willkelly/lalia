import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, sampled;
import 'package:lalia/core/links.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/account.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/notes_sync.dart';
import 'package:lalia/ui/watch.dart';

import 'support/app.dart';
import 'support/catalog.dart' show book, offer;
import 'support/hegel.dart';
import 'support/shared_peer.dart';
import 'support/sim.dart';
import 'support/wire.dart';

const _safe = {'safe_mode': 'text_only'};
const _notice = 'Safe mode — text only. One of the peers needs an update.';
const _chat = '#dev';
const _public = '#safe-mode';
const _channel = Chat(id: _public, name: 'Safe mode', kind: 'channel');
const _disclosure =
    'Safe mode channel: text only. Everyone on the network can read these messages. No conversation encryption.';

// Leave every capability advertised to exercise the window's own gates.
class _Pair extends Wire {
  _Pair()
    : super(
        ReferenceMachine(
          chats: const [
            Chat(id: _chat, name: _chat, kind: 'channel'),
            Chat(id: '@mira', name: '@mira', kind: 'dm'),
            _channel,
          ],
        ),
      ) {
    machine.handle(Command.online(true).toJson());
  }

  bool restricted = false;
  int? pending;
  String? side;

  @override
  Stream<Snapshot> get snapshots => super.snapshots.map(
    (s) => Snapshot.fromJson({
      ...s.toJson(),
      'simulated': false,
      'reactions': true,
      if (!restricted && s.rows.every((r) => r.chat != _public))
        'chats': [
          for (final c in s.chats)
            if (c.id != _public) c.toJson(),
        ],
      if (restricted) ..._safe,
      'update_needed': ?side,
      'safe_pending': ?pending,
    }),
  );

  void restrict(bool value, {String? update}) {
    restricted = value;
    side = update;
    happen(const Command.snapshot());
  }
}

void main() {
  property('mode changes and delayed receipts never redirect drafts', (tc) {
    final machine = ReferenceMachine(
      chats: const [
        Chat(id: _chat, name: _chat, kind: 'channel'),
        Chat(id: '@mira', name: '@mira', kind: 'dm'),
        _channel,
      ],
    );
    var restricted = false;
    Snapshot view(Snapshot snapshot) => Snapshot.fromJson({
      ...snapshot.toJson(),
      'simulated': false,
      if (restricted) ..._safe,
    });
    final sim = Sim(
      answers: (cmd, seq) => [view(machine.handleLine(cmd.encode(seq)))],
    );
    final drafts = {_chat: '', '@mira': '', _public: ''};
    for (var i = 0; i < 20; i++) {
      final chat = tc.draw(sampled(drafts.keys.toList()));
      sim.fire(SelectChat(chat));
      final text = '$chat message $i';
      drafts[chat] = text;
      sim.fire(DraftChanged(chat, text, text.length, text.length));
      restricted = tc.draw(booleans());
      sim.fire(CoreSnapshot(view(machine.handle({'op': 'snapshot'}))));
      expect(sim.s.activeChat, chat);
      expect(sim.effects.whereType<SendCommand>(), isEmpty);
      if (sim.inFlight.isNotEmpty && tc.draw(booleans())) {
        sim.deliver(tc.draw(booleans()) ? 0 : sim.inFlight.length - 1);
        expect(sim.s.core.textOnly, restricted);
        expect(sim.effects.whereType<SendCommand>(), isEmpty);
      }
      sim.fire(Submit(chat));
      final sends = sim.effects.whereType<SendCommand>();
      if (restricted && chat != _public) {
        expect(sends, isEmpty);
      } else {
        final command = sends.single.command;
        expect(command.op, 'submit');
        expect(command.args['chat'], chat);
        expect(command.args['text'], text);
        expect(command.args['reply'], isNull);
        drafts[chat] = '';
      }
      for (final entry in drafts.entries) {
        expect(sim.conv(entry.key).draft, entry.value);
      }
    }
    sim.deliverAll();
    for (final entry in drafts.entries) {
      expect(sim.conv(entry.key).draft, entry.value);
    }
  });

  test('unknown mode and snapshot extensions outlive private answers', () {
    final machine = ReferenceMachine();
    final registration = machine.handle(const Command.registerBegin().toJson());
    expect(registration.answer?.browserUrl, isNotNull);
    final snapshot = Snapshot.decode(
      jsonEncode({
        ...registration.toJson(),
        'safe_mode': 'future',
        'update_needed': 'another',
        'future': [42],
      }),
    );
    for (final copy in [snapshot.settled, snapshot.unprompted]) {
      expect(copy.textOnly, isTrue);
      expect(copy.toJson()['safe_mode'], 'future');
      expect(copy.toJson()['update_needed'], 'another');
      expect(copy.toJson()['future'], [42]);
      expect(
        jsonEncode(copy.toJson()),
        isNot(contains(registration.answer!.browserUrl!)),
      );
    }
    expect(registration.textOnly, isFalse);
    expect(registration.toJson(), isNot(contains('safe_mode')));
  });

  testWidgets(
    'a narrow window keeps the private reply until full service returns',
    (tester) async {
      final pair = _Pair();
      final store = await pumpApp(
        tester,
        core: pair,
        size: const Size(320, 640),
      );
      pair.happen(
        Command.incoming(
          chat: _chat,
          id: 'q',
          author: 'mira',
          text: 'Which day?',
        ),
      );
      store.dispatch(const SelectChat(_chat));
      store.dispatch(const Reply(_chat, 'q'));
      await tester.pumpAndSettle();
      await tester.enterText(composer(_chat), 'Thursday');
      pair.restrict(true);
      await tester.pumpAndSettle();
      expect(typingGoesTo(tester, _chat), isTrue);
      expect(store.state.activeChat, _chat);
      expect(tester.getSemantics(byId('safe-mode')).label, contains(_notice));
      expect(find.textContaining('Select Safe mode to send'), findsOneWidget);
      final banner = tester.getRect(find.text(_notice));
      expect(banner.height, greaterThan(20));
      expect(byId('attach:$_chat'), findsNothing);
      expect(focusActions(tester, 'send:$_chat'), 0);
      await chord(tester, LogicalKeyboardKey.enter);
      expect(pair.ops('submit'), isEmpty);
      expect(store.state.conv(_chat).draft, 'Thursday');
      expect(store.state.conv(_chat).quote, 'q');
      await chord(tester, LogicalKeyboardKey.keyJ, alt: true);
      expect(find.text('__').hitTestable(), findsOneWidget);
      expect(
        tester.getSemantics(byId('status')).label,
        'Jump to __ · Esc cancels',
      );
      expect(tester.getRect(find.text(_notice)), banner);
      await chord(tester, LogicalKeyboardKey.escape);
      await tester.tap(find.byTooltip('Open Safe mode'));
      await tester.pumpAndSettle();
      expect(store.state.activeChat, _public);
      expect(store.state.conv(_public).draft, isEmpty);
      expect(find.text(_disclosure), findsOneWidget);
      expect(
        tester.getSemantics(byId('safe-mode')).label,
        contains(_disclosure),
      );
      await tester.enterText(composer(_public), 'https://example.org/');
      await tester.pump();
      await tester.tap(byId('send:$_public'));
      await tester.pumpAndSettle();
      expect(pair.ops('submit').single, containsPair('chat', _public));
      expect(pair.ops('submit').single, containsPair('reply', null));
      expect(store.state.rowsOf(_public).last.text, 'https://example.org/');
      pair.restrict(false);
      await tester.pumpAndSettle();
      expect(store.state.activeChat, _public);
      expect(find.text(_notice), findsNothing);
      expect(find.text(_disclosure), findsOneWidget);
      expect(byId('attach:$_public'), findsNothing);
      await chord(tester, LogicalKeyboardKey.slash, alt: true);
      await tester.pumpAndSettle();
      expect(find.text(_disclosure), findsNothing);
      expect(store.state.activeChat, _chat);
      expect(store.state.conv(_chat).draft, 'Thursday');
      expect(store.state.conv(_chat).quote, 'q');
      expect(byId('attach:$_chat'), findsOneWidget);
      await chord(tester, LogicalKeyboardKey.enter);
      expect(pair.ops('submit').last, containsPair('reply', 'q'));
      expect(store.state.rowsOf(_chat).last.text, 'Thursday');
    },
    variant: TargetPlatformVariant({
      TargetPlatform.android,
      TargetPlatform.linux,
    }),
  );

  test(
    'only the affected connection pauses; the channel is never a default',
    () {
      final first = Sim();
      final second = Sim();
      first.fire(
        CoreSnapshot(
          Snapshot.fromJson({
            ...first.machine.handle({'op': 'snapshot'}).toJson(),
            ..._safe,
            'chats': [
              _channel.toJson(),
              ...first.s.chats.map((c) => c.toJson()),
            ],
          }),
        ),
      );
      for (final sim in [first, second]) {
        sim.run(const SelectChat(_chat));
        sim.type(_chat, 'here');
        sim.fire(const Submit(_chat));
      }
      expect(first.submitted, isEmpty);
      expect(second.submitted.single.args['chat'], _chat);
      final initial = step(
        UiState(clientId: 'new'),
        CoreSnapshot(first.s.core),
      );
      expect(initial.state.activeChat, '#general');
    },
  );

  testWidgets('DMs and ordinary channels keep typing across changes of mode', (
    tester,
  ) async {
    final pair = _Pair()..restrict(true, update: 'local');
    final store = await pumpApp(tester, core: pair, size: const Size(320, 640));
    expect(store.state.activeChat, _chat);
    expect(
      find.text('Safe mode — text only. Update Lalia on this device.'),
      findsOneWidget,
    );
    for (final chat in [_chat, '@mira']) {
      store.dispatch(SelectChat(chat));
      await tester.pumpAndSettle();
      await tester.enterText(composer(chat), 'for $chat');
      await tester.pump();
      await chord(tester, LogicalKeyboardKey.enter);
      expect(focusActions(tester, 'send:$chat'), 0);
      expect(store.state.conv(chat).draft, 'for $chat');
    }
    pair.restrict(true, update: 'remote');
    await tester.pumpAndSettle();
    expect(
      find.text(
        'Safe mode — text only. The other peer (@mira) needs to update Lalia.',
      ),
      findsOneWidget,
    );
    expect(pair.ops('submit'), isEmpty);
    expect(store.state.activeChat, '@mira');
    store.dispatch(const SelectChat(_public));
    await tester.pumpAndSettle();
    await tester.enterText(composer(_public), 'everyone');
    pair.restrict(false);
    await tester.pumpAndSettle();
    expect(store.state.activeChat, _public);
    expect(find.textContaining('Channel unavailable'), findsOneWidget);
    await chord(tester, LogicalKeyboardKey.enter);
    expect(pair.ops('submit'), isEmpty);
    store.dispatch(const SelectChat('@mira'));
    await tester.pumpAndSettle();
    await chord(tester, LogicalKeyboardKey.enter);
    expect(pair.ops('submit').single['text'], 'for @mira');
    expect(store.state.conv(_chat).draft, 'for $_chat');
    pair.restrict(true);
    await tester.pumpAndSettle();
    expect(store.state.activeChat, '@mira');
    await tester.tap(find.byTooltip('Open Safe mode'));
    await tester.pumpAndSettle();
    expect(store.state.conv(_public).draft, 'everyone');
    await chord(tester, LogicalKeyboardKey.enter);
    expect(pair.ops('submit').last['text'], 'everyone');
  });

  testWidgets('unreadable posts do not downgrade a working chat', (
    tester,
  ) async {
    final pair = _Pair()..pending = 1;
    final store = await pumpApp(tester, core: pair, size: const Size(320, 480));
    expect(store.state.core.textOnly, isFalse);
    expect(store.state.activeChat, _chat);
    expect(store.state.rowsOf(_public), isEmpty);
    expect(
      tester.getSemantics(byId('safe-mode')).label,
      contains('Update Lalia on this device'),
    );
    await tester.enterText(composer(_chat), 'ordinary message');
    await chord(tester, LogicalKeyboardKey.enter);
    expect(pair.ops('submit').single['chat'], _chat);
    pair.pending = null;
    pair.restrict(false);
    await tester.pumpAndSettle();
    expect(byId('safe-mode'), findsNothing);
  });

  testWidgets('large text leaves the composer and the full notice accessible', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final pair = _Pair()..restricted = true;
    final store = await pumpApp(tester, core: pair, size: const Size(320, 480));
    expect(tester.getSemantics(byId('safe-mode')).label, contains(_notice));
    expect(composer(store.state.activeChat!).hitTestable(), findsOneWidget);
    final scroll = Scrollable.of(tester.element(find.text(_notice))).position;
    scroll.jumpTo(scroll.maxScrollExtent);
    await tester.pumpAndSettle();
    expect(scroll.extentAfter, 0);
    store.dispatch(const OpenAccount());
    await tester.pumpAndSettle();
    expect(exposedIds(tester), contains('safe-mode'));
  });

  testWidgets('registration and keyboard text work; watch and reactions wait', (
    tester,
  ) async {
    final pair = _Pair()..restricted = true;
    final store = await pumpApp(tester, core: pair);
    expect(pair.ops('register_status'), hasLength(1));
    store.register(const CheckPressed());
    expect(pair.ops('register_status'), hasLength(2));
    expect(store.state.core.textOnly, isTrue);
    expect(store.watch.watches, isFalse);
    store.watching(const PanelOpened(_chat));
    expect(store.watch.open, isFalse);
    await chord(tester, LogicalKeyboardKey.keyK, control: true);
    await tester.pumpAndSettle();
    tester.testTextInput.enterText('Safe mode');
    await tester.pump();
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    expect(store.state.activeChat, _public);
    await tester.enterText(composer(_public), 'plain');
    await chord(tester, LogicalKeyboardKey.enter);
    final id = store.state.rowsOf(_public).single.id;
    void tryRichActions() {
      store.dispatch(ToggleReaction(_public, id, '👍'));
      store.dispatch(Reply(_public, id));
      store.dispatch(const AttachFile(_public));
      store.dispatch(
        Inject(Command.file(op: 'offer', chat: _public, id: 'stale')),
      );
      expect(pair.ops('file'), isEmpty);
      store.dispatch(const OpenNote(_public, 'notes'));
      store.watching(const PanelOpened(_public));
      expect(pair.ops('react'), isEmpty);
      expect(store.state.reacting, isEmpty);
      expect(store.state.dialog, isNull);
      expect(store.state.activeChat, _public);
      expect(store.state.conv(_public).quote, isNull);
      expect(store.watch.open, isFalse);
    }

    tryRichActions();
    store.dispatch(const Inject(Command.watchRetry()));
    expect(pair.ops('watch'), isEmpty);
    pair.restrict(false);
    tryRichActions();
    await tester.enterText(composer(_public), 'https://example.org/');
    await chord(tester, LogicalKeyboardKey.enter);
    expect(pair.ops('submit').last['chat'], _public);
    expect(pair.ops('submit').last['text'], 'https://example.org/');
    pair.happen(
      Command.incoming(chat: _chat, id: 'a', author: 'mira', text: 'hello'),
    );
    store.dispatch(const ToggleReaction(_chat, 'a', '👍'));
    expect(pair.ops('react'), hasLength(1));
    expect(store.watch.watches, isTrue);
  });

  testWidgets('neither queued fetches nor late completions cross safe mode', (
    tester,
  ) async {
    final pair = _Pair();
    final fetches = <String, Completer<LinkPreview?>>{};
    final store = await pumpApp(
      tester,
      core: pair,
      preview: (url) {
        final pending = fetches[url] = Completer<LinkPreview?>();
        return pending.future;
      },
    );
    store.dispatch(const SelectChat(_chat));
    void submit(int number, [String chat = _chat]) {
      store.dispatch(DraftChanged(chat, 'https://example.org/$number', 0, 0));
      store.dispatch(Submit(chat));
    }

    for (var i = 0; i < 4; i++) {
      submit(i);
    }
    await tester.pump();
    expect(fetches, hasLength(3));
    pair.restrict(true);
    pair.hold = true;
    store.dispatch(const SelectChat(_public));
    submit(4, _public);
    pair.restrict(false);
    pair.hold = false;
    pair.deliverAll();
    for (final entry in fetches.entries) {
      entry.value.complete(LinkPreview(entry.key, 'old', ''));
    }
    await tester.pumpAndSettle();
    expect(fetches, hasLength(3));
    expect(pair.ops('preview'), isEmpty);
    store.dispatch(const SelectChat(_chat));
    submit(5);
    await tester.pump();
    const url = 'https://example.org/5';
    fetches[url]!.complete(const LinkPreview(url, 'new', ''));
    await tester.pumpAndSettle();
    expect(pair.ops('preview').single['title'], 'new');
  });

  test('in-flight refusal restores the entire reply behind new typing', () {
    final sim = Sim()
      ..run(const SelectChat(_chat))
      ..receive(_chat, 'q', 'Question')
      ..run(const Reply(_chat, 'q'))
      ..type(_chat, 'answer')
      ..fire(const Submit(_chat));
    final receipt = sim.take();
    sim.type(_chat, 'another');
    sim.fire(
      CoreSnapshot(
        Snapshot.fromJson({
          ...receipt.toJson(),
          ..._safe,
          'error': 'text_only',
          'rows': [],
        }),
      ),
    );
    expect(sim.conv(_chat).draft, 'another');
    sim.fire(const NextDraft(_chat));
    sim.fire(const Submit(_chat));
    expect(sim.effects, isEmpty);
    expect(sim.conv(_chat).quote, 'q');
    expect(sim.conv(_chat).draft, 'answer');
    expect(sim.conv(_chat).otherDrafts.single.text, 'another');
  });

  test('file path and catalog review survive paused sharing', () {
    final peer = SharedPeer();
    final sim = Sim(answers: peer.answers)
      ..run(const SelectChat(_chat))
      ..run(const AttachFile(_chat))
      ..run(const OfferPath('/home/me/movie.mkv'));
    sim.fire(CoreSnapshot(peer.push(_safe)));
    sim.fire(const ConfirmOffer());
    expect(sim.effects, isEmpty);
    expect(
      sim.s.dialog,
      isA<FileOfferDialog>().having(
        (d) => d.path,
        'path',
        '/home/me/movie.mkv',
      ),
    );
    sim.fire(CoreSnapshot(peer.push()));
    sim.fire(const ConfirmOffer());
    expect(sim.effects.whereType<SendCommand>().single.command.op, 'file');
    sim.deliverAll();
    sim.run(const Escape());
    sim.run(const ShowFiles(_chat));
    sim.run(const ShowCatalog(_chat));
    CatalogDialog catalog() => switch (sim.s.dialog) {
      CatalogDialog d => d,
      _ => fail('missing catalog'),
    };
    sim.run(StartListing(catalog()));
    sim.run(ReviewListing(catalog(), book));
    final confirm = ConfirmListing(catalog());
    sim.fire(CoreSnapshot(peer.push(_safe)));
    sim.fire(confirm);
    expect(sim.effects, isEmpty);
    expect(sim.s.catalogDrafts[_chat]?.metadata, book);
    expect(catalog().page(sim.s)?.rows, isNotEmpty);
    sim.fire(CoreSnapshot(peer.push()));
    sim.fire(confirm);
    expect(sim.effects.whereType<SendCommand>().single.command.op, 'catalog');
  });

  test('cached cards remain readable; only public root text can retry', () {
    final peer = SharedPeer();
    final sim = Sim(answers: peer.answers)..run(const SelectChat(_chat));
    const file = (chat: _chat, sender: 'b', id: 'offer');
    sim.fire(
      CoreSnapshot(
        peer.push({
          ..._safe,
          'chats': [...sim.s.chats.map((c) => c.toJson()), _channel.toJson()],
          'files': [offer(sender: 'b').toJson()],
          'rows': [
            for (final chat in [_chat, _public])
              for (final id in ['root', 'reply', 'file', 'preview'])
                Row(
                  chat: chat,
                  id: id,
                  author: localMember,
                  text: 'example',
                  status: 'unconfirmed',
                  file: id == 'file'
                      ? const FileRef(sender: 'b', id: 'offer')
                      : null,
                  reply: id == 'reply' ? 'root' : null,
                  preview: id == 'preview'
                      ? const LinkPreview('https://example.org/', 'cached', '')
                      : null,
                ).toJson(),
          ],
        }),
      ),
    );
    expect(sim.s.file(file)?.filename, 'b.zip');
    expect(sim.s.row(_chat, 'preview')?.preview?.title, 'cached');
    sim.fire(const FileAct(file, 'download'));
    expect(sim.effects, isEmpty);
    for (final id in ['root', 'reply', 'file', 'preview']) {
      sim.fire(RetrySend(_chat, id));
      expect(sim.effects, isEmpty);
      if (id != 'root') {
        sim.fire(RetrySend(_public, id));
        expect(sim.effects, isEmpty);
      }
    }
    sim.fire(const RetrySend(_public, 'root'));
    expect(sim.effects.whereType<SendCommand>().single.command.op, 'retry');
  });

  test('an overtaken note edit pauses subsequent typing until reconnect', () {
    final key = noteLink(_chat, 'notes');
    final peer = SharedPeer();
    final sim = Sim(answers: peer.answers)
      ..run(const OpenNote(_chat, 'notes'))
      ..fire(NoteInput(key, const Typed('first', 5, 5)));
    final receipt = sim.take();
    sim.fire(CoreSnapshot(peer.push(_safe)));
    sim.fire(NoteInput(key, const Typed('first and more', 14, 14)));
    sim.fire(CoreSnapshot(receipt));
    expect(sim.s.core.textOnly, isTrue);
    expect(sim.s.notes[key]?.base, 'first');
    expect(sim.s.notes[key]?.text, 'first and more');
    expect(sim.inFlight, isEmpty);
    sim.fire(CoreSnapshot(peer.push()));
    expect(sim.effects.whereType<SendCommand>().single.command.op, 'edit');
    sim.deliverAll();
    expect(sim.s.docAt(key)?.text, 'first and more');
  });

  test('recovery holds the original token, then shares later typing', () {
    final key = noteLink(_chat, 'notes');
    final old = Sim()
      ..run(const OpenNote(_chat, 'notes'))
      ..fire(NoteInput(key, const Typed('one', 3, 3)))
      ..fire(NoteInput(key, const Typed('one two', 7, 7)));
    final saved = old.s.notes[key]!;
    final peer = SharedPeer();
    final sim = Sim(answers: peer.answers)
      ..fire(CoreSnapshot(peer.push(_safe)))
      ..fire(RestoreNote(saved, singleWriter: true))
      ..fire(const OpenNote(_chat, 'notes'));
    expect(sim.inFlight, isEmpty);
    expect(sim.s.notes[key]?.text, 'one two');
    sim.fire(CoreSnapshot(peer.push()));
    final retry = sim.effects.whereType<SendCommand>().single.command;
    expect(retry.args['edit_token'], saved.sent!.token);
    expect(retry.args['text'], 'one');
    sim.deliverAll();
    expect(sim.s.docAt(key)?.text, 'one two');
  });

  test('a missing note at reconnect cannot silently release a saved edit', () {
    final key = noteLink(_chat, 'notes');
    final old = Sim()
      ..run(const OpenNote(_chat, 'notes'))
      ..fire(NoteInput(key, const Typed('one', 3, 3)));
    final peer = SharedPeer();
    final sim = Sim(answers: peer.answers)
      ..fire(CoreSnapshot(peer.push(_safe)))
      ..fire(RestoreNote(old.s.notes[key]!, singleWriter: true))
      ..fire(CoreSnapshot(peer.push({'docs': []})))
      ..fire(CoreSnapshot(peer.push()));
    expect(sim.inFlight, isEmpty);
    expect(sim.s.notes[key]?.text, 'one');
    expect(sim.s.notes[key]?.stuck, isTrue);
    sim.run(NoteInput(key, const SendAgain()));
    expect(sim.s.docAt(key)?.text, 'one');
  });

  test('an open calendar form waits for Save after reconnect', () {
    final peer = SharedPeer();
    final sim = Sim(answers: peer.answers)..run(const SelectChat(_chat));
    sim.run(ShowCalendar(_chat, time: sim.calendarTime));
    final dialog = sim.s.dialog;
    if (dialog is! CalendarDialog) fail('missing calendar');
    sim.run(CalendarEdit(dialog));
    final save = CalendarSave(dialog, sim.s.agenda!.draft!);
    sim.fire(CoreSnapshot(peer.push(_safe)));
    sim.run(CalendarTyped(dialog, CalendarField.title, 'Walk'));
    sim.fire(save);
    expect(sim.inFlight, isEmpty);
    sim.fire(CoreSnapshot(peer.push()));
    expect(sim.inFlight, isEmpty);
    expect(sim.s.agenda!.fields[CalendarField.title], 'Walk');
    sim.fire(save);
    expect(sim.effects.whereType<SendCommand>().single.command.op, 'calendar');
  });

  test('cancelling an event needs confirmation after reconnect', () {
    final peer = SharedPeer();
    final sim = Sim(answers: peer.answers)..run(const SelectChat(_chat));
    sim.run(ShowCalendar(_chat, time: sim.calendarTime));
    final dialog = sim.s.dialog;
    if (dialog is! CalendarDialog) fail('missing calendar');
    final cancel = CalendarAction.cancel(sim.s.core.calendar!.first);
    sim.fire(CalendarCancel(dialog, cancel.before!));
    expect(sim.s.agenda?.cancelling, cancel.before);
    sim.fire(CoreSnapshot(peer.push(_safe)));
    sim.fire(Schedule(dialog, cancel));
    expect(sim.inFlight, isEmpty);
    expect(sim.s.agenda?.cancelling, cancel.before);
    sim.fire(CoreSnapshot(peer.push()));
    expect(sim.inFlight, isEmpty);
    sim.fire(Schedule(dialog, cancel));
    expect(sim.effects.whereType<SendCommand>().single.command.op, 'calendar');
  });
}
