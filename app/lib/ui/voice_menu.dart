import 'dart:math';

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';

import 'theme.dart';

/// All of the voice bar, also the notice above what scrolls: what a
/// [VoiceMenu] in it opens stands above this.
class VoiceMenuBar extends SingleChildRenderObjectWidget {
  const VoiceMenuBar({super.key, required Widget super.child});

  @override
  RenderObject createRenderObject(BuildContext context) => _RenderBar();
}

class _RenderBar extends RenderProxyBox {}

/// A button in the voice bar and what it opens, above the bar: the state of
/// the microphone and its button stay in sight.
class VoiceMenu extends StatefulWidget {
  const VoiceMenu({
    super.key,
    this.controller,
    this.onClose,
    this.page,
    required this.button,
    required this.children,
  });
  final MenuController? controller;
  final VoidCallback? onClose;

  /// Another page starts at its top.
  final Object? page;
  final Widget Function(VoidCallback toggle, bool isOpen) button;
  final List<Widget> children;

  static const _padding = 12.0;
  static double _width(BuildContext context) =>
      (MediaQuery.sizeOf(context).width - 32).clamp(0.0, 388.0);

  /// What [children] have.
  static double innerWidth(BuildContext context) =>
      _width(context) - 2 * _padding;

  @override
  State<VoiceMenu> createState() => _VoiceMenuState();
}

class _VoiceMenuState extends State<VoiceMenu> {
  late final _menu = widget.controller ?? MenuController();

  /// The bar begins so far above the button, and leaves so much above itself.
  double _above = 0, _room = 0;

  /// So far to the left that it keeps off the window's edge.
  double _aside = 0;

  void _toggle() {
    if (_menu.isOpen) return _menu.close();
    _measure();
    _menu.open();
  }

  void _measure() {
    Offset at(BuildContext of) =>
        (of.findRenderObject()! as RenderBox).localToGlobal(Offset.zero);
    final bar = context
        .findAncestorRenderObjectOfType<_RenderBar>()!
        .localToGlobal(Offset.zero)
        .dy;
    final above = max(0.0, at(context).dy - bar);
    final aside = min(
      0.0,
      MediaQuery.sizeOf(context).width -
          Lalia.gap -
          VoiceMenu._width(context) -
          at(context).dx,
    );
    if ((above, bar, aside) == (_above, _room, _aside)) return;
    setState(() {
      _above = above;
      _room = bar;
      _aside = aside;
    });
  }

  @override
  Widget build(BuildContext context) {
    if (_menu.isOpen) {
      // A notice makes the bar higher.
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && _menu.isOpen) _measure();
      });
    }
    return MenuAnchor(
      controller: _menu,
      alignmentOffset: Offset(_aside, _above + 4),
      onClose: widget.onClose,
      builder: (_, controller, _) => widget.button(_toggle, controller.isOpen),
      menuChildren: [
        SizedBox(
          width: VoiceMenu._width(context),
          child: ConstrainedBox(
            constraints: BoxConstraints(
              // The menu has edges of its own and keeps off the window's.
              maxHeight: max(0, _room - 32),
            ),
            // Takes the keyboard from the message box, so that Escape closes
            // what a click has opened.
            child: Focus(
              autofocus: true,
              skipTraversal: true,
              child: SingleChildScrollView(
                key: ValueKey(widget.page),
                padding: const EdgeInsets.all(VoiceMenu._padding),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: widget.children,
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }
}
