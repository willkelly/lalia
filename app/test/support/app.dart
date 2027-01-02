import 'dart:ui' show SemanticsHitTestBehavior, Tristate;

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart'
    show RenderAbstractViewport, RenderParagraph;
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/player_device.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/calendar_time.dart';
import 'package:lalia/ui/film_view.dart' show FilmView;
import 'package:lalia/ui/hint.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/key_fence.dart';
import 'package:lalia/ui/klipy.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart';
import 'package:lalia/ui/store.dart';

import 'fonts.dart';

/// A grouped name can remain selectable in semantics without being painted.
bool unpainted(WidgetTester tester, Finder text) {
  expect(text, findsOneWidget);
  var child = tester.renderObject(text);
  for (var parent = child.parent; parent != null; parent = child.parent) {
    if (!parent.paintsChild(child)) return true;
    child = parent;
  }
  return false;
}

Future<bool> _unexpectedLaunch(Uri uri) async =>
    fail('Unexpected launch: $uri');

/// The app in a window of [size]. Defaults to the reference core with
/// the wireframe's directory unless given [chats] or another [core].
Future<Store> pumpApp(
  WidgetTester tester, {
  Size size = const Size(1280, 800),
  Object? key,
  Core? core,
  List<Chat>? chats,
  Future<bool> Function(Uri) launch = _unexpectedLaunch,
  Klipy? klipy,
  String clientId = 't',
  bool disposeAtEnd = true,
  bool passOn = false,
  int Function()? clock,
  int Function()? wallClock,
  CalendarOffset calendarOffset = deviceOffset,
  PlayerDevice? player,
}) async {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = size;
  addTearDown(tester.view.reset);
  // Every text field asks the platform what it can do with selected
  // text and what the clipboard holds.  A test's engine never answers,
  // and each question keeps what asked it, the first of them the field
  // and through it the whole window, for as long as the test runs: a
  // property that opens a window for each input runs out of memory.
  // Here the answer is that there is nothing.
  for (final channel in const [
    SystemChannels.processText,
    SystemChannels.platform,
  ]) {
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      channel,
      (_) async => null,
    );
  }
  // The test engine has no GTK runner to answer a preedit reset.
  final messenger = tester.binding.defaultBinaryMessenger;
  if (messenger.checkMockMessageHandler(keyFence.name, null)) {
    messenger.setMockDecodedMessageHandler(keyFence, (_) async => 'idle');
  }
  // Time stands still unless the test moves it, so that a playhead is
  // where the test put it.
  final store = Store(
    core ?? ReferenceCore(chats: chats),
    clientId: clientId,
    launch: launch,
    klipy: klipy ?? Klipy(''),
    clock: clock ?? () => 0,
    wallClock: wallClock ?? () => DateTime.now().millisecondsSinceEpoch,
    calendarOffset: calendarOffset,
    player: player,
  );
  if (disposeAtEnd) addTearDown(store.dispose);
  await tester.pumpWidget(
    LaliaApp(key: ValueKey(key), store: store, passOn: passOn),
  );
  await tester.pump();
  return store;
}

Finder byId(String identifier) => find.bySemanticsIdentifier(identifier);

/// Include the outer row: the action itself must have the whole name,
/// and neither the row nor a tooltip should announce the action again.
void expectButtonName(WidgetTester tester, Finder row, String name) {
  final spoken = <String>[];
  final actions = <String>[];
  final verb = name.split(' ').first;
  void visit(SemanticsNode node) {
    final data = node.getSemanticsData();
    if (data.hasAction(SemanticsAction.tap)) actions.add(data.label);
    for (final words in [data.label, data.hint, data.tooltip]) {
      if (words.contains(verb)) spoken.add(words);
    }
    node.visitChildren((child) {
      visit(child);
      return true;
    });
  }

  visit(tester.getSemantics(row));
  expect(actions, [name]);
  expect(spoken, [name]);
}

/// The visible words, including hints whose button already speaks them.
Finder byHint(Pattern words, {bool skipOffstage = true}) =>
    find.byWidgetPredicate(
      (w) =>
          w is Hint &&
          (words is RegExp ? words.hasMatch(w.words) : words == w.words),
      description: 'hint "$words"',
      skipOffstage: skipOffstage,
    );

/// [text], if the place where it begins is in sight and nothing covers it.
/// Just inside: rounding can put the corner itself beside the text, and at the
/// edge of a list it belongs to the row above.
Finder beginningOf(Finder text) =>
    text.hitTestable(at: const Alignment(-.99, -.99));

