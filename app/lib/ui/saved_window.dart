part of 'model.dart';

/// Device settings only. An imported file never passes through this reader.
/// Keep the source for Save a copy apart from the person's actual places.
class SavedWindow {
  SavedWindow._(this._spaces, this._active);
  final List<Space> _spaces;
  final int _active;

  // Compare placements, without encoding the entire imported file on each
  // incoming snapshot. Copies of the same layout share its immutable source.
  static bool changed(UiState aState, UiState bState) {
    final before = aState._kept, after = bState._kept;
    if (before.spaces == after.spaces) return false;
    if (!before.spaces.any((sp) => sp.layout != null) &&
        !after.spaces.any((sp) => sp.layout != null)) {
      return false;
    }
    if (before.space != after.space ||
        before.spaces.length != after.spaces.length) {
      return true;
    }
    for (final (index, a) in before.spaces.indexed) {
      final b = after.spaces[index];
      if (a.layout != b.layout ||
          a.name != b.name ||
          a.focus != b.focus ||
          a.first != b.first ||
          a.columns.length != b.columns.length) {
        return true;
      }
      for (final (j, col) in a.columns.indexed) {
        final next = b.columns[j];
        if (col.width != next.width ||
            col.focus != next.focus ||
            col.items.length != next.items.length) {
          return true;
        }
        for (final (k, item) in col.items.indexed) {
          final other = next.items[k];
          if (item._choice != other._choice ||
              item.slot != other.slot ||
              item.weight != other.weight) {
            return true;
          }
        }
      }
    }
    return false;
  }

  static SavedWindow? capture(UiState state) {
    final keptWindow = state._kept;
    if (!keptWindow.spaces.any((sp) => sp.layout != null)) return null;
    final spaces = <Space>[];
    var active = 0;
    for (final sp in keptWindow.spaces) {
      final local = Space()
        ..name = sp.name
        ..layout = sp.layout;
      for (final col in sp.columns) {
        final kept = col.items
            .where((item) => item.slot != null || state.listed(item.chat))
            .toList();
        // Transient pages keep their own restart rules. In particular no
        // extension run is requested by restoring a shared layout.
        if (kept.isEmpty) continue;
        if (col == sp.column) local.focus = local.columns.length;
        local.columns.add(
          Col._([
            for (final i in kept) i.copy(),
          ], max(0, kept.indexOf(col.item)))..width = col.width,
        );
      }
      if (local.columns.isEmpty) continue;
      if (sp == keptWindow.spaces[keptWindow.space]) active = spaces.length;
      local.first = min(sp.first, local.focus);
      spaces.add(local);
    }
    return SavedWindow._(spaces, active);
  }

  // App 48 requires an exact set of keys at every level of the window.
  // Keep overrides beside it. Number spaces after omitting transient pages.
  Map<String, bool> get folds => {
    for (final (i, sp) in _spaces.indexed)
      if (sp.layout case final layout?)
        for (final key in layout._toggled) '$i:$key': layout.folded(key),
  };

  Map<String, Object?> get json => {
    'active': _active,
    'spaces': [
      for (final sp in _spaces)
        {
          'name': sp.name,
          'layout': sp.layout?.encoded,
          'focus': sp.focus,
          'first': sp.first,
          'columns': [
            for (final col in sp.columns)
              {
                'width': col.width.name,
                'focus': col.focus,
                'items': [
                  for (final i in col.items)
                    {'chat': i._choice, 'slot': i.slot, 'weight': i.weight},
                ],
              },
          ],
        },
    ],
  };

  // Unknown fields may affect placement. Leave the whole saved window
  // alone if it cannot be read and written again without losing them.
  static SavedWindow? read(Object? raw, {Object? folds}) {
    if (raw case {'active': int active, 'spaces': List<Object?> rows}
        when raw.length == 2 &&
            active >= 0 &&
            active < rows.length &&
            rows.length <= _maxPlaces) {
      final spaces = <Space>[];
      final seen = <String>{};
      var count = 0, vacant = 0;
      for (final row in rows) {
        if (row
            case {
              'name': String? name,
              'layout': String? source,
              'focus': int focus,
              'first': int first,
              'columns': List<Object?> columns,
            }
            when row.length == 5 &&
                first >= 0 &&
                first <= focus &&
                focus < columns.length) {
          final sp = Space()
            ..name = name
            ..focus = focus
            ..first = first;
          if (source != null) {
            if (source.length > 4 * ((AppearanceFile.limit + 2) ~/ 3)) {
              return null;
            }
            try {
              var layout = SharedLayout.read(
                AppearanceFile.read('saved.lalia-layout', base64Decode(source)),
              ).._checkFixed();
              if (folds is Map<String, Object?>) {
                for (final c in layout.fixed) {
                  final place = c.items.single;
                  final folded = folds['${spaces.length}:${place.key}'];
                  if (folded is bool && folded != place.collapsed) {
                    layout = layout._toggle(place.key);
                  }
                }
              }
              sp.layout = layout;
            } on FormatException {
              return null;
            }
            count += sp.layout!.fixed.length;
          }
          final slots = <int>{};
          for (final col in columns) {
            if (col
                case {
                  'width': String size,
                  'focus': int selected,
                  'items': List<Object?> items,
                }
                when col.length == 3 &&
                    items.length <= maxStack &&
                    selected >= 0 &&
                    selected < items.length) {
              final width = ColumnWidth.values
                  .where((w) => w.name == size)
                  .firstOrNull;
              if (width == null) return null;
              final stack = Col._([], selected)..width = width;
              for (final item in items) {
                if (item case {
                  'slot': int? slot,
                  'chat': String? chat,
                  'weight': int weight,
                } when item.length == 3 && weight > 0 && weight <= 0x7fffffff) {
                  if (++count > _maxPlaces || chat == null && slot == null) {
                    return null;
                  }
                  if (slot != null &&
                      (sp.layout == null || slot < 0 || !slots.add(slot))) {
                    return null;
                  }
                  if (chat != null &&
                      (chat.startsWith('choose:') || !seen.add(chat))) {
                    return null;
                  }
                  stack.items.add(
                    LayoutItem(chat ?? 'choose:${vacant++}')
                      ..slot = slot
                      ..weight = weight,
                  );
                } else {
                  return null;
                }
              }
              sp.columns.add(stack);
            } else {
              return null;
            }
          }
          if (sp.layout != null && !slots.contains(0)) return null;
          spaces.add(sp);
        } else {
          return null;
        }
      }
      if (spaces.any((sp) => sp.layout != null)) {
        return SavedWindow._(spaces, active);
      }
    }
    return null;
  }

  void _restore(UiState s) {
    if (s.coreStopped != null || s.dialog != null || !s.baseline) return;
    final before = s.items.toList();
    s
      ..spaces = [for (final sp in _spaces) sp.copy()]
      ..space = _active
      ..trial = null
      .._previousLayout = null;
    _keepNumbers(s, before);
    for (final item in s.items) {
      if (!s.core.startsPrivateChats) _rememberDirect(s, item.chat);
      if (item.slot == null && !s.listed(item.chat)) {
        _takeItem(s, s.place(item.chat)!);
      }
    }
    for (final pane in s.core.paneLayout?.panes ?? const <SavedPane>[]) {
      if (pane.anchor != null && s.isOpen(pane.chat) && s.listed(pane.chat)) {
        s.conv(pane.chat)
          ..atEnd = false
          ..restoreAnchor = pane.anchor;
      }
    }
  }
}

class RestoreWindow extends LayoutEvent {
  const RestoreWindow(this.window);
  final SavedWindow window;
}
