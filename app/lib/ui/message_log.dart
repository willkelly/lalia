part of 'pane.dart';

/// An empty local log doesn't tell us whether anyone has posted elsewhere.
class _EmptyGeneral extends StatelessWidget {
  const _EmptyGeneral({required this.store, required this.canOpenSetup});

  final Store store;
  final bool canOpenSetup;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final writable = s.coreStopped == null && s.canSendText(generalChannel.id);
    final invite = writable && canOpenSetup && s.core.networkMemberCount == 1;
    final disconnected =
        writable && !s.online && s.core.networkMemberCount != 1;
    final title = !writable
        ? 'No messages on this device'
        : invite
        ? 'Welcome to General'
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
                color: Lalia.accent,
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
                      : 'Everyone on this network can read General, including people who join later.',
                  textAlign: TextAlign.center,
                  style: const TextStyle(color: Lalia.textDim, height: 1.4),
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
  final nick = GlobalKey();
  final links = <int, GlobalKey>{};
  final opacity = ValueNotifier<double>(0);
  late final attribution = Animation<double>.fromValueListenable(opacity);
  bool fadingNick = false;

  bool get nickVisible => !fadingNick || opacity.value > 0;
}

// Layout knows the actual heights, including wrapped messages and cards.
// Update the edge before paint, even on the first frame or a history jump.
class _LogRows extends SliverChildBuilderDelegate {
  const _LogRows(
    super.builder, {
    required super.childCount,
    super.findChildIndexCallback,
    required this.onLayout,
  });

  final ValueChanged<int> onLayout;

  @override
  void didFinishLayout(int firstIndex, int lastIndex) => onLayout(firstIndex);
}

class _LogState extends State<Log> with _TranscriptSelection {
  late final ScrollController _scroll;

  Conv get _conv => widget.store.state.conv(widget.chat);

  @override
  void initState() {
    super.initState();
    _scroll = ScrollController(
      initialScrollOffset: _conv.atEnd ? 0 : _conv.scroll,
    )..addListener(_onScroll);
    _follow();
    _showFile();
  }

  @override
  void didUpdateWidget(Log old) {
    super.didUpdateWidget(old);
    _follow();
    _showFile();
  }

  /// The request to show a file's post that this log has answered.
  int _shown = 0;

  // A page replaces only some rows, so preserving a visible native row
  // or following the end would often leave the entire new page offscreen.
  void _showDiscord(Row row) {
    final position = _position(row);
    if (_seeking == position) return;
    _seeking = position;
    SchedulerBinding.instance.addPostFrameCallback((_) {
      if (!mounted || _seeking != position) return;
      if (widget.store.state.revealDiscord[widget.chat] != row.id) {
        _seeking = null;
        return;
      }
      _reveal(row);
      widget.store.dispatch(DiscordRevealed(row.id));
    });
  }

