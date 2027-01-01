import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';

import 'sim.dart';

extension CheckedSim on Sim {
  D showing<D extends Dialog>() {
    final dialog = s.dialog;
    if (dialog is! D) fail('Expected $D, found ${dialog?.toJson()}');
    return dialog;
  }

  SendCommand sent(String op) {
    final sends = effects.whereType<SendCommand>();
    expect(sends.map((e) => e.command.op), [op]);
    return sends.single;
  }
}

// The layout rules of N02 and N03 and the reading rule of W10, restated
// here from the stored layout alone, so the tests do not take the model's
// word (its derived views) for them.

/// The conversations open in each column of each space that has any:
/// space by space, column by column, top to bottom.
List<List<List<String>>> arrangement(UiState s) => [
  for (final sp in s.spaces)
    if (sp.columns.isNotEmpty)
      [
        for (final c in sp.columns) [for (final item in c.items) item.chat],
      ],
];

/// The conversation typing goes to: the focused item of the focused
/// column of the space on screen.
String? focused(UiState s) {
  final sp = s.spaces[s.space];
  if (sp.columns.isEmpty) return null;
  final column = sp.columns[sp.focus];
  return column.items[column.focus].chat;
}

/// The conversation each space will show focused when it is returned to.
List<String> remembered(UiState s) => [
  for (final sp in s.spaces)
    if (sp.columns.isNotEmpty)
      sp.columns[sp.focus].items[sp.columns[sp.focus].focus].chat,
];

/// Whether a column of [n] items can give each its six lines of log.
bool roomFor(UiState s, int n) =>
    s.lines - (n - 1) * itemChromeLines >= n * minItemLines;

int _slots(UiState s, Space sp) {
  if (s.fit == 1 || sp.column?.width == ColumnWidth.full) return 1;
  return sp.column?.width == ColumnWidth.automatic ? s.fit : 2;
}

/// The conversations on screen. Only the current space shows, and of
/// its strip only the whole columns from where it is scrolled to. A
/// window one column wide shows the focused item alone, and so does a
/// column too short for its stack.
List<String> onScreen(UiState s) {
  final sp = s.spaces[s.space];
  return [
    for (
      var j = sp.first;
      j < sp.first + _slots(s, sp) && j < sp.columns.length;
      j++
    )
      for (var k = 0; k < sp.columns[j].items.length; k++)
        if (k == sp.columns[j].focus ||
            (s.fit > 1 && roomFor(s, sp.columns[j].items.length)))
          sp.columns[j].items[k].chat,
  ];
}

/// The W10 reading conditions: the window is focused, nothing covers the
/// conversation, it is on screen, it is the focused item and its log is
/// at the latest line.
bool readable(UiState s, String chat) =>
    s.windowFocused &&
    s.dialog == null &&
    !s.drawerOpen &&
    onScreen(s).contains(chat) &&
    focused(s) == chat &&
    s.conv(chat).atEnd;

/// Which chat the input line has to be for after each step of a history.
class InputLine {
  /// The chats that typing went to, the latest one last.
  final _used = <String>[];

  void check(UiState s, String why) {
    final active = focused(s);
    if (active != null && s.page(active) == null) {
      _used
        ..remove(active)
        ..add(active);
      return expect(s.composeChat, active, reason: why);
    }
    final shown = [
      if (active != null)
        for (final id in onScreen(s))
          if (s.page(id) == null) id,
    ];
    expect(
      s.composeChat,
      _used.reversed.where(shown.contains).firstOrNull ?? shown.firstOrNull,
      reason: 'the input line beside the page $active: $why',
    );
  }
}

