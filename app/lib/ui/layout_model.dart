part of 'model.dart';

/// One open conversation with its visit history: what a pane is.
class LayoutItem {
  LayoutItem(String chat) : visits = [chat], cursor = 0, number = ++_last;
  LayoutItem._(this.visits, this.cursor, this.last, this.weight, this.number);
  static int _last = 0;

  /// The place on the screen that this item is, whatever it shows and wherever
  /// it is moved. Copies keep it, and who replaces the item takes it over. It is
  /// never saved.
  int number;

  /// The conversations shown in this item, oldest first.
  final List<String> visits;

  /// The position of the current conversation in [visits].
  int cursor;

  /// The conversation this item showed before the current one.
  String? last;

  /// This item's share of its column's height, against the weights of
  /// the items stacked with it.  Equal weights split the column evenly.
  int weight = 1;

  /// Zero is current-chat. A numbered place keeps its explicit choice
  /// when the person visits another chat through the sidebar.
  int? slot;

  // A missing chat has no live pane, name or visit history. Only its
  // device-local choice survives until the directory can resolve it.
  String? _waiting;
  String? get _choice => chat.startsWith('choose:') ? _waiting : chat;

  String get chat => visits[cursor];

  void visit(String id) {
    if (id == chat) return;
    last = chat;
    visits.removeRange(cursor + 1, visits.length);
    visits.add(id);
    cursor += 1;
  }

  LayoutItem copy() => LayoutItem._([...visits], cursor, last, weight, number)
    ..slot = slot
    .._waiting = _waiting;

  Map<String, Object?> toJson() => {
    'visits': visits,
    'slot': ?slot,
    'cursor': cursor,
    'last': last,
    'weight': weight,
  };
}

/// What an item shows under a key of its own if it is no conversation.  Only
/// [UiState.page] and [PaneView] tell the kinds apart, by what stands before
/// the first colon of the key: nothing else in the layout knows them.
/// [stays] is whether it comes back after a restart.
typedef PanePage = ({String name, String kind, bool stays});

/// The width to use when this column has focus. Automatic shares the
/// available space evenly; a narrow screen always shows one whole pane.
enum ColumnWidth { automatic, half, wide, full }

/// A column of the strip: one to [maxStack] items, one above the other.
class Col {
  Col(LayoutItem item) : items = [item];
  Col._(this.items, this.focus);

  final List<LayoutItem> items;
  ColumnWidth width = ColumnWidth.automatic;

  /// The position in [items] of the item that has, or last had, focus.
  int focus = 0;

  LayoutItem get item => items[focus];

  Col copy() => Col._([for (final i in items) i.copy()], focus)..width = width;

  Map<String, Object?> toJson() => {
    'items': [for (final i in items) i.toJson()],
    if (width != ColumnWidth.automatic) 'width': width.name,
    'focus': focus,
  };
}

/// A row of the window with its own strip of columns (N03).
class Space {
  Space();
  Space._(this.name, this.columns, this.focus, this.first);

  /// The optional name chosen in Overview.
  String? name;
  SharedLayout? layout;
  List<Col> columns = [];

  /// The position in [columns] of the column that has, or last had,
  /// focus.
  int focus = 0;

  /// The leftmost column on screen: how far the strip is scrolled.
  int first = 0;

  /// The focused column, or null in an empty space.
  Col? get column => columns.isEmpty ? null : columns[focus];

  int capacity(int fit) => switch (column?.width) {
    ColumnWidth.full => 1,
    ColumnWidth.half || ColumnWidth.wide => min(fit, 2),
    _ => fit,
  };

  List<Col> columnsFor(int fit) {
    final count = capacity(fit);
    final start = _first(this, count);
    return columns.sublist(start, min(columns.length, start + count));
  }

  Space copy() =>
      Space._(name, [for (final c in columns) c.copy()], focus, first)
        ..layout = layout;

