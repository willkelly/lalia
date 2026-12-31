part of 'pane.dart';

class _ComposerPointer extends StatefulWidget {
  const _ComposerPointer({
    super.key,
    required this.composer,
    required this.child,
  });
  final Composer composer;
  final Widget child;

  @override
  State<_ComposerPointer> createState() => _ComposerPointerState();
}

class _ComposerPointerState extends State<_ComposerPointer> {
  int? _pointer;
  int? _claim;
  Composer get input => widget.composer;

  void _release() {
    if (_claim case final claim?) {
      releasePrimary(claim);
      input.controller.removeListener(_release);
      _claim = null;
    }
  }

  @override
  void didUpdateWidget(_ComposerPointer oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (input.controller != oldWidget.composer.controller ||
        input.store.state.activeChat != input.chat ||
        input.store.state.coreStopped != null) {
      oldWidget.composer.controller.removeListener(_release);
      _release();
      _pointer = null;
    }
  }

  @override
  void dispose() {
    _release();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (defaultTargetPlatform == TargetPlatform.macOS) {
      return Listener(
        onPointerDown: (event) {
          // Flutter shows the menu here only if the click changes the
          // selection, which it cannot do in an empty field. This makes the
          // overlay of the menu, as Flutter does on Linux and Windows.
          if (event.buttons == kSecondaryButton) {
            input.focusNode.context
                ?.findAncestorStateOfType<EditableTextState>()
                ?.toggleToolbar();
          }
        },
        child: widget.child,
      );
    }
    if (!usesGtk) return widget.child;
    return Listener(
      onPointerDown: (event) {
        if (event.kind == PointerDeviceKind.mouse &&
            event.buttons == kPrimaryButton) {
          _pointer = event.pointer;
        }
      },
      onPointerCancel: (_) => _pointer = null,
      onPointerUp: (event) {
        if (_pointer != event.pointer) return;
        _pointer = null;
        final value = input.controller.value;
        if (value.selection.isValid &&
            !value.selection.isCollapsed &&
            !value.isComposingRangeValid &&
            input.focusNode.hasPrimaryFocus &&
            input.store.state.activeChat == input.chat &&
            input.store.state.coreStopped == null) {
          _release();
          _claim = claimPrimary(value.selection.textInside(value.text));
          input.controller.addListener(_release);
        }
      },
      child: GestureDetector(
        excludeFromSemantics: true,
        onTertiaryTapUp: (d) => pasting(
          pasteInComposer(
            input.store,
            input.chat,
            input.focusNode,
            primaryAt: d.globalPosition,
            cause: SelectionChangedCause.tap,
          ),
        ),
        child: widget.child,
      ),
    );
  }
}

// Share the display decisions with MessageLine. In particular, a reply
// that cannot be verified must not leak a similarly named local post.
(Row?, String?) _replyLine(
  Store store,
  UiState s,
  Row row, {
  bool copying = false,
}) {
  final network = s.core.networkId != null;
  final parent = network ? row.replyEvent : row.reply;
  final quoted = network && row.replyUnavailable
      ? null
      : s.replyTarget(row.chat, parent);
  if (quoted != null) {
    return (quoted, '↳ ${_excerpt(store, s, quoted, copying: copying)}');
  }
  return (
    null,
    network && (parent != null || row.replyUnavailable)
        ? '↳ Original message unavailable'
        : null,
  );
}

(String?, String?, String?, String) _attribution(UiState s, Row row) {
  if (row.outside case final outside?) {
    final name = _bounded(outsideName(outside.name), 80);
    return (null, null, null, '$name${outside.sign}');
  }
  final id = s.core.networkId == null
      ? null
      : row.outgoing
      ? s.core.localEndpoint
      : row.author;
  final name = id == null ? null : s.networkName(id);
  final code = id == null || (row.outgoing && name == null)
      ? null
      : s.networkCode(id);
  return (id, name, code, name ?? s.memberName(row.author));
}

String _readable(
  Store store,
  UiState s,
  Row row,
  TextRange? part, {
  bool transcript = false,
}) {
  // The old read-only history draws literal text, including its marks.
  if (row.discord != null) {
    final text = part?.textInside(row.text) ?? row.text;
    return transcript ? text.replaceAll(_lineBreak, ' ') : text;
  }
  return store
      .messageText(row, view: s)
      .read(
        start: part?.start ?? 0,
        end: part?.end,
        copying: true,
        transcript: transcript,
        spoilerOpen: (start) => s.spoilerOpen(row, start),
      );
}

