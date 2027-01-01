// Whole histories of the shared folders on the screen, against
// test/support/files_model.dart. The real core cannot load or follow folders
// yet, so a stand-in answers; then these gestures belong to
// screens_history_test.dart.

import 'dart:async';
import 'dart:math' show max;

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/semantics.dart' show SemanticsProperties;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show HegelStopTest, HegelTestFailure, TestCase, booleans, integers, sampled;
import 'package:lalia/core/frb/api.dart' show FileStateDto;
import 'package:lalia/core/frb/api/folders.dart';
import 'package:lalia/core/protocol.dart' show Command;
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/calendar_time.dart' show deviceOffset, shortDay;
import 'package:lalia/ui/file_card.dart' show byteProgress, byteSize;
import 'package:lalia/ui/files_pane.dart';
import 'package:lalia/ui/hint.dart' show Hint;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart' show ComposerBar;
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/files_model.dart';
import 'support/hegel.dart';
import 'support/seen.dart';
import 'support/staged_folders.dart';

class _Core extends ReferenceCore with StagedFolders {
  /// The files whose loading was stopped.
  final List<String> cancelled = [];

  /// The core is still busy with the next call to get or follow.
  Completer<void>? busy;

  Future<void> _whenFree() {
    final wait = busy;
    busy = null;
    return wait?.future ?? Future.value();
  }

  @override
  Future<List<FolderPickStateDto>> getFiles(List<FolderPickDto> picks) async {
    await _whenFree();
    return super.getFiles(picks);
  }

  @override
  Future<void> followFolder(
    String share,
    String path, {
    required bool onlyLater,
  }) async {
    await _whenFree();
    return super.followFolder(share, path, onlyLater: onlyLater);
  }

  @override
  void send(Command command, int seq) {
    if (command.op != 'cancel_file') return super.send(command, seq);
    final item = '${command.args['item']}'.replaceFirst('folder:', '');
    cancelled.add(item);
    change(() {
      for (final folder in shares) {
        for (final file in folder.files) {
          if ('${folder.share}:${file.path}' == item) file.use = null;
        }
      }
    });
  }
}

final _now = DateTime(2026, 12, 25, 18).millisecondsSinceEpoch;
const _day = Duration.millisecondsPerDay;

/// A line that is built, with the element that says it.
typedef _Built = ({
  String id,
  Element at,
  String label,
  bool framed,
  (bool?,)? tick,
  List<String> buttons,
});

/// A fixed beginning for each case that a free walk seldom reaches.
class _Opening {
  const _Opening(this.key, this.steps, {this.look, this.tiny});

  final String? key;
  final List<String> steps;
  final LookDto? look;
  final bool? tiny; // Null for a wide window.
}

const _rare = [
  _Opening('files:new', [
    'a file is added',
    'the core is slow',
    'a file is added',
    'mark as seen',
    'an old answer comes',
    'the core answers',
  ]),
  _Opening('files:s0', [
    'scroll',
    'a file is added',
    'a file is added',
    'the next 500',
    'Enter or Space',
  ]),
  _Opening('files:s0', [
    'tick',
    'get the ticked, refused',
    'get the ticked',
    'the next 500',
  ]),
  _Opening('files:s0', [
    'scroll',
    'tick',
    'a line while the ticked are out',
    'a file goes on',
    'a button of a line',
  ]),
  _Opening('files:s0', [
    'the framed file leaves the list',
    'a line beside a tick that waits',
    'clear',
    'tick with Shift',
    'follow',
  ]),
  _Opening('files:own', [
    'look again',
    'the own folder tells more',
    'stop sharing',
  ], look: LookDto.quiet),
  _Opening('files:own', [
    'the own folder tells more',
    'look again',
  ], look: LookDto.reading),
  _Opening('files:own/In', []),
  _Opening(null, [
    'open beside',
    'the other pane',
    'type in the message box',
    'the other pane',
    'close',
  ]),
  _Opening('files:all', ['share a folder', 'a late answer of a dialog']),
  _Opening('files:all', [], tiny: false),
  _Opening('files:all', [], tiny: true),
  _Opening('files:s0', ['find in Ctrl+K', 'scroll', 'find in Ctrl+K']),
];

class _World {
  _World(this.tc, this.tester, this.before, this.count);
  final TestCase tc;
  final WidgetTester tester;

  final Seen before;
  final void Function(String) count;
  final core = _Core();
  Store? _store;
  Store get store => _store!;
  late final FilesModel m = FilesModel(
    core,
    bytes: byteSize,
    day: (ms) => shortDay(ms, deviceOffset, now: _now),
  );
  final List<String> history = [];
  late final bool isWide;

  /// The first folder has more files than one page of an answer.
  late final bool isLong;

  /// Hardly a line fits, so there the keys do everything.
  late final bool isTiny;
  int _made = 0;

  T pick<T>(List<T> from) => tc.draw(sampled(from));
  bool chance(double p) => tc.draw(booleans(p: p));

  StagedFile file(String name) => StagedFile(
    name,
    size: 1000 * tc.draw(integers(min: 1, max: 5000)),
    date: DateTime.fromMillisecondsSinceEpoch(
      _now - _day * tc.draw(integers(min: 0, max: 40)),
    ),
    ready: !chance(0.2),
    newer: chance(0.05),
    change: chance(0.3) ? FileChangeDto.added : null,
  );

  OwnFolderDto _own({LookDto? look, bool writing = false}) => OwnFolderDto(
    place: '/files/Mine',
    lookedMs: _now,
    look: look ?? pick(LookDto.values),
    found: BigInt.from(pick(const [0, 1, 1200])),
    unread: BigInt.from(pick(const [0, 1, 2])),
    written: [
      for (var n = writing ? 1 : pick(const [0, 1, 3, 5]); n > 0; n--)
        'In/log $n.txt',
    ],
    problem: chance(0.3) ? 'The folder is not there' : null,
    silent: chance(0.5),
  );

  /// What the page of an own folder says about it.
  static List<String> _ownWords(OwnFolderDto own) {
    final found = '${own.found}'.replaceFirst('1200', '1,200');
    final unread = own.unread.toInt(), written = own.written;
    String files(Object n) => n == 1 || n == '1' ? '$n file' : '$n files';
    return [
      own.place,
      switch (own.look) {
        LookDto.looking when found == '0' => 'Waiting for the disk to answer…',
        LookDto.looking => 'Looking through it… ${files(found)} so far',
        LookDto.reading =>
          '${files(unread)} still to read before others can get them',
        LookDto.quiet || LookDto.away => 'Last look: Today, 25 Dec, 18:00',
      },
      if (own.look == LookDto.quiet && unread == 1)
        '1 file could not be read. Look again tries it once more.',
      if (own.look == LookDto.quiet && unread == 2)
        '2 files could not be read. Look again tries them once more.',
      if (written.length == 1)
        '1 file is still being written, and is not offered: In/log 1.txt',
      if (written.length == 3)
        '3 files are still being written, and are not offered: '
            'In/log 3.txt, In/log 2.txt, In/log 1.txt',
      if (written.length == 5)
        '5 files are still being written, and are not offered: '
            'In/log 5.txt, In/log 4.txt, In/log 3.txt and 2 more',
      if (own.silent)
        'Lalia may not notice changes in this folder by itself. '
            'Look again finds them.',
      ?own.problem,
    ];
  }

  Future<void> start(_Opening? opening) async {
    isWide = opening == null ? chance(0.7) : opening.tiny == null;
    final isMany = opening == null && isWide && chance(0.15);
    isLong = opening == null
        ? isWide && !isMany && chance(0.3)
        : opening.key == 'files:s0';
    for (var i = 0; i < (isMany ? 11 : 3); i++) {
      core.shares.add(
        StagedFolder(
          's$i',
          name: 'Share $i',
          device: const ['Mira', 'Noah', 'Dana'][isMany ? i ~/ 5 : i],
          member: const ['m', 'n', 'd'][isMany ? i ~/ 5 : i],
          first: i == 2 && chance(0.3),
          files: [
            for (
              var n = isMany ? 1 : tc.draw(integers(min: 0, max: 4));
              n > 0;
              n--
            )
              file(
                '${pick(const ['', 'In/', 'In/Deep/'])}'
                'f${_made++}.${pick(const ['mkv', 'flac', 'pdf', 'zip'])}',
              ),
            // More than one page of an answer.
            if (isLong && i == 0)
              for (var n = 0; n < 620; n++)
                StagedFile('long $n.mkv', size: 1000 * (n + 1)),
          ],
        ),
      );
    }
    final writing = opening?.key == 'files:own/In';
    if (writing || opening?.key == 'files:own' || chance(0.5)) {
      core.shares.add(
        StagedFolder(
          'own',
          name: 'Mine',
          device: 'You',
          mine: true,
          files: [
            file('mine.md')..change = null,
            StagedFile('mine 2.md', ready: false),
            StagedFile('In/log 1.txt', ready: false),
          ],
          own: _own(look: opening?.look, writing: writing),
        ),
      );
    }
    if (isMany) {
      await core.followFolder(pick(const ['s1', 's6']), '', onlyLater: true);
    }
    isTiny = opening?.tiny ?? (!isWide && chance(0.4));
    tester.platformDispatcher.textScaleFactorTestValue = isTiny ? 3 : 1;
    _store = await pumpApp(
      tester,
      core: core,
      disposeAtEnd: false,
      size: isWide
          ? Size(pick(const [1800, 1200]), 900)
          : isTiny
          ? const Size(320, 480)
          : const Size(420, 860),
      wallClock: () => _now,
    );
    core.change(() {});
    m.hear();
    await settle();
  }

