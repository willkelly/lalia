import 'package:flutter/material.dart';

import '../core/frb/api/folders.dart';
import 'desktop_files.dart' show PathChoice;
import 'file_card.dart' show byteSize;
import 'file_view.dart' show PathAsk;
import 'model.dart';
import 'store.dart';
import 'theme.dart';

/// The direction of a name must not turn the words around it.
String _isolate(String text) => '\u2068$text\u2069';

/// What of a chosen folder stays private, or null if nothing does.
String? leftOutText(LeftOutDto out) {
  final parts = [
    if (out.own > 0) "Lalia's own folders",
    if (out.hidden > 0)
      fileCount(out.hidden, 'hidden file or folder', 'hidden files or folders'),
    if (out.links > 0)
      fileCount(out.links, 'link to another place', 'links to other places'),
    if (out.disks > 0)
      fileCount(out.disks, 'folder on another disk', 'folders on other disks'),
    if (out.names > 0)
      fileCount(
        out.names,
        'name that cannot be sent',
        'names that cannot be sent',
      ),
    if (out.special > 0)
      fileCount(
        out.special,
        'thing that is no file',
        'things that are no files',
      ),
    if (out.unfinished > 0)
      fileCount(
        out.unfinished,
        'file that is still loading',
        'files that are still loading',
      ),
    if (out.unread > BigInt.zero)
      fileCount(
        out.unread.toInt(),
        'thing that cannot be read',
        'things that cannot be read',
      ),
  ];
  final lines = [
    if (parts.isNotEmpty) 'Not shared: ${parts.join(', ')}',
    if (out.libraries == 1)
      '1 photo library or app was left out.'
    else if (out.libraries > 1)
      '${out.libraries} photo libraries or apps were left out.',
  ];
  return lines.isEmpty ? null : lines.join('\n');
}

/// The words of a dialog, what went wrong, and its buttons.
class _Ask extends StatelessWidget {
  const _Ask({required this.words, this.problem, required this.buttons});
  final List<Widget> words;
  final String? problem;
  final List<Widget> buttons;

  @override
  Widget build(BuildContext context) => SingleChildScrollView(
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 12,
      children: [
        ...words,
        if (problem case final problem?)
          Semantics(
            liveRegion: true,
            child: Text(problem, style: Look.of(context).warningStyle),
          ),
        Wrap(
          alignment: WrapAlignment.end,
          spacing: 10,
          runSpacing: 8,
          children: buttons,
        ),
      ],
    ),
  );
}

