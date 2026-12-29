part of 'model.dart';

/// The keys of the panes with shared folders all begin so. The rest is one of
/// the three views, or a shared folder and the path inside it. The states are
/// in `doc/design/folders.md`, section 12.
const _files = 'files';
const newFilesPane = '$_files:new';
const allFilesPane = '$_files:all';
const filesHerePane = '$_files:here';

/// What the palette finds. No pane shows it.
const _foundFiles = '$_files:found';

/// So many of them stand in the palette. The rest is in [allFilesPane].
const _foundLimit = 5;

/// So many rows more each time the reader comes near the end.
const filesPage = 500;

String folderPane(String share, [String path = '']) =>
    path.isEmpty ? '$_files:$share' : '$_files:$share/$path';

/// A file or folder in a shared folder.
typedef FileSpot = ({String share, String path});

bool isFilesPane(String key) => key.startsWith('$_files:');

/// The folder of a pane, or null for a view of all folders and for a chat.
FileSpot? folderAt(String key) {
  if (!isFilesPane(key) ||
      const {
        newFilesPane,
        allFilesPane,
        filesHerePane,
        _foundFiles,
      }.contains(key)) {
    return null;
  }
  final rest = key.substring(_files.length + 1), slash = rest.indexOf('/');
  return slash < 0
      ? (share: rest, path: '')
      : (share: rest.substring(0, slash), path: rest.substring(slash + 1));
}

/// The key under which a pane is saved. A saved one has a limit.
String _savedPane(String key) => key.length <= 255
    ? key
    : switch (folderAt(key)) {
        final at? => folderPane(at.share),
        null => key,
      };

String fileCount(int n, String one, [String? many]) {
  final digits = '$n'.replaceAllMapped(RegExp(r'\B(?=(\d{3})+$)'), (_) => ',');
  return '$digits ${n == 1 ? one : many ?? '${one}s'}';
}

/// One line of a view: a folder or a file.
class FilesEntry {
  const FilesEntry.folder(FolderInsideDto this.folder) : file = null;
  const FilesEntry.file(FolderFileDto this.file) : folder = null;
  final FolderInsideDto? folder;
  final FolderFileDto? file;

  String get share => folder?.share ?? file!.share;
  String get path => folder?.path ?? file!.path;
  FileSpot get spot => (share: share, path: path);

  /// A folder and a file can follow each other under one name.
  bool isAt(FilesFrame? frame) =>
      frame != null && frame.isFolder == (folder != null) && frame.spot == spot;
}

typedef FilesFrame = ({FileSpot spot, bool isFolder});

/// What a pane adds to its answer from the core.
class FilesView {
  const FilesView({
    this.words = '',
    this.kind,
    this.notHere = false,
    this.order = FolderOrderDto.name,
    this.descending = false,
    this.limit = filesPage,
    this.answer,
    this.frame,
    this.isDetailed = false,
    this.isTyping = false,
    this.tickedLast,
    this.shows = 0,
    FileSpot? seeks,
    int? jump,
  }) : _seeks = seeks,
       _jump = jump;

  final String words;
  final FileKindDto? kind;
  final bool notHere;
  final FolderOrderDto order;
  final bool descending;
  final int limit;

  /// It can belong to an older question. Then its rows stay until the next.
  final FolderAnswerDto? answer;

  /// The line that the keys mean.
  final FilesFrame? frame;

  /// The file with the frame shows its details.
  final bool isDetailed;

  /// The keyboard is in the search field.
  final bool isTyping;

  /// Where a tick with Shift begins.
  final FileSpot? tickedLast;

  /// Rises when the line with the frame shall come on the screen, also if it
  /// had the frame before.
  final int shows;

  /// Gets the frame as soon as it is among the lines.
  final FileSpot? _seeks;

  /// A jump starts a new subscription. Keep it for later pages and updates.
  /// Pane keys all start with "files:", so these names cannot overlap.
  final int? _jump;
  String _requestKey(String pane) => _jump == null ? pane : 'jump:$_jump';

  bool get isFiltered => words.trim().isNotEmpty || kind != null || notHere;

  FilesView _with({
    String? words,
    (FileKindDto?,)? kind,
    bool? notHere,
    FolderOrderDto? order,
    bool? descending,
    int? limit,
    FolderAnswerDto? answer,
    (FilesFrame?,)? frame,
    bool? isDetailed,
    bool? isTyping,
    FileSpot? tickedLast,
    bool show = false,
    (FileSpot?,)? seeks,
    int? jump,
  }) => FilesView(
    words: words ?? this.words,
    kind: kind == null ? this.kind : kind.$1,
    notHere: notHere ?? this.notHere,
    order: order ?? this.order,
    descending: descending ?? this.descending,
    limit: limit ?? this.limit,
    answer: answer ?? this.answer,
    frame: frame == null ? this.frame : frame.$1,
    isDetailed: isDetailed ?? this.isDetailed,
    isTyping: isTyping ?? this.isTyping,
    tickedLast: tickedLast ?? this.tickedLast,
    shows: show ? shows + 1 : shows,
    seeks: seeks == null ? _seeks : seeks.$1,
    jump: jump ?? _jump,
  );

  Map<String, Object?> toJson() => {
    'words': words,
    'kind': ?kind?.name,
    'notHere': notHere,
    'order': order.name,
    'descending': descending,
    'limit': limit,
    'rows': ?answer?.rows.length,
    'frame': ?frame?.spot.path,
    'details': isDetailed,
    'typing': isTyping,
  };
}

