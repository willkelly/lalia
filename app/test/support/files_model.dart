import 'dart:math';

import 'package:lalia/core/frb/api.dart' show FileStateDto;
import 'package:lalia/core/frb/api/folders.dart';

import 'staged_folders.dart';

typedef Spot = (String share, String path, bool isFolder);

/// The question of one view, and what a person sees of its answer.
class ViewModel {
  String words = '';
  FileKindDto? kind;
  bool notHere = false;
  FolderOrderDto order = FolderOrderDto.name;
  bool descending = false;
  FolderAnswerDto? shown;
  Spot? frame;
  bool isDetailed = false, isTyping = false;
  Spot? tickedLast;

  bool get isFiltered => words.trim().isNotEmpty || kind != null || notHere;
}

/// A line as it has to be said and drawn.
typedef LineModel = ({
  Spot spot,
  String label,
  List<String> buttons,

  /// Null if it has no tick, else whether all of it, none or some is ticked.
  (bool?,)? tick,
});

/// What the panes of the shared folders show after what people did, by
/// `doc/design/folders.md` 12. It asks the stand-in of the core and knows
/// nothing of the app.
class FilesModel {
  FilesModel(this.core, {required this.bytes, required this.day})
    : _folders = {for (final folder in core.shares) folder.share: folder};
  final StagedFolders core;
  final String Function(int bytes) bytes;
  final String Function(int ms) day;

  static const chat = '#general';

  /// Every pane with all that was opened in it, the shown one last.
  final List<List<String>> panes = [
    [chat],
  ];
  int active = 0;
  final Map<String, ViewModel> views = {};
  final Map<(String, String), FolderPickDto> ticks = {};
  final Set<(String, String)> waits = {};
  int lost = 0;
  String? problem;
  bool isRest = false;

  List<String> get open => [
    for (final pane in panes)
      if (pane.last != chat) pane.last,
  ];
  String get at => panes[active].last;
  ViewModel get view => views[at]!;

  // What people do.

  void show(String key, {bool beside = false}) {
    final there = panes.indexWhere((pane) => pane.last == key);
    if (there >= 0) {
      active = there;
    } else if (beside) {
      // As in the whole app, the pane that was active stays it.
      panes.insert(active + 1, [key]);
    } else {
      panes[active].add(key);
    }
    _settle();
  }

  /// What Ctrl+K finds of [words], newest first. It asks for five files.
  FolderAnswerDto found(String words) => core.answerTo(
    FolderQuestionDto(
      place: FolderPlaceDto.all,
      path: '',
      words: words,
      notHere: false,
      order: FolderOrderDto.date,
      descending: true,
    ),
    5,
  );

  /// The line of a found file, and its icon says that it is one.
  String foundLine(FolderFileDto row) => [
    '${row.path.split('/').last}, ${owner(row.share)} · '
        '${name(row.share)}/${row.path}',
    if (row.dateMs case final ms?) day(ms),
  ].join(' · ');

  /// What it says below the list. The palette has no other line if [none].
  String? foundWords(FolderAnswerDto? found, {required bool none}) {
    if (found == null) return 'Searching…';
    String? of(String words, bool isOlder) {
      final all = [
        for (final MissingListDto(:share, :list) in found.missing)
          if ((list == FolderListDto.older) == isOlder)
            '${name(share)} from ${owner(share)}',
      ];
      final more = all.length > 3 ? ' and ${all.length - 3} more' : '';
      return all.isEmpty ? null : '$words: ${all.take(3).join(', ')}$more.';
    }

    final left = [
      ?of('Not searched yet', false),
      ?of('Searched in an older list', true),
    ];
    final words = [
      if (none) left.isEmpty ? 'Nothing found.' : 'Nothing found so far.',
      ...left,
    ];
    return words.isEmpty ? null : words.join(' ');
  }

  /// A found file is shown in its folder, whatever was looked for there.
  /// The answer is its folder.
  String showFile(String share, String path, {bool beside = false}) {
    final parts = path.split('/')..removeLast();
    final key = ['files:$share', ...parts].join('/');
    show(key, beside: beside);
    views[key]!
      ..words = ''
      ..kind = null
      ..notHere = false
      ..isDetailed = false
      ..isTyping = false
      ..frame = null;
    hear();
    views[key]!.frame = (share, path, false);
    return key;
  }

