import 'dart:math';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/frb/api.dart' show FileStateDto;
import '../core/frb/api/folders.dart';
import '../core/protocol.dart' show FileUse, FileUseState, generalChannel;
import '../core/shared_folders.dart' show fileAskedFor;
import '../core/voice.dart' show PostedFilm;
import 'calendar_time.dart' show shortDay;
import 'file_card.dart' show byteSize;
import 'hint.dart';
import 'ident.dart';
import 'keys.dart' show KeyContext;
import 'media_controls.dart' show textWidth;
import 'message_file.dart';
import 'model.dart';
import 'pane.dart'
    show Glyph, clock, iconScale, lineScale, listRowHeight, touchTargets;
import 'sidebar.dart' show OffButton, Pressable;
import 'store.dart';
import 'theme.dart';

/// The name, sign and colour of a kind of file. Null is a folder.
(String, IconData, Color) kindLook(
  Look look,
  FileKindDto? kind,
) => switch (kind) {
  null => ('Folder', Icons.folder_outlined, look.accent),
  FileKindDto.film => ('Films', Icons.movie_outlined, look.dmNumber),
  FileKindDto.music => ('Music', Icons.music_note_outlined, look.nameColour(0)),
  FileKindDto.picture => ('Pictures', Icons.image_outlined, look.nameColour(5)),
  FileKindDto.document => (
    'Documents',
    Icons.description_outlined,
    look.nameColour(4),
  ),
  FileKindDto.other => (
    'Other',
    Icons.insert_drive_file_outlined,
    look.textFaint,
  ),
};

/// Why a list is not here, or only an older one. Null if all is well.
String? listWords(MissingListDto missing, String owner) {
  final comes = switch (missing.listFile) {
    null || FileStateDto.here => null,
    FileStateDto.fetching ||
    FileStateDto.waiting ||
    FileStateDto.makingRoom => 'Getting the list…',
    FileStateDto.nobodyOnline || FileStateDto.nobodyHasIt =>
      'The list of this folder comes as soon as somebody who has it is online.',
    _ => missing.listReason ?? 'The list of this folder cannot be fetched now.',
  };
  return switch (missing.list) {
    FolderListDto.here => null,
    FolderListDto.none => '$owner is preparing this folder.',
    FolderListDto.notHere => comes ?? 'Getting the list…',
    FolderListDto.older =>
      'This list is older. ${comes ?? 'A newer one is loading.'}',
    FolderListDto.unreadable => 'The newest list cannot be read.',
  };
}

bool isHere(FileUse? use) =>
    use?.state == FileUseState.saved || use?.state == FileUseState.here;

/// What is said of a file beside its state, or null. [own] is the folder if
/// this computer shares it.
String? _rowWords(
  FolderFileDto row,
  FileUse? use,
  String owner,
  OwnFolderDto? own,
) {
  if (row.change == FileChangeDto.gone) return null;
  if (row.own) {
    if (row.hashHex != null || own == null) return null;
    if (own.written.contains(row.path)) return 'Still being written';
    // One that could not be read counts among them until the look is over, so
    // this does not say that it is being read.
    return own.look == LookDto.quiet ? 'Could not be read' : 'Not read yet';
  }
  if (use != null) return isHere(use) ? null : fileUseText(use);
  if (row.newer) return 'Update Lalia to get this file';
  return row.hashHex == null ? "Not ready yet on $owner's computer" : null;
}

sealed class _Line {}

/// The names of the columns.
class _Order extends _Line {}

/// Above what is new in one folder.
class _Group extends _Line {
  _Group(this.share);
  final String share;
}

class _Entry extends _Line {
  _Entry(this.entry);
  final FilesEntry entry;
}

/// Slim is a narrow one with large text.
enum _Room {
  slim,
  narrow,
  half,
  wide;

  bool get isNarrow => index <= narrow.index;
}

enum _Part { list, bar }

/// The list fills the pane and scrolls behind the bar. Its minimum height
/// tells the list how much is clear, even when the buttons wrap.
class _FilesLayout extends MultiChildLayoutDelegate {
  @override
  void performLayout(Size size) {
    final width = BoxConstraints.tightFor(width: size.width);
    var clear = size.height;
    if (hasChild(_Part.bar)) {
      final bar = layoutChild(_Part.bar, width);
      clear -= bar.height;
      positionChild(_Part.bar, Offset(0, clear));
    }
    layoutChild(
      _Part.list,
      width.copyWith(minHeight: max(0, clear), maxHeight: size.height),
    );
  }

  @override
  bool shouldRelayout(_FilesLayout oldDelegate) => false;
}

/// A view of the shared folders. The states are in `doc/design/folders.md`,
/// section 12.
class FilesPane extends StatefulWidget {
  const FilesPane({
    super.key,
    required this.store,
    required this.id,
    required this.focusNode,
  });
  final Store store;

  /// The key of the pane.
  final String id;

  /// Has the keyboard while this pane is the active one.
  final FocusNode focusNode;

  @override
  State<FilesPane> createState() => _FilesPaneState();
}

class _FilesPaneState extends State<FilesPane> {
  final _scroll = ScrollController();
  final _field = FocusNode(debugLabel: 'search in files');
  final _words = TextEditingController();
  final _top = GlobalKey(), _framed = GlobalKey();
  List<_Line> _lines = const [];
  FolderAnswerDto? _shown;
  int _shows = 0;
  bool _typing = false;

  /// So wide may the end of a narrow line be.
  double _lineEnd = 0;
  double _rowHeight = 0, _orderHeight = 0, _groupHeight = 0;

  Store get store => widget.store;
  UiState get s => store.state;
  String get id => widget.id;
  FilesView get view => s.files.views[id] ?? const FilesView();
  bool get _on => s.coreStopped == null;

  @override
  void initState() {
    super.initState();
    _field.addListener(_fieldFocus);
    _scroll.addListener(_further);
  }

  @override
  void dispose() {
    _field
      ..removeListener(_fieldFocus)
      ..dispose();
    _scroll.dispose();
    _words.dispose();
    super.dispose();
  }

  void _fieldFocus() =>
      store.dispatch(TypeInFiles(id, on: _field.hasPrimaryFocus));

  void _further() {
    final at = _scroll.position;
    if (at.pixels + 2 * at.viewportDimension > at.maxScrollExtent) {
      store.dispatch(MoreFiles(id));
    }
  }

  double _height(_Line line) => switch (line) {
    _Order() => _orderHeight,
    _Group() => _groupHeight,
    _Entry() => _rowHeight,
  };

  /// How far below the first line [found] is.
  double? _offset(List<_Line> lines, bool Function(_Line line) found) {
    var top = 0.0;
    for (final line in lines) {
      if (found(line)) return top;
      top += _height(line);
    }
    return null;
  }

