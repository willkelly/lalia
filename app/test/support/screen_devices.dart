import 'dart:async';
import 'dart:ui' show AppExitResponse;

import 'package:flutter/gestures.dart' show kSecondaryButton;
import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart'
    show PlaceData, Row, generalChannel, wellFormed;
import 'package:lalia/main.dart' show waitingScreen;
import 'package:lalia/ui/calendar_time.dart' show dayAbove, utcOffset;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/message_file.dart' show MessageFile;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/sidebar.dart' show markerLabel;
import 'package:lalia/ui/store.dart';

import 'app.dart';
import 'app_service.dart';
import 'film_player.dart' show GoodPlayer;
import 'profiles.dart';
import 'screen_model.dart';
import 'screen_nodes.dart';
import 'screen_world.dart';

const menuWithKeyboard = 'a menu with the keyboard';

const deviceNames = ['window', 'other device'];

/// The words of a page that is in front of everything.
const coverWords = 'a page of its own';

/// A person at one device: how to press, type and read there. What can be
/// pressed for a feature is said by its [ScreenFeature].
sealed class Device {
  Device(this.world, this.dir, String person) : held = Held(person);
  final World world;
  final String dir;
  final Held held;
  late SeenCore core;

  /// How it reaches the service of the network.
  late final service = FaultyService(world.online);

  /// The window is the one in use.
  var active = true;
  Store? _store;
  Store get store => _store!;
  set store(Store store) {
    _store = store;
    var before = store.state;
    store.addListener(() {
      final now = store.state;
      for (final MapEntry(:key, value: post) in now.pending.entries) {
        if (before.pending.containsKey(key) || post.files.isEmpty) continue;
        core.warnings[key] = _warningsAtClick(before, post.chat);
      }
      before = now;
    });
  }

  // Read the previous frame, before the new held line replaces the files.
  // Never use the command's own claim about which warnings were there.
  Set<int> _warningsAtClick(UiState before, String chat) {
    const warning = 'May contain the place where it was taken';
    bool warns(Finder line) => find
        .descendant(of: line, matching: find.textContaining(warning))
        .evaluate()
        .isNotEmpty;
    Finder card(int number) => find.byWidgetPredicate(
      (w) => w is MessageFile && w.use?.item == '' && w.use?.part == number,
    );
    // The store can already have the ready file while its progress line
    // is still on the screen. Both have the same number.
    bool onScreen(int number) =>
        warns(card(number)) || warns(find.byKey(ValueKey(('reading', number))));
    return {
      for (final use in before.waitingFiles(chat))
        if (this is Windowed
            ? onScreen(use.part)
            : use.placeData == PlaceData.unknown)
          use.part,
      for (final read in before.readingFiles(chat))
        if (before.core.chosenFiles[read.key] case final choice?)
          if (this is Windowed ? onScreen(choice.number) : choice.mayHavePlace)
            choice.number,
    };
  }

  /// Of this start of the app. An app that died let go of its films.
  late GoodPlayer player;
  GoodPlayer newPlayer() => player = GoodPlayer(() => world.screenNow);
  bool get savesDrafts => _store?.savingDrafts ?? false;
  bool get runs => _store != null;
  bool get showsChat => _store?.state.activeChat != null;

  String get name;
  String get chat => held.chat;

  Row row(Deed line) => world.rowOf(this, line);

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

  /// Something that is not part of the state of the app stands in front.
  Future<void> cover() async {}

  /// A click on the notification of a chat.
  Future<void> called(String chat);

  /// Into the message box.
  Future<void> type(String text);

  /// Enter, in the message box or in the dialog.
  Future<void> send({bool control = false});

  /// Away from the dialog, without an answer to it.
  Future<void> leave();

  /// What the open dialog asks.
  String? dialog();
  bool get asks => dialog() != null || title() != null;

  /// Whether a menu is open, and who has the keyboard then.
  String? menu() => null;

