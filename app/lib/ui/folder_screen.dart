import 'package:flutter/material.dart';

import '../core/devices.dart' show deviceLabels;
import '../core/protocol.dart' hide Row;
import 'file_browser.dart';
import 'file_card.dart';
import 'desktop_files.dart' show PathChoice;
import 'file_view.dart';
import 'hint.dart';
import 'ident.dart';
import 'model.dart';
import 'pane.dart' show Glyph;
import 'path.dart' show pathHint;
import 'sidebar.dart' show OffButton;
import 'store.dart';
import 'theme.dart';

const _skips =
    'Skips dotfiles, hidden folders and their contents, symbolic '
    'links, special files and unsafe names.';
const _scope =
    'Shared folders are visible to everyone in this network, not just this channel.';
const _audience =
    'Current and future network members can see names, sizes and file '
    'fingerprints while linked to this device, including through a relay. '
    'They can download, keep and reshare copies.';
const _auto = 'Automatically publish future changes';
const _autoDetail =
    'Share new and changed files with the network without another review. '
    'Leave off to approve changes first.';
const _stop =
    'The listing disappears on disconnect or when you stop sharing. '
    'Stopping can’t recall names people have seen or files they’ve kept.';

String folderTitle(FolderPanel panel) => switch (panel) {
  FolderPanel.home => 'Shared folders',
  FolderPanel.choose => 'Share a folder',
  FolderPanel.scan => 'Checking folder',
  FolderPanel.review => 'Review folder',
  FolderPanel.stop => 'Stop sharing this folder?',
  FolderPanel.rebind => 'Use this folder for sync?',
  FolderPanel.browse => 'Folder contents',
  FolderPanel.destination => 'Download folder',
  FolderPanel.save => 'Create a new directory?',
  FolderPanel.downloads => 'Downloads folder',
};

String _isolate(String text) => '\u2068$text\u2069';
String _title(String name, String prefix) =>
    _isolate(prefix.isEmpty ? name : '$name/$prefix');
String _files(int count) => '$count ${count == 1 ? 'file' : 'files'}';
String _bytes(int bytes) => byteSize(bytes);
String _size(int count, int bytes) => '${_files(count)} · ${_bytes(bytes)}';

String _estimate(int seconds) {
  if (seconds < 10) return 'Less than 10 sec left';
  if (seconds < 60) return 'About ${(seconds / 5).round() * 5} sec left';
  if (seconds < 3600) return 'About ${(seconds / 60).round()} min left';
  return 'About ${(seconds / 3600).round()} hr left';
}

Widget _notice(BuildContext context, String text, {bool problem = false}) =>
    Semantics(
      liveRegion: true,
      child: Text(
        text,
        style: Look.of(context).detail.copyWith(
          color: problem ? Look.of(context).amber : Look.of(context).accent,
        ),
      ),
    );

class FolderScreen extends StatelessWidget {
  const FolderScreen({super.key, required this.store, required this.dialog});
  final Store store;
  final FolderDialog dialog;

  UiState get state => store.state;
  FolderView get view => state.core.folders!;
  bool get waiting => state.folderSeq != null || state.folderBatch != null;
  bool get canShare =>
      dialog.panel == FolderPanel.home &&
      state.myFolder == null &&
      !view.busy &&
      view.review == null;

  Widget shareButton(BuildContext context) {
    final press = waiting
        ? null
        : () => store.dispatch(FolderNavigate(dialog, FolderPanel.choose));
    if (MediaQuery.sizeOf(context).width <
        24 * MediaQuery.textScalerOf(context).scale(15)) {
      return Hint.button(
        'Share folder',
        const Glyph(Icons.create_new_folder_outlined, size: 18),
        press,
      );
    }
    return TextButton.icon(
      icon: const Glyph(Icons.add, size: 18),
      label: const Text('Share folder'),
      onPressed: press,
    );
  }

