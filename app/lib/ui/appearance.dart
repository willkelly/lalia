import 'dart:typed_data';

import 'package:flutter/material.dart';

import '../core/outside.dart' show isolated;
import '../core/protocol.dart' show FileUse;
import 'app.dart' show LayoutFit, StripFit;
import 'appearance_file.dart';
import 'appearance_io.dart';
import 'desktop_files.dart';
import 'model.dart';
import 'store.dart';
import 'theme.dart';

Future<void> previewSavedLayout(Store store, FileUse post) async {
  if (store.closed || store.state.dialog != null) return;
  store.dispatch(OpenAppearance(post: post));
  if (store.state.dialog case AppearanceDialog d when d.post == post) {
    await _read(store, d, post.savedPath!);
  }
}

Future<void> _read(Store store, AppearanceDialog d, String path) async {
  try {
    final file = await readAppearance(path, expectedSize: d.post?.file.size);
    if (store.closed || store.state.dialog != d) return;
    store.dispatch(PreviewLayout(d, SharedLayout.read(file)));
  } on FormatException catch (e) {
    if (!store.closed) store.dispatch(AppearanceNotice(d, e.message));
  } on Exception {
    if (!store.closed) {
      store.dispatch(AppearanceNotice(d, 'Could not read this file.'));
    }
  }
}

class Appearance extends StatelessWidget {
  const Appearance(this.store, this.dialog, {super.key});
  final Store store;
  final AppearanceDialog dialog;

  Future<void> _choose(BuildContext context, {Uint8List? copy}) async {
    final saving = copy != null;
    try {
      final path = await choosePath(
        context,
        store.state,
        store.dispatch,
        saving ? PathChoice.save : PathChoice.open,
      );
      if (path == null || store.closed || store.state.dialog != dialog) return;
      if (copy == null) {
        await _read(store, dialog, path);
      } else {
        await saveAppearance(path, AppearanceKind.layout, copy);
        if (!store.closed) {
          store.dispatch(AppearanceNotice(dialog, 'Layout saved.'));
        }
      }
    } on FormatException catch (e) {
      if (!store.closed) store.dispatch(AppearanceNotice(dialog, e.message));
    } on Exception {
      if (!store.closed) {
        store.dispatch(
          AppearanceNotice(
            dialog,
            saving ? 'Could not save the layout.' : 'Could not open the file.',
          ),
        );
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final current = s.activeSpace.layout;
    final preview = dialog.preview;
    final storage = store.hasDeviceSettings
        ? store.channelError
        : 'Changes apply this session only.';
    if (preview != null) {
      final names = s.slotChoices(preview: true);
      return PreviewFrame(
        key: ObjectKey(preview),
        file: preview.layout.file,
        notice: dialog.notice,
        details: [
          if (storage != null) Text(storage),
          if (dialog.post != null) const Text('Previewing your saved copy.'),
          if (preview.layout.correction case final correction?)
            Text(correction),
          for (final slot in preview.chats.keys) _slot(preview, slot, names),
        ],
        use: () =>
            store.dispatch(UseLayout(preview, anchors: store.paneAnchors)),
        cancel: () => store.dispatch(const Escape()),
        save: () => _choose(context, copy: preview.layout.file.bytes),
        child: _LayoutSample(preview),
      );
    }
    if (dialog.post != null) return const Text('Opening the saved copy…');
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(
            current == null
                ? 'Default layout'
                : isolated(current.file.name ?? 'Shared layout'),
          ),
          if (storage != null) Text(storage),
          if (dialog.notice case final notice?)
            Semantics(liveRegion: true, child: Text(notice)),
          FilledButton(
            onPressed: () => _choose(context),
            child: const Text('Open a file'),
          ),
          if (s.canUndoLayout)
            TextButton(
              onPressed: () => store.dispatch(const UndoLayout()),
              child: const Text('Undo'),
            ),
          if (s.canUndoLayout)
            const Text('Undo layout: Ctrl+Shift+L (Command+Shift+L on Mac).'),
          if (current != null)
            TextButton(
              onPressed: () => _choose(context, copy: current.file.bytes),
              child: const Text('Save a copy'),
            ),
          TextButton(
            onPressed: () {
              try {
                _choose(context, copy: s.exportLayout());
              } on FormatException catch (e) {
                store.dispatch(AppearanceNotice(dialog, e.message));
              }
            },
            child: const Text('Export my layout'),
          ),
          TextButton(
            onPressed: () =>
                store.dispatch(ResetLayout(anchors: store.paneAnchors)),
            child: const Text('Reset the layout'),
          ),
        ],
      ),
    );
  }

  Widget _slot(LayoutPreview preview, int slot, Map<String, String> names) {
    final chosen = preview.chats[slot];
    final label = slot == 0 ? 'Current chat' : 'Chat $slot';
    final ids = {
      for (final id in names.keys)
        if (!preview.chats.entries.any((e) => e.key != 0 && e.value == id)) id,
    };

    // Keep the choices in the same tree. A separate popup route would
    // keep labels after a directory update has withdrawn them.
    return SizedBox(
      width: 248,
      child: ExpansionTile(
        title: Text(label),
        subtitle: Text(names[chosen] ?? 'Choose a chat'),
        children: [
          for (final id in [null, ...ids])
            if (id != chosen)
              ListTile(
                key: ValueKey((slot, id)),
                title: Text(names[id] ?? 'Choose a chat'),
                onTap: () => store.dispatch(
                  PreviewLayout(
                    dialog,
                    preview.layout,
                    choices: {...preview.chats, slot: id},
                  ),
                ),
              ),
        ],
      ),
    );
  }
}