  /// The text in the field that stands in place of a title.
  String? title() => null;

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
          for (final f in world.features) ...f.below(this, r),
        ].join(' ').replaceAll(unseen, ''),
    ],
  ];

  /// The lines on the screen from top to bottom.
  List<String> page(String chat);
  String label(String chat);
  String box();

  /// What [page] must be.
  List<String> readable(String chat) => [
    for (final line in held.page(
      chat,
      now: world.now,
      painted: this is Windowed,
    ))
      painted(line),
  ];

  /// [line] as it can be read on the screen.
  String painted(String line) => line;

  Store newStore(SeenCore core) => Store(
    core,
    player: newPlayer(),
    clock: () => world.screenNow,
    clientId: '$name-${world.now}',
    wallClock: () => world.now,
    calendarOffset: utcOffset,
  );

  /// An entry can arrive, and be confirmed, before the key that opens it. The
  /// app is not told of it yet. Once it shows a line that says so, this waits
  /// for the line and not for the store.
  String? get sealed => switch (storeSql(
    dir,
    'SELECT count(*) FROM sync_records WHERE status=3',
  )) {
    0 => null,
    final n => '$n keys',
  };

  /// The other device can repair the record or send its author's erase.
  final spoiltIds = <String, Deed>{};

  String? get spoilt {
    spoiltIds.removeWhere((id, line) {
      if (world.across(this).held.text(line) == null) {
        return storeSql(
              dir,
              'SELECT count(*) FROM sync_erased e JOIN names n ON n.short=e.device '
              "WHERE hex(n.id)||hex(e.event)=upper('$id') AND NOT EXISTS "
              '(SELECT 1 FROM sync_records r WHERE r.a=e.a AND r.signer=e.device '
              'AND r.event=e.event AND r.kind=0)',
            ) ==
            1;
      }
      return storeSql(
            dir,
            'SELECT count(*) FROM entries JOIN names ON short=device '
            'JOIN sync_records ON record_no=record '
            "WHERE mark=0 AND raw IS NOT X'ff' "
            "AND hex(names.id)||hex(entries.event)=upper('$id')",
          ) >
          0;
    });
    return spoiltIds.isEmpty ? null : 'a whole copy of $spoiltIds';
  }

  /// As in Held.saved, count people's deeds. Check automatic withdrawals
  /// separately, including when a note may have crossed a closing link.
  int saved(String chat) {
    final count = storeSql(
      dir,
      'SELECT count(*) FROM entries WHERE mark=0 AND chat='
      "(SELECT short FROM names WHERE hex(id)=upper('${world.idOf(chat)}'))",
    );
    return count - world.erases.leftovers(this, chat);
  }

  /// In the order in which they were made. The ID of a new channel is another
  /// in every run, and what is picked from here must be the same in each.
  List<String> get chats => {...world.chats, ...held.channels}.toList();

  /// The list of chats cannot be read or pressed behind a dialog.
  bool get covered => false;

  Map<String, Object?> shown() {
    final chats = store.state.core.chats;
    return {
      if (!covered)
        for (final c in chats)
          'chat ${c.id}': [
            // The name of a private chat stays as it is.
            for (final (i, part) in label(c.id).split(', ').indexed)
              if (i > 0 || !world.isPrivate(c.id)) part.replaceAll(unseen, ''),
          ],
      'chats': [for (final c in chats) c.id],
      'in use': store.state.activeChat,
      for (final c in chats)
        if (store.state.visible(c.id)) ...{
          'texts ${c.id}': texts(c.id),
          'page ${c.id}': page(c.id),
        },
      'box': box(),
      for (final c in world.chats)
        'other drafts $c': [
          for (final d in store.state.conv(c).otherDrafts) wellFormed(d.text),
        ],
      'dialog': dialog(),
      'asked twice': core.askedTwice,
      'saved': {for (final c in chats) c.id: saved(c.id)},
      'link': core.linked ? 'Online' : 'Offline',
      for (final f in world.features) ...f.shown(this),
    };
  }

  Map<String, Object?> expected() => {
    if (!covered)
      for (final c in chats)
        'chat $c': [
          if (!world.isPrivate(c)) held.name(c),
          if (this is Windowed && held.archived(c)) 'archived',
          // The row of a private chat says whether the other person is there.
          // Only two people here can meet in it.
          if (this is Windowed && world.isPrivate(c))
            world.linked && world.two ? 'online' : 'not connected',
          ?held.mark(c),
          if (held.level(c) == 'nothing') 'notifications off',
          if (held.unread(c).length case final n when n > 0) '$n unread',
        ],
    // The core lists the chats by their ID.
    'chats': [...chats]..sort((a, b) => world.idOf(a).compareTo(world.idOf(b))),
    'in use': chat,
    for (final c in held.onScreen)
      if (c != filmPane && c != samplePane) ...{
        'texts $c': held.page(c, now: world.now),
        'page $c': readable(c),
      },
    'box': held.box,
    for (final c in world.chats) 'other drafts $c': held.others(c),
    'dialog': world.features.map((f) => f.asked(held)).nonNulls.firstOrNull,
    'asked twice': const <Object?>[],
    'saved': {for (final c in chats) c: held.saved(c)},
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
        .where((r) => r.chat == state.activeChat)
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
  Future<void> called(String chat) async => store.dispatch(
    OpenMessage(chat, store.state.rowsOf(chat).lastOrNull?.id),
  );
  @override
  Future<void> type(String text) async {
    // Some keyboards hand over half an emoji. It counts as unreadable text.
    final half = text.replaceAll('\ufffd', '\ud83d');
    store.dispatch(
      DraftChanged(
        chat,
        half,
        half.length,
        half.length,
        edit: store.state.conv(chat).editing?.msg,
      ),
    );
  }

  @override
  Future<void> send({bool control = false}) async {
    if (store.state.dialog case final PostDialog question) {
      store.dispatch(ConfirmDelete(question));
    } else if (store.state.dialog == null) {
      store.dispatch(Submit(chat, nowMs: world.now));
    }
  }

  @override
  Future<void> leave() async => store.dispatch(const Escape());
  @override
  String? dialog() => switch (store.state.dialog) {
    null => null,
    final open =>
      world.features.map((f) => f.dialog(this)).nonNulls.firstOrNull ?? '$open',
  };
  @override
  String? title() => store.state.title?.text;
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
  String box() => wellFormed(store.state.conv(chat).box.text);
}

