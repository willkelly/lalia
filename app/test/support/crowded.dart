import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

/// Less than this between two pieces reads as one piece.
const _least = 2.0;

/// The pieces of a row that stand on one another, or so close that they read
/// as one: two texts, or a text and the frame of a reaction.
///
/// A row is anything that is named after one thing: a chat, a message, what a
/// search found, a person. A widget within a text is a piece of its own.
List<String> crowded(WidgetTester tester) {
  final found = <String>[];
  for (final e in find.byType(Semantics).evaluate()) {
    if (!_isRow(e)) continue;
    final pieces = <({Object of, String text, Rect rect})>[];
    void read(Element e) {
      // An icon has its own margin.
      if (e.widget is Icon) return;
      final id = _id(e);
      if (id.startsWith('reaction:')) {
        pieces.add((of: e, text: id, rect: _at(e.renderObject! as RenderBox)));
        return;
      }
      if (e.renderObject case final RenderParagraph p
          when e.widget is RichText) {
        final text = p.text.toPlainText();
        for (final word in RegExp('[^\\s\ufffc]+').allMatches(text)) {
          for (final box in p.getBoxesForSelection(
            TextSelection(baseOffset: word.start, extentOffset: word.end),
          )) {
            pieces.add((of: p, text: word[0]!, rect: _on(p, box.toRect())));
          }
        }
      }
      e.visitChildren(read);
    }

    e.visitChildren(read);
    for (final (i, a) in pieces.indexed) {
      for (final b in pieces.skip(i + 1)) {
        final both = a.rect.intersect(b.rect);
        if (a.of != b.of && both.height > .5 && both.width > -_least + .01) {
          found.add('${_id(e)}: "${a.text}" and "${b.text}" by $both');
        }
      }
    }
  }
  return found;
}

String _id(Element e) => switch (e.widget) {
  Semantics(:final properties) => properties.identifier ?? '',
  _ => '',
};

/// What is named after one thing and lies in nothing else that is, but for the
/// pane or the dialog around it.
bool _isRow(Element e) {
  bool named(Element e) =>
      _id(e).contains(':') && !RegExp('^(pane|dialog):').hasMatch(_id(e));
  if (!named(e)) return false;
  var outer = true;
  e.visitAncestorElements((above) => outer = !named(above));
  return outer;
}

Rect _on(RenderBox box, Rect rect) =>
    MatrixUtils.transformRect(box.getTransformTo(null), rect);

Rect _at(RenderBox box) => _on(box, Offset.zero & box.size);