  Map<String, Object?> toJson() => {
    'name': name,
    'layout': ?layout?.encoded,
    'columns': [for (final c in columns) c.toJson()],
    'focus': focus,
    'first': first,
  };
}

/// Where a conversation is open: positions in [UiState.spaces],
/// [Space.columns] and [Col.items].
typedef Place = ({int space, int column, int item});

extension RestartPanes on UiState {
  /// Whether the core has still to say if [pane] can be shown.
  bool mayComeBack(String pane) =>
      isDiscord(pane) && core.discordPreparing ||
      isDirect(pane) && core.checkingBlocks ||
      isFilesPane(pane) && files.isOn && !files.told.known;

  String? get initialPane {
    final layout = core.paneLayout;
    if (layout == null) return null;
    if (comesBack(layout.focus)) return layout.focus;
    return layout.panes.map((p) => p.chat).where(comesBack).firstOrNull;
  }

  PaneLayout? checkpointPanes(Map<String, PaneAnchor> anchors) {
    if (coreStopped != null ||
        core.layoutDatabase == null ||
        _restoring != null) {
      return null;
    }
    final kept = _kept;
    final columns = kept.spaces[kept.space].columnsFor(kept.fit);
    final positions = trial?._original.positions;
    PaneAnchor? anchor(String id) {
      if (positions != null) {
        final here = positions[id];
        return here != null && !here.end ? here.anchor : null;
      }
      return conv(id).atEnd ? null : anchors[id] ?? conv(id).restoreAnchor;
    }

    final panes = <SavedPane>[], saved = <String>{};
    var column = 0;
    for (final col in columns) {
      final visible = kept.fit == 1 || heights(col, kept.lines) == null
          ? [col.item]
          : col.items;
      final items = visible
          .where((i) => comesBack(i.chat) && saved.add(_savedPane(i.chat)))
          .toList();
      if (items.isEmpty) continue;
      final selected = items.contains(col.item) ? col.item : items.first;
      for (final item in items) {
        final chat = item.chat;
        panes.add((
          chat: _savedPane(chat),
          column: column,
          weight: item.weight,
          selected: item == selected,
          anchor: anchor(chat),
        ));
      }
      column++;
    }
    if (panes.isEmpty || panes.length > 32) return null;
    final active = keptChat == null ? null : _savedPane(keptChat!);
    return PaneLayout(
      active != null && panes.any((p) => p.chat == active)
          ? active
          : panes.firstWhere((p) => p.selected).chat,
      panes,
    );
  }
}

void _restorePanes(UiState s, {String? keepFocus}) {
  final layout = s.core.paneLayout;
  final focus = keepFocus != null && s.comesBack(keepFocus)
      ? keepFocus
      : s.initialPane;
  if (layout == null || focus == null) return;
  final strip = Space();
  int? previous;
  final waiting = <String>{};
  for (final pane in layout.panes) {
    if (!s.comesBack(pane.chat)) {
      if (s.mayComeBack(pane.chat)) waiting.add(pane.chat);
      continue;
    }
    final item = LayoutItem(pane.chat)..weight = pane.weight;
    if (previous != pane.column) {
      strip.columns.add(Col(item));
      previous = pane.column;
    } else {
      strip.columns.last.items.add(item);
    }
    final col = strip.columns.last;
    if (pane.selected) col.focus = col.items.length - 1;
    if (!s.isOpen(pane.chat)) {
      final conv = s.conv(pane.chat);
      if (pane.anchor != null) {
        conv
          ..atEnd = false
          ..restoreAnchor = pane.anchor;
      } else if (!s.isDiscord(pane.chat)) {
        final rows = s.rowsOf(pane.chat);
        final last = rows.lastIndexWhere(
          (r) => r.alreadyDisplayed && r.eventId != null,
        );
        if (last >= 0 && last + 1 < rows.length) {
          final newer = rows
              .skip(last + 1)
              .where((r) => r.gap == null && !r.outgoing);
          conv
            ..atEnd = false
            ..catchUp = rows[last].eventId;
          if (!s.core.opensWindows) {
            conv.unread = max(conv.unread, newer.length);
          }
        }
      }
    }
  }
  final before = s.items.toList();
  s.spaces = [strip];
  s.space = 0;
  _keepNumbers(s, before);
  _focus(s, focus);
  s._restoring = waiting.isEmpty
      ? null
      : (waiting: waiting, keepFocus: keepFocus);
}