void checkInvariants(UiState s, String why) {
  // One empty space waits at the bottom; no other space is empty.
  expect(s.spaces.last.columns, isEmpty, reason: 'no empty space: $why');
  expect(s.spaces.last.name, isNull, reason: why);
  for (final sp in s.spaces.take(s.spaces.length - 1)) {
    expect(sp.columns, isNotEmpty, reason: 'empty space kept: $why');
  }
  expect(s.space, inInclusiveRange(0, s.spaces.length - 1), reason: why);

  final open = <String>[];
  for (final sp in s.spaces) {
    if (sp.columns.isEmpty) {
      expect([sp.focus, sp.first], [0, 0], reason: why);
      continue;
    }
    final n = sp.columns.length;
    expect(sp.focus, inInclusiveRange(0, n - 1), reason: why);
    // Each strip is scrolled so that its focused column is on screen,
    // and no further than its last column.
    expect(sp.first, inInclusiveRange(0, sp.focus), reason: why);
    final end = sp.first + _slots(s, sp);
    expect(sp.focus, lessThan(end), reason: 'off strip: $why');
    if (sp.first > 0) {
      expect(end, lessThanOrEqualTo(n), reason: 'gap: $why');
    }
    for (final column in sp.columns) {
      final items = column.items;
      expect(items.length, inInclusiveRange(1, maxStack), reason: why);
      expect(column.focus, inInclusiveRange(0, items.length - 1), reason: why);
      for (final item in items) {
        open.add(item.chat);
        expect(s.page(item.chat) ?? s.chat(item.chat), isNotNull, reason: why);
        expect(
          item.cursor,
          inInclusiveRange(0, item.visits.length - 1),
          reason: why,
        );
        // Heights are a matter between stacked items.
        expect(item.weight, items.length > 1 ? greaterThan(0) : 1, reason: why);
      }
      // Heights: every line of the column is some item's, each item has
      // its six, a bigger share is never a smaller height, and an even
      // split is even.
      final h = s.heights(column);
      if (!roomFor(s, items.length) && items.length > 1) {
        expect(h, isNull, reason: 'heights of a column too short: $why');
        continue;
      }
      expect(h, hasLength(items.length), reason: why);
      expect(
        h!.fold(0, (sum, x) => sum + x),
        s.lines - (items.length - 1) * itemChromeLines,
        reason: 'heights $h: $why',
      );
      for (var i = 0; i < h.length; i++) {
        if (items.length > 1) {
          expect(h[i], greaterThanOrEqualTo(minItemLines), reason: '$h: $why');
        }
        for (var j = 0; j < h.length; j++) {
          final more = items[i].weight - items[j].weight;
          if (more > 0) {
            expect(h[i], greaterThanOrEqualTo(h[j]), reason: '$h: $why');
          }
          if (more == 0) {
            expect((h[i] - h[j]).abs(), lessThan(2), reason: '$h: $why');
          }
        }
      }
    }
  }
  // A conversation is open in at most one place, and something is open
  // and has the keyboard whenever there is anything to open.
  expect(open.toSet().length, open.length, reason: 'open twice: $why');
  expect(open.isEmpty, s.chats.isEmpty, reason: why);
  expect(focused(s) == null, open.isEmpty, reason: 'no active item: $why');
  if (open.isNotEmpty) {
    expect(onScreen(s), contains(focused(s)), reason: 'active hidden: $why');
  }
  expect(s.fit, greaterThan(0), reason: why);
  expect(s.lines, greaterThanOrEqualTo(0), reason: why);

  // What the widgets draw from says the same as the layout.
  expect(s.activeChat, focused(s), reason: why);
  expect([for (final item in s.items) item.chat], open, reason: why);
  expect(
    [for (final item in s.visibleItems) item.chat],
    onScreen(s),
    reason: 'on screen: $why',
  );
  expect(
    {
      for (final column in s.visibleColumns)
        for (final item in column.items) item.chat,
    },
    containsAll(onScreen(s)),
    reason: why,
  );
  for (final chat in [...open, '#nowhere']) {
    final at = s.place(chat);
    expect(at == null, !open.contains(chat), reason: why);
    expect(s.isOpen(chat), open.contains(chat), reason: why);
    expect(s.visible(chat), onScreen(s).contains(chat), reason: why);
    if (at != null) {
      expect(
        s.spaces[at.space].columns[at.column].items[at.item].chat,
        chat,
        reason: why,
      );
    }
    // Its column is offered every other space, but for the empty one
    // when it is alone in its own.
    expect(s.moveTargets(chat), [
      for (var i = 0; at != null && i < s.spaces.length; i++)
        if (i != at.space &&
            (s.spaces[i].columns.isNotEmpty ||
                s.spaces[at.space].columns.length > 1))
          i,
    ], reason: 'move targets of $chat: $why');
  }
  // Activity elsewhere: unread conversations that are not quiet, open in other spaces.
  final elsewhere = <String>[];
  for (var i = 0; i < s.spaces.length; i++) {
    var unread = 0;
    for (final column in s.spaces[i].columns) {
      for (final item in column.items) {
        if (s.quiet(item.chat)) continue;
        final n = s.conv(item.chat).unread;
        unread += n;
        if (i != s.space && n > 0) elsewhere.add(item.chat);
      }
    }
    expect(s.unreadIn(i), unread, reason: why);
    final space = s.spaces[i];
    expect(
      s.spaceLabel(i),
      space.name ??
          (space.columns.isEmpty
              ? 'New space'
              : startsWith(s.labelName(space.columns.first.items.first.chat))),
      reason: why,
    );
  }
  expect(s.activity, elsewhere, reason: why);

  if (s.jump == null) {
    for (final (i, c) in s.shownOrder.take(99).indexed) {
      expect(s.numbers[c.id], i + 1, reason: why);
    }
    expect(s.numbers.length, s.sidebarOrder.take(99).length, reason: why);
  }
  expect(s.numbers.values.toSet().length, s.numbers.length, reason: why);
  final rows = {for (final c in s.shownOrder) c.id};
  var hidden = 0;
  for (final e in s.convs.entries) {
    final c = e.value;
    expect(c.unread, greaterThanOrEqualTo(0), reason: why);
    expect(c.selBase, inInclusiveRange(0, c.draft.length), reason: why);
    expect(c.selExtent, inInclusiveRange(0, c.draft.length), reason: why);
    if (c.quote != null) {
      expect(s.row(e.key, c.quote!), isNotNull, reason: 'quote: $why');
    }
    expect(s.readable(e.key), readable(s, e.key), reason: 'readable: $why');
    if (readable(s, e.key)) expect(c.unread, 0, reason: 'read: $why');
    if (s.archived(e.key) && !rows.contains(e.key) && !s.quiet(e.key)) {
      hidden += c.unread;
    }
  }
  expect(s.hiddenUnread, hidden, reason: why);
  final order = [for (final c in s.sidebarOrder) c.id];
  expect(order.toSet(), {for (final c in s.chats) c.id}, reason: why);
  expect(order, hasLength(s.chats.length), reason: why);
  for (final c in s.quietChannels) {
    expect(s.isOpen(c.id) || s.flagged(c.id), isFalse, reason: why);
    expect(s.conv(c.id).draft, isEmpty, reason: why);
    expect(s.loudCount(c.id), 0, reason: why);
  }
  if (s.dialog != null) expect(s.jump, isNull, reason: why);
  if (s.jump != null) expect(s.jump!.length, lessThan(2), reason: why);
  checkShared(s, why);
}

