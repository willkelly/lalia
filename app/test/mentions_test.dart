import 'dart:async';

import 'package:flutter/material.dart'
    show
        FocusManager,
        FocusNode,
        FontWeight,
        InkWell,
        Scrollable,
        SizedBox,
        Text,
        TextField;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, lists, sampled;
import 'package:lalia/core/devices.dart' show NetworkDevice;
import 'package:lalia/core/outside.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/search.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart' show Store;
import 'package:lalia/ui/theme.dart' show Look;

import 'support/app.dart';
import 'support/fonts.dart';
import 'support/hegel.dart';
import 'support/player.dart' show Staged;
import 'support/voice.dart' show viewOf;
import 'support/voice_model.dart' show Mic, Person, Sound, Way;
import 'shared_layout_test.dart' show current, layout;

const _chat = '#general';

Row _message(
  int n,
  String text, {
  bool reply = false,
  bool deleted = false,
  bool edited = false,
  bool reacted = false,
  Outside? outside,
  List<NamedFile> files = const [],
  bool named = true,
}) {
  final id = n.toRadixString(16).padLeft(64, '0');
  return Row(
    chat: _chat,
    id: id,
    eventId: id,
    author: 'b' * 64,
    ts: 1798430400000 - n * 60000,
    text: text,
    edited: edited,
    mentionVersion: edited ? n + 100 : null,
    reactions: {
      if (reacted) '👍': Reaction(members: ['2' * 64], pending: false),
    },
    outside: outside,
    files: files,
    namesMe: named && !reply && !deleted,
    answersMe: reply && !deleted,
    gap: deleted ? 'deleted' : null,
    status: 'received',
  );
}

final _named = _message(1, 'See you at seven, @Will. ||Secret: @Will||');
final _reply = _message(2, 'I’ll bring the film.', reply: true);

MentionHit _hit(Row r) => (row: r, stamp: r.ts!, chat: r.chat, tie: r.id);

typedef _Request = ({
  int rev,
  int? after,
  int number,
  Completer<MentionPage?> answer,
});

class _Core extends Staged implements MentionsCore {
  final seen = <(String, String, int)>{};

  @override
  Future<void> markEditsSeen(List<Row> rows) async {
    for (final r in rows) {
      seen.add((r.chat, r.eventId!, r.mentionVersion!));
    }
  }

  final counts = <int, Completer<int?>>{};
  final pages = <_Request>[];
  final closed = <int>[];

  @override
  Future<int?> unreadMentions(int revision) {
    final count = Completer<int?>();
    expectSync(counts.containsKey(revision), isFalse);
    counts[revision] = count;
    return count.future;
  }

  @override
  Future<MentionPage?> mentions(
    int revision,
    int number, {
    required bool open,
    int? after,
  }) {
    if (!open) {
      closed.add(number);
      return Future.value();
    }
    final answer = Completer<MentionPage?>();
    pages.add((rev: revision, after: after, number: number, answer: answer));
    return answer.future;
  }

  void answer(List<Row> rows, {bool more = false, bool incomplete = false}) {
    pages.last.answer.complete((
      hits: rows.map(_hit).toList(),
      more: more,
      incomplete: incomplete,
      replace: pages.last.after == null,
    ));
  }

  void frame(
    int n, {
    int? revision,
    int? history,
    int marks = 0,
    List<Row>? rows,
    List<Chat> chats = const [generalChannel],
    String network = '9',
    bool denied = false,
    int? seq,
    String? error,
    String? writer,
    Map<String, String> names = const {},
  }) {
    final devices = [
      for (final (device, member, name) in [
        ('a', '1', 'Will'),
        ('b', '2', 'Mira'),
      ])
        NetworkDevice(
          id: device * 64,
          code: device * 8,
          member: member * 64,
          name: name,
          active: true,
          confirmed: true,
        ),
    ];
    out.add(
      Snapshot(
        rev: n,
        seq: seq,
        error: error,
        online: true,
        localEndpoint: 'a' * 64,
        networkId: network * 64,
        devices: devices,
        networkMembers: {for (final d in devices) d.id: d.member},
        networkNames: {
          for (final d in devices)
            d.id: NetworkName.fromJson({
              'account': d.member,
              'self_name': d.name,
            }),
        },
        defaultChat: _chat,
        chats: chats,
        rows: rows ?? [_reply, _named],
        extensions: {
          'mention_revision': revision ?? n,
          'mention_history': history ?? n,
          'mention_marks': marks,
          'discord_me': writer,
          'writer_names': names,
          if (denied) 'denied_chats': [_chat],
        },
      ),
    );
  }
}