/// Other items take the place of those [before]. What was open stays itself.
void _keepNumbers(UiState s, List<LayoutItem> before) {
  final numbers = {for (final item in before) item.chat: item.number};
  for (final item in s.items) {
    item.number = numbers[item.chat] ?? ++LayoutItem._last;
  }
}

void _rememberDirect(UiState s, String id) {
  if (s.isDirect(id) &&
      !s.convs.containsKey(id) &&
      s.canMessage(id.substring(1))) {
    s.convs[id] = Conv();
    s.numberChats();
  }
}

void _select(UiState s, String id, {required bool beside}) {
  _rememberDirect(s, id);
  if (!s.known(id)) return;
  s.drawerOpen = false;
  // Open anywhere, in any space: go there.  Otherwise it opens here.
  if (_focus(s, id)) return;
  final sp = s.activeSpace;
  // Pages cannot take over a slot. A normal click still goes to the page,
  // including on a phone where the neighbouring column is off screen.
  final visitPage = !beside && sp.layout != null && s.page(id) != null;
  if (visitPage) beside = true;
  if (beside &&
      s.spaces.any((space) => space.layout != null) &&
      s.spaces.fold<int>(0, (n, space) => n + space.placeCount) >= _maxPlaces) {
    s.lastError = _noRoom.message;
    return;
  }
  if (!beside && sp.layout != null && s.layoutChat(id)) {
    final current = sp.currentSlot;
    if (current != null) {
      _focus(s, current.chat);
      if (current.chat.startsWith('choose:')) {
        current._waiting = null;
        current.visits[current.cursor] = id;
      } else {
        current.visit(id);
      }
      return;
    }
  }
  final item = s.activeItem;
  if (item == null) {
    sp.columns.add(Col(LayoutItem(id)));
  } else if (!beside) {
    item.visit(id);
  } else {
    sp.columns.insert(sp.focus + 1, Col(LayoutItem(id)));
    if (sp.column!.width == ColumnWidth.full) {
      sp.column!.width = ColumnWidth.half;
    }
    // What was just opened is shown, beside the column it was opened
    // from, wherever a strip of two or more had been scrolled to.
    sp.first = max(sp.first, sp.focus + 2 - sp.capacity(s.fit));
    if (visitPage) _focus(s, id);
  }
}

/// Shows [page] right of the active item, which keeps the keyboard where both
/// are on the screen.
void _showPage(UiState s, String page) {
  if (s.visible(page)) return;
  _select(s, page, beside: true);
  if (s.narrow) _focus(s, page);
}

/// Closes the item that shows [id].  The last one stays, or gives its place to
/// a conversation if it shows a page.
void _close(UiState s, String id) {
  final at = s.place(id);
  if (at == null) return;
  final column = s.spaces[at.space].columns[at.column];
  final item = column.items[at.item];
  if (item.slot == 0) {
    column.items[at.item] = s._vacant(0)
      ..weight = item.weight
      ..number = item.number;
    return;
  }
  if (s.items.length > 1) {
    _takeItem(s, at);
  } else if (s.page(id) != null) {
    final item = s.activeItem!;
    final chat = item.visits.lastWhere(
      (each) => s.chat(each) != null,
      orElse: () => s.sidebarOrder.firstOrNull?.id ?? id,
    );
    chat == id ? _takeItem(s, at) : item.visit(chat);
  }
}