/// Everything of the shared folders that is on the screen. It is never changed
/// in place.
class FilesUi {
  const FilesUi({
    this.isOn = false,
    this.told = noFolders,
    this.isFolded = false,
    this.views = const {},
    this.last = const {},
    this.ticks = const {},
    Set<FileSpot> waits = const {},
    this.isRest = false,
    this.lost = 0,
    this.problem,
    this.isGetting = false,
    int checks = 0,
    int jumps = 0,
    List<FolderViewAskDto> asked = const [],
  }) : _waits = waits,
       _checks = checks,
       _jumps = jumps,
       _asked = asked;

  /// This core has shared folders.
  final bool isOn;
  final FoldersDto told;
  final bool isFolded;

  /// By the key of the pane.
  final Map<String, FilesView> views;

  /// Every folder as it was told last, also one that is gone.
  final Map<String, SharedFolderDto> last;

  /// They belong to all views together.
  final Map<FileSpot, FolderPickDto> ticks;

  /// The ticked files that their owner has still to read.
  final Set<FileSpot> _waits;

  /// The ticks are what a click on Get has left.
  final bool isRest;

  /// So many ticks went because their file changed or went.
  final int lost;
  final String? problem;
  final bool isGetting;

  /// There is something ticked, or to say about it.
  bool get hasBar => ticks.isNotEmpty || lost > 0 || problem != null;

  /// 1 while the core looks at the ticks, and 2 if it has to do so again.
  final int _checks;

  /// Across all panes, including ones that have since been closed.
  final int _jumps;
  final List<FolderViewAskDto> _asked;

  FoldersCanDto get can => told.can;

  int get notReady => _waits.length;

  BigInt get tickedBytes =>
      ticks.values.fold(BigInt.zero, (sum, pick) => sum + pick.size);

  SharedFolderDto? folder(String share) =>
      told.shared.where((folder) => folder.share == share).firstOrNull;

  /// Whether I get this file as soon as its owner has read it.
  bool isAskedFor(FolderFileDto row) =>
      told.asked.contains(FolderSpotDto(share: row.share, path: row.path));

  /// The same, or I want to play it then.
  bool isWaitedFor(FolderFileDto row) =>
      isAskedFor(row) ||
      told.waited.contains(FolderSpotDto(share: row.share, path: row.path));

  /// The follow that brings what is in this folder, also from further above.
  FollowDto? followOf(FileSpot at) => folder(at.share)?.follows
      .where(
        (follow) =>
            follow.path.isEmpty ||
            follow.path == at.path ||
            at.path.startsWith('${follow.path}/'),
      )
      .firstOrNull;

  FilesUi _with({
    bool? isOn,
    FoldersDto? told,
    bool? isFolded,
    Map<String, FilesView>? views,
    Map<String, SharedFolderDto>? last,
    Map<FileSpot, FolderPickDto>? ticks,
    Set<FileSpot>? waits,
    bool? isRest,
    int? lost,
    (String?,)? problem,
    bool? isGetting,
    int? checks,
    int? jumps,
    List<FolderViewAskDto>? asked,
  }) => FilesUi(
    isOn: isOn ?? this.isOn,
    told: told ?? this.told,
    isFolded: isFolded ?? this.isFolded,
    views: views ?? this.views,
    last: last ?? this.last,
    ticks: ticks ?? this.ticks,
    waits: waits ?? _waits,
    isRest: isRest ?? this.isRest,
    lost: lost ?? this.lost,
    problem: problem == null ? this.problem : problem.$1,
    isGetting: isGetting ?? this.isGetting,
    checks: checks ?? _checks,
    jumps: jumps ?? _jumps,
    asked: asked ?? _asked,
  );

  Map<String, Object?> toJson() => {
    'known': told.known,
    'shares': [for (final folder in told.shared) folder.share],
    'folded': isFolded,
    'views': {
      for (final MapEntry(:key, :value) in views.entries) key: value.toJson(),
    },
    'ticks': [for (final spot in ticks.keys) '${spot.share}/${spot.path}'],
    'waits': _waits.length,
    'rest': isRest,
    'lost': lost,
    'problem': ?problem,
    'getting': isGetting,
  };
}

/// Whether this file can be ticked. Without a hash it is not ready yet.
bool canTickFile(FoldersCanDto can, FolderFileDto row) =>
    can.load &&
    !row.own &&
    !row.newer &&
    row.change != FileChangeDto.gone &&
    row.file == null;

FolderPickDto _pickOf(FolderFileDto row) => FolderPickDto(
  share: row.share,
  path: row.path,
  size: row.size,
  hashHex: row.hashHex,
);

/// Follow a folder, or stop that.
class FollowDialog extends Dialog {
  const FollowDialog(
    this.at, {
    this.onlyLater = false,
    this.isSent = false,
    this.problem,
    this.files,
    this.bytes,
    this.room,
  });
  final FileSpot at;
  final bool onlyLater;
  final bool isSent;
  final String? problem;

  /// What "Everything" would load now. Null until the core has said it.
  final int? files;
  final BigInt? bytes;

  /// Null also if the disk does not say.
  final int? room;

  FollowDialog _next({
    bool? onlyLater,
    bool? isSent,
    (String?,)? problem,
    int? files,
    BigInt? bytes,
    int? room,
  }) => FollowDialog(
    at,
    onlyLater: onlyLater ?? this.onlyLater,
    isSent: isSent ?? this.isSent,
    problem: problem == null ? this.problem : problem.$1,
    files: files ?? this.files,
    bytes: bytes ?? this.bytes,
    room: room ?? this.room,
  );

