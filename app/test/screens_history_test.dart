@TestOn('linux')
library;

import 'dart:async';
import 'dart:io';
import 'dart:ui' show AppExitResponse;

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/gestures.dart' show kSecondaryButton;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart'
    show HegelStopTest, TestCase, booleans, integers, sampled;
import 'package:lalia/core/core.dart' show Core;
import 'package:lalia/core/frb/api.dart' show doCreateDm;
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/open_io.dart' show closeWindow, openCore;
import 'package:lalia/core/protocol.dart' show LinkPreview, Row, generalChannel;
import 'package:lalia/main.dart' show waitingScreen;
import 'package:lalia/ui/calendar_time.dart' show dayAbove, utcOffset;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/sidebar.dart' show channelOptions, markerLabel;
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/fonts.dart';
import 'support/hegel.dart';
import 'support/profiles.dart';
import 'support/screen_model.dart';
import 'support/screen_nodes.dart';
import 'support/timeline_fixture.dart';

const _emoji = '👍';

/// A person at one device. The gestures end in what the person did; what
/// the device then shows is read back in words.
abstract class Device {
  Device(this.world, this.dir, String person) : held = Held(person);
  final World world;
  final String dir;
  final Held held;
  late SeenCore core;

  /// The window is the one in use.
  var active = true;
  Store? _store;
  Store get store => _store!;
  set store(Store store) => _store = store;

  String get name;
  String get chat => held.chat;

  /// The line of this screen that stands where [first] must stand.
  Row row(Deed first) => store.state.rowsOf(
    chat,
  )[held.lines(chat).indexWhere((l) => l.first == first)];

  Future<void> show();

  /// The person closes the app. False if it stays.
  Future<bool> close();

  /// The list of messages tells the app which of them can be seen.
  void looks() {}

  /// A second start finds the profile open.
  Future<void> waits();
  Future<void> open(String chat, {bool beside = false}) {
    held.open(chat, beside: beside);
    return select(chat, beside: beside);
  }

  Future<void> select(String chat, {required bool beside});
  Future<void> type(String text);
  Future<void> send({bool control = false});
  Future<void> reply(Deed line);

  /// Open the dialog with the text of [line].
  Future<void> change(Deed line);
  Future<void> typeChange(String text);

  /// A click beside the dialog.
  Future<void> beside();
  Future<void> discard();
  Future<void> delete(Deed line);

  /// The text in the open dialog, 'delete' in the one that asks for that.
  String? dialog();
  Future<void> react(Deed line, bool on);
  Future<void> mute(String chat, bool on);

  /// Press Enter or the button in the dialog once more.
  Future<void> again();

  /// Say what a text is whose earlier version was already sent.
  Future<void> choose({required bool asNew});

  /// A dialog is open.
  bool get asks => dialog() != null;

  /// Whether [words] stand somewhere on the screen.
  bool says(String words);

  /// The lines that the app holds, with every space.
  List<String> texts(String chat) => [
    for (final (i, r) in store.state.rowsOf(chat).indexed) ...[
      ?dayAbove(store.state.rowsOf(chat), i, utcOffset, now: world.now),
      if (r.gap case final gap?)
        switch (gap) {
          'deleted' => 'Message deleted',
          'damaged' => 'Damaged message',
          _ => gap,
        }
      else
        [
          '<${store.state.networkName(r.outgoing ? core.inner.opened.deviceIdHex : r.author)}>',
          if (r.replyEvent case final to?)
            switch (store.state.replyTarget(chat, to)) {
              null => '↳ Original message unavailable',
              final t =>
                '↳ ${store.state.memberName(t.author)}: ${short(t.text)}',
            },
          r.text,
          if (r.edited) '(edited)',
          for (final MapEntry(:key, :value) in r.reactions.entries)
            if (value.members.isNotEmpty) '$key ${value.members.length}',
          if (!r.confirmed) ?deliveryLabel(r),
        ].join(' ').replaceAll(_unseen, ''),
    ],
  ];

  /// The lines on the screen from top to bottom.
  List<String> page(String chat);
  String label(String chat);
  String box();

  /// [line] as it can be read on the screen.
  String painted(String line) => line;

  /// The pages that the app asked for by itself. Sending a link must not tell
  /// its site who talks about it.
  final fetched = <String>[];
  Future<LinkPreview?> fetch(String url) async {
    fetched.add(url);
    return null;
  }

  Store newStore(SeenCore core) => Store(
    core,
    preview: fetch,
    clientId: '$name-${world.now}',
    wallClock: () => world.now,
    calendarOffset: utcOffset,
  );

  /// An entry can arrive, and be confirmed, before the key that opens it. The
  /// app is not told of it.
  String? get sealed => switch (storeSql(
    dir,
    'SELECT count(*) FROM sync_records WHERE status=3',
  )) {
    0 => null,
    final n => '$n keys',
  };

