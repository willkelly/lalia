part of 'pane.dart';

/// Only chat fields decorate names. Leave note fields and the platform's
/// composing span to DraftController.
class ComposerController extends DraftController {
  _MentionBoxState? _box;

  KeyEventResult? mentionShortcut(UiEvent event) => _box?._shortcut(event);

  @override
  TextSpan buildTextSpan({
    required BuildContext context,
    TextStyle? style,
    required bool withComposing,
  }) {
    final box = _box;
    if (box == null || box._composing || !text.contains('@')) {
      return super.buildTextSpan(
        context: context,
        style: style,
        withComposing: withComposing,
      );
    }
    final spans = <TextSpan>[];
    var from = 0;
    for (final range in box._names.matches(text)) {
      if (from < range.start) {
        spans.add(TextSpan(text: text.substring(from, range.start)));
      }
      spans.add(
        TextSpan(
          text: range.textInside(text),
          style: const TextStyle(fontWeight: FontWeight.bold),
        ),
      );
      from = range.end;
    }
    if (from == 0) return TextSpan(style: style, text: text);
    if (from < text.length) spans.add(TextSpan(text: text.substring(from)));
    return TextSpan(style: style, children: spans);
  }
}

class _MentionBox extends StatefulWidget {
  const _MentionBox({
    super.key,
    required this.composer,
    required this.onKeyEvent,
    required this.child,
  });

  final Composer composer;
  final FocusOnKeyEventCallback onKeyEvent;
  final Widget child;

  @override
  State<_MentionBox> createState() => _MentionBoxState();
}

class _MentionBoxState extends State<_MentionBox> {
  Composer get _input => widget.composer;
  TextEditingController get _controller => _input.controller;
  UiState get _state => _input.store.state;
  EditableTextState? get _editor =>
      _input.focusNode.context?.findAncestorStateOfType<EditableTextState>();

  final _portal = OverlayPortalController();
  final _scroll = ScrollController(keepScrollOffset: false);
  late TextEditingValue _previous;
  late MentionRoster _roster;
  late String? _edit;
  MentionNames get _names => _input.store.mentionNames;
  MentionChoices? _choices;
  int _selected = 0;
  double _extent = 0;
  bool _accepting = false;
  bool _enterInPreedit = false;
  TextEditingValue? _commit;

  bool get _composing {
    final input = _controller;
    return input.value.composing.isValid ||
        input is DraftController && input.beforePreedit != null;
  }

  bool get _current =>
      _input.focusNode.hasPrimaryFocus &&
      _state.activeChat == _input.chat &&
      _state.conv(_input.chat).editing?.msg == _edit &&
      _state.canTypeIn(_input.chat, passOn: false) &&
      !_state.hasCommand(_input.chat) &&
      !_state.isDiscord(_input.chat);

  bool get _sameRoster => _roster == mentionRoster(_state.core);

  @override
  void initState() {
    super.initState();
    _roster = mentionRoster(_state.core);
    _scroll.addListener(_scrolled);
    _attach();
  }

  void _attach() {
    _previous = _controller.value;
    _edit = _state.conv(_input.chat).editing?.msg;
    if (_controller case final ComposerController input) input._box = this;
    _controller.addListener(_changed);
    _input.focusNode.addListener(_focusChanged);
  }

  void _detach(Composer input) {
    input.focusNode.removeListener(_focusChanged);
    input.controller.removeListener(_changed);
    if (input.controller case final ComposerController c when c._box == this) {
      c._box = null;
    }
    _choices = null;
    _commit = null;
    _enterInPreedit = false;
  }

  @override
  void didUpdateWidget(_MentionBox oldWidget) {
    super.didUpdateWidget(oldWidget);
    final old = oldWidget.composer;
    if (old.controller != _controller || old.focusNode != _input.focusNode) {
      _detach(old);
      _attach();
    }
    if (_choices != null && !_current) _choices = null;
    final changed = !_sameRoster;
    if (changed) {
      _roster = mentionRoster(_state.core);
      if (_choices case final previous?) {
        final choice = previous.names[_selected];
        _choices = _names.choices(_controller.value);
        _selected = max(0, _choices?.names.indexOf(choice) ?? 0);
        SchedulerBinding.instance.addPostFrameCallback((_) {
          if (mounted && _visible) _reveal();
        });
      }
    }
  }

