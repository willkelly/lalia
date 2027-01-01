// Properties of the UI state machine, and the "Check" of each flow in
// the interaction reference that this slice covers.

import 'dart:convert';
import 'dart:math';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/frb/api/folders.dart' show FoldersDto;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';

import 'support/catalog.dart' show book;
import 'support/commands.dart';
import 'support/hegel.dart';
import 'support/invariants.dart';
import 'support/player.dart' show Staged;
import 'support/shared_peer.dart';
import 'support/sim.dart';
import 'support/staged_folders.dart';

const chats = [
  '#general',
  '#dev',
  '@mira',
  '@noah',
  '#woodworking',
  '#trading',
];
const drafts = [
  '',
  'hi',
  ' padded ',
  'I can bring the soldering iron.',
  '  ',
  'a\nb',
  '/msg missing private',
  '/query missing',
  '/unknown',
  '//literal',
];

class _Folders extends Staged with StagedFolders {}

/// What the core tells when these folders are shared.
FoldersDto _folders(List<String> shares) {
  final core = _Folders()
    ..shares.addAll([for (final share in shares) StagedFolder(share)])
    ..change(() {});
  return core.folders.value;
}

T pick<T>(TestCase tc, List<T> xs) => tc.draw(sampled(xs));

/// Draws a conversation, an open one more often than not.
String openChat(TestCase tc, UiState s) =>
    s.items.isNotEmpty && tc.draw(booleans(p: 0.8))
    ? pick(tc, s.items).chat
    : pick(tc, [...chats, '#nope']);

/// Draws a conversation that is not open.
String unopened(TestCase tc, Sim sim) => pick(tc, [
  for (final c in sim.s.chats)
    if (!sim.s.isOpen(c.id)) c.id,
]);

/// Draws one of the events that arrange the window (N02, N03), aimed at
/// what is open more often than not.
UiEvent drawLayoutEvent(TestCase tc, Sim sim) {
  final s = sim.s;
  String open() => openChat(tc, s);
  int delta() => pick(tc, const [-1, -1, 1, 1, 1, 2, 0]);
  // Most of the time, something that can act on the window as it is, so
  // that stacks and spaces build up; otherwise anything at all.
  if (tc.draw(booleans(p: 0.7))) {
    final sp = s.activeSpace;
    final stacked = (sp.column?.items.length ?? 0) > 1;
    final way = pick(tc, const [-1, 1]);
    return pick(tc, [
      if (s.dialog != null) ...const [Escape(), Escape(), Escape()],
      SelectChat(pick(tc, chats), beside: true),
      SelectChat(pick(tc, chats), beside: true),
      // A page is an item like a conversation, which comes by itself and can
      // be gone at any time.
      if (s.chats.isNotEmpty)
        s.film == null
            ? FilmNamed(pick(tc, const ['Trip', 'Party']))
            : pick(tc, const [
                FilmNamed('Harbour'),
                ShowPage(filmPane),
                ShowPage(filmPane, asked: false),
                ShowPage(filmPane, asked: false),
                CloseItem(filmPane),
                FocusItem(filmPane),
                FocusItem(filmPane),
                FilmNamed(null),
              ]),
      // The shared folders are pages too, and one can go while it is open.
      FoldersTold(
        _folders([
          for (final share in const ['f1', 'f2'])
            if (tc.draw(booleans(p: 0.7))) share,
        ]),
      ),
      if (s.files.isOn && s.chats.isNotEmpty) ...[
        for (final beside in const [false, true])
          OpenFiles(
            pick(tc, [
              newFilesPane,
              allFilesPane,
              folderPane('f1'),
              folderPane('f1', 'in'),
              folderPane('f2'),
            ]),
            beside: beside,
          ),
        for (final item in s.items)
          if (isFilesPane(item.chat)) CloseItem(item.chat),
      ],
      if (sp.focus + 1 < sp.columns.length) ...const [Consume(), Consume()],
      if (sp.columns.length > 1) ...[
        FocusColumn(way),
        FocusColumn(way),
        ScrollStrip(way),
      ],
      if (stacked) ...[
        const Expel(),
        FocusInStack(way),
        FocusInStack(way),
        // Uneven heights, and then a window of another height: how a
        // stack shares its lines matters most when they do not divide.
        for (var i = 0; i < 3; i++)
          MoveDivider(way * tc.draw(integers(min: 1, max: 6))),
        for (var i = 0; i < 3; i++)
          ViewportChanged(
            fit: s.fit,
            lines: tc.draw(integers(min: 12, max: 60)),
          ),
      ],
      if (s.items.length > 1) ...[
        FocusItem(pick(tc, s.items).chat),
        StackColumn(pick(tc, s.items).chat, under: pick(tc, s.items).chat),
        DragColumn(
          pick(tc, s.items).chat,
          tc.draw(integers(min: 0, max: s.spaces.length - 1)),
        ),
        MoveColumn(way),
        MoveColumn(1),
      ],
      if (s.spaces.length > 2) ...[
        SwitchSpace(way),
        SwitchSpace(way),
        RenameSpace(
          tc.draw(integers(min: 0, max: s.spaces.length - 2)),
          pick(tc, const ['Hangout', 'Meetup prep', '']),
        ),
      ],
    ]);
  }
  switch (tc.draw(integers(min: 0, max: 16))) {
    case 0 || 1:
      return const Consume();
    case 14:
      return FocusColumn(delta());
    case 15:
      return ScrollStrip(tc.draw(integers(min: -3, max: 3)));
    case 2:
      return const Expel();
    case 3 || 4:
      return FocusInStack(delta());
    case 5:
      return MoveDivider(
        tc.draw(integers(min: -30, max: 30)),
        above: tc.draw(booleans()) ? null : open(),
      );
    case 6:
      return StackColumn(open(), under: open());
    case 7 || 8:
      return SwitchSpace(delta());
    case 9 || 10:
      return MoveColumn(delta());
    case 11:
      return DragColumn(open(), tc.draw(integers(min: -1, max: 4)));
    case 12:
      return RenameSpace(
        tc.draw(integers(min: -1, max: 4)),
        pick(tc, const ['Hangout', ' Meetup prep ', '', '  ']),
      );
    case 13:
      return FocusItem(open());
    default:
      // Another conversation beside this one: the strip grows.
      return SelectChat(pick(tc, chats), beside: true);
  }
}

String drawTitle(TestCase tc) {
  final word = pick(tc, ['Meetup', 'تخطيط', '🎶', '会議']);
  return pick(tc, [
    '$word ${tc.draw(integers(min: 1, max: 9999))}',
    word * tc.draw(integers(min: 1, max: 40)),
    SharedPeer.longTitle,
  ]);
}

DateTime drawDate(TestCase tc) => DateTime.utc(
  tc.draw(integers(min: 2024, max: 2032)),
  tc.draw(integers(min: 1, max: 12)),
  tc.draw(integers(min: 1, max: 31)),
);

CalendarMoment drawMoment(TestCase tc) {
  final minutes = pick(tc, [-720, -480, -210, 0, 330, 345, 570, 840]);
  final offset = minutes * Duration.millisecondsPerMinute;
  // Straddle the local midnight closest to the fixture's timed events.
  const day = Duration.millisecondsPerDay;
  final midnight = (1800000000000 + offset + day ~/ 2) ~/ day * day;
  final delta = pick(tc, [-1, 0, 1, tc.draw(integers(min: -day, max: day))]);
  return (nowMs: midnight - offset + delta, offset: (_) => offset);
}

void checkToday(Sim sim) {
  final agenda = sim.s.agenda;
  if (agenda == null) return;
  final time = sim.calendarTime;
  final offset = time.offset(time.nowMs);
  final wall = time.nowMs + offset;
  expect(agenda.today, DateTime.fromMillisecondsSinceEpoch(wall, isUtc: true));
  const day = Duration.millisecondsPerDay;
  for (final row in sim.s.core.calendar ?? const <CalendarRow>[]) {
    final event = row.details;
    if (event == null) {
      expect(row.toJson()['unsupported'], isTrue);
      expect(row.controls, isEmpty);
      continue;
    }
    final start = wall - wall % day - (event.allDay ? 0 : offset);
    expect(
      agenda.isToday(event),
      event.startMs < start + day && event.endMs > start,
      reason: '${row.id} at $wall with offset $offset',
    );
  }
}

/// Damage only one optional view of a fresh push. Keep the real rows,
/// chat history and clock of this run, including any earlier writes.
Snapshot drawPush(TestCase tc, SharedPeer peer) {
  final wire = peer.push().toJson();
  final library = wire['library'];
  final choices = [
    'restore',
    if (wire['file_pending'] != null) 'complete',
    'calendar',
    'catalog',
    'library',
    'partial',
    'unsupported event',
    'changed reply',
    'calendar_error',
    'catalog_error',
    'bad_catalog',
    'bad_library',
    'file_peer',
    'file_offer_chats',
    if (library case {'page': Map<String, Object?>()}) 'stale',
  ];
  final key = pick(tc, choices);
  switch (key) {
    case 'complete':
      return peer.push({'file_pending': null});
    case 'calendar' || 'catalog' || 'library':
      wire.remove(key);
    case 'partial':
      if (wire['calendar'] case final List<Object?> rows) {
        wire['calendar'] = [
          ...rows,
          {'chat': '#dev', 'revision': 'future'},
        ];
      }
    case 'unsupported event':
      final mine = tc.draw(booleans());
      if (wire['calendar'] case final List<Object?> rows) {
        wire['calendar'] = [
          for (final row in rows)
            if (row is Map<String, Object?> && row['mine'] == mine)
              {...row, 'unsupported': true, 'controls': [], 'rsvp_reset': !mine}
                ..removeWhere((key, _) => key.endsWith('_ms'))
            else
              row,
        ];
      }
    case 'changed reply':
      if (wire['calendar'] case final List<Object?> rows) {
        final reply = pick(tc, Rsvp.values);
        wire['calendar'] = [
          for (final row in rows)
            if (row is Map<String, Object?> &&
                row['mine'] == true &&
                row['cancelled'] == false)
              {...row, 'rsvp': reply.name}
            else
              row,
        ];
      }
    case 'calendar_error':
      wire['calendar_error'] = 'storage';
    case 'catalog_error':
      wire['catalog_error'] = 'storage';
    case 'bad_catalog':
      if (wire['catalog'] case final Map<String, Object?> page) {
        page[pick(tc, ['rows', 'limit', 'revision'])] = false;
      }
    case 'bad_library':
      if (library is Map<String, Object?>) {
        library[pick(tc, ['page', 'controls', 'max_bytes'])] = false;
      }
    case 'file_peer':
      wire['file_peer'] = 'ef' * 32;
    case 'file_offer_chats':
      wire['file_offer_chats'] = <String>[];
    case 'stale':
      if (library case {'page': final Map<String, Object?> page}) {
        page['stale'] = true;
      }
  }
  return Snapshot.fromJson(wire);
}

/// Predict a Save from the displayed fields before inspecting its effects.
CalendarAction? expectedSave(UiState state) {
  final form = state.agenda!;
  final original = form.original;
  final start = form.instant(CalendarEdge.start);
  final last = form.instant(CalendarEdge.end);
  final description = form.fields[CalendarField.description]!;
  if (start == null || last == null) return null;
  final details = (
    title: form.fields[CalendarField.title]!,
    description: description == '' && original?.details?.description != ''
        ? null
        : description,
    allDay: form.allDay,
    startMs: start,
    endMs: last + (form.allDay ? Duration.millisecondsPerDay : 0),
  );
  if (details == original?.details || eventProblem(details) != null) {
    return null;
  }
  if (original != null) {
    if (!state.calendarCurrent(original) ||
        !original.currentFor('edit', state.core.calendar!)) {
      return null;
    }
    return CalendarAction.edit(original, details);
  }
  for (final request in state.calendarRequests.values) {
    final prior = request.action;
    if (request.unresolved &&
        prior.chat == form.chat &&
        prior.op == 'create' &&
        prior.details == details) {
      return null;
    }
  }
  return CalendarAction.create(form.chat, form.draft!, details);
}

/// Follow the buttons offered by the current paired view. Draw one
/// event at a time so a reply, layout change or Escape can intervene
/// between any two decisions, including between typing and saving.
UiEvent drawShared(TestCase tc, Sim sim) {
  final s = sim.s;
  final chat = s.activeChat!;
  switch (s.dialog) {
    case null:
      return pick(tc, [
        if (s.core.calendar != null || s.core.calendarError != null)
          ShowCalendar(chat, time: sim.calendarTime),
        ShowFiles(chat),
        AttachFile(chat),
      ]);
    case final CalendarDialog d:
      final agenda = s.agenda!;
      if (agenda.request(s)?.unresolved == true || !s.core.calendarUsable) {
        return const Escape();
      }
      if (agenda.cancelling case final row?) {
        return pick(tc, [
          Schedule(d, CalendarAction.cancel(row)),
          CalendarDecide(d, CalendarChoice.back),
        ]);
      }
      if (agenda.editing) {
        final original = agenda.original;
        return pick(tc, [
          if (original != null &&
              !original.currentFor('edit', s.core.calendar!))
            for (final row in s.core.calendar!)
              if (row.key == original.key &&
                  row.allows('edit') &&
                  s.calendarCurrent(row))
                CalendarUseLatest(d, agenda.draft!, row),
          CalendarTyped(d, CalendarField.title, drawTitle(tc)),
          CalendarTyped(
            d,
            CalendarField.title,
            pick(tc, [drawTitle(tc), '', '${SharedPeer.longTitle}!']),
          ),
          CalendarTyped(d, CalendarField.description, drawTitle(tc)),
          CalendarDecide(d, CalendarChoice.toggleAllDay),
          CalendarPicked(
            d,
            agenda.draft!,
            pick(tc, CalendarEdge.values),
            drawDate(
              tc,
            ).add(Duration(hours: tc.draw(integers(min: 0, max: 23)))),
          ),
          CalendarSave(d, agenda.draft!),
          CalendarSave(d, agenda.draft!),
          CalendarDecide(d, CalendarChoice.back),
          const Escape(),
        ]);
      }
      final rows = [
        for (final row in s.core.calendar!)
          if (row.chat == chat && row.details != null) row,
      ];
      final actions = <UiEvent>[
        for (final row in rows) ...[
          if (s.calendarCurrent(row) && row.allows('edit'))
            CalendarEdit(d, row),
          if (s.calendarCurrent(row) && row.allows('cancel'))
            CalendarCancel(d, row),
          if (s.calendarCurrent(row) && row.allows('rsvp'))
            for (final answer in Rsvp.values)
              if (answer.name != row.rsvp)
                Schedule(d, CalendarAction.rsvp(row, answer)),
        ],
      ];
      if (actions.isNotEmpty && tc.draw(booleans())) return pick(tc, actions);
      return pick(tc, [
        CalendarEdit(d),
        for (final form in s.calendarDrafts.values)
          if (form.chat == chat) CalendarResume(d, form.draft!),
        if (rows.isNotEmpty) CalendarExpand(d, pick(tc, rows)),
      ]);
    case FilesDialog(:final chat):
      return s.hasCatalog ? ShowCatalog(chat) : const Escape();
    case final CatalogDialog d:
      if (d.sent != null) return const Escape();
      if (d.edit case final edit?) {
        final data = (
          title: drawTitle(tc),
          edition: book.edition,
          episode: null,
          category: book.category,
          offerId: null,
        );
        return pick(tc, [
          if (edit.review)
            ConfirmListing(d)
          else ...[
            DraftListing(d, data),
            ReviewListing(d, data),
          ],
          LeaveListing(d, discard: tc.draw(booleans())),
        ]);
      }
      return pick(tc, [
        if (s.catalogDrafts.containsKey(d.chat)) ...[
          ResumeListing(d, asNew: tc.draw(booleans())),
          LeaveListing(d, discard: true),
        ] else
          StartListing(d),
        BrowseCatalog(d, 0),
        CatalogFiles(d),
        for (final row in d.page(s)?.rows ?? const <CatalogRow>[])
          StartListing(d, row: row, unlist: tc.draw(booleans())),
      ]);
    case FileOfferDialog():
      return s.canChooseFolder(chat) ? const BrowseLibrary() : const Escape();
    case final LibraryDialog d:
      final view = s.core.library!;
      if (d.pending != null || view.busy != null) return const Escape();
      if (d.review case final review?) {
        return LibraryAct(
          d,
          !s.diskBusy && tc.draw(booleans())
              ? LibraryConfirm(review.id)
              : const LibraryCancel(),
        );
      }
      if (view.review != null) return LibraryAct(d, const LibraryCancel());
      if (view.page case final page?) {
        final entry = page.entries.isEmpty ? null : pick(tc, page.entries);
        return LibraryAct(
          d,
          pick(tc, [
            const LibraryRefresh(),
            if (page.breadcrumbs.isNotEmpty) LibraryUp(page),
            if (!page.stale)
              LibraryPageTo(page, min(page.total, page.offset + 200)),
            if (entry != null && !page.stale) ...[
              if (entry.kind == 'folder') LibraryEnter(page, entry.name),
              LibraryMeasure(page, entry.name, chat),
            ],
          ]),
        );
      }
      return LibraryAct(d, const LibraryChoose(SharedPeer.folder));
    default:
      return const Escape();
  }
}

/// Draws an event that makes sense in [sim]'s state more often than not.
UiEvent drawEvent(TestCase tc, Sim sim) {
  final s = sim.s;
  if (sim.answers != null &&
      s.chat(s.activeChat ?? '') != null &&
      tc.draw(booleans(p: s.dialog == null ? 0.2 : 0.55))) {
    return drawShared(tc, sim);
  }
  String chat() => pick(tc, [...chats, '#nope']);
  final rows = s.core.rows;
  (String, String) row() => rows.isEmpty
      ? ('#dev', 'none')
      : (() {
          final r = pick(tc, rows);
          return (r.chat, r.id);
        })();
  final beside = tc.draw(booleans(p: 0.3));
  switch (tc.draw(integers(min: 0, max: 45))) {
    case 0:
      return SelectChat(chat(), beside: beside);
    case 1:
      return GoToNumber(tc.draw(integers(min: 0, max: 30)), beside: beside);
    case 2:
      return FocusItem(openChat(tc, s));
    case 3:
      return CloseItem(openChat(tc, s));
    case 4 || 5:
      final text = pick(tc, drafts);
      return DraftChanged(
        chat(),
        text,
        tc.draw(integers(min: -1, max: text.length + 1)),
        tc.draw(integers(min: -1, max: text.length + 1)),
      );
    case 6 || 7:
      return Submit(tc.draw(booleans()) ? (s.activeChat ?? chat()) : chat());
    case 8:
      final (c, id) = row();
      return RetrySend(c, id);
    case 9:
      // Often on a message with a reaction still unanswered, so that
      // quick toggles of one emoji or two overlap.
      final waiting = s.reacting.values.toList();
      final (c, id) = waiting.isNotEmpty && tc.draw(booleans(p: 0.7))
          ? (() {
              final r = pick(tc, waiting);
              return (r.chat, r.msg);
            })()
          : row();
      return ToggleReaction(c, id, pick(tc, const ['❤️', '👍']));
    case 10:
      final (c, id) = row();
      return Reply(c, id);
    case 11:
      if (tc.draw(booleans())) return CancelQuote(chat());
      // Mostly where a recovered draft waits, wherever that is open.
      final waiting = [
        for (final e in s.convs.entries)
          if (e.value.otherDrafts.isNotEmpty) e.key,
      ];
      return NextDraft(
        waiting.isNotEmpty && tc.draw(booleans(p: 0.8))
            ? pick(tc, waiting)
            : chat(),
      );
    case 12:
      return const Escape();
    case 13:
      return tc.draw(booleans())
          ? const OpenOverview()
          : OverviewChoose(openChat(tc, s));
    case 14:
      return OpenPicker(beside: beside);
    case 15:
      return PickerQuery(pick(tc, const ['', 'wood', 'DEV', '@', 'zzz']));
    case 16:
      return PickerChoose(
        chat: tc.draw(booleans()) ? null : chat(),
        beside: beside,
      );
    case 17:
      return const OpenLink('https://example.org/');
    case 18:
      return ToggleGroup(archived: tc.draw(booleans()));
    case 19:
      return const JumpStart();
    case 20:
      return JumpDigit(tc.draw(integers(min: 0, max: 9)), beside: beside);
    case 21:
      return tc.draw(booleans())
          ? const JumpCancel()
          : JumpTimeout(tc.draw(integers(min: 0, max: s.jumpToken + 1)));
    case 22:
      return Navigate(pick(tc, Nav.values));
    case 23:
      return tc.draw(booleans())
          ? Scrolled(chat(), atEnd: tc.draw(booleans()))
          : JumpToLatest(chat());
    case 24:
      return switch (tc.draw(integers(min: 0, max: 2))) {
        0 => WindowFocusChanged(tc.draw(booleans())),
        // Any size of window, from none at all.
        1 => ViewportChanged(
          fit: tc.draw(integers(min: 0, max: 4)),
          lines: pick(tc, const [-1, 0, 11, 17, 28, 39, 40, 60]),
        ),
        _ => DrawerChanged(tc.draw(booleans())),
      };
    case 25:
      // The sidebar as a drawer over the chat, as a narrow window has it.
      return tc.draw(booleans(p: 0.3))
          ? ViewportChanged(fit: s.narrow ? 2 : 1, lines: s.lines)
          : DrawerChanged(s.narrow || !s.drawerOpen);
    case 26:
      // A stale jump timer, or the current one.
      return JumpTimeout(tc.draw(integers(min: 0, max: s.jumpToken)));
    case 27:
      // A message arrives in the conversation being looked at.
      return Inject(
        Command.incoming(
          chat: s.activeChat ?? chat(),
          id: 'in${rows.length}',
          author: 'mira',
          text: 'yo',
        ),
      );
    case >= 32:
      return drawLayoutEvent(tc, sim);
    case 28:
      // What a file's card, the files list and the Simulate bar do.
      final files = s.core.files ?? const <FileRow>[];
      final FileKey key = files.isEmpty || tc.draw(booleans(p: 0.1))
          ? (chat: chat(), sender: pick(tc, ['mira', 'will']), id: 'case')
          : (() {
              final f = pick(tc, files);
              return (chat: f.chat, sender: f.sender, id: f.id);
            })();
      return switch (tc.draw(integers(min: 0, max: 5))) {
        0 => ShowFiles(chat()),
        1 => RevealFile(key),
        2 => FileRevealed(tc.draw(integers(min: 0, max: s.revealToken))),
        _ => FileAct(
          key,
          pick(tc, const [
            'download',
            'cancel',
            'open',
            'export',
            'revoke',
            '',
          ]),
        ),
      };
    default:
      // Simulated network events, aimed at rows that exist.
      final ids = [...idPool, for (final r in rows) r.id];
      final c = drawCommand(
        tc,
        ids: ids,
        damage: false,
        aim: rows,
        files: s.core.files,
      )..remove('seq');
      final op = c.remove('op') as String;
      return Inject(Command(op, c));
  }
}