  /// The entries that the node holds for [chat].
  int saved(String chat) {
    final id = chat == generalChannel.id
        ? core.inner.opened.defaultChatIdHex
        : chat;
    return storeSql(
      dir,
      "SELECT count(*) FROM entries WHERE mark=0 AND hex(chat)=upper('$id')",
    );
  }

  /// The list of chats cannot be read or pressed behind a dialog.
  bool get covered => false;

  Map<String, Object?> shown() {
    final chats = store.state.core.chats;
    return {
      if (!covered)
        for (final c in chats)
          'chat ${c.id}': label(c.id).split(', ').skip(1).toList(),
      'chats': [for (final c in chats) c.id],
      'in use': store.state.activeChat,
      for (final c in chats)
        if (store.state.visible(c.id)) ...{
          'texts ${c.id}': texts(c.id),
          'page ${c.id}': page(c.id),
        },
      'box': box(),
      'dialog': dialog(),
      'saved': {for (final c in world.chats) c: saved(c)},
      'link': core.linked ? 'Online' : 'Offline',
    };
  }

  Map<String, Object?> expected() => {
    if (!covered)
      for (final c in world.chats)
        'chat $c': [
          // The row of a private chat says whether the other person is there.
          // Only two people here can meet in it.
          if (this is Windowed && c != generalChannel.id)
            world.linked && world.two ? 'online' : 'not connected',
          if (c != chat && held.drafts.containsKey(c)) 'draft',
          if (held.muted(c)) 'notifications muted',
          if (held.unread(c).length case final n when n > 0 && !held.muted(c))
            '$n unread',
        ],
    'chats': world.chats,
    'in use': chat,
    for (final c in held.panes) ...{
      'texts $c': held.page(c, now: world.now),
      'page $c': [
        for (final line in held.page(c, now: world.now)) painted(line),
      ],
    },
    'box': held.drafts[chat] ?? '',
    'dialog': held.dialog == null ? null : held.dialog!.text ?? 'delete',
    'saved': {for (final c in world.chats) c: held.saved(c)},
    'link': world.linked ? 'Online' : 'Offline',
  };
}

// Marks of direction, places of widgets and the signs of icon fonts.
final _unseen = RegExp(
  '[\u2066-\u2069\ufffc\ue000-\uf8ff\u{f0000}-\u{10ffff}]',
  unicode: true,
);

/// The app without a window.
class Headless extends Device {
  Headless(super.world, super.dir, super.person);

  @override
  String get name => 'the other device';

  @override
  Future<void> show() async {
    store = newStore(core)..dispatch(const ViewportChanged(fit: 2, lines: 40));
    // The window opens a chat by itself.
    held.panes.clear();
    await world.quiet();
    await open(generalChannel.id);
  }

  @override
  void looks() {
    final state = _store?.state;
    final last = state?.core.rows.reversed
        .where((r) => r.chat == state.activeChat && r.gap == null)
        .firstOrNull;
    if (last != null) store.dispatch(Displayed(last));
  }

  @override
  Future<void> waits() async {}
  @override
  Future<bool> close() => store.requestExit();
  @override
  Future<void> select(String chat, {required bool beside}) async =>
      store.dispatch(SelectChat(chat, beside: beside));
  @override
  Future<void> type(String text) async =>
      store.dispatch(DraftChanged(chat, text, text.length, text.length));
  @override
  Future<void> send({bool control = false}) async => store.dispatch(
    store.state.dialog == null
        ? Submit(chat, nowMs: world.now)
        : const SavePost(),
  );
  String _id(Deed line) => store.state.messageId(row(line))!;

  @override
  Future<void> reply(Deed line) async => store.dispatch(Reply(chat, _id(line)));
  @override
  Future<void> change(Deed line) async =>
      store.dispatch(OpenPost(chat, _id(line), delete: false));
  @override
  Future<void> typeChange(String text) async =>
      store.dispatch(PostTextChanged(text));
  @override
  Future<void> beside() async => store.dispatch(const Escape());
  @override
  Future<void> discard() async => store.dispatch(const DiscardPost());

  @override
  Future<void> delete(Deed line) async =>
      store.dispatch(OpenPost(chat, _id(line), delete: true));
  @override
  Future<void> again() => send();
  @override
  Future<void> choose({required bool asNew}) async => store.dispatch(
    asNew ? SendAsNew(chat, nowMs: world.now) : ChangeSent(chat),
  );
  @override
  String? dialog() => switch (store.state.dialog) {
    null => null,
    PostDialog(:final delete, :final text) => delete ? 'delete' : text,
    final other => '$other',
  };
  @override
  bool says(String words) => switch (store.state) {
    final s when s.conv(chat).sentAs != null => words == _sentBefore,
    UiState(dialog: PostDialog(:final error?)) => error.contains(words),
    UiState(:final lastError?) => lastError.contains(words),
    _ => false,
  };
  @override
  Future<void> react(Deed line, bool on) async =>
      store.dispatch(ToggleReaction(chat, _id(line), _emoji));
  @override
  Future<void> mute(String chat, bool on) async => channelOptions(store, chat)
      .firstWhere(
        (o) =>
            (o.child! as Text).data ==
            (on ? 'Mute notifications' : 'Unmute notifications'),
      )
      .onTap!();

