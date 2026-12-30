import 'package:flutter/material.dart';

import 'hint.dart';
import 'model.dart' show Presence;
import 'theme.dart';

/// Shared name and link indicator. The surrounding control owns its
/// semantics and actions. A saved roster never supplies a live link.
class PersonRow extends StatelessWidget {
  const PersonRow(
    this.name, {
    super.key,
    this.presence,
    required this.style,
    this.maxLines = 1,
    this.numbered = false,
  });

  final String name;
  final Presence? presence;
  final TextStyle style;
  final int? maxLines;
  final bool numbered;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final text = Text(
      name,
      maxLines: maxLines,
      overflow: maxLines == null ? TextOverflow.visible : TextOverflow.ellipsis,
      style: style,
    );
    final link = presence;
    if (link == null && !numbered) return text;
    return Row(
      children: [
        SizedBox(
          width: Dot.size + (numbered ? 12 : Lalia.gap),
          child: link == null
              ? null
              : Align(
                  alignment: numbered ? Alignment.center : Alignment.centerLeft,
                  child: Hint(
                    link.label,
                    excludeFromSemantics: true,
                    child: Dot(link.connected ? look.online : look.textFaint),
                  ),
                ),
        ),
        Expanded(child: text),
      ],
    );
  }
}

class Dot extends StatelessWidget {
  const Dot(this.color, {super.key});
  final Color color;
  static const double size = 8;

  @override
  Widget build(BuildContext context) => Container(
    width: size,
    height: size,
    decoration: BoxDecoration(color: color, shape: BoxShape.circle),
  );
}