  void close() {
    panes.removeAt(active);
    active = min(active, panes.length - 1);
    _settle();
  }

  void _settle() {
    final kept = {
      for (final pane in panes) ...pane.where((key) => key != chat),
    };
    views.removeWhere((key, _) => !kept.contains(key));
    for (final key in kept) {
      views[key] ??= ViewModel();
    }
    if (open.isEmpty) clear();
    hear();
  }

  /// An open view hears what the core says now.
  void hear() {
    if (core.holds) return;
    for (final key in open) {
      _answered(key, views[key]!, core.answerTo(question(key), _asked(key)));
    }
    check();
  }

  /// A folder request names its destination in the question. Its key is
  /// opaque and can change even when the same folder stays open.
  String paneFor(FolderViewAskDto request) {
    final q = request.question, share = q.share;
    if (share == null) return request.key;
    return q.path.isEmpty ? 'files:$share' : 'files:$share/${q.path}';
  }

  /// How many files the pane asked for: 500, and more near the end.
  int _asked(String key) =>
      core.views.where((v) => paneFor(v) == key).firstOrNull?.limit ?? 500;

  /// The last line when all is loaded.
  Spot get lastOfAll {
    final row = core.answerTo(question(at), 1 << 30).rows.last;
    return (row.share, row.path, false);
  }

  void _answered(String key, ViewModel view, FolderAnswerDto now) {
    final before = view.shown, old = lines(key);
    view.shown = now;
    final frame = view.frame, next = lines(key);
    if (frame == null) return;
    if (next.any((line) => line.spot == frame)) return;
    final isAsked = before?.question != now.question;
    final at = old.indexWhere((line) => line.spot == frame);
    view
      ..isDetailed = false
      ..frame = next.isEmpty || at < 0 || isAsked
          ? null
          : next[min(at, next.length - 1)].spot;
  }

  void tick(Spot spot, {required bool range}) {
    final v = view;
    if (v.frame != spot) v.isDetailed = false;
    v.frame = spot;
    if (spot.$3) {
      return _toggle(core.answerTo(_all(spot.$1, spot.$2), 1 << 30));
    }
    if (range && v.tickedLast != null) return tickTo(spot);
    final row = _row(at, spot);
    clearWords();
    if (ticks.remove((spot.$1, spot.$2)) == null) _tick(row);
    v.tickedLast = spot;
  }

  /// Every file from the last tick to [spot].
  void tickTo(Spot spot) {
    final all = lines(at), last = view.tickedLast;
    final b = all.indexWhere((line) => line.spot == spot);
    var a = last == null ? b : all.indexWhere((line) => line.spot == last);
    if (a < 0) a = b;
    clearWords();
    for (final line in all.sublist(min(a, b), max(a, b) + 1)) {
      if (!line.spot.$3 && line.tick != null) _tick(_row(at, line.spot));
    }
  }

  /// All that the shown question finds, of one folder or of all.
  void tickAll([String? share]) {
    final q = question(at);
    _toggle(
      core.answerTo(share == null ? q : _question(q, share: share), 1 << 30),
    );
  }

  void _toggle(FolderAnswerDto all) {
    final rows = [
      for (final row in all.rows)
        if (_canTick(row)) row,
      // What lies in the folders that stand for it.
      for (final folder in all.folders)
        for (final row
            in core.answerTo(_flat(folder.share, folder.path), 1 << 30).rows)
          if (_canTick(row) &&
              (folder.path.isEmpty || row.path.startsWith('${folder.path}/')))
            row,
    ];
    if (rows.isEmpty) return;
    final isAll = rows.every((row) => ticks.containsKey((row.share, row.path)));
    clearWords();
    for (final row in rows) {
      isAll ? ticks.remove((row.share, row.path)) : _tick(row);
    }
  }

  void _tick(FolderFileDto row) {
    final spot = (row.share, row.path);
    if (ticks.containsKey(spot)) return;
    row.hashHex == null ? waits.add(spot) : waits.remove(spot);
    ticks[spot] = FolderPickDto(
      share: row.share,
      path: row.path,
      size: row.size,
      hashHex: row.hashHex,
    );
  }