  /// W02: brings the post of the file the model wants shown into view,
  /// once it is among the rows, and tells the model it has.
  void _showFile() {
    final s = widget.store.state;
    final wanted = s.reveal;
    final token = s.revealToken;
    if (wanted == null || wanted.chat != widget.chat || token == _shown) return;
    final card = s.file(wanted);
    final post = card == null ? null : s.filePost(card);
    if (post == null) return;
    _shown = token;
    SchedulerBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _reveal(post);
      widget.store.dispatch(FileRevealed(token));
    });
  }

  @override
  void dispose() {
    widget.store.paneAnchors.remove(widget.chat);
    _scroll.dispose();
    _selectedName = null;
    for (final entry in _entries.values) {
      entry.opacity.dispose();
    }
    super.dispose();
  }

  /// Keeps the bottom in view once this frame's layout is known.  The end
  /// that a jump aims at is a guess from the rows built so far, so after
  /// one ([jumped]) the true end may also lie above.
  void _follow({bool jumped = false}) {
    if (widget.openingAtBottom) return;
    SchedulerBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_scroll.hasClients) return;
      if (_seeking != null) return;
      final anchor = _conv.restoreAnchor;
      if (anchor?.id ?? _conv.catchUp case final id?) {
        final rows = widget.store.state.rowsOf(widget.chat);
        final target = rows.where((r) => _anchorId(r) == id).firstOrNull;
        widget.store.dispatch(
          Scrolled(widget.chat, atEnd: target == null, offset: 0),
        );
        if (target != null) {
          final top = anchor?.top.toDouble();
          _reveal(
            target,
            keep: top == null ? null : Rect.fromLTRB(0, top, 0, max(1, top)),
            bottom: top == null,
          );
          return;
        }
      }
      final end = _scroll.position.maxScrollExtent;
      final now = _scroll.position.pixels;
      if (_conv.atEnd && (now < end || jumped && now > end)) {
        _scroll.jumpTo(end);
        // Rows built by the jump may have moved the end again.
        _follow(jumped: true);
        SchedulerBinding.instance.scheduleFrame();
      } else if (!_scroll.position.isScrollingNotifier.value) {
        // Rows that only pass by are not read.
        _reportDisplay();
      }
    });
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

  int _rowIndex(int index) =>
      widget.openingAtBottom ? _rows.length - 1 - index : index;

  void _updateEdge(List<Row> rows, int first) {
    first = _rowIndex(first);
    final context = _entries[_position(rows[first])]?.key.currentContext;
    final list = context?.findAncestorRenderObjectOfType<RenderSliverList>();
    if (list == null) return;
    _sliver = list;
    // Skip the leading cache and any clipped row. Only the two prefixes
    // changing places need to repaint; no message rebuilds on scroll.
    final reverse = widget.openingAtBottom;
    var child = reverse ? list.lastChild : list.firstChild;
    while (child != null) {
      final offset = list.childMainAxisPosition(child);
      final top = reverse
          ? list.constraints.viewportMainAxisExtent - offset - child.size.height
          : offset;
      if (top >= 0) break;
      child = reverse ? list.childBefore(child) : list.childAfter(child);
    }
    final next = child == null
        ? null
        : _entries[_position(rows[_rowIndex(list.indexOf(child))])];
    if (_edge == next) return;
    if (_edge != _selectedName) _edge?.opacity.value = 0;
    _edge = next;
    _edge?.opacity.value = 1;
  }

  int? _revision;

  @override
  LogPosition _position(Row row) => widget.store.state.positionOf(row);

  String? _anchorId(Row row) => row.discord == null ? row.eventId : row.id;

  /// Built rows extend beyond both edges of a lazy list. Only report the
  /// last event in log order whose painted box intersects the viewport.
  void _reportDisplay() {
    final s = widget.store.state;
    if (!_conv.atEnd && _revision == s.core.rev && s.core.networkId != null) {
      for (final row in s.rowsOf(widget.chat)) {
        final id = _anchorId(row);
        if (id == null) continue;
        final bounds = _visibleBounds(row);
        if (bounds == null) continue;
        widget.store.paneAnchors[widget.chat] = (
          id: id,
          top: bounds.top.round(),
        );
        break;
      }
    }
    if (!s.canReportDisplay(widget.chat) ||
        _revision != s.core.rev ||
        ModalRoute.of(context)?.isCurrent == false) {
      return;
    }
    for (final row in s.core.rows.reversed) {
      if (row.chat != widget.chat || row.gap != null || row.eventId == null) {
        continue;
      }
      if (_visibleBounds(row) == null) continue;
      if (s.shouldReportDisplay(row)) widget.store.dispatch(Displayed(row));
      return;
    }
  }

  Rect? _visibleBounds(Row row) {
    final box = _entries[_position(row)]?.key.currentContext
        ?.findRenderObject();
    if (box is! RenderBox || !box.hasSize || box.size.isEmpty) return null;
    final height = _scroll.position.viewportDimension;
    final bounds = Offset(0, _top(box)) & box.size;
    return height > 0 && bounds.top < height && bounds.bottom > 0
        ? bounds
        : null;
  }

  /// Keep the first surviving visible row at the same viewport offset
  /// when history changes or earlier paragraphs rewrap.
  void _keepPlace(List<Row> rows) {
    if (_conv.atEnd || _seeking != null || !_scroll.hasClients) return;
    final p = _scroll.position;
    if (p.isScrollingNotifier.value) return;
    for (final row in rows) {
      final bounds = _visibleBounds(row);
      if (bounds == null) continue;
      final position = _position(row);
      _seeking = position;
      _seek(position, keep: bounds);
      return;
    }
  }

  double _top(RenderBox box) => box
      .localToGlobal(Offset.zero, ancestor: RenderAbstractViewport.of(box))
      .dy;

  /// Scrolls [row] into view.  A row far away is not built and
  /// rows differ in height, so go to about where it is and then walk a
  /// screenful at a time towards it until it has been built.
  void _reveal(Row row, {Rect? keep, bool bottom = false}) {
    final rows = widget.store.state.rowsOf(widget.chat);
    final position = _position(row);
    final target = rows.indexWhere((r) => _position(r) == position);
    if (target < 0 || !_scroll.hasClients) return;
    _seeking = position;
    // A seek suppresses the scroll listener until the target is visible.
    // Leave follow mode first so only a subsequent JumpToLatest cancels it.
    if (_conv.atEnd) {
      widget.store.dispatch(
        Scrolled(widget.chat, atEnd: false, offset: _scroll.offset),
      );
    }
    if (_entries[position]?.key.currentContext == null) {
      _scroll.jumpTo(_scroll.position.maxScrollExtent * target / rows.length);
    }
    _seek(position, imported: row.discord != null, keep: keep, bottom: bottom);
  }

  /// The row being walked to, if any.  Asking for another row, or for
  /// the latest line, ends the walk.
  LogPosition? _seeking;
  LogPosition? _found;
  double _leadingSpace = 0;

  void _seek(
    LogPosition position, {
    Rect? keep,
    bool imported = false,
    bool bottom = false,
  }) {
    SchedulerBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_scroll.hasClients || _seeking != position) return;
      if (_conv.atEnd) {
        // The model has since been told to follow the latest line.
        _seeking = null;
        return;
      }
      final built = _entries[position]?.key.currentContext;
      if (built != null) {
        final p = _scroll.position;
        if (built.findRenderObject() case final RenderBox box when bottom) {
          // Even a short history must leave the first unread row below
          // the viewport. Allow exactly the missing space above the log.
          final missing =
              p.viewportDimension - (p.pixels + _top(box) + box.size.height);
          if (missing > 0 && _leadingSpace == 0) {
            setState(() => _leadingSpace = missing);
            _seek(position, bottom: true);
            return;
          }
        }
        if (keep == null) {
          // Start at the attribution even if the import fills many screens.
          Scrollable.ensureVisible(
            built,
            alignment: bottom
                ? 1
                : imported
                ? 0
                : 0.3,
          );
        } else if (built.findRenderObject() case final RenderBox box) {
          // A paragraph may now be shorter than the part clipped off
          // the top. Keep its last visible lines instead of skipping it.
          final top = keep.top + box.size.height > 0
              ? keep.top
              : min(0.0, keep.bottom - box.size.height);
          final next = (p.pixels + _top(box) - top).clamp(
            0.0,
            p.maxScrollExtent,
          );
          if (next != p.pixels) _scroll.jumpTo(next);
        }
        // Other callbacks on this frame still see the intermediate
        // layout. Never report that viewport as read.
        SchedulerBinding.instance.addPostFrameCallback((_) {
          if (!mounted || !_scroll.hasClients || _seeking != position) return;
          _seeking = null;
          _onScroll();
          _reportDisplay();
        });
        SchedulerBinding.instance.scheduleFrame();
        return;
      }
      final rows = widget.store.state.rowsOf(widget.chat);
      final target = rows.indexWhere((r) => _position(r) == position);
      final shown = rows.indexWhere(
        (r) => _entries[_position(r)]?.key.currentContext != null,
      );
      if (target < 0 || shown < 0) {
        _seeking = null;
        return;
      }
      final p = _scroll.position;
      final step = p.viewportDimension * (target < shown ? -1 : 1);
      final next = (p.pixels + step).clamp(0.0, p.maxScrollExtent);
      // At either end every row there is built, so this cannot go on.
      if (next == p.pixels) {
        _seeking = null;
        return;
      }
      _scroll.jumpTo(next);
      _seek(position, keep: keep, imported: imported, bottom: bottom);
    });
    SchedulerBinding.instance.scheduleFrame();
  }

  /// Tells the model where the reader is.  When only the [layout]
  /// changed, the reader has not left the end: either the end came to
  /// them, or the log has yet to catch up with it.
  void _onScroll({bool layout = false}) {
    if (widget.openingAtBottom || _seeking != null) return;
    final p = _scroll.position;
    final atEnd = p.maxScrollExtent - p.pixels < endSlack;
    final conv = _conv;
    if (layout && !atEnd) {
      _follow();
      return;
    }
    if (atEnd == conv.atEnd && (atEnd || p.pixels == conv.scroll)) return;
    widget.store.dispatch(
      Scrolled(widget.chat, atEnd: atEnd, offset: p.pixels),
    );
  }

  (double, TextScaler, bool, int)? _geometry;

  @override
  Widget build(BuildContext context) => LayoutBuilder(builder: _buildLog);

  Widget _buildLog(BuildContext context, BoxConstraints box) {
    final s = widget.store.state;
    final rows = s.rowsOf(widget.chat);
    _updateTranscript(s, rows);
    final search = s.finding;
    final match = search?.chat == widget.chat ? search?.target : null;
    if (match != _found) {
      _found = match;
      if (match != null) {
        SchedulerBinding.instance.addPostFrameCallback((_) {
          if (!mounted || _found != match) return;
          final row = rows.where((r) => _position(r) == match).firstOrNull;
          if (row != null) _reveal(row);
        });
      }
    }
    if (s.revealDiscord[widget.chat] case final id?) {
      final target = s.row(widget.chat, id);
      if (target != null) _showDiscord(target);
    }
    Map<Key, int>? moved;
    final changed = s.core.networkId != null && _revision != s.core.rev;
    final geometry = (
      box.maxWidth,
      MediaQuery.textScalerOf(context),
      s.channelPrefs.variableWidth,
      s.notPictures.length,
    );
    if (changed || _geometry != geometry) {
      _geometry = geometry;
      _keepPlace(rows);
    }
    if (changed) {
      _revision = s.core.rev;
      final positions = {
        for (var i = 0; i < rows.length; i++) _position(rows[i]): i,
      };
      // Let the sliver move existing children as a unit. Reparenting
      // just the GlobalKey during layout can detach an open tooltip.
      final indices = moved = <Key, int>{};
      _entries.removeWhere((position, entry) {
        if (positions[position] case final index?) {
          indices[ValueKey(position)] = index;
          return false;
        }
        if (_edge == entry) _edge = null;
        entry.opacity.dispose();
        return true;
      });
    }
    if (rows.isEmpty) {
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
            style: const TextStyle(fontSize: 13, color: Lalia.soft),
          ),
        );
      }
      if (s.isNative(widget.chat) && !s.listed(widget.chat)) {
        return const Center(
          child: Text(
            'Conversation unavailable. Your draft stays here.',
            textAlign: TextAlign.center,
            style: TextStyle(fontSize: 13, color: Lalia.soft),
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
            style: const TextStyle(fontSize: 13, color: Lalia.soft),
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
      return const Center(
        child: FittedBox(
          fit: BoxFit.scaleDown,
          child: Text(
            'Start the conversation',
            style: TextStyle(fontSize: 12, color: Lalia.soft),
          ),
        ),
      );
    }
    // The end can also come to the reader, when the window grows.
    final list = NotificationListener<Notification>(
      onNotification: (change) {
        if (change is ScrollEndNotification) _follow();
        if (change is! ScrollMetricsNotification) return false;
        SchedulerBinding.instance.addPostFrameCallback((_) {
          if (mounted && _scroll.hasClients) _onScroll(layout: true);
        });
        return false;
      },
      child: ListView.custom(
        controller: _scroll,
        reverse: widget.openingAtBottom,
        padding:
            EdgeInsets.symmetric(
              horizontal:
                  MediaQuery.sizeOf(context).width < 360 &&
                      MediaQuery.sizeOf(context).width >=
                          6 * lineHeight * lineScale(context)
                  ? Lalia.gap
                  : Lalia.pad,
              vertical: logPadding / 2 * lineScale(context),
            ).copyWith(
              top: logPadding / 2 * lineScale(context) + _leadingSpace,
              bottom: widget.openingAtBottom ? 0 : null,
            ),
        childrenDelegate: _LogRows(
          (context, index) {
            final i = _rowIndex(index);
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
                  style: const TextStyle(fontSize: 13, color: Lalia.soft),
                ),
              );
            } else {
              message = _highlight(
                entry,
                i,
                child: MessageLine._(
                  key: ValueKey(ident('msg', widget.chat, position.id)),
                  entry: entry,
                  store: widget.store,
                  row: row,
                  previous: i > 0 && day == null && _continues(rows[i - 1], row)
                      ? rows[i - 1]
                      : null,
                  onReveal: _reveal,
                ),
              );
            }
            // The sliver counts exactly one child per log position.
            // Keep the message's own bounds for visibility and selection.
            return Column(
              key: ValueKey(position),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (row.directGap case final gap?)
                  Semantics(
                    container: true,
                    identifier: ident('direct-gap', row.chat, position.id),
                    child: Text(
                      switch (gap.missing) {
                        1 => '1 earlier message from this device not received',
                        final n? =>
                          '$n earlier messages from this device not received',
                        null when gap.conflict => 'Message order unavailable',
                        null => 'Earlier message history unavailable',
                      },
                      strutStyle: logStrut,
                      style: const TextStyle(fontSize: 13, color: Lalia.soft),
                    ),
                  ),
                if (day != null) _dateDivider(day),
                ColoredBox(
                  color: position == match
                      ? Lalia.accentTint
                      : Colors.transparent,
                  child: message,
                ),
              ],
            );
          },
          childCount: rows.length,
          findChildIndexCallback: moved == null ? null : (key) => moved![key],
          onLayout: (first) => _updateEdge(rows, first),
        ),
      ),
    );
    return _selectable(list);
  }
}