  Widget breadcrumbs(BuildContext context) {
    final look = Look.of(context);
    final share = dialog.target!;
    final ancestors = <FolderPlace>[];
    for (var up = dialog.place.parent; up != null; up = up.parent) {
      ancestors.add(up);
    }
    String name(FolderPlace d) => _isolate(
      d.prefix.isEmpty
          ? share.name ?? 'Shared folder'
          : d.prefix.split('/').last,
    );
    return SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      reverse: true,
      child: Row(
        children: [
          _go('Shared folders', FolderPanel.home),
          for (final up in ancestors.reversed) ...[
            Text('/', style: look.detail),
            _act(
              name(up),
              FolderBrowse(
                share.sender,
                share.revision,
                up.offset,
                prefix: up.prefix,
              ),
            ),
          ],
          Text('/  ', style: look.detail),
          Semantics(
            header: true,
            child: Text(name(dialog.place), style: look.heading),
          ),
        ],
      ),
    );
  }

  String get _connected {
    final n = view.connected;
    return '$n other ${n == 1 ? 'account' : 'accounts'} linked now';
  }

  String _owner(String sender) => deviceLabels(
    {sender, ...view.shares.keys, ...view.follows.map((f) => f.sender)},
    (id) =>
        id == state.core.localEndpoint ? 'This device' : state.memberName(id),
  )[sender]!;

  Widget _button(String label, UiEvent event, {bool primary = false}) {
    final browsing =
        event is FolderAct && event.action is FolderBrowse ||
        event is FolderNavigate && event.panel == FolderPanel.home;
    final press = waiting && !(browsing && state.folderSeq == null)
        ? null
        : () => store.dispatch(event);
    return OffButton(
      off: press == null,
      label: label,
      child: primary
          ? FilledButton(onPressed: press, child: Text(label))
          : TextButton(onPressed: press, child: Text(label)),
    );
  }

  Widget _act(String label, FolderAction action, {bool primary = false}) =>
      _button(label, FolderAct(dialog, view, action), primary: primary);

  Widget _go(String label, FolderPanel panel, {bool primary = false}) =>
      _button(label, FolderNavigate(dialog, panel), primary: primary);

  Widget get _back => _go('All shared folders', FolderPanel.home);

  Widget _downloadInfo(BuildContext context) => Text(
    [
      _isolate(view.destination ?? '~/Downloads/Lalia'),
      if (view.freeBytes case final bytes?) '${_bytes(bytes)} free',
    ].join(' · '),
    style: Look.of(context).detail,
  );

  Widget _check(
    BuildContext context,
    String id,
    String label,
    bool value,
    FolderEvent event, {
    String? detail,
    String? semanticLabel,
  }) => Semantics(
    identifier: id,
    container: true,
    child: CheckboxListTile(
      contentPadding: EdgeInsets.zero,
      controlAffinity: ListTileControlAffinity.leading,
      title: Text(label, semanticsLabel: semanticLabel),
      subtitle: detail == null
          ? null
          : Text(detail, style: Look.of(context).detail),
      value: value,
      onChanged: waiting ? null : (_) => store.dispatch(event),
    ),
  );

  List<Widget> _source(BuildContext context, FolderShare share) => [
    Text(_owner(share.sender), style: Look.of(context).detail),
    if (share.sender != state.core.localEndpoint && share.autoPublish)
      _notice(context, 'Updates published without review'),
  ];

  Widget _summary(BuildContext context, FolderShare share) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Text(
        _isolate(share.name ?? 'Shared folder'),
        style: Look.of(context).heading,
      ),
      ..._source(context, share),
      Text(
        '${_size(share.count, share.bytes)} · ${share.online ? 'Online' : 'Offline'}',
        style: Look.of(context).detail,
      ),
    ],
  );

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final panel = dialog.panel;
    final problem = state.folderError ?? view.problem;
    if (panel == FolderPanel.downloads) {
      final event = FolderAct(dialog, view, FolderDestination(dialog.path));
      return PathAsk(
        key: ValueKey(panel),
        store: store,
        kind: 'folder-downloads',
        choice: PathChoice.folder,
        path: dialog.path,
        hint: pathHint('downloads'),
        alternative: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [if (!dialog.fromSettings) _back, _downloadInfo(context)],
        ),
        about: 'Choose where to save new downloads on this device.',
        shown: 'Save to',
        go: 'Use this folder',
        refused: state.folderError,
        blocked: waiting ? 'Saving…' : null,
        onChanged: (path) => store.dispatch(FolderPath(path)),
        onConfirm: () => store.dispatch(event),
      );
    }
    if (panel == FolderPanel.choose || panel == FolderPanel.destination) {
      final choose = panel == FolderPanel.choose;
      final event = choose
          ? FolderAct(dialog, view, FolderChoose(dialog.path))
          : FolderNavigate(dialog, FolderPanel.save);
      return PathAsk(
        key: ValueKey(panel),
        store: store,
        kind: choose ? 'folder-source' : 'folder-destination',
        choice: choose ? PathChoice.folder : PathChoice.save,
        path: dialog.path,
        hint: pathHint(choose ? 'folder' : 'new-directory'),
        alternative: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            _back,
            if (dialog.target case final share?) _summary(context, share),
          ],
        ),
        about: choose
            ? 'Choose one folder on this device. The scan is private until you '
                  'approve the listing. $_skips'
            : 'Enter the full path of a new directory, including its name. '
                  'Nothing already there will be replaced.',
        shown: choose ? 'Scan' : 'Create',
        go: choose ? 'Scan for review' : 'Review download',
        validate: (path) => folderPathProblem(path, source: choose),
        refused: choose ? problem : null,
        onChanged: (path) => store.dispatch(FolderPath(path)),
        onConfirm: () => store.dispatch(event),
      );
    }
    final page = dialog.pageIn(view);
    final batch = state.folderBatch;
    final notices = [
      if (problem != null) _notice(context, problem, problem: true),
      if (waiting && batch == null) _notice(context, 'Working…'),
      if (view.save case final save? when batch == null) ...[
        _notice(
          context,
          'Downloading ${_isolate(save.name)} · ${save.done} of ${_files(save.count)}',
        ),
        LinearProgressIndicator(
          value: save.count == 0 ? 0 : save.done / save.count,
        ),
        _act('Cancel download', const FolderCancelSave()),
      ],
    ];
    if (page != null) {
      return _browse(context, dialog.target!, page, notices);
    }
    final content = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: Lalia.gap,
      children: [
        if (panel == FolderPanel.review) Text(_scope, style: look.heading),
        ...notices,
        ...switch (panel) {
          FolderPanel.home => _home(context),
          FolderPanel.scan => [if (view.busy) ..._scanning(context)],
          FolderPanel.review => _review(context, view.review!),
          FolderPanel.browse => [],
          FolderPanel.stop => [
            _summary(context, dialog.target!),
            const Text('$_stop Your original files stay on this device.'),
            Wrap(
              spacing: Lalia.gap,
              children: [
                _go('Keep sharing', FolderPanel.home),
                _act(
                  'Stop sharing',
                  FolderStop(dialog.target!.revision),
                  primary: true,
                ),
              ],
            ),
          ],
          FolderPanel.rebind => [
            Text(
              _title(dialog.target!.name!, dialog.rebind!.prefix),
              style: look.heading,
            ),
            Text(_owner(dialog.rebind!.sender), style: look.detail),
            const Text(
              'The original folder was replaced or moved. Resume syncing '
              'with the folder now at this path?',
            ),
            Text('“${_isolate(dialog.path)}”', style: Lalia.mono),
            if (dialog.replacementEmpty == true) ...[
              _notice(
                context,
                'This folder is empty. Check that the correct drive is connected.',
                problem: true,
              ),
              const Text(
                'Using this folder will download everything again except '
                'files and folders already marked “Removed here”.',
              ),
            ] else
              const Text(
                'Missing files will download again. Files and folders marked '
                '“Removed here” stay removed. Your existing local edits won’t '
                'be overwritten.',
              ),
            Wrap(
              spacing: Lalia.gap,
              children: [
                _go('Cancel', FolderPanel.home, primary: true),
                _act('Use this folder', dialog.rebind!),
              ],
            ),
          ],
          FolderPanel.save => [
            _summary(context, dialog.target!),
            const Text(
              'Download all listed files and create a new directory at:',
            ),
            Text('“${_isolate(dialog.path)}”', style: Lalia.mono),
            Text('Nothing will be overwritten.', style: look.detail),
            Wrap(
              spacing: Lalia.gap,
              children: [
                _go('Change destination', FolderPanel.destination),
                _act(
                  'Create directory and download',
                  FolderSave(
                    dialog.target!.sender,
                    dialog.target!.revision,
                    dialog.path,
                  ),
                  primary: true,
                ),
              ],
            ),
          ],
          FolderPanel.choose ||
          FolderPanel.destination ||
          FolderPanel.downloads => const <Widget>[],
        },
      ],
    );
    // The selected page is bounded; cached cards from other pages are not.
    // Lay out only the downloads in or near the viewport.
    if (panel == FolderPanel.home) {
      final downloads = [
        for (final f in state.core.files ?? const <FileRow>[])
          if (f.folderDownload && state.liveFolder(f.sender) != null) f,
      ];
      return ListView.builder(
        shrinkWrap: true,
        itemCount: downloads.length + 1,
        itemBuilder: (context, index) {
          if (index == 0) return content;
          final file = downloads[index - 1];
          if (state.folderFile(keyOf(file)) != file) {
            return const SizedBox.shrink();
          }
          return Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              if (index == 1) ...[
                const Divider(),
                Semantics(
                  header: true,
                  child: Text('Individual downloads', style: look.heading),
                ),
              ],
              Text(_owner(file.sender), style: look.detail),
              FileCard(store: store, file: file, listed: true),
            ],
          );
        },
      );
    }
    return SingleChildScrollView(
      key: ValueKey((
        panel,
        dialog.prefix,
        dialog.offset,
        dialog.target?.revision,
        panel == FolderPanel.review
            ? (view.review?.id, view.review?.offset)
            : null,
      )),
      child: content,
    );
  }

  List<Widget> _scanning(BuildContext context) {
    final look = Look.of(context);
    final scan = view.scan;
    final cancel = _act('Cancel scan', const FolderCancel());
    if (scan == null) {
      return [_notice(context, 'Scanning this device for changes…'), cancel];
    }
    final preparing = scan.phase == FolderScanPhase.measure;
    final phase = switch (scan.phase) {
      FolderScanPhase.discover => 'Finding files…',
      FolderScanPhase.measure => 'Preparing files',
      FolderScanPhase.verify => 'Checking for changes…',
    };
    final location = scan.path.isEmpty
        ? scan.name
        : '${scan.name}/${scan.path}';
    // Keep the current filename visible even in a deep tree.
    final characters = location.characters;
    final short = characters.length > 64
        ? '…${characters.takeLast(63)}'
        : location;
    return [
      Wrap(
        spacing: Lalia.gap,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          // Announce phase transitions once. The progress bar exposes
          // the changing percentage on demand.
          Semantics(
            liveRegion: true,
            child: Text(
              preparing ? '$phase · ${(100 * scan.fraction).floor()}%' : phase,
              semanticsLabel: phase,
              style: look.heading,
            ),
          ),
          if (scan.seconds case final seconds? when preparing)
            Text(_estimate(seconds), style: look.detail),
        ],
      ),
      LinearProgressIndicator(
        value: preparing ? scan.fraction : null,
        semanticsLabel: 'Folder scan',
      ),
      Text(switch (scan.phase) {
        FolderScanPhase.discover =>
          '${_files(scan.count)} · ${_bytes(scan.bytes)} found so far',
        FolderScanPhase.measure =>
          '${scan.done} of ${_files(scan.count)} · '
              '${_bytes(scan.doneBytes)} of ${_bytes(scan.bytes)}',
        FolderScanPhase.verify =>
          '${_files(scan.count)} · ${_bytes(scan.bytes)} prepared',
      }),
      Hint(
        _isolate(location),
        excludeFromSemantics: true,
        child: Text(
          _isolate(short),
          semanticsLabel: _isolate(location),
          style: look.detail,
        ),
      ),
      cancel,
    ];
  }

  List<Widget> _home(BuildContext context) {
    final look = Look.of(context);
    final mine = state.myFolder;
    final others = state.liveFolders.where(
      (share) => share.sender != state.core.localEndpoint,
    );
    return [
      if (others.isNotEmpty)
        for (final share in others) ...[
          _folderRow(context, share),
          if (share.autoPublish)
            _notice(context, 'Updates published without review'),
          const Divider(height: 1),
        ],
      if (others.isEmpty && mine == null)
        Text('No other folders available now.', style: look.detail),
      if (view.busy)
        ..._scanning(context)
      else if (view.review case final review?)
        Wrap(
          spacing: Lalia.gap,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            _go('Review changes', FolderPanel.review, primary: true),
            _notice(
              context,
              '${review.added} added · ${review.changed} changed · ${review.removed} removed',
            ),
          ],
        ),
      if (mine != null) ...[
        _folderRow(context, mine),
        Text(_connected, style: look.detail),
        Text(_audience, style: look.detail),
        if (view.supportsSync &&
            (view.autoPublish || !view.busy && view.review == null))
          _check(
            context,
            'folder-auto-publish',
            _auto,
            view.autoPublish,
            FolderAct(
              dialog,
              view,
              FolderAutoPublish(mine.revision, !view.autoPublish),
            ),
            detail: _autoDetail,
          ),
        Wrap(
          spacing: Lalia.gap,
          children: [
            if (!view.busy && view.review == null)
              _act('Rescan', const FolderRescan()),
            if (!view.busy) _go('Stop sharing…', FolderPanel.stop),
          ],
        ),
      ],
      if (view.supportsSync && view.follows.isNotEmpty) ...[
        const Divider(),
        Semantics(header: true, child: Text('Following', style: look.heading)),
        if (view.canRestoreFolder ||
            view.follows.any((f) => f.removedFolders.isNotEmpty))
          Text(
            'Removing a file or subfolder only affects this device. '
            'Removed subfolders skip new files too.',
            style: look.detail,
          )
        else if (view.follows.any((f) => f.removed != null))
          Text(
            'Removing a file here only affects this device. It stays removed '
            'until you get it again. Other files keep syncing.',
            style: look.detail,
          ),
        for (final follow in view.follows) ..._subscription(context, follow),
      ],
    ];
  }

  List<Widget> _subscription(BuildContext context, FolderSubscription follow) {
    final look = Look.of(context);
    final sender = follow.sender;
    final name = follow.name;
    final prefix = follow.prefix;
    final title = _title(name, prefix);
    final owner = _owner(sender);
    final source = state.restoreSource(follow);
    final folderSource = state.restoreSource(follow, folder: true);
    Widget control(String id, String label, FolderEvent event) => Semantics(
      identifier: ident(id, sender, name, prefix),
      container: true,
      label: '$label · $title · $owner',
      child: _button(label, event),
    );
    Widget button(String id, String label, FolderAction action) =>
        control(id, label, FolderAct(dialog, view, action));

    return [
      Text(title, style: look.heading),
      Text(owner, style: look.detail),
      Text(_isolate(follow.path), style: look.detail),
      Wrap(
        spacing: Lalia.gap,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          _syncStatus(context, follow),
          if (state.retrySource(follow) case final share?) ...[
            button(
              'folder-retry',
              'Retry sync',
              FolderRetry(sender, share.revision, prefix),
            ),
            if (follow.replacement != null)
              control(
                'folder-rebind',
                'Use this folder…',
                FolderReviewReplacement(dialog, view, follow),
              ),
          ],
          if (source != null)
            button(
              'folder-check',
              'Check now',
              FolderCheck(sender, source.revision, prefix),
            ),
          button(
            'folder-stop-follow',
            'Stop following',
            FolderUnfollow(sender, name, prefix),
          ),
        ],
      ),
      if (follow.removedCount > 0) ...[
        Semantics(
          header: true,
          child: Text('Removed here', style: look.heading),
        ),
        if (follow.removedFolders.isNotEmpty)
          Text(
            'Restoring one or all files won’t resume folder sync. Getting a '
            'folder again restores its available files and syncs new files too.',
            style: look.detail,
          ),
        if (source != null && follow.canRestoreAll)
          button(
            'folder-restore-all',
            'Restore all removed',
            FolderRestore.all(sender, source.revision, prefix),
          ),
        if (follow.removedCount > removedPageSize)
          _pager(
            context,
            dialog.removedOffset(follow),
            follow.removedCount,
            removedPageSize,
            (offset) => FolderRemovedPage(dialog, follow, offset),
          ),
        for (final path in dialog.removedFolderPage(follow))
          Wrap(
            spacing: Lalia.gap,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text('Folder · ${_isolate(path)}'),
              if (folderSource != null)
                Semantics(
                  identifier: ident(
                    'folder-restore-folder',
                    sender,
                    prefix,
                    path,
                  ),
                  container: true,
                  label: 'Get folder ${_isolate(path)} again · $title · $owner',
                  child: _act(
                    'Get folder again',
                    FolderRestoreSubfolder(
                      sender,
                      folderSource.revision,
                      prefix,
                      path,
                    ),
                  ),
                ),
            ],
          ),
        for (final file in dialog.removedFilePage(follow))
          Wrap(
            spacing: Lalia.gap,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(_isolate(file.path)),
              if (source != null && file.available)
                Semantics(
                  identifier: ident(
                    'folder-restore',
                    sender,
                    prefix,
                    file.path,
                  ),
                  container: true,
                  label: 'Get ${_isolate(file.path)} again · $title · $owner',
                  child: _act(
                    'Get it again',
                    FolderRestore(sender, source.revision, prefix, file.path),
                  ),
                )
              else
                Text(
                  file.available ? 'Available' : 'Unavailable',
                  style: look.detail,
                ),
            ],
          ),
      ],
    ];
  }

  Widget _folderRow(
    BuildContext context,
    FolderShare share, [
    FolderEntry? entry,
  ]) {
    final look = Look.of(context);
    final prefix = entry?.path ?? '';
    final name = _isolate(
      entry == null ? share.name ?? 'Shared folder' : prefix.split('/').last,
    );
    final details = entry == null
        ? '${_owner(share.sender)} · ${_size(share.count, share.bytes)} · ${share.online ? 'Online' : 'Offline'}'
        : _size(entry.count, entry.size);
    final action = FolderBrowse(
      share.sender,
      share.revision,
      0,
      prefix: prefix,
    );
    return Row(
      children: [
        Expanded(
          child: Semantics(
            identifier: ident('folder-browse', share.sender, entry?.path),
            container: true,
            child: inkTarget(
              onTap: state.folderSeq != null
                  ? null
                  : () => store.dispatch(FolderAct(dialog, view, action)),
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: 12),
                child: Row(
                  children: [
                    Glyph(Icons.folder_outlined, color: look.accent, size: 19),
                    const SizedBox(width: 10),
                    Expanded(
                      child: Wrap(
                        spacing: 12,
                        crossAxisAlignment: WrapCrossAlignment.center,
                        children: [
                          Text(name, style: look.heading),
                          Text(details, style: look.detail),
                        ],
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
        if (view.supportsSync &&
            share.sender != state.core.localEndpoint &&
            view.save == null)
          _downloadFolder(share, prefix, icon: true),
      ],
    );
  }

  Widget _pages(
    BuildContext context,
    FolderSlice page,
    FolderAction Function(int) request,
  ) => _pager(
    context,
    page.offset,
    page.total,
    folderPageSize,
    (offset) => FolderAct(dialog, view, request(offset)),
  );

  Widget _pager(
    BuildContext context,
    int start,
    int total,
    int size,
    FolderEvent Function(int) request,
  ) {
    final end = (start + size).clamp(0, total);
    final last = (total - 1) ~/ size * size;
    return Wrap(
      spacing: Lalia.gap,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        if (start > size) _button('First', request(0)),
        if (start > 0) _button('Previous', request(start - size)),
        _notice(
          context,
          total == 0 ? 'No entries' : '${start + 1}–$end of $total',
        ),
        if (end < total) _button('Next', request(end)),
        if (end < last) _button('Last', request(last)),
      ],
    );
  }

  List<Widget> _review(BuildContext context, FolderReview review) {
    final look = Look.of(context);
    return [
      _back,
      Text(_isolate(review.name), style: look.heading),
      Text('${_size(review.count, review.bytes)} · ${review.skipped} skipped'),
      Text(_skips, style: look.detail),
      Text(_connected, style: look.heading),
      Text('$_audience $_stop', style: look.detail),
      Text(
        'This device remembers the approved folder and rescans on startup.',
        style: look.detail,
      ),
      if (view.supportsSync)
        _check(
          context,
          'folder-review-auto-publish',
          _auto,
          dialog.autoPublish,
          FolderReviewChoice(dialog, !dialog.autoPublish),
          detail: _autoDetail,
        ),
      const Divider(),
      Text(
        '${review.added} added · ${review.changed} changed · ${review.removed} removed · '
        '${review.count - review.added - review.changed} unchanged',
        style: look.heading,
      ),
      _pages(context, review, (offset) => FolderReviewPage(review.id, offset)),
      for (final entry in review.entries)
        Wrap(
          spacing: Lalia.gap,
          children: [
            Text(
              '${entry.change.name} · ${_bytes(entry.size)}',
              style: look.detail.copyWith(
                color: switch (entry.change) {
                  FolderChange.added => look.accent,
                  FolderChange.changed => look.amber,
                  FolderChange.removed => look.danger,
                  FolderChange.unchanged => look.soft,
                },
              ),
            ),
            Text(
              _isolate(entry.path),
              style: Lalia.mono.copyWith(fontSize: 13),
            ),
          ],
        ),
      const Divider(),
      if (review.total > folderPageSize)
        Text('Approval covers all pages.', style: look.detail),
      Wrap(
        spacing: Lalia.gap,
        children: [
          _act('Cancel review', const FolderCancel()),
          _act(
            state.myFolder == null
                ? 'Share folder with network'
                : 'Share reviewed changes',
            FolderConfirm(review.id, autoPublish: dialog.autoPublish),
            primary: true,
          ),
        ],
      ),
    ];
  }

  Widget _syncStatus(BuildContext context, FolderSubscription follow) =>
      _notice(context, switch (follow.status) {
        FolderSync.waiting => 'Waiting for source',
        FolderSync.syncing => 'Syncing…',
        FolderSync.current => 'Up to date',
        FolderSync.failed => 'Sync failed',
      }, problem: follow.status == FolderSync.failed);

  Widget _downloadFolder(
    FolderShare share,
    String prefix, {
    bool icon = false,
  }) {
    final title = _title(share.name ?? 'Shared folder', prefix);
    final action = FolderDownload(
      share.sender,
      share.revision,
      prefix,
      file: false,
    );
    final press = waiting
        ? null
        : () => store.dispatch(FolderAct(dialog, view, action));
    return Semantics(
      identifier: ident('folder-download', share.sender, prefix),
      container: true,
      child: icon
          ? Hint.button(
              'Download $title · ${_owner(share.sender)}',
              const Glyph(Icons.download_outlined, size: 20),
              press,
            )
          : OutlinedButton(
              onPressed: press,
              child: const Text('Download folder'),
            ),
    );
  }

  Widget _browse(
    BuildContext context,
    FolderShare share,
    FolderPage page,
    List<Widget> notices,
  ) {
    final remote = share.sender != state.core.localEndpoint;
    final size = dialog.place.directory?.size ?? share.bytes;
    final count = dialog.place.directory?.count ?? share.count;
    FolderBrowse browse(String prefix, [int offset = 0]) =>
        FolderBrowse(share.sender, share.revision, offset, prefix: prefix);
    final canDownload =
        remote &&
        view.supportsSync &&
        view.save == null &&
        !waiting &&
        view.problem == null;
    return FileBrowser<FolderEntry>(
      key: ValueKey((share.sender, share.revision, page.prefix, page.offset)),
      entries: [
        ...page.entries.where((e) => e.directory),
        ...page.entries.where((e) => !e.directory),
      ],
      name: (e) => e.path.split('/').last,
      id: (e) => e.path,
      identity: (e) => e,
      paged: page.total > page.entries.length,
      selectable: (e) =>
          canDownload && !e.directory && state.folderCopy(share, e) == null,
      download: (files) =>
          store.dispatch(DownloadSelection(dialog, view, files)),
      header: [
        ...notices,
        Wrap(
          alignment: WrapAlignment.spaceBetween,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            Text(
              '${_owner(share.sender)} · ${_size(count, size)}',
              style: Look.of(context).detail,
            ),
            if (remote && view.save == null)
              Wrap(
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  if (view.supportsSync) _downloadFolder(share, page.prefix),
                  if (page.prefix.isEmpty && !view.supportsSync)
                    _go('Save folder as…', FolderPanel.destination)
                  else if (page.prefix.isEmpty && !waiting)
                    Hint.menu(
                      'More folder actions',
                      const Glyph(Icons.more_horiz, size: 18),
                      (icon) => PopupMenuButton<void>(
                        tooltip: '',
                        icon: icon,
                        itemBuilder: (_) => [
                          PopupMenuItem(
                            onTap: () => store.dispatch(
                              FolderNavigate(dialog, FolderPanel.destination),
                            ),
                            child: const Text('Save folder as…'),
                          ),
                        ],
                      ),
                    ),
                ],
              ),
          ],
        ),
        if (remote && share.autoPublish)
          _notice(context, 'Updates published without review'),
        if (view.freeBytes case final bytes? when remote && bytes < size)
          _notice(context, 'Only ${_bytes(bytes)} free', problem: true),
        if (page.total > page.entries.length)
          _pages(context, page, (offset) => browse(page.prefix, offset)),
      ],
      row: (entry) => entry.directory
          ? _folderRow(context, share, entry)
          : _file(context, share, entry, page.prefix),
      footer: [
        if (page.offset + page.entries.length < page.total)
          _act('Next page', browse(page.prefix, page.offset + folderPageSize)),
      ],
    );
  }

  Widget _file(
    BuildContext context,
    FolderShare share,
    FolderEntry entry,
    String prefix,
  ) {
    final look = Look.of(context);
    final path = entry.path;
    final name = prefix.isEmpty ? path : path.substring(prefix.length + 1);
    if (share.sender == state.core.localEndpoint) {
      return Text('${_isolate(name)} · ${_bytes(entry.size)}');
    }
    final file = state.folderFile((
      chat: generalChannel.id,
      sender: share.sender,
      id: entry.id!,
    ));
    if (!view.supportsSync) {
      return file == null
          ? Text(
              '${_isolate(name)} · ${_bytes(entry.size)} · Unavailable',
              style: look.detail,
            )
          : FileCard(
              store: store,
              file: file,
              listed: true,
              relativePath: name,
            );
    }
    final saved = state.folderCopy(share, entry) != null;
    if (!saved && file != null && file.download != 'offered') {
      return FileCard(
        store: store,
        file: file,
        listed: true,
        relativePath: name,
      );
    }
    return Row(
      children: [
        Glyph(fileSymbol(name), size: 18, color: look.soft),
        const SizedBox(width: 8),
        Expanded(
          child: Wrap(
            crossAxisAlignment: WrapCrossAlignment.center,
            spacing: 12,
            children: [
              Text(_isolate(name), style: look.heading),
              Text(_bytes(entry.size), style: look.detail),
            ],
          ),
        ),
        if (saved) ...[
          Hint.button(
            'Open $name',
            const Glyph(Icons.open_in_new, size: 18),
            () => store.dispatch(OpenFolderCopy(dialog, entry)),
          ),
          Hint.menu(
            'More actions for $name',
            const Glyph(Icons.more_horiz, size: 18),
            (icon) => PopupMenuButton<void>(
              tooltip: '',
              icon: icon,
              itemBuilder: (_) => [
                PopupMenuItem(
                  onTap: () => store.dispatch(
                    OpenFolderCopy(dialog, entry, reveal: true),
                  ),
                  child: const Text('Show in folder'),
                ),
              ],
            ),
          ),
        ] else if (view.save == null && !waiting && view.problem == null)
          Semantics(
            identifier: ident('folder-download', share.sender, path),
            container: true,
            child: Hint.button(
              'Download $name',
              const Glyph(Icons.download_outlined, size: 20),
              () => store.dispatch(DownloadSelection(dialog, view, [entry])),
            ),
          ),
      ],
    );
  }
}