/// Makes the item showing [id] the active one, switching space if it is
/// in another.  False when [id] is not open.
bool _focus(UiState s, String id) {
  final at = s.place(id);
  if (at == null) return false;
  s.space = at.space;
  final sp = s.spaces[at.space]..focus = at.column;
  sp.columns[at.column].focus = at.item;
  return true;
}

/// Removes `list[i]` and returns where a focus at [focus] points
/// afterwards: at what it pointed at before, and from the removed
/// element at the one before it, or after it when it was the first.
int _without<T>(List<T> list, int i, int focus) {
  list.removeAt(i);
  return focus > i || (focus == i && i > 0) ? focus - 1 : focus;
}

Col _takeColumn(Space sp, int i) {
  final column = sp.columns[i];
  sp.focus = _without(sp.columns, i, sp.focus);
  return column;
}

/// Takes the item at [at] out of its column.  The items left behind
/// fill the column, and a column left empty goes.
LayoutItem _takeItem(UiState s, Place at) {
  final sp = s.spaces[at.space];
  final column = sp.columns[at.column];
  final item = column.items[at.item]..weight = 1;
  column.focus = _without(column.items, at.item, column.focus);
  if (column.items.isEmpty) _takeColumn(sp, at.column);
  if (column.items.length == 1) column.items.single.weight = 1;
  return item;
}

/// Moves the items of the column holding [chat] under those of the
/// column holding [under], top first, for as long as that one has room,
/// and splits its height evenly.  The active item stays the active one.
void _stack(UiState s, String chat, String under) {
  final a = s.place(chat);
  final b = s.place(under);
  if (a == null || b == null) return;
  final from = s.spaces[a.space].columns[a.column];
  final onto = s.spaces[b.space].columns[b.column];
  if (from == onto || onto.items.length == maxStack) return;
  if (a.space != b.space && !_canLeaveSpace(s, a)) return;
  final active = s.activeChat;
  final origin = s.spaces[a.space];
  while (onto.items.length < maxStack && from.items.isNotEmpty) {
    final item = _takeItem(s, s.place(from.items.first.chat)!);
    if (a.space != b.space) item.slot = null;
    onto.items.add(item);
  }
  if (a.space != b.space) _keepCurrent(s, origin, a.column);
  for (final item in onto.items) {
    item.weight = 1;
  }
  if (active != null) _focus(s, active);
}

/// Moves the column holding [chat] to the space at [to], to the right
/// of that space's focused column.  The active item stays the active
/// one, so a column that holds it takes the window along.
void _moveColumn(UiState s, String chat, int to) {
  final at = s.place(chat);
  if (at == null || !s.moveTargets(chat).contains(to)) return;
  final from = s.spaces[at.space];
  final onto = s.spaces[to];
  final active = s.activeChat;
  final column = _takeColumn(from, at.column);
  for (final item in column.items) {
    item.slot = null;
  }
  onto.columns.insert(onto.columns.isEmpty ? 0 : onto.focus + 1, column);
  _keepCurrent(s, from, at.column);
  if (active != null) _focus(s, active);
}

/// Restores what every layout change must leave true: one empty space
/// waits at the bottom and no other space is empty, the space on screen
/// has an item if any has, and every strip shows its focused column.
void _settle(UiState s) {
  _settleLayouts(s);
  for (var i = s.spaces.length - 1; i >= 0; i--) {
    if (s.spaces[i].columns.isEmpty) {
      s.space = _without(s.spaces, i, s.space);
    }
  }
  s.spaces.add(Space());
  for (final sp in s.spaces) {
    sp.first = _first(sp, sp.capacity(s.fit));
  }
}

bool _openElsewhere(UiState s, String id) => id != s.activeChat && s.isOpen(id);