  /// Most begin in a view with files.
  Future<void> begin(_Opening? opening) async {
    if (!isWide) {
      history.add('review a folder');
      store.dispatch(const OpenShareFolder());
      store.dispatch(const ShareFolderPath('/mnt/films'));
      store.dispatch(const ConfirmShareFolder());
      await settle();
      expect(core.calls, contains('choose /mnt/films'));
      await showChoice(ChosenStateDto.looking);
      await showChoice(ChosenStateDto.reviewed);
      final share = find.widgetWithText(FilledButton, 'Share');
      await tester.ensureVisible(share);
      await tester.pump();
      await press(share);
      expect(core.calls, contains('share'));
      expect(find.text('Share a folder'), findsNothing);
      core.calls.clear();
      await happens(() => core.chosen = null);
      count(isTiny ? 'review at 3x' : 'narrow review');
    }
    final key = opening == null ? _firstView() : opening.key;
    if (key != null) {
      history.add('begin');
      await openView(beside: false, given: key);
      compare();
    }
    for (final deed in opening?.steps ?? const <String>[]) {
      await step(given: deed);
    }
  }

  String? _firstView() {
    final given = isLong && chance(0.9)
        ? 'files:s0'
        : isWide && chance(0.3)
        ? pick([
            'files:new',
            if (core.shares.any((folder) => folder.mine)) 'files:own',
          ])
        : null;
    if (given != null || chance(0.15)) return given;
    return chance(0.3)
        ? 'files:all'
        : 'files:s${tc.draw(integers(min: 0, max: 2))}';
  }

  Future<void> settle() async {
    for (var i = 0; i < 3; i++) {
      await tester.pump(const Duration(milliseconds: 100));
    }
  }

  // What is on the screen.

  Finder pane(String key) => find.byWidgetPredicate(
    (w) => w is FilesPane && w.id == key,
    description: 'pane $key',
  );

  Iterable<SemanticsProperties> _said(Finder within, String kind) => tester
      .widgetList<Semantics>(
        find.descendant(
          of: within,
          matching: find.byWidgetPredicate(
            (w) =>
                w is Semantics &&
                (w.properties.identifier?.startsWith('$kind:') ?? false),
          ),
        ),
      )
      .map((w) => w.properties);

  Finder row(String key, Spot spot) => find.descendant(
    of: pane(key),
    matching: byId(ident('files-row', spot.$1, spot.$2)),
  );

  /// The lines of [key] that can be touched now.
  List<LineModel> touchable(String key) {
    if (isTiny) return const [];
    final box = tester.getRect(pane(key));
    final top = tester
        .getRect(find.descendant(of: pane(key), matching: byId('files-search')))
        .bottom;
    final built = {for (final row in _rows(key)) row.id: row.at};
    return [
      for (final line in m.lines(key))
        if (built[ident('files-row', line.spot.$1, line.spot.$2)]
            case final at?)
          if (_rect(at) case final r
              when r.top > top + 50 && r.bottom < box.bottom - 100)
            line,
    ];
  }

  static Rect _rect(Element at) {
    final box = at.findRenderObject()! as RenderBox;
    return box.localToGlobal(Offset.zero) & box.size;
  }

  void compare() {
    // The same answers again ask nothing of the core.
    int checks() =>
        core.calls.where((call) => call.startsWith('check ')).length;
    final before = checks();
    store.dispatch(FoldersAnswered(core.folderAnswers.value));
    expect(checks(), before, reason: 'ticks, ${history.join('; ')}');
    final after = history.join('; ');
    expect(tester.takeException(), isNull, reason: after);
    final open = [
      for (final w in tester.widgetList<FilesPane>(find.byType(FilesPane)))
        w.id,
    ];
    expect(
      open,
      isWide ? m.open : [if (m.at != FilesModel.chat) m.at],
      reason: after,
    );
    expect(
      core.views.map(m.paneFor),
      unorderedEquals(m.open),
      reason: 'asked for, $after',
    );
    expect(core.views.map((v) => v.key).toSet(), hasLength(m.open.length));
    for (final key in open) {
      final view = m.views[key]!;
      final lines = m.lines(key);
      final rows = _rows(key);
      final names = [for (final row in rows) row.label];
      final expected = [
        for (final line in lines)
          line.label.replaceFirst(
            'half',
            byteProgress(_half(line.spot), 2 * _half(line.spot)),
          ),
      ];
      final own = core.shares.where((f) => f.share == 'own').firstOrNull?.own;
      if (key == 'files:own' && own != null) {
        final said = [
          for (final text in tester.widgetList<Text>(
            find.descendant(of: pane(key), matching: find.byType(Text)),
          ))
            text.data?.replaceAll(RegExp('[\u2068\u2069]'), ''),
        ];
        final words = _ownWords(own);
        final at = said.indexOf(own.place);
        if (at < 0) {
          // The top of the page scrolls away with the lines.
          final list = tester.widget<CustomScrollView>(
            find.descendant(
              of: pane(key),
              matching: find.byType(CustomScrollView),
            ),
          );
          expect(
            list.controller!.offset,
            greaterThan(0),
            reason: 'own folder, $after',
          );
        } else {
          count('own words');
          expect(
            said.skip(at).take(words.length),
            words,
            reason: 'own folder, $after',
          );
        }
        for (final phrase in const [
          'could not be read',
          'still being written',
          'may not notice',
        ]) {
          expect(
            said.where((text) => text?.contains(phrase) ?? false).length,
            at < 0 ? 0 : words.where((text) => text.contains(phrase)).length,
            reason: 'own folder, $after',
          );
        }
      }
      final from = names.isEmpty ? 0 : max(0, expected.indexOf(names.first));
      expect(
        names,
        names.isEmpty
            ? isEmpty
            : expected.skip(from).take(names.length).toList(),
        reason: '$key, $after',
      );
      for (final field in tester.widgetList<TextField>(
        find.descendant(of: pane(key), matching: find.byType(TextField)),
      )) {
        expect(
          field.focusNode!.hasPrimaryFocus,
          view.isTyping && key == m.at,
          reason: 'keyboard in the search of $key, $after',
        );
      }
      final filters = [
        for (final chip in _said(pane(key), 'files-filter')) chip.identifier!,
      ];
      if (filters.isNotEmpty) {
        final share = m.question(key).share;
        expect(
          filters.any((chip) => chip.endsWith(':not-here')),
          key != 'files:here' &&
              !core.shares.any(
                (folder) => folder.mine && folder.share == share,
              ),
          reason: '"Not here yet" of $key, $after',
        );
      }
      if (names.isEmpty && !isTiny) {
        expect(lines, isEmpty, reason: '$key, $after');
      }
      for (final (i, row) in rows.indexed) {
        final line = lines[from + i], reason = '$key ${line.spot}, $after';
        expect(row.framed, line.spot == view.frame, reason: 'frame $reason');
        expect(row.tick, line.tick, reason: reason);
        expect(row.buttons, line.buttons, reason: reason);
        for (final words in const [
          'Not read yet',
          'Still being written',
          'Could not be read',
        ]) {
          if (line.label.contains(words)) count(words);
        }
      }
      final said = find.descendant(
        of: pane(key),
        matching: find.textContaining('no longer shares this folder'),
      );
      expect(
        said,
        (view.shown?.gone ?? false) ? findsOneWidget : findsNothing,
        reason: after,
      );
      if (m.emptyWords(key) case final words? when !isTiny) {
        expect(
          find.descendant(of: pane(key), matching: find.text(words)),
          findsOneWidget,
          reason: '$key, $after',
        );
      }
      final details = find.descendant(
        of: pane(key),
        matching: byId('files-details'),
      );
      expect(
        details,
        view.isDetailed ? findsOneWidget : findsNothing,
        reason: '$key, $after',
      );
      if (view.isDetailed) {
        expect(
          find.descendant(
            of: details,
            matching: find.text(view.frame!.$2.split('/').last),
          ),
          findsWidgets,
          reason: after,
        );
      }
      // Where there is no room beside the list the details cover the bar.
      final bar = find.descendant(of: pane(key), matching: byId('files-bar'));
      if (view.isDetailed && bar.evaluate().isEmpty) continue;
      expect(texts(bar), m.bar, reason: 'bar of $key, $after');
    }
    // It stands below as long as its chat is seen, and hears no key that was
    // meant for the files.
    expect(
      [
        for (final bar in tester.widgetList<ComposerBar>(
          find.byType(ComposerBar),
        ))
          bar.chat,
      ],
      [
        if (isWide
            ? m.panes.any((pane) => pane.last == FilesModel.chat)
            : m.at == FilesModel.chat)
          FilesModel.chat,
      ],
      reason: after,
    );
    expect(store.state.conv(FilesModel.chat).draft, isEmpty, reason: after);
    if (isWide) {
      expect(
        [
          for (final w in tester.widgetList<Semantics>(
            find.byWidgetPredicate(
              (w) =>
                  w is Semantics &&
                  RegExp(
                    '^files(-of)?:',
                  ).hasMatch(w.properties.identifier ?? ''),
              skipOffstage: false,
            ),
          ))
            w.properties.label,
        ],
        m.sidebar,
        reason: after,
      );
    }
  }

