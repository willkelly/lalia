import 'dart:convert';

import 'package:file_selector_platform_interface/file_selector_platform_interface.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/protocol.dart' show FolderChoose;
import 'key_fence.dart' show onDesktop, usesGtk;
import 'model.dart';
import 'path.dart';
import 'store.dart';

const desktopPaths = MethodChannel('lalia/path');

int _lastClaim = 0;

// A log may be disposed after a different log has claimed PRIMARY.
// Method calls are FIFO; only the newest claim can still belong to us.
int claimPrimary(String text) {
  final claim = ++_lastClaim;
  _primary('setPrimary', text.replaceAll('\x00', '\uFFFD'));
  return claim;
}

void releasePrimary(int claim) {
  if (claim == _lastClaim) _primary('clearPrimary', null);
}

void refreshPrimary(int claim, String text) {
  if (claim == _lastClaim) {
    _primary('refreshPrimary', text.replaceAll('\x00', '\uFFFD'));
  }
}

Future<void> _primary(String method, String? text) async {
  try {
    await desktopPaths.invokeMethod<void>(method, text);
  } on MissingPluginException {
    // Older runners have only the explicit clipboard.
  } on PlatformException {
    // Some displays don't support PRIMARY. Never overwrite CLIPBOARD.
  }
}

// URI lists may also come from a browser copying a normal web link.
// Only interpret file: URIs, and only in the desktop's file formats.
// Uri.parse normalizes dot segments, which could change the file chosen
// through a symlink. Decode without normalizing and check the full paths.
List<String>? desktopSelection(String data) {
  final lines = const LineSplitter()
      .convert(data)
      .where((line) => line.isNotEmpty && !line.startsWith('#'))
      .toList();
  final copied = lines.firstOrNull == 'copy' || lines.firstOrNull == 'cut';
  if (copied) lines.removeAt(0);
  if (!copied && !lines.any((s) => s.toLowerCase().startsWith('file:'))) {
    return null;
  }
  final local = RegExp(
    r'^file:(?://(?:localhost)?)?(/[^?#]*)$',
    caseSensitive: false,
  );
  final paths = <String>[];
  for (final uri in lines) {
    final path = local.firstMatch(uri)?[1];
    if (path == null || path.toLowerCase().contains('%2f')) return [];
    try {
      paths.add(Uri.decodeComponent(path));
    } on FormatException {
      return [];
    } on ArgumentError {
      return [];
    }
  }
  return paths;
}

/// Takes what a person chose, pasted or dropped for [chat], or says why not.
/// The desktop hands over the paths of files, or a list for each thing that is
/// no file: its name, which may be empty, and its bytes, or `size` or `read`
/// for what kept them away.
void addSelection(Store store, String chat, List<Object?> selection) {
  final s = store.state;
  if (!s.canCompose(chat) || s.notes.containsKey(chat)) return;
  final loose = selection.firstOrNull is List<Object?>;
  final paths = loose ? const <String>[] : selection.cast<String>();
  final refused =
      (loose
          ? selection.length > 32
                ? tooManyFiles
                : s.core.fileUses == null
                ? 'Only files can be shared in this conversation.'
                : null
          : selectionProblem(paths)) ??
      (s.canAttachIn(chat)
          ? null
          : 'Files cannot be shared in this conversation.');
  if (refused != null) return store.dispatch(FilesRefused(chat, refused));
  store.dispatch(
    !loose
        ? AttachFile(chat, paths: paths)
        : AttachLoose(chat, [
            for (final item in selection)
              switch (item) {
                [String name, Uint8List bytes] => (
                  name: name,
                  bytes: bytes,
                  problem: null,
                ),
                [String name, final reason] => (
                  name: name,
                  bytes: null,
                  problem: reason == 'size'
                      ? 'This is too large to take without a file. '
                            'Save it first, then attach the file.'
                      : 'This cannot be read.',
                ),
                _ => throw FormatException('$item'),
              },
          ], nowMs: store.wallClock()),
  );
}

