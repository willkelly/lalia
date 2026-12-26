import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/scheduler.dart';

/// Shows [items] beside the message at [line], never over it, and stays with it
/// when the list moves. The menu closes when [line] shows another message or
/// none, and when the message leaves the window.
void showMessageMenu({
  required BuildContext line,
  required BuildContext button,
  required bool Function() there,
  required List<PopupMenuEntry<String>> items,
}) {
  final navigator = Navigator.of(line);
  final overlay = navigator.overlay!.context.findRenderObject()! as RenderBox;
  Offset at(BuildContext context, Offset point) =>
      (context.findRenderObject()! as RenderBox).localToGlobal(
        point,
        ancestor: overlay,
      );
  final row = line.findRenderObject()! as RenderBox;
  final pressed = button.size!;
  _Message? message() {
    if (!line.mounted || !row.attached || !there()) return null;
    final all = row.localToGlobal(Offset.zero, ancestor: overlay) & row.size;
    final view = RenderAbstractViewport.maybeOf(row);
    if (view == null) return (all: all, seen: all);
    final box = view as RenderBox;
    final seen = all.intersect(
      box.localToGlobal(Offset.zero, ancestor: overlay) & box.size,
    );
    // A message that ends right where the list begins can still have the last
    // bits of a sum in view.
    return seen.height > precisionErrorTolerance
        ? (all: all, seen: seen)
        : null;
  }

  final first = message();
  if (first == null) return;
  navigator.push(
    _MessageMenuRoute(
      items: items,
      first: first,
      button:
          at(button, Offset.zero) - at(line, Offset.zero) &
          Size(pressed.width, pressed.height),
      themes: InheritedTheme.capture(from: line, to: navigator.context),
      barrierLabel: MaterialLocalizations.of(line).menuDismissLabel,
      message: message,
    ),
  );
}

/// A message on the screen: all of it, and the part that can be seen.
typedef _Message = ({Rect all, Rect seen});

class _MessageMenuRoute extends PopupRoute<String> {
  _MessageMenuRoute({
    required this.items,
    required this.button,
    required this.themes,
    required this.barrierLabel,
    required this.first,
    required this.message,
  }) : super(traversalEdgeBehavior: TraversalEdgeBehavior.closedLoop);

  final List<PopupMenuEntry<String>> items;

  /// Seen from the corner of the message.
  final Rect button;
  final CapturedThemes themes;
  final _Message first;
  final _Message? Function() message;

  @override
  final String barrierLabel;
  @override
  bool get barrierDismissible => true;
  @override
  Color? get barrierColor => null;

  /// Once something is chosen the menu is gone at once, so that what was
  /// chosen can be seen.
  @override
  Duration get transitionDuration => Duration.zero;

  @override
  Widget buildPage(
    BuildContext context,
    Animation<double> animation,
    Animation<double> secondaryAnimation,
  ) => _Beside(
    button: button,
    first: first,
    message: message,
    safe: MediaQuery.paddingOf(context),
    onGone: () {
      if (isActive) navigator!.removeRoute(this);
    },
    child: themes.wrap(
      Builder(
        builder: (context) {
          final look = PopupMenuTheme.of(context);
          return Material(
            type: MaterialType.card,
            elevation: 3,
            color: look.color,
            shape: look.shape,
            surfaceTintColor: look.surfaceTintColor,
            child: ConstrainedBox(
              constraints: const BoxConstraints(minWidth: 112, maxWidth: 280),
              child: IntrinsicWidth(
                stepWidth: 56,
                child: Semantics(
                  role: SemanticsRole.menu,
                  scopesRoute: true,
                  namesRoute: true,
                  explicitChildNodes: true,
                  label: MaterialLocalizations.of(context).popupMenuLabel,
                  child: SingleChildScrollView(
                    padding: const EdgeInsets.symmetric(vertical: 8),
                    child: ListBody(children: items),
                  ),
                ),
              ),
            ),
          );
        },
      ),
    ),
  );
}