  /// A change of the ticks takes the words of the bar with it.
  void clearWords() {
    lost = 0;
    problem = null;
    isRest = false;
  }

  void clear() {
    clearWords();
    ticks.clear();
    waits.clear();
  }

  /// What was asked for leaves the ticks that are not ready yet.
  void got() {
    problem = null;
    ticks.removeWhere((spot, _) => _file(spot)?.ready ?? true);
    isRest = true;
    hear();
  }

  /// The ticks that are not good any more go.
  void check() {
    for (final MapEntry(key: spot, value: pick) in {...ticks}.entries) {
      final file = _file(spot);
      if (file != null && file.use != null) {
        ticks.remove(spot);
      } else if (file == null ||
          file.change == FileChangeDto.gone ||
          file.ready && pick.hashHex != null && file.hash != pick.hashHex) {
        ticks.remove(spot);
        lost++;
      } else {
        file.ready ? waits.remove(spot) : waits.add(spot);
      }
    }
  }

  void escape() {
    final v = view;
    if (v.isTyping) {
      v.words.isEmpty ? v.isTyping = false : v.words = '';
    } else if (v.isDetailed) {
      v.isDetailed = false;
    } else if (ticks.isNotEmpty || lost > 0 || problem != null) {
      clear();
    } else {
      v.words = '';
    }
    hear();
  }

  void moveFrame(int by, {bool ticking = false}) {
    final all = lines(at), v = view;
    if (all.isEmpty) return;
    final from = all.indexWhere((line) => line.spot == v.frame);
    final to = from < 0
        ? (by > 0 ? 0 : all.length - 1)
        : (from + by).clamp(0, all.length - 1);
    if (ticking && from >= 0) v.tickedLast ??= all[from].spot;
    v.frame = all[to].spot;
    if (v.frame!.$3) v.isDetailed = false;
    if (ticking) tickTo(all[to].spot);
  }

  void openFrame(Spot spot) {
    if (spot.$3) {
      return show(spot.$2.isEmpty ? 'files:${spot.$1}' : _key(spot));
    }
    view
      ..isDetailed = !(view.isDetailed && view.frame == spot)
      ..frame = spot;
  }

  static String _key(Spot spot) => 'files:${spot.$1}/${spot.$2}';

  // What there is.

  StagedFile? _file((String, String) spot) => [
    for (final folder in core.shares)
      if (folder.share == spot.$1)
        for (final file in folder.shown)
          if (file.path == spot.$2) file,
  ].firstOrNull;

  StagedFile fileAt(Spot spot) => _file((spot.$1, spot.$2))!;

  FolderFileDto _row(String key, Spot spot) => views[key]!.shown!.rows
      .firstWhere((row) => row.share == spot.$1 && row.path == spot.$2);

  bool _canTick(FolderFileDto row) =>
      core.can.load &&
      row.file == null &&
      !row.own &&
      !row.newer &&
      row.change != FileChangeDto.gone;

  static FolderQuestionDto _all(String share, String path) => FolderQuestionDto(
    place: FolderPlaceDto.all,
    share: share,
    path: path,
    words: '',
    notHere: false,
    order: FolderOrderDto.name,
    descending: false,
  );

  /// Everything in a folder, also deep inside: none of it is here yet.
  static FolderQuestionDto _flat(String share, String path) =>
      _question(_all(share, path), share: share, notHere: true);

  static FolderQuestionDto _question(
    FolderQuestionDto q, {
    required String share,
    bool? notHere,
  }) => FolderQuestionDto(
    place: q.place,
    share: share,
    path: q.path,
    words: q.words,
    kind: q.kind,
    notHere: notHere ?? q.notHere,
    order: q.order,
    descending: q.descending,
  );

