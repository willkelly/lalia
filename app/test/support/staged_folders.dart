import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/frb/api.dart';
import 'package:lalia/core/frb/api/folders.dart';
import 'package:lalia/core/frb_core.dart' show fileUse;
import 'package:lalia/core/protocol.dart' show FileUse, generalChannel;
import 'package:lalia/core/search.dart' show hasWords, wordsOf;
import 'package:lalia/core/shared_folders.dart';
import 'package:lalia/core/voice.dart' show PostedFilm;

/// What a test says of one file in a folder. Its hash comes from [content].
class StagedFile {
  StagedFile(
    this.path, {
    this.size = 1000,
    this.content = 'one',
    this.ready = true,
    this.date,
    this.newer = false,
    this.change,
    this.use,
    this.done = 0,
    this.reason,
    this.savedPath,
    this.olderHere = false,
    this.unlisted = false,
  });
  final String path;
  int size;
  String content;

  /// Its owner has read it, so it has a hash.
  bool ready;
  DateTime? date;
  bool newer;
  FileChangeDto? change;

  /// How it stands with it here, and what goes with that.
  FileStateDto? use;
  int done;
  String? reason;
  String? savedPath;
  bool olderHere;

  /// It is gone, and that has been seen: only what this computer has of it is
  /// left.
  bool unlisted;

  String? get hash => ready ? _hash('$path $content') : null;
  bool get canGet => use == null && !newer && change != FileChangeDto.gone;
}

String _hash(String text) => [
  for (var i = 0; i < 8; i++)
    Object.hash(text, i).toUnsigned(32).toRadixString(16).padLeft(8, '0'),
].join();

class StagedFolder {
  StagedFolder(
    this.share, {
    String? name,
    this.member = 'aa',
    this.person = '',
    String? device,
    this.mine = false,
    this.list = FolderListDto.here,
    this.listFile,
    this.listReason,
    List<StagedFile>? files,
    this.own,
    List<FollowDto>? follows,
    this.newer = false,
    this.first = false,
    this.changedMs = 1700000000000,
  }) : name = name ?? 'Films $share',
       device = device ?? '${member}01',
       files = files ?? [],
       follows = follows ?? [];
  final String share;
  String name;
  String member;

  /// The name of the member. A search finds it too.
  String person;
  String device;
  bool mine;
  FolderListDto list;
  FileStateDto? listFile;
  String? listReason;

  /// None of them are shown if [list] is not here.
  List<StagedFile> files;
  OwnFolderDto? own;
  List<FollowDto> follows;
  bool newer;

  /// It came since the last look at What's new, so none of its files is new.
  bool first;
  int changedMs;

  /// Grows with each [StagedFolders.newList], so an old one is told apart.
  int lists = 1;

  bool get hasList => list == FolderListDto.here || list == FolderListDto.older;
  List<StagedFile> get shown => hasList ? files : const [];
  int get newFiles => first
      ? 1
      : shown.where((file) => file.change != null && !file.unlisted).length;
}

