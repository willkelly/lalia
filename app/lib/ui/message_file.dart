import 'package:flutter/material.dart';

import '../core/protocol.dart' show FileUse, FileUseState, NamedFile, PlaceData;
import 'file_card.dart' show byteProgress, byteSize;
import 'ident.dart';
import 'message_picture.dart' show PicturePixels, showsPicture;
import 'model.dart';
import 'pane.dart' show iconScale, logStrut;
import 'sidebar.dart' show OffButton;
import 'store.dart';
import 'theme.dart';

/// What is said of a file, or null when its name and size are enough.
String? fileUseText(FileUse use) => switch (use.state) {
  FileUseState.draft => switch (use.placeData) {
    PlaceData.removed =>
      'Place and camera data removed${use.originalKnown ? '. The original keeps them.' : ''}',
    PlaceData.kept => 'With place and camera data',
    PlaceData.unknown => 'May contain the place where it was taken',
    null => null,
  },
  FileUseState.here => null,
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
  FileUseState.nobodyLeft => 'No device of this chat has this file any more.',
  FileUseState.makingRoom => 'Making room for it',
  FileUseState.noRoom => use.reason ?? 'Not enough room.',
};

/// The name of a file, its size and what happens with it.
class FileWords extends StatelessWidget {
  const FileWords({super.key, required this.named, required this.use});

  final NamedFile named;
  final FileUse? use;

  @override
  Widget build(BuildContext context) {
    final problem = switch (use?.state) {
      FileUseState.mismatch ||
      FileUseState.storeFault ||
      FileUseState.unreadable ||
      FileUseState.nobodyLeft ||
      FileUseState.noRoom ||
      FileUseState.cannotSave => true,
      _ => false,
    };
    final said = use == null ? null : fileUseText(use!);
    return Column(
      mainAxisSize: MainAxisSize.min,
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
    );
  }
}

/// How much of it has come, while it comes.
class FileProgress extends StatelessWidget {
  const FileProgress(this.use, {super.key});

  final FileUse use;

  @override
  Widget build(BuildContext context) =>
      use.state != FileUseState.fetching || use.file.size == 0
      ? const SizedBox()
      : Padding(
          padding: const EdgeInsets.only(right: 8, top: 4),
          child: ExcludeSemantics(
            child: LinearProgressIndicator(
              value: (use.done / use.file.size).clamp(0.0, 1.0),
              minHeight: 4,
              color: Lalia.aqua,
              backgroundColor: Lalia.line,
            ),
          ),
        );
}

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
      FileUseState.nobodyLeft ||
      FileUseState.makingRoom ||
      FileUseState.noRoom ||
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
    final (label, icon, press) = _button;
    final on = store.state.coreStopped == null ? press : null;
    final waits = use != null && use.item.isEmpty;
    final cleaned = use?.placeData == PlaceData.removed;
    final exchange = cleaned
        ? 'Send the original'
        : 'Remove place and camera data';
    final thumb = 56 * iconScale(context);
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
                if (waits && showsPicture(store, named))
                  // The square is there before the picture.
                  SizedBox.square(
                    dimension: thumb,
                    child: ExcludeSemantics(
                      child: PicturePixels(
                        store: store,
                        file: named,
                        state: use.state,
                        side: (thumb * MediaQuery.devicePixelRatioOf(context))
                            .ceil(),
                      ),
                    ),
                  )
                else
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
                      FileWords(named: named, use: use),
                      if (waits && store.state.canExchange(use))
                        TextButton(
                          style: TextButton.styleFrom(padding: EdgeInsets.zero),
                          onPressed: store.state.coreStopped == null
                              ? () => store.dispatch(
                                  UseOriginal(use, original: cleaned),
                                )
                              : null,
                          child: Text(
                            exchange,
                            semanticsLabel: '$exchange, ${named.name}',
                          ),
                        ),
                    ],
                  ),
                ),
                if (use != null && use.state == FileUseState.cannotSave)
                  IconButton(
                    tooltip: 'Other folder',
                    onPressed: store.state.coreStopped != null
                        ? null
                        : () => store.dispatch(SaveElsewhere(use)),
                    icon: const Icon(Icons.folder_outlined, size: 20),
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
            if (use != null) FileProgress(use),
          ],
        ),
      ),
    );
  }
}