/// Finds a header command, opening the pane's menu if it didn't fit.
Future<Finder> headerAction(
  WidgetTester tester,
  String chat,
  String action,
) async {
  await tester.pumpAndSettle();
  final target = byId(ident(action, chat));
  if (target.evaluate().isEmpty) {
    await click(tester, byId(ident('pane-actions', chat)));
    await tester.pumpAndSettle();
  }
  return target;
}

/// The identifiers in the semantics tree as it stands, which is what
/// assistive technology and a browser see.  [byId] finds widgets, and
/// still finds one whose semantics an ancestor has excluded.  One entry
/// for each thing carrying an identifier, so a name used twice is twice
/// here.
List<String> exposedIds(WidgetTester tester) {
  final ids = <String>[];
  void visit(SemanticsNode node) {
    if (node.identifier.isNotEmpty) ids.add(node.identifier);
    node.visitChildren((child) {
      visit(child);
      return true;
    });
  }

  for (final view in tester.binding.renderViews) {
    final root = view.owner?.semanticsOwner?.rootSemanticsNode;
    if (root != null) visit(root);
  }
  return ids;
}

/// What the semantics tree offers to press but not to focus, by
/// identifier or else label.  In a browser, the engine moves the page's
/// focus by what the semantics tree says, and takes a click on such a
/// button as a press of it and nothing more: the composer loses the
/// page's focus while Flutter still believes it has the keyboard, and
/// the engine then drops what is typed there.
List<String> pressedWithoutFocus(WidgetTester tester) {
  final found = <String>[];
  void visit(SemanticsNode node) {
    final data = node.getSemanticsData();
    if (data.hasAction(SemanticsAction.tap) &&
        data.flagsCollection.isFocused == Tristate.none) {
      found.add(data.identifier.isNotEmpty ? data.identifier : data.label);
    }
    node.visitChildren((child) {
      visit(child);
      return true;
    });
  }

  for (final view in tester.binding.renderViews) {
    final root = view.owner?.semanticsOwner?.rootSemanticsNode;
    if (root != null) visit(root);
  }
  return found;
}

/// What takes a click in a browser and can neither take focus there nor
/// lets the click through, by identifier or else label.  The engine
/// gives every button its own element that takes the pointer, whether
/// or not the button is on, and a slider likewise: a click on one that
/// cannot take focus takes the page's focus from the composer, which
/// stops listening, while Flutter still believes it has the keyboard.
/// What is typed next is lost, and a click on the composer does not
/// mend it.  A button that is off must therefore let the click through
/// (`OffButton` in `lib/ui/sidebar.dart`).
List<String> clickedWithoutFocus(WidgetTester tester) {
  final found = <String>[];
  void visit(SemanticsNode node, String within) {
    final data = node.getSemanticsData();
    final name = data.identifier.isNotEmpty ? data.identifier : within;
    final takes =
        data.flagsCollection.isButton ||
        data.hasAction(SemanticsAction.tap) ||
        data.hasAction(SemanticsAction.increase) ||
        data.hasAction(SemanticsAction.decrease);
    if (takes &&
        data.flagsCollection.isFocused == Tristate.none &&
        data.hitTestBehavior != SemanticsHitTestBehavior.transparent) {
      found.add([name, data.label].where((part) => part.isNotEmpty).join(' '));
    }
    node.visitChildren((child) {
      visit(child, name);
      return true;
    });
  }

  for (final view in tester.binding.renderViews) {
    final root = view.owner?.semanticsOwner?.rootSemanticsNode;
    if (root != null) visit(root, '');
  }
  return found;
}

/// A click as a browser makes it with the semantics tree on: the page's
/// focus goes to what was clicked if the tree lets it take focus, and
/// Flutter is told; then the press itself.
Future<void> click(WidgetTester tester, Finder target) async {
  // What a dialog covers is in no semantics tree, and is no node.
  SemanticsNode? node;
  for (
    RenderObject? r = tester.renderObject(target);
    r != null && node == null;
    r = r.parent
  ) {
    node = r.debugSemantics;
  }
  while (node != null && node.isMergedIntoParent) {
    node = node.parent;
  }
  final owner = node?.owner;
  if (node != null &&
      owner != null &&
      node.getSemanticsData().hasAction(SemanticsAction.focus)) {
    owner.performAction(node.id, SemanticsAction.focus);
    await tester.pump();
  }
  await tester.tap(target, warnIfMissed: false);
  // A frame, the timer the shell waits for, and the frame it asks for.
  await tester.pump();
  await tester.pump(Duration.zero);
  await tester.pump();
}

