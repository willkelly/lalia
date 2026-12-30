import 'dart:math';

import 'package:flutter/gestures.dart' show DragStartBehavior;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/voice.dart';
import 'hint.dart';
import 'ident.dart';
import 'theme.dart';

String placeWords(int degrees) => switch (degrees) {
  0 => 'In the middle',
  < 0 => '${-degrees}° left',
  _ => '$degrees° right',
};

int _within(int degrees) => degrees.clamp(-90, 90);

/// A place belongs to a person, who can be here with several devices. By
/// name, which also says who is drawn on top.
List<VoicePersonDto> onePerPerson(Iterable<VoicePersonDto> people) {
  final seen = <String>{};
  return [
    for (final p in people)
      if (p.memberIdHex.isNotEmpty && seen.add(p.memberIdHex)) p,
  ]..sort((a, b) {
    final byName = a.name.compareTo(b.name);
    return byName != 0 ? byName : a.memberIdHex.compareTo(b.memberIdHex);
  });
}

/// Me in the middle, and everybody else where I hear them.
class VoicePlaces extends StatefulWidget {
  const VoicePlaces({
    super.key,
    required this.width,
    required this.people,
    required this.heard,
    required this.focused,
    required this.onPlace,
  });

  /// A menu asks for its size before there is a layout.
  final double width;

  /// As [onePerPerson] gives them.
  final List<VoicePersonDto> people;

  /// Whether positional audio is on.
  final bool heard;

  /// A window without the focus ends a drag, as it ends a press.
  final bool focused;
  final void Function(String member, int degrees) onPlace;

  @override
  State<VoicePlaces> createState() => _VoicePlacesState();
}

class _VoicePlacesState extends State<VoicePlaces> {
  /// Who is under the hand, and where it is on the half circle of [radius].
  ({String member, double radius, double x, int degrees})? _hand;

  @override
  void didUpdateWidget(VoicePlaces old) {
    super.didUpdateWidget(old);
    final held = _hand?.member;
    final lost = old.focused && !widget.focused;
    if (lost || widget.people.every((p) => p.memberIdHex != held)) {
      _hand = null;
    }
  }

  void _drag(double dx) {
    final hand = _hand;
    if (hand == null) return;
    final x = hand.x + dx;
    final sine = (x / hand.radius).clamp(-1.0, 1.0);
    final degrees = (asin(sine) * 180 / pi).round();
    setState(
      () => _hand = (
        member: hand.member,
        radius: hand.radius,
        x: x,
        degrees: degrees,
      ),
    );
    if (degrees != hand.degrees) widget.onPlace(hand.member, degrees);
  }

  KeyEventResult _key(VoicePersonDto p, KeyEvent event) {
    final step = HardwareKeyboard.instance.isShiftPressed ? 1 : 5;
    final to = switch (event.logicalKey) {
      LogicalKeyboardKey.arrowLeft => p.place - step,
      LogicalKeyboardKey.arrowRight => p.place + step,
      LogicalKeyboardKey.home => -90,
      LogicalKeyboardKey.end => 90,
      _ => null,
    };
    if (to == null) return KeyEventResult.ignored;
    if (event is! KeyUpEvent) widget.onPlace(p.memberIdHex, _within(to));
    return KeyEventResult.handled;
  }

  /// Who would cover somebody stands further in, while there is room.
  Map<String, double> _radii(double outer) {
    final taken = <(double, int)>[];
    final radii = <String, double>{};
    for (final p in widget.people) {
      if (p.memberIdHex == _hand?.member) continue;
      var radius = outer;
      bool covered() => taken.any(
        (t) =>
            t.$1 == radius &&
            2 * radius * sin((t.$2 - p.place).abs() * pi / 360) < _Disc.size,
      );
      while (covered() && radius >= 3 * _Disc.size) {
        radius -= _Disc.size;
      }
      taken.add((radius, p.place));
      radii[p.memberIdHex] = radius;
    }
    return radii;
  }

