part of 'model.dart';

// The file describes places. Only the window knows what fills them.
typedef LayoutColumn = ({ColumnWidth width, List<LayoutPlace> items});
typedef LayoutPlace = ({String key, bool collapsed});

const _current = 'current-chat';
const _sides = {'chat-list', 'people', 'mentions', 'files'};
const _newerLayout = FormatException('This layout needs a newer Lalia.');
const _noRoom = FormatException('There isn’t room for this layout.');
const _invalidPlace = FormatException(
  'Give each place one part, slot or extension.',
);
const _maxPlaces = 32;

int? _slot(String key) => key == _current
    ? 0
    : key.startsWith('slot:')
    ? int.parse(key.substring(5))
    : null;

class SharedLayout {
  SharedLayout._(this.file, this.columns, this.correction);
  final AppearanceFile file;
  late final String encoded = base64Encode(file.bytes);
  final List<LayoutColumn> columns;
  final String? correction;

  static LayoutPlace _place(Object? raw) {
    if (raw is! Map<String, Object?>) throw _invalidPlace;
    final collapsed = raw.containsKey('collapsed') ? raw['collapsed'] : false;
    if (collapsed is! bool) {
      throw const FormatException('Use true or false for collapsed.');
    }
    final keys = {
      'part',
      'slot',
      'publisher',
      'package',
      'instance',
    }.where(raw.containsKey).toSet();
    final String key;
    if (raw case {'part': String part} when keys.length == 1) {
      if (!const {..._sides, _current, 'notes', 'voice'}.contains(part)) {
        throw _newerLayout;
      }
      key = part;
    } else if (raw case {'slot': int slot} when keys.length == 1 && slot > 0) {
      key = 'slot:$slot';
    } else if (raw case {
      'publisher': String publisher,
      'package': String package,
      'instance': String instance,
    } when keys.length == 3) {
      key = 'extension:$publisher:$package:$instance';
      if (extensionPublisher(key) == null) throw _invalidPlace;
    } else {
      throw _invalidPlace;
    }
    return (key: key, collapsed: collapsed);
  }

  factory SharedLayout.read(AppearanceFile file) {
    if (file.kind != AppearanceKind.layout) {
      throw const FormatException('Choose a .lalia-layout file.');
    }
    final json = file.fields;
    if (json['arrangement'] is! String) {
      throw const FormatException('Give the layout an arrangement.');
    }
    if (json['arrangement'] != 'strip') throw _newerLayout;
    final raw = json['columns'];
    if (raw is! List<Object?> || raw.isEmpty) {
      throw const FormatException('Give the layout at least one column.');
    }
    final columns = <LayoutColumn>[];
    final seen = <String>{};
    String? correction;
    for (final column in raw) {
      if (column is! Map<String, Object?>) {
        throw const FormatException('Expected a column.');
      }
      final width = column.containsKey('width') ? column['width'] : 'automatic';
      final size = ColumnWidth.values.where((w) => w.name == width).firstOrNull;
      if (size == null) throw const FormatException('Unknown column width.');
      final items = column['items'];
      if (items is! List<Object?> || items.isEmpty || items.length > maxStack) {
        throw const FormatException('Give each column one to three items.');
      }
      final places = <LayoutPlace>[];
      for (final item in items) {
        final place = _place(item);
        if (!seen.add(place.key)) {
          throw const FormatException('A place is given twice.');
        }
        if (seen.length > _maxPlaces) throw _noRoom;
        if (place.key == _current && place.collapsed) {
          correction = 'The current chat was unfolded.';
          places.add((key: _current, collapsed: false));
        } else {
          places.add(place);
        }
      }
      columns.add((width: size, items: List.unmodifiable(places)));
    }
    if (!seen.contains(_current)) {
      if (seen.length == _maxPlaces) throw _noRoom;
      correction = 'A place for the current chat was added.';
      final listOnLeft = columns.first.items.first.key == 'chat-list';
      columns.insert(listOnLeft ? 1 : 0, const (
        width: ColumnWidth.automatic,
        items: [(key: _current, collapsed: false)],
      ));
    }
    return SharedLayout._(file, List.unmodifiable(columns), correction);
  }