  @override
  Map<String, Object?> toJson() => {
    'dialog': 'follow',
    'share': at.share,
    'path': at.path,
    'later': onlyLater,
    'sent': isSent,
    'problem': ?problem,
  };
}

/// Chooses a folder of this computer, and shows what of it would be shared.
class ShareFolderDialog extends Dialog {
  const ShareFolderDialog({this.path = '', this.isSent = false, this.problem});
  final String path;
  final bool isSent;
  final String? problem;

  @override
  Object get form => ShareFolderDialog;
  @override
  bool holds(UiState s) => path.isNotEmpty;

  @override
  Map<String, Object?> toJson() => {
    'dialog': 'share-folder',
    'path': path,
    'sent': isSent,
    'problem': ?problem,
  };
}

/// Asks before a folder disappears for everybody.
class StopFolderDialog extends Dialog {
  const StopFolderDialog(this.share, {this.isSent = false, this.problem});
  final String share;
  final bool isSent;
  final String? problem;

  @override
  Map<String, Object?> toJson() => {
    'dialog': 'stop-folder',
    'share': share,
    'sent': isSent,
    'problem': ?problem,
  };
}

/// Asks the core about shared folders. What comes of it is an event again.
class CallFolders extends Effect {
  const CallFolders(this.call, this.failed);
  final Future<UiEvent?> Function(FolderStore core) call;
  final UiEvent? Function(String why) failed;
}

sealed class FilesEvent extends UiEvent {
  const FilesEvent();
  const factory FilesEvent.failed(String why) = _FilesFailed;
}

class FoldersTold extends FilesEvent {
  const FoldersTold(this.told);
  final FoldersDto told;
}

class FoldersAnswered extends FilesEvent {
  const FoldersAnswered(this.answers);
  final Map<String, FolderAnswerDto> answers;
}

/// Shows a view or a folder. [from] is the pane where it was clicked.
class OpenFiles extends FilesEvent {
  const OpenFiles(
    this.key, {
    this.beside = false,
    this.from,
    this.words,
    this.path,
  });

  /// Shows the folder of this file, and the file in it.
  OpenFiles.at(FileSpot at, {bool beside = false})
    : this(
        folderPane(
          at.share,
          at.path.contains('/')
              ? at.path.substring(0, at.path.lastIndexOf('/'))
              : '',
        ),
        beside: beside,
        path: at.path,
      );
  final String key;
  final bool beside;
  final String? from;
  final String? words;
  final String? path;
}

class FoldFiles extends FilesEvent {
  const FoldFiles();
}

class FilterFiles extends FilesEvent {
  const FilterFiles(this.key, {this.words, this.kind, this.notHere});
  final String key;
  final String? words;
  final (FileKindDto?,)? kind;
  final bool? notHere;
}

/// The same order again turns it round.
class OrderFiles extends FilesEvent {
  const OrderFiles(this.key, this.order);
  final String key;
  final FolderOrderDto order;
}

/// The reader has come near the end.
class MoreFiles extends FilesEvent {
  const MoreFiles(this.key);
  final String key;
}

/// The keyboard goes to the search field, or back to the list.
class TypeInFiles extends FilesEvent {
  const TypeInFiles(this.key, {required this.on});
  final String key;
  final bool on;
}

/// So many lines down, or up.
class MoveFrame extends FilesEvent {
  const MoveFrame(this.key, this.by, {this.ticks = false});
  final String key;
  final int by;
  final bool ticks;
}

/// Opens a folder, or the details of a file. Those that are open close.
class OpenEntry extends FilesEvent {
  const OpenEntry(this.key, this.entry, {this.beside = false});
  final String key;
  final FilesEntry entry;
  final bool beside;
}

class CloseDetails extends FilesEvent {
  const CloseDetails(this.key);
  final String key;
}

/// Ticks a line or takes its tick away. With [range] all from the last one on.
class TickEntry extends FilesEvent {
  const TickEntry(this.key, this.entry, {this.range = false});
  final String key;
  final FilesEntry entry;
  final bool range;
}

/// Ticks all that fits the question, or only what is in [share].
class TickAll extends FilesEvent {
  const TickAll(this.key, {this.share});
  final String key;
  final String? share;
}

class ClearTicks extends FilesEvent {
  const ClearTicks();
}

class GetTicked extends FilesEvent {
  const GetTicked();
}

class GetFile extends FilesEvent {
  const GetFile(this.row);
  final FolderFileDto row;
}

/// Get a file as soon as its owner has read it, or not any more.
class GetLater extends FilesEvent {
  const GetLater(this.row, {this.on = true});
  final FolderFileDto row;
  final bool on;
}

/// Everything in this folder that is not here.
class GetFolder extends FilesEvent {
  const GetFolder(this.key);
  final String key;
}

class MarkSeen extends FilesEvent {
  const MarkSeen(this.key);
  final String key;
}

class _Picked extends FilesEvent {
  const _Picked(this.key, this.question, this.picks);
  final String key;
  final FolderQuestionDto question;
  final List<FolderPickDto> picks;
}

class _Checked extends FilesEvent {
  const _Checked(
    this.picks,
    this.states, {
    this.isGot = false,
    this.isTicked = false,
  });
  final List<FolderPickDto> picks;
  final List<FolderPickStateDto> states;

  /// The good ones among them come now.
  final bool isGot;

  /// "Get them" in the bar asked for these.
  final bool isTicked;
}