/// Only the sample goes inside a theme supplied by a file. The attribution,
/// warnings and actions always belong to the current window.
class PreviewFrame extends StatelessWidget {
  const PreviewFrame({
    super.key,
    required this.file,
    required this.child,
    required this.use,
    required this.cancel,
    required this.save,
    this.notice,
    this.details = const [],
  });
  final AppearanceFile file;
  final String? notice;
  final List<Widget> details;
  final Widget child;
  final VoidCallback use, cancel, save;

  @override
  Widget build(BuildContext context) => Material(
    color: Lalia.background,
    child: LayoutBuilder(
      builder: (context, box) => Column(
        children: [
          Expanded(child: child),
          ConstrainedBox(
            constraints: BoxConstraints(maxHeight: box.maxHeight * .55),
            child: Material(
              color: Lalia.dialog,
              child: SingleChildScrollView(
                padding: const EdgeInsets.all(Lalia.gap),
                child: Column(
                  children: [
                    Wrap(
                      alignment: WrapAlignment.center,
                      spacing: 12,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: [
                        Text(
                          [
                            'Preview',
                            if (file.name case final name?) isolated(name),
                            if (file.by case final by?)
                              'By (from file): ${isolated(by)}',
                          ].join(' · '),
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                        ),
                        TextButton(
                          onPressed: cancel,
                          child: const Text('Cancel'),
                        ),
                        FilledButton(onPressed: use, child: const Text('Use')),
                        TextButton(
                          onPressed: save,
                          child: const Text('Save a copy'),
                        ),
                      ],
                    ),
                    if (notice != null)
                      Semantics(
                        liveRegion: true,
                        child: Text(
                          notice!,
                          style: const TextStyle(color: Lalia.warning),
                        ),
                      ),
                    Wrap(
                      alignment: WrapAlignment.center,
                      spacing: 12,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: details,
                    ),
                  ],
                ),
              ),
            ),
          ),
        ],
      ),
    ),
  );
}

class _LayoutSample extends StatelessWidget {
  const _LayoutSample(this.preview);
  final LayoutPreview preview;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, box) {
      final fit = LayoutFit(preview.layout, box.maxWidth);
      final space = preview.sample();
      final columns = space.columnsFor(fit.fit);
      Widget side(MapEntry<String, double> side) => SizedBox(
        key: ValueKey('sample-${side.key}'),
        width: side.value,
        child: _tile(switch (side.key) {
          'people' => ['People', 'Sam', 'Lee', 'Jo'],
          'files' => ['Files', 'Map.png', 'Packing list.txt'],
          'mentions' => ['Mentions', 'Sam · Can you bring a map?'],
          _ => ['Conversations', 'General', 'Walking', 'Music'],
        }),
      );
      return Padding(
        padding: const EdgeInsets.all(Lalia.gap),
        child: Row(
          spacing: Lalia.gap,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            for (final entry in fit.left.entries) side(entry),
            Expanded(
              child: LayoutBuilder(
                builder: (context, inner) {
                  final strip = StripFit(
                    context,
                    inner.maxWidth,
                    fit.fit,
                    space,
                    columns,
                  );
                  final available = inner.maxWidth - strip.padding.horizontal;
                  return Padding(
                    padding: strip.padding,
                    child: Row(
                      spacing: Lalia.gap,
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        for (final (index, col) in columns.indexed)
                          SizedBox(
                            width: StripFit.columnWidth(
                              available,
                              columns,
                              space.column,
                              index,
                            ),
                            child: _tile(
                              preview.chats[col.item.slot] == null
                                  ? ['Choose a chat']
                                  : [
                                      col.item.slot == 0
                                          ? 'Current chat'
                                          : 'Chat ${col.item.slot}',
                                      'Sam   Meet at the park?',
                                      'Lee   See you at ten.',
                                      'Write a message…',
                                    ],
                              active: col == space.column,
                            ),
                          ),
                      ],
                    ),
                  );
                },
              ),
            ),
            for (final entry in fit.right.entries) side(entry),
          ],
        ),
      );
    },
  );

  Widget _tile(List<String> lines, {bool active = false}) => Material(
    color: active ? Lalia.activePane : Lalia.side,
    borderRadius: Lalia.tileCorners,
    child: ListView(
      primary: false,
      padding: const EdgeInsets.all(Lalia.pad),
      children: [
        for (final (i, line) in lines.indexed)
          Padding(
            padding: const EdgeInsets.only(bottom: 12),
            child: Text(
              line,
              style: i == 0
                  ? const TextStyle(fontWeight: FontWeight.bold)
                  : null,
            ),
          ),
      ],
    ),
  );
}