/// The drafts and quotes that exist; a conversation not yet known and an
/// empty one are the same.
Map<String, String> draftsOf(UiState s) => {
  for (final e in s.convs.entries)
    if (e.value.draft.isNotEmpty) e.key: e.value.draft,
};
Map<String, String> quotesOf(UiState s) => {
  for (final e in s.convs.entries)
    if (e.value.quote != null) e.key: e.value.quote!,
};
String layout(UiState s) => jsonEncode({
  'spaces': [for (final sp in s.spaces) sp.toJson()],
  'space': s.space,
  'dialog': s.dialog?.toJson(),
  'jump': s.jump,
  'groups': [s.quietOpen, s.archivedOpen],
  'drawer': s.drawerOpen,
});

/// The state as text, for "nothing changed".
String whole(UiState s) => jsonEncode(s.toJson());

/// Each open conversation's visit history.
Map<String, Object?> histories(UiState s) => {
  for (final item in s.items) item.chat: item.toJson()..remove('weight'),
};

/// The names of the spaces that hold anything.
List<String?> names(UiState s) => [
  for (final sp in s.spaces)
    if (sp.columns.isNotEmpty) sp.name,
];

/// Where [chat] is in an arrangement: its space, column and item.
(int, int, int)? at(List<List<List<String>>> arr, String? chat) {
  for (var i = 0; i < arr.length; i++) {
    for (var j = 0; j < arr[i].length; j++) {
      final k = chat == null ? -1 : arr[i][j].indexOf(chat);
      if (k >= 0) return (i, j, k);
    }
  }
  return null;
}

/// [arr] without the columns and spaces that were left empty.
List<List<List<String>>> tidy(List<List<List<String>>> arr) => [
  for (final sp in arr)
    if (sp.any((c) => c.isNotEmpty))
      [
        for (final c in sp)
          if (c.isNotEmpty) c,
      ],
];

/// Every column of the window, in order.
List<Col> columns(UiState s) => [for (final sp in s.spaces) ...sp.columns];

/// The conversation with focus in the column at [j] of the space at [i].
String focusIn(UiState s, int i, int j) => s.spaces[i].columns[j].item.chat;

/// What [SelectChat], a number and a jump must do with a conversation
/// that exists: go to it wherever it is open, in any space, and else
/// open it here, in the active item or in a new column beside it.
void checkSelect(UiState a, UiState b, String chat, bool beside, String why) {
  final arr = arrangement(a);
  final here = at(arr, focused(a));
  if (a.isOpen(chat)) {
    expect(arrangement(b), arr, reason: 'reopened $chat: $why');
    expect(focused(b), chat, reason: why);
  } else if (here == null) {
    expect(arrangement(b), [
      [
        [chat],
      ],
    ], reason: why);
  } else if (beside) {
    // Opening a neighbour keeps the original chat focused; the new
    // column is the next one to the right.
    arr[here.$1].insert(here.$2 + 1, [chat]);
    expect(arrangement(b), arr, reason: 'beside: $why');
    expect(focused(b), focused(a), reason: why);
    // What was just opened is there to be seen, wherever the strip was.
    if (b.fit > 1) {
      expect(onScreen(b), contains(chat), reason: 'beside, unseen: $why');
    }
  } else {
    arr[here.$1][here.$2][here.$3] = chat;
    expect(arrangement(b), arr, reason: 'replaced: $why');
    expect(focused(b), chat, reason: why);
  }
  expect(names(b), names(a), reason: why);
  if (b.chat(chat) != null) {
    expect(b.shownOrder.map((c) => c.id), contains(chat), reason: why);
  }
}

/// The completed result belongs to this opening. A pending write, or
/// a result from another conversation, outlives it.
UiState withoutAgenda(UiState a) {
  final expected = a.copy()
    ..dialog = null
    ..agenda = null;
  if (a.agenda case final form? when form.dirty) {
    expected.calendarDrafts[form.draft!] = form;
  }
  expected.calendarRequests.removeWhere(
    (_, r) => !r.retain && r.action.chat == a.agenda!.chat,
  );
  return expected;
}

/// On leaving the owning pane only its transient view goes away.
/// A folder needs one close, in addition to any outstanding work.
UiState afterFocusChange(UiState a, UiState b) {
  if (focused(a) == focused(b)) return a;
  switch (a.dialog) {
    case CalendarDialog():
      return withoutAgenda(a);
    case LibraryDialog():
      return a.copy()
        ..dialog = null
        ..browsing.add(a.nextSeq)
        ..nextSeq = a.nextSeq + 1;
    case FileOfferDialog():
      return a.copy()..dialog = null;
    default:
      return a;
  }
}

/// The only item showed a page, which is closed or gone.
void checkPageGone(UiState a, UiState b, String why) {
  expect(b.items, hasLength(1), reason: why);
  expect(b.chat(focused(b)!), isNotNull, reason: 'a conversation: $why');
  expect(names(b), names(a), reason: why);
}

/// A page comes to the screen like anything that is opened beside, or goes to
/// where it is open. It takes the keyboard only if it is [asked] for, or if
/// nothing else fits.
void checkPage(UiState a, UiState b, String why, {required bool asked}) {
  expect(b.visible(filmPane), isTrue, reason: 'on the screen: $why');
  final there = onScreen(a).contains(filmPane);
  if (there) {
    expect(arrangement(b), arrangement(a), reason: why);
  } else if (!a.narrow && !asked) {
    checkSelect(a, b, filmPane, true, why);
  }
  if (asked) {
    expect(b.dialog, isNull, reason: 'over it: $why');
    expect(b.drawerOpen, isFalse, reason: 'over it: $why');
    if (a.dialog case final form? when form.holds(a)) {
      expect(b.aside, isNotEmpty, reason: 'what was typed: $why');
    }
  }
  if (asked || a.narrow) {
    expect(focused(b), filmPane, reason: 'asked for: $why');
  } else if (there || !a.isOpen(filmPane)) {
    expect(focused(b), focused(a), reason: 'the keyboard stays: $why');
  }
}

/// What the layout events of N02 and N03 must do.
void checkLayoutStep(UiState a, UiEvent e, UiState b, String why) {
  final arr = arrangement(a);
  final active = focused(a);
  final here = at(arr, active);
  void unchanged() => expect(whole(b), whole(a), reason: 'did something: $why');

  // Closing or moving never loses what belongs to a conversation: its
  // draft, selection, quote, scroll and, unless it is now being read,
  // its unread count.
  for (final c in a.convs.keys) {
    final was = a.conv(c).toJson();
    if (readable(b, c)) was['unread'] = 0;
    expect(b.conv(c).toJson(), was, reason: 'session state of $c: $why');
  }
  // Nor an item's history, nor anything that is not layout.
  final closed = e is CloseItem ? e.chat : null;
  if (closed != null && a.page(closed) != null && a.items.length == 1) {
    // The last one leaves its place to a conversation.
    if (a.isOpen(closed)) return checkPageGone(a, b, why);
  }
  expect(
    histories(b),
    histories(a)..removeWhere((c, _) => c == closed && a.items.length > 1),
    reason: 'histories: $why',
  );
  Map<String, Object?> rest(UiState s) => s.toJson()
    ..remove('spaces')
    ..remove('space')
    ..remove('convs')
    ..remove('fit')
    ..remove('lines')
    // A view of the files that is closed takes its question with it.
    ..remove('files')
    ..remove('nextId')
    ..remove('nextSeq');
  expect(
    jsonEncode(rest(b)),
    jsonEncode(rest(afterFocusChange(a, b))),
    reason: why,
  );
  final kept = {for (final item in b.items) ...item.visits.where(isFilesPane)};
  final views = b.files.views.keys.toSet();
  final picker = b.dialog;
  final searches =
      b.files.isOn &&
      b.coreStopped == null &&
      picker is PickerDialog &&
      picker.chat == null &&
      const {PickerFilter.all, PickerFilter.files}.contains(picker.filter) &&
      picker.query.trim().isNotEmpty;
  expect(views.remove('files:found'), searches, reason: 'picker: $why');
  expect(views, kept, reason: 'views of files: $why');
  for (final key in kept) {
    expect(b.files.views[key], a.files.views[key], reason: '$key: $why');
  }
  if (e is! ViewportChanged) {
    expect([b.fit, b.lines], [a.fit, a.lines], reason: why);
  }
  // Heights are remembered: only moving a divider or stacking a column
  // changes the share of an item that has others above or below it.
  if (e is! MoveDivider && e is! Consume && e is! StackColumn) {
    final weights = {for (final item in a.items) item.chat: item.weight};
    for (final c in columns(b)) {
      if (c.items.length == 1) continue;
      for (final item in c.items) {
        expect(item.weight, weights[item.chat], reason: 'heights: $why');
      }
    }
  }

  switch (e) {
    case FocusItem(:final chat):
      // A click on an item gives it the keyboard, and that is all.
      final to = at(arr, chat);
      if (to == null) return unchanged();
      expect(focused(b), chat, reason: why);
      expect(arrangement(b), arr, reason: why);
      expect(names(b), names(a), reason: why);
      expect(remembered(b), remembered(a)..[to.$1] = chat, reason: why);
    case CloseItem(:final chat):
      // The last item in the window stays.
      final gone = at(arr, chat);
      if (gone == null || a.items.length < 2) return unchanged();
      final (i, j, k) = gone;
      final stack = arr[i][j];
      // In its stack the item above takes over, in its strip the column
      // to the left, among the spaces the one above; the next one when
      // there is none before.
      final heir = stack.length > 1
          ? stack[k > 0 ? k - 1 : 1]
          : arr[i].length > 1
          ? focusIn(a, i, j > 0 ? j - 1 : 1)
          : remembered(a)[i > 0 ? i - 1 : 1];
      expect(focused(b), chat == active ? heir : active, reason: why);
      if (stack.length > 1 && focusIn(a, i, j) == chat) {
        // The remaining item takes the column's focus, on screen or not.
        expect(b.place(heir)!.item, b.spaces[i].columns[j].focus, reason: why);
      }
      stack.removeAt(k);
      expect(arrangement(b), tidy(arr), reason: why);
      // A space left empty goes, and its name with it.
      final emptied = arr[i].length == 1 && stack.isEmpty;
      expect(
        names(b),
        emptied ? (names(a)..removeAt(i)) : names(a),
        reason: 'names: $why',
      );
    case FocusInStack(:final delta):
      if (a.dialog != null || here == null) return unchanged();
      final to = here.$3 + delta;
      final stack = arr[here.$1][here.$2];
      if (to < 0 || to >= stack.length || delta == 0) return unchanged();
      expect(focused(b), stack[to], reason: why);
      expect(arrangement(b), arr, reason: why);
      expect(b.space, a.space, reason: why);
    case FocusColumn() || ScrollStrip():
      expect(arrangement(b), arr, reason: why);
      expect(names(b), names(a), reason: why);
      expect(b.space, a.space, reason: why);
      for (var i = 0; i < a.spaces.length; i++) {
        if (i == a.space) continue;
        expect(b.spaces[i].toJson(), a.spaces[i].toJson(), reason: why);
      }
      if (here == null) return unchanged();
      final sp = a.spaces[a.space];
      // How many columns fit beside one of its width.
      int room(int column) => switch (sp.columns[column].width) {
        ColumnWidth.full => 1,
        ColumnWidth.half || ColumnWidth.wide => min(a.fit, 2),
        ColumnWidth.automatic => a.fit,
      };
      var focus = sp.focus;
      var first = sp.first;
      if (e is FocusColumn) {
        // The keys move focus to the neighbour.  A dialog has the keyboard.
        final to = focus + e.delta;
        if (a.dialog != null || to < 0 || to >= sp.columns.length) {
          return unchanged();
        }
        focus = to;
      } else if (e is ScrollStrip) {
        // The pointer scrolls the strip, no further than its ends, and
        // focus moves only as far as keeps it on screen.
        final fit = room(focus);
        first = min(max(first + e.columns, 0), max(0, sp.columns.length - fit));
        if (focus < first) focus = first;
        if (focus >= first + fit) focus = first + fit - 1;
      }
      // Then the strip scrolls only as far as shows the focused column, and
      // leaves no place empty at its end.
      final fit = room(focus);
      if (focus < first) first = focus;
      if (focus >= first + fit) first = focus - fit + 1;
      first = min(first, max(0, sp.columns.length - fit));
      expect(b.spaces[b.space].first, first, reason: 'scrolled: $why');
      // A column that gets focus shows the item it last had focused.
      expect(focused(b), focusIn(a, a.space, focus), reason: why);
    case Consume() || StackColumn():
      // Alt+[ takes the column to the right of the focused one; a drop
      // names both columns.  A dialog has the keyboard, not the mouse.
      final from = e is StackColumn
          ? at(arr, e.chat)
          : here == null || a.dialog != null
          ? null
          : at(arr, arr[here.$1].elementAtOrNull(here.$2 + 1)?.first);
      final onto = e is StackColumn ? at(arr, e.under) : here;
      if (from == null || onto == null) return unchanged();
      final source = arr[from.$1][from.$2];
      final target = arr[onto.$1][onto.$2];
      if (source == target || target.length == maxStack) return unchanged();
      // Below the items already there, top first, up to three in all.
      final moved = source.take(maxStack - target.length).toList();
      target.addAll(moved);
      source.removeRange(0, moved.length);
      final emptied = source.isEmpty && arr[from.$1].length == 1;
      expect(arrangement(b), tidy(arr), reason: why);
      // Focus stays where it was.
      expect(focused(b), active, reason: why);
      expect(
        names(b),
        emptied ? (names(a)..removeAt(from.$1)) : names(a),
        reason: 'names: $why',
      );
      // The height is split evenly.
      final where = b.place(target.first)!;
      final stack = b.spaces[where.space].columns[where.column];
      expect({for (final item in stack.items) item.weight}, {1}, reason: why);
    case Expel():
      if (a.dialog != null || here == null) return unchanged();
      final stack = arr[here.$1][here.$2];
      if (stack.length < 2) return unchanged();
      // Into a column of its own, to the right, and it keeps focus.
      stack.removeAt(here.$3);
      arr[here.$1].insert(here.$2 + 1, [active!]);
      expect(arrangement(b), arr, reason: why);
      expect(focused(b), active, reason: why);
      expect(names(b), names(a), reason: why);
    case MoveDivider(:final lines, :final above):
      expect(arrangement(b), arr, reason: why);
      expect(remembered(b), remembered(a), reason: why);
      expect(b.space, a.space, reason: why);
      final item = above == null && a.dialog != null
          ? null
          : at(arr, above ?? active);
      if (item == null) return unchanged();
      final n = columns(a).indexWhere(
        (c) => c.items.any((i) => i.chat == arr[item.$1][item.$2][item.$3]),
      );
      final before = a.heights(columns(a)[n]);
      // The keys move the divider below the focused item, or the one
      // above it when it is the lowest.
      final i = above == null
          ? min(item.$3, arr[item.$1][item.$2].length - 2)
          : item.$3;
      if (before == null || i < 0 || i + 1 >= before.length) return unchanged();
      // As far as asked, but never into either neighbour's six lines.
      final by = lines.clamp(
        minItemLines - before[i],
        before[i + 1] - minItemLines,
      );
      if (by == 0) return unchanged();
      expect(
        b.heights(columns(b)[n]),
        [...before]
          ..[i] += by
          ..[i + 1] -= by,
        reason: 'divider: $why',
      );
      // And no other column's.
      for (var m = 0; m < columns(a).length; m++) {
        if (m == n) continue;
        expect(
          [for (final item in columns(b)[m].items) item.weight],
          [for (final item in columns(a)[m].items) item.weight],
          reason: why,
        );
      }
    case SwitchSpace(:final delta):
      final to = a.space + delta;
      // The empty space at the bottom is not somewhere to go.
      if (a.dialog != null || to < 0 || to >= arr.length || delta == 0) {
        return unchanged();
      }
      // The space is shown exactly as it was left: its focused column
      // and item, and where its strip was scrolled to.
      expect(b.space, to, reason: why);
      expect(focused(b), remembered(a)[to], reason: why);
      expect(
        [for (final sp in b.spaces) sp.toJson()],
        [for (final sp in a.spaces) sp.toJson()],
        reason: why,
      );
    case MoveColumn() || DragColumn():
      // The keys move the focused column to the next space; a drag in
      // Overview names the column and the row.
      final from = e is DragColumn
          ? at(arr, e.chat)
          : a.dialog != null
          ? null
          : here;
      final to = switch (e) {
        DragColumn(:final space) => space,
        MoveColumn(:final delta) => a.space + delta,
        _ => -1,
      };
      // The space below the last is the empty one: a column moved there
      // starts a new space, unless that would only renumber its own.
      if (from == null ||
          to < 0 ||
          to > arr.length ||
          to == from.$1 ||
          (to == arr.length && arr[from.$1].length == 1)) {
        return unchanged();
      }
      final (i, j, _) = from;
      final wasFocus = a.spaces[i].focus == j;
      final emptied = arr[i].length == 1;
      final fresh = to == arr.length;
      final column = arr[i].removeAt(j);
      // It arrives to the right of the column that space had focused.
      if (fresh) {
        arr.add([column]);
      } else {
        arr[to].insert(a.spaces[to].focus + 1, column);
      }
      expect(arrangement(b), tidy(arr), reason: why);
      // The whole stack moves, and whichever item had the keyboard
      // still has it: with the keys, that is the column that moved.
      expect(focused(b), active, reason: why);
      expect(names(b), [
        for (var n = 0; n < names(a).length; n++)
          if (n != i || !emptied) names(a)[n],
        if (fresh) null,
      ], reason: 'names: $why');
      // Each space remembers its focus, except that the column that
      // arrives with the keyboard has it, and the space a focused column
      // left remembers the column to its left, or the next when it was
      // the first.
      final moving = focusIn(a, i, j);
      final takes = column.contains(active);
      expect(remembered(b), [
        for (var n = 0; n < remembered(a).length; n++)
          if (n == to && takes)
            active
          else if (n != i || !wasFocus)
            remembered(a)[n]
          else if (!emptied)
            focusIn(a, i, j > 0 ? j - 1 : 1),
        if (fresh) moving,
      ], reason: 'remembered: $why');
    case RenameSpace(:final space, :final name):
      if (space < 0 || space >= arr.length) return unchanged();
      // Clearing the name restores the summary, not a saved name.
      final trimmed = name.trim();
      expect(
        b.spaces[space].name,
        trimmed.isEmpty ? null : trimmed,
        reason: why,
      );
      expect(
        whole(b.copy()..spaces[space].name = a.spaces[space].name),
        whole(a),
        reason: why,
      );
    case ViewportChanged(:final fit, :final lines):
      expect([b.fit, b.lines], [max(1, fit), max(0, lines)], reason: why);
      expect(arrangement(b), arr, reason: why);
      expect(remembered(b), remembered(a), reason: why);
      expect(b.space, a.space, reason: why);
      expect(names(b), names(a), reason: why);
    default:
      break;
  }
}