  @override
  void dispose() {
    _detach(_input);
    _scroll.dispose();
    super.dispose();
  }

  void _focusChanged() {
    if (!_input.focusNode.hasPrimaryFocus) {
      _commit = null;
      _enterInPreedit = false;
      _close();
    }
  }

  // Reopen only for an edit, never for a rebuild, focus or caret movement.
  void _changed() {
    final before = _previous;
    final input = _controller;
    final value = _previous = input.value;
    final committed = before.composing.isValid && !_composing;
    _commit = null;
    if (committed && !_enterInPreedit && value.text.contains('@')) {
      // Some platforms deliver the commit before its key. Until this edit
      // has been shown, that Enter belongs to the input method.
      _commit = value;
      SchedulerBinding.instance.addPostFrameCallback((_) {
        if (identical(_commit, value)) _commit = null;
      });
    }
    if (!_composing) _enterInPreedit = false;
    final changed = committed || before.text != value.text;
    final offer =
        changed &&
        !_accepting &&
        !_composing &&
        value.text.contains('@') &&
        _current &&
        _sameRoster &&
        !(input is DraftController && input.replaying);
    final next = offer ? _names.choices(value) : null;
    if (next == null) {
      _close();
      return;
    }
    setState(() {
      _choices = next;
      _selected = 0;
      _extent = 0;
    });
    if (_scroll.hasClients) _scroll.jumpTo(0);
    if (!_portal.isShowing) _portal.show();
  }

  void _close() {
    _choices = null;
    if (_portal.isShowing) _portal.hide();
  }

  bool get _visible =>
      _choices != null && _extent > 0 && !_composing && _current && _sameRoster;

  KeyEventResult? _shortcut(UiEvent event) {
    if (event is LetGo || !_current) return null;
    if (_composing && _controller.text.contains('@')) {
      return KeyEventResult.skipRemainingHandlers;
    }
    if (event is! Escape || _choices == null) return null;
    _close();
    return KeyEventResult.handled;
  }

  void _accept(MentionChoices shown, int index) {
    if (!_visible || shown != _choices) return;
    final value = _controller.value;
    final range = shown.prefix;
    final name = '@${shown.names[index].name}';
    _close();
    _accepting = true;
    try {
      _editor?.userUpdateTextEditingValue(
        TextEditingValue(
          text: value.text.replaceRange(range.start, range.end, name),
          selection: TextSelection.collapsed(offset: range.start + name.length),
        ),
        SelectionChangedCause.keyboard,
      );
    } finally {
      _accepting = false;
    }
  }

  KeyEventResult _key(FocusNode node, KeyEvent event) {
    final key = event.logicalKey;
    final enter =
        key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter;
    if (_composing && enter && event is KeyDownEvent) _enterInPreedit = true;
    final keys = KeyContext.current();
    if (keys.editor case final result?) return result;
    if (_composing && (enter || _controller.text.contains('@')) ||
        _commit != null && enter && _current) {
      return KeyEventResult.skipRemainingHandlers;
    }
    if (_visible &&
        !keys.alt &&
        !keys.control &&
        !keys.meta &&
        !keys.shift &&
        event is! KeyUpEvent) {
      final choices = _choices!;
      if (enter || key == LogicalKeyboardKey.tab) {
        if (event is KeyDownEvent) _accept(choices, _selected);
        return KeyEventResult.handled;
      }
      final up = key == LogicalKeyboardKey.arrowUp;
      if (up || key == LogicalKeyboardKey.arrowDown) {
        setState(() {
          _selected = (_selected + (up ? -1 : 1)) % choices.names.length;
        });
        _reveal();
        return KeyEventResult.handled;
      }
    }
    return widget.onKeyEvent(node, event);
  }

  void _reveal() {
    if (!_scroll.hasClients) return;
    final top = _selected * _extent;
    final bottom = top + _extent - _scroll.position.viewportDimension;
    if (top < _scroll.offset) {
      _scroll.jumpTo(top);
    } else if (bottom > _scroll.offset) {
      _scroll.jumpTo(bottom);
    }
  }

  // Scrolling by mouse or touch must not leave a hidden choice selected.
  void _scrolled() {
    if (!_visible) return;
    final last = _choices!.names.length - 1;
    final first = min(last, max(0, (_scroll.offset / _extent).round()));
    final rows = max(1, (_scroll.position.viewportDimension / _extent).round());
    final index = max(first, min(_selected, first + rows - 1));
    if (index != _selected) setState(() => _selected = index);
  }