  @override
  List<String> page(String chat) => texts(chat);
  @override
  String label(String chat) =>
      '${store.state.labelName(chat)}${markerLabel(store.state, chat)}';
  @override
  String box() => store.state.conv(chat).draft;
}

/// The app in a window, used by hand and read by eye.
class Windowed extends Device {
  Windowed(super.world, super.dir, super.person);
  @override
  bool get covered => held.dialog != null;
  WidgetTester get tester => world.tester;

  @override
  String get name => 'the window';

  /// It opens the chat that was in use last, or General.
  @override
  Future<void> show() async {
    final last = held.chat.isEmpty ? held.lastChat : held.chat;
    held.panes.clear();
    held.open(last);
    store = await pumpApp(
      tester,
      // Everything that a history writes stands on one page.
      size: const Size(1280, 2400),
      key: world.now,
      // Every start of the app has an ID of its own.
      clientId: 'window-${world.now}',
      core: core,
      preview: fetch,
      disposeAtEnd: false,
      wallClock: () => world.now,
      calendarOffset: utcOffset,
    );
  }

  @override
  Future<bool> close() async =>
      await tester.binding.handleRequestAppExit() == AppExitResponse.exit;

  // Closing its window is a question of the system, which ends the app unless
  // the app says no.
  @override
  Future<void> waits() async {
    await tester.pumpWidget(waitingScreen());
    expect(says('This profile is open in another Lalia window.'), isTrue);
    expect(await tester.binding.handleRequestAppExit(), AppExitResponse.exit);
  }

  Future<void> _tap(Finder what) async {
    await tester.tap(what);
    await tester.pumpAndSettle();
  }

  Future<void> _menu(Deed line, Finder choice) async {
    await _tap(byId(ident('actions', chat, row(line).id)));
    expect(
      find.text('Edit message').evaluate().isNotEmpty,
      line.by == held.person,
      reason: 'only the author can edit',
    );
    await _tap(choice);
  }

  @override
  Future<void> select(String chat, {required bool beside}) async {
    beside
        ? await openBeside(tester, chat)
        : await tester.tap(byId(ident('chat', chat)));
    await tester.pumpAndSettle();
  }

  @override
  Future<void> type(String text) => tester.enterText(composer(chat), text);
  @override
  Future<void> send({bool control = false}) =>
      chord(tester, LogicalKeyboardKey.enter, control: control);
  @override
  Future<void> reply(Deed line) => _menu(line, find.textContaining('Reply in'));
  @override
  Future<void> change(Deed line) => _menu(line, find.text('Edit message'));
  @override
  Future<void> typeChange(String text) => tester.enterText(_change, text);
  @override
  Future<void> beside() async {
    await tester.tapAt(const Offset(5, 5));
    await tester.pumpAndSettle();
  }

  @override
  Future<void> discard() async {
    // It is not there while the dialog waits for its answer.
    final button = find.text('Discard changes');
    if (button.evaluate().isNotEmpty) await _tap(button);
  }

  @override
  Future<void> delete(Deed line) => _menu(line, find.text('Delete message'));

  @override
  Future<void> again() async {
    final delete = find.text('Delete');
    delete.evaluate().isEmpty ? await send() : await _tap(delete);
  }

  @override
  Future<void> choose({required bool asNew}) =>
      _tap(find.text(asNew ? 'Send as a new message' : 'Change that message'));
  @override
  String? dialog() => byId('dialog').evaluate().isEmpty
      ? null
      : byId('edit-post').evaluate().isEmpty
      ? 'delete'
      : tester.widget<TextField>(_change).controller!.text;
  Finder get _change =>
      find.descendant(of: byId('edit-post'), matching: find.byType(TextField));
  @override
  bool says(String words) => find.textContaining(words).evaluate().isNotEmpty;
  @override
  Future<void> react(Deed line, bool on) => on
      ? _menu(line, find.byTooltip('React $_emoji'))
      : _tap(byId(ident('reaction', chat, row(line).id, _emoji)));
  @override
  Future<void> mute(String chat, bool on) async {
    await tester.tap(byId(ident('chat', chat)), buttons: kSecondaryButton);
    await tester.pumpAndSettle();
    await _tap(find.text(on ? 'Mute notifications' : 'Unmute notifications'));
  }