  @override
  Widget build(BuildContext context) {
    final outer = (widget.width - _Disc.size) / 2;
    final radii = _radii(outer);
    final hand = _hand;
    Widget at(double radius, int degrees, Widget child) => Positioned(
      key: child.key,
      left: outer + radius * sin(degrees * pi / 180),
      top: outer - radius * cos(degrees * pi / 180),
      child: child,
    );
    return SizedBox(
      width: widget.width,
      height: outer + _Disc.size,
      child: Stack(
        children: [
          Positioned.fill(
            child: CustomPaint(painter: _Arc(outer, Look.of(context).line)),
          ),
          at(0, 0, _Disc('You', me: true, heard: widget.heard)),
          for (final p in widget.people)
            if (hand != null && hand.member == p.memberIdHex)
              at(
                hand.radius,
                hand.degrees,
                _person(p, hand.radius, hand.degrees),
              )
            else
              at(
                radii[p.memberIdHex]!,
                p.place,
                _person(p, radii[p.memberIdHex]!, p.place),
              ),
        ],
      ),
    );
  }

  Widget _person(VoicePersonDto p, double radius, int degrees) {
    void end() => setState(() => _hand = null);
    return Semantics(
      key: ValueKey(p.memberIdHex),
      identifier: ident('voice-spot', p.memberIdHex),
      container: true,
      slider: true,
      label: p.name,
      value: placeWords(degrees),
      increasedValue: placeWords(_within(degrees + 5)),
      decreasedValue: placeWords(_within(degrees - 5)),
      onIncrease: () => widget.onPlace(p.memberIdHex, _within(p.place + 5)),
      onDecrease: () => widget.onPlace(p.memberIdHex, _within(p.place - 5)),
      child: Focus(
        onKeyEvent: (_, event) => _key(p, event),
        child: Builder(
          builder: (context) => MouseRegion(
            cursor: SystemMouseCursors.resizeLeftRight,
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              dragStartBehavior: DragStartBehavior.down,
              onTap: Focus.of(context).requestFocus,
              onHorizontalDragStart: (_) => setState(
                () => _hand = (
                  member: p.memberIdHex,
                  radius: radius,
                  x: radius * sin(p.place * pi / 180),
                  degrees: p.place,
                ),
              ),
              onHorizontalDragUpdate: (e) => _drag(e.delta.dx),
              onHorizontalDragEnd: (_) => end(),
              onHorizontalDragCancel: end,
              child: Hint(
                '${p.name} · ${placeWords(degrees)}',
                excludeFromSemantics: true,
                child: _Disc(
                  p.name,
                  heard: widget.heard,
                  own: p.ownPlace,
                  focused: Focus.of(context).hasFocus,
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _Disc extends StatelessWidget {
  const _Disc(
    this.name, {
    required this.heard,
    this.me = false,
    this.own = false,
    this.focused = false,
  });
  static const size = 36.0;
  final String name;
  final bool heard, me, own, focused;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    return Container(
      width: size,
      height: size,
      padding: const EdgeInsets.all(3),
      alignment: Alignment.center,
      decoration: BoxDecoration(
        shape: BoxShape.circle,
        color: me && heard ? look.accent : look.panel,
        border: Border.all(
          width: focused ? 3 : 1,
          color: focused ? look.text : look.track,
        ),
      ),
      // The list below has the whole names.
      child: ExcludeSemantics(
        excluding: !me,
        child: FittedBox(
          child: Text(
            me ? name : name.characters.take(2).string,
            style: TextStyle(
              fontSize: 13,
              color: !heard
                  ? look.textFaint
                  : me
                  ? look.accentOn
                  : look.text,
              decoration: own ? TextDecoration.underline : null,
            ),
          ),
        ),
      ),
    );
  }
}

class _Arc extends CustomPainter {
  const _Arc(this.radius, this.color);
  final Color color;
  final double radius;

  @override
  void paint(Canvas canvas, Size size) => canvas.drawArc(
    Rect.fromCircle(
      center: Offset.zero.translate(
        radius + _Disc.size / 2,
        radius + _Disc.size / 2,
      ),
      radius: radius,
    ),
    pi,
    pi,
    false,
    Paint()
      ..style = PaintingStyle.stroke
      ..color = color,
  );

  @override
  bool shouldRepaint(_Arc old) => old.radius != radius || old.color != color;
}