class _FilesFailed extends FilesEvent {
  const _FilesFailed(this.why, {this.checked = false, this.isTicked = false});
  final String? why;
  final bool checked, isTicked;
}

class OpenFollow extends FilesEvent {
  const OpenFollow(this.at);
  final FileSpot at;
}

class ChooseFollow extends FilesEvent {
  const ChooseFollow({required this.onlyLater});
  final bool onlyLater;
}

class _FollowSize extends FilesEvent {
  const _FollowSize(this.at, this.picks, this.room);
  final FileSpot at;
  final List<FolderPickDto> picks;
  final int? room;
}

/// Follows the folder of the dialog, or stops that if it is followed.
class ConfirmFollow extends FilesEvent {
  const ConfirmFollow();
}

class OpenShareFolder extends FilesEvent {
  const OpenShareFolder();
}

class ShareFolderPath extends FilesEvent {
  const ShareFolderPath(this.path);
  final String path;
}

/// Looks through the folder that was typed, or shares the one looked through.
class ConfirmShareFolder extends FilesEvent {
  const ConfirmShareFolder();
}

/// Another folder is chosen, or none.
class CancelShareFolder extends FilesEvent {
  const CancelShareFolder({this.another = false});
  final bool another;
}

class LookAgain extends FilesEvent {
  const LookAgain(this.share);
  final String share;
}

class OpenStopFolder extends FilesEvent {
  const OpenStopFolder(this.share);
  final String share;
}

class ConfirmStopFolder extends FilesEvent {
  const ConfirmStopFolder();
}

/// The core has answered what a dialog had sent. [why] says why not.
class _DialogDone extends FilesEvent {
  const _DialogDone(this.subject, [this.why]);
  final (String, Object)? subject;
  final String? why;
}

extension FilesOnScreen on UiState {
  PanePage? _filesPage(String key) {
    if (!files.isOn) return null;
    if (folderAt(key) case final at?) {
      final folder = files.folder(at.share);
      final shown = folder ?? files.last[at.share];
      if (shown == null || folder == null && !files.views.containsKey(key)) {
        return null;
      }
      return (name: filesName(at), kind: 'Folder', stays: folder != null);
    }
    final name = switch (key) {
      newFilesPane => "What's new",
      allFilesPane => 'All files',
      filesHerePane => 'On this computer',
      _ => null,
    };
    return name == null ? null : (name: name, kind: 'Files', stays: true);
  }

  String folderOwner(SharedFolderDto folder) =>
      folder.mine ? 'You' : memberName(folder.deviceHex);

  /// What the folder at [at] is called.
  String filesName(FileSpot at) => at.path.isEmpty
      ? (files.folder(at.share) ?? files.last[at.share])?.name ?? 'this folder'
      : at.path.split('/').last;

  /// All views and shared folders with their names, for the picker.
  List<(String, String, String)> get filesPlaces => [
    (newFilesPane, "What's new", 'Files'),
    (allFilesPane, 'All files', 'Files'),
    (filesHerePane, 'On this computer', 'Files'),
    for (final folder in files.told.shared)
      (
        folderPane(folder.share),
        folder.name,
        folder.mine ? 'Shared by you' : 'Files from ${folderOwner(folder)}',
      ),
  ];

  /// What the palette asks the shared folders. Null if it does not.
  FilesView? get _findsFiles => switch (dialog) {
    PickerDialog(
      :final query,
      chat: null,
      filter: PickerFilter.all || PickerFilter.files,
    )
        when files.isOn && coreStopped == null && query.trim().isNotEmpty =>
      FilesView(
        words: query,
        order: FolderOrderDto.date,
        descending: true,
        limit: _foundLimit,
        answer: files.views[_foundFiles]?.answer,
      ),
    _ => null,
  };

  /// The files of shared folders that the palette has found. Until the answer
  /// is there, those of the question before that fit this one too.
  ({FolderAnswerDto? answer, List<FolderFileDto> rows})? get foundFiles {
    final view = _findsFiles, last = view?.answer;
    if (view == null) return null;
    if (last == null || last.question == filesQuestion(_foundFiles)) {
      return (answer: last, rows: last?.rows ?? const []);
    }
    final words = wordsOf(view.words);
    return (
      answer: null,
      rows: [
        for (final row in last.rows)
          if (hasWords(whereIsFile(row), words)) row,
      ],
    );
  }

  /// Everything of a file in a shared folder that a search looks at.
  String whereIsFile(FolderFileDto row) {
    final folder = files.folder(row.share);
    final owner = folder == null ? '' : folderOwner(folder);
    return '$owner · ${folder?.name}/${row.path}';
  }

  FolderQuestionDto filesQuestion(String key) {
    final at = folderAt(key), view = files.views[key] ?? const FilesView();
    return FolderQuestionDto(
      place: switch (key) {
        newFilesPane => FolderPlaceDto.whatsNew,
        filesHerePane => FolderPlaceDto.here,
        _ => FolderPlaceDto.all,
      },
      share: at?.share,
      path: at?.path ?? '',
      words: view.words.trim(),
      kind: view.kind,
      notHere: view.notHere,
      order: view.order,
      descending: view.descending,
    );
  }

  /// The lines of a view, from the top.
  List<FilesEntry> filesEntries(String key) =>
      _entriesOf(key, files.views[key]?.answer);