  static final _time = RegExp(r'^\d\d?:\d\d( [AP]M)?$');
  static final _dayLine = RegExp(r'^(Today|Yesterday|[A-Z][a-z]+day), \d');

  @override
  List<String> page(String chat) {
    final log = find.descendant(
      of: pane(chat),
      matching: find.byType(ListView),
    );
    // An empty chat has no list.
    if (log.evaluate().isEmpty) return const [];
    final view = tester.getRect(log);
    final lines = <(double, List<String>)>[];
    void read(Element e, List<String>? line) {
      final widget = e.widget;
      List<String> begin() {
        final box = e.renderObject! as RenderBox;
        final at = box.localToGlobal(Offset.zero) & box.size;
        final words = <String>[];
        if (view.contains(at.center)) lines.add((at.top, words));
        return words;
      }

      if (widget is Semantics) {
        final id = widget.properties.identifier ?? '';
        if (id.startsWith('msg:') || id.startsWith('gap:')) line = begin();
      } else if (widget is RichText) {
        final text = widget.text.toPlainText().replaceAll(_unseen, '').trim();
        if (line == null && _dayLine.hasMatch(text)) line = begin();
        if (text.isNotEmpty && !_time.hasMatch(text)) line?.add(text);
      }
      e.visitChildren((child) => read(child, line));
    }

    read(log.evaluate().single, null);
    lines.sort((a, b) => a.$1.compareTo(b.$1));
    return [for (final (_, words) in lines) painted(words.join(' '))];
  }

  // The pieces of a line stand apart, so spaces at their ends do not show.
  @override
  String painted(String line) => line.replaceAll(RegExp(r'\s+'), ' ').trim();

  @override
  String label(String chat) =>
      tester.getSemantics(byId(ident('chat', chat))).label;
  @override
  String box() => composer(chat).evaluate().isEmpty
      ? 'no box for $chat'
      : tester.widget<TextField>(composer(chat)).controller!.text;
}

/// When the next start comes, and what the disk did to the profile before it.
enum _Next { free, died, prepared, damaged, whileOpen, whileClosing }

/// What can happen to a command that saves something.
enum Fault { none, held, lost, refused }

const _sentBefore = 'An earlier text of this message was already sent';

const _refuse =
    'CREATE TRIGGER fault BEFORE INSERT ON sent '
    "BEGIN SELECT RAISE(ABORT, 'fault'); END";

class World {
  World(this.tc, this.tester);
  final TestCase tc;
  final WidgetTester tester;
  final news = News();
  final history = <String>[];
  late final Directory root;
  late final Device window, other;
  late final List<String> chats;
  var linked = true;
  var _texts = 0;

  int now = firstTime;
  void pass(Duration time) {
    now += time.inMilliseconds;
    setNodeClock(now);
  }

  /// A failure prints these notes.
  void did(String deed) {
    final what = deed.replaceAll('\n', '⏎');
    history.add(what);
    tc.note(what);
  }

  /// As a person types it. Nothing of it may be lost.
  String newText() {
    final text = 'text ${++_texts}';
    return tc.draw(
      sampled([
        text,
        ' $text ',
        '$text  two spaces',
        '$text\nand a second line',
        '$text 🙂',
        '$text ${'and more ' * 20}',
        '$text https://a.example/',
      ]),
    );
  }

  Future<void> start({required bool ownDevice}) async {
    pass(Duration.zero);
    late final FrbCore a, b;
    late final String dm;
    await tester.runAsync(() async {
      root = await Directory.systemTemp.createTemp('lalia-screens-');
      a = await foundCore('${root.path}/a', memberName: 'Alice');
      b = await joinCore(
        a,
        '${root.path}/b',
        memberName: ownDevice ? 'Alice' : 'Bob',
        member: ownDevice ? a.opened.memberIdHex : null,
      );
      dm = ownDevice
          ? await createOfflineDm(a.opened)
          : (await doCreateDm(
              sessionId: a.opened.sessionId,
              memberIdsHex: [b.opened.memberIdHex],
            )).dmIdHex;
      await listed(a, dm);
      await listed(b, dm);
    });
    // The core lists the chats by their ID.
    final general = a.opened.defaultChatIdHex;
    chats = [
      for (final id in [general, dm]..sort())
        id == general ? generalChannel.id : id,
    ];
    window = Windowed(this, '${root.path}/a', 'Alice');
    other = Headless(this, '${root.path}/b', ownDevice ? 'Alice' : 'Bob');
    window.core = await _seen(a);
    other.core = await _seen(b);
    await other.show();
    await quiet();
    for (final d in [window, other]) {
      await tester.runAsync(d.core.confirmDevices);
      await quiet();
    }
    for (final chat in chats.reversed) {
      await other.open(chat);
      await quiet();
      pass(const Duration(minutes: 1));
      await write(other, sends: true);
    }
    await window.show();
    await quiet();
  }