void _navigate(UiState s, Nav nav) {
  final item = s.activeItem;
  if (item == null) return;
  final unread = nav == Nav.nextUnread;
  final order = [for (final c in unread ? s.sidebarOrder : s.shownOrder) c.id];
  final at = order.indexOf(item.chat);
  switch (nav) {
    case Nav.previousChannel || Nav.nextChannel:
      final dir = nav == Nav.nextChannel ? 1 : -1;
      for (var k = 1; k < order.length; k++) {
        final id = order[(at + dir * k) % order.length];
        if (!_openElsewhere(s, id)) {
          _select(s, id, beside: false);
          return;
        }
      }
    case Nav.nextUnread:
      for (var k = 1; k < order.length; k++) {
        final id = order[(at + k) % order.length];
        if (s.conv(id).unread > 0) {
          _select(s, id, beside: false);
          return;
        }
      }
    case Nav.lastBuffer:
      final last = item.last;
      if (last != null && s.known(last) && !_openElsewhere(s, last)) {
        _select(s, last, beside: false);
      }
    case Nav.back || Nav.forward:
      final dir = nav == Nav.forward ? 1 : -1;
      for (
        var j = item.cursor + dir;
        j >= 0 && j < item.visits.length;
        j += dir
      ) {
        final id = item.visits[j];
        if (item.slot != null && !s.listed(id)) continue;
        if (id != item.chat && s.known(id) && !_openElsewhere(s, id)) {
          item.last = item.chat;
          item.cursor = j;
          s.drawerOpen = false;
          return;
        }
      }
  }
}

sealed class LayoutEvent extends UiEvent {
  const LayoutEvent();
}

class RestorePanes extends LayoutEvent {
  const RestorePanes();
}

/// A sidebar row, a number shortcut or a picker result was chosen.
class SelectChat extends LayoutEvent {
  const SelectChat(this.chat, {this.beside = false});
  final String chat;
  final bool beside;
}

class GoToNumber extends LayoutEvent {
  const GoToNumber(this.number, {this.beside = false});
  final int number;
  final bool beside;
}

/// The item showing [chat] was clicked: it becomes the active one.
class FocusItem extends LayoutEvent {
  const FocusItem(this.chat);
  final String chat;
}

/// Closes the item showing [chat].  The last item in the window stays, unless
/// it shows a page: then a conversation comes in its place.
class CloseItem extends LayoutEvent {
  const CloseItem(this.chat);
  final String chat;
}

/// Alt+Up (-1) or Alt+Down (1): focus moves within the focused column.
class FocusInStack extends LayoutEvent {
  const FocusInStack(this.delta);
  final int delta;
}

/// Alt+Left (-1) or Alt+Right (1): focus moves to the neighbouring
/// column, and the strip scrolls only as far as shows it.
class FocusColumn extends LayoutEvent {
  const FocusColumn(this.delta);
  final int delta;
}

/// Brings [page] to the screen.  Somebody who [asked] for it finds it the
/// active one with nothing over it, as after a click on a notification; else
/// what has the keyboard keeps it, if both fit.
class ShowPage extends LayoutEvent {
  const ShowPage(this.page, {this.asked = true});
  final String page;
  final bool asked;
}

class CycleWidth extends LayoutEvent {
  const CycleWidth(this.chat);
  final String chat;
}

/// Drop a column at the position of another in the same Overview row.
class ReorderColumn extends LayoutEvent {
  const ReorderColumn(this.chat, this.target);
  final String chat;
  final String target;
}

/// The strip of the space on screen was scrolled [columns] columns to
/// the right, or to the left when negative.  Focus moves only as far as
/// keeps it on screen.
class ScrollStrip extends LayoutEvent {
  const ScrollStrip(this.columns);
  final int columns;
}

/// Alt+[: the column to the right joins the focused one, below it.
class Consume extends LayoutEvent {
  const Consume();
}

