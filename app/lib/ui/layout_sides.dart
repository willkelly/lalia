import 'package:flutter/material.dart' hide Badge;

import 'file_card.dart' show byteSize;
import 'hint.dart';
import 'members.dart' show PeopleColumn;
import 'mentions.dart';
import 'message_file.dart' show FileName;
import 'model.dart';
import 'pane.dart' show Glyph, buttonSize, lineScale;
import 'sidebar.dart' show AtLeast, Badge, Pressable, Sidebar;
import 'store.dart';
import 'theme.dart';
import 'voice.dart' show VoiceCount;

class SideSymbol extends StatelessWidget {
  const SideSymbol(this.part, {super.key, this.count = 0, this.below});
  final String part;
  final int count;
  final Widget? below;

  @override
  Widget build(BuildContext context) => Align(
    alignment: Alignment.topCenter,
    child: FittedBox(
      fit: BoxFit.scaleDown,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          SizedBox.square(
            dimension: buttonSize(context, 40),
            child: Center(
              child: Glyph(switch (part) {
                'chat-list' => Icons.forum_outlined,
                'people' => Icons.people_outline,
                'mentions' => Icons.alternate_email,
                'files' => Icons.folder_outlined,
                _ => throw StateError('Unknown fixed part: $part'),
              }, size: 20),
            ),
          ),
          if (count > 0)
            Badge(count, filled: true, label: _unread(part, count)),
          ?below,
        ],
      ),
    ),
  );
}

String _unread(String part, int count) =>
    part == 'mentions' && count > 99 ? '99+' : UiState.unreadLabel(count);

class SideColumn extends StatefulWidget {
  const SideColumn({
    super.key,
    required this.store,
    required this.layout,
    required this.part,
    required this.composer,
    required this.onLeft,
  });
  final Store store;
  final SharedLayout layout;
  final String part;
  final FocusNode? composer;
  final bool onLeft;

  @override
  State<SideColumn> createState() => _SideColumnState();
}

class _SideColumnState extends State<SideColumn> {
  final _column = FocusNode(canRequestFocus: false);
  final _button = FocusNode();
  // Move the same focusable button from header to strip and back.
  final _key = GlobalKey();

  @override
  void dispose() {
    _button.dispose();
    _column.dispose();
    super.dispose();
  }

  void _toggle() {
    final store = widget.store;
    final layout = widget.layout;
    final part = widget.part;
    final inside = _column.hasFocus;
    final opening = layout.folded(part);
    store.dispatch(ToggleSide(layout, part));
    if (!inside || opening || store.state.activeSpace.layout == layout) return;
    final composer = widget.composer;
    if (composer != null &&
        composer.context != null &&
        composer.canRequestFocus) {
      composer.requestFocus();
    } else {
      _button.requestFocus();
    }
  }

  @override
  Widget build(BuildContext context) {
    final store = widget.store;
    final state = store.state;
    final part = widget.part;
    final folded = widget.layout.folded(part);
    final name = sideName(part);
    final label = '${folded ? 'Show' : 'Fold'} $name';
    final count = !folded
        ? 0
        : switch (part) {
            'chat-list' => state.sidebarOrder.fold<int>(
              0,
              (n, c) => n + state.loudCount(c.id),
            ),
            'mentions' => state.unreadMentions ?? 0,
            _ => 0,
          };
    final voice = folded && part == 'chat-list' && state.inVoice > 0;
    final button = Hint(
      label,
      key: _key,
      excludeFromSemantics: true,
      child: Pressable(
        identifier: '${folded ? 'show' : 'fold'}-$part',
        label: [
          label,
          if (count > 0) '${_unread(part, count)} unread',
          if (voice) state.inVoiceWords,
        ].join(', '),
        focusNode: _button,
        onTap: _toggle,
        radius: Lalia.radius,
        child: folded
            ? SideSymbol(
                part,
                count: count,
                below: voice
                    ? Padding(
                        padding: const EdgeInsets.only(top: Lalia.gap),
                        child: VoiceCount(state),
                      )
                    : null,
              )
            : SizedBox.square(
                dimension: buttonSize(context, 40),
                child: Center(
                  child: Glyph(
                    widget.onLeft ? Icons.chevron_left : Icons.chevron_right,
                    size: 20,
                  ),
                ),
              ),
      ),
    );
    return FocusTraversalGroup(
      child: Focus(
        focusNode: _column,
        canRequestFocus: false,
        child: folded
            ? Material(
                color: Look.of(context).side,
                borderRadius: Look.of(context).tileCorners,
                child: button,
              )
            : AtLeast(
                height: 150 * lineScale(context),
                alignment: Alignment.topCenter,
                builder: (context, _) => switch (part) {
                  'chat-list' => Sidebar(store: store, fold: button),
                  'people' => PeopleColumn(
                    state: state,
                    dispatch: store.dispatch,
                    fold: button,
                  ),
                  'mentions' => MentionsColumn(store, button),
                  'files' => FilesColumn(store, button),
                  _ => throw StateError('Unknown fixed part: $part'),
                },
              ),
      ),
    );
  }
}