  Future<SeenCore> _seen(FrbCore inner) async =>
      (await tester.runAsync(() async => SeenCore(inner, news, Zone.current)))!;

  String? _awaited() => _working() ?? _travelling() ?? _working();

  /// What a device still does by itself. It is asked before and after
  /// [_travelling]: a command that ends or an entry that arrives between two
  /// looks is seen by the last one.
  String? _working() {
    for (final d in [window, other]) {
      final missing =
          d.core.waits ?? ((d._store?.savingDrafts ?? false) ? 'drafts' : null);
      if (missing != null) return '${d.name}: $missing';
    }
    return null;
  }

  /// Two people, not two devices of one.
  bool get two => window.held.person != other.held.person;

  String? _travelling() {
    for (final d in [window, other]) {
      final missing = linked
          ? d.core.unsent ?? (two ? null : d.core.unsentSettings) ?? d.sealed
          : d.core.linked
          ? 'the end of the link'
          : null;
      if (missing != null) return '${d.name}: $missing';
    }
    return null;
  }

  Future<void> _until(String? Function() awaited) async {
    for (;;) {
      final next = news.next;
      await tester.idle();
      final missing = awaited();
      if (missing == null) return;
      final came = await tester.runAsync(
        () => next
            .then((_) => true)
            .timeout(const Duration(seconds: 60), onTimeout: () => false),
      );
      if (came != true) fail('Still awaited: $missing');
    }
  }

  /// Both nodes and both apps are done. The window is drawn only then.
  Future<void> quiet() async {
    do {
      await _until(_awaited);
      // Half a minute on the clock of the test, not of the wall: a screen that
      // still moves then waits for something that does not come.
      await tester.pumpAndSettle(
        const Duration(milliseconds: 100),
        EnginePhase.sendSemanticsUpdate,
        const Duration(seconds: 30),
      );
      other.looks();
    } while (_awaited() != null);
    if (linked) Held.share(window.held, other.held);
    for (final d in [window, other]) {
      d.held.resume();
      pass(const Duration(seconds: 1));
      if (d._store?.state.activeChat != null) {
        d.held.look(now, active: d.active);
      }
    }
    if (linked) Held.share(window.held, other.held);
  }

  Deed _did(Device d, Object what, {String? chat, Deed? on}) {
    final deed = Deed(d.held.person, chat ?? d.chat, now, what, on: on);
    d.held.add(deed);
    return deed;
  }

  Future<void> write(
    Device d, {
    required bool sends,
    bool control = false,
    bool faults = false,
    Deed? to,
  }) async {
    // People say the same thing twice.
    final text = tc.draw(integers(min: 0, max: 4)) == 0 ? 'yes' : newText();
    if (to != null) await d.reply(to);
    did(
      '${d.name}: ${to == null ? '' : 'as an answer '}type "$text" in ${d.chat}'
      '${sends ? ' and press ${control ? 'Ctrl+' : ''}Enter' : ''}',
    );
    await d.type(text);
    d.held.drafts[d.chat] = text;
    if (!sends) {
      if (d is Windowed && tc.draw(booleans())) {
        did('  and press Shift+Enter');
        await chord(tester, LogicalKeyboardKey.enter, shift: true);
      }
      return;
    }
    late Deed sent;
    await _save(
      d,
      () => d.send(control: control),
      () {
        d.held.drafts.remove(d.chat);
        sent = _did(d, (text: text, to: to));
      },
      faults: faults,
      composer: true,
      other: () => _otherText(d, sent),
    );
  }

  /// The text of [sent] is changed and sent again, by a person who does not
  /// know that it was sent.
  Future<void> _otherText(Device d, Deed sent) async {
    final text = newText();
    did('${d.name}: type "$text" instead and press Enter');
    await d.type(text);
    await d.send();
    await quiet();
    d.core.release();
    await quiet();
    expect(
      {'page': d.page(d.chat), 'box': d.box(), 'asked': d.says(_sentBefore)},
      {
        'page': [for (final l in d.held.page(d.chat, now: now)) d.painted(l)],
        'box': text,
        'asked': true,
      },
      reason: 'only the earlier text is posted, and the person is asked',
    );
    pass(const Duration(seconds: 1));
    final asNew = tc.draw(booleans());
    did('  and ${asNew ? 'send it as a new message' : 'change that message'}');
    await d.choose(asNew: asNew);
    if (asNew) {
      _did(d, (text: text, to: (sent.what as Wrote).to));
    } else {
      await d.again();
      _did(d, (changed: text), on: sent);
    }
    await quiet();
  }

