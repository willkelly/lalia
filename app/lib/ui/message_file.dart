import 'package:flutter/material.dart';

import '../core/protocol.dart' show FileUse, FileUseState, NamedFile;
import 'file_card.dart' show byteProgress, byteSize;
import 'ident.dart';
import 'model.dart';
import 'pane.dart' show logStrut;
import 'sidebar.dart' show OffButton;
import 'store.dart';
import 'theme.dart';

/// What is said of a file, or null when its name and size are enough.
String? fileUseText(FileUse use) => switch (use.state) {
  FileUseState.draft || FileUseState.here => null,
  FileUseState.fetching =>
    '${byteProgress(use.done, use.file.size)}'
        '${use.from == null ? '' : ' from ${use.from}'}',
  FileUseState.waiting => 'Waiting for its turn',
  FileUseState.nobodyHasIt => 'Nobody online has it. It continues by itself.',
  FileUseState.nobodyOnline => 'Nobody else is online. It continues by itself.',
  FileUseState.mismatch => 'The content does not match what the sender signed.',
  FileUseState.storeFault => use.reason ?? 'This device cannot keep files.',
  FileUseState.saving => 'Saving',
  FileUseState.cannotSave => use.reason ?? 'It cannot be saved.',
  FileUseState.saved => 'Saved',
  FileUseState.noAccess => 'You can no longer read this chat.',
  FileUseState.unreadable =>
    'This device cannot read it from its disk now. It tries again by itself.',
};

/// A file of a message, or one that waits in the message field: a row of
/// the full width with its name, its size, what happens and one button.
class MessageFile extends StatelessWidget {
  const MessageFile({
    super.key,
    required this.store,
    required this.chat,
    required this.named,
    required this.use,
    this.onSave,
  });

  final Store store;
  final String chat;
  final NamedFile named;

  /// Null while this device does nothing with it.
  final FileUse? use;
  final VoidCallback? onSave;

  (String, IconData, VoidCallback?) get _button {
    void dispatch(UiEvent event) => store.dispatch(event);
    final use = this.use;
    return switch (use?.state) {
      FileUseState.draft => (
        'Remove',
        Icons.close,
        () => dispatch(CancelFile(use!)),
      ),
      FileUseState.fetching ||
      FileUseState.waiting ||
      FileUseState.nobodyHasIt ||
      FileUseState.nobodyOnline ||
      FileUseState.mismatch ||
      FileUseState.storeFault ||
      FileUseState.saving ||
      FileUseState.cannotSave => (
        'Cancel',
        Icons.close,
        () => dispatch(CancelFile(use!)),
      ),
      FileUseState.saved => (
        'Show in folder',
        Icons.folder_open_outlined,
        () => dispatch(ShowSavedFile(use!)),
      ),
      FileUseState.noAccess => ('Download', Icons.download_outlined, null),
      FileUseState.here ||
      FileUseState.unreadable ||
      null => ('Download', Icons.download_outlined, onSave),
    };
  }

  @override
  Widget build(BuildContext context) {
    final use = this.use;
    final said = use == null ? null : fileUseText(use);
    final fetching = use?.state == FileUseState.fetching && named.size > 0;
    final (label, icon, press) = _button;
    final on = store.state.coreStopped == null ? press : null;
    final problem =
        use?.state == FileUseState.mismatch ||
        use?.state == FileUseState.storeFault ||
        use?.state == FileUseState.unreadable ||
        use?.state == FileUseState.cannotSave;
    final part = use == null || use.item.isEmpty ? named.name : '${use.part}';
    return Semantics(
      identifier: ident('message-file', chat, use?.item ?? '', part),
      container: true,
      explicitChildNodes: true,
      child: Container(
        margin: const EdgeInsets.symmetric(vertical: 3),
        padding: const EdgeInsets.fromLTRB(12, 6, 4, 6),
        decoration: BoxDecoration(
          border: Border.all(color: Lalia.line),
          borderRadius: BorderRadius.circular(Lalia.radius),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              children: [
                const Icon(
                  Icons.insert_drive_file_outlined,
                  size: 20,
                  color: Lalia.soft,
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      // In full, so that its ending can always be read.
                      Text(
                        named.name,
                        strutStyle: logStrut,
                        style: const TextStyle(color: Lalia.text),
                      ),
                      Text(
                        [byteSize(named.size), ?said].join(' · '),
                        strutStyle: logStrut,
                        style: TextStyle(
                          fontSize: 13,
                          color: problem ? Lalia.problem : Lalia.soft,
                        ),
                      ),
                    ],
                  ),
                ),
                OffButton(
                  off: on == null,
                  label: '$label ${named.name}',
                  child: IconButton(
                    tooltip: label,
                    onPressed: on,
                    icon: Icon(icon, size: 20),
                  ),
                ),
              ],
            ),
            if (fetching)
              Padding(
                padding: const EdgeInsets.only(right: 8, top: 4),
                child: ExcludeSemantics(
                  child: LinearProgressIndicator(
                    value: (use!.done / named.size).clamp(0.0, 1.0),
                    minHeight: 4,
                    color: Lalia.aqua,
                    backgroundColor: Lalia.line,
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }
}
