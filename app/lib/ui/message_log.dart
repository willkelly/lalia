part of 'pane.dart';

/// An empty local log doesn't tell us whether anyone has posted elsewhere.
class _EmptyGeneral extends StatelessWidget {
  const _EmptyGeneral({required this.store, required this.canOpenSetup});

  final Store store;
  final bool canOpenSetup;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final s = store.state;
    final writable = s.coreStopped == null && s.canSendText(generalChannel.id);
    final invite = writable && canOpenSetup && s.core.networkMemberCount == 1;
    final disconnected =
        writable && !s.online && s.core.networkMemberCount != 1;
    final title = !writable
        ? 'No messages on this device'
        : invite
        ? 'Welcome'
        : disconnected
        ? 'Waiting for a connection'
        : 'Start the conversation';
    return Center(
      child: SingleChildScrollView(
        primary: false,
        padding: const EdgeInsets.all(Lalia.pad),
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 384),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            spacing: 12,
            children: [
              Glyph(
                disconnected ? Icons.cloud_off_outlined : Icons.forum_outlined,
                color: look.accent,
                size: 32,
              ),
              Text(
                title,
                textAlign: TextAlign.center,
                style: const TextStyle(
                  fontSize: 21,
                  fontWeight: FontWeight.bold,
                ),
              ),
              if (writable)
                Text(
                  disconnected
                      ? 'You can post now. Messages sync when a peer connects.'
                      : 'Everyone on this network can read this channel, including people who join later.',
                  textAlign: TextAlign.center,
                  style: TextStyle(color: look.textDim, height: 1.4),
                ),
              if (invite || disconnected)
                FilledButton.tonal(
                  onPressed: s.jump == null
                      ? () => store.dispatch(const OpenNetworkSetup())
                      : null,
                  child: Text(
                    invite ? 'Invite a member' : 'View connections',
                    textAlign: TextAlign.center,
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}

/// A conversation's messages.  It follows the latest line while the
/// model says the conversation is at its end, and otherwise stays where
/// the person left it.
class Log extends StatefulWidget {
  const Log({
    super.key,
    required this.store,
    required this.chat,
    this.canOpenSetup = false,
    this.openingAtBottom = false,
  });

  final Store store;
  final String chat;
  final bool canOpenSetup;
  // An immutable opening page ending at the bookmark or live edge.
  // Lay out from that row, without painting a provisional scroll offset.
  final bool openingAtBottom;

  @override
  State<Log> createState() => _LogState();
}

class _LogEntry {
  final key = GlobalKey();
  final body = GlobalKey();
  List<({int start, GlobalKey key})>? paragraphs;
  final nick = GlobalKey();
  final insets = <int, GlobalKey>{};
  _CodePlaces? code;
  List<BookCache>? books;
  final opacity = ValueNotifier<double>(0);
  late final attribution = Animation<double>.fromValueListenable(opacity);
  bool fadingNick = false;

  bool get nickVisible => !fadingNick || opacity.value > 0;
}

/// Tells when one half of the log has been laid out. Only then may the
/// heights of its rows be read.
class _LogRows extends SliverChildBuilderDelegate {
  const _LogRows(
    super.builder, {
    required super.childCount,
    super.findChildIndexCallback,
    required this.onLayout,
  });

  final VoidCallback onLayout;

  @override
  void didFinishLayout(int firstIndex, int lastIndex) => onLayout();
}

/// Flutter puts in one missing row per layout when a half comes to its start
/// and the rows on the way are higher than they were. A dozen of them use up
/// the layouts that a viewport may take. So the rest goes in at once.
class _RenderLogRows extends RenderSliverList {
  _RenderLogRows({required super.childManager});

  @override
  void performLayout() {
    super.performLayout();
    final by = geometry!.scrollOffsetCorrection;
    if (by == null) return;
    var above = 0.0;
    while (indexOf(firstChild!) > 0) {
      final row = insertAndLayoutLeadingChild(
        constraints.asBoxConstraints(),
        parentUsesSize: true,
      )!;
      above += paintExtentOf(row);
      (row.parentData! as SliverMultiBoxAdaptorParentData).layoutOffset = 0;
    }
    if (above > 0) {
      geometry = SliverGeometry(scrollOffsetCorrection: by + above);
    }
  }
}

class _LogList extends SliverList {
  const _LogList({super.key, required super.delegate});

  @override
  RenderSliverList createRenderObject(BuildContext context) =>
      _RenderLogRows(childManager: context as SliverMultiBoxAdaptorElement);
}

/// Puts the line that is read back in its place within the layout, before
/// anything is painted. A viewport that finds no rest reports it itself.
class _LogPosition extends ScrollPositionWithSingleContext {
  _LogPosition(
    this.log, {
    required super.physics,
    required super.context,
    super.oldPosition,
  }) : super(keepScrollOffset: false);

  final _LogState log;

  // A half that had guessed the heights of its rows moves the view with
  // them. That is not the reader scrolling.
  @override
  void correctBy(double correction) {
    super.correctBy(correction);
    log._corrected(correction);
  }

  // Flutter's own bounds would not let the split be lower than the top.
  @override
  bool applyContentDimensions(double _, double _) {
    final (min, max) = log._bounds(this);
    var to = log._wanted(this, max);
    // A touch may pull the list past its end.
    final pulled =
        hasContentDimensions &&
        (pixels < minScrollExtent || pixels > maxScrollExtent);
    if (to != pixels || !pulled) to = to.clamp(min, max);
    if ((to - pixels).abs() > .001) {
      log._corrected(to - pixels);
      correctPixels(to);
      return false;
    }
    if (!super.applyContentDimensions(min, max)) return false;
    log._laidOut(this);
    return true;
  }
}

/// Flutter's own viewport brings something in the upper half into view by its
/// lower edge where the upper one is asked for, so it ends outside the view.
class _LogViewport extends RenderViewport {
  _LogViewport({
    required super.crossAxisDirection,
    required super.offset,
    super.cacheExtent,
  });

  @override
  RevealedOffset getOffsetToReveal(
    RenderObject target,
    double alignment, {
    Rect? rect,
    Axis? axis,
  }) {
    final at = MatrixUtils.transformRect(
      target.getTransformTo(this),
      rect ?? target.paintBounds,
    );
    final top = (size.height - at.height) * alignment;
    return RevealedOffset(
      offset: offset.pixels + at.top - top,
      rect: at.translate(0, top - at.top),
    );
  }
}

class _LogViewportWidget extends Viewport {
  _LogViewportWidget({
    required super.offset,
    super.center,
    super.cacheExtent,
    super.slivers,
  });

  @override
  RenderViewport createRenderObject(BuildContext context) => _LogViewport(
    crossAxisDirection: Viewport.getDefaultCrossAxisDirection(
      context,
      axisDirection,
    ),
    offset: offset,
    cacheExtent: cacheExtent,
  );
}

class LogScrollView extends CustomScrollView {
  const LogScrollView({
    super.key,
    super.controller,
    super.center,
    super.slivers,
  });

  @override
  Widget buildViewport(
    BuildContext context,
    ViewportOffset offset,
    AxisDirection axisDirection,
    List<Widget> slivers,
  ) => _LogViewportWidget(
    offset: offset,
    center: center,
    cacheExtent: cacheExtent,
    slivers: slivers,
  );
}

class _LogController extends ScrollController {
  _LogController(this.log) : super(keepScrollOffset: false);

  final _LogState log;

  @override
  ScrollPosition createScrollPosition(
    ScrollPhysics physics,
    ScrollContext context,
    ScrollPosition? oldPosition,
  ) => _LogPosition(
    log,
    physics: physics,
    context: context,
    oldPosition: oldPosition,
  );
}

/// Where a row wants to stand: the place of its top, given the height of
/// the view and its own.
typedef _Aim = ({LogPosition row, double Function(double, double) top});

/// The list is two halves that meet at [_split]: rows before it grow
/// upwards, rows after it downwards. So rows that come and go at the far
/// ends move nothing. What changes between the split and the line that is
/// read is made up for by [_LogPosition].
class _LogState extends State<Log> with _TranscriptSelection {
  late final _scroll = _LogController(this)..addListener(_onScroll);

  Conv get _conv => widget.store.state.conv(widget.chat);

  @override
  void initState() {
    super.initState();
    _settle();
  }

  @override
  void didUpdateWidget(Log old) {
    super.didUpdateWidget(old);
    if (old.chat != widget.chat || old.store != widget.store) {
      for (final entry in _entries.values) {
        entry.code = null;
        entry.books = null;
      }
    }
    _settle();
  }

  @override
  void dispose() {
    _scroll.dispose();
    _selectedName = null;
    for (final entry in _entries.values) {
      entry.opacity.dispose();
    }
    super.dispose();
  }

  @override
  final Map<LogPosition, _LogEntry> _entries = {};
  _LogEntry? _edge;
  _LogEntry? _selectedName;

  // A selection can outlive the layout or edge that exposed the name.
  @override
  void _showSelectedName(_LogEntry? next) {
    if (_selectedName == next) return;
    if (_selectedName != _edge) _selectedName?.opacity.value = 0;
    _selectedName = next;
    next?.opacity.value = 1;
  }

  /// The rows of the last build, and the place of each.
  List<LogPosition> _order = const [];
  Map<LogPosition, int> _index = const {};

  /// The rows before this place are in the first half. It may lie outside
  /// the rows: the places between are empty.
  int _split = 0;
  final _halves = [GlobalKey(), GlobalKey()];

  /// Top, below the split, and height of each message laid out, per half.
  final _tops = [
    <LogPosition, ({double top, double height})>{},
    <LogPosition, ({double top, double height})>{},
  ];

  bool _atEnd = true;
  double _end = 0;

  /// Where the next layout goes: to the end, or to a row.
  bool _toEnd = false;
  _Aim? _aim;
  bool _spaceAbove = false;

  /// The row that keeps its place, and where the view was then.
  ({LogPosition row, double top, double height, double pixels})? _line;

  RenderSliverList? _list(int half) =>
      _halves[half].currentContext?.findRenderObject() as RenderSliverList?;

  @override
  Iterable<(int, RenderBox)> get _children sync* {
    if (_list(0) case final list?) {
      for (var c = list.lastChild; c != null; c = list.childBefore(c)) {
        yield (_split - 1 - list.indexOf(c), c);
      }
    }
    if (_list(1) case final list?) {
      for (var c = list.firstChild; c != null; c = list.childAfter(c)) {
        yield (_split + list.indexOf(c), c);
      }
    }
  }

  void _halfLaidOut(int half) {
    final list = _list(half)!;
    final tops = _tops[half]..clear();
    for (var c = list.firstChild; c != null; c = list.childAfter(c)) {
      final i = half == 0
          ? _split - 1 - list.indexOf(c)
          : _split + list.indexOf(c);
      if (i < 0 || i >= _order.length) continue;
      final box = _entries[_order[i]]?.key.currentContext?.findRenderObject();
      if (box is! RenderBox) continue;
      // Notes and the day stand above the message in the same row.
      final above = box.localToGlobal(Offset.zero, ancestor: c).dy;
      final offset = list.childScrollOffset(c)!;
      tops[_order[i]] = (
        top: above + (half == 0 ? -offset - c.size.height : offset),
        height: c.size.height - above,
      );
    }
  }

  /// Where a message stands in the view, if it has been laid out.
  ({double top, double height})? _place(LogPosition row, ScrollPosition p) {
    final at = _tops[0][row] ?? _tops[1][row];
    return at == null ? null : (top: at.top - p.pixels, height: at.height);
  }

  /// The same, if any of it is on screen.
  ({double top, double height})? _onScreen(LogPosition row, ScrollPosition p) {
    final at = _place(row, p);
    return at != null &&
            at.height > 0 &&
            at.top < p.viewportDimension &&
            at.top + at.height > 0
        ? at
        : null;
  }

  /// Nearer to a message that the last layout did not reach: rows below it that
  /// grow, all of them in a narrower window, push it out of the range. The last
  /// row on its side goes just past the other edge, and the next layout goes on
  /// from there.
  double _towards(LogPosition row, ScrollPosition p) {
    final to = _index[row];
    final laidOut = {..._tops[0], ..._tops[1]};
    if (to == null || laidOut.isEmpty) return p.pixels;
    int away(LogPosition other) => to - _index[other]!;
    final near = laidOut.keys.reduce(
      (a, b) => away(a).abs() <= away(b).abs() ? a : b,
    );
    final (:top, :height) = laidOut[near]!;
    return away(near) > 0 ? top + height : top - p.viewportDimension;
  }

  double _extent(int half) => _halves[half].currentContext!
      .findAncestorRenderObjectOfType<RenderSliverPadding>()!
      .geometry!
      .scrollExtent;

  /// Rows that fit on the screen need no scrolling and stand at the bottom.
  /// Only below the last message read before a restart, the first new one
  /// stays out of sight.
  (double, double) _bounds(ScrollPosition p) {
    final view = p.viewportDimension, most = _extent(1) - view;
    final least = min(most, -_extent(0));
    return (_spaceAbove ? min(-view, least) : least, most);
  }

  double _wanted(ScrollPosition p, double max) {
    if (_toEnd) return max;
    if (_aim case final aim?) {
      final at = _place(aim.row, p);
      if (at == null) return p.pixels;
      return p.pixels + at.top - aim.top(p.viewportDimension, at.height);
    }
    // Not the end itself: a slow drag starts by leaving it by a pixel.
    if (_atEnd) return p.pixels + max - _end;
    final line = _line;
    if (line == null) return p.pixels;
    // What the reader scrolled since then stays.
    final scrolled = p.pixels - line.pixels;
    final at = _place(line.row, p);
    if (at == null) {
      final top = line.top - scrolled;
      final gone = top >= p.viewportDimension || top + line.height <= 0;
      return gone ? p.pixels : _towards(line.row, p);
    }
    // A paragraph may now be shorter than its part above the edge. Then
    // its last lines stay.
    final top = line.top + at.height > 0
        ? line.top
        : min(0.0, line.top + line.height - at.height);
    return p.pixels + at.top - (top - scrolled);
  }

  /// The view has moved, but the reader has not scrolled.
  void _corrected(double by) {
    _end += by;
    if (_line case final line?) {
      _line = (
        row: line.row,
        top: line.top,
        height: line.height,
        pixels: line.pixels + by,
      );
    }
  }

  void _laidOut(ScrollPosition p) {
    _toEnd = false;
    _aim = null;
    _end = p.maxScrollExtent;
    LogPosition? edge, whole, part;
    for (final row in _tops[0].keys.toList().reversed.followedBy(
      _tops[1].keys,
    )) {
      if (edge == null && _place(row, p)!.top >= 0) edge = row;
      if (_onScreen(row, p) case final at?) {
        part ??= row;
        if (at.top > -endSlack) whole ??= row;
      }
    }
    _showEdge(edge == null ? null : _entries[edge]);
    final row = whole ?? part;
    if (row == null) {
      _line = null;
    } else {
      final at = _place(row, p)!;
      _line = (row: row, top: at.top, height: at.height, pixels: p.pixels);
    }
    _settle();
  }

  /// Only the two names changing places need to repaint; no message
  /// rebuilds on scroll.
  void _showEdge(_LogEntry? next) {
    if (_edge == next) return;
    if (_edge != _selectedName) _edge?.opacity.value = 0;
    _edge = next;
    _edge?.opacity.value = 1;
  }

  /// Goes on from other [rows]: the line that is read keeps its slot in the
  /// list, or a row next to it if it is gone.
  void _follow(List<Row> rows) {
    final order = [for (final row in rows) _position(row)];
    final index = {for (final (i, row) in order.indexed) row: i};
    final old = _order, was = _index;
    final slot = _nextToSplit(index);
    // Where the reader is, or is about to be taken.
    final line = _aim?.row ?? _line?.row;
    LogPosition? held;
    if (_atEnd || line == null) {
      held = old.reversed.where(index.containsKey).firstOrNull;
    } else {
      final from = was[line]!;
      held =
          old.skip(from).where(index.containsKey).firstOrNull ??
          old.take(from).toList().reversed.where(index.containsKey).firstOrNull;
      final p = _scroll.position;
      if (held != null && held != line) {
        final at = _onScreen(held, p);
        _line = null;
        if (at == null) {
          _aim = (row: held, top: (_, _) => 0);
        } else {
          _line = (row: held, top: at.top, height: at.height, pixels: p.pixels);
        }
      }
    }
    _order = order;
    _index = index;
    _entries.removeWhere((row, entry) {
      if (index[row] case final i?) {
        if (entry.code?.text != rows[i].text) entry.code = null;
        return false;
      }
      if (_edge == entry) _edge = null;
      entry.opacity.dispose();
      return true;
    });
    if (held == null) {
      _toEnd = true;
      _line = null;
      _aim = null;
      _startAt(order.length, was);
    } else if (_aim != null) {
      _goTo(held, _aim!.top, was);
    } else {
      final row = slot ?? held;
      _splitAt(index[row]! + _split - was[row]!, was);
    }
  }

  /// The row on screen next to the split, of those in [left]. While it keeps
  /// its slot, rows that come between it and the reader push no row that is
  /// seen into the other half, where it would lose its open menu.
  LogPosition? _nextToSplit(Map<LogPosition, int> left) {
    if (!_scroll.hasClients) return null;
    final p = _scroll.position;
    int away(LogPosition row) {
      final i = _index[row]!;
      return i < _split ? _split - 1 - i : i - _split;
    }

    final seen = {..._tops[0], ..._tops[1]}.keys
        .where((row) => left.containsKey(row) && _index.containsKey(row))
        .where((row) => _onScreen(row, p) != null);
    return seen.isEmpty
        ? null
        : seen.reduce((a, b) => away(a) <= away(b) ? a : b);
  }

  /// A row that changes halves is drawn anew. Moved with its key it throws
  /// when a tooltip of it is open.
  void _splitAt(int split, Map<LogPosition, int> was) {
    for (final row in _entries.keys.toList()) {
      if ((was[row]! < _split) == (_index[row]! < split)) continue;
      final old = _entries[row]!;
      final next = _entries[row] = _LogEntry()
        ..code = old.code
        ..books = old.books
        ..opacity.value = old.opacity.value;
      if (_edge == old) _edge = next;
      if (_selectedName == old) _selectedName = next;
      old.opacity.dispose();
    }
    _split = split;
    // Without another row on screen a half would keep its old end until the
    // next scroll, and a long drag would stop there. No test holds this: in
    // all of them a row asked for the layout itself.
    _list(0)?.markNeedsLayout();
    _list(1)?.markNeedsLayout();
  }

  /// Starts the next layout at a row, however far away it is.
  void _goTo(
    LogPosition row,
    double Function(double view, double row) top, [
    Map<LogPosition, int>? was,
  ]) {
    _atEnd = _toEnd = _spaceAbove = false;
    _aim = (row: row, top: top);
    _startAt(_index[row]!, was);
  }

  void _goToEnd() {
    _atEnd = _toEnd = true;
    _spaceAbove = false;
    _aim = null;
    _startAt(_order.length);
  }

  void _startAt(int split, [Map<LogPosition, int>? was]) {
    _splitAt(split, was ?? _index);
    if (!_scroll.hasClients) return;
    final p = _scroll.position as _LogPosition;
    if (p.isScrollingNotifier.value) p.goIdle();
    p.correctPixels(p.hasViewportDimension ? -p.viewportDimension : 0);
  }

  /// A row that is asked for begins above the middle, a long one at the top.
  static double _inSight(double view, double row) => max(0, .3 * (view - row));

  void _reveal(Row row) {
    final position = _position(row);
    if (!_index.containsKey(position)) return;
    widget.store.dispatch(Scrolled(widget.chat, atEnd: false));
    setState(() => _goTo(position, _inSight));
  }

  /// Goes where the model asks. What it is told when that has been done.
  final _done = <UiEvent>[];

  /// The match and the request to show a file that this log has answered.
  LogPosition? _found;
  int _shown = 0;
  bool _opening = true;

  void _goWhereAsked(UiState s, List<Row> rows, LogPosition? match) {
    final conv = _conv;
    if (conv.restoreAnchor != null ||
        conv.catchUp != null ||
        _opening && !conv.atEnd) {
      final anchor =
          conv.restoreAnchor ??
          (conv.catchUp == null ? widget.store.paneAnchors[widget.chat] : null);
      final id = anchor?.id ?? conv.catchUp;
      final target = rows.where((r) => _anchorId(r) == id).firstOrNull;
      if (target == null) {
        _goToEnd();
      } else if (anchor != null) {
        final top = anchor.top.toDouble();
        _goTo(_position(target), (_, row) => max(top, 1 - row));
      } else {
        _goTo(_position(target), (view, row) => view - row);
        _spaceAbove = true;
      }
    } else if (_opening || conv.atEnd && !_atEnd && !s.loading(widget.chat)) {
      _goToEnd();
    }
    _opening = false;
    _atEnd = _atEnd && conv.atEnd;
    if (match != _found) {
      _found = match;
      if (_index.containsKey(match)) _goTo(match!, _inSight);
    }
    if (conv.jump case final to? when !s.loading(widget.chat)) {
      // A message that is gone has left its place.
      final there = s.core.loadedPart(widget.chat)?.older ?? 0;
      _goTo(
        _index.containsKey(to)
            ? to
            : _position(rows[min(there, rows.length - 1)]),
        _inSight,
      );
      _done.add(Jumped(widget.chat));
    }
    if (s.revealDiscord[widget.chat] case final id?) {
      if (s.row(widget.chat, id) case final row?) {
        _goTo(_position(row), _inSight);
        _done.add(DiscordRevealed(id));
      }
    }
    final wanted = s.reveal;
    if (wanted == null ||
        wanted.chat != widget.chat ||
        s.revealToken == _shown) {
      return;
    }
    final card = s.file(wanted);
    final post = card == null ? null : s.filePost(card);
    if (post == null || !_index.containsKey(_position(post))) return;
    _shown = s.revealToken;
    _goTo(_position(post), _inSight);
    _done.add(FileRevealed(_shown));
  }

  /// What stands beyond the last row on one side. More rows are on their way
  /// long before anybody comes there.
  Widget? _loadNote({required bool older}) {
    final s = widget.store.state;
    final part = s.core.loadedPart(widget.chat);
    if (part == null) return null;
    final failure = part.failure;
    final more = older ? part.hasOlder : part.hasNewer;
    if (!more && !older) return null;
    final failed = failure != null && (more || _order.isEmpty);
    final prepared = part.prepared;
    // Below the rows it is as high as one line. So one message that takes its
    // place is enough to fill it, and the text above does not sink.
    return Container(
      padding: EdgeInsets.symmetric(vertical: older ? Lalia.gap : 0),
      constraints: BoxConstraints(
        minHeight: older ? 0 : lineHeight * lineScale(context),
      ),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        mainAxisAlignment: MainAxisAlignment.center,
        children: [
          Text(
            failed
                ? 'Could not load messages: $failure'
                // The core says that there is more until all is prepared.
                : more && prepared != null
                ? 'Lalia is preparing '
                      '${_order.isEmpty
                          ? 'the'
                          : older
                          ? 'older'
                          : 'newer'} messages '
                      '(${(prepared * 100).floor()}%)…'
                      '${part.stopped == null ? '' : '\n${part.stopped}'}'
                : more
                ? 'Loading messages…'
                : 'This is the beginning of ${s.labelName(widget.chat)}.',
            textAlign: TextAlign.center,
            style: TextStyle(fontSize: 13, color: Look.of(context).soft),
          ),
          if (failed)
            TextButton(
              onPressed: () => widget.store.dispatch(LoadAgain(widget.chat)),
              child: const Text('Try again'),
            ),
        ],
      ),
    );
  }

  Snapshot? _core;

  /// Whether these are the rows that the core has now. What it said since of
  /// other chats did not build this log again.
  bool get _current {
    final core = widget.store.state.core;
    if (_core case final drawn? when drawn.rev != core.rev) {
      if (core.changedChats(drawn)?.contains(widget.chat) != false) {
        return false;
      }
      _core = core;
    }
    return _core != null;
  }

  @override
  LogPosition _position(Row row) => widget.store.state.positionOf(row);

  String _anchorId(Row row) =>
      row.discord == null ? row.eventId ?? row.id : row.id;

  bool _settling = false;

  /// Tells the model where the reader is, once this frame is painted.
  void _settle() {
    if (_settling || widget.openingAtBottom) return;
    _settling = true;
    SchedulerBinding.instance.addPostFrameCallback((_) {
      _settling = false;
      if (!mounted || !_scroll.hasClients || _order.isEmpty) return;
      // On the way to other rows. Where these stand means nothing.
      if (_leaving) return;
      final p = _scroll.position;
      final still = !p.isScrollingNotifier.value;
      if (_atEnd && still && p.pixels < p.maxScrollExtent) {
        _scroll.jumpTo(p.maxScrollExtent);
      }
      // A layout brings the reader to the end when all below fits on the
      // screen, but it never takes them away from it.
      _tellPlace(atEnd: _atEnd || _nearEnd);
      final done = _done.toList();
      _done.clear();
      done.forEach(widget.store.dispatch);
      // Rows that only pass by are not read.
      if (still && mounted) _reportDisplay();
      if (mounted) _loadMore();
    });
  }

  /// Whether the latest rows or those of a jump have been asked for, and these
  /// are others.
  bool get _leaving {
    final s = widget.store.state;
    return s.loading(widget.chat) &&
        (_conv.jump != null || _conv.at == null && !_atEnd);
  }

  /// Asks for other rows before the reader comes to the last one here.
  void _loadMore() {
    final s = widget.store.state;
    final part = s.core.loadedPart(widget.chat);
    if (part == null || part.failure != null || part.prepared != null) return;
    final drawn = [
      for (final half in _tops)
        for (final row in half.keys) _index[row]!,
    ]..sort();
    final shown = [
      for (final i in drawn)
        if (_onScreen(_order[i], _scroll.position) != null) i,
    ];
    if (shown.isEmpty) return;
    final count = shown.last - shown.first + 1;
    if (s.loading(widget.chat)) {
      // A reader can go on, past the rows that the answer will have.
      final middle = (shown.first + shown.last) ~/ 2;
      final wished = _rows.indexWhere((row) => row.place == _conv.at);
      final reach = (_conv.limit ?? part.limit) ~/ 2 - count;
      if (!_atEnd && wished >= 0 && (middle - wished).abs() > reach) {
        widget.store.dispatch(
          LoadAround(widget.chat, _rows[middle].place, count),
        );
      }
      return;
    }
    if (!part.fits(count) ||
        !_atEnd && _conv.at == null ||
        part.hasOlder && drawn.first < count ||
        part.hasNewer && _order.length - 1 - drawn.last < count) {
      final middle = _atEnd
          ? null
          : _rows[(shown.first + shown.last) ~/ 2].place;
      // Asking for what is here would only draw the next frame, for ever.
      if (middle == _conv.at && part.fits(count)) return;
      widget.store.dispatch(LoadAround(widget.chat, middle, count));
    }
  }

  bool get _nearEnd =>
      _scroll.position.maxScrollExtent - _scroll.position.pixels < endSlack &&
      widget.store.state.core.loadedPart(widget.chat)?.hasNewer != true;

  void _onScroll() {
    if (!widget.openingAtBottom && !_leaving) _tellPlace(atEnd: _nearEnd);
  }

  void _tellPlace({required bool atEnd}) {
    _atEnd = atEnd;
    if (atEnd) _spaceAbove = false;
    if (_line case final line? when !atEnd) {
      widget.store.paneAnchors[widget.chat] = (
        id: _anchorId(_rows[_index[line.row]!]),
        top: _place(line.row, _scroll.position)!.top.round(),
      );
    }
    final conv = _conv;
    if (atEnd == conv.atEnd &&
        conv.restoreAnchor == null &&
        conv.catchUp == null) {
      return;
    }
    widget.store.dispatch(Scrolled(widget.chat, atEnd: atEnd));
  }

  /// Each visible edit is seen independently. Only the last visible row
  /// in log order can advance the ordinary writer marks.
  void _reportDisplay() {
    final s = widget.store.state;
    if (!s.canReportEdits(widget.chat) ||
        !_current ||
        ModalRoute.of(context)?.isCurrent == false) {
      return;
    }
    widget.store.reportEdits([
      for (final half in _tops)
        for (final position in half.keys)
          if (_onScreen(position, _scroll.position) != null)
            _rows[_index[position]!],
    ]);
    if (!s.canReportDisplay(widget.chat)) return;
    for (final row in s.core.rows.reversed) {
      if (row.chat != widget.chat || s.endAt(row) == null) continue;
      if (_onScreen(_position(row), _scroll.position) == null) continue;
      if (s.shouldReportDisplay(row)) widget.store.dispatch(Displayed(row));
      return;
    }
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final s = widget.store.state;
    final rows = s.rowsOf(widget.chat);
    _updateTranscript(s, rows);
    final changed =
        s.core.networkId == null ||
        _core?.rev != s.core.rev ||
        rows.length != _order.length;
    _core = s.core;
    if (changed) _follow(rows);
    final search = s.finding;
    final back = s.mentionReturn;
    final match = back?.chat == widget.chat
        ? back?.target
        : search?.chat == widget.chat
        ? search?.target
        : null;
    if (rows.isEmpty) {
      _opening = true;
      _line = null;
    } else {
      _goWhereAsked(s, rows, match);
    }
    if (rows.isEmpty) {
      final part = s.core.loadedPart(widget.chat);
      if (part?.prepared != null) {
        return Center(child: _loadNote(older: true));
      }
      final account = s.isDirect(widget.chat)
          ? widget.chat.substring(1)
          : s.chat(widget.chat)?.person;
      if (account != null) {
        return Center(
          child: Text(
            s.core.dmBlocked(account)
                ? s.blockedHint('@$account')
                : !s.canMessage(account)
                ? 'Direct messages unavailable. Your draft stays here.'
                : s.directPresence(widget.chat)?.connected == true
                ? 'Send a private message to ${s.labelName(widget.chat)}.'
                : 'Private messages wait for a connection to this member.',
            textAlign: TextAlign.center,
            style: TextStyle(fontSize: 13, color: look.soft),
          ),
        );
      }
      if (part?.failure != null) {
        return Center(child: _loadNote(older: true));
      }
      if (s.isNative(widget.chat) && !s.listed(widget.chat)) {
        return Center(
          child: Text(
            'Conversation unavailable. Your draft stays here.',
            textAlign: TextAlign.center,
            style: TextStyle(fontSize: 13, color: look.soft),
          ),
        );
      }
      if (s.isDiscord(widget.chat)) {
        final page = s.core.discordChannels?[widget.chat];
        return Center(
          child: Text(
            page == null || !page.loaded && s.coreStopped != null
                ? 'Discord history unavailable'
                : page.loaded
                ? 'No Discord messages'
                : 'Loading Discord history…',
            style: TextStyle(fontSize: 13, color: look.soft),
          ),
        );
      }
      if (s.core.networkId != null &&
          widget.chat == generalChannel.id &&
          s.listed(widget.chat)) {
        return _EmptyGeneral(
          store: widget.store,
          canOpenSetup: widget.canOpenSetup,
        );
      }
      // On one line, and smaller where the log has no room for that.
      return Center(
        child: FittedBox(
          fit: BoxFit.scaleDown,
          child: Text(
            'Start the conversation',
            style: TextStyle(fontSize: 12, color: look.soft),
          ),
        ),
      );
    }
    final side = _logSide(context);
    final end = logPadding / 2 * lineScale(context);
    // Bring the existing left inset inside the hit-test area. A star
    // shares the first line without changing the message's constraints.
    final margin = widget.store.extensionsAvailable ? side : 0.0;
    Widget inset(Widget child) => margin == 0
        ? child
        : Padding(
            padding: EdgeInsets.only(left: margin),
            child: child,
          );
    Widget? note(bool older) {
      final child = _loadNote(older: older);
      return child == null ? null : inset(child);
    }

    late final selection = look.transcriptSelection(called: false);
    late final calledSelection = look.transcriptSelection(called: true);
    Widget half(int half) {
      final look = Look.of(context);
      final before = half == 0;
      return SliverPadding(
        key: ValueKey(before),
        padding: EdgeInsets.fromLTRB(
          side - margin,
          before ? end : 0,
          side,
          before || widget.openingAtBottom ? 0 : end,
        ),
        sliver: _LogList(
          key: _halves[half],
          delegate: _LogRows(
            (context, index) {
              final i = before ? _split - 1 - index : _split + index;
              if (i < 0 || i >= rows.length) return const SizedBox.shrink();
              final row = rows[i];
              final position = _position(row);
              final entry = _entries.putIfAbsent(position, _LogEntry.new);
              final key = entry.key;
              final day = _divider(i);
              final Widget message;
              if (row.gap case final reason?) {
                message = Semantics(
                  key: key,
                  identifier: ident('gap', row.chat, row.id),
                  container: true,
                  child: Text(
                    switch (reason) {
                      'missing' when row.chat == generalChannel.id =>
                        'Message not yet fetched',
                      'missing' => 'Message unavailable',
                      'pending' => 'Position not yet verified',
                      'author' => 'Author unknown',
                      'unsupported' => 'Unsupported message. Update Lalia.',
                      'damaged' => 'Damaged message',
                      'deleted' => 'Message deleted',
                      _ => 'History unavailable',
                    },
                    strutStyle: logStrut,
                    style: TextStyle(fontSize: 13, color: look.soft),
                  ),
                );
              } else {
                message = _highlight(
                  entry,
                  i,
                  row.namesMe || row.answersMe ? calledSelection : selection,
                  child: MessageLine._(
                    key: ValueKey(ident('msg', widget.chat, position.id)),
                    entry: entry,
                    store: widget.store,
                    row: row,
                    parts: _insets(widget.store, row),
                    previous:
                        i > 0 && day == null && _continues(rows[i - 1], row)
                        ? rows[i - 1]
                        : null,
                    onReveal: _reveal,
                  ),
                );
              }
              final content = inset(
                ColoredBox(
                  color: position == match
                      ? look.accentTint
                      : Colors.transparent,
                  child: message,
                ),
              );
              // The sliver counts exactly one child per log position.
              // Keep the message's own bounds for visibility and selection.
              return Column(
                key: ValueKey(position),
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  if (row.directGap case final gap?)
                    inset(
                      Semantics(
                        container: true,
                        identifier: ident('direct-gap', row.chat, position.id),
                        child: Text(
                          switch (gap.missing) {
                            1 =>
                              '1 earlier message from this device not received',
                            final n? =>
                              '$n earlier messages from this device not received',
                            null when gap.conflict =>
                              'Message order unavailable',
                            null => 'Earlier message history unavailable',
                          },
                          strutStyle: logStrut,
                          style: TextStyle(fontSize: 13, color: look.soft),
                        ),
                      ),
                    ),
                  if (i == 0) ?note(true),
                  if (day != null) inset(_dateDivider(context, day)),
                  if (margin == 0)
                    content
                  else
                    Stack(
                      fit: StackFit.passthrough,
                      children: [
                        content,
                        if (widget.store.markedBy(row) case final name?)
                          Positioned(
                            left: 0,
                            top: 0,
                            width: margin,
                            height: lineHeight * lineScale(context),
                            child: _ExtensionMark(name),
                          ),
                      ],
                    ),
                  if (i == rows.length - 1) ?note(false),
                ],
              );
            },
            childCount: max(0, before ? _split : rows.length - _split),
            // Rows move within their half as a unit. Reparenting just the
            // GlobalKey during layout can detach an open tooltip.
            findChildIndexCallback: (key) {
              final i = key is ValueKey<LogPosition> ? _index[key.value] : null;
              if (i == null || (i < _split) != before) return null;
              return before ? _split - 1 - i : i - _split;
            },
            onLayout: () => _halfLaidOut(half),
          ),
        ),
      );
    }

    return _selectable(
      NotificationListener<ScrollEndNotification>(
        onNotification: (_) {
          _settle();
          return false;
        },
        child: LogScrollView(
          controller: _scroll,
          center: const ValueKey(false),
          slivers: [half(0), half(1)],
        ),
      ),
    );
  }
}