/// Follow the wire, independently of the window's wait slots. In particular,
/// losing the slot on an intervening push must fail *on that push*, even if
/// the draft survives and a subsequent refusal leaves it untouched.
class Outstanding {
  final _refreshes = <int, String>{};
  final _commands = <int, Command>{};
  final _unconfirmed = <int>{};

  Iterable<int> _for(String op) =>
      _commands.keys.where((seq) => _commands[seq]!.op == op);

  /// True only for the first delivery of a tracked answer.
  bool step(
    UiState a,
    UiEvent event,
    UiState b,
    Iterable<SendCommand> sends,
    String why,
  ) {
    String? published;
    var answered = false;
    if (event is CoreStopped) {
      _commands.clear();
      _refreshes.clear();
      _unconfirmed.clear();
    }
    if (event case CoreSnapshot(:final snapshot)) {
      final seq = snapshot.seq;
      _refreshes.remove(seq);
      final command = _commands.remove(seq);
      answered = _unconfirmed.remove(seq) || command != null;
      if (command != null &&
          command.op == 'catalog' &&
          snapshot.error == null) {
        if (command.args['action'] case {
          'op': 'publish',
          'chat': final String chat,
        }) {
          published = chat;
        }
      }
      if (snapshot.rev > a.core.rev) {
        _commands.removeWhere((seq, c) {
          if (c.op != 'catalog') return false;
          if (snapshot.localEndpoint != a.core.localEndpoint ||
              snapshot.remoteEndpoint != a.core.remoteEndpoint) {
            return true;
          }
          if (snapshot.catalog != null && snapshot.catalogError == null) {
            return false;
          }
          if (c.args['action'] case {'op': 'publish' || 'unlist'}) {
            _unconfirmed.add(seq);
          }
          return true;
        });
      }
    }
    for (final send in sends) {
      // Injected simulator traffic has no UI owner, except previews.
      if (event is Inject && send.command.op != 'preview') continue;
      if (send.command.op == 'retry') continue;
      if (event is ShowCalendar && send.command.op == 'snapshot') {
        _commands.removeWhere((seq, c) {
          if (c.args['action'] case {
            'chat': final String chat,
          } when c.op == 'calendar') {
            return chat == event.chat;
          }
          return _refreshes[seq] == event.chat;
        });
        _refreshes.removeWhere((_, chat) => chat == event.chat);
        _refreshes[send.seq] = event.chat;
      }
      _commands[send.seq] = send.command;
    }
    final catalog = _for('catalog').singleOrNull;
    expect(_for('catalog').length, lessThanOrEqualTo(1), reason: why);
    final visible = b.dialog;
    final slot = visible is CatalogDialog ? visible : b.catalogWaiting;
    expect(slot?.sent, catalog, reason: why);
    if (catalog != null) {
      expect(
        _commands[catalog]!.args['action'],
        containsPair('chat', slot!.chat),
        reason: why,
      );
    }
    final calendar = [..._for('calendar'), ..._for('snapshot')];
    expect(
      {
        for (final r in b.calendarRequests.values)
          if (!r.done) r.seq,
      },
      unorderedEquals(calendar),
      reason: why,
    );
    expect(b.browsing, unorderedEquals(_for('library')), reason: why);
    expect(b.pending.keys, unorderedEquals(_for('submit')), reason: why);
    expect(b.reacting.keys, unorderedEquals(_for('react')), reason: why);
    expect(b.filing.keys, unorderedEquals(_for('file')), reason: why);
    expect(
      b.offering,
      unorderedEquals([
        for (final seq in _for('library'))
          if (_commands[seq]!.args['action'] case {'op': 'confirm'}) seq,
      ]),
      reason: why,
    );
    checkCatalogDrafts(a, event, b, published, why);
    return answered;
  }
}