  /// Where the panes and the message box are.
  List<Rect> _rects() => [
    for (final pane in m.panes) tester.getRect(byId(ident('pane', pane.last))),
    for (final bar in find.byType(ComposerBar).evaluate()) _rect(bar),
  ];

  int _half(Spot spot) {
    for (final folder in core.shares) {
      if (folder.share != spot.$1) continue;
      for (final file in folder.files) {
        if (file.path == spot.$2) return file.size ~/ 2;
      }
    }
    return 0;
  }

  List<String> texts(Finder within) => [
    for (final text in tester.widgetList<Text>(
      find.descendant(of: within, matching: find.byType(Text)),
    ))
      text.data ?? text.textSpan!.toPlainText(),
  ];

  /// The built lines of [key], from the top.
  List<_Built> _rows(String key) {
    final rows = <_Built>[];
    void visit(Element element, {bool inButton = false}) {
      var inside = inButton;
      switch (element.widget) {
        case Semantics(
              properties: SemanticsProperties(:final identifier?) && final said,
            )
            when identifier.startsWith('files-row:'):
          rows.add((
            id: identifier,
            at: element,
            label: said.label!,
            framed: said.selected ?? false,
            tick: null,
            buttons: [],
          ));
        case Semantics(
              properties: SemanticsProperties(:final identifier?) && final said,
            )
            when identifier.startsWith('files-tick:') && rows.isNotEmpty:
          final (:id, :at, :label, :framed, tick: _, :buttons) = rows
              .removeLast();
          rows.add((
            id: id,
            at: at,
            label: label,
            framed: framed,
            tick: (said.mixed ?? false ? null : said.checked!,),
            buttons: buttons,
          ));
        case OutlinedButton():
          inside = true;
        case Text(:final semanticsLabel?) when inButton && rows.isNotEmpty:
          rows.last.buttons.add(semanticsLabel);
        case Hint(:final words, child: IconButton()) when rows.isNotEmpty:
          rows.last.buttons.add(words);
        case _:
          break;
      }
      element.visitChildren((child) => visit(child, inButton: inside));
    }

    visit(
      find
          .descendant(of: pane(key), matching: find.byType(CustomScrollView))
          .evaluate()
          .single,
    );
    return rows;
  }

  // What people do, and what comes from others.

  Future<void> showChoice(ChosenStateDto state) async {
    await happens(
      () => core.chosen = ChosenFolderDto(
        state: state,
        name: 'films',
        files: BigInt.two,
        bytes: BigInt.from(3000),
        leftOut: LeftOutDto(
          own: 0,
          hidden: 2,
          libraries: 1,
          links: 0,
          disks: 0,
          names: 0,
          special: 0,
          unfinished: 0,
          unread: BigInt.zero,
        ),
        reason: state == ChosenStateDto.refused ? 'Not this one' : null,
        warnings: const [],
      ),
    );
    final notice = find.text(
      'Files are given as they are. Photos may contain the place where '
      'they were taken.',
    );
    if (state != ChosenStateDto.reviewed) {
      expect(notice, findsNothing);
      return;
    }
    expect(notice, findsOneWidget);
    expect(
      find.textContaining('1 photo library or app was left out.'),
      findsOneWidget,
    );
    final text = tester.renderObject<RenderParagraph>(notice);
    expect(text.didExceedMaxLines, isFalse);
    expect(
      tester.getBottomLeft(notice).dy,
      lessThan(tester.getTopLeft(find.text('Share')).dy),
    );
    if (isTiny) {
      // The paragraph can be taller than the window. Both ends must scroll
      // into view before the person reaches Share.
      for (final edge in [0.0, 1.0]) {
        await Scrollable.ensureVisible(tester.element(notice), alignment: edge);
        await tester.pump();
        expect(
          notice.hitTestable(at: Alignment(0, edge == 0 ? -.99 : .99)),
          findsOneWidget,
        );
      }
    }
  }

  /// A click anywhere but in the search, which so loses the keyboard.
  Future<void> press(Finder target) async {
    if (m.at != FilesModel.chat) m.view.isTyping = false;
    await click(tester, target);
    await settle();
  }

  Future<void> key(LogicalKeyboardKey key, {bool shift = false}) async {
    if (shift) await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyEvent(key);
    if (shift) await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await settle();
  }

  Future<void> shifted(Future<void> Function() deed) async {
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await deed();
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await settle();
  }

  /// Something happens in the core, and what is read stays where it is.
  Future<void> happens(void Function() what) async {
    final before = <(String, Spot), double>{};
    for (final key in m.open) {
      if (pane(key).evaluate().isEmpty) continue;
      final list = find.descendant(
        of: pane(key),
        matching: find.byType(CustomScrollView),
      );
      final at = tester.widget<CustomScrollView>(list).controller!;
      if (at.offset <= 0) continue;
      for (final line in touchable(key).take(1)) {
        before[(key, line.spot)] = tester.getRect(row(key, line.spot)).top;
      }
    }
    core.change(what);
    m.hear();
    await settle();
    for (final MapEntry(key: (key, spot), value: top) in before.entries) {
      if (!m.lines(key).any((line) => line.spot == spot)) continue;
      expect(row(key, spot), findsOneWidget, reason: history.join('; '));
      final now = tester.getRect(row(key, spot)).top;
      // At the end of a list that got shorter there is nothing below.
      final list = tester
          .widget<CustomScrollView>(
            find.descendant(
              of: pane(key),
              matching: find.byType(CustomScrollView),
            ),
          )
          .controller!
          .position;
      if (now > top + 1 && list.pixels >= list.maxScrollExtent - 1) continue;
      expect(now, closeTo(top, 1), reason: '$spot, ${history.join('; ')}');
      count('the place stays');
    }
  }

  List<(StagedFolder, StagedFile)> filesThat(bool Function(StagedFile f) are) =>
      [
        for (final folder in core.shares)
          if (!folder.mine)
            for (final file in folder.files)
              if (are(file)) (folder, file),
      ].take(40).toList();