  FolderQuestionDto question(String key) {
    final v = views[key]!;
    final own = const {'files:new', 'files:all', 'files:here'}.contains(key);
    final parts = key.substring('files:'.length).split('/');
    return FolderQuestionDto(
      place: switch (key) {
        'files:new' => FolderPlaceDto.whatsNew,
        'files:here' => FolderPlaceDto.here,
        _ => FolderPlaceDto.all,
      },
      share: own ? null : parts.first,
      path: own ? '' : parts.skip(1).join('/'),
      words: v.words.trim(),
      kind: v.kind,
      notHere: v.notHere,
      order: v.order,
      descending: v.descending,
    );
  }

  static const _kinds = {
    FileKindDto.film: 'Films',
    FileKindDto.music: 'Music',
    FileKindDto.picture: 'Pictures',
    FileKindDto.document: 'Documents',
    FileKindDto.other: 'Other',
  };

  /// Also the folders that are no longer shared: an old line keeps its words.
  final Map<String, StagedFolder> _folders;
  String name(String share) => _folders[share]!.name;
  String owner(String share) => _folders[share]!.device;

  List<LineModel> lines(String key) {
    final v = views[key], shown = v?.shown;
    if (shown == null || shown.gone) return const [];
    final all = [
      for (final folder in shown.folders) _folderLine(folder),
      for (final row in shown.rows) _fileLine(shown.question, row),
    ];
    if (key != 'files:new') return all;
    return [
      for (final share in _folders.keys)
        ...all.where((line) => line.spot.$1 == share),
    ];
  }

  LineModel _folderLine(FolderInsideDto folder) {
    final whole = folder.path.isEmpty;
    final share = _folders[folder.share]!;
    final below = whole ? '' : '${folder.path}/';
    final n = ticks.keys
        .where((t) => t.$1 == folder.share && t.$2.startsWith(below))
        .length;
    final (bool?,)? tick = folder.canGet == 0
        ? null
        : n == 0
        ? (false,)
        : n < folder.canGet
        ? (null,)
        : (true,);
    return (
      spot: (folder.share, folder.path, true),
      label: [
        whole ? share.name : folder.path.split('/').last,
        if (folder.first)
          'new'
        else if (folder.newFiles > 0)
          '${folder.newFiles} new',
        'Folder',
        bytes(folder.bytes.toInt()),
        if (folder.dateMs case final ms?) day(ms),
        if (share.own != null)
          'yours'
        else if (folder.files > 0 && folder.files == folder.here)
          'here'
        else if (folder.here > 0)
          '${folder.here} of ${folder.files} here',
        if (tick != null && tick.$1 != false) 'ticked',
      ].join(', '),
      buttons: const [],
      tick: tick,
    );
  }

  /// Why nobody can get or play a file of an own folder yet.
  String? _unread(FolderFileDto row) {
    final own = _folders[row.share]!.own!;
    if (row.hashHex != null) return null;
    if (own.written.contains(row.path)) return 'Still being written';
    return switch (own.look) {
      LookDto.quiet => 'Could not be read',
      LookDto.looking || LookDto.reading || LookDto.away => 'Not read yet',
    };
  }

  LineModel _fileLine(FolderQuestionDto q, FolderFileDto row) {
    final parts = row.path.split('/'), name = parts.removeLast();
    final isGone = row.change == FileChangeDto.gone;
    final isHere = row.file?.state == FileStateDto.saved;
    // By 12.4, and with the words of a chat for the same state.
    final (String? state, String? words, String? button) = switch (row) {
      _ when isGone && isHere => ('your copy stays', null, null),
      _ when isGone => ('no longer there', null, null),
      _ when core.getsLater.contains((row.share, row.path)) => (
        null,
        'Not ready yet, asked for',
        'Cancel',
      ),
      _ when row.own => ('yours', _unread(row), null),
      _ when row.file != null => switch (row.file!.state) {
        FileStateDto.saved => ('here', null, null),
        FileStateDto.fetching => ('50 %', 'half', 'Cancel'),
        FileStateDto.waiting => ('waits', 'Waiting for its turn', 'Cancel'),
        FileStateDto.nobodyOnline => (
          'waits',
          'Nobody else is online. It continues by itself.',
          'Cancel',
        ),
        FileStateDto.noRoom => (null, 'Not enough room.', 'Cancel'),
        final other => throw StateError('$other is not modelled'),
      },
      _ when row.newer => (null, 'Update Lalia to get this file', null),
      _ when row.hashHex == null => (
        null,
        "Not ready yet on ${owner(row.share)}'s computer",
        row.olderHere ? 'Update' : 'Get',
      ),
      _ => (null, null, row.olderHere ? 'Update' : 'Get'),
    };
    final flat =
        q.words.isNotEmpty ||
        q.kind != null ||
        q.notHere ||
        q.place != FolderPlaceDto.all;
    final where = [
      if (q.place != FolderPlaceDto.whatsNew) this.name(row.share),
      ...parts,
    ].join(' › ');
    final isTicked = ticks.containsKey((row.share, row.path));
    return (
      spot: (row.share, row.path, false),
      label: [
        name,
        if (row.change == FileChangeDto.added)
          'new'
        else if (row.change == FileChangeDto.changed ||
            row.change == null && row.olderHere)
          'changed',
        if (isGone) 'taken away',
        _kinds[row.kind]!,
        bytes(row.size.toInt()),
        if (row.dateMs case final ms?) day(ms),
        ?state,
        ?words,
        if (flat && where.isNotEmpty) where,
        if (isTicked) 'ticked',
      ].join(', '),
      buttons: [
        if (button != null && (core.can.load || button == 'Cancel'))
          '$button $name',
      ],
      tick: _canTick(row) ? (isTicked,) : null,
    );
  }

