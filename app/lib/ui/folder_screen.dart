import 'package:flutter/material.dart';

import '../core/protocol.dart' hide Row;
import 'file_card.dart';
import 'file_view.dart';
import 'ident.dart';
import 'model.dart';
import 'sidebar.dart' show OffButton;
import 'store.dart';
import 'theme.dart';

const _detail = TextStyle(color: Lalia.soft, fontSize: 13);
const _heading = TextStyle(color: Lalia.chrome, fontWeight: FontWeight.w600);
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
// byteSize uses powers of 1024. Name those units explicitly for comparisons
// between a listing and the space available on the destination volume.
String _bytes(int bytes) =>
    bytes < 1024 ? byteSize(bytes) : byteSize(bytes).replaceFirst('B', 'iB');
String _size(int count, int bytes) =>
    '${_files(count)} · ${_bytes(bytes)}'
    '${bytes >= 1024 ? ' ($bytes bytes)' : ''}';

String _estimate(int seconds) {
  if (seconds < 10) return 'Less than 10 sec left';
  if (seconds < 60) return 'About ${(seconds / 5).round() * 5} sec left';
  if (seconds < 3600) return 'About ${(seconds / 60).round()} min left';
  return 'About ${(seconds / 3600).round()} hr left';
}

Widget _notice(String text, {bool problem = false}) => Semantics(
  liveRegion: true,
  child: Text(
    text,
    style: _detail.copyWith(color: problem ? Lalia.amber : Lalia.accent),
  ),
);

class FolderScreen extends StatelessWidget {
  const FolderScreen({super.key, required this.store, required this.dialog});
  final Store store;
  final FolderDialog dialog;

  UiState get state => store.state;
  FolderView get view => state.core.folders!;
  bool get waiting => state.folderSeq != null;

  String get _connected {
    final n = view.connected;
    return '$n other ${n == 1 ? 'account' : 'accounts'} linked now';
  }

  String _owner(String sender) {
    final name = sender == state.core.localEndpoint
        ? 'This device'
        : state.memberName(sender);
    var length = 8;
    while (view.shares.keys
        .followedBy(view.follows.map((f) => f.sender))
        .any(
          (other) =>
              other != sender && other.startsWith(sender.substring(0, length)),
        )) {
      length++;
    }
    final code = sender.substring(0, length);
    return name == code ? 'Device $code' : '$name · Device $code';
  }

  Widget _button(String label, UiEvent event, {bool primary = false}) {
    final press = waiting ? null : () => store.dispatch(event);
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

  String get _available => switch (view.freeBytes) {
    final bytes? => '${_bytes(bytes)} free',
    null => 'Free space unknown',
  };

  Widget get _downloadInfo => Text(
    'Downloads: ${_isolate(view.destination ?? 'Not set')} · $_available',
    style: _detail,
  );

  Widget _check(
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
      subtitle: detail == null ? null : Text(detail, style: _detail),
      value: value,
      onChanged: waiting ? null : (_) => store.dispatch(event),
    ),
  );

  List<Widget> _source(FolderShare share) => [
    Text(_owner(share.sender), style: _detail),
    if (share.sender != state.core.localEndpoint && share.autoPublish)
      _notice('Updates published without review'),
  ];

