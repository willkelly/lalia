import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/foundation.dart' show defaultTargetPlatform;
import 'package:flutter/material.dart';

import '../core/core.dart' show PostedFiles;
import '../core/outside.dart' show isolated;
import '../core/protocol.dart' show FileUse;
import 'appearance_file.dart';
import 'appearance_io.dart';
import 'desktop_files.dart';
import 'keys.dart' show lookShortcut;
import 'model.dart';
import 'store.dart';
import 'theme.dart';
import 'theme_file.dart';

void _apply(
  Store store,
  AppearanceFile file, {
  ScaffoldMessengerState? use,
  String? path,
}) {
  switch (file.kind) {
    case AppearanceKind.theme:
      final theme = SharedTheme.read(file);
      final ask = use == null || theme.corrected.isNotEmpty;
      store.dispatch(UseTheme(theme, path: path, tryFirst: ask));
    case AppearanceKind.layout:
      final layout = SharedLayout.read(file);
      final plan = LayoutPreview(store.state, layout);
      final ask =
          use == null ||
          layout.correction != null ||
          plan.chats.values.contains(null);
      store.dispatch(
        UseLayout(plan, anchors: store.paneAnchors, tryFirst: ask),
      );
  }

  bool applied() {
    final s = store.state;
    return switch (file.kind) {
      AppearanceKind.theme => s.canUndoTheme && s.visibleTheme?.file == file,
      AppearanceKind.layout =>
        s.canUndoLayout && s.activeSpace.layout?.file == file,
    };
  }

  if (use == null || !use.mounted || !applied()) return;
  // Opening the dialog dismisses earlier notices. Finish that dismissal
  // before showing this one, so Undo always removes the right bar.
  use.removeCurrentSnackBar();
  final what = file.kind == AppearanceKind.theme ? 'Theme' : 'Layout';
  final notice = use.showSnackBar(
    SnackBar(content: Text('$what applied. Undo in Settings → Appearance.')),
  );
  void changed() {
    if (applied()) return;
    store.removeListener(changed);
    if (use.mounted) use.removeCurrentSnackBar();
  }

  store.addListener(changed);
  notice.closed.whenComplete(() => store.removeListener(changed));
}

Future<void> openPostedAppearance(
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
      throw const FormatException(appearanceUnavailable);
    }
    _apply(
      store,
      AppearanceFile.read(post.file.name, bytes),
      use: use ? messenger : null,
    );
  } on FormatException catch (e) {
    if (!store.closed) store.dispatch(AppearanceNotice(d, e.message));
  } on Exception {
    if (!store.closed) {
      store.dispatch(AppearanceNotice(d, appearanceUnavailable));
    }
  }
}