/// What one event may and may not change.
void checkStep(
  UiState a,
  UiEvent e,
  UiState b,
  List<Effect> fx,
  String why,
  Outstanding outstanding,
) {
  final sends = fx.whereType<SendCommand>();
  expect(b.nextSeq, a.nextSeq + sends.length, reason: why);
  for (final (i, send) in sends.indexed) {
    expect(send.seq, a.nextSeq + i, reason: why);
  }
  final answered = outstanding.step(a, e, b, sends, why);
  if (focused(a) != focused(b) &&
      (a.dialog is CalendarDialog ||
          a.dialog is LibraryDialog ||
          a.dialog is FileOfferDialog)) {
    expect(b.dialog, isNull, reason: why);
    if (a.calendarRequest?.done == false) {
      expect(b.calendarRequest, same(a.calendarRequest), reason: why);
    }
  }
  if (a.dialog is LibraryDialog && b.dialog is! LibraryDialog) {
    final close = fx
        .whereType<SendCommand>()
        .where((f) => f.command.op == 'library')
        .single;
    expect(close.seq, a.nextSeq, reason: why);
    expect(b.browsing, contains(close.seq), reason: why);
    expect(close.command.args, {
      'action': {'op': 'close'},
    }, reason: why);
    fx = [...fx]..remove(close);
  }
  if (e is FocusItem ||
      e is CloseItem ||
      e is FocusInStack ||
      e is FocusColumn ||
      e is ScrollStrip ||
      e is Consume ||
      e is StackColumn ||
      e is Expel ||
      e is MoveDivider ||
      e is SwitchSpace ||
      e is MoveColumn ||
      e is DragColumn ||
      e is RenameSpace ||
      e is ViewportChanged) {
    // Arranging sends nothing, but the core hears which views of the
    // files are open.
    expect(fx.where((f) => f is! CallFolders), isEmpty, reason: why);
    checkLayoutStep(a, e, b, why);
  }

  // No number moves between the two digits of Alt+J.
  if (a.jump != null && b.jump != null) {
    expect(b.numbers, a.numbers, reason: why);
  }

  // Text only changes where the person typed or sent.
  final touched = switch (e) {
    DraftChanged(:final chat) ||
    Submit(:final chat) ||
    NextDraft(:final chat) => chat,
    _ => null,
  };
  final restoring = e is CoreSnapshot || e is CoreStopped;
  for (final c in a.convs.keys) {
    if (c == touched || restoring) continue;
    expect(b.conv(c).draft, a.conv(c).draft, reason: 'draft of $c: $why');
  }

  // Unread counts drop only by being read.
  for (final c in a.convs.keys) {
    if (b.conv(c).unread < a.conv(c).unread) {
      expect(readable(b, c), isTrue, reason: 'unread of $c dropped: $why');
    }
    if (b.conv(c).unread > a.conv(c).unread) {
      expect(e, isA<CoreSnapshot>(), reason: why);
    }
  }

  switch (e) {
    case CoreSnapshot(:final snapshot):
      // Arriving messages leave focus, layout and text alone.
      if (a.items.isNotEmpty) {
        // An accepted share closes the browser. Other receipts can
        // update the view, never retarget it.
        var before = a;
        final receipt = switch (a.dialog) {
          CatalogDialog(:final sent) => sent != null && snapshot.seq == sent,
          LibraryDialog(:final sent, :final pending) =>
            pending != null &&
                (sent != null
                    ? snapshot.seq == sent
                    : snapshot.rev > a.core.rev &&
                          a.core.library?.busy != null &&
                          snapshot.library?.busy == null),
          _ => false,
        };
        if (snapshot.rev > a.core.rev &&
            a.dialog is LibraryDialog &&
            (snapshot.library == null ||
                snapshot.filePeer != a.core.filePeer ||
                snapshot.fileOfferChats?.contains(a.activeChat) != true)) {
          expect(b.dialog, isA<LibraryUnavailableDialog>(), reason: why);
          expect(b.core.library?.page, isNull, reason: why);
          expect(b.core.library?.review, isNull, reason: why);
          before = a.copy()..dialog = b.dialog;
        } else if (a.dialog case CatalogDialog(:final chat)
            when snapshot.rev > a.core.rev &&
                (snapshot.catalog == null || snapshot.catalogError != null)) {
          before = a.copy()..dialog = FilesDialog(chat);
        } else if (receipt) {
          if (a.dialog case LibraryDialog(
            pending: LibraryConfirm(),
          ) when snapshot.error == null) {
            expect(b.dialog, isNull, reason: why);
          } else {
            expect(b.dialog.runtimeType, a.dialog.runtimeType, reason: why);
            if (a.dialog case LibraryDialog(
              sent: null,
              pending: final action?,
            )) {
              expect(
                b.dialog,
                isA<LibraryDialog>().having(
                  (d) => d.pending,
                  'pending',
                  isNull,
                ),
                reason: 'idle after ${action.op}: $why',
              );
            }
            expect(
              b.dialog!.toJson()['chat'],
              a.dialog!.toJson()['chat'],
              reason: why,
            );
          }
          before = a.copy()..dialog = b.dialog;
          if (a.dialog is CatalogDialog &&
              const {
                'conflicting_listing',
                'unknown_listing',
              }.contains(snapshot.error)) {
            final refresh = fx
                .whereType<SendCommand>()
                .where((f) => f.command.op == 'catalog')
                .single;
            expect(
              refresh.command.args['action'],
              containsPair('op', 'browse'),
              reason: why,
            );
            fx = [...fx]..remove(refresh);
          }
        } else if (a.dialog
            case LibraryDialog(
              review: LibraryReview(),
              pending: null,
              :final chat,
            )
            when snapshot.rev > a.core.rev &&
                snapshot.library?.page?.stale == true) {
          expect(
            b.dialog,
            isA<LibraryDialog>()
                .having((d) => d.chat, 'chat', chat)
                .having((d) => d.review, 'review', isNull)
                .having((d) => d.problem, 'reason', isNotEmpty),
            reason: why,
          );
          before = a.copy()..dialog = b.dialog;
        } else if (a.filing[snapshot.seq] case (:final file, :final op)?
            when answered &&
                snapshot.simulated &&
                snapshot.error == null &&
                const {'open', 'export', 'verify'}.contains(op) &&
                (a.dialog == null || a.dialog is FilesDialog)) {
          // The simulator shows which file it would have opened or saved.
          final name = b.file(file)?.filename ?? file.id;
          expect(
            b.dialog,
            isA<FileDemoDialog>()
                .having((d) => d.filename, 'filename', name)
                .having((d) => d.op, 'operation', op),
            reason: why,
          );
          before = a.copy()..dialog = b.dialog;
        }
        expect(layout(b), layout(before), reason: 'snapshot moved focus: $why');
      }
      if (snapshot.error == null) {
        expect(draftsOf(b), draftsOf(a), reason: why);
        expect(quotesOf(b), quotesOf(a), reason: why);
      }
      // Nothing is sent for it, but the core hears which views of the
      // files are open.
      expect(fx.where((f) => f is! CallFolders), isEmpty, reason: why);
      if (snapshot.rev > a.core.rev && a.baseline) {
        final known = {for (final r in a.core.rows) (r.chat, r.id)};
        for (final c in a.convs.keys) {
          final arrived = snapshot.rows
              .where(
                (r) =>
                    r.chat == c &&
                    !r.outgoing &&
                    !known.contains((r.chat, r.id)),
              )
              .length;
          expect(
            b.conv(c).unread,
            readable(b, c) ? 0 : a.conv(c).unread + arrived,
            reason: 'unread of $c: $why',
          );
        }
      } else if (snapshot.rev <= a.core.rev) {
        if (!answered) {
          expect(whole(b), whole(a), reason: why);
          expect(b.core, same(a.core), reason: why);
          expect(fx, isEmpty, reason: why);
        } else {
          // First receipt, old view. Closing a browser also drops its
          // private directory; the rest must be precisely the newest view.
          final closed = a.dialog is LibraryDialog && b.dialog == null;
          expect(
            b.core.toJson(),
            (closed ? a.core.forgetFolder : a.core).toJson(),
            reason: why,
          );
          for (final chat in a.convs.keys) {
            expect(
              b.conv(chat).unread,
              readable(b, chat) ? 0 : a.conv(chat).unread,
              reason: why,
            );
          }
        }
      }
    case Submit(:final chat):
      final sends = fx.whereType<SendCommand>().toList();
      final draft = a.conv(chat).draft;
      final enabled =
          a.dialog == null &&
          a.jump == null &&
          !a.drawerOpen &&
          onScreen(a).contains(chat) &&
          a.coreStopped == null &&
          draft.trim().isNotEmpty;
      // The generated single-slash drafts are all invalid in this directory.
      final invalid = draft.startsWith('/') && !draft.startsWith('//');
      if (enabled && invalid) {
        expect(sends, isEmpty, reason: why);
        expect(b.dialog, isNull, reason: why);
        expect(b.conv(chat).commandError, isNotEmpty, reason: why);
        final expected = a.copy();
        expected.conv(chat).commandError = b.conv(chat).commandError;
        expect(whole(b), whole(expected), reason: why);
      } else if (enabled) {
        expect(sends, hasLength(1), reason: why);
        final args = sends.single.command.args;
        expect(sends.single.command.op, 'submit', reason: why);
        expect(args['chat'], chat, reason: why);
        expect(
          args['text'],
          draft.startsWith('//') ? draft.substring(1) : draft,
          reason: why,
        );
        expect(args['reply'], a.conv(chat).quote, reason: why);
        expect(a.row(chat, args['id']! as String), isNull, reason: why);
        expect(b.conv(chat).draft, '', reason: why);
        expect(b.conv(chat).quote, isNull, reason: why);
      } else {
        expect(sends, isEmpty, reason: why);
        expect(jsonEncode(b.toJson()), jsonEncode(a.toJson()), reason: why);
      }
    case NextDraft(:final chat):
      final was = a.conv(chat);
      if (!a.convs.containsKey(chat) ||
          was.otherDrafts.isEmpty ||
          !a.isOpen(chat) ||
          a.drawerOpen ||
          a.dialog != null ||
          a.jump != null) {
        expect(jsonEncode(b.toJson()), jsonEncode(a.toJson()), reason: why);
        break;
      }
      // The oldest recovered draft comes into the composer whole, and
      // its item takes the keyboard wherever it is open.
      final next = was.otherDrafts.first;
      final now = b.conv(chat);
      expect(focused(b), chat, reason: why);
      expect(arrangement(b), arrangement(a), reason: why);
      expect(
        (now.draft, now.quote, now.selBase, now.selExtent),
        (next.text, next.quote, next.base, next.extent),
        reason: why,
      );
      // What was in the composer waits its turn; nothing is lost.
      expect(now.otherDrafts, [
        ...was.otherDrafts.skip(1),
        if (was.hasDraft)
          (
            text: was.draft,
            quote: was.quote,
            base: was.selBase,
            extent: was.selExtent,
          ),
      ], reason: why);
      expect(fx, isEmpty, reason: why);
    case ToggleReaction() || RetrySend():
      // Reacting and retrying never move the caret's pane.
      expect(layout(b), layout(a), reason: why);
      expect(quotesOf(b), quotesOf(a), reason: why);
      if (e is ToggleReaction) {
        final sends = fx.whereType<SendCommand>().toList();
        final target = a.row(e.chat, e.msg);
        if (target == null ||
            a.coreStopped != null ||
            (!a.core.simulated &&
                (a.core.reactions != true || target.status == 'rejected'))) {
          expect(sends, isEmpty, reason: why);
          expect(b.lastError, isNotNull, reason: why);
          break;
        }
        // A toggle flips this emoji from what the person last asked for,
        // or else from what the core shows; other emoji do not count.
        var mine = target.reactions[e.emoji]?.members.contains('will') ?? false;
        for (final r in a.reacting.values) {
          if (r.chat == e.chat && r.msg == e.msg && r.emoji == e.emoji) {
            mine = r.want;
          }
        }
        final args = sends.single.command.args;
        expect(sends.single.command.op, 'react', reason: why);
        expect(
          [args['chat'], args['msg'], args['emoji'], args['want']],
          [e.chat, e.msg, e.emoji, !mine],
          reason: why,
        );
      }
    case Reply(:final chat, :final msg):
      if (a.isOpen(chat) && a.row(chat, msg) != null) {
        expect(b.activeChat, chat, reason: why);
        expect(b.conv(chat).quote, msg, reason: why);
      } else {
        // It says why, and nothing else changes.
        expect(b.lastError, isNotNull, reason: why);
        String others(UiState s) => jsonEncode(
          s.toJson()
            ..remove('lastError')
            ..remove('problemSource'),
        );
        expect(others(b), others(a), reason: why);
      }
    case JumpToLatest(:final chat):
      // The pill belongs to a pane: it makes that pane the one in use
      // and follows its latest line, and moves nothing else.
      if (a.isOpen(chat)) {
        expect(b.activeChat, chat, reason: why);
        expect(b.conv(chat).atEnd, isTrue, reason: why);
        expect(
          jsonEncode(
            b.toJson()
              ..remove('spaces')
              ..remove('space')
              ..remove('convs'),
          ),
          jsonEncode(
            afterFocusChange(a, b).toJson()
              ..remove('spaces')
              ..remove('space')
              ..remove('convs'),
          ),
          reason: why,
        );
        expect(arrangement(b), arrangement(a), reason: why);
        expect(histories(b), histories(a), reason: why);
        for (final c in a.convs.keys) {
          if (c == chat) continue;
          expect(
            jsonEncode(b.conv(c).toJson()),
            jsonEncode(a.conv(c).toJson()),
            reason: 'latest in $chat moved $c: $why',
          );
        }
      } else {
        expect(jsonEncode(b.toJson()), jsonEncode(a.toJson()), reason: why);
      }
    case ShowPage(:final asked):
      checkPage(a, b, why, asked: asked);
    case FilmNamed(name: final name?):
      expect(b.film, name, reason: why);
      expect(arrangement(b), arrangement(a), reason: why);
    case FilmNamed():
      expect(b.film, isNull, reason: why);
      expect(b.isOpen(filmPane), isFalse, reason: why);
      if (!a.isOpen(filmPane)) {
        expect(arrangement(b), arrangement(a), reason: why);
      } else if (a.items.length == 1) {
        checkPageGone(a, b, why);
      } else {
        checkLayoutStep(
          a,
          const CloseItem(filmPane),
          b.copy()..film = a.film,
          why,
        );
      }
    case SelectChat(:final chat, :final beside):
      if (a.chat(chat) == null) {
        expect(jsonEncode(b.toJson()), jsonEncode(a.toJson()), reason: why);
        break;
      }
      checkSelect(a, b, chat, beside, why);
    case GoToNumber(:final number, :final beside):
      // A number leads to its conversation wherever that is open.
      final target = [
        for (final n in a.numbers.entries)
          if (n.value == number) n.key,
      ].firstOrNull;
      if (a.dialog != null || target == null) {
        expect(whole(b), whole(a), reason: why);
      } else {
        checkSelect(a, b, target, beside, why);
      }
    case JumpDigit() || JumpStart() || JumpCancel() || JumpTimeout():
      // Jump keys never reach a draft.
      expect(draftsOf(b), draftsOf(a), reason: why);
      if (e is JumpStart) {
        if (a.dialog != null) {
          // A dialog has the keyboard: no jump starts under it.
          expect(jsonEncode(b.toJson()), jsonEncode(a.toJson()), reason: why);
          expect(fx, isEmpty, reason: why);
        } else {
          expect(b.jump, '', reason: why);
          expect(b.jumpToken, isNot(a.jumpToken), reason: why);
          final timer = fx.single as StartJumpTimer;
          expect(timer.token, b.jumpToken, reason: why);
        }
      }
      if (e is JumpTimeout) {
        // Only the timer of the jump in progress ends it.
        expect(
          b.jump,
          e.token == a.jumpToken ? isNull : a.jump,
          reason: 'jump timer ${e.token} of ${a.jumpToken}: $why',
        );
        expect(
          // The list may have changed while its numbers stood still.
          jsonEncode(
            b.toJson()
              ..remove('jump')
              ..remove('numbers'),
          ),
          jsonEncode(
            a.toJson()
              ..remove('jump')
              ..remove('numbers'),
          ),
          reason: why,
        );
      }
      if (e is JumpCancel) {
        // Cancelling changes nothing but the jump itself.
        expect(b.jump, isNull, reason: why);
        expect(arrangement(b), arrangement(a), reason: why);
        expect(focused(b), focused(a), reason: why);
        expect(b.quietOpen, a.quietOpen, reason: why);
        expect(b.archivedOpen, a.archivedOpen, reason: why);
      }
    case Navigate(:final nav):
      final here = at(arrangement(a), focused(a));
      if (here == null) break;
      // Shortcuts act on the active item; every other item stays put.
      if (nav != Nav.nextUnread) {
        expect(
          arrangement(b),
          arrangement(a)..[here.$1][here.$2][here.$3] = focused(b)!,
          reason: why,
        );
        expect(
          remembered(b)..removeAt(b.space),
          remembered(a)..removeAt(a.space),
          reason: why,
        );
      }
      if (nav == Nav.nextUnread && b.activeChat != a.activeChat) {
        expect(a.conv(b.activeChat!).unread, greaterThan(0), reason: why);
      }
      if (nav == Nav.lastBuffer && a.dialog == null) {
        // Alt+/ shows what this pane showed before, unless the other
        // pane is showing it now.
        final last = a.activeItem!.last;
        final free = last != null && !a.isOpen(last);
        expect(b.activeChat, free ? last : a.activeChat, reason: why);
        if (free) {
          expect(b.activeItem!.last, a.activeChat, reason: why);
        }
      }
    case OverviewChoose(:final chat):
      // Overview leads to any open item, in any space.
      if (a.dialog is OverviewDialog && a.isOpen(chat)) {
        expect(b.dialog, isNull, reason: why);
        expect(focused(b), chat, reason: why);
        expect(arrangement(b), arrangement(a), reason: why);
      } else {
        expect(jsonEncode(b.toJson()), jsonEncode(a.toJson()), reason: why);
      }
    case OpenLink(:final url):
      expect(b.dialog, same(a.dialog), reason: why);
      if (a.dialog != null || a.drawerOpen) {
        expect(fx, isEmpty, reason: why);
      } else {
        expect(
          fx.single,
          isA<LaunchLink>().having((e) => e.uri, 'uri', Uri.parse(url)),
          reason: why,
        );
      }
    case OpenOverview() || OpenPicker():
      // A dialog never replaces another.
      if (a.dialog != null) {
        expect(b.dialog, same(a.dialog), reason: why);
      } else if (a.items.isNotEmpty) {
        expect(
          b.dialog,
          e is OpenOverview ? isA<OverviewDialog>() : isA<PickerDialog>(),
          reason: why,
        );
        expect(b.jump, isNull, reason: why);
      }
    case ShowCalendar(:final chat, :final time):
      expect(b.agenda?.time, time, reason: why);
      expect(
        b.dialog,
        isA<CalendarDialog>().having((d) => d.chat, 'chat', chat),
        reason: why,
      );
    case CalendarResume(:final draft):
      final form = a.calendarDrafts[draft]!;
      expect(b.agenda!.fields, form.fields, reason: why);
      expect(b.agenda!.original, same(form.original), reason: why);
      expect(b.agenda!.allDay, form.allDay, reason: why);
      expect(b.calendarDrafts, isNot(contains(draft)), reason: why);
      expect(fx, isEmpty, reason: why);
    case CalendarUseLatest(:final row):
      expect(b.agenda!.original, same(row), reason: why);
      expect(b.agenda!.fields[CalendarField.title], row.title, reason: why);
      expect(fx, isEmpty, reason: why);
    case CalendarInput():
      expect(fx, isEmpty, reason: why);
    case CalendarSave():
      final expected = expectedSave(a);
      if (expected == null) {
        expect(fx, isEmpty, reason: why);
        expect(b.agenda!.fields, a.agenda!.fields, reason: why);
        expect(b.agenda!.problem, isNotEmpty, reason: why);
        expect(b.calendarRequest, same(a.calendarRequest), reason: why);
        break;
      }
      final sent = fx.whereType<SendCommand>().single;
      expect(sent.command.op, 'calendar', reason: why);
      expect(sent.command.args['action'], expected.toJson(), reason: why);
      expect(b.calendarRequest?.seq, sent.seq, reason: why);
    case Schedule(:final action):
      if (!action.allowed(a.core.calendar!) ||
          !a.calendarCurrent(action.before!)) {
        expect(fx, isEmpty, reason: why);
        expect(b.calendarRequest, same(a.calendarRequest), reason: why);
        break;
      }
      if (action.op == 'rsvp') {
        expect(a.agenda!.editing, isFalse, reason: why);
        expect(action.before!.rsvp, isNot(action.response!.name), reason: why);
      } else {
        expect(a.agenda?.cancelling, same(action.before), reason: why);
      }
      expect(b.calendarRequest?.action, same(action), reason: why);
      final sent = fx.whereType<SendCommand>().single;
      expect(sent.command.op, 'calendar', reason: why);
      expect(sent.command.args, {'action': action.toJson()}, reason: why);
      expect(b.calendarRequest?.seq, a.nextSeq, reason: why);
    case ShowCatalog(:final chat):
      if (a.catalogWaiting case final waiting?) {
        expect(fx, isEmpty, reason: why);
        if (waiting.chat == chat) {
          expect(
            b.dialog,
            isA<CatalogDialog>().having(
              (d) => (d.chat, d.sent),
              'resumed request',
              (chat, waiting.sent),
            ),
            reason: why,
          );
        } else {
          expect(b.dialog, same(a.dialog), reason: why);
        }
        break;
      }
      expect(
        b.dialog,
        isA<CatalogDialog>().having((d) => d.chat, 'chat', chat),
        reason: why,
      );
      expect(
        fx.whereType<SendCommand>().single.command.op,
        'catalog',
        reason: why,
      );
    case StartListing(:final row):
      if (row?.mine == false) {
        expect(
          b.dialog,
          isA<CatalogDialog>().having((d) => d.edit, 'edit', isNull),
          reason: why,
        );
      }
      expect(fx, isEmpty, reason: why);
    case DraftListing(:final metadata, :final from):
      expect(b.catalogDrafts[from.chat]?.metadata, metadata, reason: why);
      expect(
        jsonEncode(b.dialog?.toJson()),
        isNot(contains(jsonEncode(metadata.title))),
        reason: 'unreviewed title: $why',
      );
      expect(fx, isEmpty, reason: why);
    case ResumeListing(:final from):
      final draft = a.catalogDrafts[from.chat]!;
      if (e.asNew ||
          draft.original == null ||
          a.core.catalog!.rows.any((r) => r.mine && r.id == draft.id)) {
        expect(
          b.dialog,
          isA<CatalogDialog>().having(
            (d) => d.edit?.metadata,
            'resumed text',
            draft.metadata,
          ),
          reason: why,
        );
      }
      expect(fx, isEmpty, reason: why);
    case LeaveListing(:final from, :final discard):
      expect(
        b.catalogDrafts[from.chat],
        discard ? isNull : same(a.catalogDrafts[from.chat]),
        reason: why,
      );
      expect(fx, isEmpty, reason: why);
    case ReviewListing():
      expect(
        b.dialog,
        isA<CatalogDialog>().having((d) => d.edit?.review, 'review', true),
        reason: why,
      );
      expect(fx, isEmpty, reason: why);
    case ConfirmListing(:final from):
      final write = fx.whereType<SendCommand>().single.command;
      final edit = from.edit!;
      expect(write.op, 'catalog', reason: why);
      expect(
        write.args['action'],
        allOf(
          containsPair('op', edit.unlist ? 'unlist' : 'publish'),
          containsPair('chat', from.chat),
          containsPair('id', edit.id),
        ),
        reason: why,
      );
    case BrowseLibrary():
      expect(b.dialog, isA<LibraryDialog>(), reason: why);
      expect(fx, isEmpty, reason: why);
    case LibraryAct(:final action):
      final view = a.core.library!;
      // A core can offer the library without a way to choose a folder.
      if (view.controls?.contains(action.op) == false ||
          action is LibraryMeasure &&
              !action.page.entries.nonNulls.any(
                (row) =>
                    row.name == action.name &&
                    row.isFile &&
                    row.size <= view.maxBytes,
              )) {
        expect(whole(b), whole(a), reason: why);
        expect(fx, isEmpty, reason: why);
      } else {
        final sent = fx.whereType<SendCommand>().single;
        expect(sent.command.op, 'library', reason: why);
        expect(sent.command.args, {'action': action.toJson()}, reason: why);
        expect(
          b.offering.contains(sent.seq),
          action is LibraryConfirm,
          reason: why,
        );
      }
    case Escape():
      // Escape dismisses one thing: the topmost of jump, dialog, drawer
      // and quote.
      final top = a.jump != null
          ? 0
          : a.dialog != null
          ? 1
          : a.drawerOpen
          ? 2
          : 3;
      expect(b.jump, isNull, reason: why);
      if (top == 1 && a.agenda != null) {
        final expected = withoutAgenda(a);
        final chat = a.agenda!.chat;
        // W10: closing the last layer can uncover an unread message.
        if (readable(expected, chat)) {
          expected.conv(chat).unread = 0;
        }
        expect(whole(b), whole(expected), reason: why);
        expect(b.dialog, same(expected.dialog), reason: why);
        expect(fx, isEmpty, reason: why);
      } else {
        expect(b.dialog, top < 1 ? same(a.dialog) : isNull, reason: why);
      }
      expect(b.drawerOpen, top < 2 && a.drawerOpen, reason: why);
      expect(
        quotesOf(b),
        top < 3 ? quotesOf(a) : (quotesOf(a)..remove(a.activeChat)),
        reason: 'escape: $why',
      );
      expect(draftsOf(b), draftsOf(a), reason: why);
      expect(
        [for (final sp in b.spaces) sp.toJson()],
        [for (final sp in a.spaces) sp.toJson()],
        reason: why,
      );
      expect(b.space, a.space, reason: why);
    default:
      break;
  }
}

