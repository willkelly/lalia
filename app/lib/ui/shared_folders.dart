import 'package:flutter/material.dart';

import '../core/shared_folders.dart';
import 'desktop_files.dart';
import 'file_view.dart' show PathAsk;
import 'model.dart' show ConfirmSaveElsewhere, SaveElsewherePath;
import 'store.dart';

/// Where else a file is saved. If everybody could see it there, the first
/// click only says so.
class SaveElsewhereAsk extends StatefulWidget {
  const SaveElsewhereAsk({super.key, required this.store, required this.path});
  final Store store;
  final String path;

  @override
  State<SaveElsewhereAsk> createState() => _SaveElsewhereAskState();
}

class _SaveElsewhereAskState extends State<SaveElsewhereAsk> {
  /// A path, and what the person was told about it.
  (String, String)? _told;

  Future<void> _confirm() async {
    final path = widget.path;
    final core = widget.store.core;
    if (core is FolderStore && _told?.$1 != path) {
      // The disk may never answer. Then the person decides with this.
      setState(
        () => _told = (
          path,
          'Lalia is asking the disk whether this folder is shared. If it is, '
              'everyone in the network will be able to see this file.',
        ),
      );
      final asked = _told;
      String? told;
      try {
        if (await core.isShared(path)) {
          told =
              'This folder is shared. Everyone in the network will be able to '
              'see this file.';
        }
      } on Object {
        told = 'Lalia cannot tell whether this folder is shared.';
      }
      // The person did not wait, or asked about another path.
      if (!mounted || _told != asked) return;
      if (widget.path != path) {
        // Nobody sees this answer. The next click asks again.
        _told = null;
        return;
      }
      if (told != null) {
        setState(() => _told = (path, told!));
        return;
      }
    }
    _told = null;
    widget.store.dispatch(const ConfirmSaveElsewhere());
  }

  @override
  Widget build(BuildContext context) => PathAsk(
    store: widget.store,
    kind: 'save-elsewhere',
    choice: PathChoice.folder,
    path: widget.path,
    hint: '/path/to/folder',
    about: _told?.$1 == widget.path
        ? _told!.$2
        : 'Choose where to save this file. Other downloads still go to '
              'the usual folder.',
    shown: 'Save to',
    go: 'Save here',
    onChanged: (path) => widget.store.dispatch(SaveElsewherePath(path)),
    onConfirm: _confirm,
  );
}