  List<FilesEntry> _entriesOf(String key, FolderAnswerDto? answer) {
    if (answer == null) return const [];
    final entries = [
      for (final folder in answer.folders) FilesEntry.folder(folder),
      for (final row in answer.rows) FilesEntry.file(row),
    ];
    if (key != newFilesPane) return entries;
    // What's new stands by folder.
    final places = <String, List<FilesEntry>>{
      for (final folder in files.told.shared) folder.share: [],
    };
    for (final entry in entries) {
      (places[entry.share] ??= []).add(entry);
    }
    return [for (final entries in places.values) ...entries];
  }

  /// The file whose details are open.
  FolderFileDto? filesDetails(String key) {
    final view = files.views[key];
    if (view == null || !view.isDetailed) return null;
    return filesEntries(
      key,
    ).where((entry) => entry.isAt(view.frame)).firstOrNull?.file;
  }

  /// Whether a line is ticked. Null for a folder with only some of its files.
  bool? isTicked(FilesEntry entry) {
    final folder = entry.folder;
    if (folder == null) return files.ticks.containsKey(entry.spot);
    final below = folder.path.isEmpty ? '' : '${folder.path}/';
    final n = files.ticks.keys
        .where(
          (spot) => spot.share == folder.share && spot.path.startsWith(below),
        )
        .length;
    return n == 0
        ? false
        : n >= folder.canGet
        ? true
        : null;
  }

  bool canTick(FilesEntry entry) => switch (entry.folder) {
    final folder? => files.can.load && folder.canGet > 0,
    null => canTickFile(files.can, entry.file!),
  };

  void _view(String key, FilesView view) =>
      files = files._with(views: {...files.views, key: view});

  void _ticks(Map<FileSpot, FolderPickDto> ticks) => files = files._with(
    ticks: ticks,
    // What the core has said of a file counts more than how it was ticked.
    waits: {
      for (final MapEntry(key: spot, value: pick) in ticks.entries)
        if (files.ticks.containsKey(spot)
            ? files._waits.contains(spot)
            : pick.hashHex == null)
          spot,
    },
    isRest: false,
    lost: 0,
    problem: (null,),
  );

  void _callFolders(
    List<Effect> effects,
    Future<UiEvent?> Function(FolderStore core) call, {
    UiEvent? Function(String why) failed = _FilesFailed.new,
  }) {
    if (coreStopped == null) effects.add(CallFolders(call, failed));
  }

  /// Ticks what the core names for [question], or takes these ticks away.
  void _tickAll(List<Effect> effects, String key, FolderQuestionDto question) {
    final asked = filesQuestion(key);
    _callFolders(
      effects,
      (core) async => _Picked(key, asked, await core.pickFiles(question)),
    );
  }