  Future<void> step({String? given, Set<String>? wanted}) async {
    final at = m.at, isFiles = at != FilesModel.chat;
    final view = isFiles ? m.view : null;
    final gone = view?.shown?.gone ?? false;
    final reachable = !isFiles || gone ? const <LineModel>[] : touchable(at);
    final covers =
        isFiles && view!.isDetailed && tester.getSize(pane(at)).width < 1000;
    final list = covers ? const <LineModel>[] : reachable;
    final ticked = [
      for (final line in list)
        if (line.tick != null) line,
    ];
    final works = isFiles && !gone && !covers;
    final gettable = [
      for (final line in list)
        if (line.tick == (false,) &&
            line.buttons.any((label) => label.startsWith('Get ')) &&
            m.fileAt(line.spot).ready)
          line,
    ];
    final free = filesThat(
      (f) => f.use == null && f.change != FileChangeDto.gone,
    );
    final used = filesThat((f) => f.use != null);
    final deeds = <String, Future<void> Function()>{
      'open': () => openView(beside: false),
      if (isWide && m.panes.length < 2)
        'open beside': () => openView(beside: true),
      if (isWide && m.panes.length == 2)
        'the other pane': () async {
          view?.isTyping = false;
          final before = _rects();
          m.active = 1 - m.active;
          // Its title.
          await tester.tapAt(
            tester.getTopLeft(byId(ident('pane', m.at))) + const Offset(30, 24),
          );
          await settle();
          expect(_rects(), before, reason: history.join('; '));
        },
      if (isWide && isFiles && m.panes.any((p) => p.last == FilesModel.chat))
        'type in the message box': () async {
          view!.isTyping = false;
          final before = _rects(), box = composer(FilesModel.chat);
          await click(tester, box);
          await settle();
          m.active = m.panes.indexWhere((p) => p.last == FilesModel.chat);
          expect(_rects(), before, reason: history.join('; '));
          expect(store.state.activeChat, FilesModel.chat);
          tester.testTextInput.enterText('one');
          await settle();
          expect(store.state.conv(FilesModel.chat).draft, 'one');
          tester.testTextInput.enterText('');
          await settle();
        },
      if (m.panes.length == 2 && isFiles)
        'close': () async {
          store.dispatch(CloseItem(at));
          await settle();
          m.close();
        },
      if (works && !isTiny) ...{
        'type': () async {
          final words = pick(const ['', 'f1', 'long 3', 'xyzzy', 'share']);
          final field = find.descendant(
            of: find.descendant(of: pane(at), matching: byId('files-search')),
            matching: find.byType(TextField),
          );
          await click(tester, field);
          await tester.enterText(field, words);
          view!
            ..isTyping = true
            ..words = words;
          m.hear();
          await settle();
        },
        'a kind or not here': () async {
          final chips = [
            for (final chip in _said(pane(at), 'files-filter'))
              chip.identifier!.split(':').last,
          ];
          final chip = pick(chips);
          final target = find.descendant(
            of: pane(at),
            matching: byId('files-filter:$chip'),
          );
          await tester.ensureVisible(target);
          await press(target);
          switch (chip) {
            case 'all':
              view!.kind = null;
            case 'not-here':
              view!.notHere = !view.notHere;
            default:
              final kind = FileKindDto.values.byName(chip);
              view!.kind = view.kind == kind ? null : kind;
          }
          view.isTyping = false;
          m.hear();
        },
        if (list.isNotEmpty && at != 'files:new')
          'order': () async {
            final by = pick(FolderOrderDto.values);
            final target = find.descendant(
              of: pane(at),
              matching: byId('files-order:${by.name}'),
            );
            if (target.hitTestable().evaluate().isEmpty) return;
            await press(target);
            view!
              ..isTyping = false
              ..descending = view.order == by
                  ? !view.descending
                  : by != FolderOrderDto.name
              ..order = by;
            m.hear();
          },
      },
      if (list.isNotEmpty) ...{
        'press a line': () async {
          final spot = pick(list).spot;
          await click(tester, row(at, spot));
          view!.isTyping = false;
          m.openFrame(spot);
          await settle();
        },
        'scroll': () async {
          // Start the directed changes away from the top of the list.
          final by = pick<double>([-300, if (given == null) 200, -4000]);
          await tester.drag(row(at, list.first.spot), Offset(0, by));
          await settle();
        },
      },
      if (ticked.isNotEmpty && !core.holds)
        for (final range in [false, true])
          range ? 'tick with Shift' : 'tick': () async {
            // The directed openings get the ticked file immediately.
            final spot = pick(given == 'tick' ? gettable : ticked).spot;
            final target = find.descendant(
              of: row(at, spot),
              matching: byId(ident('files-tick', '${spot.$1}/${spot.$2}')),
            );
            Future<void> deed() => press(target);
            range ? await shifted(deed) : await deed();
            view!.isTyping = false;
            m.tick(spot, range: range);
          },
      if (works && !view!.isTyping && !core.holds) ...{
        'Ctrl+A': () async {
          await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
          await tester.sendKeyEvent(LogicalKeyboardKey.keyA);
          await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
          await settle();
          m.tickAll();
        },
        'arrow': () async {
          final by = pick(const [1, 1, -1]), ticking = chance(0.4);
          await key(
            by > 0 ? LogicalKeyboardKey.arrowDown : LogicalKeyboardKey.arrowUp,
            shift: ticking,
          );
          m
            ..moveFrame(by, ticking: ticking)
            // At the last line it has asked for more.
            ..hear();
          final framed = m.view.frame;
          if (framed == null) return;
          // The list follows, in the smallest window too.
          final why = 'the frame at $framed, ${history.join('; ')}';
          final line = row(at, framed);
          expect(line, findsOneWidget, reason: why);
          final shown = tester.getRect(
            find.descendant(
              of: pane(at),
              matching: find.byType(CustomScrollView),
            ),
          );
          final there = tester.getRect(line);
          expect(there.top, greaterThanOrEqualTo(shown.top - 1), reason: why);
          if (there.height <= shown.height) {
            expect(
              there.bottom,
              lessThanOrEqualTo(shown.bottom + 1),
              reason: why,
            );
          }
        },
        if (m.view.shown case final shown? when shown.rows.length >= 500)
          'the next 500': () async {
            // Each time to the last line that there is so far.
            await key(LogicalKeyboardKey.end);
            await key(LogicalKeyboardKey.end);
            final last = m.lastOfAll;
            m.hear();
            expect(row(at, last), findsOneWidget, reason: history.join('; '));
            m.view.frame = last;
            // An arrow that cannot go on shows where it stands.
            await tester.drag(row(at, last), const Offset(0, 4000));
            await settle();
            expect(row(at, last), findsNothing, reason: history.join('; '));
            await key(LogicalKeyboardKey.arrowDown);
            expect(row(at, last), findsOneWidget, reason: history.join('; '));
            // Every kind is shown already: that takes nothing back.
            final all = find.descendant(
              of: pane(at),
              matching: byId('files-filter:all'),
            );
            if (view.kind == null && all.evaluate().isNotEmpty) {
              await press(all);
              m.hear();
              expect(row(at, last), findsOneWidget, reason: history.join('; '));
            }
          },
        if (m.lines(at).where((line) => !line.spot.$3).length > 2)
          'the framed file leaves the list': () async {
            // Below the first line, or the next one is the first.
            for (var n = 0; n < 2 || m.view.frame!.$3; n++) {
              if (n > m.lines(at).length) return;
              await key(LogicalKeyboardKey.arrowDown);
              m.moveFrame(1);
            }
            compare();
            final gone = m.view.frame!, file = m.fileAt(gone);
            await happens(() {
              core.shares.firstWhere((f) => f.share == gone.$1)
                ..lists += 1
                ..files.remove(file);
            });
          },
        if (view.frame case final frame?
            when m.lines(at).any((line) => line.spot == frame))
          'Enter or Space': () async {
            final isSpace = chance(0.5);
            // The keyboard is in the list once a key has moved the frame.
            await key(LogicalKeyboardKey.arrowDown);
            m.moveFrame(1);
            final spot = m.view.frame!;
            final line = m.lines(at).firstWhere((l) => l.spot == spot);
            await key(
              isSpace ? LogicalKeyboardKey.space : LogicalKeyboardKey.enter,
            );
            if (!isSpace) {
              m.openFrame(spot);
            } else if (line.tick != null) {
              m.tick(spot, range: false);
            }
          },
      },
      if (!isTiny && !core.holds && core.shares.isNotEmpty)
        'find in Ctrl+K': lookUp,
      if (isFiles)
        'Escape': () async {
          await key(LogicalKeyboardKey.escape);
          m.escape();
        },
      if (works && !isTiny && !core.holds) ...{
        if (m.bar.any((word) => word.startsWith('Get')))
          for (final refused in [false, true])
            refused ? 'get the ticked, refused' : 'get the ticked': () async {
              if (refused) core.refusal = 'The disk is busy';
              await press(
                find.descendant(
                  of: find.descendant(
                    of: pane(at),
                    matching: byId('files-bar'),
                  ),
                  matching: find.text(m.bar.last),
                ),
              );
              core.refusal = null;
              m.lost = 0;
              refused ? m.problem = 'The disk is busy' : m.got();
            },
        if (m.bar.isNotEmpty && m.bar.last.startsWith('Get'))
          if (gettable.isNotEmpty)
            'a line while the ticked are out': () async {
              Future<void> bar(String word) => press(
                find.descendant(
                  of: find.descendant(
                    of: pane(at),
                    matching: byId('files-bar'),
                  ),
                  matching: find.text(word),
                ),
              );
              final get = m.bar.last, answer = Completer<void>();
              core.calls.clear();
              core.busy = answer;
              await bar(get);
              // Get clears the previous notices even while the core is busy.
              m
                ..lost = 0
                ..problem = null;
              compare();
              final other = pick(gettable).spot;
              await press(
                find.descendant(
                  of: row(at, other),
                  matching: find.byType(OutlinedButton),
                ),
              );
              expect(m.fileAt(other).use, FileStateDto.waiting);
              // The bar still waits for its own answer.
              await bar(get);
              Iterable<String> gets() =>
                  core.calls.where((call) => call.startsWith('get '));
              expect(gets(), hasLength(1), reason: history.join('; '));
              await bar('Clear');
              m.hear();
              compare();
              answer.complete();
              await settle();
              expect(gets(), hasLength(2), reason: history.join('; '));
              m.got();
            },
        if (m.bar.isEmpty && gettable.length > 1)
          'a line beside a tick that waits': () async {
            final waits = gettable.first.spot, other = gettable.last.spot;
            Future<void> ready(bool on) => happens(() {
              core.shares.firstWhere((f) => f.share == waits.$1).lists++;
              m.fileAt(waits).ready = on;
            });
            await ready(false);
            final tick = find.descendant(
              of: row(at, waits),
              matching: byId(ident('files-tick', '${waits.$1}/${waits.$2}')),
            );
            await press(tick);
            view!.isTyping = false;
            m.tick(waits, range: false);
            compare();
            await press(
              find.descendant(
                of: row(at, other),
                matching: find.byType(OutlinedButton),
              ),
            );
            expect(m.fileAt(other).use, FileStateDto.waiting);
            m.hear();
            compare();
            // It was never asked for, so it is no rest of anything.
            await ready(true);
            expect(m.bar.last, 'Get it');
            // With Shift it stays as it was ticked, whatever is there now.
            await shifted(() => press(tick));
            m.tick(waits, range: true);
            compare();
            await happens(() {
              core.shares.firstWhere((f) => f.share == waits.$1).lists++;
              m.fileAt(waits).content = 'after Shift';
            });
            expect(m.ticks, hasLength(1));
          },
        if (m.bar.any((word) => word == 'Clear' || word == 'Close'))
          'clear': () async {
            await press(
              find.descendant(
                of: find.descendant(of: pane(at), matching: byId('files-bar')),
                matching: find.text(m.ticks.isEmpty ? 'Close' : 'Clear'),
              ),
            );
            m.clear();
          },
        if (list.any((line) => line.buttons.isNotEmpty))
          'a button of a line': () async {
            final line = pick([
              for (final line in list)
                if (line.buttons.isNotEmpty) line,
            ]);
            final label = line.buttons.single;
            final path = (line.spot.$1, line.spot.$2);
            final later = core.getsLater.contains(path);
            final isCancel = label.startsWith('Cancel');
            final refused = !isCancel && chance(0.2);
            if (refused) core.refusal = 'The disk is busy';
            await press(
              find.descendant(
                of: row(at, line.spot),
                matching: isCancel
                    ? find.byType(IconButton)
                    : find.byType(OutlinedButton),
              ),
            );
            core.refusal = null;
            if (refused) {
              expect(m.fileAt(line.spot).use, isNull);
              m.problem = 'The disk is busy';
              return;
            }
            final file = m.fileAt(line.spot);
            if (isCancel && later) {
              expect(core.getsLater, isNot(contains(path)));
            } else if (isCancel) {
              expect(
                core.cancelled.removeLast(),
                '${line.spot.$1}:${line.spot.$2}',
                reason: history.join('; '),
              );
            } else if (!file.ready) {
              expect(core.getsLater, contains(path));
              expect(file.use, isNull);
            } else {
              expect(
                file.use,
                FileStateDto.waiting,
                reason: history.join('; '),
              );
              m.problem = null;
            }
            m.hear();
          },
      },
      if (works && !isTiny && at == 'files:new' && m.lines(at).isNotEmpty)
        'mark as seen': () async {
          final shown = view!.shown!.lists;
          final late = [
            for (final now in core.answerTo(m.question(at), 1 << 30).lists)
              if (!shown.contains(now)) now.share,
          ];
          await press(find.text('Mark all as seen'));
          for (final folder in core.shares) {
            if (folder.mine) continue;
            expect(
              folder.newFiles > 0,
              late.contains(folder.share),
              reason: 'news of ${folder.share}, ${history.join('; ')}',
            );
          }
          if (late.isNotEmpty) count('a late list stays new');
          m.hear();
        },
      if (works &&
          !isTiny &&
          m.question(at).share != null &&
          !at.startsWith('files:own'))
        'follow': () async {
          final q = m.question(at);
          final folder = core.shares.firstWhere((f) => f.share == q.share);
          final is0 = folder.follows.isEmpty;
          final button = find.descendant(
            of: pane(at),
            matching: find.text(is0 ? 'Follow' : 'Following'),
          );
          await press(button);
          if (chance(0.3)) {
            await key(LogicalKeyboardKey.escape);
            return;
          }
          if (is0 && chance(0.5)) {
            await press(find.text('Only what comes later'));
          }
          await press(
            is0 ? find.text('Follow').last : find.text('Stop following'),
          );
          expect(folder.follows.isEmpty, !is0, reason: history.join('; '));
          m.hear();
        },
      if (core.shares.where((f) => !f.mine && f.follows.isEmpty).toList() case [
        final one,
        final two,
        ...,
      ] when !core.holds && !isTiny)
        'a late answer of a dialog': () async {
          final answer = Completer<void>();
          core.busy = answer;
          view?.isTyping = false;
          store.dispatch(OpenFollow((share: one.share, path: '')));
          await settle();
          await press(find.text('Follow').last);
          await key(LogicalKeyboardKey.escape);
          store.dispatch(OpenFollow((share: two.share, path: '')));
          await settle();
          final refused = chance(0.5);
          if (refused) core.refusal = 'It cannot be followed now';
          answer.complete();
          await settle();
          core.refusal = null;
          expect(
            find.text('Follow ${two.name}'),
            findsOneWidget,
            reason: history.join('; '),
          );
          expect(find.text('It cannot be followed now'), findsNothing);
          await key(LogicalKeyboardKey.escape);
          expect(find.text('Follow ${two.name}'), findsNothing);
          expect([one.follows.isEmpty, two.follows.isEmpty], [refused, true]);
          m.hear();
        },
      if (works && !isTiny && at == 'files:all' && !core.holds)
        'share a folder': () async {
          await press(
            find.descendant(
              of: pane(at),
              matching: find.text('Share a folder…'),
            ),
          );
          await tester.enterText(
            find.descendant(
              of: byId('share-folder-path'),
              matching: find.byType(TextField),
            ),
            '/mnt/films',
          );
          await settle();
          if (chance(0.3)) {
            core.refusal = 'This folder cannot be read';
            await press(find.text('Look through it'));
            core.refusal = null;
            expect(find.text('This folder cannot be read'), findsOneWidget);
            expect(find.text('/mnt/films'), findsOneWidget);
          }
          await press(find.text('Look through it'));
          expect(core.calls, contains('choose /mnt/films'));
          final state = pick(ChosenStateDto.values);
          await showChoice(state);
          final shares = find.widgetWithText(FilledButton, 'Share');
          final another = find.text('Choose another folder');
          expect(
            [shares.evaluate().length, another.evaluate().length],
            switch (state) {
              ChosenStateDto.reviewed => [1, 0],
              ChosenStateDto.refused => [0, 1],
              ChosenStateDto.looking => [0, 0],
            },
            reason: history.join('; '),
          );
          core.calls.clear();
          if (state == ChosenStateDto.reviewed && chance(0.6)) {
            expect(find.textContaining('2 hidden files'), findsOneWidget);
            if (chance(0.3)) {
              // It says so, and the folder stays chosen.
              core.refusal = 'It cannot be shared now';
              await press(shares);
              core.refusal = null;
              expect(find.text('It cannot be shared now'), findsOneWidget);
              expect(core.calls, isNot(contains('cancel the choice')));
              expect(shares, findsOneWidget);
              core.calls.clear();
            }
            await press(shares);
            expect(core.calls, contains('share'));
          } else {
            await press(find.text('Cancel'));
            expect(core.calls, contains('cancel the choice'));
          }
          expect(find.text('Share a folder'), findsNothing);
          await happens(() => core.chosen = null);
        },
      if (core.shares.any((folder) => folder.own != null))
        'the own folder tells more': () async {
          final own = core.shares.firstWhere((folder) => folder.own != null);
          await happens(
            () => own.own = _own(look: given == null ? null : LookDto.quiet),
          );
        },
      if (works &&
          !isTiny &&
          at == 'files:own' &&
          core.shares.any(
            (f) => f.own != null && f.own!.look != LookDto.looking,
          ))
        'look again': () async {
          final refused = chance(0.5);
          if (refused) core.refusal = 'The disk is busy';
          core.calls.clear();
          await press(find.text('Look again'));
          core.refusal = null;
          expect(core.calls, contains('look own'));
          if (refused) m.problem = 'The disk is busy';
        },
      if (works && !isTiny && at == 'files:own' && !core.holds)
        'stop sharing': () async {
          final stops = chance(0.5);
          await press(find.text('Stop sharing'));
          expect(core.shares.any((f) => f.share == 'own'), isTrue);
          await press(
            stops ? find.text('Stop sharing').last : find.text('Cancel'),
          );
          expect(core.shares.any((f) => f.share == 'own'), !stops);
          m.hear();
        },
      if (!core.holds)
        'the core is slow': () async {
          core.holds = true;
        }
      else ...{
        'an old answer comes': () async {
          final old = [
            for (final view in core.views)
              FolderViewAskDto(
                key: view.key,
                question: FolderQuestionDto(
                  place: view.question.place,
                  share: view.question.share,
                  path: view.question.path,
                  words: '${view.question.words}f',
                  notHere: view.question.notHere,
                  order: view.question.order,
                  descending: view.question.descending,
                ),
                limit: view.limit,
              ),
          ];
          core.answer(old);
          await settle();
        },
        'the core answers': () async {
          core.holds = false;
          await happens(() {});
        },
      },
      if (core.shares.isNotEmpty)
        'a file is added': () async {
          final folder = pick([
            for (final folder in core.shares)
              if (!folder.mine || core.shares.length == 1) folder,
            // Above what somebody reads it matters most.
            for (final folder in core.shares)
              if (isFiles && m.question(at).share == folder.share) ...[
                folder,
                folder,
                folder,
              ],
          ]);
          await happens(() {
            folder.lists++;
            folder.files.insert(
              0,
              file('a${_made++}.mkv')..change = FileChangeDto.added,
            );
          });
        },
      if (!core.holds && free.isNotEmpty)
        for (final (name, does) in <(String, void Function(StagedFile))>[
          (
            'a file changes',
            (f) {
              f
                ..content = '${f.content}+'
                ..change = FileChangeDto.changed;
            },
          ),
          ('a file goes', (f) => f.change = FileChangeDto.gone),
          ('a file is ready', (f) => f.ready = true),
          ('a file is not ready', (f) => f.ready = false),
          ('a file is got elsewhere', (f) => f.use = FileStateDto.saved),
        ])
          name: () async {
            // Mostly one that is ticked, or framed: it matters there.
            final chosen = [
              for (final one in free)
                if (m.ticks.containsKey((one.$1.share, one.$2.path)) ||
                    view?.frame == (one.$1.share, one.$2.path, false))
                  one,
            ];
            final (folder, file) = pick(
              chosen.isNotEmpty && chance(0.7) ? chosen : free,
            );
            await happens(() {
              folder.lists++;
              does(file);
            });
          },
      if (!core.holds && used.isNotEmpty)
        'a file goes on': () async {
          final (_, file) = pick(used);
          final state = pick(const [
            FileStateDto.fetching,
            FileStateDto.nobodyOnline,
            FileStateDto.noRoom,
            FileStateDto.saved,
          ]);
          await happens(() {
            file
              ..use = state
              ..done = file.size ~/ 2;
          });
        },
      if (!core.holds && core.shares.length > 1)
        'a folder is no longer shared': () async {
          final share = pick(core.shares);
          await happens(() => core.shares.remove(share));
        },
    };
    // Use the first missing act offered after the opening, in table order.
    final String name;
    if (given != null) {
      expect(deeds, contains(given), reason: history.join('; '));
      name = given;
    } else if (wanted != null) {
      final first = wanted.where(deeds.containsKey).firstOrNull;
      if (first == null) return;
      name = first;
    } else {
      // What others do is a third of it, and what was rare so far comes first.
      final others = deeds.keys.where(_byOthers.hasMatch).toList();
      final own = [
        for (final name in deeds.keys)
          if (!others.contains(name)) name,
      ];
      final from = chance(0.33) ? others : own;
      final rare = before.missing({for (final name in from) name: 25}).toList();
      name = pick(rare.isNotEmpty && chance(0.6) ? rare : from);
    }
    history.add('$name in $at');
    await deeds[name]!();
    compare();
    count(name);
  }