  // The first implementation has one moving strip between fixed columns.
  // In particular a key in a file never becomes a request to open a worker.
  void _checkFixed() {
    var inside = false, after = false;
    for (final (i, column) in columns.indexed) {
      if (column.items.length != 1 || column.items.single.collapsed) {
        throw _newerLayout;
      }
      final key = column.items.single.key;
      if (_slot(key) != null) {
        if (after) throw _newerLayout;
        inside = true;
      } else {
        if (!_sides.contains(key) ||
            key == 'chat-list' && i != 0 && i != columns.length - 1) {
          throw _newerLayout;
        }
        if (inside) after = true;
      }
    }
  }

  Iterable<LayoutColumn> get left =>
      columns.takeWhile((c) => _sides.contains(c.items.single.key));
  Iterable<LayoutColumn> get right => columns
      .skipWhile((c) => _sides.contains(c.items.single.key))
      .skipWhile((c) => _slot(c.items.single.key) != null);
  Iterable<LayoutColumn> get fixed => left.followedBy(right);
}

extension LayoutSpace on Space {
  Item? get currentSlot =>
      columns.expand((c) => c.items).where((i) => i.slot == 0).firstOrNull;
  int get placeCount =>
      (layout?.fixed.length ?? 0) +
      columns.fold(0, (sum, col) => sum + col.items.length);
}

/// A preview is disposable. The original remains unchanged even when the
/// preview needs a correction. A chat in another space is never an option.
class LayoutPreview {
  LayoutPreview._(this.layout, this._window, this.chats);
  final SharedLayout layout;
  final ({
    ChannelScope scope,
    int space,
    int fit,
    int lines,
    String? active,
    bool reviewing,
  })
  _window;
  final Map<int, String?> chats;

  factory LayoutPreview(
    UiState state,
    SharedLayout layout, {
    Map<int, String?> choices = const {},
  }) {
    layout._checkFixed();
    final taken = <String>{};
    var count = layout.columns.length;
    for (final (i, space) in state.spaces.indexed) {
      if (i == state.space) continue;
      count += space.placeCount;
      for (final column in space.columns) {
        taken.addAll(column.items.map((item) => item.chat));
      }
    }
    if (count > _maxPlaces) throw _noRoom;
    String? choose(String? id) =>
        id != null && state.layoutChat(id) && taken.add(id) ? id : null;
    final chats = <int, String?>{};
    for (final col in layout.columns) {
      final n = _slot(col.items.single.key);
      if (n != null && n > 0) chats[n] = choose(choices[n]);
    }
    chats[0] = choose(
      choices.containsKey(0)
          ? choices[0]
          : state.activeSpace.currentSlot?.chat ?? state.composeChat,
    );
    return LayoutPreview._(layout, (
      scope: state.channelScope,
      space: state.space,
      fit: state.fit,
      lines: state.lines,
      active: state.activeChat,
      // A queued press from a cancelled preview must not turn into a
      // direct layout command once the dialog is gone.
      reviewing: state.dialog is AppearanceDialog,
    ), Map.unmodifiable(chats));
  }

  bool current(UiState s) {
    if (s.coreStopped != null) return false;
    try {
      final next = LayoutPreview(s, layout, choices: chats);
      return next._window == _window && mapEquals(next.chats, chats);
    } on FormatException {
      return false;
    }
  }

  /// The sample needs the same focus and widths, with no conversations.
  Space sample() {
    final space = Space()..layout = layout;
    for (final column in layout.columns) {
      final slot = _slot(column.items.single.key);
      if (slot == null) continue;
      if (slot == 0) space.focus = space.columns.length;
      space.columns.add(
        Col(Item('sample:$slot')..slot = slot)..width = column.width,
      );
    }
    return space;
  }
}