/// How many things under what is named [id] the semantics tree offers
/// both to press and to focus.
int focusActions(WidgetTester tester, String id) {
  var found = 0;
  void visit(SemanticsNode node) {
    final data = node.getSemanticsData();
    if (data.hasAction(SemanticsAction.tap) &&
        data.hasAction(SemanticsAction.focus)) {
      found++;
    }
    node.visitChildren((child) {
      visit(child);
      return true;
    });
  }

  visit(tester.getSemantics(byId(id)));
  return found;
}

/// A [click] on the button that is named [id] by a node of its own
/// around it: a browser's click lands on the button, not on its name.
Future<void> clickButton(WidgetTester tester, String id) async {
  final button = find.descendant(of: byId(id), matching: find.byType(InkWell));
  await tester.ensureVisible(button);
  await tester.pump();
  expect(
    focusActions(tester, id),
    1,
    reason: '$id is not one thing to press and focus',
  );
  await click(tester, button);
}

Future<void> chooseAttachment(
  WidgetTester tester,
  String chat,
  String option,
) async {
  await tester.tap(byId('attach:$chat'));
  await tester.pumpAndSettle();
  await tester.tap(find.text(option));
  await tester.pumpAndSettle();
}

/// Whether the keyboard is in [chat]'s composer.
bool typingGoesTo(WidgetTester tester, String chat) => tester
    .widgetList<TextField>(composer(chat))
    .any((field) => field.focusNode!.hasPrimaryFocus);

/// A chat has a field only while the composer is addressed to it.
Finder composer(String chat) => find.descendant(
  of: byId(ident('compose', chat)),
  matching: find.byType(TextField),
);

/// Presses [key] with the given modifiers held.
Future<void> chord(
  WidgetTester tester,
  LogicalKeyboardKey key, {
  bool alt = false,
  bool control = false,
  bool shift = false,
}) async {
  final held = [
    if (alt) LogicalKeyboardKey.altLeft,
    if (control) LogicalKeyboardKey.controlLeft,
    if (shift) LogicalKeyboardKey.shiftLeft,
  ];
  for (final k in held) {
    await tester.sendKeyDownEvent(k);
  }
  await tester.sendKeyEvent(key);
  for (final k in held.reversed) {
    await tester.sendKeyUpEvent(k);
  }
  await tester.pump();
}

/// Presses Alt and [key], with Shift when [shift].
Future<void> alt(
  WidgetTester tester,
  LogicalKeyboardKey key, {
  bool shift = false,
}) async {
  await chord(tester, key, alt: true, shift: shift);
  // The frame after may report a focus or a size.
  await tester.pump();
}

/// Shift-clicks the sidebar row of [chat]: opens it beside.
Future<void> openBeside(WidgetTester tester, String chat) async {
  await tester.ensureVisible(byId(ident('chat', chat)));
  await tester.pump();
  await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
  await tester.tap(byId(ident('chat', chat)));
  await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
  await tester.pump();
  await tester.pump();
}

/// The pane of [chat].
Finder pane(String chat) => find.byKey(ValueKey(ident('pane', chat)));

/// The items whose composer has the keyboard.
List<String> typingIn(WidgetTester tester) => [
  for (final p in tester.widgetList<PaneView>(find.byType(PaneView)))
    if (p.focusNode.hasFocus) p.chat,
];

