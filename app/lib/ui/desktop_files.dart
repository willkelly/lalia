import 'dart:convert';
import 'dart:math';

import 'package:file_selector_platform_interface/file_selector_platform_interface.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/protocol.dart' show FolderChoose;
import 'key_fence.dart' show onDesktop, usesGtk;
import 'model.dart';
import 'path.dart';
import 'store.dart';

const desktopPaths = MethodChannel('lalia/path');

/// A delayed drop belongs to the window and draft where it began. The
/// desktop only gets a number to return with the files.
class PendingDrop {
  PendingDrop(BuildContext context, this.store, this.chat)
    : _takes = _asking(context, store, chat);

  // A late answer can reach a new window on the same channel.
  static int _last = 0;
  final int id = ++_last;
  final Store store;
  final String chat;
  final bool Function() _takes;

  void finish(List<Object?> files) {
    if (_takes()) addSelection(store, chat, files, afterwards: true);
  }
}

/// Before the desktop has handed over the names, there is one progress
/// line per drop, even for a group of files.
class PendingDrops extends InheritedWidget {
  const PendingDrops({required this.drops, required super.child, super.key});
  final Map<int, PendingDrop> drops;

  static Iterable<PendingDrop> inChat(
    BuildContext context,
    Store store,
    String chat,
  ) {
    final scope = context.dependOnInheritedWidgetOfExactType<PendingDrops>();
    return scope?.drops.values.where(
          (d) => d.store == store && d.chat == chat,
        ) ??
        const [];
  }

  @override
  bool updateShouldNotify(PendingDrops oldWidget) => drops != oldWidget.drops;
}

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
/// With [afterwards] the desktop took its time: the person may be elsewhere by
/// now, and is not moved.
void addSelection(
  Store store,
  String chat,
  List<Object?> selection, {
  bool afterwards = false,
}) {
  final s = store.state;
  if (!afterwards && !s.canCompose(chat)) return;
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
      (!s.canAttachIn(chat)
          ? 'Files cannot be shared in this conversation.'
          // That core has files reviewed in a dialog first.
          : s.core.fileUses == null && !s.canCompose(chat)
          ? 'Nothing was taken, because something else was opened. Try again.'
          : null);
  if (refused != null) {
    return store.dispatch(FilesRefused(chat, refused, afterwards: afterwards));
  }
  store.dispatch(
    !loose
        ? AttachFile(chat, paths: paths, afterwards: afterwards)
        : AttachLoose(
            chat,
            [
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
            ],
            nowMs: store.wallClock(),
            afterwards: afterwards,
          ),
  );
}

/// For what belongs to no chat. It lies over the message field for a while.
void _say(ScaffoldMessengerState messenger, String text) {
  // The whole window may have been replaced while the desktop was asked.
  if (!messenger.mounted) return;
  messenger
    ..clearSnackBars()
    ..showSnackBar(SnackBar(content: Text(text)));
}