/// All that [row] says: the text, and what stands below it.
String _whole(Row row) =>
    [if (row.text.isNotEmpty) row.text, ...?row.outside?.lines].join('\n');

UiEvent _opened(MessageLink link) => switch (channelAt(link)) {
  final chat? => SelectChat(chat),
  null => OpenLink(link.text),
};

final _lineBreak = RegExp(r'\r\n|[\r\n\u0085\u2028\u2029]');
final _isolates = RegExp(r'[\u2066-\u2069]');

/// Only a member of the network stands in angle brackets.
String _nickText(Row row, String display) =>
    row.outside == null ? '<$display>' : '[$display]';

String _transcriptNick(UiState s, Row row) {
  final (_, _, _, display) = _attribution(s, row);
  return _nickText(row, display);
}

String _transcriptLine(Store store, UiState s, Row row, [TextRange? part]) {
  final time = clock(row.ts, store.calendarOffset);
  final discord = row.discord;
  final text = _readable(store, s, row, part, transcript: true);
  String line(String value) => value.replaceAll(_lineBreak, ' ');
  return [
    if (time.isNotEmpty) time,
    if (discord != null) ...[
      line('[${_bounded(outsideLabel(discord.authorName, 'Unknown'), 24)}]'),
      if (discord.edited) 'Edited on Discord',
      if (row.disputed) 'Disputed Discord import',
      if (text.isNotEmpty) text,
      for (final file in discord.attachments)
        line(_bounded(outsideLabel(file.filename, 'unnamed'), 80)),
    ] else ...[
      line(copiedLabel(_transcriptNick(s, row))),
      if (row.disputed) 'Disputed order:',
      if (_replyLine(store, s, row, copying: true).$2 case final reply?)
        line(reply.replaceAll(_isolates, '')),
      if (s.core.fileOf(row) case final file?) line(file.filename) else text,
      if (part == null) ...?row.outside?.lines.map(line),
    ],
  ].join(' ');
}

// Offsets here are in the original text, not in a rendered paragraph
// where each embedded link word occupies just one placeholder.
class _Span {
  const _Span(this.first, this.last, {this.start, this.end, this.nick = false});
  final int first, last;
  final TextRange? start, end;
  final bool nick;

  TextRange? part(int i) => i == first
      ? start
      : i == last
      ? end
      : null;
  _Span shift(int n) =>
      _Span(first + n, last + n, start: start, end: end, nick: nick);
}

RenderParagraph? _paragraph(GlobalKey? key) {
  final render = key?.currentContext?.findRenderObject();
  return render is RenderParagraph && render.attached ? render : null;
}

/// A link word, sign or spoiler: it stands in the line as a widget of its
/// own, in the place of these characters. A spoiler begins with its button,
/// and nothing is seen of the mark that ends an open one.
class _Inset {
  const _Inset(
    this.start,
    this.end, {
    this.link,
    this.first = true,
    this.label,
    this.writer,
    this.code,
    this.mark,
    this.closing = false,
  });
  final int start, end;
  final MessageLink? link;
  final bool first;
  final String? label;
  final String? writer;
  final _CodeText? code;
  final MarkdownMark? mark;
  int get drawnLength => switch (code) {
    final c? when !c.block => c.drawn.length,
    _ when mark != null && !mark!.list => mark!.prefix.length,
    _ => 1,
  };
  final bool closing;
}

List<_Inset> _insets(Store store, Row row) {
  if (row.discord != null) return const [];
  final marks = <_Inset>[
    for (final (:start, :end) in spoilers(row.text))
      if (store.state.spoilerOpen(row, start)) ...[
        _Inset(start, start + spoilerMark.length),
        _Inset(end - spoilerMark.length, end, closing: true),
      ] else
        _Inset(start, end),
  ];
  bool visible(int at) => !marks.any((m) => at >= m.start && at < m.end);
  Iterable<_Inset> codePieces() sync* {
    var i = 0;
    for (final code in codeRanges(row.text)) {
      var at = code.start;
      _Inset piece(int end) =>
          _Inset(at, end, code: _CodeText(row.text, code, at, end));
      // A spoiler may close between a pair of backquotes. Its button
      // and closing mark always get their own places.
      while (i < marks.length && marks[i].end <= at) {
        i++;
      }
      while (i < marks.length && marks[i].start < code.end) {
        final mark = marks[i];
        if (at < mark.start) yield piece(mark.start);
        at = mark.end;
        if (at >= code.end) break;
        i++;
      }
      if (at < code.end) yield piece(code.end);
    }
  }

  final message = store.messageText(row);
  return [
    ...marks,
    ...codePieces(),
    for (final word in message.linkWords())
      if (visible(word.start))
        _Inset(
          word.start,
          word.end,
          link: word.link,
          label: word.label,
          first: word.first,
        ),
    for (final sign in message.signs())
      if ((sign.label.isNotEmpty || sign.mark != null) &&
          sign.mark?.linkDirection != true &&
          visible(sign.start))
        _Inset(
          sign.start,
          sign.end,
          link: sign.link,
          label: sign.label,
          writer: sign.writer,
          mark: sign.mark,
        ),
  ]..sort((a, b) => a.start - b.start);
}