  // Ctrl+K.

  Future<void> _ask(String words) async {
    tester.testTextInput.enterText(words);
    await settle();
  }

  /// The palette shows [found], or what it had of the question before.
  Future<void> _compareFound(
    String words,
    FolderAnswerDto? found, [
    List<FolderFileDto>? old,
  ]) async {
    // These folders have no message hits. The last six lines fit the five
    // files and the way to all of them, even after many matching folders.
    final results = find.descendant(
      of: byId('dialog'),
      matching: find.byType(ListView),
    );
    if (results.evaluate().isNotEmpty) {
      final list = tester.widget<ListView>(results).controller!;
      if (list.position.extentAfter > 0) {
        list.jumpTo(list.position.maxScrollExtent);
        await tester.pump();
      }
    }
    final why = 'Ctrl+K "$words", ${history.join('; ')}';
    final rows = found?.rows ?? old!;
    final said = _said(byId('dialog'), 'picker-found').map((p) => p.label);
    expect(said, [for (final row in rows) m.foundLine(row)], reason: why);
    final all = find.descendant(
      of: byId('dialog'),
      matching: byId('picker-found-all'),
    );
    final more = found != null && found.files > found.rows.length;
    expect(all, more ? findsOneWidget : findsNothing, reason: why);
    final others = [
      for (final kind in const ['picker', 'picker-files'])
        ..._said(byId('dialog'), kind),
    ];
    final progress = find.byKey(const ValueKey('progress'));
    expect(
      progress.evaluate().isEmpty ? null : tester.widget<Text>(progress).data,
      m.foundWords(
        found,
        none:
            rows.isEmpty &&
            others.isEmpty &&
            byId('picker-share-folder').evaluate().isEmpty,
      ),
      reason: why,
    );
  }