void main() {
  property(
    'paired capabilities may be missing or damaged without losing chat',
    (tc) {
      final peer = SharedPeer();
      final sim = Sim(answers: peer.answers)..type('#general', 'before');
      final wire = peer.push().toJson();
      final faults = {
        for (final key in ['calendar', 'catalog', 'library'])
          key: pick(tc, ['absent', 'bad', if (key != 'library') 'storage']),
      };
      for (final MapEntry(key: key, value: fault) in faults.entries) {
        wire.remove(key);
        if (fault == 'bad') wire[key] = {'future': 1};
        if (fault == 'storage') wire['${key}_error'] = 'storage';
      }
      sim.fire(CoreSnapshot(Snapshot.fromJson(wire)));
      expect(sim.s.core.calendarUsable, isFalse);
      expect(sim.s.core.calendarError, switch (faults['calendar']) {
        'absent' => null,
        'bad' => 'invalid_calendar',
        _ => 'storage',
      });
      expect(sim.s.core.catalogError, switch (faults['catalog']) {
        'absent' => null,
        'bad' => 'invalid_snapshot',
        _ => 'storage',
      });
      sim.fire(ShowCalendar('#general', time: sim.calendarTime));
      expect(sim.s.dialog != null, faults['calendar'] != 'absent');
      sim.fire(const Escape());
      sim.fire(const ShowFiles('#general'));
      sim.fire(const ShowCatalog('#general'));
      expect(sim.s.dialog, isA<FilesDialog>());
      sim.fire(const Escape());
      sim.fire(const AttachFile('#general'));
      sim.fire(const BrowseLibrary());
      expect(sim.s.dialog, isA<FileOfferDialog>());
      sim.fire(const Escape());
      expect(sim.inFlight, isEmpty);
      expect(sim.conv('#general').draft, 'before');
      sim.type('#general', 'after');
      sim.run(const Submit('#general'));
      expect(sim.rows('#general').single.text, 'after');
      expect(sim.s.core.calendarUsable, isTrue);
      expect(sim.s.hasCatalog, isTrue);
      expect(sim.s.canChooseFolder('#general'), isTrue);
    },
    testCases: 20,
  );

  property(
    'paired library binds confirmation to a visible file and recipient',
    (tc) {
      const chat = '#dev';
      final outcome = pick(tc, [
        'accepted',
        'busy',
        'absent',
        'bad',
        'recipient',
        'chat',
        'stopped',
      ]);
      final peer = SharedPeer(
        acceptWrites: outcome == 'accepted',
        size: SharedSize.large,
      );
      final sim = Sim(answers: peer.answers)
        ..run(const SelectChat(chat))
        ..type(chat, 'unsent')
        ..run(const AttachFile(chat))
        ..run(const BrowseLibrary());
      LibraryDialog browser() => sim.showing<LibraryDialog>();
      LibraryPage page() => sim.s.core.library!.page!;
      void act(LibraryAction action) {
        sim.fire(LibraryAct(browser(), action));
        final sent = sim.sent('library');
        expect(sent.command.args, {'action': action.toJson()});
        expect(sim.s.offering.contains(sent.seq), action is LibraryConfirm);
        checkShared(sim.s, 'pending ${action.op}');
      }

      act(const LibraryChoose(SharedPeer.folder));
      sim.deliver();
      expect(sim.s.core.library!.busy, 'scanning');
      expect(browser().allows(sim.s, const LibraryCancel()), isTrue);
      expect(
        browser().allows(sim.s, const LibraryChoose(SharedPeer.folder)),
        isFalse,
      );
      // The worker finished successfully while *another* operation failed.
      // An unrelated notice must survive, not become the browser's problem.
      final notice = pick(tc, ['storage', 'offline']);
      sim.fire(
        CoreSnapshot(
          Snapshot.fromJson({...sim.take().toJson(), 'error': notice}),
        ),
      );
      expect(sim.s.lastError, notice);
      expect(browser().problem, isNull);
      expect(page().limit, greaterThan(200));
      expect(page().entries, hasLength(200));
      for (final name in ['Films', 'Long.flac', SharedPeer.longName]) {
        sim.fire(LibraryAct(browser(), LibraryMeasure(page(), name, chat)));
        expect(
          sim.effects,
          isEmpty,
          reason: 'folder, too large or beyond the visible page: $name',
        );
      }
      if (tc.draw(booleans())) {
        act(LibraryEnter(page(), 'Films'));
        sim.deliverAll();
        expect(page().breadcrumbs, ['Films']);
        act(LibraryUp(page()));
        sim.deliverAll();
        expect(page().breadcrumbs, isEmpty);
      }
      final old = page();
      final view = sim.s.core.library!.toJson();
      final wirePage = view['page'];
      if (wirePage is! Map<String, Object?>) fail('No library page');
      sim.fire(
        CoreSnapshot(
          peer.push({
            'library': {
              ...view,
              'page': {...wirePage, 'stale': true},
            },
          }),
        ),
      );
      sim.fire(
        LibraryAct(browser(), LibraryMeasure(old, SharedPeer.filename, chat)),
      );
      expect(sim.effects, isEmpty);
      act(const LibraryRefresh());
      sim.deliverAll();
      expect(page().revision, greaterThan(old.revision));
      act(LibraryPageTo(page(), 200));
      expect(
        sim.sent('library').command.args['action'],
        containsPair('limit', 200),
      );
      sim.deliverAll();
      expect(page().entries.single?.name, SharedPeer.longName);
      act(LibraryMeasure(page(), SharedPeer.longName, chat));
      sim.deliver();
      expect(browser().review, isNull, reason: 'receipt alone');
      expect(browser().allows(sim.s, const LibraryCancel()), isTrue);
      expect(browser().allows(sim.s, const LibraryRefresh()), isFalse);
      sim.deliver();
      checkSharedSettled(sim.s, outcome);
      final review = browser().review!;
      expect(review.filename, SharedPeer.longName);
      final confirm = LibraryAct(browser(), LibraryConfirm(review.id));
      if (outcome == 'accepted' || outcome == 'busy' || outcome == 'stopped') {
        act(confirm.action);
        expect(browser().allows(sim.s, const LibraryCancel()), isFalse);
        final seq = sim.sent('library').seq;
        sim.fire(confirm);
        expect(sim.effects, isEmpty, reason: 'double confirmation');
        if (outcome == 'stopped') {
          sim.take();
          sim.fire(const CoreStopped('lost connection'));
        } else {
          sim.deliver();
          if (outcome == 'accepted') {
            expect(sim.s.dialog, isNull);
            expect(sim.s.core.filePending?.seq, seq);
            expect(sim.s.core.filePending?.filename, review.filename);
            expect(sim.sent('library').command.args['action'], {'op': 'close'});
          } else {
            expect(browser().problem, isNotEmpty);
            expect(browser().review?.id, review.id);
            expect(sim.s.core.filePending, isNull);
          }
        }
      } else {
        sim.fire(
          CoreSnapshot(
            peer.push(switch (outcome) {
              'absent' => {'library': null},
              'bad' => {
                'library': {
                  ...view,
                  'page': {'limit': -1},
                },
              },
              'recipient' => {'file_peer': 'ef' * 32},
              _ => {
                'file_offer_chats': ['#general'],
              },
            }),
          ),
        );
        expect(sim.showing<LibraryUnavailableDialog>().reason, isNotEmpty);
        expect(sim.sent('library').command.args['action'], {'op': 'close'});
        checkShared(sim.s, outcome);
        sim.deliverAll();
        expect(sim.s.dialog, isA<LibraryUnavailableDialog>());
        sim.fire(confirm);
        expect(sim.effects, isEmpty, reason: 'stale consent');
      }
      sim.deliverAll();
      if (outcome == 'accepted') {
        expect(sim.s.diskBusy, isTrue);
        sim.fire(CoreSnapshot(peer.push({'file_pending': null})));
        sim.run(const Inject(Command.snapshot()));
        expect(sim.s.diskBusy, isFalse);
        expect(sim.s.canChooseFolder(chat), isTrue);
      }
      sim.run(const Escape());
      checkSharedSettled(sim.s, outcome);
      expect(sim.s.dialog, isNull);
      for (final secret in [
        SharedPeer.folder,
        review.filename,
        review.id,
        review.blob.id,
      ]) {
        expect(whole(sim.s), isNot(contains(secret)), reason: outcome);
      }
      expect(sim.conv(chat).draft, 'unsent');
    },
    testCases: 30,
  );

  property('paired calendar confirms only the requested write across lost, '
      'partial and reordered answers', (tc) {
    const chat = '#dev';
    final op = pick(tc, ['create', 'edit', 'cancel', 'rsvp']);
    final delivery = pick(tc, [
      'saved',
      'refused',
      'lost',
      'refresh first',
      'write first',
      'unreadable',
      'stopped',
    ]);
    final refusal = pick(tc, [
      'storage',
      'not_allowed',
      'invalid_event',
      'reopen',
    ]);
    final peer = SharedPeer(
      acceptWrites: delivery != 'refused',
      calendarRefusal: refusal,
    );
    final time = drawMoment(tc);
    final sim = Sim(answers: peer.answers, calendarTime: time)
      ..run(const SelectChat(chat))
      ..type(chat, 'unsent');
    // A newer row in another chat cannot make this one read-only.
    const bad = {'chat': '#general', 'revision': 'future'};
    sim.fire(
      CoreSnapshot(
        peer.push({
          'calendar': [for (final r in sim.s.core.calendar!) r.toJson(), bad],
        }),
      ),
    );
    expect(sim.s.core.calendarError, 'invalid_calendar');
    expect(sim.s.core.calendarUsable, isTrue);
    sim.fire(ShowCalendar(chat, time: sim.calendarTime));
    final view = sim.showing<CalendarDialog>();
    checkToday(sim);
    sim.calendarTime = (
      nowMs: time.nowMs + Duration.millisecondsPerDay,
      offset: time.offset,
    );
    sim.fire(const WindowFocusChanged(true));
    expect(sim.s.agenda!.time, sim.calendarTime);
    checkToday(sim);
    final local = sim.s.core.calendar!.singleWhere((r) => r.mine);
    final remote = sim.s.core.calendar!.singleWhere((r) => !r.mine);
    final response = pick(tc, Rsvp.values);
    final title = drawTitle(tc);
    final allDay = tc.draw(booleans());
    final date = drawDate(tc);
    if (op == 'edit' || op == 'create') {
      sim.fire(CalendarEdit(view, op == 'edit' ? local : null));
      sim.fire(CalendarTyped(view, CalendarField.title, title));
      if (allDay) {
        sim.fire(CalendarDecide(view, CalendarChoice.toggleAllDay));
        for (final edge in CalendarEdge.values) {
          sim.fire(CalendarPicked(view, sim.s.agenda!.draft!, edge, date));
        }
      }
    } else if (op == 'cancel') {
      final action = CalendarAction.cancel(local);
      sim.fire(Schedule(view, action));
      expect(sim.effects, isEmpty, reason: 'cancellation not confirmed');
      sim.fire(CalendarCancel(view, local));
    }
    expect(
      sim.inFlight,
      isEmpty,
      reason: 'writing before Save, cancellation or reply',
    );
    final fields = {...sim.s.agenda!.fields};
    final submit = switch (op) {
      'rsvp' => Schedule(view, CalendarAction.rsvp(remote, response)),
      'cancel' => Schedule(view, CalendarAction.cancel(local)),
      _ => CalendarSave(view, sim.s.agenda!.draft!),
    };
    sim.fire(submit);
    final write = sim.sent('calendar');
    final action = sim.s.calendarRequest!.action;
    expect(action.op, op);
    if (op != 'create') {
      expect(action.id, op == 'rsvp' ? remote.id : local.id);
    }
    if (op == 'edit' || op == 'create') {
      expect(action.details?.title, title);
      expect(action.details?.allDay, allDay);
      if (allDay) {
        expect(action.details?.startMs, date.millisecondsSinceEpoch);
        expect(
          action.details?.endMs,
          date.add(const Duration(days: 1)).millisecondsSinceEpoch,
        );
      }
    }
    expect(write.command.args, {'action': action.toJson()});
    expect(sim.s.calendarRequest?.seq, write.seq);
    sim.fire(submit);
    expect(sim.effects, isEmpty, reason: 'double submission');
    expect(sim.inFlight.single.seq, write.seq);

    switch (delivery) {
      case 'stopped':
        sim.take();
        sim.fire(const CoreStopped('disconnected'));
        expect(sim.s.calendarRequest, isNull);
        checkSharedSettled(sim.s, delivery);
        return;
      case 'saved' || 'unreadable' || 'refused':
        final answer = sim.take();
        if (tc.draw(booleans())) {
          sim.fire(CoreSnapshot(peer.push()));
          expect(sim.s.calendarRequest?.done, isFalse);
        }
        final previous = sim.s.core.rev;
        sim.fire(
          CoreSnapshot(
            Snapshot.fromJson({
              ...answer.toJson(),
              'calendar': [
                for (final row in answer.calendar!)
                  if (delivery == 'unreadable' && row.id == action.id)
                    {...row.toJson(), 'revision': 'future'}
                  else
                    row.toJson(),
                bad,
              ],
            }),
          ),
        );
        expect(sim.s.core.rev, max(previous, answer.rev));
        expect(sim.s.calendarRequest?.done, isTrue);
        if (delivery == 'unreadable') {
          if (previous < answer.rev) {
            expect(sim.s.calendarRequest?.error, 'unconfirmed');
            expect(sim.s.agenda!.fields, fields);
            sim.fire(submit);
            expect(sim.effects, isEmpty);
            sim.fire(CoreSnapshot(peer.push()));
          } else {
            expect(sim.s.calendarRequest?.error, isNull);
            expect(sim.s.agenda!.editing, isFalse);
            expect(sim.inFlight, isEmpty);
          }
        }
      case 'lost' || 'refresh first' || 'write first':
        if (delivery == 'lost') sim.take();
        sim.fire(const Escape());
        sim.fire(ShowCalendar(chat, time: sim.calendarTime));
        final refresh = sim.sent('snapshot');
        expect(sim.s.calendarRequest?.seq, refresh.seq);
        sim.fire(submit);
        expect(sim.effects, isEmpty, reason: 'old control after reopening');
        sim.deliver(delivery == 'refresh first' ? 1 : 0);
    }
    sim.deliverAll();
    checkSharedSettled(sim.s, '$op $delivery');
    expect(sim.s.calendarRequest?.action, same(action));
    if (delivery == 'refused') {
      expect(sim.s.calendarRequest?.error, refusal);
      expect(sim.s.agenda!.fields, fields);
    } else {
      expect(sim.s.calendarRequest?.error, isNull);
      expect(sim.s.agenda!.editing, isFalse);
      final result = sim.s.core.calendar!.singleWhere((r) => r.id == action.id);
      if (op == 'rsvp') expect(result.rsvp, response.name);
      if (op == 'cancel') expect(result.cancelled, isTrue);
      if (op == 'edit' || op == 'create') {
        expect(result.details?.title, title);
        expect(result.details, action.details);
      }
    }
    sim.run(const SelectChat('#general'));
    expect(sim.s.dialog, isNull);
    if (delivery == 'refused' && refusal == 'reopen') {
      expect(sim.s.calendarRequest?.error, 'reopen');
    } else {
      expect(sim.s.calendarRequest, isNull);
    }
    expect(sim.conv(chat).draft, 'unsent');
  }, testCases: 80);

  test('resizing keeps the file search only while the picker needs it', () {
    final sim = Sim()
      ..run(FoldersTold(_folders(['f1'])))
      ..run(const OpenFiles('files:f1'))
      ..run(const OpenPicker());
    for (final query in const [
      PickerQuery('wood'),
      PickerQuery('wood', filter: PickerFilter.channels),
      PickerQuery('wood', filter: PickerFilter.files),
      PickerQuery('  '),
    ]) {
      sim.run(query);
      final before = sim.s;
      final resize = ViewportChanged(fit: before.narrow ? 2 : 1, lines: 40);
      sim.fire(resize);
      checkLayoutStep(before, resize, sim.s, describe(query));
    }
  });

  property('a restart brings back the folder panes in their places', (tc) {
    // Of a share that ended, and what no version has ever saved.
    const nowhere = ['files:gone', 'files:', 'files:/f1', 'files:f1f2/Shorts'];
    final keys = <String>[];
    for (final key in const [
      '#general',
      '#dev',
      'files:new',
      'files:all',
      'files:here',
      'files:f1',
      'files:f1/Shorts',
      'files:f2',
      ...nowhere,
    ]) {
      if (tc.draw(booleans())) {
        keys.insert(tc.draw(integers(min: 0, max: keys.length)), key);
      }
    }
    if (keys.isEmpty) return;
    // One column of at most three panes after the other.
    final columns = <List<String>>[];
    for (final key in keys) {
      columns.isNotEmpty && columns.last.length < 3 && tc.draw(booleans(p: 0.4))
          ? columns.last.add(key)
          : columns.add([key]);
    }
    final selected = [for (final column in columns) pick(tc, column)];
    final focus = pick(tc, selected);
    CoreSnapshot opened() => CoreSnapshot(
      Snapshot.fromJson({
        'rev': 1,
        'online': false,
        'network_id': 'a' * 64,
        'local_endpoint': 'b' * 64,
        'default_chat': '#general',
        'routes': <String, Object?>{},
        'reactions': true,
        'replies': true,
        'draft_database': '9' * 64,
        'chats': [
          for (final id in const ['#general', '#dev'])
            Chat(id: id, name: id, kind: 'channel', encrypted: true).toJson(),
        ],
        'rows': <Object?>[],
        'pane_layout': {
          'focus': focus,
          'panes': [
            for (final (i, column) in columns.indexed)
              for (final key in column)
                {
                  'chat': key,
                  'column': i,
                  'weight': 1,
                  'selected': key == selected[i],
                },
          ],
        },
      }),
    );
    final folders = _folders(const ['f1', 'f2']);
    final told = FoldersTold(folders);
    // The core has not read its list yet.
    final starting = FoldersTold(
      FoldersDto(
        known: false,
        can: folders.can,
        shared: const [],
        newFiles: folders.newFiles,
        asked: const [],
        waited: const [],
      ),
    );
    final events = tc.draw(booleans()) ? [told, opened()] : [opened(), told];
    var s = UiState(clientId: 'restart');
    s = step(s, const ViewportChanged(fit: 12, lines: 60)).state;
    for (final event in [starting, ...events]) {
      s = step(s, event).state;
      // The empty window opens what the core knows by now.
      if (s.activeItem == null && s.initialNetworkChat != null) {
        final chat = s.initialNetworkChat!;
        s = step(
          s,
          chat == s.initialPane ? const RestorePanes() : SelectChat(chat),
        ).state;
      }
    }
    if (keys.every((key) => nowhere.contains(key))) {
      expect(s.activeChat, '#general');
      return;
    }
    expect(
      [
        for (final column in s.spaces.first.columns)
          [for (final item in column.items) item.chat],
      ],
      [
        for (final column in columns)
          if (column.any((key) => !nowhere.contains(key)))
            [
              for (final key in column)
                if (!nowhere.contains(key)) key,
            ],
      ],
      reason: '$events',
    );
    if (!nowhere.contains(focus)) expect(s.activeChat, focus);
  });

  test('paired writes lock their own controls, not the next view', () {
    const chat = '#dev';
    final peer = SharedPeer(acceptWrites: true);
    final sim = Sim(answers: peer.answers)..run(const SelectChat(chat));
    final outstanding = Outstanding();
    void checked(UiEvent e) {
      final before = sim.s;
      sim.fire(e);
      checkStep(before, e, sim.s, sim.effects, describe(e), outstanding);
      checkShared(sim.s, describe(e));
    }

    checked(ShowCalendar(chat, time: sim.calendarTime));
    final view = sim.showing<CalendarDialog>();
    checked(
      Inject(
        Command.incoming(chat: chat, id: 'm1', author: 'mira', text: 'yo'),
      ),
    );
    checked(sim.receiveAnswer());
    expect(sim.conv(chat).unread, 1);
    final reply = CalendarAction.rsvp(sim.s.core.calendar!.last, Rsvp.going);
    checked(Schedule(view, reply));
    checked(const Escape());
    expect(sim.conv(chat).unread, 0);
    expect(sim.s.calendarRequest?.done, isFalse);
    checked(const ShowFiles(chat));
    checked(const ShowCatalog(chat));
    CatalogDialog catalog() => sim.showing<CatalogDialog>();
    final browse = sim.sent('catalog');
    checked(sim.receiveAnswer()); // RSVP cannot unlock the catalog.
    expect(sim.s.calendarRequest?.done, isTrue);
    expect(catalog().sent, browse.seq);
    checked(sim.receiveAnswer());
    checked(StartListing(catalog()));
    checked(DraftListing(catalog(), book));
    checked(LeaveListing(catalog()));
    final draft = sim.s.catalogDrafts[chat]!;
    expect(whole(sim.s), isNot(contains(book.title)));
    final row = sim.s.core.catalog!.rows.singleWhere((r) => r.mine);
    checked(StartListing(catalog(), row: row, unlist: true));
    checked(ConfirmListing(catalog()));
    checked(const Escape());
    checked(const AttachFile(chat));
    checked(const BrowseLibrary());
    checked(
      LibraryAct(
        sim.showing<LibraryDialog>(),
        const LibraryChoose(SharedPeer.folder),
      ),
    );
    final scan = sim.sent('library');
    // Unlisting neither consumes a draft nor finishes a scan.
    checked(sim.receiveAnswer());
    expect(sim.s.core.catalog!.rows.where((r) => r.mine), isEmpty);
    expect(sim.s.catalogDrafts[chat], same(draft));
    expect(sim.showing<LibraryDialog>().sent, scan.seq);
    checked(sim.receiveAnswer());
    checked(sim.receiveAnswer());
    expect(sim.s.core.library!.page?.entries, isNotEmpty);
    checkSharedSettled(sim.s, 'after both writes and the scan');
  });

  property('paired catalog releases the other chat after a late result '
      'and retains only unsaved drafts', (tc) {
    const chat = '#dev';
    final outcome = pick(tc, [
      'saved',
      'conflict',
      'stop',
      'pair changed',
      'catalog gone',
    ]);
    final peer = SharedPeer(acceptWrites: outcome == 'saved');
    final sim = Sim(answers: peer.answers)
      ..run(const SelectChat(chat))
      ..run(const ShowFiles(chat))
      ..run(const ShowCatalog(chat));
    CatalogDialog catalog() => sim.showing<CatalogDialog>();
    sim.fire(StartListing(catalog()));
    sim.fire(DraftListing(catalog(), book));
    sim.fire(LeaveListing(catalog()));
    sim.fire(ResumeListing(catalog(), asNew: tc.draw(booleans())));
    expect(catalog().edit?.metadata, book);
    final id = catalog().edit!.id;
    sim.fire(ReviewListing(catalog(), book));
    expect(catalog().edit?.review, isTrue);
    expect(sim.inFlight, isEmpty);
    final confirm = ConfirmListing(catalog());
    sim.fire(confirm);
    final write = sim.sent('catalog');
    expect(write.command.args, {
      'action': {'op': 'publish', 'chat': chat, 'id': id, ...book.toJson()},
    });
    sim.fire(confirm);
    expect(sim.effects, isEmpty);
    sim.fire(const Escape());
    expect(sim.s.catalogWaiting?.sent, write.seq);
    sim.fire(const SelectChat('#general'));
    sim.fire(const ShowFiles('#general'));
    sim.fire(const ShowCatalog('#general'));
    expect(sim.effects, isEmpty);
    sim.fire(const Escape());
    expect(sim.s.catalogWaiting?.sent, write.seq);
    if (outcome == 'catalog gone') {
      final delayed = sim.take();
      sim.fire(CoreSnapshot(peer.push({'catalog': null})));
      checkShared(sim.s, outcome);
      expect(sim.s.catalogWaiting, isNull);
      expect(sim.s.catalogUnconfirmed?.seq, write.seq);
      expect(sim.s.catalogDrafts[chat]?.metadata, book);
      expect(sim.s.catalogNotice, contains('Could not confirm'));
      sim.fire(CoreSnapshot(peer.push()));
      sim.run(const ShowFiles('#general'));
      sim.run(const ShowCatalog('#general'));
      expect(catalog().page(sim.s)?.chat, '#general');
      sim.fire(CoreSnapshot(delayed));
      checkSharedSettled(sim.s, outcome);
      expect(sim.s.catalogNotice, contains('Not saved'));
      expect(sim.s.catalogDrafts[chat]?.metadata, book);
      expect(catalog().page(sim.s)?.chat, '#general');
      return;
    }
    if (outcome == 'stop' || outcome == 'pair changed') {
      // A running driver promises a receipt (doc/catalog.md). A stop
      // ends the request even if the result never arrived.
      if (outcome == 'stop') {
        sim.take();
        sim.fire(const CoreStopped('lost connection'));
      } else {
        sim.fire(CoreSnapshot(peer.push({'remote_endpoint': 'ef' * 32})));
        sim.deliver();
      }
      checkSharedSettled(sim.s, outcome);
      if (outcome == 'pair changed') expect(sim.s.catalogDrafts, isEmpty);
      return;
    }
    final overtaken = tc.draw(booleans());
    if (overtaken) {
      sim.fire(CoreSnapshot(peer.push()));
      expect(sim.s.catalogWaiting?.sent, write.seq);
    }
    final before = sim.s.core;
    sim.deliver();
    if (overtaken) expect(sim.s.core, same(before));
    checkSharedSettled(sim.s, outcome);
    expect(sim.s.dialog, isNull);
    expect(sim.s.activeChat, '#general');
    if (outcome == 'saved') {
      expect(sim.s.catalogDrafts, isEmpty);
      expect(sim.s.catalogNotice, contains(chat));
      expect(
        sim.s.core.catalog!.rows.singleWhere((r) => r.id == id).metadata,
        book,
      );
    } else {
      expect(sim.s.lastError, contains('Not saved'));
      expect(sim.s.catalogDrafts[chat]?.metadata, book);
    }
    sim.fire(const ShowFiles('#general'));
    sim.fire(const ShowCatalog('#general'));
    expect(
      sim.sent('catalog').command.args['action'],
      containsPair('chat', '#general'),
    );
    sim.deliverAll();
    expect(catalog().page(sim.s)?.chat, '#general');
    checkSharedSettled(sim.s, outcome);
  }, testCases: 20);

  test('a catalog conflict after Escape is explained without taking focus', () {
    final sim = Sim(answers: SharedPeer().answers)
      ..run(const SelectChat('#dev'))
      ..type('#dev', 'unfinished')
      ..run(const ShowFiles('#dev'))
      ..run(const ShowCatalog('#dev'));
    sim.run(
      StartListing(
        sim.showing<CatalogDialog>(),
        row: sim.s.core.catalog!.rows.first,
        unlist: true,
      ),
    );
    sim.fire(ConfirmListing(sim.showing<CatalogDialog>()));
    expect(sim.inFlight.single.error, 'conflicting_listing');
    sim.fire(const Escape());
    sim.deliverAll();
    expect(sim.s.lastError, isNotNull);
    expect(sim.s.lastError, isNot(contains('conflicting_listing')));
    expect(sim.s.dialog, isNull);
    expect(sim.s.activeChat, '#dev');
    expect(sim.conv('#dev').draft, 'unfinished');
  });

  group('simulated file receipts', () {
    const file = (chat: '#dev', sender: localMember, id: 'case');
    late Sim sim;
    late Outstanding outstanding;
    void checked(UiEvent e) {
      final before = sim.s;
      sim.fire(e);
      checkStep(before, e, sim.s, sim.effects, describe(e), outstanding);
    }

    setUp(() {
      sim = Sim();
      outstanding = Outstanding();
      checked(Inject(Command.fileOffer(sender: file.sender)));
      checked(sim.receiveAnswer());
    });

    test('the answer to open shows the file', () {
      checked(const FileAct(file, 'open'));
      expect(sim.s.dialog, isNull);
      checked(sim.receiveAnswer());
      expect(sim.showing<FileDemoDialog>().filename, 'case.zip');
    });

    test('open brings the card back before the repeated offer arrives', () {
      // The card must be present to ask. It can disappear while we wait.
      checked(const Inject(Command.snapshot()));
      checked(Inject(Command.fileOffer(sender: file.sender)));
      checked(const FileAct(file, 'open'));
      final missing = sim.take().toJson()..['files'] = <Object?>[];
      checked(CoreSnapshot(Snapshot.fromJson(missing)));
      expect(sim.s.file(file), isNull);
      checked(sim.receiveAnswer(1));
      expect(sim.showing<FileDemoDialog>().filename, 'case.zip');
      checked(sim.receiveAnswer());
      expect(sim.showing<FileDemoDialog>().filename, 'case.zip');
    });

    test('an unrelated snapshot cannot open a file', () {
      checked(const FileAct(file, 'open'));
      checked(const Inject(Command.snapshot()));
      checked(sim.receiveAnswer(1));
      expect(sim.s.dialog, isNull);
      checked(sim.receiveAnswer());
      expect(sim.showing<FileDemoDialog>().op, 'open');
    });
  });

  property('any sequence of events keeps the window consistent', (tc) {
    final peer = tc.draw(booleans(p: 0.4))
        ? SharedPeer(
            acceptWrites: tc.draw(booleans()),
            size: pick(tc, SharedSize.values),
          )
        : null;
    final sim = Sim(
      start: tc.draw(booleans(p: 0.9)),
      answers: peer?.answers,
      calendarTime: drawMoment(tc),
    );
    final log = <String>[];
    final outstanding = Outstanding();
    CoreSnapshot nextAnswer() => sim.receiveAnswer(
      tc.draw(integers(min: 0, max: sim.inFlight.length - 1)),
    );
    void checked(UiEvent e) {
      final before = sim.s;
      sim.fire(e);
      log.add(describe(e));
      final why = log.join('\n');
      checkInvariants(sim.s, why);
      checkStep(before, e, sim.s, sim.effects, why, outstanding);
      checkToday(sim);
    }

    // Often the window has been arranged before anything else happens.
    if (peer != null && sim.s.baseline) checked(const SelectChat('#dev'));
    final arranged = tc.draw(integers(min: 0, max: 12));
    for (var i = 0; i < arranged; i++) {
      checked(drawLayoutEvent(tc, sim));
    }
    final n = tc.draw(integers(min: 0, max: 60));
    for (var i = 0; i < n; i++) {
      final k = tc.draw(integers(min: 0, max: 9));
      if (k < 3 && sim.inFlight.isNotEmpty) {
        checked(nextAnswer());
      } else if (k == 3 && sim.delivered.isNotEmpty) {
        // A stale answer arrives again.
        checked(CoreSnapshot(pick(tc, sim.delivered)));
      } else if (peer != null &&
          sim.s.baseline &&
          (k == 4 || k == 5 && sim.s.dialog is LibraryDialog)) {
        checked(CoreSnapshot(drawPush(tc, peer)));
      } else {
        checked(drawEvent(tc, sim));
      }
    }

    // Once every answer is in, each submission is exactly one row and
    // nothing typed has been lost.
    while (sim.inFlight.isNotEmpty) {
      checked(nextAnswer());
    }
    final why = log.join('\n');
    checkInvariants(sim.s, why);
    checkSharedSettled(sim.s, why);
    for (final c in sim.submitted) {
      final rows = sim.s.core.rows.where(
        (r) => r.chat == c.args['chat'] && r.id == c.args['id'],
      );
      expect(rows, hasLength(1), reason: why);
      expect(rows.single.text, c.args['text'], reason: why);
      expect(rows.single.outgoing, isTrue, reason: why);
    }
  }, testCases: 500);

  property('a page goes through every command of the layout', (tc) {
    final sim = Sim(calendarTime: drawMoment(tc));
    final log = <String>[];
    final outstanding = Outstanding();
    final line = InputLine();
    void checked(UiEvent e) {
      final before = sim.s;
      sim.fire(e);
      log.add(describe(e));
      final why = log.join('\n');
      checkInvariants(sim.s, why);
      line.check(sim.s, why);
      checkStep(before, e, sim.s, sim.effects, why, outstanding);
    }

    final others = ['#dev', '#design', '#music', '@mira'];
    for (var n = tc.draw(integers(min: 0, max: 4)); n > 0; n--) {
      checked(SelectChat(pick(tc, others), beside: true));
    }
    int way() => pick(tc, const [-1, 1]);
    String other() => pick(tc, [
      for (final item in sim.s.items)
        if (item.chat != filmPane) item.chat,
      if (sim.s.items.length == 1) filmPane,
    ]);
    // Each of them comes while the page is the active item.
    final commands = <UiEvent Function()>[
      () => FocusColumn(way()),
      () => FocusInStack(way()),
      () => ScrollStrip(way()),
      () => MoveDivider(way() * 3),
      () => const Consume(),
      () => const Consume(),
      () => const Expel(),
      () => StackColumn(filmPane, under: other()),
      () => StackColumn(other(), under: filmPane),
      () => MoveColumn(way()),
      () => SwitchSpace(way()),
      () => DragColumn(
        filmPane,
        tc.draw(integers(min: 0, max: sim.s.spaces.length)),
      ),
      () => const CycleWidth(filmPane),
      () => ViewportChanged(
        fit: tc.draw(integers(min: 1, max: 3)),
        lines: tc.draw(integers(min: 8, max: 40)),
      ),
      () => SelectChat(pick(tc, others)),
      () => SelectChat(pick(tc, others), beside: true),
      () => const CloseItem(filmPane),
      () => const FilmNamed(null),
    ];
    while (commands.isNotEmpty) {
      if (sim.s.film == null) checked(const FilmNamed('Trip'));
      checked(const ShowPage(filmPane));
      expect(sim.s.activeChat, filmPane, reason: log.join('\n'));
      final at = tc.draw(integers(min: 0, max: commands.length - 1));
      checked(commands.removeAt(at)());
    }
  });

  property(
    'width, scrolling and Overview preserve the focused pane and drafts',
    (tc) {
      final sim = Sim()..type('#general', 'unfinished');
      for (final chat in ['#dev', '#design', '#music', '@mira']) {
        sim.run(SelectChat(chat, beside: true));
      }
      for (var i = 0; i < 24; i++) {
        final before = sim.s;
        final active = before.activeChat!;
        final delta = tc.draw(booleans()) ? 1 : -1;
        final target = pick(tc, before.items).chat;
        final event = pick<UiEvent>(tc, [
          CycleWidth(active),
          CycleWidth(active),
          CycleWidth(target),
          ViewportChanged(fit: tc.draw(integers(min: 1, max: 4)), lines: 30),
          FocusColumn(delta),
          ScrollStrip(delta),
          ReorderColumn(active, target),
        ]);
        if (event is ReorderColumn) sim.run(const OpenOverview());
        sim.run(event);
        if (event is ReorderColumn) {
          expect(sim.s.place(active)!.column, before.place(target)!.column);
          sim.run(const Escape());
        }
        if (event is! FocusColumn && event is! ScrollStrip) {
          expect(sim.s.activeChat, active);
        }
        if (event is CycleWidth && (before.narrow || event.chat != active)) {
          expect(sim.s.activeSpace.toJson(), before.activeSpace.toJson());
        }
        expect(sim.s.conv('#general').draft, 'unfinished');
        expect(onScreen(sim.s), contains(sim.s.activeChat));
        checkInvariants(sim.s, '$i: ${event.runtimeType}');
      }
    },
    testCases: 100,
  );

  property('back then forward returns to the same conversation', (tc) {
    final sim = Sim();
    final n = tc.draw(integers(min: 0, max: 12));
    for (var i = 0; i < n; i++) {
      sim.run(
        tc.draw(booleans(p: 0.7))
            ? SelectChat(pick(tc, chats), beside: tc.draw(booleans(p: 0.2)))
            : Navigate(pick(tc, const [Nav.back, Nav.forward, Nav.lastBuffer])),
      );
    }
    final before = sim.s.activeChat;
    final cursor = sim.s.activeItem!.cursor;
    sim.run(const Navigate(Nav.back));
    if (sim.s.activeItem!.cursor != cursor) {
      sim.run(const Navigate(Nav.forward));
      expect(sim.s.activeChat, before);
    }
    // Alt+/ twice is a round trip.
    final here = sim.s.activeChat;
    sim.run(const Navigate(Nav.lastBuffer));
    if (sim.s.activeChat != here) {
      sim.run(const Navigate(Nav.lastBuffer));
      expect(sim.s.activeChat, here);
    }
    // And after going somewhere new, Alt+/ goes back to where it was.
    final from = sim.s.activeChat;
    final to = unopened(tc, sim);
    sim.run(SelectChat(to));
    expect(sim.s.activeChat, to);
    sim.run(const Navigate(Nav.lastBuffer));
    expect(sim.s.activeChat, from);
    sim.run(const Navigate(Nav.lastBuffer));
    expect(sim.s.activeChat, to);
  }, testCases: 300);

  property('a stack shares its lines by weight: all of them, six at least '
      'each, and never fewer to a bigger share', (tc) {
    final column = Col(LayoutItem('a'));
    final n = tc.draw(integers(min: 2, max: maxStack));
    for (var i = 1; i < n; i++) {
      column.items.add(LayoutItem('$i'));
    }
    for (final item in column.items) {
      item.weight = tc.draw(integers(min: 1, max: 60));
    }
    final lines = tc.draw(integers(min: 0, max: 90));
    final why = '${[for (final item in column.items) item.weight]} in $lines';
    final h = UiState(clientId: 'c').heights(column, lines);
    final total = lines - (n - 1) * itemChromeLines;
    if (total < n * minItemLines) {
      expect(h, isNull, reason: why);
      return;
    }
    expect(h, hasLength(n), reason: why);
    expect(h!.fold(0, (sum, x) => sum + x), total, reason: '$h: $why');
    for (var i = 0; i < n; i++) {
      expect(h[i], greaterThanOrEqualTo(minItemLines), reason: '$h: $why');
      for (var j = 0; j < n; j++) {
        final more = column.items[i].weight - column.items[j].weight;
        if (more > 0) {
          expect(h[i], greaterThanOrEqualTo(h[j]), reason: '$h: $why');
        }
        if (more == 0) {
          expect((h[i] - h[j]).abs(), lessThan(2), reason: '$h: $why');
        }
      }
    }
  }, testCases: 500);

  property('a stopped core gives back everything unanswered', (tc) {
    final sim = Sim();
    sim.receive('#dev', 'q', 'who brings what?');
    sim.receive('@mira', 'q', 'Need a lift?');
    // Each submission's chat, id and draft exactly as typed, in order,
    // and whether it was a reply to the message above.
    final typed = <(String, String, String, bool)>[];
    final n = tc.draw(integers(min: 1, max: 6));
    for (var i = 0; i < n; i++) {
      final chat = pick(tc, const ['#dev', '@mira']);
      final text = pick(tc, const ['one', ' two ', 'three\nfour']);
      final reply = tc.draw(booleans(p: 0.4));
      sim.fire(SelectChat(chat));
      sim.fire(DraftChanged(chat, text, 0, 0));
      if (reply) sim.fire(Reply(chat, 'q'));
      sim.fire(Submit(chat));
      final sent = sim.effects.whereType<SendCommand>().single.command;
      typed.add((chat, sent.args['id']! as String, text, reply));
      if (tc.draw(booleans(p: 0.3))) sim.deliver();
    }
    final left = tc.draw(sampled(const ['', 'unsent']));
    sim.fire(DraftChanged('#dev', left, 0, 0));
    sim.fire(const CoreStopped('gone'));
    for (final chat in const ['#dev', '@mira']) {
      // Owed: whatever was submitted here and never shown as a row.
      final owed = [
        if (chat == '#dev' && left.isNotEmpty) (left, null),
        for (final (c, id, text, reply) in typed)
          if (c == chat && sim.s.row(c, id) == null) (text, reply ? 'q' : null),
      ];
      sim.fire(SelectChat(chat));
      final count = sim.conv(chat).otherDrafts.length;
      expect(count + (sim.conv(chat).hasDraft ? 1 : 0), owed.length);
      for (final draft in owed) {
        expect(
          (sim.conv(chat).draft, sim.conv(chat).quote),
          draft,
          reason: chat,
        );
        sim.fire(NextDraft(chat));
        expect(sim.effects, isEmpty);
      }
    }
    // And nothing can be sent into the void afterwards.
    sim.fire(const Submit('#dev'));
    expect(sim.effects, isEmpty);
  }, testCases: 200);

  /// A window after some random use, with nothing over it.
  Sim used(TestCase tc) {
    final sim = Sim();
    final n = tc.draw(integers(min: 0, max: 30));
    for (var i = 0; i < n; i++) {
      sim.run(
        tc.draw(booleans()) ? drawLayoutEvent(tc, sim) : drawEvent(tc, sim),
      );
    }
    sim.run(const JumpCancel());
    sim.run(const Escape());
    return sim;
  }

  /// The layout without where each strip is scrolled to.
  String placed(UiState s) => jsonEncode([
    s.space,
    for (final sp in s.spaces) sp.toJson()..remove('first'),
  ]);

  property('a column moved to another space and back is where it was', (tc) {
    final sim = used(tc);
    // A column with a neighbour on its left: that one keeps its place
    // for it.  (The first column of a strip comes back as the second.)
    final chat = unopened(tc, sim);
    sim.run(SelectChat(chat, beside: true));
    sim.run(FocusItem(chat));
    final before = sim.s;
    final way = pick(tc, const [-1, 1]);
    sim.run(MoveColumn(way));
    if (way < 0 && before.space == 0) {
      // Nothing is above the first space.
      expect(placed(sim.s), placed(before));
      return;
    }
    expect(sim.s.space, before.space + way);
    expect(sim.s.activeChat, chat);
    sim.run(MoveColumn(-way));
    expect(placed(sim.s), placed(before));
    expect(sim.s.convs.map((k, v) => MapEntry(k, v.toJson())), {
      for (final e in before.convs.entries) e.key: e.value.toJson(),
    });
  }, testCases: 300);

  property('consuming a column and expelling it again undoes it', (tc) {
    final sim = used(tc);
    final chat = unopened(tc, sim);
    sim.run(SelectChat(chat, beside: true));
    final before = sim.s;
    final active = before.activeChat;
    sim.run(const Consume());
    if (before.activeSpace.column!.items.length == maxStack) {
      // A full stack takes nothing.
      expect(whole(sim.s), whole(before));
      return;
    }
    // It went under the items already there, and focus stayed.
    expect(sim.s.activeSpace.column!.items.last.chat, chat);
    expect(sim.s.activeChat, active);
    // Alt+Down reaches it, and Alt+] gives it its column back.
    sim.run(const FocusInStack(1));
    sim.run(const FocusInStack(1));
    expect(sim.s.activeChat, chat);
    sim.run(const Expel());
    expect(arrangement(sim.s), arrangement(before));
    expect(histories(sim.s), histories(before));
    expect(names(sim.s), names(before));
    expect(sim.s.activeChat, chat);
    expect(sim.s.space, before.space);
  }, testCases: 300);

  group('interaction reference checks', () {
    late Sim sim;
    setUp(() {
      sim = Sim();
      sim.online(true);
      sim.run(const SelectChat('#dev'));
    });

    /// The columns of the space on screen, and what the window shows.
    List<List<String>> strip() => arrangement(sim.s)[sim.s.space];
    List<String> shown() => [for (final item in sim.s.visibleItems) item.chat];

    /// Opens [chats] in columns of their own to the right of the active
    /// one, in this order, leaving the keyboard where it is.
    void beside(List<String> chats) {
      for (final chat in chats.reversed) {
        sim.run(SelectChat(chat, beside: true));
      }
    }

    /// Runs [event] where it must do nothing at all.
    void nothing(UiEvent event) {
      final before = sim.json;
      sim.run(event);
      expect(sim.json, before, reason: describe(event));
    }

    test('W01: a private reply leaves the channel draft and caret', () {
      const draft = 'I can bring the soldering iron.';
      final caret = draft.indexOf('iron');
      sim.type('#dev', draft, caret: caret);
      sim.receive('@mira', 'd1', 'Need a lift?');
      expect(sim.s.activeChat, '#dev');
      expect(sim.conv('@mira').unread, 1);
      expect(sim.rows('#dev'), isEmpty);

      sim.run(const GoToNumber(7));
      expect(sim.s.activeChat, '@mira');
      expect(sim.conv('@mira').unread, 0);
      sim.type('@mira', 'Yes, please!');
      sim.run(const Submit('@mira'));
      expect(sim.conv('@mira').draft, '');
      expect(sim.rows('@mira').map((r) => r.text), [
        'Need a lift?',
        'Yes, please!',
      ]);

      sim.run(const GoToNumber(3));
      expect(sim.s.activeChat, '#dev');
      expect(sim.conv('#dev').draft, draft);
      expect(sim.conv('#dev').selBase, caret);
      // A later DM receipt touches only Mira's conversation.
      final id = sim.rows('@mira').last.id;
      sim.run(Inject(Command.receipt(chat: '@mira', id: id, kind: 'device')));
      expect(deliveryLabel(sim.rows('@mira').last), 'Delivered to device');
      expect(sim.rows('#dev'), isEmpty);
      expect(sim.conv('#dev').draft, draft);
    });

    test('W05/check 01: reacting keeps the caret, Reply moves it', () {
      sim.receive('@mira', 'd1', 'Need a lift?');
      sim.run(const SelectChat('@mira', beside: true));
      expect(sim.s.activeChat, '#dev');
      for (final who in ['noah', 'kai', 'tess']) {
        sim.run(
          Inject(
            Command.reacted(
              chat: '@mira',
              msg: 'd1',
              emoji: '❤️',
              member: who,
              want: true,
              opid: who,
            ),
          ),
        );
      }
      sim.run(const ToggleReaction('@mira', 'd1', '❤️'));
      expect(sim.rows('@mira').single.reactions['❤️']!.members, hasLength(4));
      expect(sim.s.activeChat, '#dev');
      sim.run(const ToggleReaction('@mira', 'd1', '❤️'));
      expect(sim.rows('@mira').single.reactions['❤️']!.members, hasLength(3));
      expect(sim.s.activeChat, '#dev');

      sim.run(const Reply('@mira', 'd1'));
      expect(sim.s.activeChat, '@mira');
      expect(sim.conv('@mira').quote, 'd1');
      // Switching away and back keeps the quote; Escape drops only it.
      sim.type('@mira', 'on my way');
      sim.run(const FocusItem('#dev'));
      sim.run(const FocusItem('@mira'));
      expect(sim.conv('@mira').quote, 'd1');
      sim.run(const Escape());
      expect(sim.conv('@mira').quote, isNull);
      expect(sim.conv('@mira').draft, 'on my way');
      // Sending posts one linked reply and uses the quote up.
      sim.run(const Reply('@mira', 'd1'));
      sim.run(const Submit('@mira'));
      expect(sim.rows('@mira').last.reply, 'd1');
      expect(sim.rows('@mira').last.text, 'on my way');
      expect(sim.conv('@mira').quote, isNull);
    });

    test('W05: two quick toggles before any answer cancel out', () {
      sim.receive('#dev', 'x', 'board');
      sim.fire(const ToggleReaction('#dev', 'x', '👍'));
      sim.fire(const ToggleReaction('#dev', 'x', '👍'));
      sim.deliverAll();
      expect(sim.rows('#dev').single.reactions, isEmpty);
    });

    test('W05: a pending ❤️ does not count as a 👍', () {
      sim.receive('#dev', 'x', 'board');
      sim.fire(const ToggleReaction('#dev', 'x', '❤️'));
      expect(sim.s.reacted('#dev', 'x', '❤️'), isTrue);
      expect(sim.s.reacted('#dev', 'x', '👍'), isFalse);
      sim.fire(const ToggleReaction('#dev', 'x', '👍'));
      sim.deliverAll();
      expect(sim.rows('#dev').single.reactions.keys, ['❤️', '👍']);
      expect(sim.s.reacted('#dev', 'x', '❤️'), isTrue);
      expect(sim.s.reacted('#dev', 'x', '👍'), isTrue);
    });

    test('W06/check 02: a retry and two receipts leave one row', () {
      sim.type('#dev', 'first');
      sim.run(const Submit('#dev'));
      final id = sim.rows('#dev').single.id;
      expect(deliveryLabel(sim.rows('#dev').single), 'Sending…');
      sim.type('#dev', 'unrelated');
      sim.run(Inject(Command.timeout(chat: '#dev', id: id, attempt: 1)));
      expect(deliveryLabel(sim.rows('#dev').single), 'No confirmation');
      expect(sim.s.flagged('#dev'), isTrue);

      sim.run(RetrySend('#dev', id));
      expect(deliveryLabel(sim.rows('#dev').single), 'Retrying…');
      sim.run(const SelectChat('@mira'));
      for (var i = 0; i < 2; i++) {
        sim.run(Inject(Command.receipt(chat: '#dev', id: id, kind: 'peer')));
      }
      sim.run(const SelectChat('#dev'));
      expect(sim.rows('#dev'), hasLength(1));
      expect(deliveryLabel(sim.rows('#dev').single), 'Sent to a peer');
      expect(sim.s.flagged('#dev'), isFalse);
      expect(sim.conv('#dev').draft, 'unrelated');
      // Retrying a confirmed row sends nothing.
      sim.fire(RetrySend('#dev', id));
      expect(sim.effects, isEmpty);
    });

    test('W08: two drafts survive displacing and recovering a neighbour', () {
      sim.type('#dev', 'dev draft');
      sim.run(const SelectChat('@mira', beside: true));
      sim.type('@mira', 'mira draft');
      // A third conversation takes the place beside #dev.  The strip has
      // no cap: the displaced neighbour moves along it, out of a window
      // that shows two, and a third visible pane never appears.
      sim.run(const SelectChat('#general', beside: true));
      expect(strip(), [
        ['#dev'],
        ['#general'],
        ['@mira'],
      ]);
      expect(shown(), ['#dev', '#general']);
      expect(sim.s.activeChat, '#dev');
      // Recovering it scrolls the strip to it; nothing opens twice.
      sim.run(const SelectChat('@mira', beside: true));
      expect(sim.s.activeChat, '@mira');
      expect(shown(), ['#general', '@mira']);
      expect(sim.s.items, hasLength(3));
      sim.run(const SelectChat('#dev'));
      expect(shown(), ['#dev', '#general']);
      sim.run(const OpenOverview());
      // Sending is blocked while the dialog is open.
      sim.fire(const Submit('#dev'));
      expect(sim.effects, isEmpty);
      sim.run(const Escape());
      expect(sim.s.dialog, isNull);
      expect(sim.s.activeChat, '#dev');
      expect(sim.conv('#dev').draft, 'dev draft');
      expect(sim.conv('@mira').draft, 'mira draft');
      expect(sim.s.items, hasLength(3));
      // Selecting an open chat focuses it rather than duplicating it.
      sim.run(const SelectChat('@mira'));
      expect(sim.s.items, hasLength(3));
      expect(sim.s.activeChat, '@mira');
      sim.run(const CloseItem('#dev'));
      expect(sim.s.activeChat, '@mira');
      expect(sim.conv('#dev').draft, 'dev draft');
    });

    test('W09: a quiet channel comes back with a message, and stays', () {
      bool quiet() => sim.s.quietChannels.any((c) => c.id == '#woodworking');
      expect(quiet(), isTrue);
      sim.receive('#woodworking', 'w1', 'new plane');
      sim.receive('#woodworking', 'w2', 'photos soon');
      expect(quiet(), isFalse);
      expect(sim.conv('#woodworking').unread, 2);

      sim.run(const OpenPicker());
      sim.run(const PickerQuery('wood'));
      expect(sim.s.pickerMatches.map((c) => c.id), ['#woodworking']);
      expect(sim.conv('#woodworking').unread, 2);
      sim.run(const PickerChoose());
      expect(sim.s.activeChat, '#woodworking');
      expect(sim.conv('#woodworking').unread, 0);
      sim.run(const SelectChat('#dev'));
      expect(quiet(), isFalse);
    });

    test('W10: a visible but unfocused pane stays unread', () {
      sim.run(const SelectChat('@mira', beside: true));
      sim.receive('@mira', 'd1', 'Need a lift?');
      expect(sim.conv('@mira').unread, 1);
      sim.run(const OpenOverview());
      sim.run(const Escape());
      expect(sim.conv('@mira').unread, 1);
      sim.run(const FocusItem('@mira'));
      expect(sim.conv('@mira').unread, 0);

      // Reading history: arrivals wait below, focus or not.
      sim.run(const Scrolled('@mira', atEnd: false));
      sim.receive('@mira', 'd2', 'hello?');
      sim.receive('@mira', 'd3', 'ok');
      expect(sim.conv('@mira').unread, 2);
      sim.run(const SelectChat('#dev'));
      sim.run(const SelectChat('@mira'));
      expect(sim.conv('@mira').unread, 2);
      expect(sim.conv('@mira').atEnd, isFalse);
      // An unfocused window does not read either.
      sim.run(const WindowFocusChanged(false));
      sim.run(const JumpToLatest('@mira'));
      expect(sim.conv('@mira').unread, 2);
      sim.run(const WindowFocusChanged(true));
      expect(sim.conv('@mira').unread, 0);
    });

    test('W10: choosing a pane\'s new messages control reads that pane', () {
      sim.run(const SelectChat('@mira', beside: true));
      sim.run(const Scrolled('#dev', atEnd: false));
      sim.run(const Scrolled('@mira', atEnd: false));
      sim.receive('#dev', 'x', 'anyone there?');
      sim.receive('@mira', 'd1', 'Need a lift?');
      sim.receive('@mira', 'd2', 'hello?');
      expect(sim.s.activeChat, '#dev');
      expect(sim.conv('@mira').unread, 2);

      // The control of the pane not in use: that pane is now in use, at
      // its end and read.  Its neighbour stays where its reader left it.
      sim.run(const JumpToLatest('@mira'));
      expect(sim.s.activeChat, '@mira');
      expect(sim.conv('@mira').atEnd, isTrue);
      expect(sim.conv('@mira').unread, 0);
      expect(sim.conv('#dev').atEnd, isFalse);
      expect(sim.conv('#dev').unread, 1);
      expect(strip(), [
        ['#dev'],
        ['@mira'],
      ]);

      // A conversation with no pane has no control to choose.
      sim.receive('@noah', 'n1', 'ping');
      final before = jsonEncode(sim.s.toJson());
      sim.run(const JumpToLatest('@noah'));
      expect(jsonEncode(sim.s.toJson()), before);
      expect(sim.conv('@noah').unread, 1);
    });

    test('W10: messages arriving under the open drawer stay unread', () {
      sim.run(const ViewportChanged(fit: 1, lines: 40));
      sim.run(const DrawerChanged(true));
      sim.receive('#dev', 'x', 'anyone there?');
      expect(sim.s.activeChat, '#dev');
      expect(sim.conv('#dev').unread, 1);
      // Escape closes the drawer, and only then is the message read.
      sim.run(const Escape());
      expect(sim.s.drawerOpen, isFalse);
      expect(sim.conv('#dev').unread, 0);
    });

    test('Escape closes the drawer before it drops a quote', () {
      sim.receive('#dev', 'x', 'board');
      sim.run(const Reply('#dev', 'x'));
      sim.run(const DrawerChanged(true));
      sim.run(const Escape());
      expect(sim.s.drawerOpen, isFalse);
      expect(sim.conv('#dev').quote, 'x');
      sim.run(const Escape());
      expect(sim.conv('#dev').quote, isNull);
    });

    test('only full web addresses reach the external handler', () {
      for (final url in [
        'file:///tmp/page',
        'javascript:alert(1)',
        'http:',
        'https:///path',
        'https://a@b/',
        'mailto:a@b',
      ]) {
        sim.fire(OpenLink(url));
        expect(sim.effects, isEmpty, reason: url);
      }
      const url = 'http://example.org/a?b=c&d=e#part';
      sim.fire(const OpenLink(url));
      expect(
        sim.effects.single,
        isA<LaunchLink>().having((e) => e.uri.toString(), 'uri', url),
      );
      expect(sim.s.dialog, isNull);
      sim.run(const OpenPicker());
      sim.run(const LinkFailed(url));
      expect(sim.s.dialog, isA<PickerDialog>());
    });

    test('W11: offline work is queued and sent once', () {
      sim.receive('#dev', 'x', 'sure!');
      sim.online(false);
      sim.type('#dev', 'first');
      sim.run(const Submit('#dev'));
      expect(deliveryLabel(sim.rows('#dev').last), 'Queued on this device');
      sim.type('#dev', 'second');
      sim.run(const ToggleReaction('#dev', 'x', '❤️'));
      expect(sim.rows('#dev').first.reactions['❤️']!.pending, isTrue);
      // Two opposite toggles: no net change.
      sim.run(const ToggleReaction('#dev', 'x', '👍'));
      sim.run(const ToggleReaction('#dev', 'x', '👍'));
      expect(sim.rows('#dev').first.reactions.keys, ['❤️']);

      sim.online(true);
      final sent = sim.rows('#dev').where((r) => r.text == 'first');
      expect(sent, hasLength(1));
      expect(deliveryLabel(sent.single), 'Sending…');
      sim.run(
        Inject(Command.receipt(chat: '#dev', id: sent.single.id, kind: 'peer')),
      );
      expect(sim.rows('#dev').where((r) => r.outgoing), hasLength(1));
      expect(sim.conv('#dev').draft, 'second');
      expect(sim.rows('#dev').first.reactions['❤️']!.members, ['will']);
      expect(sim.rows('#dev').first.reactions['❤️']!.pending, isFalse);
    });

    test('N01/check 06: Alt+J 1 1 opens #introductions, no stray digits', () {
      sim.type('#dev', 'draft', caret: 2);
      sim.fire(const JumpStart());
      expect(sim.effects.single, isA<StartJumpTimer>());
      sim.run(const JumpDigit(1));
      expect(sim.s.jump, '1');
      sim.run(const JumpDigit(1));
      expect(sim.s.jump, isNull);
      expect(sim.s.activeChat, '#introductions');
      expect(sim.s.channels.map((c) => c.id), contains('#introductions'));
      expect(sim.conv('#dev').draft, 'draft');
      expect(sim.conv('#dev').selBase, 2);
      // Open, it has a row before the direct messages.
      expect(sim.s.numbers['#introductions'], 7);
      expect(sim.s.numbers['#trading'], 26);

      // A number with no conversation does nothing; a stale timer too.
      final before = sim.json;
      sim.run(const JumpStart());
      final token = sim.s.jumpToken;
      sim.run(const JumpDigit(9));
      sim.run(const JumpDigit(9));
      sim.run(JumpTimeout(token - 1));
      expect(
        jsonDecode(sim.json)..remove('jumpToken'),
        jsonDecode(before)..remove('jumpToken'),
      );
      sim.run(const JumpStart());
      sim.run(JumpTimeout(sim.s.jumpToken));
      expect(sim.s.jump, isNull);
    });

    test('N01: the timer of a cancelled jump does not end the next one', () {
      sim.fire(const JumpStart());
      final first = (sim.effects.single as StartJumpTimer).token;
      sim.run(const Escape());
      sim.fire(const JumpStart());
      final second = (sim.effects.single as StartJumpTimer).token;
      sim.run(const JumpDigit(1));
      sim.run(JumpTimeout(first));
      expect(sim.s.jump, '1');
      sim.run(const JumpDigit(1));
      expect(sim.s.activeChat, '#introductions');
      // Its own timer does end a jump.
      sim.run(const JumpStart());
      sim.run(JumpTimeout(second));
      expect(sim.s.jump, '');
      sim.run(JumpTimeout(sim.s.jumpToken));
      expect(sim.s.jump, isNull);
    });

    test('pane history: Alt+/ returns to the previous conversation', () {
      sim.run(const SelectChat('#general'));
      sim.run(const SelectChat('@mira'));
      sim.run(const Navigate(Nav.lastBuffer));
      expect(sim.s.activeChat, '#general');
      sim.run(const Navigate(Nav.lastBuffer));
      expect(sim.s.activeChat, '@mira');
      // A conversation showing in the other pane is not taken from it.
      sim.run(const SelectChat('#general', beside: true));
      sim.run(const Navigate(Nav.lastBuffer));
      expect(strip(), [
        ['@mira'],
        ['#general'],
      ]);
    });

    test('pane history: Alt+< twice, Alt+> once', () {
      sim.run(const SelectChat('#general'));
      sim.run(const SelectChat('#dev'));
      sim.run(const SelectChat('#woodworking'));
      sim.run(const SelectChat('@mira', beside: true));
      expect(sim.s.activeChat, '#woodworking');
      sim.run(const Navigate(Nav.back));
      sim.run(const Navigate(Nav.back));
      expect(sim.s.activeChat, '#general');
      sim.run(const Navigate(Nav.forward));
      expect(sim.s.activeChat, '#dev');
      expect(strip(), [
        ['#dev'],
        ['@mira'],
      ]);
      // Alt+a goes to the next unread buffer.
      sim.receive('#music', 'm', 'new mix');
      sim.run(const Navigate(Nav.nextUnread));
      expect(sim.s.activeChat, '#music');
      sim.run(const Navigate(Nav.previousChannel));
      // #dev is next door in the list and free to show.
      expect(sim.s.activeChat, '#dev');
    });

    test('a refused submission stays separate from newer typing', () {
      sim.type('#dev', ' keep me ');
      sim.fire(const Submit('#dev'));
      sim.fire(const DraftChanged('#dev', 'newer', 5, 5));
      final refused = sim.inFlight.removeAt(0);
      sim.fire(
        CoreSnapshot(
          Snapshot(
            rev: refused.rev,
            seq: refused.seq,
            error: 'disk full',
            online: refused.online,
            chats: refused.chats,
            rows: const [],
          ),
        ),
      );
      expect(sim.conv('#dev').draft, 'newer');
      expect(sim.conv('#dev').selBase, 5);
      sim.fire(const NextDraft('#dev'));
      expect(sim.conv('#dev').draft, ' keep me ');
      sim.fire(const NextDraft('#dev'));
      expect(sim.conv('#dev').draft, 'newer');
      expect(sim.conv('#dev').selBase, 5);
      expect(sim.s.lastError, 'disk full');
      // An unprompted failure is shown too, and an answer clears it.
      sim.run(const Inject(Command.snapshot()));
      expect(sim.s.lastError, isNull);
      sim.fire(
        CoreSnapshot(
          Snapshot(
            rev: sim.s.core.rev + 1,
            error: 'could not save',
            online: true,
            chats: sim.s.chats,
            rows: sim.s.core.rows,
          ),
        ),
      );
      expect(sim.s.lastError, 'could not save');
    });

    test('a refused reply comes back with its quote', () {
      sim.receive('#dev', 'x', 'who brings what?');
      sim.run(const Reply('#dev', 'x'));
      sim.type('#dev', 'the iron');
      sim.fire(const Submit('#dev'));
      expect(sim.conv('#dev').quote, isNull);
      final refused = sim.inFlight.removeAt(0);
      sim.fire(
        CoreSnapshot(
          Snapshot(
            rev: refused.rev,
            seq: refused.seq,
            error: 'disk full',
            online: refused.online,
            chats: refused.chats,
            rows: sim.s.core.rows,
          ),
        ),
      );
      expect(sim.conv('#dev').draft, 'the iron');
      expect(sim.conv('#dev').quote, 'x');
    });

    test('N02: Alt+[ stacks the column on the right under the focused one', () {
      beside(['#general', '@mira']);
      expect(strip(), [
        ['#dev'],
        ['#general'],
        ['@mira'],
      ]);
      sim.run(const Consume());
      expect(strip(), [
        ['#dev', '#general'],
        ['@mira'],
      ]);
      // Focus stays where it was, and the height is split evenly: the
      // 40 lines less the extra headers and dividers. The composer is shared.
      expect(sim.s.activeChat, '#dev');
      expect(sim.s.heights(sim.s.activeSpace.column!), [19, 18]);
      sim.run(const Consume());
      expect(strip(), [
        ['#dev', '#general', '@mira'],
      ]);
      expect(sim.s.heights(sim.s.activeSpace.column!), [12, 11, 11]);
      expect(shown(), ['#dev', '#general', '@mira']);
      // With no column on the right there is nothing to take.
      nothing(const Consume());
    });

    test('W08: Alt+Left and Alt+Right move focus along the strip, which '
        'scrolls only as far as shows the focused column', () {
      beside(['#general', '@mira', '#music']);
      sim.type('#dev', 'kept');
      expect(shown(), ['#dev', '#general']);
      nothing(const FocusColumn(-1));
      sim.run(const FocusColumn(1));
      expect(sim.s.activeChat, '#general');
      expect(shown(), ['#dev', '#general']);
      sim.run(const FocusColumn(1));
      expect(sim.s.activeChat, '@mira');
      expect(shown(), ['#general', '@mira']);
      sim.run(const FocusColumn(1));
      expect(sim.s.activeChat, '#music');
      expect(shown(), ['@mira', '#music']);
      nothing(const FocusColumn(1));
      // Coming back, the strip stays until focus would leave it.
      sim.run(const FocusColumn(-1));
      expect(sim.s.activeChat, '@mira');
      expect(shown(), ['@mira', '#music']);
      sim.run(const FocusColumn(-1));
      expect(shown(), ['#general', '@mira']);
      // A stack is entered at the item it last had focused.
      sim.run(const Consume());
      sim.run(const FocusInStack(1));
      sim.run(const FocusColumn(-1));
      expect(sim.s.activeChat, '#dev');
      sim.run(const FocusColumn(1));
      expect(sim.s.activeChat, '@mira');
      expect(strip(), [
        ['#dev'],
        ['#general', '@mira'],
        ['#music'],
      ]);
      expect(sim.conv('#dev').draft, 'kept');
      // A dialog keeps the keys.
      sim.run(const OpenOverview());
      nothing(const FocusColumn(-1));
    });

    test('W08: the pointer scrolls the strip, no further than its ends, '
        'and focus moves only to stay on screen', () {
      beside(['#general', '@mira', '#music']);
      nothing(const ScrollStrip(-1));
      // Focus was on the column that left the screen: it goes to the
      // nearest one still showing.
      sim.run(const ScrollStrip(1));
      expect(shown(), ['#general', '@mira']);
      expect(sim.s.activeChat, '#general');
      sim.run(const ScrollStrip(5));
      expect(shown(), ['@mira', '#music']);
      expect(sim.s.activeChat, '@mira');
      nothing(const ScrollStrip(1));
      sim.run(const FocusItem('#music'));
      // Focus that is still on screen stays where it is.
      sim.run(const ScrollStrip(-1));
      expect(shown(), ['#general', '@mira']);
      expect(sim.s.activeChat, '@mira');
      sim.run(const ScrollStrip(1));
      expect(sim.s.activeChat, '@mira');
      // The space remembers where its strip was scrolled to (N03).
      sim.run(const MoveColumn(1));
      sim.run(const SwitchSpace(-1));
      expect(shown(), ['#general', '#music']);
      sim.run(const ScrollStrip(-1));
      expect(shown(), ['#dev', '#general']);
      sim.run(const SwitchSpace(1));
      sim.run(const SwitchSpace(-1));
      expect(shown(), ['#dev', '#general']);
      // Unread stays with a column the scroll did not focus.
      sim.receive('#music', 'p1', 'hello');
      sim.run(const ScrollStrip(1));
      expect(sim.s.activeChat, '#general');
      expect(sim.conv('#music').unread, 1);
    });

    test('N02: a column dropped on another\'s lower edge joins it there', () {
      beside(['#general', '@mira']);
      sim.run(const StackColumn('#general', under: '@mira'));
      expect(strip(), [
        ['#dev'],
        ['@mira', '#general'],
      ]);
      expect(sim.s.activeChat, '#dev');
      // The column with the keyboard can be dropped too, and keeps it.
      sim.run(const StackColumn('#dev', under: '#general'));
      expect(strip(), [
        ['@mira', '#general', '#dev'],
      ]);
      expect(sim.s.activeChat, '#dev');
      // Dropped on itself, or naming nothing open: nothing.
      nothing(const StackColumn('#dev', under: '@mira'));
      nothing(const StackColumn('#dev', under: '@noah'));
      nothing(const StackColumn('@noah', under: '#dev'));
    });

    test('N02: a stack holds three items and takes no fourth', () {
      beside(['#general', '@mira', '@noah']);
      sim.run(const Consume());
      sim.run(const Consume());
      expect(strip(), [
        ['#dev', '#general', '@mira'],
        ['@noah'],
      ]);
      nothing(const Consume());
      nothing(const StackColumn('@noah', under: '@mira'));
      // A stack on the right moves in from its top while there is room.
      sim.run(const SelectChat('@noah'));
      sim.run(const Expel());
      nothing(const Expel());
      sim.run(const SelectChat('#music', beside: true));
      expect(strip(), [
        ['#dev', '#general', '@mira'],
        ['@noah'],
        ['#music'],
      ]);
      sim.run(const SelectChat('@mira'));
      sim.run(const Expel());
      sim.run(const SelectChat('@noah'));
      sim.run(const Consume());
      sim.run(const SelectChat('@mira'));
      expect(strip(), [
        ['#dev', '#general'],
        ['@mira'],
        ['@noah', '#music'],
      ]);
      sim.run(const SelectChat('#dev'));
      sim.run(const Consume());
      sim.run(const SelectChat('#general'));
      sim.run(const Expel());
      sim.run(const SelectChat('#dev'));
      expect(strip(), [
        ['#dev', '@mira'],
        ['#general'],
        ['@noah', '#music'],
      ]);
      sim.run(const SelectChat('#general'));
      sim.run(const Consume());
      expect(strip(), [
        ['#dev', '@mira'],
        ['#general', '@noah', '#music'],
      ]);
      sim.run(const SelectChat('#dev'));
      sim.run(const Consume());
      expect(strip(), [
        ['#dev', '@mira', '#general'],
        ['@noah', '#music'],
      ]);
      expect(sim.s.activeChat, '#dev');
    });

    test('N02: Alt+Up and Alt+Down move the keyboard within the stack', () {
      beside(['@mira']);
      sim.run(const Consume());
      sim.type('#dev', 'for the channel', caret: 3);
      sim.run(const Scrolled('#dev', atEnd: false));
      sim.run(const FocusInStack(1));
      expect(sim.s.activeChat, '@mira');
      // The input follows: this one takes typing and sending now.
      sim.type('@mira', 'for mira');
      sim.fire(const Submit('@mira'));
      expect(sim.effects.single, isA<SendCommand>());
      sim.deliverAll();
      // Below the lowest item there is nothing, nor above the highest.
      nothing(const FocusInStack(1));
      sim.run(const FocusInStack(-1));
      expect(sim.s.activeChat, '#dev');
      nothing(const FocusInStack(-1));
      // Each item kept its own draft, caret and place.
      expect(sim.conv('#dev').draft, 'for the channel');
      expect(sim.conv('#dev').selBase, 3);
      expect(sim.conv('#dev').atEnd, isFalse);
      expect(sim.conv('@mira').atEnd, isTrue);
      // The strip is untouched, and a dialog keeps the keys.
      expect(strip(), [
        ['#dev', '@mira'],
      ]);
      sim.run(const OpenOverview());
      nothing(const FocusInStack(1));
    });

    test('N02: in a shorter window a bigger share is never the shorter', () {
      beside(['@mira', '#general']);
      Col column() => sim.s.activeSpace.column!;
      sim.run(const ViewportChanged(fit: 2, lines: 27 + 2 * itemChromeLines));
      sim.run(const Consume());
      sim.run(const Consume());
      expect(sim.s.heights(column()), [9, 9, 9]);
      sim.run(MoveDivider(-3, above: column().items[0].chat));
      sim.run(MoveDivider(-1, above: column().items[1].chat));
      expect(sim.s.heights(column()), [6, 11, 10]);
      // Nineteen lines: the first keeps its six, and of the thirteen
      // left the bigger share of the other two gets the odd one.
      sim.run(const ViewportChanged(fit: 2, lines: 19 + 2 * itemChromeLines));
      expect(sim.s.heights(column()), [6, 7, 6]);
      // Back at the height they were set in, they are as they were set.
      sim.run(const ViewportChanged(fit: 2, lines: 27 + 2 * itemChromeLines));
      expect(sim.s.heights(column()), [6, 11, 10]);
    });

    test('N02: a heavier item never gets the shorter height when the '
        'window changes', () {
      beside(['@mira']);
      List<int>? heights() => sim.s.heights(sim.s.activeSpace.column!);
      // Thirty-three lines of log for the two.
      sim.run(const ViewportChanged(fit: 2, lines: 33 + itemChromeLines));
      sim.run(const Consume());
      expect(heights(), [17, 16]);
      sim.run(const MoveDivider(-1));
      expect(heights(), [16, 17]);
      // Twenty-one: the odd one goes to the bigger share.
      sim.run(const ViewportChanged(fit: 2, lines: 21 + itemChromeLines));
      expect(heights(), [10, 11]);
      sim.run(const ViewportChanged(fit: 2, lines: 33 + itemChromeLines));
      expect(heights(), [16, 17]);
    });

    test('W05: a recovered draft is brought back in its own item, in a '
        'stack without focus or in another space', () {
      // Two posts in @mira that the core never answers, each a reply.
      beside(['@mira', '#general']);
      sim.run(const Consume());
      sim.receive('@mira', 'q', 'Need a lift?');
      sim.run(const FocusInStack(1));
      sim.run(const Reply('@mira', 'q'));
      sim.fire(const DraftChanged('@mira', 'yes please', 3, 3));
      sim.fire(const Submit('@mira'));
      sim.fire(const DraftChanged('@mira', 'typed since', 5, 7));
      sim.fire(const FocusInStack(-1));
      sim.fire(const CoreStopped('gone'));
      expect(sim.s.activeChat, '#dev');
      expect(sim.conv('@mira').draft, 'typed since');
      expect(sim.conv('@mira').otherDrafts, hasLength(1));
      // From the item above, without focus.
      sim.fire(const NextDraft('@mira'));
      expect(sim.s.activeChat, '@mira');
      expect(sim.conv('@mira').draft, 'yes please');
      expect(sim.conv('@mira').quote, 'q');
      expect(
        [sim.conv('@mira').selBase, sim.conv('@mira').selExtent],
        [10, 10],
      );
      // And from another space: the window goes to it.
      sim.fire(const FocusItem('#general'));
      sim.fire(const MoveColumn(1));
      expect([sim.s.space, sim.s.activeChat], [1, '#general']);
      sim.fire(const NextDraft('@mira'));
      expect([sim.s.space, sim.s.activeChat], [0, '@mira']);
      expect(sim.conv('@mira').draft, 'typed since');
      expect(sim.conv('@mira').quote, isNull);
      expect([sim.conv('@mira').selBase, sim.conv('@mira').selExtent], [5, 7]);
      expect(sim.conv('@mira').otherDrafts.single.text, 'yes please');
    });

    test('W08: a conversation opened beside the last column on screen '
        'scrolls the strip to show both', () {
      beside(['@mira']);
      sim.run(const FocusItem('@mira'));
      expect(shown(), ['#dev', '@mira']);
      sim.run(const SelectChat('#general', beside: true));
      expect(sim.s.activeChat, '@mira');
      expect(shown(), ['@mira', '#general']);
      // One that fits beside it moves nothing.
      sim.run(const FocusItem('#dev'));
      expect(shown(), ['#dev', '@mira']);
      sim.run(const SelectChat('#music', beside: true));
      expect(shown(), ['#dev', '#music']);
    });

    test('N02: a divider moves by lines and leaves every item its six', () {
      beside(['@mira', '#general']);
      List<int>? heights() => sim.s.heights(sim.s.activeSpace.column!);
      // Thirty lines of log for a stack of three.
      sim.run(const ViewportChanged(fit: 2, lines: 30 + 2 * itemChromeLines));
      sim.run(const Consume());
      sim.run(const MoveDivider(4));
      expect(heights(), [21, 12]);
      // Stacking another column splits the height evenly again.
      sim.run(const Consume());
      expect(heights(), [10, 10, 10]);
      // Alt+Shift+Down: the divider under the focused item goes down.
      sim.run(const MoveDivider(3));
      expect(heights(), [13, 7, 10]);
      // It stops where the item below would have fewer than six lines.
      sim.run(const MoveDivider(9));
      expect(heights(), [14, 6, 10]);
      nothing(const MoveDivider(1));
      sim.run(const MoveDivider(-20));
      expect(heights(), [6, 14, 10]);
      // The lowest item has only the divider above it.
      sim.run(const FocusInStack(1));
      sim.run(const FocusInStack(1));
      sim.run(const MoveDivider(-2));
      expect(heights(), [6, 12, 12]);
      // A dragged divider is named by the item above it.
      sim.run(const MoveDivider(1, above: '#dev'));
      expect(heights(), [7, 11, 12]);
      nothing(const MoveDivider(1, above: '#general'));
      nothing(const MoveDivider(1, above: '@noah'));
      // The heights are remembered through a change of window and of
      // focus, and a taller window shares its lines in proportion.
      sim.run(const ViewportChanged(fit: 2, lines: 60 + 2 * itemChromeLines));
      expect(heights(), [14, 22, 24]);
      sim.run(const ViewportChanged(fit: 2, lines: 30 + 2 * itemChromeLines));
      sim.run(const FocusInStack(-1));
      expect(heights(), [7, 11, 12]);
      // A window too short for six lines each shows the focused item
      // alone, and has no divider to move.
      sim.run(const ViewportChanged(fit: 2, lines: 17 + 2 * itemChromeLines));
      expect(heights(), isNull);
      expect(shown(), ['@mira']);
      nothing(const MoveDivider(1));
      sim.run(const ViewportChanged(fit: 2, lines: 18 + 2 * itemChromeLines));
      expect(heights(), [6, 6, 6]);
      expect(shown(), ['#dev', '@mira', '#general']);
    });

    test('N02: Alt+] gives the focused item a column of its own', () {
      beside(['@mira', '#general']);
      sim.run(const Consume());
      sim.run(const FocusInStack(1));
      expect(strip(), [
        ['#dev', '@mira'],
        ['#general'],
      ]);
      sim.run(const Expel());
      // To the right of the column it left, and it keeps the keyboard.
      expect(strip(), [
        ['#dev'],
        ['@mira'],
        ['#general'],
      ]);
      expect(sim.s.activeChat, '@mira');
      // An item alone in its column is already there.
      nothing(const Expel());
    });

    test('N02: a post in the item without focus stays unread', () {
      beside(['@mira']);
      sim.run(const Consume());
      sim.receive('@mira', 'd1', 'Need a lift?');
      sim.receive('#dev', 'x1', 'anyone?');
      // Both are on screen; only the one with focus is being read.
      expect(shown(), ['#dev', '@mira']);
      expect(sim.conv('@mira').unread, 1);
      expect(sim.conv('#dev').unread, 0);
      sim.run(const FocusInStack(1));
      expect(sim.conv('@mira').unread, 0);
      // Focus alone does not read an item scrolled back from its end.
      sim.run(const Scrolled('#dev', atEnd: false));
      sim.receive('#dev', 'x2', 'hello?');
      sim.run(const FocusInStack(-1));
      expect(sim.conv('#dev').unread, 1);
      sim.run(const JumpToLatest('#dev'));
      expect(sim.conv('#dev').unread, 0);
    });

    test('N02: closing one of two stacked items leaves the other', () {
      beside(['@mira', '#general']);
      sim.run(const Consume());
      sim.run(const MoveDivider(5));
      sim.type('#dev', 'kept');
      sim.run(const CloseItem('#dev'));
      // The remaining item fills the column and takes focus.
      expect(strip(), [
        ['@mira'],
        ['#general'],
      ]);
      expect(sim.s.activeChat, '@mira');
      expect(sim.s.heights(sim.s.activeSpace.column!), [40]);
      expect(sim.conv('#dev').draft, 'kept');
      // Closing an item that does not have focus leaves focus alone.
      sim.run(const Consume());
      sim.run(const CloseItem('#general'));
      expect(strip(), [
        ['@mira'],
      ]);
      expect(sim.s.activeChat, '@mira');
      // The last item in the window stays, and so does what is not open.
      nothing(const CloseItem('@mira'));
      nothing(const CloseItem('#dev'));
    });

    test('N02 check/check 07: selection, draft and unread stay with '
        'their own item', () {
      // @mira stands in for the Meetup notes, stacked under #dev.
      beside(['@mira']);
      sim.run(const Consume());
      sim.run(const FocusInStack(1));
      // Select a word in the notes, go up, type in #dev, come back down.
      sim.run(const DraftChanged('@mira', 'bring the iron', 6, 9));
      sim.run(const FocusInStack(-1));
      sim.type('#dev', 'see the notes');
      sim.run(const FocusInStack(1));
      expect(sim.s.activeChat, '@mira');
      expect(sim.conv('@mira').draft, 'bring the iron');
      expect([sim.conv('@mira').selBase, sim.conv('@mira').selExtent], [6, 9]);
      expect(sim.conv('#dev').draft, 'see the notes');
      // A post in #dev while the notes have focus: its badge stays until
      // #dev is focused at the latest line.
      sim.receive('#dev', 'p1', 'who brings what?');
      expect(sim.conv('#dev').unread, 1);
      sim.run(const Scrolled('#dev', atEnd: false));
      sim.run(const FocusInStack(-1));
      expect(sim.conv('#dev').unread, 1);
      sim.run(const Scrolled('#dev', atEnd: true));
      expect(sim.conv('#dev').unread, 0);
      expect(sim.conv('@mira').draft, 'bring the iron');
    });

    /// #dev in the first space, #general and @mira in a second, back in
    /// the first.
    void twoSpaces() {
      beside(['#general']);
      sim.run(const FocusItem('#general'));
      sim.run(const MoveColumn(1));
      sim.run(const SelectChat('@mira', beside: true));
      sim.run(const SwitchSpace(-1));
      expect(arrangement(sim.s), [
        [
          ['#dev'],
        ],
        [
          ['#general'],
          ['@mira'],
        ],
      ]);
      expect(sim.s.activeChat, '#dev');
    }

    test('N03: Alt+Page Down and Alt+Page Up return to a space as it was '
        'left', () {
      beside(['@noah', '#general', '@mira']);
      sim.run(const FocusItem('@mira'));
      sim.run(const MoveColumn(1));
      sim.run(const SwitchSpace(-1));
      // The first space: the column beside the one that left has focus,
      // and the strip is scrolled to its end.
      expect(sim.s.activeChat, '#general');
      expect(shown(), ['@noah', '#general']);
      sim.run(const SwitchSpace(1));
      expect(sim.s.activeChat, '@mira');
      expect(shown(), ['@mira']);
      sim.run(const SwitchSpace(-1));
      expect(sim.s.activeChat, '#general');
      expect(shown(), ['@noah', '#general']);
      // Nothing is above the first space; below the last only the empty
      // one waits, and that is not somewhere to type.
      nothing(const SwitchSpace(-1));
      sim.run(const SwitchSpace(1));
      nothing(const SwitchSpace(1));
      // A dialog keeps the keys.
      sim.run(const OpenOverview());
      nothing(const SwitchSpace(-1));
    });

    test('N03: Alt+Shift+Page Down moves the whole stack and focus with '
        'it', () {
      beside(['#general', '@mira']);
      sim.run(const FocusItem('#general'));
      sim.run(const Consume());
      sim.run(const FocusInStack(1));
      expect(strip(), [
        ['#dev'],
        ['#general', '@mira'],
      ]);
      sim.run(const MoveColumn(1));
      expect(arrangement(sim.s), [
        [
          ['#dev'],
        ],
        [
          ['#general', '@mira'],
        ],
      ]);
      expect(sim.s.space, 1);
      expect(sim.s.activeChat, '@mira');
      // A column arrives to the right of the one focused there, and a
      // space left with nothing goes.
      sim.run(const SwitchSpace(-1));
      sim.run(const MoveColumn(1));
      expect(arrangement(sim.s), [
        [
          ['#general', '@mira'],
          ['#dev'],
        ],
      ]);
      expect(sim.s.activeChat, '#dev');
      // Nothing is above the first space, and a dialog keeps the keys.
      nothing(const MoveColumn(-1));
      sim.run(const MoveColumn(1));
      expect(sim.s.space, 1);
      sim.run(const OpenOverview());
      nothing(const MoveColumn(-1));
    });

    test('N03: a column moved below the last space starts a new one', () {
      beside(['#general']);
      expect(sim.s.spaces, hasLength(2));
      sim.run(const FocusItem('#general'));
      sim.run(const MoveColumn(1));
      expect(arrangement(sim.s), [
        [
          ['#dev'],
        ],
        [
          ['#general'],
        ],
      ]);
      // One empty space always waits at the bottom.
      expect(sim.s.spaces, hasLength(3));
      expect(sim.s.spaces.last.columns, isEmpty);
      // A column alone in the last space has nowhere further to go, and
      // its space keeps its name.
      sim.run(const RenameSpace(1, 'Hangout'));
      nothing(const MoveColumn(1));
      // Other empty spaces are removed: with three spaces, emptying the
      // middle one leaves two, numbered again.
      sim.run(const SelectChat('@mira', beside: true));
      sim.run(const FocusItem('@mira'));
      sim.run(const MoveColumn(1));
      sim.run(const RenameSpace(2, 'Notes'));
      expect(
        [for (var i = 0; i < 4; i++) sim.s.spaceLabel(i)],
        ['#dev', 'Hangout', 'Notes', 'New space'],
      );
      sim.run(const CloseItem('#general'));
      expect(arrangement(sim.s), [
        [
          ['#dev'],
        ],
        [
          ['@mira'],
        ],
      ]);
      expect(
        [for (var i = 0; i < 3; i++) sim.s.spaceLabel(i)],
        ['#dev', 'Notes', 'New space'],
      );
      expect(sim.s.activeChat, '@mira');
      // Moving the last column up empties its space too.
      sim.run(const MoveColumn(-1));
      expect(arrangement(sim.s), [
        [
          ['#dev'],
          ['@mira'],
        ],
      ]);
      expect(sim.s.spaces, hasLength(2));
    });

    test('N03: a column dragged to another row in Overview leaves focus '
        'alone', () {
      twoSpaces();
      beside(['@noah']);
      sim.run(const OpenOverview());
      sim.run(const DragColumn('@noah', 1));
      // To the right of the column focused in that row, which stays so.
      expect(arrangement(sim.s), [
        [
          ['#dev'],
        ],
        [
          ['#general'],
          ['@noah'],
          ['@mira'],
        ],
      ]);
      expect(remembered(sim.s), ['#dev', '#general']);
      expect(sim.s.dialog, isA<OverviewDialog>());
      // Dropped below the last row, it starts a space.
      sim.run(const DragColumn('#general', 2));
      expect(arrangement(sim.s), [
        [
          ['#dev'],
        ],
        [
          ['@noah'],
          ['@mira'],
        ],
        [
          ['#general'],
        ],
      ]);
      // Escape still returns to the column focused before Overview.
      sim.run(const Escape());
      expect(sim.s.dialog, isNull);
      expect(sim.s.activeChat, '#dev');
      expect(sim.s.space, 0);
      // A row that is not there, the row it is in, a column that is not
      // open: nothing.
      nothing(const DragColumn('@noah', 4));
      nothing(const DragColumn('@noah', -1));
      nothing(const DragColumn('@noah', 1));
      nothing(const DragColumn('#music', 0));
      // The column with the keyboard keeps it wherever it is dragged.
      sim.run(const DragColumn('#dev', 1));
      expect(arrangement(sim.s), [
        [
          ['@noah'],
          ['#dev'],
          ['@mira'],
        ],
        [
          ['#general'],
        ],
      ]);
      expect(sim.s.activeChat, '#dev');
    });

    test('N03: an unnamed space describes its conversations', () {
      twoSpaces();
      expect(
        [sim.s.spaceLabel(0), sim.s.spaceLabel(1)],
        ['#dev', '#general + 1 more'],
      );
      sim.run(const RenameSpace(1, ' Hangout '));
      sim.run(const RenameSpace(0, 'Meetup prep'));
      expect(
        [sim.s.spaceLabel(0), sim.s.spaceLabel(1)],
        ['Meetup prep', 'Hangout'],
      );
      // The name stays with its space when the one above it goes.
      sim.run(const MoveColumn(1));
      expect(sim.s.spaceLabel(0), 'Hangout');
      expect(sim.s.spaceLabel(1), 'New space');
      // An empty name reflects the current contents.
      sim.run(const RenameSpace(0, '  '));
      expect(sim.s.spaceLabel(0), '#general + 2 more');
      // The empty space at the bottom is not yet anything to name, and
      // there is no space beyond it.
      nothing(const RenameSpace(1, 'Later'));
      nothing(const RenameSpace(2, 'Later'));
      nothing(const RenameSpace(-1, 'Later'));
    });

    test('N03: a number, a jump and the picker go to wherever the '
        'conversation is open', () {
      twoSpaces();
      final open = arrangement(sim.s);
      // Alt+1: #general is open in the second space.
      sim.run(const GoToNumber(1));
      expect([sim.s.space, sim.s.activeChat], [1, '#general']);
      sim.run(const SwitchSpace(-1));
      // Alt+J 0 7: so is @mira.
      sim.run(const JumpStart());
      sim.run(const JumpDigit(0));
      sim.run(const JumpDigit(7));
      expect([sim.s.space, sim.s.activeChat], [1, '@mira']);
      sim.run(const SwitchSpace(-1));
      // The picker, and Shift, which asks for a neighbour: no second
      // copy opens.
      sim.run(const OpenPicker(beside: true));
      sim.run(const PickerQuery('general'));
      sim.run(const PickerChoose());
      expect([sim.s.space, sim.s.activeChat], [1, '#general']);
      sim.run(const SwitchSpace(-1));
      sim.run(const GoToNumber(7, beside: true));
      expect([sim.s.space, sim.s.activeChat], [1, '@mira']);
      expect(arrangement(sim.s), open);
      // A conversation open nowhere opens here: in the active item, or
      // beside it.
      sim.run(const SwitchSpace(-1));
      sim.run(const GoToNumber(8));
      sim.run(const GoToNumber(4, beside: true));
      expect(arrangement(sim.s), [
        [
          ['@noah'],
          ['#music'],
        ],
        [
          ['#general'],
          ['@mira'],
        ],
      ]);
      expect([sim.s.space, sim.s.activeChat], [0, '@noah']);
    });

    test('N03: a post in another space shows as activity and moves '
        'nothing', () {
      twoSpaces();
      final before = layout(sim.s);
      expect(sim.s.activity, isEmpty);
      sim.receive('@mira', 'd1', 'Need a lift?');
      sim.receive('#general', 'g1', 'morning');
      sim.receive('#general', 'g2', 'anyone?');
      expect(layout(sim.s), before);
      expect(sim.s.activeChat, '#dev');
      // The conversations to list by number, and the space to mark.
      expect(sim.s.activity, ['#general', '@mira']);
      expect([sim.s.unreadIn(0), sim.s.unreadIn(1)], [0, 3]);
      // A post in the space on screen is not activity elsewhere.
      sim.run(const Scrolled('#dev', atEnd: false));
      sim.receive('#dev', 'x1', 'here');
      expect(sim.s.activity, ['#general', '@mira']);
      expect(sim.s.unreadIn(0), 1);
      // Going there reads what has focus there and nothing else.
      sim.run(const SwitchSpace(1));
      expect(sim.s.activeChat, '#general');
      expect(sim.conv('#general').unread, 0);
      expect(sim.conv('@mira').unread, 1);
      expect(sim.s.activity, ['#dev']);
    });

    test('N03 check: Alt+1 finds #general in Hangout, and Alt+Page Up '
        'returns to Meetup prep as it was', () {
      // @mira stands in for the Meetup notes and @noah for Cinema.
      beside(['@mira', '#general']);
      sim.type('#dev', 'I can bring the soldering iron.', caret: 5);
      // Create Hangout by moving #general down, then add Cinema.
      sim.run(const FocusItem('#general'));
      sim.run(const MoveColumn(1));
      sim.run(const RenameSpace(0, 'Meetup prep'));
      sim.run(const RenameSpace(1, 'Hangout'));
      sim.run(const SelectChat('@noah', beside: true));
      sim.run(const FocusItem('@noah'));
      // Return to Meetup prep and press Alt+1.
      sim.run(const SwitchSpace(-1));
      sim.run(const FocusItem('#dev'));
      final prep = jsonEncode(sim.s.spaces[0].toJson());
      sim.run(const GoToNumber(1));
      expect(sim.s.spaceLabel(sim.s.space), 'Hangout');
      expect(sim.s.activeChat, '#general');
      expect(strip(), [
        ['#general'],
        ['@noah'],
      ]);
      sim.run(const SwitchSpace(-1));
      expect(sim.s.spaceLabel(sim.s.space), 'Meetup prep');
      expect(sim.s.activeChat, '#dev');
      expect(jsonEncode(sim.s.spaces[0].toJson()), prep);
      expect(sim.conv('#dev').draft, 'I can bring the soldering iron.');
      expect(sim.conv('#dev').selBase, 5);
    });

    test('check 08: a jump across spaces keeps the first space as it '
        'was', () {
      beside(['#music', '@noah', '#photos']);
      sim.run(const FocusItem('@noah'));
      sim.run(const Consume());
      sim.run(const SelectChat('@mira', beside: true));
      sim.run(const FocusItem('@mira'));
      sim.run(const MoveColumn(1));
      sim.run(const SwitchSpace(-1));
      // The first space: a stack with focus on its lower item, scrolled
      // to the end of its strip.
      sim.run(const FocusItem('#photos'));
      expect(strip(), [
        ['#dev'],
        ['#music'],
        ['@noah', '#photos'],
      ]);
      expect(shown(), ['#music', '@noah', '#photos']);
      final first = jsonEncode(sim.s.spaces[0].toJson());
      sim.run(const JumpStart());
      sim.run(const JumpDigit(0));
      sim.run(const JumpDigit(7));
      expect([sim.s.space, sim.s.activeChat], [1, '@mira']);
      expect(jsonEncode(sim.s.spaces[0].toJson()), first);
      sim.run(const SwitchSpace(-1));
      expect(sim.s.activeChat, '#photos');
      expect(shown(), ['#music', '@noah', '#photos']);
    });
  });
}