  @override
  Widget build(BuildContext context) => Focus(
    canRequestFocus: false,
    skipTraversal: true,
    onKeyEvent: _key,
    child: OverlayPortal.overlayChildLayoutBuilder(
      controller: _portal,
      overlayChildBuilder: (context, layout) =>
          _popup(context, layout.overlaySize),
      child: widget.child,
    ),
  );

  Widget _popup(BuildContext context, Size size) {
    _extent = 0;
    final shown = _choices;
    if (shown == null || !_current || _composing) {
      return const SizedBox.shrink();
    }
    final render = _editor?.renderEditable;
    final overlay = Overlay.of(context).context.findRenderObject();
    if (render == null || overlay == null || !render.hasSize) {
      return const SizedBox.shrink();
    }
    final caret = MatrixUtils.transformRect(
      render.getTransformTo(overlay),
      render.getLocalRectForCaret(_controller.selection.extent),
    );
    const gap = Lalia.gap;
    // The portal inherits the field's MediaQuery, where Scaffold may have
    // already consumed the keyboard inset. Its overlay spans the full view.
    final view = View.of(context);
    final top = view.padding.top / view.devicePixelRatio;
    final bottom =
        max(view.viewInsets.bottom, view.padding.bottom) /
        view.devicePixelRatio;
    final scale = lineScale(context);
    final width = min(size.width - 2 * gap, 320.0 * max(1.0, scale));
    final height = max(buttonSize(context, 36), lineHeight * scale + gap);
    final above = caret.top - top - 2 * gap;
    final below = size.height - bottom - caret.bottom - 2 * gap;
    final rows = min(5, min(shown.names.length, max(above, below) ~/ height));
    if (rows < 1 || width <= 0) return const SizedBox.shrink();
    _extent = height;
    return Stack(
      children: [
        Positioned(
          left: max(gap, min(caret.left, size.width - gap - width)),
          top: above >= below
              ? caret.top - gap - rows * height
              : caret.bottom + gap,
          width: width,
          height: rows * height,
          child: TextFieldTapRegion(
            child: Material(
              color: Look.of(context).dialog,
              elevation: 6,
              borderRadius: Look.of(context).tileCorners,
              clipBehavior: Clip.antiAlias,
              child: ListView.builder(
                controller: _scroll,
                padding: EdgeInsets.zero,
                itemCount: shown.names.length,
                itemExtent: height,
                itemBuilder: (_, i) => _option(shown, i, width),
              ),
            ),
          ),
        ),
      ],
    );
  }

  Widget _option(MentionChoices shown, int index, double width) {
    final look = Look.of(context);
    final choice = shown.names[index];
    final selected = index == _selected;
    final count = switch (choice.count) {
      1 => '',
      2 => ' · mentions both',
      final n => ' · mentions $n',
    };
    final name = isolated(choice.name);
    final label = '$name$count, ${index + 1} of ${shown.names.length}';
    final style = TextStyle(
      fontSize: _logFontSize,
      color: selected ? look.aqua : look.text,
    );
    void choose() => _accept(shown, index);
    return Semantics(
      identifier: ident('mention', _input.chat, '$index'),
      container: true,
      button: true,
      selected: selected,
      liveRegion: selected,
      // Change the live label too, even when both rows were already visible.
      label: selected ? 'Mention $label' : label,
      hint: selected ? 'Up or down to choose, Enter or Tab to insert' : null,
      hitTestBehavior: SemanticsHitTestBehavior.transparent,
      onTap: choose,
      excludeSemantics: true,
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        child: GestureDetector(
          onTap: choose,
          child: Container(
            color: selected ? look.selected : look.dialog,
            alignment: AlignmentDirectional.centerStart,
            padding: const EdgeInsets.symmetric(horizontal: Lalia.pad),
            child: m.Row(
              children: [
                Flexible(
                  child: Text(
                    name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: style,
                  ),
                ),
                // Even the longest name must leave the tie visible.
                if (count.isNotEmpty)
                  ConstrainedBox(
                    constraints: BoxConstraints(
                      maxWidth: max(0.0, (width - 2 * Lalia.pad) * .6),
                    ),
                    child: FittedBox(
                      fit: BoxFit.scaleDown,
                      child: Text(count, style: style),
                    ),
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
