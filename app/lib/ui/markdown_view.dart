// A shared document as it reads: the blocks of its Markdown source laid
// out, with its checkboxes and links live.  What is tapped is reported
// and nothing more: a checkbox as the splice of the source that flips
// it, a link as where it goes.

import 'dart:convert';
import 'dart:math';

import 'package:flutter/material.dart';

import '../core/markdown.dart';
import '../core/notes.dart';
import 'ident.dart';
import 'note_figures.dart';
import 'theme.dart';

/// The most cells, counting the header's, a table is drawn as a grid with.
const int tableCells = 600;

class MarkdownView extends StatelessWidget {
  const MarkdownView({
    super.key,
    required this.source,
    required this.id,
    this.onEdit,
    this.onLink,
    this.onDoc,
  });

  final String source;

  /// Names this view among the others on screen.
  final String id;

  /// A checkbox was tapped: the change to [source] that flips it.
  /// Without this the checkboxes only show.
  final void Function(Splice)? onEdit;

  /// A link to a web page was chosen.
  final void Function(Uri)? onLink;

  /// A link to another document was chosen: its id.
  final void Function(String docId)? onDoc;

  // The bundled monospace, with its fallbacks: a family the build does
  // not carry is one a browser asks a font server for.
  static const _mono = Lalia.code;

  /// How far each level of a list is set in, and the most levels shown
  /// apart, so that the deepest still has room in a narrow view.
  static const _indent = 16.0;
  static const _levels = 4;

  @override
  Widget build(BuildContext context) {
    final parts = blocks(source);
    return Semantics(
      identifier: ident('md', id),
      container: true,
      explicitChildNodes: true,
      child: SelectionArea(
        child: ListView.builder(
          padding: const EdgeInsets.all(12),
          itemCount: parts.length,
          itemBuilder: (context, i) => _block(Theme.of(context), parts[i]),
        ),
      ),
    );
  }