/// What the desktop dropped on [chat], or beside every open one; see
/// [addSelection]. A GTK desktop gives its list of addresses as text.
void dropped(BuildContext context, Store store, String? chat, Object? data) {
  final selection = data is String ? desktopSelection(data) : data;
  if (chat == null) {
    _say(
      ScaffoldMessenger.of(context),
      'Files and pictures can be dropped on an open chat.',
    );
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

const _cannotTake =
    'Nothing was taken: that conversation cannot take it any more.';

/// Notes for which message of [chat] the desktop is asked, or with [any] only
/// for which chat. The answer tells whether that one can still take something.
/// If not, it tells the person too.
bool Function() _asking(
  BuildContext context,
  Store store,
  String chat, {
  bool any = false,
}) {
  final messenger = ScaffoldMessenger.of(context);
  final identity = store.state.core.identity;
  // An edit in the field is a message too, and once it is being saved nothing
  // can be added to it.
  (int, String?, int?) inField() {
    final conv = store.state.conv(chat);
    return (conv.message, conv.editing?.msg, conv.editing?.sent);
  }

  final message = inField();
  return () {
    final s = store.state;
    if (s.core.identity != identity ||
        s.chat(chat) == null ||
        s.coreStopped != null) {
      _say(messenger, _cannotTake);
      return false;
    }
    if (any || inField() == message) return true;
    store.dispatch(
      FilesRefused(
        chat,
        'Nothing was taken, because the message changed meanwhile. Try again.',
        afterwards: true,
      ),
    );
    return false;
  };
}

const stillChoosing = 'Choose in the window that is already open, or close it.';

/// Whether a dialog of the system is open already. Then this says so.
bool _choosing(BuildContext context, UiState state) {
  if (state.choosing) _say(ScaffoldMessenger.of(context), stillChoosing);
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

Future<List<String>?> chooseSubtitles(BuildContext context, Store store) async {
  if (_choosing(context, store.state)) return null;
  return _whileChoosing(store.dispatch, () async {
    if (!onDesktop || usesGtk) {
      return desktopPaths.invokeListMethod<String>('openSubtitles');
    }
    final files = await FileSelectorPlatform.instance.openFiles();
    return [for (final file in files) file.path];
  });
}

Future<void> chooseFiles(BuildContext context, Store store, String chat) async {
  if (!store.state.canCompose(chat) || !store.state.canAttachIn(chat)) return;
  if (_choosing(context, store.state)) return;
  store.dispatch(FocusItem(chat));
  if (store.state.conv(chat).editing != null || store.state.offerWaits(chat)) {
    // Refused before the person has looked for a file, or shown with the
    // files that are left.
    return store.dispatch(AttachFile(chat));
  }
  final takes = _asking(context, store, chat);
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
    return store.dispatch(AttachFile(chat));
  } on PlatformException {
    paths = [];
  }
  if (takes()) addSelection(store, chat, paths, afterwards: true);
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
  final takes = _asking(context, store, chat, any: true);
  final messenger = ScaffoldMessenger.of(context);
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
  if (!takes()) return;
  if (s.activeChat != chat || !s.canCompose(chat)) {
    return _say(
      messenger,
      'No folder was taken, because something else was opened.',
    );
  }
  if (!s.hasFolders(chat)) return _say(messenger, _cannotTake);
  store.dispatch(ShowFolders.header(chat, choose: true));
  if (path == null) return;
  if (store.state.dialog case FolderDialog(panel: FolderPanel.choose)) {
    store.dispatch(FolderPath(path));
    if (store.state.dialog case final FolderDialog dialog) {
      store.dispatch(FolderAct(dialog, s.core.folders!, FolderChoose(path)));
    }
  }
}

/// Pastes into the message field of [chat]. It belongs to the message in which
/// it began, wherever the keyboard is once the desktop has answered.
Future<void> pasteInComposer(
  Store store,
  String chat,
  FocusNode focus, {
  SelectionChangedCause cause = SelectionChangedCause.keyboard,
  Offset? primaryAt,
}) async {
  EditableTextState? field() =>
      focus.hasPrimaryFocus &&
          store.state.activeChat == chat &&
          store.state.canCompose(chat)
      ? focus.context?.findAncestorStateOfType<EditableTextState>()
      : null;
  final editor = field();
  if (editor == null) return;
  final before = editor.textEditingValue;
  var range = before.selection;
  if (!range.isValid) return;
  final takes = _asking(editor.context, store, chat);
  if (cause == SelectionChangedCause.toolbar) editor.hideToolbar();
  if (primaryAt != null) {
    if (!usesGtk || before.isComposingRangeValid) return;
    range = TextSelection.fromPosition(
      editor.renderEditable.getPositionForPoint(primaryAt),
    );
  }
  final found = primaryAt == null
      ? await _onClipboard()
      : await _clipboard('getPrimary');
  // With nothing marked a middle click does nothing, as everywhere.
  if (found == null && primaryAt != null) return;
  if (!takes()) return;
  final problem = switch (found) {
    null => 'There is nothing to paste.',
    _ClipboardProblem.busy => 'The clipboard is busy. Try again.',
    _ClipboardProblem.unreadable => 'The clipboard cannot be read.',
    _ => null,
  };
  if (problem != null) {
    store.dispatch(FilesRefused(chat, problem, afterwards: true));
  } else if (found is List<Object?>) {
    addSelection(store, chat, found, afterwards: true);
  } else if (found is String) {
    if (field() case final editor?) {
      editor.userUpdateTextEditingValue(
        _pasted(editor.textEditingValue, before.text, range, found),
        cause,
      );
    } else {
      final conv = store.state.conv(chat);
      final now = TextEditingValue(
        text: conv.box.text,
        selection: TextSelection(
          baseOffset: conv.box.base,
          extentOffset: conv.box.extent,
        ),
      );
      final next = _pasted(now, before.text, range, found);
      final TextSelection(:baseOffset, :extentOffset) = next.selection;
      store.dispatch(
        DraftChanged(
          chat,
          next.text,
          baseOffset,
          extentOffset,
          edit: conv.editing?.msg,
        ),
      );
    }
  }
}

/// [now] with [text] where [range] was in [before]. What was typed there since
/// then stays behind it.
TextEditingValue _pasted(
  TextEditingValue now,
  String before,
  TextSelection range,
  String text,
) {
  // Whatever was changed is taken as one piece between two that are the same.
  // Neither of them ends between the halves of a character.
  final current = now.text;
  final shorter = min(before.length, current.length);
  final grown = current.length - before.length;
  var front = 0, back = 0;
  while (front < shorter &&
      current.codeUnitAt(front) == before.codeUnitAt(front)) {
    front++;
  }
  if (front > 0 && before.codeUnitAt(front - 1) & 0xFC00 == 0xD800) front--;
  while (back < shorter - front &&
      current.codeUnitAt(current.length - back - 1) ==
          before.codeUnitAt(before.length - back - 1)) {
    back++;
  }
  if (back > 0 && before.codeUnitAt(before.length - back) & 0xFC00 == 0xDC00) {
    back--;
  }
  int place(int at) => at <= front
      ? at
      : at > before.length - back
      ? at + grown
      : front;
  final start = place(range.start);
  var end = place(range.end);
  // What was marked is replaced only as it was, so nothing typed is lost.
  if (current.substring(start, end) != range.textInside(before)) end = start;
  int moved(int at) =>
      at < start ? at : max(at - (end - start), start) + text.length;
  final composing = now.composing;
  return TextEditingValue(
    text: current.replaceRange(start, end, text),
    selection: now.selection.copyWith(
      baseOffset: moved(now.selection.baseOffset),
      extentOffset: moved(now.selection.extentOffset),
    ),
    composing: composing.isValid && composing.start >= end
        ? TextRange(start: moved(composing.start), end: moved(composing.end))
        : TextRange.empty,
  );
}

/// First files, whose names may be there as text too; then text, which a table
/// brings along with a picture of itself; then a picture. Null if there is
/// none of them.
Future<Object?> _onClipboard() async {
  final files = await _clipboard('clipboardFiles');
  // The names of the files may also be there as text. Leave the draft alone.
  if (files == _ClipboardProblem.busy) return files;
  final selection = files is String ? desktopSelection(files) : files;
  if (selection is List<Object?>) return selection;
  try {
    final text = (await Clipboard.getData(Clipboard.kTextPlain))?.text;
    if (text != null && text.isNotEmpty) return text;
  } on PlatformException {
    return _ClipboardProblem.unreadable;
  }
  return await _clipboard('clipboardPicture') ?? selection;
}

enum _ClipboardProblem { busy, unreadable }

/// Null if the desktop has nothing of the kind, or no such question.
Future<Object?> _clipboard(String method) async {
  if (!onDesktop) return null;
  try {
    return await desktopPaths.invokeMethod<Object>(method);
  } on MissingPluginException {
    return null;
  } on PlatformException catch (error) {
    return error.code == 'clipboard_busy'
        ? _ClipboardProblem.busy
        : _ClipboardProblem.unreadable;
  }
}