/// A draft survives view changes, refusals, unrelated receipts and
/// unlisting. Only a discard or its successful publication consumes it
/// while the chat and pair exist.
void checkCatalogDrafts(
  UiState a,
  UiEvent event,
  UiState b,
  String? published,
  String why,
) {
  for (final MapEntry(key: chat, value: draft) in a.catalogDrafts.entries) {
    final updated = b.catalogDrafts[chat];
    if (b.chat(chat) == null ||
        a.core.remoteEndpoint != b.core.remoteEndpoint ||
        a.core.localEndpoint != b.core.localEndpoint) {
      expect(updated, isNull, reason: why);
      continue;
    }
    final discarded =
        event is LeaveListing && event.discard && event.from.chat == chat;
    if (discarded || published == chat) {
      expect(updated, isNull, reason: why);
    } else if (event is CatalogChoice &&
        event.from.chat == chat &&
        (event is DraftListing ||
            event is ReviewListing ||
            event is ResumeListing)) {
      expect(updated, isNotNull, reason: why);
      if (event is ResumeListing) {
        expect(updated?.metadata, draft.metadata, reason: why);
      }
    } else {
      expect(
        updated,
        same(draft),
        reason: 'lost or replaced draft in $chat: $why',
      );
    }
  }
}

/// A review belongs to one conversation, one audience and one opening.
/// No directory data is public, even while waiting for a close receipt.
void checkShared(UiState s, String why) {
  if (s.dialog case final CalendarDialog dialog) {
    final chat = dialog.chat;
    expect(chat, focused(s), reason: why);
    expect(s.agenda?.chat, chat, reason: why);
    if (s.agenda!.original ?? s.agenda!.cancelling case final row?) {
      expect(row.chat, chat, reason: why);
      expect(row.mine, isTrue, reason: why);
    }
    for (final request in s.calendarRequests.values.where(
      (r) => r.unresolved,
    )) {
      expect(s.canSchedule(dialog, request.action), isFalse, reason: why);
    }
  } else {
    expect(s.agenda, isNull, reason: why);
  }
  for (final request in s.calendarRequests.values) {
    expect(request.seq, inInclusiveRange(1, s.nextSeq - 1), reason: why);
    expect(s.chat(request.action.chat), isNotNull, reason: why);
  }
  if (s.catalogWaiting case final waiting?) {
    expect(waiting.sent, inInclusiveRange(1, s.nextSeq - 1), reason: why);
    expect(s.chat(waiting.chat), isNotNull, reason: why);
    expect(s.dialog, isNot(isA<CatalogDialog>()), reason: why);
    expect(waiting.remote, s.core.remoteEndpoint, reason: why);
    expect(s.coreStopped, isNull, reason: why);
  }
  if (s.dialog case final CatalogDialog d when d.sent != null) {
    expect(d.page(s), isNull, reason: why);
    if (d.edit case final edit?) {
      expect(edit.review, isTrue, reason: why);
      expect(d.problem(s, edit), isNotNull, reason: why);
    }
  }
  final view = s.core.library;
  if (s.dialog case final LibraryDialog d) {
    expect(d.chat, focused(s), reason: why);
    if (s.core.networkId == null) {
      expect(d.recipient, s.core.filePeer, reason: why);
    } else {
      expect(
        d.chat == generalChannel.id || isNativeChannel(d.chat),
        isTrue,
        reason: why,
      );
      expect(d.recipient, d.chat, reason: why);
      expect(s.core.filePeer, isNull, reason: why);
      expect(s.chat(d.chat)?.encrypted, isTrue, reason: why);
    }
    expect(s.canAttachIn(d.chat), isTrue, reason: why);
    expect(s.core.fileOfferChats, contains(d.chat), reason: why);
    if (d.sent != null) {
      expect(s.browsing, contains(d.sent), reason: why);
      expect(
        s.offering.contains(d.sent),
        d.pending is LibraryConfirm,
        reason: why,
      );
    }
    if (d.pending != null) {
      expect(d.allows(s, d.pending!), isFalse, reason: why);
      expect(d.allows(s, const LibraryRefresh()), isFalse, reason: why);
    }
    // Check the actual diagnostic, including data outside the dialog.
    final diagnostic = jsonEncode(s.toJson());
    for (final secret in [
      ?d.root,
      ...?view?.page?.breadcrumbs,
      ...?view?.page?.entries.nonNulls.map((entry) => entry.name),
      ?view?.review?.id,
      ?view?.review?.blob.id,
    ]) {
      final quoted = jsonEncode(secret);
      expect(
        diagnostic,
        isNot(contains(quoted.substring(1, quoted.length - 1))),
        reason: why,
      );
    }
    if (view?.page case final page?) {
      expect(page.entries.length, lessThanOrEqualTo(200), reason: why);
      expect(d.root, isNotNull, reason: why);
    }
    if (d.review case final review?) {
      expect(review.chat, d.chat, reason: why);
      expect(review.recipient, d.recipient, reason: why);
      // A worker push can consume a confirmed review before the receipt.
      // The locked dialog must not let that authorization be used again.
      if (d.pending case LibraryConfirm(:final id)) {
        expect(id, review.id, reason: why);
        expect(d.allows(s, LibraryConfirm(id)), isFalse, reason: why);
        return;
      }
      expect(review.id, view?.review?.id, reason: why);
      expect(view?.page?.stale, isFalse, reason: why);
      final row = view!.page!.entries.nonNulls.singleWhere(
        (e) => e.name == review.filename,
      );
      expect(row.kind, isNot('folder'), reason: why);
      expect(review.blob.size, row.size, reason: why);
      expect(row.size, lessThanOrEqualTo(view.maxBytes), reason: why);
    }
  } else {
    expect(view?.page, isNull, reason: why);
    expect(view?.review, isNull, reason: why);
  }
}

/// With complete answers delivered, nothing can still need a receipt or
/// worker push. In particular an invisible catalog must not block a chat.
void checkSharedSettled(UiState s, String why) {
  checkShared(s, why);
  expect(s.pending, isEmpty, reason: why);
  expect(s.reacting, isEmpty, reason: why);
  expect(s.filing, isEmpty, reason: why);
  expect(s.stopping, isEmpty, reason: why);
  expect(s.catalogUnconfirmed, isNull, reason: why);
  expect(s.catalogWaiting, isNull, reason: why);
  if (s.dialog case CatalogDialog(:final sent)) {
    expect(sent, isNull, reason: why);
  }
  expect(s.calendarRequests.values.every((r) => r.done), isTrue, reason: why);
  if (s.dialog case LibraryDialog(:final pending)) {
    expect(pending, isNull, reason: why);
  }
  expect(s.browsing, isEmpty, reason: why);
  expect(s.offering, isEmpty, reason: why);
}