/// For what belongs to no chat. It lies over the message field for a while.
void _say(BuildContext context, String text) => ScaffoldMessenger.of(context)
  ..clearSnackBars()
  ..showSnackBar(SnackBar(content: Text(text)));

/// What the desktop dropped on [chat], or beside every open one; see
/// [addSelection]. A GTK desktop gives its list of addresses as text.
void dropped(BuildContext context, Store store, String? chat, Object? data) {
  final selection = data is String ? desktopSelection(data) : data;
  if (chat == null) {
    _say(context, 'Files and pictures can be dropped on an open chat.');
  } else if (selection is List<Object?> && selection.isNotEmpty) {
    addSelection(store, chat, selection);
  } else {
    store.dispatch(
      FilesRefused(
        chat,
        selection == null
            ? 'Only files and pictures can be dropped here.'
            : selectionProblem(const [])!,
      ),
    );
  }
}

const stillChoosing = 'Choose in the window that is already open, or close it.';

/// Whether a dialog of the system is open already. Then this says so.
bool _choosing(BuildContext context, UiState state) {
  if (state.choosing) _say(context, stillChoosing);
  return state.choosing;
}

/// Asks with a dialog of the system. No other opens until it is answered.
Future<T> _whileChoosing<T>(
  void Function(UiEvent) dispatch,
  Future<T> Function() ask,
) async {
  dispatch(const Choosing(true));
  try {
    return await ask();
  } finally {
    dispatch(const Choosing(false));
  }
}

Future<void> chooseFiles(BuildContext context, Store store, String chat) async {
  if (!store.state.canCompose(chat) || !store.state.canAttachIn(chat)) return;
  if (_choosing(context, store.state)) return;
  store.dispatch(FocusItem(chat));
  final identity = store.state.core.identity;
  List<String>? paths;
  try {
    if (usesGtk) {
      paths = await _whileChoosing(
        store.dispatch,
        () => desktopPaths.invokeListMethod<String>('openFiles'),
      );
      if (paths == null) return; // Cancelled.
    } else {
      final files = await _whileChoosing(
        store.dispatch,
        FileSelectorPlatform.instance.openFiles,
      );
      if (files.isEmpty) return;
      paths = [for (final file in files) file.path];
    }
  } on MissingPluginException {
    // Without a chooser the path is typed.
    paths = null;
  } on PlatformException {
    paths = [];
  }
  // Only the active chat has the button: whoever left it left the choice.
  if (!context.mounted || store.state.core.identity != identity) return;
  if (paths == null) {
    store.dispatch(AttachFile(chat));
  } else {
    addSelection(store, chat, paths);
  }
}

enum PathChoice {
  open('Choose file…'),
  save('Choose destination…'),
  folder('Browse folders…');

  const PathChoice(this.label);
  final String label;
}

/// The path that a person chooses in the dialog of this system, or null if
/// they cancel or one is open already, which this says. Without such a dialog:
/// [MissingPluginException].
Future<String?> choosePath(
  BuildContext context,
  UiState state,
  void Function(UiEvent) dispatch,
  PathChoice choice,
) async => _choosing(context, state)
    ? null
    : _whileChoosing(dispatch, () => _askPath(choice));

Future<String?> _askPath(PathChoice choice) async {
  if (!onDesktop || usesGtk) {
    return desktopPaths.invokeMethod<String>(choice.name);
  }
  final chooser = FileSelectorPlatform.instance;
  return switch (choice) {
    PathChoice.open => (await chooser.openFile())?.path,
    PathChoice.save => (await chooser.getSaveLocation())?.path,
    PathChoice.folder => await chooser.getDirectoryPathWithOptions(
      const FileDialogOptions(),
    ),
  };
}