class _Side extends StatelessWidget {
  const _Side(this.name, this.body, this.fold, {this.open});
  final String name;
  final Widget body;
  final Widget fold;
  final VoidCallback? open;

  @override
  Widget build(BuildContext context) => Semantics(
    identifier: 'layout-${name.toLowerCase()}',
    container: true,
    explicitChildNodes: true,
    child: Material(
      color: Look.of(context).side,
      clipBehavior: Clip.antiAlias,
      borderRadius: Look.of(context).tileCorners,
      child: Padding(
        padding: const EdgeInsets.all(Lalia.gap),
        child: Column(
          children: [
            Row(
              children: [
                Expanded(
                  child: TextButton(onPressed: open, child: Text(name)),
                ),
                fold,
              ],
            ),
            Expanded(child: body),
          ],
        ),
      ),
    ),
  );
}

class MentionsColumn extends StatelessWidget {
  const MentionsColumn(this.store, this.fold, {super.key});
  final Store store;
  final Widget fold;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final d = s.mentionsView;
    return _Side(
      'Mentions',
      d != null
          ? Mentions(store: store, dialog: d, fixed: true)
          : s.core.mentionRevision == null || s.coreStopped != null
          ? const Text('Mentions are unavailable.')
          : const Text('Looking through older messages…'),
      fold,
      open: d == null ? null : () => store.dispatch(const OpenMentions()),
    );
  }
}

/// The list follows current-chat, even when a numbered place has focus.
/// Use just the loaded posts and file cards. A click goes to the controls
/// on the actual post; no second picture request or download is started.
class FilesColumn extends StatelessWidget {
  const FilesColumn(this.store, this.fold, {super.key});
  final Store store;
  final Widget fold;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final id = s.activeSpace.currentSlot?.chat;
    if (id == null || !s.layoutChat(id) || s.coreStopped != null) {
      return _Side(
        'Files',
        const Text('Choose a chat to see its files.'),
        fold,
      );
    }
    final cards = s.hasSharedFiles(id);
    final entries = [
      if (!s.loading(id))
        for (final row in s.rowsOf(id).reversed)
          if (row.gap == null)
            for (final file in row.files)
              (file.name, file.size, VisitFilePost(row)),
      if (cards)
        for (final file in s.filesOf(id))
          (file.filename, file.blob.size, ShowFiles(id, first: keyOf(file))),
    ];
    return _Side(
      'Files',
      ListView.builder(
        key: ValueKey(id),
        primary: false,
        itemCount: entries.length + 1,
        itemBuilder: (context, i) {
          if (i == 0) {
            return Text(
              [
                s.labelName(id),
                if (s.loading(id))
                  'Loading messages…'
                else if (entries.isEmpty)
                  'No files in these messages.',
              ].join('\n'),
              textAlign: TextAlign.center,
            );
          }
          final (name, size, event) = entries[i - 1];
          return ListTile(
            dense: true,
            contentPadding: const EdgeInsets.symmetric(horizontal: Lalia.gap),
            title: FileName(name),
            subtitle: Text(byteSize(size)),
            onTap: () => store.dispatch(event),
          );
        },
      ),
      fold,
      open: cards ? () => store.dispatch(ShowFiles(id)) : null,
    );
  }
}