  void _filesEvent(FilesEvent event, List<Effect> effects) {
    switch (event) {
      case FoldersTold(:final told):
        files = files._with(
          isOn: true,
          told: told,
          last: {
            ...files.last,
            for (final folder in told.shared) folder.share: folder,
          },
        );
        _checkTicks(effects);
      case FoldersAnswered(:final answers):
        var isNew = false;
        for (final MapEntry(:key, value: view) in files.views.entries) {
          final value = answers[view._requestKey(key)];
          if (value == null ||
              identical(view.answer, value) ||
              value.question != filesQuestion(key)) {
            continue;
          }
          _answered(key, view, value);
          isNew = true;
        }
        if (isNew) _checkTicks(effects);
      case OpenFiles(
        :final key,
        :final beside,
        :final from,
        :final words,
        :final path,
      ):
        if (page(key) == null || dialog != null && dialog is! PickerDialog) {
          return;
        }
        final fromPicker = dialog is PickerDialog;
        dialog = null;
        if (from != null) _focus(this, from);
        _select(this, key, beside: beside);
        if (!isOpen(key)) return;
        if (words != null) {
          final old = files.views[key] ?? const FilesView();
          _view(
            key,
            fromPicker
                ? old._with(words: words, kind: (null,), notHere: false)
                : old._with(words: words),
          );
        }
        if (path != null) {
          final old = files.views[key] ?? const FilesView();
          // The picker can be ahead of even an open folder. Ask under a
          // fresh name so the core answers even if the rows are unchanged.
          final jump = files._jumps + 1;
          // What was looked for there could hide the file.
          final view = old._with(
            words: '',
            kind: (null,),
            notHere: false,
            frame: (null,),
            isDetailed: false,
            isTyping: false,
            seeks: ((share: folderAt(key)!.share, path: path),),
            jump: jump,
          );
          files = files._with(jumps: jump, views: {...files.views, key: view});
        }
      case FoldFiles():
        files = files._with(isFolded: !files.isFolded);
      case FilterFiles(:final key, :final words, :final kind, :final notHere):
        if (files.views[key] case final view?) {
          final next = view._with(words: words, kind: kind, notHere: notHere);
          // The same again would only take back what is loaded.
          if ((next.words, next.kind, next.notHere) !=
              (view.words, view.kind, view.notHere)) {
            _view(key, next._with(limit: filesPage));
          }
        }
      case OrderFiles(:final key, :final order):
        if (files.views[key] case final view?) {
          _view(
            key,
            view._with(
              order: order,
              // The newest and the largest are looked for first.
              descending: view.order == order
                  ? !view.descending
                  : order != FolderOrderDto.name,
            ),
          );
        }
      case MoreFiles(:final key):
        final view = files.views[key], answer = view?.answer;
        if (answer == null ||
            answer.rows.length < view!.limit ||
            answer.question != filesQuestion(key)) {
          return;
        }
        _view(key, view._with(limit: view.limit + filesPage));
      case TypeInFiles(:final key, :final on):
        if (files.views[key] case final view? when view.isTyping != on) {
          _view(key, view._with(isTyping: on));
        }
      case MoveFrame(:final key, :final by, :final ticks):
        final view = files.views[key], entries = filesEntries(key);
        if (view == null || entries.isEmpty) return;
        final at = entries.indexWhere((entry) => entry.isAt(view.frame));
        // Without a frame, from before the first line or after the last.
        final from = at < 0 && by < 0 ? entries.length : at;
        final to = (from + by).clamp(0, entries.length - 1);
        final entry = entries[to];
        _view(
          key,
          view._with(
            frame: ((spot: entry.spot, isFolder: entry.folder != null),),
            // Even the same line may have scrolled out of sight.
            show: true,
            isDetailed: view.isDetailed && entry.file != null,
            tickedLast: ticks && view.tickedLast == null && at >= 0
                ? entries[at].spot
                : null,
          ),
        );
        if (ticks) _tickTo(key, entry);
      case OpenEntry(:final key, :final entry, :final beside):
        _filesEvent(TypeInFiles(key, on: false), effects);
        if (entry.folder case final folder?) {
          return _filesEvent(
            OpenFiles(
              folderPane(folder.share, folder.path),
              from: key,
              beside: beside,
            ),
            effects,
          );
        }
        final view = files.views[key];
        if (view == null) return;
        final same = entry.isAt(view.frame);
        _view(
          key,
          view._with(
            frame: ((spot: entry.spot, isFolder: false),),
            show: !same,
            isDetailed: !(view.isDetailed && same),
          ),
        );
      case CloseDetails(:final key):
        if (files.views[key] case final view?) {
          _view(key, view._with(isDetailed: false));
        }
      case TickEntry(:final key, :final entry, :final range):
        _filesEvent(TypeInFiles(key, on: false), effects);
        final view = files.views[key];
        if (view == null || files.isGetting || !canTick(entry)) return;
        final same = entry.isAt(view.frame);
        _view(
          key,
          view._with(
            frame: ((spot: entry.spot, isFolder: entry.folder != null),),
            show: !same,
            isDetailed: view.isDetailed && same,
          ),
        );
        if (entry.folder case final folder?) {
          return _tickAll(effects, key, _everythingIn(folder));
        }
        if (range && view.tickedLast != null) return _tickTo(key, entry);
        final ticks = {...files.ticks};
        if (ticks.remove(entry.spot) == null) {
          ticks[entry.spot] = _pickOf(entry.file!);
        }
        _ticks(ticks);
        _view(key, files.views[key]!._with(tickedLast: entry.spot));
      case TickAll(:final key, :final share):
        if (files.isGetting || !files.can.load) return;
        final asked = filesQuestion(key);
        _tickAll(
          effects,
          key,
          share == null
              ? asked
              : FolderQuestionDto(
                  place: asked.place,
                  share: share,
                  path: '',
                  words: asked.words,
                  kind: asked.kind,
                  notHere: asked.notHere,
                  order: asked.order,
                  descending: asked.descending,
                ),
        );
      case _Picked(:final key, :final question, :final picks):
        if (files.isGetting ||
            picks.isEmpty ||
            !files.views.containsKey(key) ||
            question != filesQuestion(key)) {
          return;
        }
        final chosen = {
          for (final pick in picks) (share: pick.share, path: pick.path): pick,
        };
        final ticks = {...files.ticks};
        chosen.keys.every(ticks.containsKey)
            ? chosen.keys.forEach(ticks.remove)
            : ticks.addAll(chosen);
        _ticks(ticks);
      case ClearTicks():
        if (!files.isGetting) _ticks(const {});
      case GetTicked():
        if (files.isGetting || files.ticks.isEmpty || coreStopped != null) {
          return;
        }
        final picks = [...files.ticks.values];
        files = files._with(isGetting: true, lost: 0, problem: (null,));
        _get(effects, (_) async => picks, isTicked: true);
      case GetFile(:final row):
        if (canTickFile(files.can, row) && row.hashHex != null) {
          _get(effects, (_) async => [_pickOf(row)]);
        }
      case GetLater(:final row, :final on):
        if (on != files.isAskedFor(row) &&
            (!on || canTickFile(files.can, row) && row.hashHex == null)) {
          _callFolders(effects, (core) async {
            await core.getWhenRead(row.share, row.path, on: on);
            return null;
          });
        }
      case GetFolder(:final key):
        if (folderAt(key) case final at?) {
          _get(effects, (core) => core.pickFiles(_everythingAt(at)));
        }
      case _Checked():
        _checked(effects, event);
      case _FilesFailed(:final why, :final checked, :final isTicked):
        files = files._with(
          problem: why == null ? null : (why,),
          isGetting: isTicked ? false : null,
          checks: checked ? 0 : null,
        );
      case MarkSeen(:final key):
        final answer = files.views[key]?.answer;
        if (answer == null) return;
        _callFolders(effects, (core) async {
          await core.markSeen(answer.lists);
          return null;
        });
      case OpenFollow(:final at):
        if (dialog != null || !files.can.follow) return;
        dialog = FollowDialog(at);
        if (files.followOf(at) != null) return;
        _callFolders(
          effects,
          (core) async => _FollowSize(
            at,
            await core.pickFiles(_everythingAt(at)),
            await core.folderRoom(),
          ),
          failed: (why) => _DialogDone(_subject(FollowDialog(at)), why),
        );
      case ChooseFollow(:final onlyLater):
        if (dialog case final FollowDialog d when !d.isSent) {
          dialog = d._next(onlyLater: onlyLater);
        }
      case _FollowSize(:final at, :final picks, :final room):
        if (dialog case final FollowDialog d when d.at == at) {
          dialog = d._next(
            files: picks.length,
            bytes: picks.fold<BigInt>(BigInt.zero, (sum, p) => sum + p.size),
            room: room,
          );
        }
      case ConfirmFollow():
        final d = dialog;
        if (d is! FollowDialog || d.isSent || coreStopped != null) return;
        if (files.folder(d.at.share) == null) return;
        final follow = files.followOf(d.at);
        dialog = d._next(isSent: true, problem: (null,));
        _ask(effects, d, (core) async {
          follow == null
              ? await core.followFolder(
                  d.at.share,
                  d.at.path,
                  onlyLater: d.onlyLater,
                )
              : await core.stopFollow(d.at.share, follow.path);
        });
      case OpenShareFolder():
        if (dialog != null &&
                dialog is! PickerDialog &&
                dialog is! NewChannelDialog ||
            !files.can.share) {
          return;
        }
        drawerOpen = false;
        dialog = const ShareFolderDialog();
      case ShareFolderPath(:final path):
        if (dialog case ShareFolderDialog(isSent: false)) {
          dialog = ShareFolderDialog(path: path);
        }
      case ConfirmShareFolder():
        final d = dialog, chosen = files.told.chosen;
        if (d is! ShareFolderDialog || d.isSent || coreStopped != null) return;
        if (chosen == null
            ? pathProblem(d.path, folder: true) != null
            : chosen.state != ChosenStateDto.reviewed) {
          return;
        }
        dialog = ShareFolderDialog(path: d.path, isSent: true);
        _ask(
          effects,
          d,
          (core) =>
              chosen == null ? core.chooseFolder(d.path) : core.shareFolder(),
          closes: chosen != null,
        );
      case CancelShareFolder(:final another):
        if (dialog is! ShareFolderDialog) return;
        final chosen = files.told.chosen;
        dialog = another ? const ShareFolderDialog() : null;
        if (chosen == null) return;
        _callFolders(effects, (core) async {
          await core.cancelChoice();
          return null;
        });
      case LookAgain(:final share):
        _callFolders(effects, (core) async {
          await core.lookAgain(share);
          return null;
        });
      case OpenStopFolder(:final share):
        dialog ??= StopFolderDialog(share);
      case ConfirmStopFolder():
        final d = dialog;
        if (d is! StopFolderDialog || d.isSent || coreStopped != null) return;
        dialog = StopFolderDialog(d.share, isSent: true);
        _ask(effects, d, (core) => core.stopFolder(d.share));
      case _DialogDone(:final subject, :final why):
        final d = dialog;
        if (d == null || _subject(d) != subject) return;
        dialog = switch (d) {
          _ when why == null => null,
          FollowDialog() => d._next(isSent: false, problem: (why,)),
          ShareFolderDialog(:final path) => ShareFolderDialog(
            path: path,
            problem: why.isEmpty ? null : why,
          ),
          StopFolderDialog(:final share) => StopFolderDialog(
            share,
            problem: why,
          ),
          _ => d,
        };
    }
  }