/// The column holding [chat] was dropped on the lower edge of the one
/// holding [under].
class StackColumn extends LayoutEvent {
  const StackColumn(this.chat, {required this.under});
  final String chat;
  final String under;
}

/// Alt+]: the focused item leaves its stack for a column of its own.
class Expel extends LayoutEvent {
  const Expel();
}

/// Moves a divider of a stack down by [lines] lines, or up when
/// negative: the one below the item showing [above] when it was dragged,
/// and the focused item's own (Alt+Shift+Up or Down) when [above] is
/// null, which is the one below it, or above it for the lowest item.
class MoveDivider extends LayoutEvent {
  const MoveDivider(this.lines, {this.above});
  final int lines;
  final String? above;
}

/// Alt+Page Up (-1) or Alt+Page Down (1): shows the adjacent space.
class SwitchSpace extends LayoutEvent {
  const SwitchSpace(this.delta);
  final int delta;
}

/// Alt+Shift+Page Up (-1) or Alt+Shift+Page Down (1): the focused column
/// moves to the adjacent space, and focus with it.
class MoveColumn extends LayoutEvent {
  const MoveColumn(this.delta);
  final int delta;
}

/// The column holding [chat] was dragged to the space at [space] in
/// Overview.
class DragColumn extends LayoutEvent {
  const DragColumn(this.chat, this.space);
  final String chat;
  final int space;
}

/// Names the space at [space]; clearing it restores the summary.
class RenameSpace extends LayoutEvent {
  const RenameSpace(this.space, this.name);
  final int space;
  final String name;
}

