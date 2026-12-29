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
            color: Lalia.quote,
            borderRadius: Lalia.tileCorners,
            clipBehavior: Clip.antiAlias,
            child: InkWell(
              onTap: () => store.dispatch(OpenLink(link.text)),
              child: Container(
                decoration: const BoxDecoration(
                  border: BorderDirectional(
                    start: BorderSide(color: Lalia.accent, width: 3),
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
                            style: const TextStyle(
                              fontSize: 12,
                              color: Lalia.aqua,
                            ),
                          ),
                          const SizedBox(height: 3),
                          Text(
                            preview.title,
                            maxLines: 2,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(
                              fontSize: 15,
                              fontWeight: FontWeight.w600,
                              color: Lalia.chrome,
                            ),
                          ),
                          if (preview.description.isNotEmpty) ...[
                            const SizedBox(height: 3),
                            Text(
                              preview.description,
                              maxLines: 2,
                              overflow: TextOverflow.ellipsis,
                              style: const TextStyle(
                                fontSize: 13,
                                color: Lalia.soft,
                              ),
                            ),
                          ],
                        ],
                      ),
                    ),
                    const SizedBox(width: 8),
                    const Glyph(Icons.open_in_new, size: 15, color: Lalia.dim),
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