Future<void> _discord(
  WidgetTester tester,
  _Core core,
  Store store,
  int width,
) async {
  const id = '18446744073709551615';
  const ada = Outside(name: 'Ada', writerId: id);
  const mira = Outside(name: 'Mira', writerId: '8');
  final post = _message(
    70,
    'Shall we start at seven?',
    outside: ada,
    named: false,
  );
  final reply = _message(
    69,
    'Yes, <@!$id>! <@8> will be there.',
    outside: mira,
  );
  final names = {id: 'Ada', '8': 'Mira'};
  const action = 'This was me on Discord';
  const op = 'set_discord_me';
  Future<void> choose() async {
    await click(tester, byId('actions:$_chat:${post.id}'));
    await tester.pumpAndSettle();
    await click(tester, find.text(action));
    await tester.pumpAndSettle();
  }

  Future<void> press(String label) async {
    await click(tester, find.text(label));
    await tester.pumpAndSettle();
  }

  core.frame(4, rows: [post], names: names);
  await tester.pumpAndSettle();
  expect(store.state.canChooseWriter(_named), isFalse);
  for (final outside in [
    const Outside(name: 'Ada'),
    const Outside(name: 'Ada', writerId: '08'),
    const Outside(name: 'Ada', writerId: '8', program: true),
  ]) {
    expect(
      store.state.canChooseWriter(_message(71, 'hello', outside: outside)),
      isFalse,
    );
  }
  await choose();
  expect(find.textContaining(id), findsNothing);
  await tester.runAsync(() => picture(tester, 'writer-choice-$width'));
  await press('Cancel');
  expect(core.asked(op), isEmpty);
  await choose();
  await press('Yes, that was me');
  final (command, seq) = core.asked(op).single;
  expect(command.args, {'writer': id});
  core.frame(5, rows: [post], seq: seq, error: 'Cannot save this choice.');
  await tester.pumpAndSettle();
  expect(find.text('Cannot save this choice.'), findsOneWidget);
  expect(store.state.core.discordMe, isNull);
  await press('Yes, that was me');
  core.frame(
    6,
    rows: [post, reply],
    seq: core.asked(op).last.$2,
    writer: id,
    names: names,
  );
  await tester.pumpAndSettle();
  expect(find.textContaining('Mentions now include'), findsOneWidget);
  await press('Undo');
  expect(core.asked(op).last.$1.args, isEmpty);
  core.frame(7, rows: [post], seq: core.asked(op).last.$2);
  await tester.pumpAndSettle();
  expect(store.state.dialog, isNull);
  core.frame(8, rows: [post, reply], writer: id, names: names);
  await tester.pumpAndSettle();
  for (final sign in ['@Ada', '@Mira']) {
    expect(
      tester.widget<Text>(find.text(sign)).style!.color,
      Look.standard.accent,
    );
  }
  expect(
    tester.widget<Text>(find.text('@Ada')).style!.fontWeight,
    FontWeight.bold,
  );
  expect(
    tester.widget<Text>(find.text('@Mira')).style!.fontWeight,
    isNot(FontWeight.bold),
  );
  store.dispatch(const OpenSettings());
  await tester.pumpAndSettle();
  expect(find.textContaining('You on Discord:'), findsOneWidget);
  await tester.runAsync(() => picture(tester, 'writer-settings-$width'));
  await press('Remove');
  expect(core.asked(op).last.$1.args, isEmpty);
  core.frame(
    9,
    rows: [post],
    seq: core.asked(op).last.$2,
    writer: id,
    error: 'Removal refused.',
  );
  await tester.pumpAndSettle();
  expect(find.text('Removal refused.'), findsOneWidget);
  expect(store.state.core.discordMe, id);
  await press('Remove');
  core.frame(10, rows: [post], seq: core.asked(op).last.$2);
  await tester.pumpAndSettle();
  expect(find.textContaining('You on Discord:'), findsNothing);
  store.dispatch(const Escape());
  core.frame(11, rows: [post], writer: '8', names: {id: 'Ada', '8': 'Ada'});
  await tester.pumpAndSettle();
  await choose();
  expect(find.textContaining('This replaces'), findsOneWidget);
  expect(find.text('Discord ID: $id'), findsOneWidget);
  // A different device has changed what the confirmation would replace.
  final stale = store.state.dialog;
  final sent = core.asked(op).length;
  core.frame(12, rows: [post], writer: '7');
  await tester.pumpAndSettle();
  expect(store.state.dialog, isNull);
  if (stale is! WriterDialog) fail('Missing confirmation');
  store.dispatch(SaveWriter(stale));
  await tester.pumpAndSettle();
  expect(core.asked(op), hasLength(sent));
  await choose();
  core.frame(13, rows: [], denied: true);
  await tester.pumpAndSettle();
  expect(store.state.dialog, isNull);
}