void _layoutEvent(UiState s, LayoutEvent event) {
  switch (event) {
    case VisitFilePost(:final row):
      if (s.dialog == null &&
          !s.drawerOpen &&
          s.coreStopped == null &&
          s.activeSpace.currentSlot?.chat == row.chat &&
          s.layoutChat(row.chat) &&
          !s.loading(row.chat) &&
          row.gap == null &&
          row.files.isNotEmpty &&
          s.row(row.chat, row.id) == row &&
          s._openResult(row, beside: false)) {
        // Unlike a search or mention there is no result bar to tell the
        // log which already-loaded row to scroll to.
        s.conv(row.chat).jump = s.positionOf(row);
      }
    case RestoreWindow():
      event.window._restore(s);
    case FillSlot():
      if (s.dialog != null ||
          !s.layoutChat(event.chat) ||
          s.isOpen(event.chat)) {
        return;
      }
      final at = s.place(event.empty);
      if (at == null ||
          at.space != s.space ||
          !event.empty.startsWith('choose:')) {
        return;
      }
      final item = s.activeSpace.columns[at.column].items[at.item];
      if (item.slot == null) return;
      item._waiting = null;
      item.visits[item.cursor] = event.chat;
      _focus(s, event.chat);
    case UseLayout():
      _useLayout(s, event);
    case EndLayoutTrial():
      _endTrial(s, event.trial, keep: event.keep);
    case UndoLayout():
      _undoLayout(s);
    case ResetLayout():
      _resetLayout(s, event.anchors);
    case RestorePanes():
      if (s.activeItem == null && s.dialog == null) _restorePanes(s);
    case SelectChat(:final chat, :final beside):
      _select(s, chat, beside: beside);
    case GoToNumber(:final number, :final beside):
      if (s.dialog != null) return;
      for (final e in s.numbers.entries) {
        if (e.value == number) _select(s, e.key, beside: beside);
      }
    case FocusInStack() ||
            FocusColumn() ||
            Consume() ||
            Expel() ||
            SwitchSpace() ||
            MoveColumn() ||
            MoveDivider(above: null)
        when s.dialog != null:
      // A dialog has the keyboard.
      return;
    case FocusItem(:final chat):
      _focus(s, chat);
    case CloseItem(:final chat):
      _close(s, chat);
    case FocusInStack(:final delta):
      final column = s.activeSpace.column;
      if (column == null) return;
      final to = column.focus + delta;
      if (to >= 0 && to < column.items.length) column.focus = to;
    case FocusColumn(:final delta):
      final sp = s.activeSpace;
      final to = sp.focus + delta;
      if (to >= 0 && to < sp.columns.length) sp.focus = to;
    case ShowPage(:final page, :final asked):
      if (s.page(page) == null) return;
      if (asked) {
        _toChats(s);
        s.drawerOpen = false;
      }
      _showPage(s, page);
      if (asked) _focus(s, page);
    case CycleWidth(:final chat):
      if (s.dialog != null || chat != s.activeChat || s.narrow) return;
      final column = s.activeSpace.column!;
      column.width = switch (column.width) {
        ColumnWidth.automatic when s.visibleColumns.length == 2 =>
          ColumnWidth.wide,
        ColumnWidth.automatic => ColumnWidth.half,
        ColumnWidth.half => ColumnWidth.wide,
        ColumnWidth.wide => ColumnWidth.full,
        ColumnWidth.full => ColumnWidth.automatic,
      };
    case ReorderColumn(:final chat, :final target):
      if (s.dialog is! OverviewDialog) return;
      final from = s.place(chat);
      final to = s.place(target);
      if (from == null ||
          to == null ||
          from.space != to.space ||
          from.column == to.column) {
        return;
      }
      final sp = s.spaces[from.space];
      final focused = sp.column!;
      sp.columns.insert(to.column, sp.columns.removeAt(from.column));
      sp.focus = sp.columns.indexOf(focused);
    case ScrollStrip(:final columns):
      final sp = s.activeSpace;
      final count = sp.capacity(s.fit);
      sp.first = (sp.first + columns).clamp(
        0,
        max(0, sp.columns.length - count),
      );
      sp.focus = sp.focus.clamp(sp.first, sp.first + count - 1);
    case Consume():
      final sp = s.activeSpace;
      final active = s.activeChat;
      if (active == null || sp.focus + 1 >= sp.columns.length) return;
      _stack(s, sp.columns[sp.focus + 1].item.chat, active);
    case StackColumn(:final chat, :final under):
      _stack(s, chat, under);
    case Expel():
      final sp = s.activeSpace;
      final column = sp.column;
      if (column == null || column.items.length < 2) return;
      final item = _takeItem(s, s.place(column.item.chat)!);
      sp.columns.insert(sp.focus + 1, Col(item));
      sp.focus += 1;
    case MoveDivider(:final lines, :final above):
      final at = s.place(above ?? s.activeChat ?? '');
      if (at == null) return;
      final column = s.spaces[at.space].columns[at.column];
      // The lowest item has no divider below: the keys move the one
      // above it.
      final i = above == null ? min(at.item, column.items.length - 2) : at.item;
      final h = s.heights(column);
      if (h == null || i < 0 || i + 1 >= h.length) return;
      final by = lines.clamp(minItemLines - h[i], h[i + 1] - minItemLines);
      if (by == 0) return;
      h[i] += by;
      h[i + 1] -= by;
      for (var j = 0; j < h.length; j++) {
        column.items[j].weight = h[j];
      }
    case SwitchSpace(:final delta):
      final to = s.space + delta;
      if (to >= 0 && to < s.spaces.length && s.spaces[to].columns.isNotEmpty) {
        s.space = to;
      }
    case MoveColumn(:final delta):
      final active = s.activeChat;
      if (active != null) _moveColumn(s, active, s.space + delta);
    case DragColumn(:final chat, :final space):
      _moveColumn(s, chat, space);
    case RenameSpace(:final space, :final name):
      if (space < 0 || space >= s.spaces.length) return;
      // The empty space at the bottom is not yet anyone's to name.
      if (s.spaces[space].columns.isEmpty) return;
      final trimmed = name.trim();
      s.spaces[space].name = trimmed.isEmpty ? null : trimmed;
  }
}