typedef _Word = ({TextRange range, bool nick});

// The caret on the trailing half of a glyph is just after it. Ask
// Flutter for the word containing the glyph, not the following space.
TextRange? _wordAt(RenderParagraph paragraph, Offset point, int length) {
  final local = paragraph.globalToLocal(point);
  if (!(Offset.zero & paragraph.size).contains(local)) return null;
  final caret = paragraph.getPositionForOffset(local);
  final offset =
      caret.offset - (caret.affinity == TextAffinity.upstream ? 1 : 0);
  final places = paragraph is BookParagraph ? paragraph.places : null;
  if (offset < 0 || (places?.original(offset) ?? offset) >= length) return null;
  final word =
      places?.word(offset) ??
      paragraph.getWordBoundary(TextPosition(offset: offset));
  if (!word.isValid || word.isCollapsed || word.end > length) return null;
  final selection = TextSelection(
    baseOffset: places?.drawn(word.start, after: true) ?? word.start,
    extentOffset: places?.drawn(word.end) ?? word.end,
  );
  if (!paragraph
      .getBoxesForSelection(selection)
      .any((b) => b.toRect().inflate(.5).contains(local))) {
    return null;
  }
  return word;
}

class _Click {
  _Click(this.position, this.point, this.count, this.text);
  final LogPosition position;
  final Offset point;
  final int count;
  final String text;
  late final Timer expiry;
}