  /// Sends what the button of [d] means. The dialog waits for the answer.
  void _ask(
    List<Effect> effects,
    Dialog d,
    Future<void> Function(FolderStore core) call, {
    bool closes = true,
  }) => _callFolders(effects, (core) async {
    await call(core);
    return _DialogDone(_subject(d), closes ? null : '');
  }, failed: (why) => _DialogDone(_subject(d), why));

  /// What an answer must be about to still belong to the dialog.
  static (String, Object)? _subject(Dialog d) => switch (d) {
    FollowDialog(:final at) => ('follow', at),
    ShareFolderDialog(:final path) => ('share', path),
    StopFolderDialog(:final share) => ('stop', share),
    _ => null,
  };

  static FolderQuestionDto _everythingAt(FileSpot at) => FolderQuestionDto(
    place: FolderPlaceDto.all,
    share: at.share,
    path: at.path,
    words: '',
    notHere: false,
    order: FolderOrderDto.name,
    descending: false,
  );

  static FolderQuestionDto _everythingIn(FolderInsideDto folder) =>
      _everythingAt((share: folder.share, path: folder.path));

  void _get(
    List<Effect> effects,
    Future<List<FolderPickDto>> Function(FolderStore core) which, {
    bool isTicked = false,
  }) => _callFolders(effects, (core) async {
    final picks = await which(core);
    return _Checked(
      picks,
      await core.getFiles(picks),
      isGot: true,
      isTicked: isTicked,
    );
  }, failed: (why) => _FilesFailed(why, isTicked: isTicked));

  /// Ticks every file from the last tick to [entry].
  void _tickTo(String key, FilesEntry entry) {
    if (files.isGetting) return;
    final entries = filesEntries(key);
    final from = files.views[key]?.tickedLast;
    final a = entries.indexWhere((e) => e.file != null && e.spot == from);
    final b = entries.indexWhere(
      (e) => e.folder == entry.folder && e.spot == entry.spot,
    );
    if (b < 0) return;
    final start = a < 0 ? b : min(a, b), end = a < 0 ? b : max(a, b);
    _ticks({
      for (final e in entries.sublist(start, end + 1))
        if (e.file case final row? when canTickFile(files.can, row))
          e.spot: _pickOf(row),
      // One that is ticked already stays as it was ticked.
      ...files.ticks,
    });
  }