  Future<void> lookUp() async {
    final before = m.at;
    if (m.views[before] case final left?) left.isTyping = false;
    final lists = {for (final folder in core.shares) folder: folder.list};
    if (chance(0.3)) {
      await happens(() {
        for (final folder in core.shares) {
          if (!folder.mine) folder.list = pick(FolderListDto.values);
        }
      });
    }
    await chord(tester, LogicalKeyboardKey.keyK, control: true);
    await settle();
    if (chance(0.5)) {
      await click(tester, byId('filter:files'));
      await settle();
    }
    final names = [
      for (final folder in core.shares)
        for (final file in folder.shown.take(4)) file.path.split('/').last,
    ];
    String question() => pick([
      // The first is behind the first 500, and of the others are too many.
      if (isLong && chance(0.7)) ...const ['long 600', 'long'] else ...[
        'f',
        '.',
        'xyzzy',
        'SHARE mkv',
        ' in/ f ',
        for (final name in names) ...[name, name.substring(1).toUpperCase()],
      ],
    ]);
    var words = question();
    await _ask(words);
    history.last += ' "$words"';
    var found = m.found(words.trim());
    await _compareFound(words, found);
    if (found.missing.isNotEmpty) count('a list is not here');
    if (chance(0.5)) {
      // The answer to the next letter takes long, and then the one before it
      // comes once more.
      final asked = core.views, old = found.rows;
      core.holds = true;
      final next = chance(0.5) ? '$words${pick(const ['1', 'k'])}' : question();
      if (next.trim() != words.trim()) {
        await _ask(next);
        history.last += ' "$next"';
        final fit = [
          for (final row in old)
            if (next
                .toLowerCase()
                .trim()
                .split(RegExp(r'\s+'))
                .every(
                  '${m.owner(row.share)}\n${m.name(row.share)}/${row.path}'
                      .toLowerCase()
                      .contains,
                ))
              row,
        ];
        await _compareFound(next, null, fit);
        core.answer(asked);
        await settle();
        await _compareFound(next, null, fit);
        core.holds = false;
        await happens(() {});
        words = next;
        found = m.found(words.trim());
        await _compareFound(words, found);
        core.answer(asked);
        await settle();
        await _compareFound(words, found);
        count('an old answer in Ctrl+K');
        await happens(() {});
      }
      core.holds = false;
    }
    if (lists.entries.any((e) => e.key.list != e.value)) {
      await happens(() => lists.forEach((folder, list) => folder.list = list));
      found = m.found(words.trim());
      await _compareFound(words, found);
    }
    final more = found.files > found.rows.length;
    if (found.rows.isEmpty || chance(0.1)) {
      await key(LogicalKeyboardKey.escape);
      expect(byId('dialog'), findsNothing);
      return m.hear();
    }
    final beside = isWide && m.panes.length < 2 && chance(0.3);
    Future<void> tap(String id) async {
      final line = byId(id);
      await tester.ensureVisible(line);
      Future<void> deed() => click(tester, line);
      beside ? await shifted(deed) : await deed();
      await settle();
    }

    if (more && chance(0.8)) {
      await tap('picker-found-all');
      m.show('files:all', beside: beside);
      final all = m.views['files:all']!
        ..words = words.trim()
        ..kind = null
        ..notHere = false;
      m.hear();
      compare();
      count('all that was found');
      if (m.at == 'files:all') {
        // A filter in this pane must not hide part of the next result.
        final chip = find.descendant(
          of: pane(m.at),
          matching: byId('files-filter:not-here'),
        );
        await tester.ensureVisible(chip);
        await press(chip);
        all.notHere = true;
        m.hear();
        compare();
        FolderQuestionDto allQuestion() =>
            core.views.singleWhere((v) => v.key == m.at).question;
        expect(allQuestion(), m.question(m.at));
        await chord(tester, LogicalKeyboardKey.keyK, control: true);
        await settle();
        await _ask(words);
        await _compareFound(words, found);
        await tap('picker-found-all');
        all.notHere = false;
        expect(allQuestion(), m.question(m.at));
        m.hear();
        compare();
        count('all after a filter');
      }
      return;
    }
    final row = pick(found.rows);
    history.last += ' opens ${row.path}';
    await tap(ident('picker-found', row.share, row.path));
    final at = m.showFile(row.share, row.path, beside: beside);
    final view = m.views[at]!;
    final asked = core.views.singleWhere((v) => m.paneFor(v) == at);
    final why = '$at: ${history.join('; ')}';
    expect(asked.question, m.question(at), reason: why);
    // Only files count towards the limit. The model has the ordered prefix
    // for this folder, so the index is the file's position in the full list.
    final index = view.shown!.rows.indexWhere(
      (file) => file.share == row.share && file.path == row.path,
    );
    expect(index, inInclusiveRange(0, asked.limit - 1), reason: why);
    _expectFramed(tester, pane(at), view.frame!, why);
    if (index >= 500) count('a found file behind the first 500');
  }

