part of 'pane.dart';

/// The displayed characters and the original places on either side of
/// each tab. The clipboard always uses the original text.
class _CodeText {
  _CodeText(String text, Code code, int first, int last)
    : block = code.block && (first == code.start || first < code.to),
      language =
          text.length <= codeColourLimit &&
              first == code.start &&
              last == code.end
          ? code.language(text)
          : '',
      from = code.from.clamp(first, last),
      to = code.to.clamp(first, last) {
    original = text.substring(from, to);
    if (!original.contains('\t')) {
      drawn = original;
      return;
    }
    var at = from;
    var column = 0;
    final line = StringBuffer();
    for (final letter in original.characters) {
      if (letter == '\t') {
        final spaces = 8 - column % 8;
        _tabs.add((at, line.length, spaces));
        line.write(' ' * spaces);
        column += spaces;
      } else {
        line.write(letter);
        column = _lineBreak.hasMatch(letter) ? 0 : column + 1;
      }
      at += letter.length;
    }
    drawn = line.toString();
  }

  final bool block;
  final String language;
  final int from, to;
  late final String original, drawn;
  final _tabs = <(int, int, int)>[];

  int source(int offset) {
    var at = from + offset;
    for (final (index, start, width) in _tabs) {
      if (offset <= start) break;
      if (offset < start + width) {
        return index + (2 * (offset - start) < width ? 0 : 1);
      }
      at -= width - 1;
    }
    return at.clamp(from, to);
  }

  int display(int index) {
    var offset = index.clamp(from, to) - from;
    for (final (at, _, width) in _tabs) {
      if (at >= index) break;
      offset += width - 1;
    }
    return offset;
  }

  // Both lists advance together. A colour boundary inside a grapheme
  // would change shaping; keep the ordinary drawing for the entire block.
  List<({CodeRole role, String text, String label})> colours() {
    final runs = codeColours(language, original.codeUnits);
    if (runs.isEmpty || runs.length == 1 && runs.first.role == CodeRole.plain) {
      return const [];
    }
    final parts = <({CodeRole role, String text, String label})>[];
    final letters = original.characters.iterator;
    var boundary = 0, start = 0, left = 0, tab = 0, extra = 0;
    for (final (:role, :end) in runs) {
      while (boundary < end && letters.moveNext()) {
        boundary += letters.current.length;
      }
      if (boundary != end) return const [];
      while (tab < _tabs.length && _tabs[tab].$1 < from + end) {
        extra += _tabs[tab++].$3 - 1;
      }
      final right = end + extra;
      parts.add((
        role: role,
        text: drawn.substring(left, right),
        label: '${start == 0 ? 'Code\n' : ''}${original.substring(start, end)}',
      ));
      left = right;
      start = end;
    }
    return parts;
  }
}

Color _codeInk(Look look, CodeRole role) => switch (role) {
  CodeRole.plain => look.text,
  CodeRole.keyword => look.nameColour(0),
  CodeRole.type => look.nameColour(6),
  CodeRole.comment => look.textFaint,
  CodeRole.string || CodeRole.added => look.accent,
  CodeRole.constant || CodeRole.number => look.warning,
  CodeRole.call ||
  CodeRole.key ||
  CodeRole.variable ||
  CodeRole.header => look.dmNumber,
  CodeRole.removed => look.danger,
};

/// Only the horizontal place outlives the row widget. Keep it with the
/// log entry, so neither an edit nor another chat can inherit it.
class _CodePlaces {
  _CodePlaces(this.text);
  final String text;
  final bucket = PageStorageBucket();
}

class _CodeBlock extends StatefulWidget {
  const _CodeBlock(this.entry, this.start, this.code);

  final _LogEntry entry;
  final int start;
  final _CodeText code;

  @override
  State<_CodeBlock> createState() => _CodeBlockState();
}

class _CodeBlockState extends State<_CodeBlock> {
  final _scroll = ScrollController();
  late var _parts = widget.code.colours();

  @override
  void didUpdateWidget(_CodeBlock oldWidget) {
    super.didUpdateWidget(oldWidget);
    final old = oldWidget.code;
    final code = widget.code;
    if (old.language != code.language || old.original != code.original) {
      _parts = code.colours();
    }
  }

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final _CodeBlock(:entry, :start, :code) = widget;
    final look = Look.of(context);
    final places = entry.code!;
    final lines = SingleChildScrollView(
      key: PageStorageKey(start),
      controller: _scroll,
      scrollDirection: Axis.horizontal,
      child: Text.rich(
        _parts.isEmpty
            ? TextSpan(
                text: code.drawn,
                semanticsLabel: 'Code\n${code.original}',
              )
            : TextSpan(
                children: [
                  for (final (:role, :text, :label) in _parts)
                    TextSpan(
                      text: text,
                      semanticsLabel: label,
                      style: TextStyle(color: _codeInk(look, role)),
                    ),
                ],
              ),
        key: entry.insets.putIfAbsent(start, GlobalKey.new),
        softWrap: false,
        strutStyle: logStrut,
        style: Lalia.code.copyWith(fontSize: _logFontSize, color: look.text),
      ),
    );
    return PageStorage(
      key: ObjectKey(places),
      bucket: places.bucket,
      child: NotificationListener<ScrollNotification>(
        onNotification: (_) {
          // Repaint the selection in its new place, clipped to this viewport.
          // The enclosing log scrolls vertically.
          entry.key.currentContext?.findRenderObject()?.markNeedsPaint();
          return true;
        },
        child: _CodeCopy(text: code.original, scroll: _scroll, child: lines),
      ),
    );
  }
}