  void _answered(String key, FilesView view, FolderAnswerDto answer) {
    final now = _entriesOf(key, answer);
    if (view._seeks case final spot?) {
      final frame = (spot: spot, isFolder: false);
      final isThere = now.any((entry) => entry.isAt(frame));
      // It can be behind the first page.
      final more = !isThere && view.limit < answer.files;
      return _view(
        key,
        view._with(
          answer: answer,
          frame: (isThere ? frame : null,),
          isDetailed: false,
          show: isThere,
          limit: more ? answer.files : null,
          seeks: more ? null : (null,),
        ),
      );
    }
    var frame = view.frame, details = view.isDetailed;
    if (frame != null && !now.any((entry) => entry.isAt(frame))) {
      final before = _entriesOf(key, view.answer);
      final at = before.indexWhere((entry) => entry.isAt(frame));
      // Another question has other lines. Under the same one the next line
      // takes its place, without scrolling away from what is being read.
      final next =
          now.isEmpty || at < 0 || view.answer?.question != answer.question
          ? null
          : now[min(at, now.length - 1)];
      frame = next == null
          ? null
          : (spot: next.spot, isFolder: next.folder != null);
      details = false;
    }
    _view(
      key,
      view._with(answer: answer, frame: (frame,), isDetailed: details),
    );
  }

  /// Whether the ticks are still good is the core's to say, also for files
  /// that no view shows.
  void _checkTicks(List<Effect> effects) {
    if (files.ticks.isEmpty || files.isGetting || coreStopped != null) return;
    if (files._checks > 0) {
      files = files._with(checks: 2);
      return;
    }
    files = files._with(checks: 1);
    final picks = [...files.ticks.values];
    _callFolders(
      effects,
      (core) async => _Checked(picks, await core.checkPicks(picks)),
      failed: (why) => const _FilesFailed(null, checked: true),
    );
  }

  void _checked(List<Effect> effects, _Checked answer) {
    final _Checked(:picks, :states, :isGot, :isTicked) = answer;
    final ticks = {...files.ticks}, waits = {...files._waits};
    final left = <FileSpot>{};
    var lost = files.lost;
    for (final (i, pick) in picks.indexed) {
      final state = states[i];
      final spot = (share: pick.share, path: pick.path);
      if (state == FolderPickStateDto.notReady) {
        left.add(spot);
        // "Get all" says so too, and one click gets them later.
        if (isGot) ticks[spot] = pick;
        if (ticks.containsKey(spot)) waits.add(spot);
        continue;
      }
      if (state == FolderPickStateDto.good && !isGot) {
        waits.remove(spot);
        continue;
      }
      final ticked = ticks[spot] == pick;
      if (ticked) {
        ticks.remove(spot);
        waits.remove(spot);
      }
      if ((ticked || isGot) &&
          (state == FolderPickStateDto.changed ||
              state == FolderPickStateDto.gone)) {
        lost++;
      }
    }
    final again = !isGot && files._checks == 2;
    // A rest is what this answer left behind, and nothing else.
    final isRest = isGot && ticks.keys.every(left.contains);
    files = files._with(
      ticks: ticks,
      waits: waits,
      isRest: isRest ? true : null,
      lost: lost,
      problem: isGot ? (null,) : null,
      isGetting: isTicked ? false : null,
      checks: isGot ? null : 0,
    );
    if (again) _checkTicks(effects);
  }

  /// What Escape ends in a pane with files: the first of these that there is.
  void Function()? _filesEscape(String? key) {
    final view = files.views[key];
    if (view == null) return null;
    void Function() to(FilesView next) =>
        () => _view(key!, next);
    if (view.isTyping && view.words.isEmpty) {
      return to(view._with(isTyping: false));
    }
    if (!view.isTyping) {
      if (view.isDetailed) return to(view._with(isDetailed: false));
      if (files.hasBar) return files.isGetting ? null : () => _ticks(const {});
    }
    return view.words.isEmpty
        ? null
        : to(view._with(words: '', limit: filesPage));
  }

  /// After every event: each pane has its view, and the core knows which are
  /// open and what they ask.
  void _settleFiles(List<Effect> effects) {
    if (!files.isOn) return;
    final open = {
      for (final item in items)
        if (isFilesPane(item.chat)) item.chat,
    };
    final kept = {
      ...open,
      for (final item in items) ...item.visits.where(isFilesPane),
    };
    final found = _findsFiles, had = files.views[_foundFiles];
    if (kept.length + (found == null ? 0 : 1) != files.views.length ||
        !kept.every(files.views.containsKey) ||
        found?.words != had?.words) {
      files = files._with(
        views: {
          for (final key in kept) key: files.views[key] ?? const FilesView(),
          _foundFiles: ?found,
        },
      );
    }
    if (open.isEmpty &&
        !files.isGetting &&
        (files.ticks.isNotEmpty || files.lost > 0 || files.problem != null)) {
      _ticks(const {});
    }
    final asked = [
      for (final key in [...open, if (found != null) _foundFiles])
        FolderViewAskDto(
          key: files.views[key]!._requestKey(key),
          question: filesQuestion(key),
          limit: files.views[key]!.limit,
        ),
    ];
    if (coreStopped != null || listEquals(asked, files._asked)) return;
    files = files._with(asked: asked);
    _callFolders(effects, (core) async {
      core.showFolderViews(asked);
      return null;
    });
  }
}