void main() {
  testWidgets(
    'the window follows Mentions across focus and profile changes',
    (tester) async {
      const window = MethodChannel('lalia/window');
      final messenger = tester.binding.defaultBinaryMessenger;
      final marks = <Object?>[];
      messenger.setMockMethodCallHandler(window, (call) async {
        if (call.method == 'mentions') marks.add(call.arguments);
        return null;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(window, null));
      await checkProperty((tc) async {
        var core = _Core();
        var store = await pumpApp(tester, core: core, key: core);
        final counts = tc.draw(
          lists(sampled([0, 1, 9, 10, 100]), minSize: 2, maxSize: 8),
        );
        var network = '9';
        var mark = 0;
        marks.clear();
        for (final (i, count) in counts.indexed) {
          final change = tc.draw(booleans());
          if (change) {
            network = network == '9' ? '8' : '9';
            core = _Core();
            store = await pumpApp(tester, core: core, key: core);
          }
          store.dispatch(WindowFocusChanged(tc.draw(booleans())));
          core.frame(i + 1, marks: i, network: network);
          await tester.pump();
          expect(marks, [if (change && mark != 0) 0]);
          if (change) mark = 0;
          marks.clear();
          core.counts[i + 1]!.complete(count);
          await tester.pump();
          expect(marks, [if (mark != count) count]);
          marks.clear();
          mark = count;
        }
        await tester.pumpWidget(const SizedBox());
        expect(marks, [if (mark != 0) 0]);
      }, testCases: 12);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('Files scrolls to a loaded post and drops a stale press', (
    tester,
  ) async {
    final core = _Core();
    final store = await pumpApp(tester, core: core);
    final post = _message(
      70,
      'Here is the map.',
      files: [NamedFile(hash: 'a' * 64, size: 32, name: 'Park.txt')],
    );
    core.frame(
      1,
      rows: [post, for (var i = 69; i > 0; i--) _message(i, 'Message $i')],
    );
    await tester.pumpAndSettle();
    store.dispatch(
      UseLayout(LayoutPreview(store.state, layout([current, 'files']))),
    );
    await tester.pumpAndSettle();
    final hit = byId('msg:$_chat:${post.id}');
    expect(hit.hitTestable(), findsNothing);
    final file = find.descendant(
      of: byId('layout-files'),
      matching: find.text('Park.txt'),
    );
    await click(tester, file);
    await tester.pumpAndSettle();
    expect(hit.hitTestable(), findsOneWidget);
    expect(store.state.conv(_chat).jump, isNull);
    final top = tester.getTopLeft(hit).dy;
    for (final button in ['fold-files', 'show-files']) {
      await click(tester, byId(button));
      await tester.pumpAndSettle();
      expect(hit.hitTestable(), findsOneWidget);
      expect(tester.getTopLeft(hit).dy, closeTo(top, 1));
      expect(store.state.conv(_chat).atEnd, isFalse);
    }
    core.frame(2, rows: [_reply]);
    await tester.pumpAndSettle();
    expect(file, findsNothing);
    store.dispatch(VisitFilePost(post));
    expect(store.state.conv(_chat).jump, isNull);
    expect(find.textContaining('No files in these messages.'), findsOneWidget);
  });

  testWidgets('covering Mentions keeps the second page and scroll position', (
    tester,
  ) async {
    final core = _Core();
    final store = await pumpApp(tester, core: core);
    core.frame(1);
    await tester.pumpAndSettle();
    store.dispatch(
      UseLayout(LayoutPreview(store.state, layout([current, 'mentions']))),
    );
    await tester.pumpAndSettle();
    final first = [for (var n = 1; n <= 50; n++) _message(n, 'Hi @Will $n')];
    core.answer(first, more: true);
    await tester.pumpAndSettle();
    await click(tester, find.text('More'));
    expect(core.pages.last.after, core.pages.first.number);
    final last = _message(51, 'Earlier, @Will', edited: true);
    core.answer([last]);
    await tester.pumpAndSettle();
    final hit = byId('mention-message:$_chat:${last.id}');
    await tester.scrollUntilVisible(
      hit,
      400,
      scrollable: find.descendant(
        of: byId('layout-mentions'),
        matching: find.byType(Scrollable),
      ),
    );
    await tester.ensureVisible(hit);
    await tester.pumpAndSettle();
    final before = tester.getTopLeft(hit);
    for (final cover in const [
      OpenSettings(),
      DrawerChanged(true),
      OpenMentions(),
    ]) {
      store.dispatch(cover);
      await tester.pumpAndSettle();
      expect(find.text('Mentions are unavailable.'), findsNothing);
      expect(store.state.mentionsView!.rows, [...first, last]);
      store.dispatch(const Escape());
      await tester.pumpAndSettle();
      expect(store.state.drawerOpen, isFalse);
      expect(store.state.dialog, isNull);
      expect(tester.getTopLeft(hit), before);
      expect(core.pages, hasLength(2));
      expect(core.closed, isEmpty);
      expect(core.seen, isEmpty);
    }
  });

  testWidgets(
    'a fixed Mentions list shares the dialog read and drops lost rows',
    (tester) async {
      final core = _Core();
      final store = await pumpApp(tester, core: core);
      core.frame(1);
      await tester.pumpAndSettle();
      store.dispatch(
        UseLayout(
          LayoutPreview(store.state, layout([current, 'mentions', 'files'])),
        ),
      );
      await tester.pumpAndSettle();
      expect(core.pages, hasLength(1));
      final hit = _message(9, 'Only in mentions', edited: true);
      core.answer([hit]);
      await tester.pumpAndSettle();
      expect(byId('layout-mentions'), findsOneWidget);
      expect(byId('layout-files'), findsOneWidget);
      await click(tester, byId('fold-files'));
      await tester.pumpAndSettle();
      expect(byId('show-files'), findsOneWidget);
      expect(byId('layout-files'), findsNothing);
      await click(tester, byId('show-files'));
      await tester.pumpAndSettle();
      expect(byId('layout-files'), findsOneWidget);
      expect(byId('mention-message:$_chat:${hit.id}'), findsOneWidget);
      expect(core.seen, isEmpty);
      store.dispatch(const OpenMentions());
      await tester.pumpAndSettle();
      expect(core.pages, hasLength(1));
      expect(core.seen, contains((_chat, hit.id, 109)));
      store.dispatch(const Escape());
      await tester.pumpAndSettle();
      expect(core.closed, isEmpty);
      expect(core.pages, hasLength(1));
      core.frame(2, denied: true, rows: []);
      await tester.pumpAndSettle();
      expect(byId('mention-message:$_chat:${hit.id}'), findsNothing);
      expect(find.text('Choose a chat to see its files.'), findsOneWidget);
      await click(tester, byId('fold-mentions'));
      await tester.pumpAndSettle();
      expect(byId('show-mentions'), findsOneWidget);
      expect(core.closed, hasLength(1));
      expect(store.state.mentionsView, isNull);
      tester.view.physicalSize = const Size(320, 640);
      await tester.pumpAndSettle();
      expect(core.closed, hasLength(1));
      core.answer([hit]);
      await tester.pumpAndSettle();
      expect(store.state.mentionsView, isNull);
    },
  );

  testWidgets(
    'chosen layout with People on the right at desktop and phone widths',
    (tester) async {
      await tester.runAsync(loadFontsForPictures);
      final core = _Core();
      final store = await pumpApp(
        tester,
        core: core,
        wallClock: () => 1798430500000,
      );
      core.frame(1);
      await tester.pumpAndSettle();
      store.dispatch(
        UseLayout(
          LayoutPreview(store.state, layout(['chat-list', current, 'people'])),
        ),
      );
      await tester.pumpAndSettle();
      expect(
        tester.getTopRight(byId('sidebar')).dx,
        lessThan(tester.getTopLeft(byId('layout-people')).dx),
      );
      await tester.runAsync(() => picture(tester, 'chosen-1280'));
      final open = tester.getSize(pane(_chat)).width;
      final people = tester.getSize(byId('layout-people')).width;
      final keyboard = tester.widget<TextField>(composer(_chat)).focusNode!;
      final fold = byId('fold-people');
      final show = byId('show-people');
      InkWell button(Finder at) => tester.widget<InkWell>(
        find.descendant(of: at, matching: find.byType(InkWell)),
      );
      Future<void> tabTo(Finder at) async {
        final seen = <FocusNode?>{};
        while (!button(at).focusNode!.hasPrimaryFocus) {
          expect(
            seen.add(FocusManager.instance.primaryFocus),
            isTrue,
            reason: 'Tab must reach $at',
          );
          await tester.sendKeyEvent(LogicalKeyboardKey.tab);
          await tester.pumpAndSettle();
        }
      }

      await tabTo(fold);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(byId('layout-people'), findsNothing);
      expect(FocusManager.instance.primaryFocus, same(keyboard));
      expect(byHint('Show people'), findsOneWidget);
      expect(tester.getSemantics(show).label, 'Show people');
      final strip = tester.getSize(show);
      expect(strip.width, inInclusiveRange(40, 60));
      expect(strip.height, greaterThan(400));
      expect(
        tester.getSize(pane(_chat)).width,
        closeTo(open + people - strip.width, 0.1),
      );
      await tester.runAsync(() => picture(tester, 'chosen-folded'));
      // At 800 the two open sides would leave under 400 for the chat.
      tester.view.physicalSize = const Size(800, 800);
      await tester.pumpAndSettle();
      expect(byId('sidebar'), findsOneWidget);
      expect(show, findsOneWidget);
      tester.view.physicalSize = const Size(1280, 800);
      await tester.pumpAndSettle();
      await tabTo(show);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(button(fold).focusNode!.hasPrimaryFocus, isTrue);
      await click(tester, fold);
      await tester.pumpAndSettle();
      await click(tester, byId('fold-chat-list'));
      await tester.pumpAndSettle();
      expect(byId('sidebar'), findsNothing);
      expect(byHint('Conversations'), findsNothing);
      expect(byId('show-chat-list'), findsOneWidget);
      await tester.runAsync(() => picture(tester, 'chosen-both'));
      tester.view.physicalSize = const Size(320, 640);
      await tester.pumpAndSettle();
      expect(byId('layout-people'), findsNothing);
      expect(show, findsNothing);
      expect(byHint('Conversations'), findsWidgets);
      await tester.runAsync(() => picture(tester, 'chosen-320'));
      await click(tester, byHint('Conversations').first);
      await tester.pumpAndSettle();
      expect(byId('settings'), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      tester.view.physicalSize = const Size(1280, 800);
      await tester.pumpAndSettle();
      await tester.tapAt(tester.getBottomLeft(show) + const Offset(8, -12));
      await tester.pumpAndSettle();
      expect(byId('layout-people'), findsOneWidget);
      await click(tester, byId('show-chat-list'));
      await tester.pumpAndSettle();
      expect(byId('settings'), findsOneWidget);
      expect(store.state.activeChat, _chat);
      store.dispatch(
        UseLayout(
          LayoutPreview(
            store.state,
            layout([current, 'people']),
            choices: {0: null},
          ),
        ),
      );
      await tester.pumpAndSettle();
      final empty = store.state.activeChat!;
      expect(composer(empty), findsNothing);
      await tabTo(fold);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(button(show).focusNode!.hasPrimaryFocus, isTrue);
      expect(store.state.activeChat, empty);
    },
  );
  for (final width in [1100, 320]) {
    testWidgets('Mentions, jump and Back at $width', (tester) async {
      await tester.runAsync(() async {
        await loadFontsForPictures();
        await loadPackedFonts();
      });
      final core = _Core();
      final store = await pumpApp(
        tester,
        core: core,
        size: Size(width.toDouble(), 800),
        wallClock: () => 1798430500000,
      );
      expect(core.counts, isEmpty);
      core.frame(1, revision: 42);
      await tester.pumpAndSettle();
      await tester.enterText(composer(_chat), 'unfinished');
      core.counts[42]!.complete(2);
      await tester.pumpAndSettle();
      if (width == 320) {
        await click(tester, byHint('Conversations'));
        await tester.pumpAndSettle();
      }
      expect(core.pages, isEmpty);
      final entry = byId('mentions');
      expect(tester.getSemantics(entry).label, 'Mentions, 2 unread');
      await tester.runAsync(() => picture(tester, 'mentions-entry-$width'));
      await click(tester, entry);
      expect(core.pages.single.rev, 42);
      core.answer([_named, _reply], more: true);
      await tester.pumpAndSettle();
      expect(store.state.conv(_chat).draft, 'unfinished');
      expect(store.state.unreadMentions, 2);
      expect(core.pages.last.after, core.pages.first.number);
      expect(find.text('Looking through older messages…'), findsOneWidget);
      final hit = byId('mention-message:$_chat:${_named.id}');
      final label = tester.getSemantics(hit).label;
      expect(label, contains('Mentioned you'));
      expect(label, contains('Mira'));
      expect(label, contains('seven'));
      expect(label, isNot(contains('Secret')));
      expect(find.textContaining('Secret', findRichText: true), findsNothing);
      expect(find.text('Replied to you'), findsOneWidget);
      if (width == 1100) {
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      } else {
        await click(tester, hit);
      }
      await tester.pumpAndSettle();
      expect(core.closed.single, greaterThan(core.pages.last.number));
      expect(store.state.mentionReturn?.target.id, _named.id);
      expect(store.state.conv(_chat).draft, 'unfinished');
      core.answer([_named]);
      core.frame(
        2,
        revision: 43,
        rows: [_reply, _message(1, '', deleted: true)],
      );
      await tester.pumpAndSettle();
      expect(find.text('This message was deleted.'), findsOneWidget);
      if (width == 320) {
        expect(byHint('Conversations'), findsOneWidget);
      }
      await tester.runAsync(() => picture(tester, 'mentions-back-$width'));
      await click(tester, byHint('Back to Mentions'));
      expect(core.pages.last.after, isNull);
      expect(core.pages.last.rev, 43);
      core.answer([_reply, _message(3, 'What time, @Will?')], more: true);
      await tester.pumpAndSettle();
      expect(hit, findsNothing);
      expect(find.text('This message was deleted.'), findsOneWidget);
      expect(find.text('Looking through older messages…'), findsOneWidget);
      await tester.runAsync(() => picture(tester, 'mentions-list-$width'));
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(store.state.dialog, isNull);
      expect(core.closed, hasLength(2));
      store.dispatch(const WindowFocusChanged(false));
      final messages = [
        for (var i = 60; i > 0; i--) _message(i, 'Edit @Will $i', edited: true),
      ];
      core.frame(3, rows: messages);
      await tester.pumpAndSettle();
      expect(core.seen, isEmpty);
      store.dispatch(const WindowFocusChanged(true));
      await tester.pumpAndSettle();
      expect(core.seen, contains((_chat, messages.last.id, 101)));
      expect(core.seen, isNot(contains((_chat, messages.first.id, 160))));
      await _discord(tester, core, store, width);
    });
  }

  testWidgets('Back remembers a later page across a failed read', (
    tester,
  ) async {
    final core = _Core();
    final store = await pumpApp(tester, core: core);
    final earlier = _message(51, 'Earlier, @Will');
    core.frame(1, rows: [earlier]);
    await tester.pumpAndSettle();
    await click(tester, byId('mentions'));
    final first = [for (var n = 1; n <= 50; n++) _message(n, 'Hi @Will $n')];
    core.answer(first, more: true);
    await tester.pumpAndSettle();
    final scrollable = find.descendant(
      of: byId('dialog'),
      matching: find.byType(Scrollable),
    );
    final more = find.text('More');
    await click(tester, more);
    final last = core.pages.first.number;
    expect(core.pages.last.after, last);
    core.pages.last.answer.completeError(StateError('scripted read failure'));
    await tester.pumpAndSettle();
    final retry = find.text('Try again');
    await click(tester, retry);
    expect(core.pages.last.after, last);
    core.answer([earlier]);
    await tester.pumpAndSettle();
    final hit = byId('mention-message:$_chat:${earlier.id}');
    await tester.scrollUntilVisible(hit, 400, scrollable: scrollable);
    await tester.ensureVisible(hit);
    await tester.pumpAndSettle();
    final before = tester.getTopLeft(hit);
    // The dialog still shows the old excerpt. Neither the edit at the
    // end of the covered chat nor the new version at the jump is seen.
    final corrected = _message(51, 'Corrected, @Will', edited: true);
    core.frame(
      2,
      rows: [
        corrected,
        ...first.skip(1).toList().reversed,
        _message(1, 'Latest, @Will', edited: true),
      ],
    );
    await tester.pumpAndSettle();
    expect(core.seen, isEmpty);
    await click(tester, hit);
    await tester.pumpAndSettle();
    expect(store.state.conv(_chat).jumped, isTrue);
    expect(core.seen.single, (_chat, corrected.id, 151));
    await click(tester, byHint('Back to Mentions'));
    core.answer(first, more: true);
    await tester.pumpAndSettle();
    core.answer([earlier]);
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(hit), before);
  });

  testWidgets('Mentions keeps the badge and the open page through arrivals', (
    tester,
  ) async {
    final core = _Core();
    final store = await pumpApp(tester, core: core);
    core.frame(1);
    core.counts[1]!.complete(1);
    await tester.pumpAndSettle();
    await click(tester, byId('mentions'));
    final first = [
      for (var i = 1; i <= 18; i++)
        _message(i * 2, 'Hi @Will $i', edited: true),
    ];
    store.dispatch(const WindowFocusChanged(false));
    core.answer(first, more: true);
    await tester.pumpAndSettle();
    expect(core.seen, isEmpty);
    store.dispatch(const WindowFocusChanged(true));
    await tester.pumpAndSettle();
    expect(core.seen, contains((_chat, first.first.id, 102)));
    expect(core.seen, isNot(contains((_chat, first[12].id, 126))));
    final scrollable = find.descendant(
      of: byId('dialog'),
      matching: find.byType(Scrollable),
    );
    final hit = byId('mention-message:$_chat:${first[12].id}');
    await tester.scrollUntilVisible(hit, 200, scrollable: scrollable);
    await tester.ensureVisible(hit);
    await tester.pumpAndSettle();
    expect(core.seen, contains((_chat, first[12].id, 126)));
    final at = tester.getTopLeft(hit);
    for (var n = 2; n <= 21; n++) {
      core.frame(n, history: 1);
      await tester.pump();
      expect(store.state.unreadMentions, 1);
      expect(tester.getTopLeft(hit), at);
      expect(core.pages, hasLength(2));
    }
    expect(core.counts.keys, [1, 2]);
    core.counts[2]!.complete(2);
    core.answer([]);
    await tester.pumpAndSettle();
    expect(store.state.unreadMentions, 2);
    expect(core.counts.keys, [1, 2, 21]);
    expect(find.text('Looking through older messages…'), findsNothing);
    expect(find.text('That is all.'), findsOneWidget);
    expect(tester.getTopLeft(hit), at);
    expect(core.pages.last.rev, 21);
    expect(core.pages.last.after, core.pages[1].number);
    core.counts[21]!.complete(3);
    final late = _message(7, 'Late @Will');
    core.answer([_named, late]);
    await tester.pumpAndSettle();
    final d = store.state.dialog;
    if (d is! MentionsDialog) fail('Mentions closed');
    expect(d.rows, [_named, ...first.take(3), late, ...first.skip(3)]);
    expect(d.more || d.reading, isFalse);
    expect(tester.getTopLeft(hit), at);
    expect(store.state.unreadMentions, 3);
    // Someone reacts, then edits. Hold each replacement for a frame.
    final rows = d.rows.toList();
    for (final n in [22, 23]) {
      rows[0] = _message(
        1,
        n == 22 ? _named.text : 'See you at eight, @Will.',
        reacted: true,
        edited: n == 23,
      );
      core.frame(n, rows: [_reply, rows.first]);
      await tester.pump();
      expect(tester.getTopLeft(hit), at);
      expect(core.pages.last.after, isNull);
      core.answer(rows);
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(hit), at);
      final updated = store.state.dialog;
      if (updated is! MentionsDialog) fail('Mentions closed');
      expect(updated.rows.first, rows.first);
    }
    expect(core.seen, isNot(contains((_chat, _named.id, 101))));
    // A shorter replacement can arrive before the next paint.
    core.frame(24);
    core.answer([_reply]);
    await tester.pumpAndSettle();
    expect(hit, findsNothing);
    final remaining = byId('mention-message:$_chat:${_reply.id}');
    expect(remaining, findsOneWidget);
    core.frame(25, denied: true);
    expect(store.state.unreadMentions, isNull);
    final denied = store.state.dialog;
    if (denied is! MentionsDialog) fail('Mentions closed');
    expect(denied.rows, isEmpty);
    await tester.pumpAndSettle();
    expect(remaining, findsNothing);
  });

  testWidgets('Mentions at 99+ waits for changed marks or history', (
    tester,
  ) async {
    final core = _Core();
    final store = await pumpApp(tester, core: core);
    core.frame(1);
    core.counts[1]!.complete(100);
    await tester.pumpAndSettle();
    store.dispatch(
      UseLayout(
        LayoutPreview(
          store.state,
          layout([
            {'part': 'chat-list', 'collapsed': true},
            current,
            {'part': 'mentions', 'collapsed': true},
          ]),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(
      tester.getSemantics(byId('show-mentions')).label,
      'Show mentions, 99+ unread',
    );
    expect(find.text('99+'), findsOneWidget);
    expect(core.pages, isEmpty);
    core.frame(2, history: 1);
    expect(core.counts.keys, [1]);
    core.frame(3, history: 1, marks: 1);
    core.counts[3]!.complete(null);
    await tester.pumpAndSettle();
    expect(store.state.unreadMentions, 100);
    core.frame(4, history: 1, marks: 1);
    core.counts[4]!.complete(100);
    await tester.pumpAndSettle();

    // Count a new post in Dev but not one in a quiet channel.
    core.frame(
      5,
      history: 2,
      marks: 1,
      chats: const [
        generalChannel,
        Chat(id: '#dev', name: 'Dev', kind: 'channel'),
        Chat(
          id: '#quiet',
          name: 'Quiet',
          kind: 'channel',
          alert: AlertLevel.nothing,
        ),
      ],
      rows: [
        _reply,
        _named,
        for (final chat in ['#dev', '#quiet'])
          Row(
            chat: chat,
            id: 'new',
            author: 'mira',
            text: 'News',
            status: 'received',
          ),
      ],
    );
    core.counts[5]!.complete(0);
    await tester.pumpAndSettle();
    expect(store.state.unreadMentions, 0);
    expect(tester.getSemantics(byId('show-mentions')).label, 'Show mentions');
    expect(
      tester.getSemantics(byId('show-chat-list')).label,
      'Show chat list, 1 unread',
    );
    // Losing the channels clears their counts immediately.
    core.frame(6, history: 2, marks: 1);
    expect(store.state.unreadMentions, isNull);
    core.counts[6]!.complete(0);
    await tester.pumpAndSettle();
    expect(tester.getSemantics(byId('show-chat-list')).label, 'Show chat list');
    // Who is in voice is not in sight, so the strip says how many.
    for (final (mine, others, sign) in [
      (true, 1, ', 2 people in voice, you are here'),
      (false, 1, ', 1 person in voice'),
      (false, 0, ''),
    ]) {
      store.dispatch(
        VoiceTold(
          viewOf((
            mine: mine
                ? (
                    join: 1,
                    place: generalChannel.id,
                    mic: Mic.off,
                    opening: null,
                    unheard: null,
                    muted: false,
                    sound: Sound.running,
                    share: null,
                    shareSound: null,
                  )
                : null,
            people: {
              if (others > 0) '#dev': const [Person('Mira')],
            },
            volumes: const {},
            places: const {},
            notice: null,
            way: Way.hold,
            muted: false,
          )),
        ),
      );
      await tester.pumpAndSettle();
      expect(
        tester.getSemantics(byId('show-chat-list')).label,
        'Show chat list$sign',
      );
      for (final n in [1, 2]) {
        expect(
          textIn('show-chat-list', '$n'),
          n == others + (mine ? 1 : 0) ? findsOneWidget : findsNothing,
        );
      }
    }
  });

  testWidgets('late counts and pages cannot restore a stale preview', (
    tester,
  ) async {
    final core = _Core();
    final store = await pumpApp(tester, core: core);
    core.frame(1);
    core.frame(2);
    core.counts[2]!.complete(100);
    core.counts[1]!.complete(1);
    await tester.pumpAndSettle();
    final entry = byId('mentions');
    expect(tester.getSemantics(entry).label, 'Mentions, 99+ unread');
    await click(tester, byId('mentions'));
    core.answer([_named], more: true);
    await tester.pumpAndSettle();
    expect(store.state.dialog, isA<MentionsDialog>());
    final stale = core.pages.last;
    core.frame(3, rows: []);
    expect(store.state.unreadMentions, 100);
    expect(core.pages.last.after, isNull);
    expect(core.pages.last.rev, 3);
    stale.answer.complete((
      hits: [_hit(_named)],
      more: false,
      incomplete: false,
      replace: false,
    ));
    core.answer([], incomplete: true);
    await tester.pumpAndSettle();
    expect(find.textContaining('seven', findRichText: true), findsNothing);
    expect(find.text('Some messages are unavailable.'), findsOneWidget);
    expect(find.text('No mentions or replies yet.'), findsNothing);
    core.frame(4, rows: []);
    core.answer([]);
    await tester.pumpAndSettle();
    expect(find.text('No mentions or replies yet.'), findsOneWidget);
    core.frame(5, network: '8');
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull);
    expect(byId('mentions'), findsNothing);
  });
}