  /// [go] is a gesture that saves [what] was done, or it meets a fault.
  Future<void> _save(
    Device d,
    Future<void> Function() go,
    void Function() what, {
    bool faults = true,
    bool composer = false,
    bool dialog = false,
    Future<void> Function()? again,
    Future<void> Function()? other,
  }) async {
    final fault = faults ? tc.draw(sampled(Fault.values)) : Fault.none;
    final repeat = again ?? d.again;
    if (fault == Fault.none) {
      await go();
      what();
      return quiet();
    }
    if (fault == Fault.refused) {
      did('  and it is refused');
      storeSql(d.dir, _refuse);
      await go();
      await quiet();
      expect(d.says('Not saved yet'), isTrue, reason: 'the refusal is shown');
      expect(d.asks, dialog, reason: 'a dialog stays after a refusal');
      if (composer) expect(d.box(), d.held.drafts[d.chat]);
      storeSql(d.dir, 'DROP TRIGGER fault');
      pass(const Duration(seconds: 1));
      did('  and done again');
      await repeat();
      what();
      return quiet();
    }
    d.core.hold();
    await go();
    what();
    await quiet();
    expect(d.asks, dialog, reason: 'a dialog stays until it has its answer');
    pass(const Duration(seconds: 1));
    final String then;
    if (fault == Fault.held) {
      then = tc.draw(
        sampled([
          'nothing',
          'close',
          if (composer) ...['type', 'send'],
          if (dialog) 'again',
          if (dialog && other != null) 'discard',
        ]),
      );
      did('  and before the answer: $then');
    } else {
      d.core.lose();
      await tester.idle();
      await tester.pumpAndSettle();
      expect(d.says('No answer.'), isTrue, reason: 'the loss is shown');
      expect(d.asks, dialog, reason: 'a dialog stays after a lost answer');
      then = tc.draw(
        sampled([
          'close',
          'again',
          dialog ? 'news, then again' : 'nothing',
          if (other != null) 'other text',
        ]),
      );
      did('  and the answer is lost, then: $then');
    }
    switch (then) {
      case 'close':
        return restart(d);
      case 'other text':
        return other!();
      case 'again':
        await repeat();
        // A dialog and the message field keep the ID of what they send. A
        // second click on a reaction is a second deed.
        if (again != null) what();
      case 'discard':
        await d.discard();
        expect(d.asks, isTrue, reason: 'its answer is still to come');
      case 'type' || 'send':
        await write(d, sends: then == 'send');
    }
    await quiet();
    d.core.release();
    await quiet();
    if (then == 'news, then again') {
      await repeat();
      await quiet();
    }
  }

  /// The app is closed and started again as a person does it. The next start
  /// may come early: it says so and opens once the profile is free.
  Future<void> restart(Device d) async {
    final next = tc.draw(sampled(_Next.values));
    final spoilt = [
      // While the answer is held back the last one is not on the screen.
      if (next == _Next.damaged && !d.core.holds)
        for (final l in d.held.lines(d.chat))
          if (l.words.isNotEmpty && d.held.canDamage(l.first)) l.first,
    ];
    final line = spoilt.isEmpty
        ? null
        : spoilt[tc.draw(integers(min: 0, max: spoilt.length - 1))];
    final id = line == null ? null : d.row(line).eventId!;
    did('${d.name}: close and start again, without a link (${next.name})');
    late final Future<Core?> opening;
    var waits = false;
    void open() => opening = d.core.real.run(
      () => openCore(
        environment: {'LALIA_V2_PROFILE': d.dir, 'LALIA_V2_LOCAL_ONLY': '1'},
        onDraining: () {
          waits = true;
          news.tell();
        },
      ),
    );
    if (next == _Next.whileOpen) {
      open();
      await _until(() => waits ? null : '${d.name} to say that it waits');
      await d.waits();
    }
    if (next == _Next.died) {
      // Nobody asks the app to save anything any more. It saves the last chat
      // only when it is closed.
      await tester.runAsync(d.core.close);
      d.store.dispose();
      d.held.chat = d.held.lastChat;
    } else {
      var closed = false;
      unawaited(
        d.store
            .requestExit(
              closeWindow: () => d.core.real.run(
                () => closeWindow(
                  d.core.inner,
                  () async {},
                ).whenComplete(news.tell),
              ),
            )
            .then((ok) => closed = ok),
      );
      if (next == _Next.whileClosing) open();
      await _until(() => closed ? null : '${d.name} to close');
      d.held.lastChat = d.held.chat;
    }
    linked = false;
    d.held.restarted();
    if (next == _Next.prepared || next == _Next.damaged) {
      storeSql(d.dir, 'UPDATE chats SET version=1');
    }
    if (line != null) {
      storeSql(
        d.dir,
        "UPDATE entries SET payload=X'ff' "
        "WHERE hex(device)||hex(event)=upper('$id')",
      );
      d.held.damaged.add(line);
    }
    if (next.index <= _Next.damaged.index) open();
    final again = await tester.runAsync(() => opening);
    d.core = await _seen(
      again is FrbCore ? again : fail('${d.name} does not start: $again'),
    );
    await d.show();
    await quiet();
  }