class UseLayout extends LayoutEvent {
  const UseLayout(this.preview, {this.anchors = const {}});
  final LayoutPreview preview;
  final Map<String, PaneAnchor> anchors;
}

class FillSlot extends LayoutEvent {
  const FillSlot(this.empty, this.chat);
  final String empty;
  final String chat;
}

class VisitFilePost extends LayoutEvent {
  const VisitFilePost(this.row);
  final Row row;
}

// Moving a real chat transfers no place from the source layout. Leave
// its mandatory slot available, even if the last chat was moved.
bool _canLeaveSpace(UiState s, Place at) {
  final items = s.spaces[at.space].columns[at.column].items;
  if (items.any((i) => i.chat.startsWith('choose:'))) return false;
  return !items.any((i) => i.slot == 0) ||
      s.spaces.fold<int>(0, (n, sp) => n + sp.placeCount) < _maxPlaces;
}

void _keepCurrent(UiState s, Space from, int index) {
  if (from.layout == null || from.currentSlot != null) return;
  from.columns.insert(index, Col(s._vacant(0)));
  from.focus = index;
}

class UndoLayout extends LayoutEvent {
  const UndoLayout();
}

class ResetLayout extends LayoutEvent {
  const ResetLayout({this.anchors = const {}});
  final Map<String, PaneAnchor> anchors;
}

// Keep the actual strip, including visits and weights, but never roll back
// the conversation, its drafts, or what has been read in the meantime.
class _PreviousLayout {
  _PreviousLayout(UiState s, Map<String, PaneAnchor> anchors)
    : scope = s.channelScope,
      space = s.space,
      spaces = [for (final sp in s.spaces) sp.copy()],
      positions = {
        for (final item in s.items)
          if (s.listed(item.chat))
            item.chat: (
              at: s.conv(item.chat).at,
              end: s.conv(item.chat).atEnd,
              anchor: anchors[item.chat] ?? s.conv(item.chat).restoreAnchor,
            ),
      };
  final ChannelScope scope;
  final int space;
  final List<Space> spaces;
  final Map<String, ({String? at, bool end, PaneAnchor? anchor})> positions;
}

extension WindowLayout on UiState {
  bool layoutChat(String id) => listed(id) && !core.denied(id);

  /// Keep the same labels when filling a vacancy as in the preview.
  /// A chat already open here can only be reassigned during preview.
  Map<String, String> slotChoices({required bool preview}) {
    final names = <String, String>{};
    final seen = <String>{}, repeated = <String>{};
    for (final chat in chats) {
      final id = chat.id;
      if (!layoutChat(id) || (place(id)?.space ?? space) != space) continue;
      final label = labelName(id, chat.name);
      if (!seen.add(label)) repeated.add(label);
      if (preview || !isOpen(id)) names[id] = label;
    }
    return {
      for (final MapEntry(:key, :value) in names.entries)
        key: repeated.contains(value)
            ? '$value · ${numbers[key] ?? isolated(key)}'
            : value,
    };
  }

  bool get canUndoLayout => _previousLayout?.scope == channelScope;