// The lazy list disposes paragraphs as soon as they scroll out of cache.
// Anchor in the log, hit-test only mounted rows and paint only mounted
// highlights. A WidgetSpan occupies one paragraph offset, even for a URL.
mixin _TranscriptSelection on State<Log> {
  Map<LogPosition, _LogEntry> get _entries;
  LogPosition _position(Row row);
  void _showSelectedName(_LogEntry? entry);

  /// The place of each row that is laid out and its box, from the top.
  Iterable<(int, RenderBox)> get _children;
  late List<Row> _rows;
  late UiState _view;
  final _range = ValueNotifier<_Span?>(null);
  ({int index, TextRange? offset})? _anchor;
  _Click? _click;
  final _pendingLinks = <_Click, MessageLink>{};
  _Word? _word;
  bool _block = false;
  final _panning = ValueNotifier(false);
  Offset? _pointer;
  EdgeDraggingAutoScroller? _scroller;
  bool _menuOpen = false;
  bool _selected = false;
  int? _claim;
  int _zoneRevision = 0;
  // A composer edit returns Copy to the editor. Keep tracking the
  // source of GTK PRIMARY even when the highlight has gone away.
  _Span? _retained;

  String? _divider(int i) => dayAbove(
    _rows,
    i,
    widget.store.calendarOffset,
    now: widget.store.wallClock(),
  );

  bool _sameTarget(UiState s) =>
      s.activeChat == widget.chat &&
      s.coreStopped == _view.coreStopped &&
      s.core.identity == _view.core.identity;

  bool _active(UiState s) =>
      _sameTarget(s) && s.dialog == null && !s.drawerOpen && s.jump == null;

  void _updateTranscript(UiState s, List<Row> rows) {
    final range = _range.value ?? _retained;
    final zoneChanged =
        _zoneRevision != widget.store.zoneRevision ||
        (range != null && !_view.windowFocused && s.windowFocused);
    _zoneRevision = widget.store.zoneRevision;
    if ((_click != null || _pendingLinks.isNotEmpty) && !_active(s)) {
      _resetClick();
    }
    if (range != null) {
      final before = _view.conv(widget.chat);
      final after = s.conv(widget.chat);
      final newSelection =
          after.box.base != after.box.extent &&
          (before.box.base != after.box.base ||
              before.box.extent != after.box.extent);
      if (!_sameTarget(s) ||
          (_anchor != null && !s.windowFocused) ||
          newSelection) {
        _clearSelection();
      } else {
        if (!identical(_view.core, s.core)) _remap(s, rows, range);
        if (!_active(s) || before.box.text != after.box.text) _yieldCopy();
      }
    }
    _view = s;
    _rows = rows;
    if (_claim case final claim? when zoneChanged) {
      final source = _range.value ?? _retained;
      if (source != null) {
        refreshPrimary(claim, _selectionText(source));
      }
    }
  }

  // History may grow at either end while scrolling. Identity is the
  // anchor; ordinals are only a cache for hit testing and painting.
  void _remap(UiState s, List<Row> rows, _Span range) {
    final key = _position(_rows[range.first]);
    final first = rows.indexWhere((row) => _position(row) == key);
    final shift = first - range.first;
    if (first < 0 || range.last + shift >= rows.length) {
      return _clearSelection();
    }
    for (var i = range.first; i <= range.last; i++) {
      final old = _rows[i];
      final row = rows[i + shift];
      if (identical(old, row) &&
          (s.core.networkId != null ||
              (s.core.simulated && _view.core.simulated)) &&
          identical(_view.core.networkNames, s.core.networkNames) &&
          (row.outside == null ||
              identical(_view.core.writerNames, s.core.writerNames)) &&
          row.reply == null &&
          row.replyEvent == null &&
          row.file == null &&
          identical(_view.core.chats, s.core.chats)) {
        continue;
      }
      if (_position(old) != _position(row) ||
          old.gap != row.gap ||
          old.ts != row.ts ||
          old.text != row.text ||
          (row.gap == null &&
              _transcriptLine(widget.store, _view, old) !=
                  _transcriptLine(widget.store, s, row))) {
        return _clearSelection();
      }
    }
    if (shift == 0) return;
    if (_anchor case final anchor?) {
      _anchor = (index: anchor.index + shift, offset: anchor.offset);
    }
    final moved = range.shift(shift);
    if (_retained != null) {
      _retained = moved;
    } else {
      _range.value = moved;
    }
  }

  void _stopDragging() {
    _scroller?.stopAutoScroll();
    _scroller = null;
    _anchor = null;
    _pointer = null;
    _word = null;
    _block = false;
    _panning.value = false;
  }

  void _yieldCopy() {
    _stopDragging();
    if (_selected) {
      if (_claim != null) _retained = _range.value;
      FocusManager.instance.removeEarlyKeyEventHandler(_key);
      _selected = false;
    }
    _showSelectedName(null);
    _range.value = null;
  }

  void _clearSelection() {
    _yieldCopy();
    if (_claim case final claim?) releasePrimary(claim);
    _claim = null;
    _retained = null;
  }

  @override
  void dispose() {
    _resetClick();
    _clearSelection();
    _range.dispose();
    _panning.dispose();
    super.dispose();
  }

  KeyEventResult _key(KeyEvent event) {
    if (event is KeyUpEvent ||
        !_active(widget.store.state) ||
        ModalRoute.of(context)?.isCurrent == false) {
      return KeyEventResult.ignored;
    }
    if (KeyContext.current().editor case final result?) return result;
    final keys = HardwareKeyboard.instance;
    if (const SingleActivator(
          LogicalKeyboardKey.keyC,
          control: true,
        ).accepts(event, keys) ||
        const SingleActivator(
          LogicalKeyboardKey.keyC,
          meta: true,
        ).accepts(event, keys) ||
        const SingleActivator(
          LogicalKeyboardKey.insert,
          control: true,
        ).accepts(event, keys)) {
      if (event is KeyDownEvent) _copy();
      return KeyEventResult.handled;
    }
    if (!const [
      LogicalKeyboardKey.controlLeft,
      LogicalKeyboardKey.controlRight,
      LogicalKeyboardKey.metaLeft,
      LogicalKeyboardKey.metaRight,
    ].contains(event.logicalKey)) {
      _yieldCopy();
    }
    return KeyEventResult.ignored;
  }

  void _copy() {
    final range = _range.value;
    if (_selected && range != null && _active(widget.store.state)) {
      unawaited(Clipboard.setData(ClipboardData(text: _selectionText(range))));
    }
  }

  bool _copyMenu(Offset point) {
    final range = _range.value;
    final i = _rowAt(point);
    if (!_selected ||
        range == null ||
        i == null ||
        i < range.first ||
        i > range.last) {
      return false;
    }
    final overlay =
        Overlay.of(context).context.findRenderObject()! as RenderBox;
    final origin = overlay.globalToLocal(point);
    _menuOpen = true;
    showMenu<bool>(
      context: context,
      position: RelativeRect.fromSize(origin & Size.zero, overlay.size),
      items: [
        PopupMenuItem(
          value: true,
          child: Text(MaterialLocalizations.of(context).copyButtonLabel),
        ),
      ],
    ).then((copy) {
      _menuOpen = false;
      if (mounted && copy == true) _copy();
    });
    return true;
  }

  int? _rowAt(Offset point, {bool extending = false}) {
    final box = context.findRenderObject()! as RenderBox;
    final y = box
        .globalToLocal(point)
        .dy
        .clamp(0.0, max(0.0, box.size.height - .01));
    int? last;
    for (final (i, child) in _children) {
      if (i < 0 || i >= _rows.length) continue;
      final top = child.localToGlobal(Offset.zero, ancestor: box).dy;
      if (top >= box.size.height) break;
      if (top + child.size.height <= 0) continue;
      if (y < top + child.size.height) {
        final message = _entries[_position(_rows[i])]?.key.currentContext
            ?.findRenderObject();
        if (message is RenderBox &&
            y < message.localToGlobal(Offset.zero, ancestor: box).dy) {
          if (!extending) return null;
          return i > _anchor!.index ? i - 1 : i;
        }
        return i;
      }
      last = i;
    }
    return last;
  }

  TextRange? _offset(int i, Offset point, {bool start = false}) {
    final row = _rows[i];
    final entry = _entries[_position(row)];
    if (entry == null) return null;
    final partAtPoint = _atHeight(entry, point);
    if (partAtPoint == null) return null;
    final (base, body) = partAtPoint;
    final local = body.globalToLocal(point);
    if (start) {
      final box = entry.body.currentContext?.findRenderObject();
      if (box is! RenderBox ||
          !(Offset.zero & box.size).contains(box.globalToLocal(point))) {
        return null;
      }
    }
    final parts = _insets(widget.store, row);
    for (final part in parts) {
      if (part.mark?.list == true || part.link?.named == true) {
        final label = _paragraph(entry.insets[part.start]);
        if (label == null) continue;
        final hit = label.globalToLocal(point);
        if ((Offset.zero & label.size).contains(hit)) {
          // A paragraph can put both halves of a widget at its start.
          final after =
              part.link != null &&
              label.getPositionForOffset(hit).offset * 2 > part.label!.length;
          return TextRange.collapsed(after ? part.end : part.start);
        }
      }
      if (part.code case final code? when code.block) {
        final words = _paragraph(entry.insets[part.start]);
        if (words == null) continue;
        final RenderObject viewport = RenderAbstractViewport.of(words);
        if (viewport is! RenderBox) continue;
        final hit = viewport.globalToLocal(point);
        if (hit.dy < 0 ||
            hit.dy > viewport.size.height ||
            start && (hit.dx < 0 || hit.dx > viewport.size.width)) {
          continue;
        }
        final caret = words.getPositionForOffset(words.globalToLocal(point));
        return TextRange.collapsed(code.source(caret.offset));
      }
    }
    final offset = body.getPositionForOffset(local).offset;
    final places = body is BookParagraph ? body.places : null;
    return _expand(row, parts, base + (places?.original(offset) ?? offset));
  }

  // Both sides of a hidden mark share a caret. Take the inner edges of
  // the selection so dragging over just the words leaves out the marks.
  TextRange _expand(Row row, List<_Inset> parts, int offset) {
    int? before;
    for (final inset in parts) {
      if (offset < inset.start) break;
      if (offset == inset.start) {
        if (inset.mark == null || inset.drawnLength != 0) break;
        before ??= offset;
      }
      if (inset.code case final code?
          when !code.block && offset < inset.start + inset.drawnLength) {
        return TextRange.collapsed(code.source(offset - inset.start));
      }
      offset += inset.end - inset.start - inset.drawnLength;
    }
    final end = min(offset, _drawnEnd(row.text));
    return TextRange(start: before ?? end, end: end);
  }

  String _nick(Row row) => switch (row.discord) {
    final discord? => _bounded(outsideLabel(discord.authorName, 'Unknown'), 24),
    null => _transcriptNick(_view, row),
  };

  _Word? _hitWord(int i, Offset point) {
    final row = _rows[i];
    final entry = _entries[_position(row)];
    if (entry == null) return null;
    if (_paragraph(entry.nick) case final nick? when entry.nickVisible) {
      final word = _wordAt(nick, point, _nick(row).length);
      if (word != null) {
        return (nick: true, range: word);
      }
    }
    final partAtPoint = _atHeight(entry, point);
    if (partAtPoint == null) return null;
    final (base, body) = partAtPoint;
    var length = _drawnEnd(row.text);
    final parts = _insets(widget.store, row);
    for (final part in parts) {
      final _Inset(:start, :end, :link, :code) = part;
      length -= end - start - part.drawnLength;
      final paragraph = _paragraph(entry.insets[start]);
      if (paragraph == null) continue;
      if (code != null) {
        final RenderObject viewport = RenderAbstractViewport.of(paragraph);
        if (viewport is! RenderBox ||
            !(Offset.zero & viewport.size).contains(
              viewport.globalToLocal(point),
            )) {
          continue;
        }
      }
      final word = _wordAt(
        paragraph,
        point,
        code?.drawn.length ?? paragraph.text.toPlainText().length,
      );
      if (word != null) {
        if (code != null) {
          return (
            nick: false,
            range: TextRange(
              start: code.source(word.start),
              end: code.source(word.end),
            ),
          );
        }
        // A substituted label is taken whole.
        return (
          nick: false,
          range: link == null || channelAt(link) != null
              ? TextRange(start: start, end: end)
              : TextRange(start: start + word.start, end: start + word.end),
        );
      }
    }
    final word = _wordAt(body, point, length - base);
    if (word == null) return null;
    return (
      nick: false,
      range: TextRange(
        start: _expand(row, parts, base + word.start).end,
        end: _expand(row, parts, base + word.end).start,
      ),
    );
  }

  void _resetClick() {
    _click?.expiry.cancel();
    _click = null;
    for (final click in _pendingLinks.keys) {
      click.expiry.cancel();
    }
    _pendingLinks.clear();
  }

  void _openMouseLink(_Click click, MessageLink link) {
    if (!_active(widget.store.state)) return;
    final row = _rows.where((r) => _position(r) == click.position).firstOrNull;
    if (row != null &&
        row.text == click.text &&
        _view.core.fileOf(row) == null &&
        _insets(widget.store, row).any((part) => part.link == link)) {
      widget.store.dispatch(_opened(link));
    }
  }

  void _down(PointerDownEvent event) {
    final previous = _click;
    final inTime = previous != null && previous.expiry.isActive;
    if (previous != null && !_pendingLinks.containsKey(previous)) {
      previous.expiry.cancel();
    }
    _click = null;
    if (event.buttons != kPrimaryButton) return;
    _clearSelection();
    if (event.kind != PointerDeviceKind.mouse) return;
    final point = event.position;
    final i = _rowAt(point);
    if (i == null) return;
    final word = _hitWord(i, point);
    if (word == null) return;
    final row = _rows[i];
    final position = _position(row);
    final count =
        inTime &&
            previous.count < 3 &&
            previous.position == position &&
            previous.text == row.text &&
            (point - previous.point).distance <= 5
        ? previous.count + 1
        : 1;
    if (count > 1 && previous != null) {
      previous.expiry.cancel();
      _pendingLinks.remove(previous);
    }
    final click = _click = _Click(position, point, count, row.text);
    click.expiry = Timer(kDoubleTapTimeout, () {
      final link = _pendingLinks.remove(click);
      if (link != null) _openMouseLink(click, link);
    });
    if (count == 1) return;
    // The nickname can be hit independently of a rendered body. A card
    // replaces the text and must never make that hidden text selectable.
    if (count == 3 && _paragraphs(_entries[position]!).isEmpty) return;
    _word = word;
    _block = count == 3;
    _start(point);
  }

  void _up(PointerUpEvent event) {
    if (!_panning.value && _anchor != null) _finish();
  }

  void _mouseLink(Row row, MessageLink link) {
    final click = _click;
    if (click == null || click.position != _position(row)) {
      widget.store.dispatch(_opened(link));
    } else if (click.count == 1) {
      if (click.expiry.isActive) {
        _pendingLinks[click] = link;
      } else {
        _openMouseLink(click, link);
      }
    }
  }

  void _start(Offset point) {
    final index = _rowAt(point);
    if (index == null || _rows[index].gap != null) return;
    final entry = _entries[_position(_rows[index])]!;
    widget.store.dispatch(FocusItem(widget.chat));
    _anchor = (index: index, offset: _offset(index, point, start: true));
    _scroller = EdgeDraggingAutoScroller(
      Scrollable.of(entry.key.currentContext!),
      velocityScalar: 20,
      onScrollViewScrolled: _extend,
    );
    _pointer = point;
    _extend();
  }

  void _extend() {
    final anchor = _anchor;
    final point = _pointer;
    if (point == null || anchor == null) return;
    final end = _rowAt(point, extending: true);
    if (end == null) return;
    if (_word != null && !_block && _rows[end].gap != null) {
      _scroller?.startAutoScrollIfNecessary(point & Size.zero);
      return;
    }
    final a = anchor.index;
    final first = min(a, end);
    final last = max(a, end);
    var span = _Span(first, last);
    if (_block && a == end) {
      span = _Span(a, a, start: TextRange(start: 0, end: _rows[a].text.length));
    } else if (!_block && _word != null) {
      final base = _word!;
      final target = _hitWord(end, point);
      if (a == end) {
        final extent = target?.nick == base.nick ? target!.range : base.range;
        span = _Span(
          a,
          a,
          nick: base.nick,
          start: TextRange(
            start: min(base.range.start, extent.start),
            end: max(base.range.end, extent.end),
          ),
        );
      } else {
        final left = a < end ? base : target;
        final right = a < end ? target : base;
        span = _Span(
          first,
          last,
          start: left == null || left.nick
              ? null
              : TextRange(
                  start: left.range.start,
                  end: _rows[first].text.length,
                ),
          end: right == null || right.nick
              ? null
              : TextRange(start: 0, end: right.range.end),
        );
      }
    } else if (a == end && anchor.offset != null) {
      final offset = _offset(end, point);
      if (offset != null) {
        final base = anchor.offset!;
        final start = min(base.end, offset.end);
        final stop = max(base.start, offset.start);
        span = _Span(
          a,
          a,
          start: TextRange(start: start, end: max(start, stop)),
        );
      }
    }
    _showSelectedName(span.nick ? _entries[_position(_rows[a])] : null);
    _range.value = span;
    _scroller?.startAutoScrollIfNecessary(point & Size.zero);
  }

  String _selectionText(_Span range) {
    final text = StringBuffer();
    if (range.first == range.last && range.start != null) {
      final row = _rows[range.first];
      text.write(
        range.nick
            ? copiedLabel(range.start!.textInside(_nick(row)))
            : _readable(widget.store, _view, row, range.start),
      );
    } else {
      for (var i = range.first; i <= range.last; i++) {
        if (_rows[i].gap != null) continue;
        if (text.isNotEmpty) {
          text.writeln();
          if (_divider(i) case final day?) text.writeln('-- $day --');
        }
        text.write(
          _transcriptLine(widget.store, _view, _rows[i], range.part(i)),
        );
      }
    }
    return text.toString();
  }

  void _finish() {
    final range = _range.value;
    _stopDragging();
    if (range == null) return;
    final text = _selectionText(range);
    if (text.isEmpty || !_active(widget.store.state)) return _clearSelection();
    _selected = true;
    FocusManager.instance.addEarlyKeyEventHandler(_key);
    if (usesGtk) _claim = claimPrimary(text);
  }

  Widget _selectable(Widget child) => TapRegion(
    onTapOutside: (_) {
      _resetClick();
      if (!_menuOpen) _yieldCopy();
    },
    child: Listener(
      onPointerDown: _down,
      onPointerUp: _up,
      onPointerCancel: (_) {
        _resetClick();
        _clearSelection();
      },
      onPointerSignal: (_) {
        if (_anchor != null) {
          SchedulerBinding.instance.addPostFrameCallback((_) => _extend());
        }
      },
      child: GestureDetector(
        supportedDevices: const {PointerDeviceKind.mouse},
        excludeFromSemantics: true,
        dragStartBehavior: DragStartBehavior.down,
        onPanStart: (d) {
          _resetClick();
          _panning.value = true;
          if (_anchor == null) _start(d.globalPosition);
        },
        onPanUpdate: (d) {
          _pointer = d.globalPosition;
          _extend();
        },
        onPanEnd: (_) => _finish(),
        onPanCancel: () {
          if (_panning.value) _clearSelection();
        },
        onSecondaryTapUp: (d) => _copyMenu(d.globalPosition),
        child: child,
      ),
    ),
  );

  Widget _highlight(
    _LogEntry entry,
    int index,
    Color color, {
    required MessageLine child,
  }) => CustomPaint(
    key: entry.key,
    foregroundPainter: _Highlight(_range, entry, index, child, color),
    child: child,
  );
}