/// What the widgets show must be what the model says.
void checkScreen(WidgetTester tester, UiState s, String why) {
  expect(tester.takeException(), isNull, reason: why);
  // A browser would ask a font server for anything else.
  expect(undrawable(tester), isEmpty, reason: why);
  final visible = [for (final item in s.visibleItems) item.chat];
  final ids = exposedIds(tester);
  // Every name means one thing.
  expect(ids.toSet().length, ids.length, reason: 'shared names $ids: $why');
  // What a dialog, popup menu or the drawer covers is not offered to assistive
  // technology, nor to a browser driving the page.
  final covered =
      s.dialog != null ||
      s.drawerOpen ||
      ModalRoute.of(tester.element(find.byType(Shell)))?.isCurrent == false;
  // All visible panes, but only the active chat's address, field, send
  // button and reply target.
  final address = s.activeChat;
  for (final kind in ['pane', 'destination', 'compose', 'send', 'quote']) {
    expect(
      [
        for (final id in ids)
          if (id.startsWith('$kind:')) id,
      ],
      unorderedEquals([
        if (!covered)
          if (kind == 'pane')
            for (final chat in visible) ident(kind, chat)
          else if (address != null &&
              (kind != 'quote' || s.conv(address).quote != null))
            ident(kind, address),
      ]),
      reason: '$kind: $why',
    );
  }
  expect(
    [
      for (final p in tester.widgetList<PaneView>(find.byType(PaneView)))
        p.chat,
    ],
    visible,
    reason: why,
  );
  // Columns stand side by side in the model's order and the items of a
  // stack one above the other, none over another.
  final rects = {for (final chat in visible) chat: tester.getRect(pane(chat))};
  Rect? last;
  for (final column in s.visibleColumns) {
    Rect? above;
    for (final item in column.items) {
      final r = rects[item.chat];
      if (r == null) continue;
      if (above != null) {
        expect(r.top, greaterThanOrEqualTo(above.bottom), reason: why);
        expect(r.left, above.left, reason: why);
      } else if (last != null) {
        expect(r.left, greaterThanOrEqualTo(last.right), reason: why);
      }
      above = r;
    }
    last = above ?? last;
  }
  // Excluding the old fields from semantics would still leave them in
  // the window. There is just one composer, outside every pane.
  final composers = find.byType(Composer, skipOffstage: false);
  expect(
    [for (final c in tester.widgetList<Composer>(composers)) c.chat],
    [?address],
    reason: 'composer: $why',
  );
  expect(
    find.ancestor(of: composers, matching: find.byType(PaneView)),
    findsNothing,
    reason: 'composer inside a pane: $why',
  );
  if (address != null) {
    final bar = tester.getRect(composers);
    final strip = rects.values.reduce((a, b) => a.expandToInclude(b));
    expect(bar.left, moreOrLessEquals(strip.left), reason: why);
    expect(bar.right, moreOrLessEquals(strip.right), reason: why);
    expect(bar.top, greaterThanOrEqualTo(strip.bottom - 0.01), reason: why);
    // A field mounted behind the drawer has never had a semantics node.
    // Check its actual controller and focus even while it is excluded.
    final input = covered
        ? find.descendant(of: composers, matching: find.byType(TextField))
        : composer(address);
    expect(input, findsOneWidget, reason: why);
    final field = tester.widget<TextField>(input);
    expect(
      field.focusNode!.hasPrimaryFocus,
      !covered && s.finding == null,
      reason: '$address: $why',
    );
    final value = field.controller!.value;
    final conv = s.conv(address);
    expect(value.text, conv.draft, reason: '$address: $why');
    expect(
      (value.selection.baseOffset, value.selection.extentOffset),
      (conv.selBase, conv.selExtent),
      reason: 'selection in $address: $why',
    );
  }
  expect(
    byId('dialog').evaluate().isNotEmpty,
    s.dialog != null,
    reason: 'dialog: $why',
  );
  // Search owns the keyboard in place of the composer.
  if (s.finding case final search? when !covered) {
    final input = find.descendant(
      of: pane(search.chat),
      matching: find.byType(TextField),
    );
    expect(
      tester.widget<TextField>(input).focusNode!.hasFocus,
      isTrue,
      reason: why,
    );
  }
  expect(typingIn(tester), [
    if (!covered && s.finding == null) ?s.activeChat,
  ], reason: 'focus: $why');
  // The title bar only names spaces the person has named.
  if (s.activeChat != null) {
    if (s.activeSpace.name case final name?) {
      expect(
        find.descendant(of: byId('space'), matching: find.text(name)),
        findsOneWidget,
        reason: why,
      );
    } else {
      expect(byId('space'), findsNothing, reason: why);
    }
  }
  expect(
    [
      for (final id in ids)
        if (id.startsWith('activity:')) id,
    ],
    [
      if (!covered)
        for (final chat in s.activity) ident('activity', chat),
    ],
    reason: 'activity: $why',
  );
}

/// The text [text] drawn inside whatever carries [identifier].
Finder textIn(String identifier, String text) =>
    find.descendant(of: byId(identifier), matching: find.text(text));

/// Scrolls a log to its first row. How far away that is, is a guess until
/// it has been laid out.
Future<ScrollPosition> toFirstRow(WidgetTester tester, Finder log) async {
  final scroll = Scrollable.of(
    tester.element(
      find.descendant(of: log, matching: find.bySubtype<SliverList>()).first,
    ),
  ).position;
  for (var at = double.nan; at != scroll.pixels;) {
    at = scroll.pixels;
    scroll.jumpTo(scroll.minScrollExtent);
    await tester.pumpAndSettle();
  }
  return scroll;
}

/// A message from someone else arriving in [chat].
void say(
  Store store,
  String chat,
  String id,
  String text, {
  String author = 'mira',
  String? reply,
}) => store.dispatch(
  Inject(
    Command.incoming(
      chat: chat,
      id: id,
      author: author,
      text: text,
      reply: reply,
      ts: 1,
    ),
  ),
);