  Widget _block(ThemeData theme, Block block) {
    final text = theme.textTheme;
    final body = (text.bodyLarge ?? const TextStyle()).merge(Lalia.document);
    final fill = theme.colorScheme.surfaceContainerHighest;
    switch (block) {
      case Heading(:final level):
        final style = [
          text.headlineMedium,
          text.headlineSmall,
          text.titleLarge,
          text.titleMedium,
          text.titleSmall,
          text.bodyLarge,
        ][level - 1];
        return Padding(
          padding: const EdgeInsets.symmetric(vertical: 6),
          child: Semantics(
            header: true,
            child: _rich(
              theme,
              block.text,
              (style ?? body)
                  .merge(Lalia.document)
                  .copyWith(
                    fontWeight: Lalia.documentBold,
                    fontSize: level == 1 ? 32 : null,
                    letterSpacing: level <= 2 ? -.5 : null,
                  ),
            ),
          ),
        );
      case Paragraph():
        return _rich(theme, block.text, body);
      case Item():
        return _item(theme, block, body);
      case TableBlock():
        // A grid has a cell for every column of every row.  One that
        // would be too large to lay out, or that has a row with more
        // cells than there are columns to put them in, is shown as it
        // was written, so nothing is slow and nothing is left out.
        final cells = block.header.length * (block.rows.length + 1);
        final fits =
            cells <= tableCells &&
            block.rows.every((r) => r.length <= block.header.length);
        return fits
            ? _table(
                theme,
                block,
                body.copyWith(
                  fontFeatures: const [FontFeature.tabularFigures()],
                ),
              )
            : _verbatim(block.start, block.end, body, fill);
      case CodeBlock(text: (:final start, :final end)):
        return _verbatim(start, end, body, fill);
      case Quote():
        return DecoratedBox(
          decoration: BoxDecoration(
            border: Border(
              left: BorderSide(color: theme.dividerColor, width: 3),
            ),
          ),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(12, 2, 0, 2),
            child: _rich(theme, block.text, body),
          ),
        );
      case Rule():
        return const Divider();
      case Blank():
        return const SizedBox(height: 12);
    }
  }

  Widget _item(ThemeData theme, Item item, TextStyle style) {
    final edit = onEdit;
    final marker = switch (item) {
      BulletItem() => SizedBox(width: 24, child: Text('•', style: style)),
      OrderedItem(:final number) => ConstrainedBox(
        constraints: const BoxConstraints(minWidth: 24, maxWidth: 80),
        child: Padding(
          padding: const EdgeInsets.only(right: 6),
          child: Text(
            '$number.',
            style: style,
            softWrap: false,
            overflow: TextOverflow.fade,
          ),
        ),
      ),
      CheckItem(:final checked, :final mark) => Semantics(
        identifier: ident('md-check', id, '$mark'),
        label: _plain(spans(source, item.text.start, item.text.end)),
        container: true,
        child: Checkbox(
          value: checked,
          visualDensity: VisualDensity.compact,
          materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
          onChanged: edit == null ? null : (_) => edit(toggle(source, item)),
        ),
      ),
    };
    return Padding(
      padding: EdgeInsets.only(left: _indent * min(item.depth, _levels)),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          marker,
          Expanded(
            child: Padding(
              // Beside a checkbox the first line sits level with the box.
              padding: EdgeInsets.only(top: item is CheckItem ? 4 : 0),
              child: _rich(theme, item.text, style),
            ),
          ),
        ],
      ),
    );
  }

  /// The source from [start] to [end] as written, less its last line
  /// ending.
  Widget _verbatim(int start, int end, TextStyle style, Color fill) {
    final text = _whole(
      source.substring(start, end).replaceFirst(RegExp(r'\r?\n$'), ''),
    );
    return ColoredBox(
      color: fill,
      child: SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        padding: const EdgeInsets.all(8),
        child: Text(
          text,
          softWrap: false,
          style: style.merge(Lalia.caseFor(_mono, text)),
        ),
      ),
    );
  }

  Widget _table(ThemeData theme, TableBlock table, TextStyle style) {
    // A row short of cells is filled out to the width of the header.
    TableRow row(List<Range> cells, TextStyle style) => TableRow(
      children: [
        for (var i = 0; i < table.header.length; i++)
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 320),
              child: i < cells.length
                  ? _rich(theme, cells[i], style)
                  : const SizedBox(),
            ),
          ),
      ],
    );
    return LayoutBuilder(
      builder: (context, box) => SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: ConstrainedBox(
          constraints: BoxConstraints(minWidth: box.maxWidth),
          child: Table(
            defaultColumnWidth: const IntrinsicColumnWidth(),
            columnWidths: {
              table.header.length - 1: const IntrinsicColumnWidth(flex: 1),
            },
            border: TableBorder.all(color: theme.dividerColor),
            children: [
              row(table.header, style.copyWith(fontWeight: Lalia.documentBold)),
              for (final cells in table.rows) row(cells, style),
            ],
          ),
        ),
      ),
    );
  }

  Widget _rich(ThemeData theme, Range text, TextStyle style) =>
      Text.rich(_styled(theme, spans(source, text.start, text.end), style));

  TextSpan _styled(ThemeData theme, List<Span> spans, TextStyle style) =>
      TextSpan(
        style: style,
        children: [for (final span in spans) _inline(theme, span, style)],
      );

  InlineSpan _inline(ThemeData theme, Span span, TextStyle style) =>
      switch (span) {
        Plain() => noteProse(_plain([span]), style),
        Escape() => TextSpan(text: _plain([span])),
        Code() => _code(theme, _plain([span]), style),
        Strong(:final children) => _styled(
          theme,
          children,
          style.copyWith(fontWeight: Lalia.documentBold),
        ),
        Emphasis(:final children) => _styled(
          theme,
          children,
          style.copyWith(fontStyle: FontStyle.italic),
        ),
        Link(:final children) => _link(
          _open(span),
          _styled(
            theme,
            children,
            style.copyWith(
              color: theme.colorScheme.primary,
              decoration: TextDecoration.underline,
            ),
          ),
        ),
      };

  TextSpan _code(ThemeData theme, String text, TextStyle style) => TextSpan(
    text: text,
    style: Lalia.caseFor(_mono, text).copyWith(
      fontWeight: style.fontWeight == Lalia.documentBold
          ? FontWeight.bold
          : FontWeight.normal,
      backgroundColor: theme.colorScheme.surfaceContainerHighest,
    ),
  );

  WidgetSpan _link(VoidCallback? open, TextSpan label) => WidgetSpan(
    alignment: PlaceholderAlignment.baseline,
    baseline: TextBaseline.alphabetic,
    child: Semantics(
      container: true,
      link: true,
      enabled: open != null,
      child: InkWell(
        onTap: open,
        // What is set within a line is scaled with the line.
        child: MediaQuery.withNoTextScaling(child: Text.rich(label)),
      ),
    ),
  );

  /// Reports that [link] was chosen, if anyone is to be told.
  VoidCallback? _open(Link link) {
    final web = onLink;
    final doc = onDoc;
    return switch (link) {
      WebLink(:final uri) => web == null ? null : () => web(uri),
      DocLink(doc: final id) => doc == null ? null : () => doc(id),
    };
  }

  /// [text] with the replacement character for each half of a surrogate
  /// pair that is by itself, which cannot be drawn.
  static String _whole(String text) => utf8.decode(utf8.encode(text));

  /// What [spans] read as, markers gone.
  String _plain(List<Span> spans) => _whole(
    [
      for (final span in spans)
        switch (span) {
          Plain(:final start, :final end) => _paragraph(
            source.substring(start, end),
          ),
          Escape(:final start, :final end) => source.substring(start + 1, end),
          Code(text: (:final start, :final end)) => source.substring(
            start,
            end,
          ),
          Strong(:final children) ||
          Emphasis(:final children) ||
          Link(:final children) => _plain(children),
        },
    ].join(),
  );

  // Join soft wraps, but keep a break marked by two spaces or an
  // unescaped backslash. Escaped backslashes are separate Escape spans.
  static String _paragraph(String text) {
    if (!text.contains('\n')) return text;
    final lines = text.split(RegExp(r'\r?\n[ \t]*'));
    final out = StringBuffer();
    for (final line in lines.take(lines.length - 1)) {
      if (line.endsWith(r'\')) {
        out.writeln(line.substring(0, line.length - 1));
      } else if (line.endsWith('  ')) {
        out.writeln(line.trimRight());
      } else {
        out.write(line.trimRight());
        out.write(' ');
      }
    }
    return (out..write(lines.last)).toString();
  }
}