/// The button never measures the block or shortens a line. A selection
/// drag belongs to the log, even when it starts on the button itself.
class _CodeCopy extends StatefulWidget {
  const _CodeCopy({
    required this.text,
    required this.scroll,
    required this.child,
  });
  final String text;
  final ScrollController scroll;
  final Widget child;

  @override
  State<_CodeCopy> createState() => _CodeCopyState();
}

class _CodeCopyState extends State<_CodeCopy> {
  bool _mouse = false, _touch = false, _focused = false;
  bool _copied = false;

  // On a laptop a finger can leave the button up and the mouse can
  // move again anywhere in the window. Listen only until that happens.
  void _mouseMoved(PointerEvent event) {
    if (event is PointerHoverEvent && event.kind == PointerDeviceKind.mouse) {
      _point();
    }
  }

  @override
  void dispose() {
    if (_touch) {
      WidgetsBinding.instance.pointerRouter.removeGlobalRoute(_mouseMoved);
    }
    super.dispose();
  }

  void _point({bool mouse = false, bool touch = false}) {
    if (_mouse == mouse && _touch == touch) return;
    if (_touch != touch) {
      final router = WidgetsBinding.instance.pointerRouter;
      if (touch) {
        router.addGlobalRoute(_mouseMoved);
      } else {
        router.removeGlobalRoute(_mouseMoved);
      }
    }
    setState(() {
      _mouse = mouse;
      _touch = touch;
      _copied = false;
    });
  }

  void _copy() {
    Clipboard.setData(ClipboardData(text: widget.text));
    setState(() => _copied = true);
  }

  Widget _button(BuildContext context) {
    final look = Look.of(context);
    final log = context.findAncestorStateOfType<_LogState>();
    return ValueListenableBuilder(
      valueListenable: log?._panning ?? const AlwaysStoppedAnimation(false),
      builder: (context, dragging, child) {
        final show = !dragging && (_mouse || _touch || _focused);
        return Semantics(
          container: true,
          excludeSemantics: true,
          label: 'Copy code',
          button: true,
          focused: _focused,
          onTap: _copy,
          child: IgnorePointer(
            ignoring: !show,
            child: Opacity(opacity: show ? 1 : 0, child: child),
          ),
        );
      },
      child: Focus(
        canRequestFocus: false,
        onFocusChange: (focused) => setState(() {
          _focused = focused;
          if (!focused) _copied = false;
        }),
        child: SizedBox.square(
          dimension: _touch ? 44 : 32,
          child: Hint.button(
            'Copy',
            ColoredBox(
              color: look.panelRaised,
              child: Padding(
                padding: const EdgeInsets.all(7),
                child: Glyph(
                  _copied ? Icons.check : Icons.copy,
                  size: 18,
                  color: look.text,
                ),
              ),
            ),
            _copy,
            padding: EdgeInsets.zero,
            style: IconButton.styleFrom(alignment: Alignment.topRight),
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return TapRegion(
      onTapOutside: (_) => _point(),
      child: MouseRegion(
        onEnter: (_) => _point(mouse: true),
        onHover: (_) => _point(mouse: true),
        onExit: (_) {
          if (_mouse) _point();
        },
        child: ColoredBox(
          color: Look.of(context).panelRaised,
          child: Stack(
            children: [
              Padding(
                padding: const EdgeInsets.only(left: 6, right: 4),
                child: Scrollbar(
                  controller: widget.scroll,
                  thumbVisibility: true,
                  interactive: true,
                  child: Container(
                    // Leave the last line clear of the thumb. Even one
                    // line needs room for the whole finger target.
                    constraints: const BoxConstraints(minHeight: 44),
                    alignment: Alignment.center,
                    padding: const EdgeInsets.symmetric(vertical: 8),
                    // Give a tap on the line to the code before the track.
                    child: GestureDetector(
                      supportedDevices: const {PointerDeviceKind.touch},
                      excludeFromSemantics: true,
                      onTap: () => _point(touch: true),
                      // Holding a finger down is not a tap.
                      onLongPress: () {},
                      child: SizedBox(
                        width: double.infinity,
                        child: widget.child,
                      ),
                    ),
                  ),
                ),
              ),
              Positioned(top: 0, right: 0, child: _button(context)),
            ],
          ),
        ),
      ),
    );
  }
}