/// A core whose folders are what a test says. It answers every question from
/// [shares] by the rules of `doc/design/folders.md` 11.3 and 11.5, and does no
/// work by itself: a file that is asked for waits until the test goes on.
mixin StagedFolders implements FolderStore {
  final List<StagedFolder> shares = [];

  /// False as after a start, before the folders are listed.
  bool known = true;
  FoldersCanDto can = const FoldersCanDto(
    share: true,
    load: true,
    follow: true,
    watch: true,
  );
  ChosenFolderDto? chosen;

  /// Every call of the app, in words.
  final List<String> calls = [];

  /// What the person has asked for before its owner has read it, by its share
  /// and its path: to save it, or to play it, once for each click.
  final Set<(String, String)> getsLater = {};
  final List<((String, String), Completer<PostedFilm?>)> waited = [];

  /// The next calls fail with these words.
  String? refusal;

  /// No question about a view is answered before [answer] while this is true.
  bool holds = false;
  int? room = 1 << 40;

  /// Folders of this computer that count as shared, and the disk that has to
  /// answer first.
  final Set<String> sharedPaths = {};
  Completer<void>? disk;

  List<FolderViewAskDto> views = const [];
  late final _folders = ValueNotifier(_now());
  final _answers = ValueNotifier<Map<String, FolderAnswerDto>>(const {});

  @override
  ValueListenable<FoldersDto> get folders => _folders;
  @override
  ValueListenable<Map<String, FolderAnswerDto>> get folderAnswers => _answers;

  /// Something happens in the core. The app hears of it at once.
  void change(void Function() happens) {
    happens();
    for (final at in [...getsLater]) {
      final folder = _folder(at.$1);
      if (folder != null && folder.list != FolderListDto.here) continue;
      final file = _file(at.$1, at.$2);
      if (file != null && file.change != FileChangeDto.gone) {
        if (!file.ready) continue;
        if (file.canGet) file.use = FileStateDto.waiting;
      }
      getsLater.remove(at);
    }
    for (final (at, wait) in [...waited]) {
      final row = _at(at);
      if (row != null && row.hashHex == null) continue;
      waited.removeWhere((other) => other.$2 == wait);
      wait.complete(row == null ? null : filmOf(row));
    }
    _folders.value = _now();
    if (!holds) answer();
  }

  /// The file at a place of the newest list.
  FolderFileDto? _at((String, String) at) => shares
      .where((folder) => folder.share == at.$1)
      .expand((folder) => folder.shown.map((file) => _row(folder, file)))
      .where((row) => row.path == at.$2 && row.change != FileChangeDto.gone)
      .firstOrNull;

  /// A newer list of [folder] arrives, with what [happens] to its files.
  void newList(StagedFolder folder, void Function() happens) => change(() {
    folder.lists++;
    happens();
  });

  /// Answers every open view, or late what was [asked] before.
  void answer([List<FolderViewAskDto>? asked]) {
    _answers.value = {
      for (final view in asked ?? views)
        view.key: answerTo(view.question, view.limit),
    };
  }

  FoldersDto _now() => FoldersDto(
    known: known,
    can: can,
    shared: known ? [for (final folder in shares) _shared(folder)] : const [],
    newFiles: known
        ? shares.fold(0, (sum, folder) => sum + folder.newFiles)
        : 0,
    chosen: chosen,
    asked: [
      for (final (share, path) in getsLater)
        FolderSpotDto(share: share, path: path),
    ],
    waited: [
      for (final (share, path) in {for (final wait in waited) wait.$1})
        FolderSpotDto(share: share, path: path),
    ],
  );

  SharedFolderDto _shared(StagedFolder folder) => SharedFolderDto(
    share: folder.share,
    name: folder.name,
    memberIdHex: folder.member,
    deviceHex: folder.device,
    mine: folder.mine,
    files: folder.list == FolderListDto.none
        ? null
        : BigInt.from(folder.files.length),
    bytes: _sum(folder.files),
    changedMs: folder.changedMs,
    list: folder.list,
    listFile: folder.listFile,
    listReason: folder.listReason,
    newFiles: folder.newFiles,
    newer: folder.newer,
    own: folder.own,
    follows: folder.follows,
  );

  static BigInt _sum(Iterable<StagedFile> files) =>
      files.fold(BigInt.zero, (sum, file) => sum + BigInt.from(file.size));

  FolderAnswerDto answerTo(FolderQuestionDto asked, int limit) {
    final among = [
      for (final folder in shares)
        if (asked.share == null || folder.share == asked.share) folder,
    ];
    final below = asked.path.isEmpty ? '' : '${asked.path}/';
    final words = wordsOf(asked.words);
    bool says(StagedFolder folder, String path) =>
        hasWords('${folder.person}\n${folder.name}/$path', words);
    // Everything that fits, before the kind is chosen.
    final fits = [
      for (final folder in among)
        for (final file in folder.shown)
          if (file.path.startsWith(below) &&
              switch (asked.place) {
                FolderPlaceDto.all => file.change != FileChangeDto.gone,
                FolderPlaceDto.whatsNew =>
                  file.change != null && !file.unlisted && !folder.first,
                FolderPlaceDto.here => file.use != null || file.olderHere,
              } &&
              says(folder, file.path) &&
              (!asked.notHere || !_isHere(folder, file)))
            (folder, file),
    ];
    final hits = [
      for (final hit in fits)
        if (asked.kind == null || kindOf(hit.$2.path) == asked.kind) hit,
    ];
    final isFlat =
        words.isNotEmpty ||
        asked.kind != null ||
        asked.notHere ||
        asked.place != FolderPlaceDto.all;
    final rows = [
      for (final hit in hits)
        if (isFlat ||
            asked.share != null &&
                !hit.$2.path.substring(below.length).contains('/'))
          hit,
    ]..sort((a, b) => _compare(asked, a, b));
    final inside = <(StagedFolder, String), List<StagedFile>>{};
    if (!isFlat && asked.share == null) {
      for (final folder in among) {
        inside[(folder, '')] = [];
      }
    }
    if (!isFlat) {
      for (final (folder, file) in hits) {
        final rest = file.path.substring(below.length).split('/');
        if (asked.share == null) {
          inside[(folder, '')]!.add(file);
        } else if (rest.length > 1) {
          inside
              .putIfAbsent((folder, '$below${rest.first}'), () => [])
              .add(file);
        }
      }
    }
    if (asked.place == FolderPlaceDto.whatsNew) {
      for (final folder in among) {
        if (folder.first && says(folder, '')) {
          inside[(folder, '')] = folder.shown;
        }
      }
    }
    return FolderAnswerDto(
      question: asked,
      gone: asked.share != null && among.isEmpty,
      files: hits.length,
      bytes: _sum(hits.map((hit) => hit.$2)),
      canGet: hits.where((hit) => _canGet(hit.$1, hit.$2)).length,
      kinds: [
        for (final kind in FileKindDto.values)
          if (fits.where((hit) => kindOf(hit.$2.path) == kind).length
              case final files && > 0)
            KindCountDto(kind: kind, files: files),
      ],
      folders: [
        for (final MapEntry(key: (folder, path), value: files)
            in asked.share == null
                ? inside.entries.toList()
                : (inside.entries.toList()
                    ..sort((a, b) => _byName(a.key.$2, b.key.$2))))
          _inside(folder, path, files),
      ],
      rows: [for (final (folder, file) in rows.take(limit)) _row(folder, file)],
      missing: [
        for (final folder in among)
          if (folder.list != FolderListDto.here)
            MissingListDto(
              share: folder.share,
              list: folder.list,
              listFile: folder.listFile,
              listReason: folder.listReason,
            ),
      ],
      lists: [
        for (final folder in among)
          if (folder.hasList && folder.own == null)
            ListSeenDto(
              share: folder.share,
              hashHex: _hash('${folder.share} ${folder.lists}'),
            ),
      ],
    );
  }

  bool _isHere(StagedFolder folder, StagedFile file) =>
      folder.own != null ||
      file.use == FileStateDto.saved ||
      file.use == FileStateDto.here;

  int _compare(
    FolderQuestionDto asked,
    (StagedFolder, StagedFile) a,
    (StagedFolder, StagedFile) b,
  ) {
    if (asked.place == FolderPlaceDto.whatsNew && a.$1 != b.$1) {
      return shares.indexOf(a.$1).compareTo(shares.indexOf(b.$1));
    }
    final byName = _byName(a.$2.path, b.$2.path);
    final order = switch (asked.order) {
      FolderOrderDto.name => byName,
      FolderOrderDto.size => a.$2.size.compareTo(b.$2.size),
      FolderOrderDto.date => _date(a.$2).compareTo(_date(b.$2)),
    };
    if (order != 0) return asked.descending ? -order : order;
    return byName != 0
        ? byName
        : shares.indexOf(a.$1).compareTo(shares.indexOf(b.$1));
  }

  /// Files without a date come first.
  static num _date(StagedFile file) =>
      file.date?.millisecondsSinceEpoch ?? double.negativeInfinity;

  /// By the name alone, small and large letters alike and numbers as numbers,
  /// and then by the whole path.
  static int _byName(String a, String b) {
    final pieces = RegExp(r'[0-9]+|[^0-9]');
    List<String> split(String path) => [
      for (final piece in pieces.allMatches(path.split('/').last.toLowerCase()))
        piece[0]!,
    ];
    final (left, right) = (split(a), split(b));
    for (final (i, piece) in left.indexed) {
      if (i == right.length) return 1;
      final numbers = (BigInt.tryParse(piece), BigInt.tryParse(right[i]));
      final order = switch (numbers) {
        (final a?, final b?) => a.compareTo(b),
        _ => piece.compareTo(right[i]),
      };
      if (order != 0) return order;
    }
    return left.length < right.length ? -1 : a.compareTo(b);
  }

  FolderInsideDto _inside(
    StagedFolder folder,
    String path,
    List<StagedFile> files,
  ) => FolderInsideDto(
    share: folder.share,
    path: path,
    files: files.length,
    bytes: _sum(files),
    dateMs: files
        .map((file) => file.date?.millisecondsSinceEpoch)
        .nonNulls
        .fold<int?>(null, (a, b) => a == null || b > a ? b : a),
    here: files.where((file) => _isHere(folder, file)).length,
    newFiles: files.where((file) => file.change != null).length,
    canGet: files.where((file) => _canGet(folder, file)).length,
    first: folder.first,
  );

  bool _canGet(StagedFolder folder, StagedFile file) =>
      can.load && folder.own == null && file.canGet;

  FolderFileDto _row(StagedFolder folder, StagedFile file) => FolderFileDto(
    share: folder.share,
    path: file.path,
    kind: kindOf(file.path),
    size: BigInt.from(file.size),
    hashHex: file.hash,
    dateMs: file.date?.millisecondsSinceEpoch,
    newer: file.newer,
    change: file.change,
    own: folder.own != null,
    olderHere: file.olderHere,
    file: switch (file.use) {
      null => null,
      final state => FileDto(
        key: FileKeyDto(
          chatIdHex: 'c' * 64,
          feature: FeatureDto.folders,
          item: '${folder.share}:${file.path}',
          part_: 0,
        ),
        file: FileRefDto(
          hashHex: file.hash ?? '',
          size: BigInt.from(file.size),
          name: file.path.split('/').last,
        ),
        state: state,
        done: BigInt.from(file.done),
        reason: file.reason,
        savedPath: file.savedPath,
        originalKnown: false,
      ),
    },
  );

  StagedFolder? _folder(String share) =>
      shares.where((folder) => folder.share == share).firstOrNull;

  StagedFile? _file(String share, String path) =>
      _folder(share)?.shown.where((file) => file.path == path).firstOrNull;

  Future<void> _call(String what) async {
    calls.add(what);
    if (refusal case final reason?) throw CoreFailure(reason);
  }

  @override
  void showFolderViews(List<FolderViewAskDto> views) {
    calls.add('show ${views.map((view) => view.key).join(' ')}');
    this.views = views;
    final open = {for (final view in views) view.key};
    _answers.value = {
      for (final MapEntry(:key, :value) in _answers.value.entries)
        if (open.contains(key)) key: value,
    };
    if (!holds) scheduleMicrotask(answer);
  }

  @override
  FileUse? useOf(FolderFileDto row) =>
      row.file == null ? null : fileUse(row.file!, 'general');

  @override
  PostedFilm? filmOf(FolderFileDto row) => switch (row.hashHex) {
    // Named as the real ones are: 48 bytes of the share, and a letter.
    null when row.own => (
      generalChannel.id,
      '$inFolder${row.share.padRight(96, '0')}75${row.path}',
      0,
    ),
    null => null,
    final hash => (generalChannel.id, '$inFolder${row.share}/$hash', 0),
  };

  @override
  Future<PostedFilm?> filmWhenRead(FolderFileDto row) {
    calls.add('wait ${row.share}/${row.path}');
    final wait = Completer<PostedFilm?>();
    change(() => waited.add(((row.share, row.path), wait)));
    return wait.future;
  }

  @override
  void cancelRead(String share, String path) {
    calls.add('cancel $share/$path');
    final over = waited.where((wait) => wait.$1 == (share, path)).toList();
    change(() => over.forEach(waited.remove));
    for (final (_, wait) in over) {
      wait.complete(null);
    }
  }

  @override
  Future<void> getWhenRead(
    String share,
    String path, {
    required bool on,
  }) async {
    await _call('${on ? '' : 'no '}get later $share/$path');
    change(
      () => on ? getsLater.add((share, path)) : getsLater.remove((share, path)),
    );
  }

  @override
  Future<List<FolderPickDto>> pickFiles(FolderQuestionDto question) async {
    await _call('pick ${question.share ?? '*'}/${question.path}');
    final flat = answerTo(question, 1 << 30);
    final shown = {for (final row in flat.rows) (row.share, row.path)};
    final below = question.path.isEmpty ? '' : '${question.path}/';
    return [
      for (final folder in shares)
        for (final file in folder.shown)
          if (_canGet(folder, file) &&
              (shown.contains((folder.share, file.path)) ||
                  flat.folders.any(
                    (inside) =>
                        inside.share == folder.share &&
                        file.path.startsWith(
                          inside.path.isEmpty ? below : '${inside.path}/',
                        ),
                  )))
            FolderPickDto(
              share: folder.share,
              path: file.path,
              size: BigInt.from(file.size),
              hashHex: file.hash,
            ),
    ];
  }

  FolderPickStateDto _check(FolderPickDto pick) {
    final file = _file(pick.share, pick.path);
    if (file == null || file.change == FileChangeDto.gone) {
      return FolderPickStateDto.gone;
    }
    if (file.use != null) return FolderPickStateDto.taken;
    if (!file.ready) return FolderPickStateDto.notReady;
    final same = file.hash == pick.hashHex && file.size == pick.size.toInt();
    return pick.hashHex == null || same
        ? FolderPickStateDto.good
        : FolderPickStateDto.changed;
  }

  @override
  Future<List<FolderPickStateDto>> checkPicks(List<FolderPickDto> picks) async {
    await _call('check ${picks.length}');
    return picks.map(_check).toList();
  }

  @override
  Future<List<FolderPickStateDto>> getFiles(List<FolderPickDto> picks) async {
    await _call('get ${picks.map((pick) => pick.path).join(' ')}');
    final states = picks.map(_check).toList();
    change(() {
      for (final (i, pick) in picks.indexed) {
        if (states[i] != FolderPickStateDto.good) continue;
        _file(pick.share, pick.path)!.use = FileStateDto.waiting;
      }
    });
    return states;
  }

  @override
  Future<void> followFolder(
    String share,
    String path, {
    required bool onlyLater,
  }) async {
    await _call('follow $share/$path ${onlyLater ? 'later' : 'all'}');
    change(() {
      final folder = _folder(share)!;
      folder.follows = [
        ...folder.follows,
        FollowDto(
          path: path,
          onlyLater: onlyLater,
          target: '/home/ada/Downloads/Lalia/${folder.name}',
          targetGone: false,
          saved: 0,
          open: 0,
        ),
      ];
    });
  }

  @override
  Future<void> stopFollow(String share, String path) async {
    await _call('stop following $share/$path');
    change(() {
      final folder = _folder(share)!;
      folder.follows = [
        for (final follow in folder.follows)
          if (follow.path != path) follow,
      ];
    });
  }

  @override
  Future<void> markSeen(List<ListSeenDto> lists) async {
    await _call('seen ${lists.map((list) => list.share).join(' ')}');
    final now = [
      for (final folder in shares)
        if (lists.any(
          (list) =>
              list.share == folder.share &&
              list.hashHex == _hash('${folder.share} ${folder.lists}'),
        ))
          folder,
    ];
    change(() {
      for (final folder in now) {
        folder
          ..first = false
          ..files.removeWhere(
            (file) =>
                file.change == FileChangeDto.gone &&
                file.use == null &&
                !file.olderHere,
          );
        for (final file in folder.files) {
          if (file.change == FileChangeDto.gone) {
            file.unlisted = true;
          } else {
            file.change = null;
          }
        }
      }
    });
  }

  @override
  Future<int?> folderRoom() async {
    await _call('room');
    return room;
  }

  @override
  Future<void> chooseFolder(String path) => _call('choose $path');
  @override
  Future<void> cancelChoice() async {
    await _call('cancel the choice');
    change(() => chosen = null);
  }

  @override
  Future<void> shareFolder() => _call('share');
  @override
  Future<void> lookAgain(String share) => _call('look $share');
  @override
  Future<void> stopFolder(String share) async {
    await _call('stop $share');
    change(() => shares.removeWhere((folder) => folder.share == share));
  }

  @override
  Future<bool> isShared(String path) async {
    calls.add('is shared');
    await disk?.future;
    return sharedPaths.contains(path);
  }
}

/// As the core tells it, by the ending.
FileKindDto kindOf(String path) => switch (path.split('.').last.toLowerCase()) {
  'mkv' || 'mp4' || 'webm' || 'mov' || 'avi' => FileKindDto.film,
  'mp3' || 'flac' || 'ogg' || 'opus' || 'm4a' || 'wav' => FileKindDto.music,
  'jpg' || 'jpeg' || 'png' || 'webp' || 'gif' => FileKindDto.picture,
  'pdf' || 'txt' || 'md' || 'epub' || 'docx' || 'odt' => FileKindDto.document,
  _ => FileKindDto.other,
};
