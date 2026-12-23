import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/protocol.dart' show FolderChoose;
import 'key_fence.dart' show usesGtk;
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

void reviewFiles(
  BuildContext context,
  Store store,
  String chat,
  List<String> paths,
) {
  final s = store.state;
  if (!s.canCompose(chat) || s.notes.containsKey(chat)) return;
  final problem =
      selectionProblem(paths) ??
      (s.canAttachIn(chat)
          ? null
          : 'Files cannot be shared in this conversation.');
  if (problem != null) {
    ScaffoldMessenger.of(
      context,
    ).showSnackBar(SnackBar(content: Text(problem)));
    return;
  }
  store.dispatch(AttachFile(chat, paths: paths));
}

Future<void> chooseFiles(BuildContext context, Store store, String chat) async {
  if (!store.state.canCompose(chat) || !store.state.canAttachIn(chat)) return;
  store.dispatch(FocusItem(chat));
  final identity = store.state.core.identity;
  List<String>? paths;
  try {
    paths = await desktopPaths.invokeListMethod<String>('openFiles');
    if (paths == null) return; // Cancelled.
  } on MissingPluginException {
    // Older runners still have the single-file picker in the path dialog.
    paths = null;
  } on PlatformException {
    paths = [];
  }
  if (!context.mounted ||
      store.state.activeChat != chat ||
      !store.state.canCompose(chat) ||
      store.state.core.identity != identity) {
    return;
  }
  if (paths == null) {
    store.dispatch(AttachFile(chat));
  } else {
    reviewFiles(context, store, chat, paths);
  }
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
    path = await desktopPaths.invokeMethod<String>('folder');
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
      !s.hasFolders(chat) ||
      s.dialog != null) {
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
  } else if (usesGtk) {
    List<String>? paths;
    try {
      final data = await desktopPaths.invokeMethod<String>('clipboardFiles');
      if (data != null) paths = desktopSelection(data);
    } on MissingPluginException {
      // Leave ordinary paste available on older runners.
    } on PlatformException {
      paths = [];
    }
    if (!editor.mounted || !current()) return;
    if (paths != null) {
      reviewFiles(editor.context, store, chat, paths);
      return;
    }
  }
  // EditableText.pasteText applies the result after awaiting the platform,
  // even if the old editor has since been unmounted by a chat switch.
  if (primaryAt == null) {
    text = (await Clipboard.getData(Clipboard.kTextPlain))?.text;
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