/// What a reaction covers: a written letter or another reaction, of its own
/// message or of any other on the screen.
List<String> coveredByReactions(WidgetTester tester) {
  final chips = <(String, Rect)>[];
  final letters = <(String, Rect)>[];
  void read(Element e) {
    final widget = e.widget;
    // The button to the newest line lies over the lines, and over what is on
    // them. It is there only while the reader is away from the end, and going
    // there removes it. Nothing else that floats may be left out unless it goes
    // away as easily.
    if (widget is Semantics &&
        (widget.properties.identifier ?? '').startsWith('latest:')) {
      return;
    }
    if (widget is Semantics &&
        (widget.properties.identifier ?? '').startsWith('reaction:')) {
      chips.add((
        widget.properties.identifier!,
        _seen(e.renderObject!, _onScreen(e)),
      ));
      return;
    }
    if (e.renderObject case final RenderParagraph p when widget is RichText) {
      final text = widget.text.toPlainText();
      // A blank is no letter: one before a word that wraps stays alone on
      // the line above it, where nobody sees it.
      for (final word in RegExp(r'\S+').allMatches(text)) {
        for (final box in p.getBoxesForSelection(
          TextSelection(baseOffset: word.start, extentOffset: word.end),
        )) {
          final rect = MatrixUtils.transformRect(
            p.getTransformTo(null),
            box.toRect(),
          );
          // The place of a widget in the text is a box too, not a letter.
          if (!_places(p, rect)) letters.add((text, _seen(p, rect)));
        }
      }
    }
    e.visitChildren(read);
  }

  // All that the chat shows: dates, the line above new messages, the box too.
  for (final e in find.byType(PaneView).evaluate()) {
    e.visitChildren(read);
  }
  return [
    for (final (i, (chip, rect)) in chips.indexed)
      for (final (what, other) in [...letters, ...chips.skip(i + 1)])
        if (rect.intersect(other) case final both
            when both.width > .5 && both.height > .5)
          '$chip covers "$what" by $both',
  ];
}

/// The part of [rect] that the list around it does not cut off.
Rect _seen(RenderObject of, Rect rect) {
  final view = RenderAbstractViewport.maybeOf(of);
  if (view == null) return rect;
  final cut = MatrixUtils.transformRect(
    view.getTransformTo(null),
    Offset.zero & (view as RenderBox).size,
  );
  return rect.intersect(cut);
}

Rect _onScreen(Element e) {
  final box = e.renderObject! as RenderBox;
  return MatrixUtils.transformRect(
    box.getTransformTo(null),
    Offset.zero & box.size,
  );
}

// Whether a widget within the text of [p] stands at [rect].
bool _places(RenderParagraph p, Rect rect) {
  var found = false;
  p.visitChildren((child) {
    final box = child as RenderBox;
    final at = MatrixUtils.transformRect(
      box.getTransformTo(null),
      Offset.zero & box.size,
    );
    found = found || (at.center - rect.center).distance < 1;
  });
  return found;
}

/// The panes show all that the store knows: to build each of them again
/// changes nothing. A change tells only the panes that it touches. They are
/// built again with the [State] that they have, not from scratch: what a State
/// itself holds on to is not found here.
Future<void> checkPanesCurrent(
  WidgetTester tester,
  Store store,
  String why,
) async {
  // A film goes on by itself, and its player says how far it is.
  bool showsFilm(Element pane) => find
      .descendant(
        of: find.byElementPredicate((e) => e == pane),
        matching: find.byType(FilmView),
      )
      .evaluate()
      .isNotEmpty;
  List<List<String>> drawn() => [
    for (final pane in find.byType(PaneView).evaluate())
      pane.renderObject!
          .toStringDeep(minLevel: DiagnosticLevel.info, wrapWidth: 1 << 20)
          // Each build has its own objects, and the boundaries count them.
          // What lies outside the window waits to be painted, which says
          // nothing about what it shows.
          .replaceAll(
            RegExp(
              '#[0-9a-f]{5}| NEEDS-PAINT|(metrics|diagnosis): .*'
              '${showsFilm(pane) ? '|[0-9]+(:[0-9]{2})+' : ''}',
            ),
            '',
          )
          .split('\n'),
  ];
  await tester.pump();
  final before = drawn();
  store.dayChanged();
  await tester.pump();
  final after = drawn();
  expect(
    [
      for (final (i, pane) in before.indexed)
        for (final (j, line) in pane.indexed)
          if (after.elementAtOrNull(i)?.elementAtOrNull(j) != line)
            (line, after.elementAtOrNull(i)?.elementAtOrNull(j)),
    ].take(8),
    isEmpty,
    reason: 'a pane was left as it was\n$why',
  );
}
