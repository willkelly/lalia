import 'dart:math';

import 'package:flutter/material.dart';

/// Keep the words above the whole bar of film controls.
class HintsAbove extends InheritedWidget {
  const HintsAbove({super.key, required this.top, required super.child});
  final GlobalKey top;

  @override
  bool updateShouldNotify(HintsAbove old) => top != old.top;
}

/// A plain hint. The button owns the hover, even when its words cover
/// another button. A popover with actions of its own needs a menu instead.
class Hint extends StatelessWidget {
  const Hint(
    this.words, {
    super.key,
    this.beside = false,
    this.excludeFromSemantics = false,
    this.triggerMode,
    this.tooltipKey,
    required this.child,
  });

  final String words;
  final bool beside, excludeFromSemantics;
  final TooltipTriggerMode? triggerMode;
  final GlobalKey<RawTooltipState>? tooltipKey;
  final Widget child;

  // The icon supplies the name inside the button's semantics boundary.
  // Speaking the same words as a tooltip as well would repeat them.
  static Hint button(
    String words,
    Widget icon,
    VoidCallback? press, {
    Key? key,
    String? semanticLabel,
    bool filled = false,
    bool autofocus = false,
    double? iconSize,
    Color? color,
    EdgeInsetsGeometry? padding,
    BoxConstraints? constraints,
    VisualDensity? visualDensity,
    ButtonStyle? style,
  }) {
    final make = filled ? IconButton.filled : IconButton.new;
    return Hint(
      words,
      key: key,
      excludeFromSemantics: true,
      child: make(
        icon: Semantics(label: semanticLabel ?? words, child: icon),
        onPressed: press,
        autofocus: autofocus,
        iconSize: iconSize,
        color: color,
        padding: padding,
        constraints: constraints,
        visualDensity: visualDensity,
        style: style,
      ),
    );
  }

  /// A popup builds an IconButton for [icon]. With a custom child its
  /// InkWell needs the button role too. Giving it twice splits off a
  /// second button that cannot take focus.
  static Hint menu(
    String words,
    Widget icon,
    Widget Function(Widget) popup, {
    bool customChild = false,
  }) => Hint(
    words,
    excludeFromSemantics: true,
    child: popup(
      Semantics(button: customChild ? true : null, label: words, child: icon),
    ),
  );

  @override
  Widget build(BuildContext context) {
    if (words.isEmpty || !TooltipVisibility.of(context)) return child;
    final theme = TooltipTheme.of(context);
    final bar = context.dependOnInheritedWidgetOfExactType<HintsAbove>()?.top;
    final touch =
        Theme.of(context).materialTapTargetSize == MaterialTapTargetSize.padded;
    final label = Container(
      constraints: BoxConstraints(minHeight: touch ? 32 : 24),
      padding: EdgeInsets.symmetric(horizontal: touch ? 16 : 8, vertical: 4),
      decoration: theme.decoration,
      child: DefaultTextStyle(
        style: theme.textStyle ?? Theme.of(context).textTheme.bodyMedium!,
        child: Center(
          widthFactor: 1,
          heightFactor: 1,
          child: Text.rich(TextSpan(text: words)),
        ),
      ),
    );
    return RawTooltip(
      key: tooltipKey,
      semanticsTooltip: excludeFromSemantics ? null : words,
      triggerMode: triggerMode ?? TooltipTriggerMode.longPress,
      // RawTooltip puts its own mouse region *outside* its builder. Give
      // that region no area. Its position anchors the visible overlay.
      positionDelegate: (at) =>
          beside ? at.target - Offset(at.targetSize.width / 2, 0) : at.target,
      tooltipBuilder: (_, animation) => _HintPortal(
        builder: (context, info) {
          final anchor = MatrixUtils.transformPoint(
            info.childPaintTransform,
            Offset.zero,
          );
          final box = bar?.currentContext?.findRenderObject();
          final overlay = Overlay.of(context).context.findRenderObject();
          final top = box is RenderBox
              ? box.localToGlobal(Offset.zero, ancestor: overlay).dy
              : null;
          return Positioned.fill(
            bottom: MediaQuery.maybeViewInsetsOf(context)?.bottom ?? 0,
            child: IgnorePointer(
              child: ExcludeSemantics(
                child: CustomSingleChildLayout(
                  delegate: _Place(anchor, beside, top),
                  child: FadeTransition(opacity: animation, child: label),
                ),
              ),
            ),
          );
        },
      ),
      child: child,
    );
  }
}

class _HintPortal extends StatefulWidget {
  const _HintPortal({required this.builder});
  final OverlayChildLayoutBuilder builder;

  @override
  State<_HintPortal> createState() => _HintPortalState();
}

class _HintPortalState extends State<_HintPortal>
    with AutomaticKeepAliveClientMixin {
  final _controller = OverlayPortalController()..show();

  // A list can drop a row and ask for it again in one layout. Keep it
  // until the hint is gone: reattaching its overlay during layout throws.
  @override
  bool get wantKeepAlive => true;

  @override
  Widget build(BuildContext context) {
    super.build(context);
    return OverlayPortal.overlayChildLayoutBuilder(
      controller: _controller,
      overlayChildBuilder: widget.builder,
      child: const SizedBox.shrink(),
    );
  }
}

class _Place extends SingleChildLayoutDelegate {
  const _Place(this.anchor, this.beside, this.top);
  final Offset anchor;
  final bool beside;
  final double? top;

  @override
  BoxConstraints getConstraintsForChild(BoxConstraints constraints) =>
      constraints.loosen();

  @override
  Offset getPositionForChild(Size size, Size childSize) {
    if (beside) {
      return Offset(
        max(0, anchor.dx - childSize.width - 4),
        anchor.dy - childSize.height / 2,
      );
    }
    final usual = positionDependentBox(
      size: size,
      childSize: childSize,
      target: anchor,
      verticalOffset: 24,
      preferBelow: true,
    );
    return top == null
        ? usual
        : Offset(usual.dx, max(0, top! - childSize.height - 4));
  }

  @override
  bool shouldRelayout(_Place old) =>
      old.anchor != anchor || old.beside != beside || old.top != top;
}
