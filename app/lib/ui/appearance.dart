import 'dart:typed_data';

import 'package:flutter/material.dart';

import '../core/core.dart' show PostedFiles;
import '../core/outside.dart' show isolated;
import '../core/protocol.dart' show FileUse;
import 'appearance_file.dart';
import 'appearance_io.dart';
import 'desktop_files.dart';
import 'model.dart';
import 'store.dart';
import 'theme.dart';

void _apply(Store store, AppearanceFile file, {ScaffoldMessengerState? use}) {
  final layout = SharedLayout.read(file);
  final plan = LayoutPreview(store.state, layout);
  final ask =
      use == null ||
      layout.correction != null ||
      plan.chats.values.contains(null);
  store.dispatch(UseLayout(plan, anchors: store.paneAnchors, tryFirst: ask));
  if (!ask && use.mounted && store.state.activeSpace.layout == layout) {
    // Opening the dialog dismisses earlier notices. Finish that dismissal
    // before showing this one, so Undo always removes the right bar.
    use.removeCurrentSnackBar();
    final notice = use.showSnackBar(
      const SnackBar(
        content: Text('Layout applied. Undo in Settings → Appearance.'),
      ),
    );
    void changed() {
      final s = store.state;
      if (s.canUndoLayout && s.activeSpace.layout?.file == file) return;
      store.removeListener(changed);
      if (use.mounted) use.removeCurrentSnackBar();
    }

    store.addListener(changed);
    notice.closed.whenComplete(() => store.removeListener(changed));
  }
}

Future<void> openPostedLayout(
  Store store,
  FileUse post,
  ScaffoldMessengerState messenger, {
  required bool use,
}) async {
  if (store.closed || store.state.dialog != null) return;
  store.dispatch(OpenAppearance(post: post));
  final d = store.state.dialog;
  if (d is! AppearanceDialog || d.post != post) return;
  try {
    if (post.file.size > AppearanceFile.limit) {
      throw const FormatException('This file is larger than 64 KB.');
    }
    final core = store.core;
    final bytes = core is PostedFiles ? await core.postedBytes(post) : null;
    if (store.closed || store.state.dialog != d) return;
    if (bytes == null || bytes.length != post.file.size) {
      throw const FormatException(layoutUnavailable);
    }
    _apply(
      store,
      AppearanceFile.read(post.file.name, bytes),
      use: use ? messenger : null,
    );
  } on FormatException catch (e) {
    if (!store.closed) store.dispatch(AppearanceNotice(d, e.message));
  } on Exception {
    if (!store.closed) store.dispatch(AppearanceNotice(d, layoutUnavailable));
  }
}

Future<void> _choose(
  BuildContext context,
  Store store,
  bool Function() current,
  ValueChanged<String> notice, {
  Uint8List? copy,
}) async {
  try {
    final path = await choosePath(
      context,
      store.state,
      store.dispatch,
      copy == null ? PathChoice.open : PathChoice.save,
    );
    if (path == null || !current()) return;
    if (copy == null) {
      final file = await readAppearance(path);
      if (current()) _apply(store, file);
    } else {
      await saveAppearance(path, AppearanceKind.layout, copy);
      if (current()) notice('Layout saved.');
    }
  } on FormatException catch (e) {
    if (current()) notice(e.message);
  } on Exception {
    if (current()) {
      notice(
        copy == null
            ? 'Could not read this file.'
            : 'Could not save the layout.',
      );
    }
  }
}

String? _storage(Store store) => store.hasDeviceSettings
    ? store.channelError
    : 'Changes apply this session only.';

class Appearance extends StatelessWidget {
  const Appearance(this.store, this.dialog, {super.key});
  final Store store;
  final AppearanceDialog dialog;

  @override
  Widget build(BuildContext context) {
    if (dialog.post != null) return const Text('Opening the layout…');
    final s = store.state;
    final current = s.activeSpace.layout;
    Future<void> choose([Uint8List? copy]) => _choose(
      context,
      store,
      () => !store.closed && store.state.dialog == dialog,
      (message) => store.dispatch(AppearanceNotice(dialog, message)),
      copy: copy,
    );
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(
            current == null
                ? 'Default layout'
                : isolated(current.file.name ?? 'Shared layout'),
          ),
          if (_storage(store) case final message?) Text(message),
          if (dialog.notice case final notice?)
            Semantics(liveRegion: true, child: Text(notice)),
          FilledButton(onPressed: choose, child: const Text('Open a file')),
          if (s.canUndoLayout)
            TextButton(
              onPressed: () => store.dispatch(const UndoLayout()),
              child: const Text('Undo'),
            ),
          if (s.canUndoLayout)
            const Text('Undo layout: Ctrl+Shift+L (Command+Shift+L on Mac).'),
          if (current != null)
            TextButton(
              onPressed: () async => choose(current.file.bytes),
              child: const Text('Save a copy'),
            ),
          TextButton(
            onPressed: () async {
              try {
                await choose(s.exportLayout());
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
}

/// The window owns these controls. A file supplies only the two claims.
class TrialBar extends StatelessWidget {
  const TrialBar(this.store, this.trial, {super.key});
  final Store store;
  final LayoutTrial trial;

  @override
  Widget build(BuildContext context) {
    final file = trial.layout.file;
    final title = [
      'Trying ${isolated(file.name ?? 'Shared layout')}',
      if (file.by case final by?) 'By (from file): ${isolated(by)}',
    ].join(' · ');
    void finish(bool keep) => store.dispatch(EndLayoutTrial(trial, keep: keep));
    Future<void> saveCopy() => _choose(
      context,
      store,
      () => context.mounted && !store.closed && store.state.trial == trial,
      (message) => ScaffoldMessenger.of(
        context,
      ).showSnackBar(SnackBar(content: Text(message))),
      copy: file.bytes,
    );
    return Material(
      color: Look.of(context).dialog,
      child: ConstrainedBox(
        constraints: BoxConstraints(
          maxHeight: MediaQuery.sizeOf(context).height * .4,
        ),
        child: SingleChildScrollView(
          primary: false,
          padding: const EdgeInsets.all(Lalia.gap),
          child: Wrap(
            alignment: WrapAlignment.center,
            crossAxisAlignment: WrapCrossAlignment.center,
            spacing: Lalia.gap,
            children: [
              Semantics(
                liveRegion: true,
                container: true,
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Text(title, maxLines: 2, overflow: TextOverflow.ellipsis),
                    if (trial.layout.correction case final correction?)
                      Text(correction),
                  ],
                ),
              ),
              FilledButton(
                onPressed: () => finish(true),
                child: const Text('Keep'),
              ),
              TextButton(
                onPressed: () => finish(false),
                child: const Text('Go back'),
              ),
              TextButton(onPressed: saveCopy, child: const Text('Save a copy')),
              if (_storage(store) case final message?) Text(message),
            ],
          ),
        ),
      ),
    );
  }
}