  /// Rebuild the public parts. There is deliberately no input for labels,
  /// local slot bindings, anchors, drafts, or fields from somebody else's file.
  Uint8List exportLayout() {
    final strip = activeSpace;
    final layout = strip.layout;
    final current = strip.currentSlot ?? activeItem;
    var next = 0;
    Map<String, Object> column(
      ColumnWidth width,
      List<Map<String, Object>> items,
    ) => {
      if (width != ColumnWidth.automatic) 'width': width.name,
      'items': items,
    };
    Map<String, Object> side(LayoutColumn side) => column(side.width, [
      {'part': side.items.single.key},
    ]);
    final columns = [
      if (layout == null)
        column(ColumnWidth.automatic, [
          {'part': 'chat-list'},
        ]),
      if (layout != null)
        for (final c in layout.left) side(c),
      if (current == null)
        column(ColumnWidth.automatic, [
          {'part': _current},
        ]),
      for (final col in strip.columns)
        column(col.width, [
          for (final item in col.items)
            if (item == current) {'part': _current} else {'slot': ++next},
        ]),
      if (layout != null)
        for (final c in layout.right) side(c),
    ];
    if (strip.placeCount + (layout == null ? 1 : 0) > _maxPlaces) throw _noRoom;
    return utf8.encode(
      jsonEncode({'arrangement': 'strip', 'columns': columns}),
    );
  }

  Item _vacant(int slot) {
    var n = 0;
    while (isOpen('choose:$n')) {
      n++;
    }
    return Item('choose:$n')..slot = slot;
  }
}

void _useLayout(UiState s, UseLayout event) {
  final preview = event.preview;
  if (!preview.current(s)) return;
  if (s.dialog case AppearanceDialog d) {
    if (d.preview != preview) return;
    s.dialog = null;
  } else if (s.dialog != null) {
    return;
  }
  s._previousLayout = _PreviousLayout(s, event.anchors);
  final previous = {for (final item in s.items) item.chat: item};
  final space = preview.sample()..name = s.activeSpace.name;
  s.spaces[s.space] = space;
  for (final column in space.columns) {
    final slot = column.item.slot!;
    final id = preview.chats[slot];
    final item = id == null ? s._vacant(slot) : previous[id] ?? Item(id);
    item
      ..slot = slot
      ..weight = 1;
    column.items[0] = item;
  }
}

void _undoLayout(UiState s) {
  final previous = s._previousLayout;
  if (previous == null || !s.canUndoLayout) return;
  if (s.dialog is AppearanceDialog) s.dialog = null;
  s
    .._previousLayout = null
    ..spaces = [for (final sp in previous.spaces) sp.copy()]
    ..space = previous.space;
  for (final item in s.items) {
    final id = item.chat;
    if (!s.listed(id) && s.page(id) == null && item.slot == null) {
      _takeItem(s, s.place(id)!);
    } else if (previous.positions[id] case final position? when s.listed(id)) {
      final conv = s.conv(id)..toLatest();
      if (!position.end) {
        conv
          ..atEnd = false
          ..at = position.at
          ..restoreAnchor = position.anchor;
      }
    }
  }
}

void _resetLayout(UiState s, Map<String, PaneAnchor> anchors) {
  if (s.dialog is AppearanceDialog) s.dialog = null;
  s._previousLayout = _PreviousLayout(s, anchors);
  for (final space in s.spaces) {
    space.layout = null;
    for (final col in space.columns) {
      col.width = ColumnWidth.automatic;
      for (final item in col.items) {
        item.slot = null;
      }
    }
  }
  for (final item in s.items.where((i) => i.chat.startsWith('choose:'))) {
    _takeItem(s, s.place(item.chat)!);
  }
}

void _settleLayouts(UiState s) {
  if (!s.canUndoLayout) s._previousLayout = null;
  for (final space in s.spaces) {
    if (space.layout == null) continue;
    for (final column in space.columns) {
      for (final (index, item) in column.items.indexed) {
        final slot = item.slot;
        if (slot == null) continue;
        if (item._waiting case final id?) {
          if (s.isOpen(id)) {
            item._waiting = null;
            continue;
          }
          if (!s.core.startsPrivateChats) _rememberDirect(s, id);
          if (s.layoutChat(id)) {
            item._waiting = null;
            item.visits[item.cursor] = id;
          }
        } else if (!item.chat.startsWith('choose:') &&
            !s.layoutChat(item.chat)) {
          column.items[index] = s._vacant(slot)
            .._waiting = item.chat
            ..weight = item.weight;
        }
      }
    }
  }
}