class _Highlight extends CustomPainter {
  _Highlight(this.range, this.entry, this.index, MessageLine line, this.color)
    : insets = line._parts,
      bodyEnd = line._body.length,
      super(repaint: range);
  final ValueNotifier<_Span?> range;
  final _LogEntry entry;
  final int index;
  final List<_Inset> insets;
  final int bodyEnd;
  final Color color;

  @override
  bool shouldRepaint(_Highlight old) =>
      old.color != color ||
      old.index != index ||
      old.bodyEnd != bodyEnd ||
      old.range != range ||
      !listEquals(old.insets, insets);

  @override
  void paint(Canvas canvas, Size size) {
    final span = range.value;
    if (span == null || index < span.first || index > span.last) return;
    final paint = Paint()..color = color;
    final selection = span.part(index);
    if (selection == null) {
      canvas.drawRect(Offset.zero & size, paint);
      return;
    }
    final parent = entry.key.currentContext!.findRenderObject();
    void highlight(RenderParagraph paragraph, int start, int end) {
      if (end <= start) return;
      final transform = paragraph.getTransformTo(parent);
      final places = paragraph is BookParagraph ? paragraph.places : null;
      final range = TextSelection(
        baseOffset: places?.drawn(start, after: true) ?? start,
        extentOffset: places?.drawn(end) ?? end,
      );
      for (final box in paragraph.getBoxesForSelection(range)) {
        canvas.drawRect(
          MatrixUtils.transformRect(transform, box.toRect()),
          paint,
        );
      }
    }

    if (span.nick) {
      if (_paragraph(entry.nick) case final nick?) {
        highlight(nick, selection.start, selection.end);
      }
      return;
    }
    final bodies = _paragraphs(entry).iterator;
    var more = bodies.moveNext();
    int? sizeOfText;
    void prose(int start, int end) {
      while (more && start < end) {
        final (base, body) = bodies.current;
        if (base >= end) break;
        if (entry.paragraphs == null) {
          highlight(body, start, end);
          return;
        }
        final places = body is BookParagraph ? body.places : null;
        final length = sizeOfText ??=
            places?.plain.length ??
            body.text.toPlainText(includeSemanticsLabels: false).length;
        highlight(body, max(0, start - base), min(length, end - base));
        if (base + length >= end) break;
        more = bodies.moveNext();
        sizeOfText = null;
      }
    }

    // Highlight the actual linked words, not the entire WidgetSpan.
    var at = 0;
    var removed = 0;
    for (final inset in insets) {
      final _Inset(:start, :end, :link, :code) = inset;
      final words = _paragraph(entry.insets[start]);
      final length = end - start;
      prose(
        max(at, selection.start) - removed,
        min(start, selection.end) - removed,
      );
      if (code != null && !code.block) {
        final base = start - removed;
        prose(
          base + code.display(selection.start),
          base + code.display(selection.end),
        );
      } else if (words == null) {
        // Nothing is painted there.
      } else if (code != null) {
        final viewport = RenderAbstractViewport.of(words);
        canvas.save();
        canvas.clipRect(
          MatrixUtils.transformRect(
            viewport.getTransformTo(parent),
            viewport.paintBounds,
          ),
        );
        highlight(
          words,
          code.display(selection.start),
          code.display(selection.end),
        );
        canvas.restore();
      } else if (link != null && channelAt(link) == null) {
        highlight(
          words,
          max(0, selection.start - start),
          min(length, selection.end - start),
        );
      } else if (selection.start < end && selection.end > start) {
        highlight(words, 0, words.text.toPlainText().length);
      }
      removed += length - inset.drawnLength;
      at = start + length;
    }
    prose(
      max(at, selection.start) - removed,
      min(bodyEnd, selection.end) - removed,
    );
  }
}