  /// The dialog about [line] opens, and a text may be typed into it.
  Future<void> _open(Device d, Deed line, {required bool delete}) async {
    final old = d.held.text(line)!;
    final text = delete
        ? null
        : tc.draw(booleans())
        ? newText()
        : old;
    did(
      '${d.name}: ${delete ? 'ask to delete "$old"' : 'change "$old" to "$text"'}',
    );
    await (delete ? d.delete(line) : d.change(line));
    if (text != null && text != old) await d.typeChange(text);
    d.held.edit = Edit(line, text, old);
    await (tc.draw(booleans()) ? _confirm(d) : quiet());
  }

  /// Enter in the dialog, or its button.
  Future<void> _confirm(Device d) async {
    final Edit(:line, :text, :seen) = d.held.dialog!;
    final now = d.held.text(line);
    final control = text != null && tc.draw(booleans());
    did('${d.name}: confirm it${control ? ' with Ctrl+Enter' : ''}');
    Future<void> press() => control ? d.send(control: true) : d.again();
    if (now == null && text != null) {
      await press();
      await quiet();
      return expect(d.says('can no longer be changed'), isTrue);
    }
    if (now != null && now != seen && now != text) {
      // The person must see what they are about to replace.
      await press();
      d.held.dialog!.seen = now;
      await quiet();
      return expect(d.says('edited in the meantime'), isTrue);
    }
    if (now == text) {
      // It is done already.
      await press();
      d.held.edit = null;
      return quiet();
    }
    await _save(
      d,
      press,
      () {
        d.held.edit = null;
        _did(d, text == null ? Took.back : (changed: text), on: line);
      },
      dialog: true,
      other: text == null ? null : () => _otherChange(d, line),
    );
  }

  /// Another text is typed after the answer to the first one was lost.
  Future<void> _otherChange(Device d, Deed line) async {
    final last = newText();
    did('${d.name}: change it to "$last" instead and press Enter');
    await d.typeChange(last);
    await d.send();
    await tester.idle();
    d.core.release();
    d.held.edit = Edit(line, last, d.held.text(line)!);
    await quiet();
    // The person has not seen that the first change was saved.
    expect(d.says('edited in the meantime'), isTrue);
    pass(const Duration(seconds: 1));
    await d.again();
    d.held.edit = null;
    _did(d, (changed: last), on: line);
    await quiet();
  }

  /// What a person can do while a dialog is open on [d].
  Map<String, Future<void> Function()> _dialogDeeds(Device d, Edit edit) => {
    'confirm': () => _confirm(d),
    if (edit.text != null) ...{
      'change': () async {
        edit.text = newText();
        did('${d.name}: change it to "${edit.text}"');
        await d.typeChange(edit.text!);
        await quiet();
      },
      if (edit.text != edit.seen)
        'discard': () async {
          did('${d.name}: discard the changes');
          await d.discard();
          d.held.edit = null;
          await quiet();
        },
    },
    'beside': () async {
      did('${d.name}: click beside the dialog');
      await d.beside();
      // A changed text is not dropped by that.
      if (edit.text == null || edit.text == edit.seen) d.held.edit = null;
      await quiet();
    },
    // The text of a line that is deleted now would go to the unsent ones.
    if (edit.text == null || d.held.text(edit.line) != null)
      'restart': () => restart(d),
  };

  /// The person closes the app while the disk refuses what they just sent.
  Future<void> _closeRefused(Device d) async {
    final text = newText();
    did('${d.name}: type "$text", press Enter and close; the disk refuses');
    storeSql(d.dir, _refuse);
    await d.type(text);
    d.held.drafts[d.chat] = text;
    await d.send();
    bool? closed;
    unawaited(d.close().then((ok) => closed = ok));
    await _until(() => closed == null ? 'the answer to the close' : null);
    expect(closed, isFalse, reason: 'the window stays');
    await quiet();
    expect(d.says('Not saved yet'), isTrue, reason: 'it says why');
    storeSql(d.dir, 'DROP TRIGGER fault');
  }

