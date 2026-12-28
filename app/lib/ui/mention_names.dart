import 'dart:ui' show TextRange;

import 'package:flutter/services.dart' show TextEditingValue;

import '../core/devices.dart' show NetworkDevice;
import '../core/links.dart' show codeRanges;
import '../core/outside.dart' show outsideName;
import '../core/protocol.dart'
    show HistoryIdentity, NetworkName, Row, Snapshot, singleLineChannelName;

enum MentionKind { member }

typedef MentionName = ({MentionKind kind, String name, int count});
typedef MentionChoices = ({TextRange prefix, List<MentionName> names});
typedef MentionRange = ({TextRange range, bool mine});

// Keep just the directory, never the messages of an old snapshot.
typedef MentionRoster = (
  HistoryIdentity,
  List<NetworkDevice>,
  Map<String, String>?,
  Map<String, NetworkName>,
);

MentionRoster mentionRoster(Snapshot core) =>
    (core.identity, core.devices, core.networkMembers, core.networkNames);

// Match backend/api/src/mentions.rs: lowercase each scalar separately (no
// contextual final sigma). Dart's simple lowercase can miss the expansion.
String _lower(int rune) =>
    rune == 0x130 ? 'i\u0307' : String.fromCharCode(rune).toLowerCase();

final _at = RegExp(r'(?<![\p{Alphabetic}\p{N}])@', unicode: true);
final _word = RegExp(r'[\p{Alphabetic}\p{N}]', unicode: true);

/// The sender's directory. Only the spelling goes into the draft; the core
/// resolves the text again with its own directory at send time.
class MentionNames {
  MentionNames(Snapshot core) : roster = mentionRoster(core) {
    final members = <String, String>{};
    final active = core.networkMembers;
    if (active == null) return;

    // Native device names preserve internal spaces and emoji that may not
    // survive the stricter account-label validation of NetworkName.
    for (final device in core.devices) {
      if (active[device.id] == device.member && device.name != null) {
        members[device.member] = device.name!;
      }
    }
    for (final MapEntry(:key, :value) in active.entries) {
      final name = core.networkNames[key]?.selfName;
      if (name != null) members.putIfAbsent(value, () => name);
    }
    // Use the first member ID's spelling for a tie, independent of device
    // order. Don't offer a label that would need rewriting to show safely.
    final grouped = <String, ({String name, Set<String> ids})>{};
    final me = active[core.localEndpoint];
    for (final id in members.keys.toList()..sort()) {
      final name = members[id]!.trim();
      if (!singleLineChannelName(name) ||
          outsideName(name, fallback: '').isEmpty) {
        continue;
      }
      final key = name.runes.map(_lower).join();
      (grouped[key] ??= (name: name, ids: <String>{})).ids.add(id);
    }
    // Inserting in order also orders the children at each branch.
    for (final key in grouped.keys.toList()..sort()) {
      var node = _root;
      for (final unit in key.codeUnits) {
        node = node.children.putIfAbsent(unit, _Branch.new);
      }
      final group = grouped[key]!;
      node.name = (
        kind: MentionKind.member,
        name: group.name,
        count: group.ids.length,
      );
      node.ids = group.ids;
      if (group.ids.contains(me)) node.local = me;
      if (key.length > _longest) _longest = key.length;
    }
  }

  final MentionRoster roster;
  final _root = _Branch();
  int _longest = 0;

  MentionChoices? choices(TextEditingValue value) {
    final caret = value.selection;
    final text = value.text;
    final end = caret.end;
    if (_longest == 0 ||
        value.composing.isValid ||
        !caret.isValid ||
        !caret.isCollapsed ||
        end == 0 ||
        end > text.length ||
        end < text.length && text.codeUnitAt(end) & 0xfc00 == 0xdc00 ||
        _word.matchAsPrefix(text, end) != null) {
      return null;
    }
    // A name may itself contain @. Prefer the nearest eligible start that
    // can complete, without walking the whole draft for every keystroke.
    for (var at = end - 1; at >= 0 && end - at - 1 <= _longest; at--) {
      if (text[at] != '@' || _at.matchAsPrefix(text, at) == null) continue;
      final node = _root.follow(text.substring(at + 1, end).runes);
      if (node != null) {
        return (
          prefix: TextRange(start: at, end: end),
          names: node.names.toList(),
        );
      }
    }
    return null;
  }

  Iterable<TextRange> matches(String text, {bool onlyMe = false}) =>
      _matches(text, onlyMe: onlyMe).map((m) => m.range);

  /// The longest spelling must still belong to a signed recipient. Only a
  /// call to me can stand in for a missing list, never an explicit empty one.
  Iterable<MentionRange> signed(Row row) sync* {
    if (row.outside != null || !row.text.contains('@')) return;
    final ids = row.mentionedMemberIds?.toSet();
    if (ids == null ? row.outgoing || !row.namesMe : ids.isEmpty) return;
    final code = codeRanges(row.text).iterator;
    var more = code.moveNext();
    for (final (:range, :mine) in _matches(
      row.text,
      ids: ids,
      onlyMe: ids == null,
    )) {
      while (more && code.current.end <= range.start) {
        more = code.moveNext();
      }
      if (!more || range.end <= code.current.start) {
        yield (range: range, mine: mine && row.namesMe && !row.outgoing);
      }
    }
  }

  /// Keep offsets in the original UTF-16, even when lowercase expands.
  Iterable<MentionRange> _matches(
    String text, {
    Set<String>? ids,
    required bool onlyMe,
  }) sync* {
    if (_longest == 0) return;
    var painted = 0;
    for (final at in _at.allMatches(text)) {
      final runes = RuneIterator.at(text, at.end);
      var node = _root;
      var end = 0;
      var mine = false;
      while (runes.moveNext()) {
        final child = node.next(runes.current);
        if (child == null) break;
        node = child;
        final after = runes.rawIndex + runes.currentSize;
        if (node.name != null && _word.matchAsPrefix(text, after) == null) {
          // A longer name can belong to somebody else.
          end = ids == null || ids.any(node.ids.contains) ? after : 0;
          mine = node.mine && (ids == null || ids.contains(node.local));
        }
      }
      if (end > painted && (!onlyMe || mine)) {
        final range = TextRange(
          start: at.start < painted ? painted : at.start,
          end: end,
        );
        yield (range: range, mine: mine);
        painted = end;
      }
    }
  }
}

class _Branch {
  final children = <int, _Branch>{};
  MentionName? name;
  Set<String> ids = const {};
  String? local;
  bool get mine => local != null;

  _Branch? follow(Runes runes) {
    var node = this;
    for (final rune in runes) {
      final child = node.next(rune);
      if (child == null) return null;
      node = child;
    }
    return node;
  }

  _Branch? next(int rune) {
    _Branch? node = this;
    for (final unit in _lower(rune).codeUnits) {
      node = node?.children[unit];
    }
    return node;
  }

  Iterable<MentionName> get names sync* {
    if (name case final entry?) yield entry;
    for (final child in children.values) {
      yield* child.names;
    }
  }
}