  static bool _same(_Line a, _Line b) => switch ((a, b)) {
    (_Entry(entry: final a), _Entry(entry: final b)) =>
      a.spot == b.spot && (a.folder == null) == (b.folder == null),
    (_Group(share: final a), _Group(share: final b)) => a == b,
    _ => false,
  };

  /// New lines do not push away what is being read. Another question begins
  /// at the top.
  void _keepPlace(List<_Line> now) {
    if (!_scroll.hasClients || _scroll.offset <= 0) return;
    final at = _scroll.position;
    if (now.isEmpty || view.answer?.question != _shown?.question) {
      at.correctPixels(0);
      return;
    }
    var top = 0.0;
    for (final line in _lines) {
      if (top >= at.pixels) {
        final to = _offset(now, (other) => _same(line, other));
        if (to != null) {
          if (to != top) at.correctPixels(max(0, at.pixels + to - top));
          return;
        }
      }
      top += _height(line);
    }
  }

  void _showFrame(FilesFrame frame, double clear, {required bool pinned}) {
    if (!mounted || !_scroll.hasClients) return;
    final row = _offset(
      _lines,
      (line) => line is _Entry && line.entry.isAt(frame),
    );
    final header = _top.currentContext?.size?.height;
    if (row == null || header == null) return;
    final at = _scroll.position;
    final first = pinned ? row : row + header;
    // Above the bar, where there is room for both.
    final last = min(row + header + _rowHeight - clear, first);
    if (at.pixels > first) {
      _scroll.jumpTo(max(0, first));
    } else if (at.pixels < last) {
      // The list only estimates its end, so that is no limit here.
      _scroll.jumpTo(last);
    }
  }

  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    if (event is KeyUpEvent || _field.hasFocus) return KeyEventResult.ignored;
    if (KeyContext.current().editor case final result?) return result;
    final keys = HardwareKeyboard.instance, key = event.logicalKey;
    // A button that was pressed keeps the keyboard. These keys are its own;
    // all others mean the list.
    final isButton = !node.hasPrimaryFocus;
    if (isButton &&
        {
          LogicalKeyboardKey.enter,
          LogicalKeyboardKey.numpadEnter,
          LogicalKeyboardKey.space,
          LogicalKeyboardKey.tab,
        }.contains(key)) {
      return KeyEventResult.ignored;
    }
    if (keys.isAltPressed) return KeyEventResult.ignored;
    if (keys.isControlPressed || keys.isMetaPressed) {
      if (key != LogicalKeyboardKey.keyA) return KeyEventResult.ignored;
      if (event is KeyDownEvent) store.dispatch(TickAll(id));
      return KeyEventResult.handled;
    }
    final page = _scroll.hasClients
        ? max(1, _scroll.position.viewportDimension ~/ _rowHeight - 2)
        : 1;
    final by = switch (key) {
      LogicalKeyboardKey.arrowDown => 1,
      LogicalKeyboardKey.arrowUp => -1,
      LogicalKeyboardKey.pageDown => page,
      LogicalKeyboardKey.pageUp => -page,
      LogicalKeyboardKey.home => -(1 << 30),
      LogicalKeyboardKey.end => 1 << 30,
      _ => null,
    };
    if (by != null) {
      if (isButton) node.requestFocus();
      final ticks = keys.isShiftPressed && by.abs() == 1;
      store.dispatch(MoveFrame(id, by, ticks: ticks));
      return KeyEventResult.handled;
    }
    if (event.character == '/') {
      store.dispatch(TypeInFiles(id, on: true));
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.tab && !keys.isShiftPressed) {
      final row = _framed.currentContext;
      if (row == null) return KeyEventResult.ignored;
      // The tick and the buttons of this line come first, from the left: a
      // button that came later is the last one in the tree.
      final nodes = [...Focus.of(row, scopeOk: true).traversalDescendants]
        ..sort((a, b) => a.rect.left.compareTo(b.rect.left));
      if (nodes.isEmpty) return KeyEventResult.ignored;
      nodes.first.requestFocus();
      return KeyEventResult.handled;
    }
    final entry = s
        .filesEntries(id)
        .where((entry) => entry.isAt(view.frame))
        .firstOrNull;
    if (entry == null || event is! KeyDownEvent) return KeyEventResult.ignored;
    switch (key) {
      case LogicalKeyboardKey.enter || LogicalKeyboardKey.numpadEnter:
        store.dispatch(OpenEntry(id, entry, beside: keys.isShiftPressed));
      case LogicalKeyboardKey.space:
        store.dispatch(TickEntry(id, entry));
      default:
        return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  KeyEventResult _onFieldKey(FocusNode node, KeyEvent event) {
    if (KeyContext.current().editor case final result?) return result;
    final leaves = switch (event.logicalKey) {
      LogicalKeyboardKey.arrowDown ||
      LogicalKeyboardKey.enter ||
      LogicalKeyboardKey.numpadEnter => true,
      _ => false,
    };
    if (!leaves || event is KeyUpEvent || _words.value.composing.isValid) {
      return KeyEventResult.ignored;
    }
    store.dispatch(TypeInFiles(id, on: false));
    return KeyEventResult.handled;
  }

  @override
  Widget build(BuildContext context) {
    final view = this.view, answer = view.answer;
    final scale = lineScale(context);
    _rowHeight = listRowHeight(context);
    _orderHeight = 34 * scale;
    _groupHeight = 44 * scale;
    if (_words.text != view.words) {
      _words.value = TextEditingValue(
        text: view.words,
        selection: TextSelection.collapsed(offset: view.words.length),
      );
    }
    if (view.isTyping != _typing) {
      _typing = view.isTyping;
      final node = _typing ? _field : widget.focusNode;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && this.view.isTyping == _typing && s.activeChat == id) {
          node.requestFocus();
        }
      });
    }
    if (!identical(answer, _shown)) {
      final lines = _linesOf(view);
      _keepPlace(lines);
      _lines = lines;
      _shown = answer;
    }
    return LayoutBuilder(
      builder: (context, box) {
        final width = box.maxWidth / scale;
        final room = width >= 1000
            ? _Room.wide
            : width >= 620
            ? _Room.half
            : width >= 260
            ? _Room.narrow
            : _Room.slim;
        _lineEnd = box.maxWidth * .4;
        // Else the part above scrolls away with the lines.
        final pinned = box.maxHeight >= (room.isNarrow ? 620 : 460) * scale;
        final details = s.filesDetails(id);
        final panel = details == null ? null : _details(details);
        final overlay = room == _Room.wide ? null : panel;
        final body = CustomMultiChildLayout(
          delegate: _FilesLayout(),
          children: [
            LayoutId(
              id: _Part.list,
              child: LayoutBuilder(
                builder: (context, bounds) =>
                    _list(view, room, bounds, pinned: pinned),
              ),
            ),
            if (overlay == null && s.files.hasBar)
              LayoutId(
                id: _Part.bar,
                child: Padding(
                  padding: const EdgeInsets.fromLTRB(10, 0, 10, 12),
                  child: Center(child: _bar()),
                ),
              ),
          ],
        );
        final list = Stack(
          children: [
            Positioned.fill(child: ClipRect(child: body)),
            if (overlay != null)
              Positioned(
                top: 0,
                bottom: 0,
                right: 0,
                left: room.isNarrow ? 0 : null,
                width: room == _Room.half ? 290 * scale : null,
                child: overlay,
              ),
          ],
        );
        return Focus(
          focusNode: widget.focusNode,
          onKeyEvent: _onKey,
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Expanded(child: list),
              if (panel != null && room == _Room.wide)
                SizedBox(width: 290 * scale, child: panel),
            ],
          ),
        );
      },
    );
  }

  List<_Line> _linesOf(FilesView view) {
    final entries = s.filesEntries(id);
    if (entries.isEmpty) return const [];
    if (id != newFilesPane) {
      return [_Order(), for (final entry in entries) _Entry(entry)];
    }
    final lines = <_Line>[];
    String? share;
    for (final entry in entries) {
      if (entry.share != share) lines.add(_Group(share = entry.share));
      lines.add(_Entry(entry));
    }
    return lines;
  }

  SharedFolderDto? _folder(String share) =>
      s.files.folder(share) ?? s.files.last[share];

  String _owner(String share) => switch (_folder(share)) {
    final folder? => s.folderOwner(folder),
    null => 'Its owner',
  };

  Widget _list(
    FilesView view,
    _Room room,
    BoxConstraints bounds, {
    required bool pinned,
  }) {
    final look = Look.of(context);
    final underBar = bounds.maxHeight - bounds.minHeight;
    if (view.shows != _shows) {
      _shows = view.shows;
      if (view.frame case final frame?) {
        WidgetsBinding.instance.addPostFrameCallback(
          (_) => _showFrame(frame, bounds.minHeight, pinned: pinned),
        );
      }
    }
    final top = ColoredBox(
      key: _top,
      color: s.activeChat == id ? look.bg : look.inactivePane,
      child: _head(view, room),
    );
    final side = room.isNarrow ? 6.0 : 14.0;
    return CustomScrollView(
      controller: _scroll,
      slivers: [
        pinned
            ? PinnedHeaderSliver(child: top)
            : SliverToBoxAdapter(child: top),
        if (_lines.isEmpty)
          if (_emptyWords(view) case (final title, final words))
            SliverToBoxAdapter(
              child: Padding(
                padding: const EdgeInsets.fromLTRB(24, 48, 24, 24),
                child: Semantics(
                  liveRegion: true,
                  child: Column(
                    spacing: 6,
                    children: [
                      Text(
                        title,
                        textAlign: TextAlign.center,
                        style: const TextStyle(
                          fontSize: 17,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      if (words != null)
                        Text(
                          words,
                          textAlign: TextAlign.center,
                          style: look.small,
                        ),
                    ],
                  ),
                ),
              ),
            ),
        SliverPadding(
          padding: EdgeInsets.fromLTRB(side, 0, side, max(16, underBar)),
          sliver: SliverVariedExtentList.builder(
            itemCount: _lines.length,
            itemExtentBuilder: (i, _) =>
                i < _lines.length ? _height(_lines[i]) : null,
            itemBuilder: (context, i) => switch (_lines[i]) {
              _Order() => _orderRow(view, room),
              _Group(:final share) => _group(share),
              _Entry(:final entry) => _row(view, entry, room),
            },
          ),
        ),
      ],
    );
  }

  (String, String?)? _emptyWords(FilesView view) {
    final answer = view.answer;
    // Before the first answer nothing is said that would only flash up.
    if (answer == null || answer.gone) return null;
    if (view.isFiltered) {
      return ('Nothing found', 'Try a shorter word, or fewer filters.');
    }
    return switch (id) {
      newFilesPane => (
        'You have seen everything',
        'New files from friends show up here.',
      ),
      filesHerePane => (
        'Nothing here yet',
        'What you get from a shared folder shows up here.',
      ),
      allFilesPane => ('Nobody shares a folder yet', null),
      // The words above the list say why there is nothing.
      _ when answer.missing.isNotEmpty => null,
      _ => ('This folder is empty', null),
    };
  }

  // The part above the lines.

  Widget _button(
    String label,
    VoidCallback? press, {
    IconData? icon,
    bool main = false,
    String? said,
  }) {
    final on = _on ? press : null;
    final style = ButtonStyle(
      visualDensity: VisualDensity.standard,
      padding: const WidgetStatePropertyAll(
        EdgeInsets.symmetric(horizontal: 14, vertical: 8),
      ),
      shape: WidgetStatePropertyAll(
        RoundedRectangleBorder(borderRadius: BorderRadius.circular(9)),
      ),
    );
    final glyph = icon == null ? null : Icon(icon, size: 17);
    final words = Text(label);
    return OffButton(
      off: on == null,
      label: said ?? label,
      child: main
          ? FilledButton.icon(
              style: style,
              onPressed: on,
              icon: glyph,
              label: words,
            )
          : OutlinedButton.icon(
              style: style,
              onPressed: on,
              icon: glyph,
              label: words,
            ),
    );
  }

  Widget _head(FilesView view, _Room room) {
    final look = Look.of(context);
    final at = folderAt(id), answer = view.answer;
    final folder = at == null ? null : _folder(at.share);
    final gone = answer?.gone ?? false;
    final owner = folder == null ? null : s.folderOwner(folder);
    final summary = [
      if (folder != null) folder.mine ? 'Shared by you' : 'From $owner',
      if (id == newFilesPane && !view.isFiltered)
        'Since you last looked'
      else if (answer != null && !gone && answer.files > 0)
        '${fileCount(answer.files, 'file')}'
            '${view.isFiltered ? ' found' : ''}, '
            '${byteSize(answer.bytes.toInt())}',
    ].join(' · ');
    final side = room.isNarrow ? 14.0 : 24.0;
    final find = _find(at, folder), chips = _chips(view, folder);
    return Padding(
      padding: EdgeInsets.fromLTRB(side, 12, side, 10),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 10,
        children: [
          if (at != null && at.path.isNotEmpty && folder != null)
            _crumbs(at, folder),
          Wrap(
            alignment: summary.isEmpty
                ? WrapAlignment.end
                : WrapAlignment.spaceBetween,
            crossAxisAlignment: WrapCrossAlignment.center,
            spacing: 12,
            runSpacing: 8,
            children: [
              if (summary.isNotEmpty)
                Semantics(
                  // The number of hits is said when it is there.
                  liveRegion: view.isFiltered,
                  child: Text(
                    summary,
                    style: TextStyle(fontSize: 14, color: look.soft),
                  ),
                ),
              if (!gone)
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: _actions(view, at, folder),
                ),
            ],
          ),
          if (gone)
            Semantics(
              liveRegion: true,
              child: Text('$owner no longer shares this folder.'),
            )
          else ...[
            ?_ownWords(folder),
            ?_followWords(at),
            for (final missing in answer?.missing ?? const <MissingListDto>[])
              if (listWords(missing, _owner(missing.share)) case final words?)
                Text(
                  at == null
                      ? '${_folder(missing.share)?.name ?? 'A folder'}: $words'
                      : words,
                  style: look.small,
                ),
            // Closing the details must not move the filters to another line.
            if (room == _Room.wide)
              Row(
                spacing: 12,
                children: [
                  Expanded(child: find),
                  Flexible(child: chips),
                ],
              )
            else ...[
              find,
              chips,
            ],
          ],
        ],
      ),
    );
  }

  Widget _crumbs(FileSpot at, SharedFolderDto folder) {
    final look = Look.of(context);
    final parts = at.path.split('/');
    Widget step(String name, String path) => TextButton(
      style: TextButton.styleFrom(
        padding: EdgeInsets.zero,
        minimumSize: Size.zero,
        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
      ),
      onPressed: () =>
          store.dispatch(OpenFiles(folderPane(at.share, path), from: id)),
      child: Text(name),
    );
    return Wrap(
      crossAxisAlignment: WrapCrossAlignment.center,
      spacing: 8,
      children: [
        step(folder.name, ''),
        for (var i = 0; i < parts.length - 1; i++) ...[
          Text('›', style: look.small),
          step(parts[i], parts.take(i + 1).join('/')),
        ],
        Text('›', style: look.small),
      ],
    );
  }

  List<Widget> _actions(FilesView view, FileSpot? at, SharedFolderDto? folder) {
    final answer = view.answer, can = s.files.can;
    if (id == newFilesPane) {
      return [
        if (_lines.isNotEmpty && answer!.lists.isNotEmpty)
          _button(
            'Mark all as seen',
            () => store.dispatch(MarkSeen(id)),
            icon: Icons.check,
          ),
      ];
    }
    if (id == allFilesPane) {
      return [
        if (can.share)
          _button(
            'Share a folder…',
            () => store.dispatch(const OpenShareFolder()),
            icon: Icons.add,
          )
        else
          Text(
            'Lalia cannot share a folder of this computer yet.',
            style: Look.of(context).small,
          ),
      ];
    }
    if (at == null || folder == null) return const [];
    if (folder.mine) {
      final own = folder.own;
      return [
        if (own != null) ...[
          _button(
            'Show in folder',
            () => store.dispatch(ShowOwnFolder(own.place)),
          ),
          _button(
            'Look again',
            own.look == LookDto.looking
                ? null
                : () => store.dispatch(LookAgain(at.share)),
          ),
        ],
        _button('Stop sharing', () => store.dispatch(OpenStopFolder(at.share))),
      ];
    }
    final follow = s.files.followOf(at);
    return [
      if (!view.isFiltered && (answer?.canGet ?? 0) > 0)
        _button(
          'Get all',
          () => store.dispatch(GetFolder(id)),
          icon: Icons.download_outlined,
        ),
      if (can.follow)
        _button(
          follow == null ? 'Follow' : 'Following',
          () => store.dispatch(OpenFollow(at)),
          icon: Icons.sync,
          main: follow == null,
        ),
    ];
  }

  Widget? _ownWords(SharedFolderDto? folder) {
    final look = Look.of(context);
    if (folder == null || !folder.mine) return null;
    final own = folder.own;
    if (own == null) {
      return Text('On another device of yours.', style: look.small);
    }
    final offset = store.calendarOffset;
    final looked =
        '${shortDay(own.lookedMs, offset, now: store.wallClock())}, '
        '${clock(own.lookedMs, offset)}';
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text('\u2068${own.place}\u2069', style: look.small),
        Text(switch (own.look) {
          LookDto.looking when own.found == BigInt.zero =>
            'Waiting for the disk to answer…',
          LookDto.looking =>
            'Looking through it… ${fileCount(own.found.toInt(), 'file')} so far',
          LookDto.reading =>
            '${fileCount(own.unread.toInt(), 'file')} still to read before '
                'others can get them',
          LookDto.quiet || LookDto.away => 'Last look: $looked',
        }, style: look.small),
        if (own.look == LookDto.quiet && own.unread > BigInt.zero)
          Text(
            '${fileCount(own.unread.toInt(), 'file')} could not be read. '
            'Look again tries ${own.unread == BigInt.one ? 'it' : 'them'} '
            'once more.',
            style: look.small,
          ),
        if (own.written.isNotEmpty)
          Text(_written(own.written), style: look.small),
        if (own.silent)
          Text(
            'Lalia may not notice changes in this folder by itself. '
            'Look again finds them.',
            style: look.small,
          ),
        if (own.problem case final problem?)
          Text(problem, style: look.problemDetail),
      ],
    );
  }

  /// Names the first few: who waits for one of them has to know why.
  String _written(List<String> paths) {
    final names = [for (final path in paths.take(3)) '\u2068$path\u2069'];
    final more = paths.length - names.length;
    return '${fileCount(paths.length, 'file is', 'files are')} still being '
        'written, and ${paths.length == 1 ? 'is' : 'are'} not offered: '
        '${names.join(', ')}${more > 0 ? ' and $more more' : ''}';
  }

  Widget? _followWords(FileSpot? at) {
    final look = Look.of(context);
    final follow = at == null ? null : s.files.followOf(at);
    if (follow == null) return null;
    if (follow.targetGone) {
      return Text(
        'Nothing comes now: \u2068${follow.target}\u2069 is not there.',
        style: look.problemDetail,
      );
    }
    return follow.open == 0
        ? null
        : Text(
            '${fileCount(follow.open, 'file')} still to come',
            style: look.small,
          );
  }

  Widget _find(FileSpot? at, SharedFolderDto? folder) => Semantics(
    identifier: 'files-search',
    container: true,
    child: Focus(
      canRequestFocus: false,
      skipTraversal: true,
      onKeyEvent: _onFieldKey,
      child: TextField(
        controller: _words,
        focusNode: _field,
        style: const TextStyle(fontSize: 15),
        enabled: _on,
        decoration: InputDecoration(
          isDense: true,
          hintText: at == null
              ? 'Search all names, folders and people'
              : 'Search in ${s.filesName(at)}',
          hintMaxLines: 1,
          contentPadding: const EdgeInsets.symmetric(vertical: 11),
          prefixIcon: const Icon(Icons.search, size: 18),
          enabledBorder: OutlineInputBorder(
            borderSide: BorderSide(color: Look.of(context).track),
            borderRadius: BorderRadius.circular(10),
          ),
          border: OutlineInputBorder(borderRadius: BorderRadius.circular(10)),
        ),
        onChanged: (words) => store.dispatch(FilterFiles(id, words: words)),
        onTapOutside: (_) {},
        onEditingComplete: () {
          if (KeyContext.current().editor == null) {
            store.dispatch(TypeInFiles(id, on: false));
          }
        },
      ),
    ),
  );

  Widget _chips(FilesView view, SharedFolderDto? folder) {
    final look = Look.of(context);
    final counts = {
      for (final count in view.answer?.kinds ?? const <KindCountDto>[])
        count.kind: count.files,
    };
    Widget chip(
      String name,
      String label, {
      int? n,
      required bool on,
      required FilterFiles press,
      bool tick = false,
    }) => Pressable(
      identifier: ident('files-filter', name),
      label: n == null ? label : '$label, ${fileCount(n, 'file')}',
      selected: on,
      radius: 20,
      onTap: _on ? () => store.dispatch(press) : null,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 5),
        decoration: BoxDecoration(
          color: on ? look.accentTint : null,
          border: Border.all(color: on ? look.accent : look.track),
          borderRadius: BorderRadius.circular(20),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          spacing: 6,
          children: [
            if (tick && on) const Icon(Icons.check, size: 14),
            Text(label, style: const TextStyle(fontSize: 14)),
            if (n != null) Text('$n', style: look.small),
          ],
        ),
      ),
    );
    return SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      child: Row(
        spacing: 6,
        children: [
          chip(
            'all',
            'All',
            on: view.kind == null,
            press: FilterFiles(id, kind: const (null,)),
          ),
          for (final kind in FileKindDto.values)
            if (kind == view.kind || counts.containsKey(kind))
              chip(
                kind.name,
                kindLook(look, kind).$1,
                n: counts[kind] ?? 0,
                on: kind == view.kind,
                press: FilterFiles(
                  id,
                  kind: (kind == view.kind ? null : kind,),
                ),
              ),
          if (id != filesHerePane && !(folder?.mine ?? false))
            chip(
              'not-here',
              'Not here yet',
              on: view.notHere,
              tick: true,
              press: FilterFiles(id, notHere: !view.notHere),
            ),
        ],
      ),
    );
  }

  // The lines.

  /// All of [entries] together: ticked, not, or null for some of them. The
  /// whole is null if there is nothing to tick.
  (bool?,)? _tickOf(Iterable<FilesEntry> entries, {required bool complete}) {
    if (!_on) return null;
    final ticks = {for (final e in entries.where(s.canTick)) s.isTicked(e)};
    if (ticks.isEmpty) return null;
    if (ticks.length > 1) return const (null,);
    return ticks.single == true && !complete ? const (null,) : (ticks.single,);
  }

  /// Without a value there is nothing to tick.
  Widget _tick(
    (bool?,)? value,
    String label,
    VoidCallback press, {
    required String name,
  }) {
    final look = Look.of(context);
    final size = 20 * iconScale(context);
    if (value == null) return SizedBox(width: size + 4);
    final on = value.$1;
    return Semantics(
      identifier: ident('files-tick', name),
      container: true,
      checked: on ?? false,
      mixed: on == null,
      label: label,
      onTap: press,
      child: inkTarget(
        excludeFromSemantics: true,
        onTap: press,
        borderRadius: BorderRadius.circular(6),
        child: Padding(
          padding: const EdgeInsets.all(2),
          child: Container(
            width: size,
            height: size,
            decoration: BoxDecoration(
              color: on == false ? null : look.accent,
              border: Border.all(
                color: on == false ? look.track : look.accent,
                width: 1.5,
              ),
              borderRadius: BorderRadius.circular(6),
            ),
            child: on == false
                ? null
                : Icon(
                    on == null ? Icons.remove : Icons.check,
                    size: size - 5,
                    color: look.accentOn,
                  ),
          ),
        ),
      ),
    );
  }

  Widget _orderRow(FilesView view, _Room room) {
    Widget by(FolderOrderDto order, String name) {
      final look = Look.of(context);
      final on = view.order == order;
      return Pressable(
        identifier: ident('files-order', order.name),
        label: on
            ? '$name, ${view.descending ? 'descending' : 'ascending'}'
            : 'Sort by ${name.toLowerCase()}',
        selected: on,
        radius: Lalia.radius,
        onTap: _on ? () => store.dispatch(OrderFiles(id, order)) : null,
        child: Padding(
          padding: const EdgeInsets.symmetric(vertical: 4),
          child: Text(
            on ? '$name ${view.descending ? '↓' : '↑'}' : name,
            maxLines: 1,
            softWrap: false,
            style: TextStyle(fontSize: 13, color: on ? look.text : look.dim),
          ),
        ),
      );
    }

    final answer = view.answer!;
    final byName = by(FolderOrderDto.name, 'Name');
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 10),
      child: _columns(
        room,
        tick: _tick(
          _tickOf(
            s.filesEntries(id),
            complete:
                answer.rows.length < view.limit ||
                s.files.ticks.length >= answer.canGet,
          ),
          'Choose all',
          () => store.dispatch(TickAll(id)),
          name: 'all',
        ),
        name: Align(
          alignment: Alignment.centerLeft,
          child: room.isNarrow
              ? FittedBox(
                  fit: BoxFit.scaleDown,
                  child: Row(
                    spacing: 16,
                    children: [
                      byName,
                      by(FolderOrderDto.size, 'Size'),
                      by(FolderOrderDto.date, 'Date'),
                    ],
                  ),
                )
              : byName,
        ),
        size: by(FolderOrderDto.size, 'Size'),
        date: Align(
          alignment: Alignment.centerLeft,
          child: by(FolderOrderDto.date, 'Date'),
        ),
      ),
    );
  }

  Widget _columns(
    _Room room, {
    required Widget tick,
    Widget? tile,
    required Widget name,
    required Widget size,
    required Widget date,
    Widget? film,
    double nameWidth = 0,
    Widget? end,
  }) {
    final scale = lineScale(context);
    return Row(
      children: [
        tick,
        const SizedBox(width: 10),
        if (room != _Room.slim) ...[
          SizedBox(width: 34 * iconScale(context), child: tile),
          const SizedBox(width: 12),
        ],
        Expanded(
          child: room.isNarrow
              ? _besideFilm(name, film, min(nameWidth, _leastName * scale))
              : name,
        ),
        if (!room.isNarrow) ...[
          SizedBox(
            width: 76 * scale,
            child: Align(alignment: Alignment.centerRight, child: size),
          ),
          SizedBox(width: 18 * scale),
          SizedBox(width: 104 * scale, child: date),
          const SizedBox(width: 8),
        ],
        ConstrainedBox(
          constraints: BoxConstraints(
            // Two buttons for a film stand before the others.
            minWidth: switch (room) {
              _Room.wide => 160 * scale,
              _Room.half => 118 * scale,
              _Room.narrow || _Room.slim => 0,
            },
            maxWidth: room.isNarrow ? _lineEnd : double.infinity,
          ),
          child: Align(
            alignment: Alignment.centerRight,
            widthFactor: 1,
            child: FittedBox(
              fit: BoxFit.scaleDown,
              child: film == null || room.isNarrow
                  ? end
                  : Row(mainAxisSize: MainAxisSize.min, children: [film, ?end]),
            ),
          ),
        ),
      ],
    );
  }

  /// The least room for a longer name at the usual text size.
  static const _leastName = 90.0;

  /// [film] stands after the name where that keeps [least]. The details have
  /// it too.
  Widget _besideFilm(Widget name, Widget? film, double least) => LayoutBuilder(
    builder: (context, box) {
      // A compact button does not grow with the text.
      final side = touchTargets(context) ? 40 : 36;
      final fits = film != null && box.maxWidth - 8 - side >= least;
      return Row(
        children: [
          Expanded(child: name),
          const SizedBox(width: 8),
          if (fits) film,
        ],
      );
    },
  );

  Widget _group(String share) {
    final look = Look.of(context);
    final folder = _folder(share);
    if (folder == null) return const SizedBox();
    final all = [
      for (final line in _lines)
        if (line case _Entry(:final entry) when entry.share == share) entry,
    ];
    final complete = view.answer!.rows.length < view.limit;
    String? count(FileChangeDto change, String what) =>
        switch (all.where((entry) => entry.file?.change == change).length) {
          0 => null,
          final n => '$what $n',
        };
    final what = all.first.folder != null
        ? 'shares a new folder:'
        : complete
        ? '${[?count(FileChangeDto.added, 'added'), ?count(FileChangeDto.changed, 'changed'), ?count(FileChangeDto.gone, 'took away')].join(', ')} in'
        : 'has news in';
    final tick = _tickOf(all, complete: complete);
    final choose = tick?.$1 == true ? 'Choose none' : 'Choose all';
    final bold = TextStyle(fontWeight: FontWeight.w600, color: look.text);
    return Padding(
      padding: const EdgeInsets.fromLTRB(10, 10, 10, 0),
      child: Row(
        children: [
          Expanded(
            child: Semantics(
              header: true,
              child: Text.rich(
                TextSpan(
                  children: [
                    TextSpan(text: s.folderOwner(folder), style: bold),
                    TextSpan(text: ' $what '),
                    TextSpan(text: folder.name, style: bold),
                  ],
                ),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(fontSize: 14, color: look.soft),
              ),
            ),
          ),
          if (folder.follows.any((follow) => follow.path.isEmpty))
            _end(
              Text(
                'comes by itself',
                style: TextStyle(fontSize: 13, color: look.accent),
              ),
            )
          else if (tick != null)
            _end(
              TextButton(
                style: TextButton.styleFrom(
                  minimumSize: Size.zero,
                  tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                ),
                onPressed: () => store.dispatch(TickAll(id, share: share)),
                child: Text(
                  choose,
                  semanticsLabel: '$choose in ${folder.name}',
                ),
              ),
            ),
        ],
      ),
    );
  }

  /// The end of a line, never so wide that no name fits before it.
  Widget _end(Widget child) => ConstrainedBox(
    constraints: BoxConstraints(maxWidth: _lineEnd),
    child: FittedBox(fit: BoxFit.scaleDown, child: child),
  );

  String _day(int? ms) => ms == null
      ? ''
      : shortDay(ms, store.calendarOffset, now: store.wallClock());

  Widget _tag(String text, {required bool good}) {
    final look = Look.of(context);
    final colour = good ? look.accent : look.warning;
    return Container(
      margin: const EdgeInsets.only(left: 8),
      padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 1),
      decoration: BoxDecoration(
        color: look.wash(colour, .16),
        borderRadius: BorderRadius.circular(20),
      ),
      child: Text(text, style: TextStyle(fontSize: 12, color: colour)),
    );
  }

  Widget get _here => Row(
    mainAxisSize: MainAxisSize.min,
    spacing: 4,
    children: [
      Glyph(Icons.check, size: 16, color: Look.of(context).accent),
      Text(
        'here',
        style: TextStyle(fontSize: 13, color: Look.of(context).accent),
      ),
    ],
  );

  Widget _tile(FileKindDto? kind, {double size = 34}) {
    final (_, icon, colour) = kindLook(Look.of(context), kind);
    final side = size * iconScale(context);
    return Container(
      width: side,
      height: side,
      decoration: BoxDecoration(
        color: Look.of(context).wash(colour, .13),
        borderRadius: BorderRadius.circular(size / 4),
      ),
      child: Icon(icon, size: side * .56, color: colour),
    );
  }

  Widget _row(FilesView view, FilesEntry entry, _Room room) {
    final look = Look.of(context);
    final folder = entry.folder, file = entry.file;
    final share = _folder(entry.share), owner = _owner(entry.share);
    final whole = folder != null && folder.path.isEmpty;
    final name = whole ? share?.name ?? '' : entry.path.split('/').last;
    final use = file == null ? null : store.useIn(file);
    final gone = file?.change == FileChangeDto.gone;
    final size = byteSize((folder?.bytes ?? file!.size).toInt());
    final day = _day(folder == null ? file!.dateMs : folder.dateMs);
    final words = file == null
        ? null
        : s.files.isWaitedFor(file)
        ? fileAskedFor
        : _rowWords(file, use, owner, share?.own);
    final inside = entry.path.split('/')..removeLast();
    final question = view.answer!.question;
    // Where a file lies, unless everything here lies at one place.
    final where = switch (question.place) {
      _ when file == null => null,
      FolderPlaceDto.whatsNew => inside.isEmpty ? null : inside.join(' › '),
      FolderPlaceDto.all
          when question.words.isEmpty &&
              question.kind == null &&
              !question.notHere =>
        null,
      _ => [share?.name ?? '', ...inside].join(' › '),
    };
    final (tag, good) = switch (file?.change) {
      FileChangeDto.added => ('new', true),
      FileChangeDto.changed => ('changed', false),
      FileChangeDto.gone => (null, true),
      null when file?.olderHere ?? false => ('changed', false),
      null when folder != null && folder.first => ('new', true),
      null when folder != null && folder.newFiles > 0 => (
        '${folder.newFiles} new',
        true,
      ),
      null => (null, true),
    };
    final under = [
      if (room.isNarrow && tag != null) tag,
      if (folder != null) ...[
        fileCount(folder.files, 'file'),
        if (whole) share?.mine ?? false ? 'shared by you' : 'from $owner',
      ],
      ?words,
      if (words == null) ?where,
      if (room.isNarrow) ...[size, if (day.isNotEmpty) day],
    ].join(' · ');
    final (Widget? end, String? state) = file == null
        ? _folderEnd(folder!, isOwn: share?.own != null)
        : _fileEnd(file, use, name);
    final film = file == null ? null : _filmEnd(file, name, room);
    final ticked = _tickOf([entry], complete: true);
    final isTicked = ticked != null && ticked.$1 != false;
    final framed = entry.isAt(view.frame);
    final row = Container(
      key: framed ? _framed : null,
      padding: const EdgeInsets.symmetric(horizontal: 9),
      decoration: BoxDecoration(
        color: isTicked
            ? look.accentTint
            : framed
            ? look.panelRaised
            : null,
        border: Border.all(
          color: framed && s.activeChat == id
              ? look.accent
              : Colors.transparent,
        ),
        borderRadius: BorderRadius.circular(10),
      ),
      child: _columns(
        room,
        tick: _tick(
          ticked,
          'Choose $name',
          () => store.dispatch(
            TickEntry(
              id,
              entry,
              range: HardwareKeyboard.instance.isShiftPressed,
            ),
          ),
          name: '${entry.share}/${entry.path}',
        ),
        tile: _tile(file?.kind),
        name: ExcludeSemantics(
          child: Column(
            mainAxisAlignment: MainAxisAlignment.center,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Flexible(
                    child: DefaultTextStyle.merge(
                      style: TextStyle(
                        decoration: gone ? TextDecoration.lineThrough : null,
                      ),
                      child: FileName(name, size: 15),
                    ),
                  ),
                  if (tag != null && !room.isNarrow) _tag(tag, good: good),
                ],
              ),
              if (under.isNotEmpty)
                Text(
                  under,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: isFileProblem(use) ? look.problemDetail : look.small,
                ),
            ],
          ),
        ),
        size: ExcludeSemantics(child: Text(size, style: look.small)),
        date: ExcludeSemantics(
          child: Text(day, maxLines: 1, style: look.small),
        ),
        film: film,
        nameWidth: film == null
            ? 0
            : textWidth(context, name, const TextStyle(fontSize: 15)),
        end: end,
      ),
    );
    void open() => store.dispatch(
      OpenEntry(id, entry, beside: HardwareKeyboard.instance.isShiftPressed),
    );
    return Semantics(
      key: ValueKey((entry.spot, folder != null)),
      identifier: ident('files-row', entry.share, entry.path),
      container: true,
      explicitChildNodes: true,
      button: true,
      selected: framed,
      label: [
        name,
        ?tag,
        if (gone) 'taken away',
        kindLook(look, file?.kind).$1,
        size,
        if (day.isNotEmpty) day,
        ?state,
        ?words,
        ?where,
        if (isTicked) 'ticked',
      ].join(', '),
      onTap: open,
      child: InkWell(
        canRequestFocus: false,
        excludeFromSemantics: true,
        borderRadius: BorderRadius.circular(10),
        onTap: open,
        child: row,
      ),
    );
  }

  (Widget?, String?) _folderEnd(FolderInsideDto folder, {required bool isOwn}) {
    final look = Look.of(context);
    if (isOwn) return (Text('yours', style: look.small), 'yours');
    if (folder.files > 0 && folder.here == folder.files) return (_here, 'here');
    if (folder.here == 0) {
      return (const Glyph(Icons.chevron_right, size: 18), null);
    }
    final words = '${folder.here} of ${folder.files} here';
    return (Text(words, style: look.small), words);
  }

  /// What can be played of [file]. One that is still being written cannot.
  PostedFilm? _film(FolderFileDto file) =>
      _folder(file.share)?.own?.written.contains(file.path) ?? false
      ? null
      : store.filmIn(file);

  bool _waitsForHash(FolderFileDto file, PostedFilm? film) =>
      store.isFilmToRead(file) && (!file.own || film != null);

  /// The ways to a film from its line, by the rules of the details. Where there
  /// is no room for both they are in a menu. Null for any other file.
  Widget? _filmEnd(FolderFileDto file, String name, _Room room) {
    final film = _film(file);
    final unread = _waitsForHash(file, film);
    if (film == null && !unread) return null;
    final join = film == null ? 'Watch together' : s.joinFilmLabel(film);
    final ways = [
      (
        label: 'Play',
        said: playLabel(s, name),
        icon: Icons.play_arrow,
        press: () => store.playIn(file),
      ),
      if (unread && s.canStartFilmIn(generalChannel.id))
        (
          label: join,
          said: '$join, $name',
          icon: Icons.groups_outlined,
          press: () => store.watchWhenRead(file),
        )
      else if (film != null && s.canJoinFilm(film))
        (
          label: join,
          said: '$join, $name',
          icon: Icons.groups_outlined,
          press: () => store.watchPosted(film),
        ),
    ];
    if (room == _Room.wide || ways.length == 1) {
      return Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          for (final way in ways)
            Hint.button(
              way.said,
              Icon(way.icon, size: 20),
              way.press,
              visualDensity: VisualDensity.compact,
            ),
        ],
      );
    }
    return Hint.menu(
      'Play or watch $name',
      const Icon(Icons.play_arrow, size: 20),
      (icon) => PopupMenuButton<VoidCallback>(
        tooltip: '',
        style: const ButtonStyle(visualDensity: VisualDensity.compact),
        icon: icon,
        onSelected: (press) => press(),
        itemBuilder: (_) => [
          for (final way in ways)
            PopupMenuItem(
              value: way.press,
              child: Text(way.label, semanticsLabel: way.said),
            ),
        ],
      ),
    );
  }

  /// What stands at the end of a file's line, and how a voice says it.
  (Widget?, String?) _fileEnd(FolderFileDto file, FileUse? use, String name) {
    final look = Look.of(context);
    (Widget?, String?) said(String? words, [List<Widget> buttons = const []]) =>
        (
          Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (words != null) Text(words, style: Look.of(context).small),
              ...buttons,
            ],
          ),
          words,
        );
    if (file.change == FileChangeDto.gone) {
      return said(isHere(use) ? 'your copy stays' : 'no longer there');
    }
    if (s.files.isWaitedFor(file)) {
      return said(null, [
        Hint.button(
          'Cancel $name',
          const Icon(Icons.close, size: 18),
          _on ? () => store.cancelRead(file) : null,
        ),
      ]);
    }
    if (file.own) return said('yours');
    if (isHere(use)) return (_here, 'here');
    if (use != null) {
      final steps = [
        for (final step in _steps(use))
          Hint.button(
            '${step.label} $name',
            Icon(step.icon, size: 18),
            step.press,
          ),
      ];
      if (use.state == FileUseState.fetching) {
        final part = use.file.size == 0
            ? 0.0
            : (use.done / use.file.size).clamp(0.0, 1.0);
        return said('${(part * 100).floor()} %', [
          const SizedBox(width: 8),
          SizedBox.square(
            dimension: 16 * iconScale(context),
            child: ExcludeSemantics(
              child: CircularProgressIndicator(
                value: part,
                strokeWidth: 2.5,
                color: look.accent,
                backgroundColor: look.line,
              ),
            ),
          ),
          ...steps,
        ]);
      }
      return said(
        isFileProblem(use) || use.state == FileUseState.noAccess
            ? null
            : use.state == FileUseState.saving
            ? 'Saving'
            : 'waits',
        steps,
      );
    }
    if (!canTickFile(s.files.can, file)) {
      return (null, null);
    }
    final label = file.olderHere ? 'Update' : 'Get';
    return (
      OffButton(
        off: !_on,
        label: '$label $name',
        child: OutlinedButton(
          style: OutlinedButton.styleFrom(
            minimumSize: Size.zero,
            visualDensity: VisualDensity.standard,
            padding: const EdgeInsets.symmetric(horizontal: 13, vertical: 7),
            shape: RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(8),
            ),
            foregroundColor: file.olderHere ? look.warning : null,
          ),
          onPressed: _on ? () => _getFile(file) : null,
          child: Text(label, semanticsLabel: '$label $name'),
        ),
      ),
      null,
    );
  }

  void _getFile(FolderFileDto file) =>
      store.dispatch(file.hashHex == null ? GetLater(file) : GetFile(file));

  Iterable<FileStep> _steps(FileUse use) => fileSteps(
    store,
    use,
    null,
    elsewhere: s.files.can.load,
  ).where((step) => step.press != null);

  // The bar.

  Widget _bar() {
    final look = Look.of(context);
    final files = s.files, n = files.ticks.length, waits = files.notReady;
    final notes = [
      if (waits > 0) '${waits == 1 ? '1 is' : '$waits are'} not ready yet',
      if (files.lost > 0)
        fileCount(files.lost, 'file has changed', 'files have changed'),
      ?files.problem,
    ];
    return Semantics(
      identifier: 'files-bar',
      container: true,
      explicitChildNodes: true,
      child: Material(
        color: look.panelRaised,
        elevation: 12,
        shape: RoundedRectangleBorder(
          side: BorderSide(color: look.divider),
          borderRadius: BorderRadius.circular(14),
        ),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(18, 10, 10, 10),
          child: Wrap(
            alignment: WrapAlignment.end,
            crossAxisAlignment: WrapCrossAlignment.center,
            spacing: 12,
            runSpacing: 6,
            children: [
              Semantics(
                liveRegion: true,
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    if (n > 0)
                      Text.rich(
                        TextSpan(
                          children: [
                            TextSpan(
                              text: fileCount(n, 'file'),
                              style: const TextStyle(
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                            TextSpan(
                              text: ' · ${byteSize(files.tickedBytes.toInt())}',
                              style: look.small,
                            ),
                          ],
                        ),
                      ),
                    if (notes.isNotEmpty)
                      Text(
                        notes.join('. '),
                        style: look.small.copyWith(color: look.warning),
                      ),
                  ],
                ),
              ),
              _button(
                n > 0 ? 'Clear' : 'Close',
                files.isGetting
                    ? null
                    : () => store.dispatch(const ClearTicks()),
              ),
              if (n > waits)
                _button(
                  files.isRest
                      ? 'Get the other ${n - waits}'
                      : n - waits == 1
                      ? 'Get it'
                      : 'Get them',
                  files.isGetting
                      ? null
                      : () => store.dispatch(const GetTicked()),
                  icon: Icons.download_outlined,
                  main: true,
                ),
            ],
          ),
        ),
      ),
    );
  }

  // The details.

  Widget _details(FolderFileDto file) {
    final look = Look.of(context);
    final waiting = s.files.isWaitedFor(file);
    final film = _film(file);
    final unread = _waitsForHash(file, film);
    final folder = _folder(file.share), owner = _owner(file.share);
    final use = store.useIn(file);
    final day = _day(file.dateMs);
    final inside = file.path.split('/')..removeLast();
    final notes = [
      if (file.change == FileChangeDto.gone)
        '$owner took it away.${isHere(use) ? ' Your copy stays.' : ''}'
      else if (file.olderHere)
        '$owner changed this file. You have the older one. Both can stay.',
      if (waiting) fileAskedFor else ?_rowWords(file, use, owner, folder?.own),
    ];
    Widget fact(String name, String value) => Padding(
      padding: const EdgeInsets.only(top: 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(name, style: Look.of(context).small),
          SelectableText(value, style: const TextStyle(fontSize: 14)),
        ],
      ),
    );
    return Semantics(
      identifier: 'files-details',
      container: true,
      explicitChildNodes: true,
      child: Container(
        decoration: BoxDecoration(
          color: look.panelRaised,
          border: Border(left: BorderSide(color: look.divider)),
        ),
        child: SingleChildScrollView(
          padding: const EdgeInsets.fromLTRB(20, 10, 20, 20),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  _tile(file.kind, size: 64),
                  Hint.button(
                    'Close the details',
                    const Icon(Icons.close, size: 20),
                    () => store.dispatch(CloseDetails(id)),
                  ),
                ],
              ),
              const SizedBox(height: 14),
              Text(
                file.path.split('/').last,
                style: const TextStyle(
                  fontSize: 18,
                  fontWeight: FontWeight.w600,
                ),
              ),
              Text(
                [
                  byteSize(file.size.toInt()),
                  if (day.isNotEmpty) day,
                ].join(' · '),
                style: look.small,
              ),
              for (final note in notes)
                Padding(
                  padding: const EdgeInsets.only(top: 10),
                  child: Text(
                    note,
                    style: TextStyle(
                      fontSize: 14,
                      color: isFileProblem(use) ? look.problem : look.soft,
                    ),
                  ),
                ),
              if (use != null) FileProgress(use),
              const SizedBox(height: 14),
              if (waiting)
                _button(
                  'Cancel',
                  () => store.cancelRead(file),
                  icon: Icons.close,
                )
              else if (canTickFile(s.files.can, file))
                _button(
                  file.olderHere ? 'Get the new one' : 'Get it',
                  () => _getFile(file),
                  icon: Icons.download_outlined,
                  main: true,
                ),
              if (film != null || unread) ...[
                const SizedBox(height: 8),
                _button(
                  'Play',
                  () => store.playIn(file),
                  icon: Icons.play_arrow,
                  said: playLabel(s, file.path.split('/').last),
                ),
                const SizedBox(height: 6),
                if (unread && s.canStartFilmIn(generalChannel.id))
                  _button(
                    'Watch together',
                    () => store.watchWhenRead(file),
                    icon: Icons.groups_outlined,
                  )
                else if (film != null)
                  WatchLines(
                    store: store,
                    film: film,
                    name: file.path.split('/').last,
                    size: file.size.toInt(),
                    isHere: file.own || isHere(use),
                    button: (label, said, press) => SizedBox(
                      width: double.infinity,
                      child: _button(
                        label,
                        press,
                        icon: Icons.groups_outlined,
                        said: said,
                      ),
                    ),
                  ),
                const SizedBox(height: 8),
              ],
              if (use != null)
                for (final step in _steps(use))
                  Padding(
                    padding: const EdgeInsets.only(bottom: 8),
                    child: _button(step.label, step.press, icon: step.icon),
                  ),
              fact('From', owner),
              fact('Folder', [folder?.name ?? '', ...inside].join(' › ')),
              if (use?.savedPath case final path?) fact('Saved as', path),
            ],
          ),
        ),
      ),
    );
  }
}