  Widget _summary(FolderShare share) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Text(_isolate(share.name ?? 'Shared folder'), style: _heading),
      ..._source(share),
      Text(
        '${_size(share.count, share.bytes)} · ${share.online ? 'Online' : 'Offline'}',
        style: _detail,
      ),
    ],
  );

  @override
  Widget build(BuildContext context) {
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
        hint: '/path/to/downloads',
        alternative: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [_back, _downloadInfo],
        ),
        about:
            'Choose where to save new downloads and folders you follow on this device.',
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
        hint: choose ? '/path/to/folder' : '/path/to/new-directory',
        alternative: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            _back,
            if (dialog.target case final share?) _summary(share),
          ],
        ),
        about: choose
            ? '$_scope Choose one folder on this device. The scan is private until you '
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
    final content = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: Lalia.gap,
      children: [
        if (panel == FolderPanel.home || panel == FolderPanel.review)
          const Text(_scope, style: _heading),
        if (problem != null) _notice(problem, problem: true),
        if (view.saved case final path?) _notice('Saved to ${_isolate(path)}'),
        if (waiting) _notice('Working…'),
        if (view.save case final save?) ...[
          _notice(
            'Downloading ${_isolate(save.name)} · ${save.done} of ${_files(save.count)}',
          ),
          LinearProgressIndicator(
            value: save.count == 0 ? 0 : save.done / save.count,
          ),
          _act('Cancel download', const FolderCancelSave()),
        ],
        ...switch (panel) {
          FolderPanel.home => _home(),
          FolderPanel.scan => [if (view.busy) ..._scanning()],
          FolderPanel.review => _review(view.review!),
          FolderPanel.browse => [
            if (page != null) ..._browse(dialog.target!, page),
          ],
          FolderPanel.stop => [
            _summary(dialog.target!),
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
              style: _heading,
            ),
            Text(_owner(dialog.rebind!.sender), style: _detail),
            const Text(
              'The original folder was replaced or moved. Resume syncing '
              'with the folder now at this path?',
            ),
            Text('“${_isolate(dialog.path)}”', style: Lalia.mono),
            if (dialog.replacementEmpty == true) ...[
              _notice(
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
            _summary(dialog.target!),
            const Text(
              'Download all listed files and create a new directory at:',
            ),
            Text('“${_isolate(dialog.path)}”', style: Lalia.mono),
            const Text('Nothing will be overwritten.', style: _detail),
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
                  child: const Text('Individual downloads', style: _heading),
                ),
              ],
              Text(_owner(file.sender), style: _detail),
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

  List<Widget> _scanning() {
    final scan = view.scan;
    final cancel = _act('Cancel scan', const FolderCancel());
    if (scan == null) {
      return [_notice('Scanning this device for changes…'), cancel];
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
              style: _heading,
            ),
          ),
          if (scan.seconds case final seconds? when preparing)
            Text(_estimate(seconds), style: _detail),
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
      Tooltip(
        message: _isolate(location),
        excludeFromSemantics: true,
        child: Text(
          _isolate(short),
          semanticsLabel: _isolate(location),
          style: _detail,
        ),
      ),
      cancel,
    ];
  }

  List<Widget> _home() {
    final mine = state.myFolder;
    final others = state.liveFolders.where(
      (share) => share.sender != state.core.localEndpoint,
    );
    return [
      if (view.busy)
        ..._scanning()
      else if (view.review case final review?)
        Wrap(
          spacing: Lalia.gap,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            _go('Review changes', FolderPanel.review, primary: true),
            _notice(
              '${review.added} added · ${review.changed} changed · ${review.removed} removed',
            ),
          ],
        )
      else if (mine == null)
        _go('Share a folder…', FolderPanel.choose, primary: true),
      if (mine != null) ...[
        _summary(mine),
        Text(_connected, style: _detail),
        const Text(_audience, style: _detail),
        if (view.supportsSync &&
            (view.autoPublish || !view.busy && view.review == null))
          _check(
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
            _open(mine),
            if (!view.busy && view.review == null)
              _act('Rescan', const FolderRescan()),
            if (!view.busy) _go('Stop sharing…', FolderPanel.stop),
          ],
        ),
      ],
      if (view.supportsSync) ...[
        const Divider(),
        Wrap(
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: Lalia.gap,
          children: [
            _downloadInfo,
            _go('Change downloads folder…', FolderPanel.downloads),
          ],
        ),
        _check(
          'folder-reshare',
          'Reshare downloaded files',
          view.reshare,
          FolderAct(dialog, view, FolderReshare(!view.reshare)),
          detail:
              'Let other network members get shared folder files, public channel downloads and Watch Together blocks from this device.',
        ),
      ],
      if (view.supportsSync && view.follows.isNotEmpty) ...[
        const Divider(),
        Semantics(
          header: true,
          child: const Text('Following', style: _heading),
        ),
        if (view.canRestoreFolder ||
            view.follows.any((f) => f.removedFolders.isNotEmpty))
          const Text(
            'Removing a file or subfolder only affects this device. '
            'Removed subfolders skip new files too.',
            style: _detail,
          )
        else if (view.follows.any((f) => f.removed != null))
          const Text(
            'Removing a file here only affects this device. It stays removed '
            'until you get it again. Other files keep syncing.',
            style: _detail,
          ),
        for (final follow in view.follows) ..._subscription(follow),
      ],
      const Divider(),
      Semantics(
        header: true,
        child: const Text('From other devices', style: _heading),
      ),
      Text(
        view.supportsSync
            ? 'Browse while linked to the source device. Follow a folder to download '
                  'it and get future changes automatically.'
            : 'Browse while linked to the source device.',
        style: _detail,
      ),
      if (others.isEmpty)
        const Text('No other folders available now.', style: _detail),
      for (final share in others) ...[
        _summary(share),
        Wrap(
          spacing: Lalia.gap,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [_open(share), ..._actions(share, '')],
        ),
      ],
    ];
  }

  List<Widget> _subscription(FolderSubscription follow) {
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
      Text(title, style: _heading),
      Text(owner, style: _detail),
      Text(_isolate(follow.path), style: _detail),
      Wrap(
        spacing: Lalia.gap,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          _syncStatus(follow),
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
          child: const Text('Removed here', style: _heading),
        ),
        if (follow.removedFolders.isNotEmpty)
          const Text(
            'Restoring one or all files won’t resume folder sync. Getting a '
            'folder again restores its available files and syncs new files too.',
            style: _detail,
          ),
        if (source != null && follow.canRestoreAll)
          button(
            'folder-restore-all',
            'Restore all removed',
            FolderRestore.all(sender, source.revision, prefix),
          ),
        if (follow.removedCount > removedPageSize)
          _pager(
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
                  style: _detail,
                ),
            ],
          ),
      ],
    ];
  }

  Widget _open(FolderShare share) => Semantics(
    identifier: 'folder-browse:${share.sender}',
    container: true,
    label:
        'Browse ${_isolate(share.name ?? 'folder')} · ${_owner(share.sender)}',
    child: _act('Browse', FolderBrowse(share.sender, share.revision, 0)),
  );

  Widget _pages(FolderSlice page, FolderAction Function(int) request) => _pager(
    page.offset,
    page.total,
    folderPageSize,
    (offset) => FolderAct(dialog, view, request(offset)),
  );

  Widget _pager(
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
        _notice(total == 0 ? 'No entries' : '${start + 1}–$end of $total'),
        if (end < total) _button('Next', request(end)),
        if (end < last) _button('Last', request(last)),
      ],
    );
  }

  List<Widget> _review(FolderReview review) => [
    _back,
    Text(_isolate(review.name), style: _heading),
    Text('${_size(review.count, review.bytes)} · ${review.skipped} skipped'),
    const Text(_skips, style: _detail),
    Text(_connected, style: _heading),
    const Text('$_audience $_stop', style: _detail),
    const Text(
      'This device remembers the approved folder and rescans on startup.',
      style: _detail,
    ),
    if (view.supportsSync)
      _check(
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
      style: _heading,
    ),
    _pages(review, (offset) => FolderReviewPage(review.id, offset)),
    for (final entry in review.entries)
      Wrap(
        spacing: Lalia.gap,
        children: [
          Text(
            '${entry.change.name} · ${_bytes(entry.size)}',
            style: _detail.copyWith(
              color: switch (entry.change) {
                FolderChange.added => Lalia.accent,
                FolderChange.changed => Lalia.amber,
                FolderChange.removed => Lalia.danger,
                FolderChange.unchanged => Lalia.soft,
              },
            ),
          ),
          Text(_isolate(entry.path), style: Lalia.mono.copyWith(fontSize: 13)),
        ],
      ),
    const Divider(),
    if (review.total > folderPageSize)
      const Text('Approval covers all pages.', style: _detail),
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

  Widget _syncStatus(FolderSubscription follow) =>
      _notice(switch (follow.status) {
        FolderSync.waiting => 'Waiting for source',
        FolderSync.syncing => 'Syncing…',
        FolderSync.current => 'Up to date',
        FolderSync.failed => 'Sync failed',
      }, problem: follow.status == FolderSync.failed);

  List<Widget> _actions(FolderShare share, String prefix, {bool file = false}) {
    final sender = share.sender;
    if (!view.supportsSync || sender == state.core.localEndpoint) return [];
    final name = share.name;
    final title = _title(name ?? 'Shared folder', prefix);
    final owner = _owner(sender);
    final follow = file ? null : view.following(share, prefix);
    return [
      if (view.save == null)
        Semantics(
          identifier: ident('folder-download', sender, prefix),
          container: true,
          label: 'Download $title · $owner · $_available',
          child: _act(
            file ? 'Download file' : 'Download folder',
            FolderDownload(sender, share.revision, prefix, file: file),
          ),
        ),
      if (!file && name != null)
        Builder(
          builder: (context) => SizedBox(
            width: 80 + MediaQuery.textScalerOf(context).scale(70),
            child: _check(
              ident('folder-follow', sender, prefix),
              'Follow',
              follow != null,
              FolderAct(
                dialog,
                view,
                follow == null
                    ? FolderFollow(sender, share.revision, prefix)
                    : FolderUnfollow(sender, name, prefix),
              ),
              semanticLabel: 'Follow $title · $owner',
            ),
          ),
        ),
      if (follow != null) _syncStatus(follow),
    ];
  }

  List<Widget> _browse(FolderShare share, FolderPage page) {
    final remote = share.sender != state.core.localEndpoint;
    final ancestors = <FolderDialog>[];
    for (var up = dialog.parent; up != null; up = up.parent) {
      ancestors.add(up);
    }
    FolderBrowse browse(String prefix, [int offset = 0]) =>
        FolderBrowse(share.sender, share.revision, offset, prefix: prefix);
    String name(String prefix) => _isolate(
      prefix.isEmpty ? share.name ?? 'Shared folder' : prefix.split('/').last,
    );
    return [
      Wrap(
        spacing: Lalia.gap,
        children: [
          if (dialog.parent case final parent?)
            _act('Back', browse(parent.prefix, parent.offset)),
          _back,
          _act('Refresh', browse(page.prefix, page.offset)),
        ],
      ),
      if (ancestors.isEmpty)
        _summary(share)
      else ...[
        ..._source(share),
        Wrap(
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            for (final up in ancestors.reversed) ...[
              _act(name(up.prefix), browse(up.prefix, up.offset)),
              const Text(' / ', style: _detail),
            ],
            Semantics(
              header: true,
              child: Text(name(page.prefix), style: _heading),
            ),
          ],
        ),
        if (dialog.directory case final dir?)
          Text(_size(dir.count, dir.size), style: _detail),
      ],
      if (remote) ...[
        if (view.supportsSync) _downloadInfo,
        Wrap(
          spacing: Lalia.gap,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            ..._actions(share, page.prefix),
            if (view.save == null && page.prefix.isEmpty)
              _go('Save folder as…', FolderPanel.destination),
          ],
        ),
      ],
      _pages(page, (offset) => browse(page.prefix, offset)),
      for (final entry in page.entries.where((e) => e.directory))
        Wrap(
          spacing: Lalia.gap,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            Semantics(
              identifier: ident('folder-browse', share.sender, entry.path),
              container: true,
              label: 'Open folder ${name(entry.path)}',
              child: _act(name(entry.path), browse(entry.path)),
            ),
            Text(_size(entry.count, entry.size), style: _detail),
            ..._actions(share, entry.path),
          ],
        ),
      for (final entry in page.entries.where((e) => !e.directory))
        _file(share, entry, page.prefix),
      if (page.offset + page.entries.length < page.total)
        _act('Next page', browse(page.prefix, page.offset + folderPageSize)),
    ];
  }

  Widget _file(FolderShare share, FolderEntry entry, String prefix) {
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
              style: _detail,
            )
          : FileCard(
              store: store,
              file: file,
              listed: true,
              relativePath: name,
            );
    }
    return Wrap(
      spacing: Lalia.gap,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        if (file == null || file.download == 'offered') ...[
          Text(_isolate(name), style: _heading),
          Text(_bytes(entry.size), style: _detail),
        ] else
          FileCard(store: store, file: file, listed: true, relativePath: name),
        ..._actions(share, path, file: true),
        if (file != null &&
            file.download == 'offered' &&
            file.controls.contains('download') &&
            !state.fileBusy(file) &&
            state.fileActionAllowed(file.chat, 'download'))
          Tooltip(
            message: 'Download in Lalia to open or save a copy elsewhere',
            child: _button(
              'Keep in Lalia',
              FileAct(
                keyOf(file),
                'download',
                folderRevision: share.revision,
                folderDialog: dialog,
              ),
            ),
          ),
      ],
    );
  }
}