  static final _byOthers = RegExp('^a (file|folder) (is|goes|changes)');

  Future<void> openView({required bool beside, String? given}) async {
    final key =
        given ??
        pick<String>([
          'files:new',
          'files:all',
          'files:here',
          for (final folder in core.shares) 'files:${folder.share}',
          for (final folder in core.shares)
            if (folder.files.any((file) => file.path.startsWith('In/')))
              'files:${folder.share}/In',
        ]);
    history.last += ' $key';
    final line = byId(key);
    final isClicked = isWide && line.evaluate().isNotEmpty;
    if (isClicked) {
      await tester.ensureVisible(line);
      Future<void> deed() => press(line);
      beside ? await shifted(deed) : await deed();
    } else {
      store.dispatch(OpenFiles(key, beside: beside));
      await settle();
    }
    // Without a click, the keyboard stays where it is.
    if (m.views[m.at] case final left?
        when m.at != key && (isClicked || !beside)) {
      left.isTyping = false;
    }
    m.show(key, beside: beside);
  }
}

/// A cached row can be built outside the viewport or behind the header.
void _expectFramed(WidgetTester tester, Finder pane, Spot spot, String why) {
  final id = ident('files-row', spot.$1, spot.$2);
  final row = find.descendant(
    of: pane,
    matching: find.byWidgetPredicate(
      (w) => w is Semantics && w.properties.identifier == id,
    ),
  );
  expect(row, findsOneWidget, reason: why);
  final selected = tester.widget<Semantics>(row).properties.selected;
  expect(selected, isTrue, reason: why);
  final bounds = tester.getRect(pane), line = tester.getRect(row);
  expect(line.left, greaterThanOrEqualTo(bounds.left), reason: why);
  expect(line.right, lessThanOrEqualTo(bounds.right), reason: why);
  expect(line.top, greaterThanOrEqualTo(bounds.top), reason: why);
  expect(line.bottom, lessThanOrEqualTo(bounds.bottom), reason: why);
  expect(row.hitTestable(), findsOneWidget, reason: why);
}