  /// The words and the buttons of the bar. Empty if there is none.
  List<String> get bar {
    final n = ticks.length;
    final waits = ticks.keys.where(this.waits.contains).length;
    if (n == 0 && lost == 0 && problem == null) return const [];
    final notes = [
      if (waits > 0) '${waits == 1 ? '1 is' : '$waits are'} not ready yet',
      if (lost > 0)
        lost == 1 ? '1 file has changed' : '$lost files have changed',
      ?problem,
    ].join('. ');
    final sum = ticks.values.fold(0, (sum, pick) => sum + pick.size.toInt());
    return [
      if (n > 0) '${n == 1 ? '1 file' : '$n files'} · ${bytes(sum)}',
      if (notes.isNotEmpty) notes,
      n > 0 ? 'Clear' : 'Close',
      if (n > waits)
        isRest
            ? 'Get the other ${n - waits}'
            : n - waits == 1
            ? 'Get it'
            : 'Get them',
    ];
  }

  /// The words in the middle of a view without lines.
  String? emptyWords(String key) {
    final v = views[key]!, shown = v.shown;
    if (shown == null || shown.gone || lines(key).isNotEmpty) return null;
    if (v.isFiltered) return 'Nothing found';
    return switch (key) {
      'files:new' => 'You have seen everything',
      'files:here' => 'Nothing here yet',
      'files:all' => 'Nobody shares a folder yet',
      _ => 'This folder is empty',
    };
  }

  /// The lines of FILES in the sidebar.
  List<String> get sidebar {
    final all = core.shares;
    if (all.isEmpty) return const [];
    String fresh(int n) => n == 0 ? '' : ', $n new';
    String line(StagedFolder f) =>
        '${f.name}, ${f.mine ? 'shared by you' : 'from ${f.device}'}'
        '${f.follows.isEmpty ? '' : ', you follow it'}${fresh(f.newFiles)}';
    final isMany = all.length >= 10;
    bool stands(StagedFolder f) =>
        !isMany ||
        f.follows.isNotEmpty ||
        open.any((key) => question(key).share == f.share);
    final gathered = <String, List<StagedFolder>>{};
    for (final f in all.where((f) => !f.mine && !stands(f))) {
      (gathered[f.device] ??= []).add(f);
    }
    return [
      "What's new${fresh(all.fold(0, (sum, f) => sum + f.newFiles))}",
      'All files',
      'On this computer',
      for (final f in all.where((f) => !f.mine))
        if (stands(f) || gathered[f.device]!.length == 1) line(f),
      for (final MapEntry(key: who, value: theirs) in gathered.entries)
        if (theirs.length > 1)
          '$who · ${theirs.length} folders'
              '${fresh(theirs.fold(0, (sum, f) => sum + f.newFiles))}',
      for (final f in all.where((f) => f.mine)) line(f),
    ];
  }
}
