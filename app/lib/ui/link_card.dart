import 'package:flutter/material.dart';

import '../core/links.dart';
import '../core/protocol.dart' as chat;
import 'hint.dart';
import 'ident.dart';
import 'model.dart';
import 'pane.dart' show Glyph;
import 'store.dart';
import 'theme.dart';

class LinkCard extends StatelessWidget {
  const LinkCard({
    super.key,
    required this.store,
    required this.row,
    required this.preview,
  });

  final Store store;
  final chat.Row row;
  final chat.LinkPreview preview;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final link = previewLinks(
      row.text,
    ).where((l) => l.text == preview.url).firstOrNull;
    if (link == null) return const SizedBox.shrink();
    return Semantics(
      identifier: ident('preview', row.chat, row.id),
      container: true,
      link: true,
      enabled: true,
      child: Hint(
        link.text,
        child: Container(
          constraints: const BoxConstraints(maxWidth: 480),
          margin: const EdgeInsets.symmetric(vertical: 5),
          child: Material(
            color: look.quote,
            borderRadius: look.tileCorners,
            clipBehavior: Clip.antiAlias,
            child: inkTarget(
              onTap: () => store.dispatch(OpenLink(link.text)),
              child: Container(
                decoration: BoxDecoration(
                  border: BorderDirectional(
                    start: BorderSide(color: look.accent, width: 3),
                  ),
                ),
                padding: const EdgeInsets.symmetric(
                  horizontal: 12,
                  vertical: 10,
                ),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            link.uri.host,
                            textDirection: TextDirection.ltr,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(fontSize: 12, color: look.aqua),
                          ),
                          const SizedBox(height: 3),
                          Text(
                            preview.title,
                            maxLines: 2,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              fontSize: 15,
                              fontWeight: FontWeight.w600,
                              color: look.chrome,
                            ),
                          ),
                          if (preview.description.isNotEmpty) ...[
                            const SizedBox(height: 3),
                            Text(
                              preview.description,
                              maxLines: 2,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(fontSize: 13, color: look.soft),
                            ),
                          ],
                        ],
                      ),
                    ),
                    const SizedBox(width: 8),
                    Glyph(Icons.open_in_new, size: 15, color: look.dim),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