Future<void> _choose(
  BuildContext context,
  Store store,
  bool Function() current,
  ValueChanged<String> notice, {
  Uint8List? copy,
  AppearanceKind kind = AppearanceKind.layout,
  String? reload,
}) async {
  try {
    final path =
        reload ??
        await choosePath(
          context,
          store.state,
          store.dispatch,
          copy == null ? PathChoice.open : PathChoice.save,
        );
    if (path == null || !current()) return;
    if (copy == null) {
      final file = await readAppearance(path);
      if (current()) _apply(store, file, path: path);
    } else {
      await saveAppearance(path, kind, copy);
      if (current()) {
        notice(kind == AppearanceKind.theme ? 'Theme saved.' : 'Layout saved.');
      }
    }
  } on FormatException catch (e) {
    if (current()) notice(e.message);
  } on Exception {
    if (current()) {
      notice(
        copy == null
            ? 'Could not read this file.'
            : 'Could not save the ${kind.name}.',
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
    if (dialog.post != null) return const Text('Opening the file…');
    final s = store.state;
    final current = s.activeSpace.layout;
    final theme = s.visibleTheme;
    Future<void> choose({
      Uint8List? copy,
      AppearanceKind kind = AppearanceKind.layout,
      String? reload,
    }) => _choose(
      context,
      store,
      () => !store.closed && store.state.dialog == dialog,
      (message) => store.dispatch(AppearanceNotice(dialog, message)),
      copy: copy,
      kind: kind,
      reload: reload,
    );
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (_storage(store) case final message?) Text(message),
          if (dialog.notice case final notice?)
            Semantics(liveRegion: true, child: Text(notice)),
          FilledButton(onPressed: choose, child: const Text('Open a file')),
          const Divider(),
          Text(
            current == null
                ? 'Default layout'
                : isolated(current.file.name ?? 'Shared layout'),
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
              onPressed: () async => choose(copy: current.file.bytes),
              child: const Text('Save a copy'),
            ),
          TextButton(
            onPressed: () async {
              try {
                await choose(copy: s.exportLayout());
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
          const Divider(),
          if (theme == null)
            const Text('Lalia’s look')
          else ...[
            Text(
              isolated(theme.file.name ?? 'Shared theme'),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
            ),
            if (theme.file.by case final by?)
              Text(
                'By (from file): ${isolated(by)}',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
          ],
          if (s.channelPrefs.unreadableTheme)
            const Text(
              'Could not read the saved theme. Open a file to replace it.',
            ),
          if (s.canUndoTheme)
            TextButton(
              onPressed: () => store.dispatch(const UndoTheme()),
              child: const Text('Undo theme'),
            ),
          if (s.themePath case final path?)
            TextButton(
              onPressed: () async => choose(reload: path),
              child: const Text('Load again'),
            ),
          TextButton(
            onPressed: () async => choose(
              kind: AppearanceKind.theme,
              copy:
                  theme?.file.bytes ??
                  utf8.encode(
                    const JsonEncoder.withIndent(
                      '  ',
                    ).convert(themeFields(Look.standard)),
                  ),
            ),
            child: const Text('Save a copy of the theme'),
          ),
          TextButton(
            onPressed: () => store.dispatch(const UseLaliaLook()),
            child: const Text('Use Lalia’s look'),
          ),
          TextButton(
            onPressed: () {
              final bytes = utf8.encode(
                jsonEncode({
                  'name': 'Lalia light',
                  'colours': {'background': colourHex(Look.light.background)},
                }),
              );
              final file = AppearanceFile.read('light.lalia-theme', bytes);
              store.dispatch(UseTheme(SharedTheme.read(file), tryFirst: false));
            },
            child: const Text('Use Lalia’s light look'),
          ),
          Text(
            '${lookShortcut(defaultTargetPlatform)} — Use Lalia’s look. '
            'During a theme try, press once to go back, twice for Lalia’s look.',
          ),
          const Divider(),
          for (final choice in LineChoice.values) ...[
            Text(switch (choice) {
              LineChoice.straightEdge => 'Straight right edge',
              LineChoice.hyphens => 'Hyphens',
            }),
            DropdownButton<(bool?,)>(
              key: ValueKey(choice),
              isExpanded: true,
              itemHeight: null,
              value: (s.channelPrefs.lines[choice],),
              items: const [
                DropdownMenuItem(
                  value: (null,),
                  child: Text('As the theme says'),
                ),
                DropdownMenuItem(value: (true,), child: Text('On')),
                DropdownMenuItem(value: (false,), child: Text('Off')),
              ],
              onChanged: (v) {
                if (v != null) {
                  store.dispatch(SetLineChoice(dialog.scope, choice, v.$1));
                }
              },
            ),
          ],
        ],
      ),
    );
  }
}

/// The window owns these controls. A file supplies only the two claims.
class TrialBar extends StatelessWidget {
  const TrialBar(this.store, this.trial, {super.key});
  final Store store;
  final AppearanceTrial trial;

  @override
  Widget build(BuildContext context) {
    final file = trial.file;
    final title = [
      'Trying ${isolated(file.name ?? 'Shared ${file.kind.name}')}',
      if (file.by case final by?) 'By (from file): ${isolated(by)}',
    ].join(' · ');
    void finish(bool keep) => store.dispatch(trial.finish(keep));
    Future<void> saveCopy() => _choose(
      context,
      store,
      () =>
          context.mounted &&
          !store.closed &&
          store.state.appearanceTrial == trial,
      (message) => ScaffoldMessenger.of(
        context,
      ).showSnackBar(SnackBar(content: Text(message))),
      copy: file.bytes,
      kind: file.kind,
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
                    if (trial case LayoutTrial(
                      layout: SharedLayout(correction: final correction?),
                    ))
                      Text(correction),
                    if (trial case ThemeTrial(
                      :final theme,
                    ) when theme.corrected.isNotEmpty)
                      _Corrections(theme.corrected),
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

class _Corrections extends StatefulWidget {
  const _Corrections(this.names);
  final List<String> names;

  @override
  State<_Corrections> createState() => _CorrectionsState();
}

class _CorrectionsState extends State<_Corrections> {
  bool expanded = false;

  @override
  Widget build(BuildContext context) {
    final n = widget.names.length;
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        Text(n == 1 ? '1 colour made clearer.' : '$n colours made clearer.'),
        TextButton(
          onPressed: () => setState(() => expanded = !expanded),
          child: Text(expanded ? 'Hide details' : 'Details'),
        ),
        if (expanded) Text(widget.names.join(', ')),
      ],
    );
  }
}
