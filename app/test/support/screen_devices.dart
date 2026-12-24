import 'dart:ui' show AppExitResponse;

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart'
    show LinkPreview, Row, generalChannel, wellFormed;
import 'package:lalia/main.dart' show waitingScreen;
import 'package:lalia/ui/calendar_time.dart' show dayAbove, utcOffset;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/sidebar.dart' show markerLabel;
import 'package:lalia/ui/store.dart';

import 'app.dart';
import 'profiles.dart';
import 'screen_model.dart';
import 'screen_nodes.dart';
import 'screen_world.dart';

const deviceNames = ['window', 'other device'];

/// A person at one device: how to press, type and read there. What can be
/// pressed for a feature is said by its [ScreenFeature].
sealed class Device {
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
  bool get savesDrafts => _store?.savingDrafts ?? false;
  bool get showsChat => _store?.state.activeChat != null;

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

  /// Into the message box.
  Future<void> type(String text);

  /// Enter, in the message box or in the dialog.
  Future<void> send({bool control = false});

  /// The text in the open dialog, or what it asks.
  String? dialog();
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
          // Two features that take the same line are a fault of the test.
          ...world.features.map((f) => f.words(this, r)).nonNulls.single,
          if (!r.confirmed) ?deliveryLabel(r),
        ].join(' ').replaceAll(unseen, ''),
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
  /// app is not told of it yet: a4d3d8c2933c99f75 builds the line that says
  /// so. Once that is there, this waits for the line and not for the store.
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
      for (final f in world.features) ...f.shown(this),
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
          if (held.level(c) == 'nothing') 'notifications off',
          if (held.unread(c).length case final n when n > 0) '$n unread',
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
    'dialog': world.features.map((f) => f.asked(held)).nonNulls.firstOrNull,
    'saved': {for (final c in world.chats) c: held.saved(c)},
    'link': world.linked ? 'Online' : 'Offline',
    for (final f in world.features) ...f.expected(this),
  };
}

// Marks of direction, places of widgets and the signs of icon fonts.
final unseen = RegExp(
  '[\u2066-\u2069\ufffc\ue000-\uf8ff\u{f0000}-\u{10ffff}]',
  unicode: true,
);

/// The app without a window. A second window in the same process would get the
/// keys that are typed into the first, because all key handlers of the process
/// hear every key and a closing app swallows them. A request to close goes to
/// both as well, so neither could be closed or typed into alone.
class Headless extends Device {
  Headless(super.world, super.dir, super.person);

  @override
  String get name => deviceNames.last;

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
  Future<void> type(String text) async {
    // Some keyboards hand over half an emoji. It counts as unreadable text.
    final half = text.replaceAll('\ufffd', '\ud83d');
    store.dispatch(DraftChanged(chat, half, half.length, half.length));
  }

  @override
  Future<void> send({bool control = false}) async => store.dispatch(
    store.state.dialog == null
        ? Submit(chat, nowMs: world.now)
        : const SavePost(),
  );
  @override
  String? dialog() => switch (store.state.dialog) {
    null => null,
    final open =>
      world.features.map((f) => f.dialog(this)).nonNulls.firstOrNull ?? '$open',
  };
  @override
  bool says(String words) =>
      (store.state.lastError?.contains(words) ?? false) ||
      world.features.any((f) => f.says(this, words));

  @override
  List<String> page(String chat) => texts(chat);
  @override
  String label(String chat) =>
      '${store.state.labelName(chat)}${markerLabel(store.state, chat)}';
  @override
  String box() => wellFormed(store.state.conv(chat).draft);
}

/// The app in a window, used by hand and read by eye.
class Windowed extends Device {
  Windowed(super.world, super.dir, super.person);
  @override
  bool get covered => held.dialog != null;
  WidgetTester get tester => world.tester;

  @override
  String get name => deviceNames.first;

  /// It opens the chat that was in use last, or General.
  @override
  Future<void> show() async {
    final last = held.chat.isEmpty ? generalChannel.id : held.chat;
    held.panes.clear();
    held.open(last);
    held.firstChat = last;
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

  Future<void> tap(Finder what) async {
    await tester.tap(what);
    await tester.pumpAndSettle();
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
  String? dialog() => byId('dialog').evaluate().isEmpty
      ? null
      : world.features.map((f) => f.dialog(this)).nonNulls.firstOrNull ??
            'a dialog';
  @override
  bool says(String words) => find.textContaining(words).evaluate().isNotEmpty;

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
        final text = widget.text.toPlainText().replaceAll(unseen, '').trim();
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
  String box() {
    // What stands behind a dialog is hidden from a screen reader, and so from
    // `composer`. Without a dialog the box must be there for it as well.
    final box = byId('dialog').evaluate().isEmpty
        ? composer(chat)
        : find.descendant(
            of: find.byWidgetPredicate(
              (w) =>
                  w is Semantics &&
                  w.properties.identifier == ident('compose', chat),
            ),
            matching: find.byType(TextField),
          );
    return box.evaluate().isEmpty
        ? 'no box for $chat'
        : tester.widget<TextField>(box).controller!.text;
  }
}