  /// One drawn deed.
  Future<void> step() async {
    pass(Duration(minutes: 1, seconds: tc.draw(integers(min: 0, max: 1))));
    final d = tc.draw(booleans()) ? window : other;
    final lines = [
      for (final l in d.held.lines(d.chat))
        if (l.words.isNotEmpty && !d.held.damaged.contains(l.first)) l.first,
    ];
    final own = lines.where((l) => l.by == d.held.person).toList();
    Deed pick(List<Deed> from) =>
        from[tc.draw(integers(min: 0, max: from.length - 1))];
    // Two devices of a person rather meet at one line than at two.
    final theirs = (d == window ? other : window).held.edit?.line;
    Deed pickOwn() =>
        own.contains(theirs) && tc.draw(booleans()) ? theirs! : pick(own);
    final deeds = <String, Future<void> Function()>{
      if (d.held.dialog case final open?)
        ..._dialogDeeds(d, open)
      else ...{
        'send': () =>
            write(d, sends: true, control: tc.draw(booleans()), faults: true),
        if (lines.isNotEmpty)
          'reply': () => write(d, sends: true, faults: true, to: pick(lines)),
        'type': () async {
          await write(d, sends: false);
          await (tc.draw(booleans()) ? restart(d) : quiet());
        },
        'open': () async {
          final chat = chats.firstWhere((c) => c != d.chat);
          final beside = tc.draw(booleans());
          did('${d.name}: open $chat${beside ? ' beside it' : ''}');
          await d.open(chat, beside: beside);
          await quiet();
        },
        'mute': () async {
          // Only channels have this choice.
          final chat = generalChannel.id;
          final on = !d.held.muted(chat);
          did('${d.name}: ${on ? 'mute' : 'unmute'} $chat');
          await d.mute(chat, on);
          _did(d, (muted: on), chat: chat);
          await quiet();
        },
        'restart': () => restart(d),
        'close refused': () => _closeRefused(d),
        if (lines.isNotEmpty)
          'react': () async {
            final line = pick(lines);
            final row = d.row(line);
            final on = !d.held.reacted(line, _emoji);
            did('${d.name}: ${on ? '' : 'take back '}$_emoji on "${row.text}"');
            await _save(
              d,
              () => d.react(line, on),
              () => _did(d, (emoji: _emoji, on: on), on: line),
              again: () => d.react(line, on),
            );
          },
        if (own.isNotEmpty && d.held.edit == null) ...{
          'edit': () => _open(d, pickOwn(), delete: false),
          'delete': () => _open(d, pickOwn(), delete: true),
        },
      },
      'day': () async {
        did('a day passes, with nobody at the window');
        tester.binding.handleAppLifecycleStateChanged(
          AppLifecycleState.inactive,
        );
        window.active = false;
        await quiet();
        pass(const Duration(days: 1));
        tester.binding.handleAppLifecycleStateChanged(
          AppLifecycleState.resumed,
        );
        window.active = true;
        await quiet();
      },
      if (!linked)
        'link': () async {
          did('the link comes back');
          connect(window.core.inner, other.core.inner);
          linked = true;
          await quiet();
        },
    };
    await deeds[tc.draw(sampled(deeds.keys.toList()))]!();
  }

  void compare() {
    expect(tester.takeException(), isNull);
    for (final d in [window, other]) {
      expect(d.fetched, isEmpty, reason: 'a link is only opened by a click');
      expect(d.shown(), d.expected(), reason: d.name);
    }
  }

  Future<void> end() async {
    await tester.pumpWidget(const SizedBox());
    await tester.runAsync(
      () => Future.wait([window.core.close(), other.core.close()]),
    );
    window.store.dispose();
    other.store.dispose();
    await tester.runAsync(() => root.delete(recursive: true));
  }
}

int get _cases => int.parse(Platform.environment['SCREEN_CASES'] ?? '40');

void main() {
  testWidgets(
    'every screen shows what people did',
    (tester) async {
      await tester.runAsync(loadFontsForPictures);
      final took = Stopwatch()..start();
      var runs = 0, steps = 0, shortest = 1 << 30;
      await checkProperty((tc) async {
        final world = World(tc, tester);
        runs++;
        final ownDevice = tc.draw(booleans());
        final trace = Platform.environment.containsKey('SCREEN_TRACE');
        try {
          await world.start(ownDevice: ownDevice);
          world.compare();
          for (var n = tc.draw(integers(min: 1, max: 12)); n > 0; n--) {
            await world.step();
            steps++;
            world.compare();
          }
        } on HegelStopTest {
          rethrow;
        } on Object catch (e) {
          // Every shorter one as it is found: a run that is ended while it
          // looks for the shortest has still said the best so far.
          if (world.history.length < shortest) {
            shortest = world.history.length;
            debugPrint('RED $e\nafter ${world.history.join('; ')}');
          }
          rethrow;
        } finally {
          if (trace) {
            debugPrint('${took.elapsed} ${world.history.join('; ')}');
          }
          await world.end();
        }
      }, testCases: _cases);
      debugPrint(
        '$runs histories with $steps deeds in ${took.elapsed.inSeconds} s',
      );
    },
    timeout: const Timeout(Duration(minutes: 30)),
  );
}