/// The app in a window, used by hand and read by eye.
class Windowed extends Device {
  Windowed(super.world, super.dir, super.person);
  @override
  bool get covered => held.asks || held.menu != null;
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
      size: size,
      key: world.now,
      // Every start of the app has an ID of its own.
      clientId: 'window-${world.now}',
      core: core,
      player: newPlayer(),
      clock: () => world.screenNow,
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

  Size get size => world.size;

  /// Some menus are a page of their own above the app, others belong to their
  /// button.
  @override
  String? menu() {
    Route<Object?>? top;
    tester.state<NavigatorState>(find.byType(Navigator).first).popUntil((page) {
      top = page;
      return true;
    });
    final focus = FocusManager.instance.primaryFocus?.context;
    if (focus != null && (MenuController.maybeOf(focus)?.isOpen ?? false)) {
      return menuWithKeyboard;
    }
    if (top is! PopupRoute) return null;
    return focus != null && ModalRoute.of(focus) == top
        ? menuWithKeyboard
        : 'a menu, and the keyboard is elsewhere';
  }

  /// The menu of a line or of a chat.
  Future<void> openMenu(Object of) async {
    if (of is! Deed) {
      await tester.tap(
        byId(ident('chat', of as String)),
        buttons: kSecondaryButton,
      );
      await tester.pumpAndSettle();
      return;
    }
    await tap(byId(ident('actions', chat, row(of).id)));
    expect(
      find.text('Edit message').evaluate().isNotEmpty,
      of.by == held.person && !held.archived(chat),
      reason: 'only the author can edit, and not in an archived channel',
    );
  }

  /// A click beside the dialog or the menu.
  @override
  Future<void> leave() async {
    await tester.tapAt(const Offset(5, 5));
    await tester.pumpAndSettle();
  }

  /// Quiet channels, as the empty ones, and archived ones stand in parts of
  /// the list that are closed at first.
  Future<void> expand() async {
    // A dialog can still wait for an answer to what is done already.
    if (covered || byId('dialog').evaluate().isNotEmpty) return;
    final s = store.state;
    if (s.quietChannels.isNotEmpty && !s.quietOpen) await tap(byId('quiet'));
    if (store.state.archivedChannels.isEmpty) return;
    if (!store.state.archivedOpen) await tap(byId('archived'));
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
  Future<void> cover() async {
    final routes = tester.state<NavigatorState>(find.byType(Navigator).first);
    unawaited(
      routes.push(
        MaterialPageRoute<void>(builder: (_) => const Text(coverWords)),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text(coverWords), findsOneWidget);
  }

  /// The desktop tells the window which chat it was.
  @override
  Future<void> called(String chat) async {
    await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
      'lalia/notify',
      const StandardMethodCodec().encodeMethodCall(MethodCall('opened', chat)),
      (_) {},
    );
    await tester.pumpAndSettle();
    expect(find.text(coverWords), findsNothing);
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
  String? title() => titleField.evaluate().isEmpty
      ? null
      : tester.widget<TextField>(titleField).controller!.text;
  Finder get titleField => find.descendant(
    of: byId('rename-channel'),
    matching: find.byType(TextField),
  );
  @override
  bool says(String words) => find.textContaining(words).evaluate().isNotEmpty;

  static final _time = RegExp(r'^\d\d?:\d\d( [AP]M)?$');
  static final _dayLine = RegExp(r'^(Today|Yesterday|[A-Z][a-z]+day), \d');

  @override
  List<String> page(String chat) {
    final log = find.descendant(
      of: pane(chat),
      matching: find.bySubtype<CustomScrollView>(),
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
        // Read by whoever posts files.
        if (id.startsWith('message-file:')) return;
        if (id.startsWith('msg:') || id.startsWith('gap:')) line = begin();
      } else if (widget is RichText) {
        // Each widget in a text is read at its place. Only a link and the end
        // of a spoiler, which is nothing to see, touch the words beside them.
        final inner = <String>[];
        e.visitChildren((child) {
          final words = <String>[];
          read(child, words);
          inner.add(words.join(' '));
        });
        var n = 0;
        final text = widget.text
            .toPlainText()
            .replaceAllMapped('\ufffc', (_) {
              final words = inner[n++];
              return words.isEmpty || words.startsWith('http')
                  ? words
                  : ' $words ';
            })
            .replaceAll(unseen, '')
            .trim();
        if (line == null && _dayLine.hasMatch(text)) line = begin();
        if (text.isNotEmpty && !_time.hasMatch(text)) line?.add(text);
        return;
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

/// One of the lines in the menu of [of], which may be open already.
Future<void> menuChoice(Windowed d, Object of, Finder line) async {
  if (d.held.menu == null) await d.openMenu(of);
  d.held.menu = null;
  await d.tap(line);
}