class _Beside extends SingleChildRenderObjectWidget {
  const _Beside({
    required this.button,
    required this.first,
    required this.message,
    required this.safe,
    required this.onGone,
    super.child,
  });
  final Rect button;
  final _Message first;
  final _Message? Function() message;
  final EdgeInsets safe;
  final VoidCallback onGone;

  @override
  RenderObject createRenderObject(BuildContext context) =>
      _RenderBeside(button, first, message, onGone, safe);

  @override
  void updateRenderObject(BuildContext context, _RenderBeside renderObject) =>
      renderObject.safe = safe;
}

/// The list is laid out in the same frame, before or after this. So the place
/// of the message is read when painting, when all have theirs. If the menu
/// needs another height there, it is not painted in this one frame.
class _RenderBeside extends RenderShiftedBox {
  _RenderBeside(this.button, this._at, this.message, this.onGone, this._safe)
    : super(null);

  final Rect button;
  final _Message? Function() message;
  final VoidCallback onGone;
  _Message _at;
  Size _want = Size.zero;

  EdgeInsets _safe;
  set safe(EdgeInsets value) {
    if (value == _safe) return;
    _safe = value;
    markNeedsLayout();
  }

  /// Below the message if the menu fits there, or else above it. If it fits
  /// in neither place it is made shorter and scrolls. Only a message that
  /// leaves no room at all is covered, and then not by more than half.
  Rect _place() {
    final (:all, :seen) = _at;
    final top = _safe.top + 8, bottom = size.height - _safe.bottom - 8;
    final below = bottom - seen.bottom, above = seen.top - top;
    final (double y, double height) = _want.height <= below
        ? (seen.bottom, _want.height)
        : _want.height <= above
        ? (seen.top - _want.height, _want.height)
        // The reactions and two choices.
        : max(below, above) >= 150
        ? below >= above
              ? (seen.bottom, below)
              : (top, above)
        : () {
            final height = min(_want.height, (bottom - top) / 2);
            final under = all.top + button.bottom;
            return (under.clamp(top, bottom - height).toDouble(), height);
          }();
    final left = all.left + button.left, right = all.left + button.right;
    final x = left > size.width - right ? right - _want.width : left;
    final most = size.width - _safe.right - 8 - _want.width;
    return Rect.fromLTWH(
      x.clamp(_safe.left + 8, max(_safe.left + 8, most)).toDouble(),
      y,
      _want.width,
      height,
    );
  }

  @override
  bool get sizedByParent => true;
  @override
  Size computeDryLayout(BoxConstraints constraints) => constraints.biggest;

  @override
  void performLayout() {
    _want = child!.getDryLayout(
      BoxConstraints.loose(
        _safe.deflateSize(size),
      ).deflate(const EdgeInsets.all(8)),
    );
    final place = _place();
    child!.layout(BoxConstraints.tight(place.size));
    (child!.parentData! as BoxParentData).offset = place.topLeft;
  }

  bool _shown = false;

  @override
  bool hitTestChildren(BoxHitTestResult result, {required Offset position}) =>
      _shown && super.hitTestChildren(result, position: position);

  @override
  void paint(PaintingContext context, Offset offset) {
    _shown = false;
    final now = message();
    if (now == null) return _later(onGone);
    if (now != _at) {
      _at = now;
      _later(markNeedsLayout);
      final place = _place();
      if (place.size != child!.size) return;
      (child!.parentData! as BoxParentData).offset = place.topLeft;
    }
    _shown = true;
    super.paint(context, offset);
  }

  void _later(VoidCallback act) =>
      SchedulerBinding.instance.addPostFrameCallback((_) {
        if (attached) act();
      });

  int? _frame;
  void _watch() =>
      _frame = SchedulerBinding.instance.scheduleFrameCallback((_) {
        markNeedsPaint();
        _watch();
      }, scheduleNewFrame: false);

  @override
  void attach(PipelineOwner owner) {
    super.attach(owner);
    _watch();
  }

  @override
  void detach() {
    SchedulerBinding.instance.cancelFrameCallbackWithId(_frame!);
    super.detach();
  }
}