/// Picking a folder requests a private scan. Only the subsequent review
/// can publish it, and a stale picker result must never change channels.
Future<void> chooseSharedFolder(
  BuildContext context,
  Store store,
  String chat,
) async {
  final identity = store.state.core.identity;
  String? path;
  try {
    path = await choosePath(
      context,
      store.state,
      store.dispatch,
      PathChoice.folder,
    );
    if (path == null) return;
  } on MissingPluginException {
    // Fall back to the path field on older runners.
  } on PlatformException {
    path = null;
  }
  final s = store.state;
  if (!context.mounted ||
      s.core.identity != identity ||
      s.activeChat != chat ||
      !s.canCompose(chat) ||
      !s.hasFolders(chat)) {
    return;
  }
  if (s.dialog != null) {
    _say(context, 'No folder was taken, because something else was opened.');
    return;
  }
  store.dispatch(ShowFolders.header(chat, choose: true));
  if (path == null) return;
  if (store.state.dialog case FolderDialog(panel: FolderPanel.choose)) {
    store.dispatch(FolderPath(path));
    if (store.state.dialog case final FolderDialog dialog) {
      store.dispatch(FolderAct(dialog, s.core.folders!, FolderChoose(path)));
    }
  }
}

Future<void> pasteInComposer(
  Store store,
  String chat,
  FocusNode focus, {
  SelectionChangedCause cause = SelectionChangedCause.keyboard,
  Offset? primaryAt,
}) async {
  final editor = focus.context?.findAncestorStateOfType<EditableTextState>();
  if (editor == null) return;
  final identity = store.state.core.identity;
  final before = editor.textEditingValue;
  bool current() =>
      focus.hasPrimaryFocus &&
      store.state.activeChat == chat &&
      store.state.canCompose(chat) &&
      store.state.core.identity == identity &&
      editor.textEditingValue == before;
  if (!current() || !before.selection.isValid) return;
  if (cause == SelectionChangedCause.toolbar) editor.hideToolbar();
  String? text;
  var range = before.selection;
  if (primaryAt != null) {
    if (!usesGtk || before.isComposingRangeValid) return;
    range = TextSelection.fromPosition(
      editor.renderEditable.getPositionForPoint(primaryAt),
    );
    try {
      text = await desktopPaths.invokeMethod<String>('getPrimary');
    } on MissingPluginException {
      return;
    } on PlatformException {
      return;
    }
  } else {
    // First files, whose names may be there as text too; then text, which a
    // table brings along with a picture of itself; then a picture.
    final files = await _clipboard('clipboardFiles');
    if (!editor.mounted || !current()) return;
    final selection = files is String ? desktopSelection(files) : files;
    if (selection is List<Object?>) {
      addSelection(store, chat, selection);
      return;
    }
    // EditableText.pasteText applies the result after awaiting the platform,
    // even if the old editor has since been unmounted by a chat switch.
    text = (await Clipboard.getData(Clipboard.kTextPlain))?.text;
    if (text == null || text.isEmpty) {
      final picture = await _clipboard('clipboardPicture');
      if (!editor.mounted || !current()) return;
      if (picture is List<Object?>) {
        addSelection(store, chat, picture);
      } else if (files == _unreadable || picture == _unreadable) {
        store.dispatch(FilesRefused(chat, 'The clipboard cannot be read.'));
      } else if (cause == SelectionChangedCause.toolbar) {
        store.dispatch(FilesRefused(chat, 'There is nothing to paste.'));
      }
      return;
    }
  }
  if (text == null || !editor.mounted || !current()) return;
  final pasted = before.replaced(range, text);
  editor.userUpdateTextEditingValue(
    pasted.copyWith(
      selection: TextSelection.collapsed(offset: range.start + text.length),
    ),
    cause,
  );
}

const _unreadable = false;

/// Null if the desktop has nothing of the kind, or no such question.
Future<Object?> _clipboard(String method) async {
  if (!onDesktop) return null;
  try {
    return await desktopPaths.invokeMethod<Object>(method);
  } on MissingPluginException {
    return null;
  } on PlatformException {
    return _unreadable;
  }
}