String describe(UiEvent e) => switch (e) {
  CoreSnapshot(:final snapshot) => 'snapshot rev ${snapshot.rev}',
  SelectChat(:final chat, :final beside) => 'select $chat beside=$beside',
  GoToNumber(:final number, :final beside) => 'goto $number beside=$beside',
  FocusItem(:final chat) => 'focus $chat',
  CloseItem(:final chat) => 'close $chat',
  FilmNamed(name: final name?) => 'the film is called $name',
  FilmNamed() => 'the film is gone',
  ShowPage(:final page, :final asked) => 'show the page $page asked=$asked',
  FocusInStack(:final delta) => 'focus in stack $delta',
  FocusColumn(:final delta) => 'focus column $delta',
  ScrollStrip(:final columns) => 'scroll strip $columns',
  Consume() => 'consume',
  Expel() => 'expel',
  StackColumn(:final chat, :final under) => 'stack $chat under $under',
  MoveDivider(:final lines, :final above) => 'divider $lines below $above',
  SwitchSpace(:final delta) => 'switch space $delta',
  MoveColumn(:final delta) => 'move column $delta',
  DragColumn(:final chat, :final space) => 'drag $chat to space $space',
  RenameSpace(:final space, :final name) => 'name space $space "$name"',
  DraftChanged(:final chat, :final text, :final selBase, :final selExtent) =>
    'draft $chat ${jsonEncode(text)} $selBase..$selExtent',
  Submit(:final chat) => 'submit $chat',
  RetrySend(:final chat, :final id) => 'retry $chat $id',
  ToggleReaction(:final chat, :final msg, :final emoji) =>
    'react $chat $msg $emoji',
  Reply(:final chat, :final msg) => 'reply $chat $msg',
  CancelQuote(:final chat) => 'cancel quote $chat',
  PickerQuery(:final query) => 'query $query',
  OverviewChoose(:final chat) => 'overview choose $chat',
  PickerChoose(:final chat, :final beside) => 'choose $chat beside=$beside',
  OpenPicker(:final beside) => 'picker beside=$beside',
  JumpDigit(:final digit) => 'digit $digit',
  JumpTimeout(:final token) => 'jump timeout $token',
  Navigate(:final nav) => 'nav ${nav.name}',
  Scrolled(:final chat, :final atEnd) => 'scroll $chat atEnd=$atEnd',
  JumpToLatest(:final chat) => 'latest $chat',
  WindowFocusChanged(:final focused) => 'window focus $focused',
  ViewportChanged(:final fit, :final lines) => 'viewport $fit x $lines',
  DrawerChanged(:final open) => 'drawer $open',
  ShowCalendar(:final chat) => 'calendar $chat',
  CalendarCancel(:final row) => 'cancel ${row.id}',
  CalendarResume(:final draft) => 'resume event $draft',
  CalendarUseLatest(:final row) => 'use latest ${row.id} at ${row.revision}',
  CalendarSave(:final draft) => 'save event $draft',
  CalendarDecide(:final choice) => 'calendar ${choice.name}',
  CalendarTyped(:final field, :final text) => 'calendar ${field.name} "$text"',
  Schedule(:final action) => 'calendar ${action.op} in ${action.chat}',
  ShowFiles(:final chat) => 'files $chat',
  ShowCatalog(:final chat) => 'catalog $chat',
  StartListing(:final row, :final unlist) =>
    'list ${row?.id ?? 'new'} mine=${row?.mine} unlist=$unlist',
  AttachFile(:final chat) => 'attach $chat',
  LibraryAct(:final action) => 'library ${action.op}',
  Inject(:final command) => 'inject $command',
  CoreStopped() => 'core stopped',
  _ => e.runtimeType.toString(),
};