class FollowAsk extends StatelessWidget {
  const FollowAsk({super.key, required this.store, required this.dialog});
  final Store store;
  final FollowDialog dialog;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final s = store.state, d = dialog;
    final folder = s.files.folder(d.at.share);
    final last = folder ?? s.files.last[d.at.share];
    final owner = last == null ? 'Its owner' : s.folderOwner(last);
    final follow = s.files.followOf(d.at);
    void close() => store.dispatch(const Escape());
    if (folder == null) {
      return _Ask(
        words: [Text('$owner no longer shares this folder.')],
        buttons: [
          FilledButton(
            autofocus: true,
            onPressed: close,
            child: const Text('Close'),
          ),
        ],
      );
    }
    final send = d.isSent || s.coreStopped != null
        ? null
        : () => store.dispatch(const ConfirmFollow());
    if (follow != null) {
      final from = follow.path.isEmpty ? folder.name : follow.path;
      return _Ask(
        words: [
          Text(
            follow.path == d.at.path
                ? 'New files come to this computer by themselves.'
                : 'You follow ${_isolate(from)}, and this folder comes with '
                      'it.',
          ),
          Text(_isolate(follow.target)),
          if (follow.targetGone)
            Text(
              'This place is not there now, so nothing comes.',
              style: look.warningStyle,
            ),
          Text(
            'If you stop, everything you already have stays.',
            style: look.detail,
          ),
        ],
        problem: d.problem,
        buttons: [
          OutlinedButton(onPressed: send, child: const Text('Stop following')),
          FilledButton(
            autofocus: true,
            onPressed: close,
            child: const Text('Done'),
          ),
        ],
      );
    }
    final now = switch (d.files) {
      null => '…',
      0 => 'Nothing to get now',
      final n =>
        '${fileCount(n, 'file')}, ${byteSize(d.bytes!.toInt())} to get now',
    };
    final tooMuch =
        !d.onlyLater &&
        d.room != null &&
        d.bytes != null &&
        d.bytes! > BigInt.from(d.room!);
    return _Ask(
      words: [
        Text(
          'When $owner puts something in, it comes to this computer by itself.',
        ),
        _option(context, 'Everything, and what comes later', now, later: false),
        _option(
          context,
          'Only what comes later',
          'Nothing is copied now',
          later: true,
        ),
        if (d.room case final room?)
          Text(
            'Room on this computer: ${byteSize(room)}'
            '${tooMuch ? '. This is not enough for everything.' : ''}',
            style: tooMuch ? look.warningStyle : look.detail,
          ),
        Text(
          'If $owner deletes a file, your copy stays. If the disk is nearly '
          'full, Lalia waits and tells you.',
          style: look.detail,
        ),
      ],
      problem: d.problem,
      buttons: [
        OutlinedButton(onPressed: close, child: const Text('Cancel')),
        FilledButton(
          autofocus: true,
          onPressed: send,
          child: const Text('Follow'),
        ),
      ],
    );
  }

  Widget _option(
    BuildContext context,
    String title,
    String words, {
    required bool later,
  }) {
    final look = Look.of(context);
    final on = dialog.onlyLater == later;
    return Semantics(
      container: true,
      inMutuallyExclusiveGroup: true,
      checked: on,
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: dialog.isSent
            ? null
            : () => store.dispatch(ChooseFollow(onlyLater: later)),
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
          decoration: BoxDecoration(
            color: on ? look.accent.withValues(alpha: .08) : null,
            border: Border.all(color: on ? look.accent : look.divider),
            borderRadius: BorderRadius.circular(12),
          ),
          child: Row(
            spacing: 12,
            children: [
              ExcludeSemantics(
                child: Icon(
                  on ? Icons.radio_button_checked : Icons.radio_button_off,
                  size: 20,
                  color: on ? look.accent : look.dim,
                ),
              ),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(title),
                    Text(words, style: look.detail),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class StopFolderAsk extends StatelessWidget {
  const StopFolderAsk({super.key, required this.store, required this.dialog});
  final Store store;
  final StopFolderDialog dialog;

  @override
  Widget build(BuildContext context) => _Ask(
    words: const [
      Text(
        'It disappears for everybody. What people have already copied stays '
        'with them. Your files stay where they are.',
      ),
    ],
    problem: dialog.problem,
    buttons: [
      OutlinedButton(
        autofocus: true,
        onPressed: () => store.dispatch(const Escape()),
        child: const Text('Cancel'),
      ),
      FilledButton(
        onPressed: dialog.isSent || store.state.coreStopped != null
            ? null
            : () => store.dispatch(const ConfirmStopFolder()),
        child: const Text('Stop sharing'),
      ),
    ],
  );
}

class ShareFolderAsk extends StatelessWidget {
  const ShareFolderAsk({super.key, required this.store, required this.dialog});
  final Store store;
  final ShareFolderDialog dialog;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final s = store.state, d = dialog;
    final chosen = s.files.told.chosen;
    if (chosen == null) {
      return PathAsk(
        store: store,
        kind: 'share-folder',
        choice: PathChoice.folder,
        path: d.path,
        hint: '/path/to/folder',
        about:
            'Choose a folder of this computer. Lalia looks through it first '
            'and shows you what would be shared. Nobody sees anything before '
            'you say so.',
        shown: 'Look through',
        go: 'Look through it',
        blocked: s.coreStopped,
        refused: d.problem,
        working: d.isSent ? 'Asking the disk…' : null,
        onChanged: (path) => store.dispatch(ShareFolderPath(path)),
        onConfirm: () => store.dispatch(const ConfirmShareFolder()),
      );
    }
    void cancel({bool another = false}) =>
        store.dispatch(CancelShareFolder(another: another));
    final off = d.isSent || s.coreStopped != null;
    final share = off ? null : () => store.dispatch(const ConfirmShareFolder());
    final stop = OutlinedButton(
      onPressed: d.isSent ? null : cancel,
      child: const Text('Cancel'),
    );
    final another = FilledButton(
      autofocus: true,
      onPressed: off ? null : () => cancel(another: true),
      child: const Text('Choose another folder'),
    );
    return switch (chosen.state) {
      ChosenStateDto.looking => _Ask(
        words: [
          Semantics(
            liveRegion: true,
            child: Text(
              chosen.files == BigInt.zero
                  ? 'Waiting for the disk to answer…'
                  : 'Looking through the folder… '
                        '${fileCount(chosen.files.toInt(), 'file')} so far',
            ),
          ),
          Text('Nobody else sees anything yet.', style: look.detail),
        ],
        problem: d.problem,
        buttons: [stop],
      ),
      ChosenStateDto.refused => _Ask(
        words: [
          Text(
            chosen.reason ?? 'This folder cannot be shared.',
            style: look.warningStyle,
          ),
        ],
        problem: d.problem,
        buttons: [stop, another],
      ),
      ChosenStateDto.reviewed => _Ask(
        words: [
          for (final warning in chosen.warnings)
            Text(warning, style: look.warningStyle),
          Text.rich(
            TextSpan(
              children: [
                TextSpan(
                  text: _isolate(chosen.name),
                  style: const TextStyle(fontWeight: FontWeight.w600),
                ),
                TextSpan(
                  text:
                      ' · ${fileCount(chosen.files.toInt(), 'file')}, '
                      '${byteSize(chosen.bytes.toInt())}',
                ),
              ],
            ),
          ),
          const Text(
            'Everybody in this network can see the names and copy the files, '
            'also people who join later. What you add to this folder is '
            'shared too.',
          ),
          Text(
            'Files are given as they are. Photos may contain the place where '
            'they were taken.',
            style: look.detail,
          ),
          if (leftOutText(chosen.leftOut) case final out?)
            Text(out, style: look.detail),
        ],
        problem: d.problem,
        buttons: [
          stop,
          if (chosen.wide != null) ...[
            OutlinedButton(
              onPressed: share,
              child: const Text('Share all of it'),
            ),
            another,
          ] else
            FilledButton(
              autofocus: true,
              onPressed: share,
              child: const Text('Share'),
            ),
        ],
      ),
    };
  }
}