void main() {
  testWidgets('mouse buttons revisit folders and the chat that opened them', (
    tester,
  ) async {
    final core = _Core()
      ..shares.add(StagedFolder('s0', files: [StagedFile('A/B/f.pdf')]));
    final store = await pumpApp(tester, core: core);
    const root = 'files:s0', child = '$root/A', deep = '$child/B';
    store.dispatch(const SelectChat(FilesModel.chat));
    store.dispatch(const OpenFiles(root));
    store.dispatch(const OpenFiles(child, from: root));
    store.dispatch(const OpenFiles(deep, from: child));
    await tester.pumpAndSettle();
    for (final (buttons, pane) in [
      (kBackMouseButton, child),
      (kBackMouseButton, root),
      (kBackMouseButton, FilesModel.chat),
      (kForwardMouseButton, root),
      (kForwardMouseButton, child),
      (kForwardMouseButton, deep),
      (kForwardMouseButton, deep),
    ]) {
      await tester.tapAt(
        const Offset(500, 350),
        kind: PointerDeviceKind.mouse,
        buttons: buttons,
      );
      await tester.pumpAndSettle();
      expect(store.state.activeChat, pane);
    }
  });

  testWidgets(
    'Ctrl+K and End show the whole file above the wrapped selection bar',
    (tester) async {
      final folder = StagedFolder(
        's0',
        files: [
          for (var n = 0; n < 620; n++)
            StagedFile('long $n.mkv', size: 1000 * (n + 1)),
        ],
      );
      final core = _Core()..shares.add(folder);
      const size = Size(1200, 900);
      final store = await pumpApp(tester, core: core, size: size);
      store.dispatch(const OpenFiles('files:s0'));
      await tester.pumpAndSettle();
      await chord(tester, LogicalKeyboardKey.keyA, control: true);
      await tester.pumpAndSettle();
      store.dispatch(const OpenFiles(allFilesPane, beside: true));
      await tester.pumpAndSettle();
      expect(find.byType(FilesPane), findsNWidgets(2));
      final pane = find.byWidgetPredicate(
        (w) => w is FilesPane && w.id == 'files:s0',
      );
      final bar = find.descendant(of: pane, matching: byId('files-bar'));
      Rect inBar(String text) => tester.getRect(
        find.descendant(of: bar, matching: find.textContaining(text)),
      );

      void expectAboveBar(String path) {
        expect(inBar('620 files').bottom, lessThan(inBar('Get them').top));
        _expectFramed(tester, pane, ('s0', path, false), path);
        final row = find.descendant(
          of: pane,
          matching: byId(ident('files-row', 's0', path)),
        );
        expect(
          tester.getRect(row).bottom,
          lessThanOrEqualTo(tester.getRect(bar).top),
          reason: path,
        );
      }

      await chord(tester, LogicalKeyboardKey.keyK, control: true);
      await tester.pumpAndSettle();
      tester.testTextInput.enterText('long 600');
      await tester.pumpAndSettle();
      await click(tester, byId(ident('picker-found', 's0', 'long 600.mkv')));
      await tester.pumpAndSettle();
      expectAboveBar('long 600.mkv');

      await tester.sendKeyEvent(LogicalKeyboardKey.end);
      await tester.pumpAndSettle();
      expectAboveBar('long 619.mkv');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'losing the framed file off screen keeps the visible rows in place',
    (tester) async {
      final folder = StagedFolder(
        's0',
        files: [for (var i = 0; i < 60; i++) StagedFile('file $i.pdf')],
      );
      final core = _Core()..shares.add(folder);
      final store = await pumpApp(tester, core: core);
      store.dispatch(const OpenFiles(allFilesPane, words: 'pdf'));
      await tester.pumpAndSettle();
      final pane = find.byType(FilesPane);
      await click(tester, byId(ident('files-tick', 's0/file 0.pdf')));
      await tester.pumpAndSettle();
      _expectFramed(tester, pane, ('s0', 'file 0.pdf', false), 'tick');

      final first = byId(ident('files-row', 's0', 'file 0.pdf'));
      final reading = byId(ident('files-row', 's0', 'file 33.pdf'));
      await tester.drag(first, Offset(0, -30 * tester.getSize(first).height));
      await tester.pumpAndSettle();
      expect(first.hitTestable(), findsNothing);
      expect(reading.hitTestable(), findsOneWidget);
      final top = tester.getRect(reading).top;
      core.newList(folder, () {
        folder.files.first.change = FileChangeDto.gone;
      });
      await tester.pumpAndSettle();
      expect(reading.hitTestable(), findsOneWidget);
      expect(tester.getRect(reading).top, closeTo(top, 1));

      // The next file has the frame. Only the key brings it into view.
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
      await tester.pumpAndSettle();
      _expectFramed(tester, pane, ('s0', 'file 1.pdf', false), 'Up');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  for (final (name, open, removed) in const [
    ('revisits a folder: file added', false, false),
    ('revisits a folder: file removed', false, true),
    ('finds a file before its open folder does', true, false),
    ('returns to an unchanged open folder after removal', true, true),
  ]) {
    testWidgets('Ctrl+K $name', (tester) async {
      const key = 'files:s0', path = 'target.pdf';
      final cached = !open && removed;
      final target = StagedFile(path);
      final folder = StagedFolder(
        's0',
        files: [
          for (var i = 0; i < 30; i++) StagedFile('file $i.pdf'),
          if (cached) target,
        ],
      );
      final core = _Core()..shares.add(folder);
      final store = await pumpApp(tester, core: core);
      FilesView view() => store.state.files.views[key]!;
      store.dispatch(const OpenFiles(key));
      await tester.pumpAndSettle();
      store.dispatch(const MoveFrame(key, 1));
      expect(view().frame, isNotNull);
      final old = core.views.single;
      final late = core.answerTo(old.question, old.limit);
      if (!open) {
        store.dispatch(const SelectChat(FilesModel.chat));
        await tester.pumpAndSettle();
        expect(core.views, isEmpty);
      }

      // The core publishes one view at a time. Only the picker has caught
      // up. Even an open folder can still have the answer from before.
      core.holds = true;
      if (!cached) core.change(() => folder.files.add(target));
      await chord(tester, LogicalKeyboardKey.keyK, control: true);
      await tester.pumpAndSettle();
      tester.testTextInput.enterText(path);
      await tester.pump();
      core.answer([core.views.singleWhere((v) => v.key != old.key)]);
      await tester.pumpAndSettle();
      expect(view().answer!.rows.any((r) => r.path == path), cached);
      await click(tester, byId(ident('picker-found', 's0', path)));
      await tester.pumpAndSettle();
      final jump = core.views.single;
      expect(jump.question, old.question);
      store.dispatch(FoldersAnswered({old.key: late}));
      expect(view().frame, isNull);
      if (removed) core.change(() => folder.files.remove(target));
      // The bridge can coalesce closing and reopening a subscription.
      // With the original key and unchanged rows the node says nothing.
      if (!open || !removed || jump.key != old.key) core.answer();
      await tester.pumpAndSettle();
      if (removed) {
        expect(view().frame, isNull);
        // A complete miss ends the jump, even if the path returns.
        core.holds = false;
        core.newList(folder, () => folder.files.add(target));
        await tester.pumpAndSettle();
        expect(view().frame, isNull);
        expect(core.views.single.key, jump.key);
      } else {
        const spot = ('s0', path, false);
        _expectFramed(tester, find.byType(FilesPane), spot, path);
        // Jump again to the same file. The previous answer has the file,
        // but a late copy must not resolve this jump either.
        store.dispatch(const MoveFrame(key, -1));
        store.dispatch(OpenFiles.at((share: 's0', path: path)));
        core.answer([jump]);
        expect(view().frame, isNull);
        expect(core.views.single.key, isNot(isIn([old.key, jump.key])));
        core.answer();
        await tester.pumpAndSettle();
        _expectFramed(tester, find.byType(FilesPane), spot, path);
      }
      expect(jump.key, isNot(old.key));
    }, variant: TargetPlatformVariant.only(TargetPlatform.linux));
  }

  testWidgets(
    'the shared folders show what people did',
    (tester) async {
      final seen = Seen();
      final required = {for (final deed in _required) deed: 1};
      final took = Stopwatch()..start();
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      var runs = 0, seed = 77;

      Future<void> histories(int cases, [_Opening? opening]) async {
        // Hegel replays indices into the lists we offer. Keep both the
        // missing step and the preferred lists fixed until this run ends.
        final before = seen.snapshot();
        final wanted = before.missing(required);
        final later = <String, int>{};
        String? original;
        var shortest = 1 << 30;

        Future<void> play(TestCase tc) async {
          if (++runs % 50 == 0 && runs <= 300) {
            debugPrint('$runs after ${took.elapsed}');
          }
          final world = _World(tc, tester, before, seen.count);
          final afterFailure = original != null;
          try {
            await world.start(opening);
            world.compare();
            await world.begin(opening);
            await world.step(wanted: wanted);
            for (var n = tc.draw(integers(min: 1, max: 16)); n > 0; n--) {
              await world.step();
            }
          } on HegelStopTest {
            rethrow;
          } on Object catch (e, stack) {
            original ??= world.history.join('; ');
            // Each shorter one as it is found, should the run be ended.
            if (world.history.length < shortest) {
              shortest = world.history.length;
              debugPrint(
                'RED seed $seed: $e\nafter ${world.history.join('; ')}',
              );
              debugPrint(
                '$stack'
                    .split('\n')
                    .where(
                      (l) =>
                          l.contains('files_history') ||
                          l.contains('files_model'),
                    )
                    .take(4)
                    .join('\n'),
              );
            }
            rethrow;
          } finally {
            if (afterFailure) {
              final actions = world.history.join('; ');
              later[actions] = (later[actions] ?? 0) + 1;
            }
            await tester.pumpWidget(const SizedBox());
            // Exhausting the draws in start can precede the first window.
            world._store?.dispose();
          }
        }

        try {
          await checkProperty(play, testCases: cases, seed: seed);
        } on HegelTestFailure catch (e) {
          // Hegel does not say which calls are replays. Include every
          // distinct list after the failure, even one cut short by a draw.
          if (e.message.contains('unconfirmed failure')) {
            debugPrint('Original (seed $seed): $original');
            for (final MapEntry(key: actions, value: n) in later.entries) {
              debugPrint('Afterwards, including replays ($n): $actions');
            }
          }
          rethrow;
        }
        seed += cases;
      }

      const directed = 3;
      for (final opening in _rare) {
        await histories(directed, opening);
      }
      for (var left = 100 - directed * _rare.length; left > 0; left -= 4) {
        await histories(left.clamp(1, 4));
      }
      seen.check(required, all: true);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
    timeout: const Timeout(Duration(minutes: 10)),
  );
}

const _required = [
  'open',
  'open beside',
  'close',
  'the other pane',
  'type in the message box',
  'the next 500',
  'a line while the ticked are out',
  'a line beside a tick that waits',
  'a late answer of a dialog',
  'type',
  'a kind or not here',
  'order',
  'press a line',
  'scroll',
  'tick',
  'tick with Shift',
  'Ctrl+A',
  'arrow',
  'Enter or Space',
  'Escape',
  'get the ticked',
  'clear',
  'get the ticked, refused',
  'a button of a line',
  'mark as seen',
  'a late list stays new',
  'follow',
  'an old answer comes',
  'find in Ctrl+K',
  'a list is not here',
  'an old answer in Ctrl+K',
  'all that was found',
  'a found file behind the first 500',
  'all after a filter',
  'the core is slow',
  'the core answers',
  'share a folder',
  'narrow review',
  'review at 3x',
  'stop sharing',
  'look again',
  'the own folder tells more',
  'own words',
  'Not read yet',
  'Still being written',
  'Could not be read',
  'a file is added',
  'a file changes',
  'a file goes',
  'the framed file leaves the list',
  'a file is ready',
  'a file is not ready',
  'a file is got elsewhere',
  'a file goes on',
  'a folder is no longer shared',
  'the place stays',
];
