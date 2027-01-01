/// The app's window state as a pure state machine.
///
/// [step] takes a state and an event and returns the next state plus the
/// effects the shell must carry out.  Nothing here reads a clock, touches
/// a widget or talks to the core, so every interaction rule in the
/// interaction reference (W01, W05, W06, W08–W11, N01–N03 and the pane
/// navigation shortcuts) can be checked by property tests.
library;

import 'dart:convert';
import 'dart:math';
import 'dart:typed_data' show Uint8List;

import 'package:flutter/foundation.dart' show listEquals, mapEquals, setEquals;
import 'package:crypto/crypto.dart';

import '../core/devices.dart' show NetworkDevice;
import '../core/frb/api/extension_window.dart'
    show
        ExtensionChoicesDto,
        ExtensionCopyDto,
        ExtensionDamageDto,
        ExtensionRecordAccessDto,
        ExtensionNoticeDto,
        ExtensionSourcesDto,
        ExtensionSlotDto,
        ExtensionPhaseDto;
import '../core/frb/api/folders.dart';
import '../core/links.dart';
import '../core/markup.dart';
import '../core/outside.dart';
import '../core/protocol.dart';
import '../core/search.dart';
import '../core/setup.dart' show deviceManagementPage, validAccountName;
import '../core/shared_folders.dart';
import '../core/voice.dart';
import 'appearance_file.dart';
import 'calendar_time.dart';
import 'commands.dart';
import 'desktop_media.dart';
import 'file_card.dart';
import 'general_watch.dart';
import 'path.dart';
import 'subtitle_choices.dart';
import 'theme_file.dart';

part 'block_model.dart';
part 'appearance_model.dart';
part 'calendar_model.dart';
part 'catalog_model.dart';
part 'channel_model.dart';
part 'command_model.dart';
part 'command_cards.dart';
part 'composer_model.dart';
part 'layout_model.dart';
part 'shared_layout.dart';
part 'saved_window.dart';
part 'courier_model.dart';
part 'directory_model.dart';
part 'chat_list_model.dart';
part 'discord_model.dart';
part 'download_model.dart';
part 'extension_model.dart';
part 'files_model.dart';
part 'folder_model.dart';
part 'library_model.dart';
part 'mentions_model.dart';
part 'poll_model.dart';
part 'post_model.dart';
part 'search_model.dart';
part 'voice_model.dart';

const networkTextLimit = 16384;
const networkTextLimitLabel = '16,384 UTF-8 bytes';
const networkTextTooLong = 'Message not sent. Limit: $networkTextLimitLabel.';

/// Numbers kept free after the direct messages for rooms (N01).
const int roomSlots = 2;

/// The most items one column holds, one above the other (N02).
const int maxStack = 3;

/// The fewest lines of log each item of a stack keeps (N02).
const int minItemLines = 6;

/// The lines of a column that each further item takes from the log for
/// its own header, divider and log padding. The input is shared.
const int itemChromeLines = 3;

typedef ChannelScope = HistoryIdentity;

enum ChannelOption { dim }

enum LineChoice { straightEdge, hyphens }

/// An actual desktop assignment is saved only after a successful hold test.
typedef TalkChoice = ({int key, String? trigger});

const initialTalkChoice = (key: 9, trigger: null);

// Shift+F10 opens the menu at a channel. F1 is reserved for help.
bool availableTalkKey(int key) => key >= 2 && key <= 24 && key != 10;

/// Personal presentation only. Keep choices for temporarily absent channels.
class ChannelPreferences {
  const ChannelPreferences({
    this.window,
    this.theme,
    this.unknownTheme,
    this.dimmed = const {},
    this.order = const [],
    this.pinned = const [],
    this.quietDays = firstQuietDays,
    this.lastChat,
    this.variableWidth = true,
    this.lines = const {},
    this.externalMedia = true,
    this.filmVolume = 100,
    this.filmSound,
    this.filmSubtitles = const SubtitleChoices(),
    this.messageSound = true,
    this.messageText = true,
    this.hideNotificationOffer = false,
    this.admin = false,
    this.effectsOff = VoiceEffect.offAtFirst,
    this.speechMark,
    this.talk = initialTalkChoice,
  });
  final Set<String> dimmed;

  /// The channels as the person arranged them. New ones come after these.
  final List<String> order;
  final List<String> pinned;
  final int quietDays;
  final SavedWindow? window;
  final SharedTheme? theme;
  // Preserve an unreadable value verbatim, including on Undo.
  final String? unknownTheme;
  bool get unreadableTheme => unknownTheme != null;
  final String? lastChat;
  final bool variableWidth;

  /// An absent choice follows the theme, independently of the other one.
  final Map<LineChoice, bool> lines;
  final bool externalMedia;

  /// A sound with a notification, and the words of the message in it.
  final bool messageSound;
  final bool messageText;
  final bool hideNotificationOffer;

  /// The person was an admin here, and has not yet closed the sentence that
  /// this is over.
  final bool admin;

  /// The switches of voice that are off.
  final Set<VoiceEffect> effectsOff;

  NoiseChoice get noise {
    if (effectsOff.contains(VoiceEffect.noise)) return NoiseChoice.none;
    if (effectsOff.contains(VoiceEffect.strong)) return NoiseChoice.simple;
    return NoiseChoice.strong;
  }

  /// How sure it must be that I speak before my microphone sends, 0 to 100.
  /// Null: automatic.
  final int? speechMark;
  final TalkChoice talk;

  /// Of the films that I watch, from 1 to 100.
  final int filmVolume;
  final String? filmSound;
  final SubtitleChoices filmSubtitles;

  ChannelPreferences copyWith({
    (SavedWindow?,)? window,
    (SharedTheme?, String?)? theme,
    Set<String>? dimmed,
    List<String>? order,
    List<String>? pinned,
    int? quietDays,
    String? lastChat,
    bool? variableWidth,
    Map<LineChoice, bool>? lines,
    bool? externalMedia,
    int? filmVolume,
    String? filmSound,
    SubtitleChoices? filmSubtitles,
    bool? messageSound,
    bool? messageText,
    bool? hideNotificationOffer,
    bool? admin,
    Set<VoiceEffect>? effectsOff,
    (int?,)? speechMark,
    TalkChoice? talk,
  }) => ChannelPreferences(
    window: window == null ? this.window : window.$1,
    theme: theme == null ? this.theme : theme.$1,
    unknownTheme: theme == null ? unknownTheme : theme.$2,
    dimmed: dimmed ?? this.dimmed,
    order: order ?? this.order,
    pinned: pinned ?? this.pinned,
    quietDays: quietDays ?? this.quietDays,
    lastChat: lastChat ?? this.lastChat,
    variableWidth: variableWidth ?? this.variableWidth,
    lines: lines ?? this.lines,
    externalMedia: externalMedia ?? this.externalMedia,
    filmVolume: filmVolume ?? this.filmVolume,
    filmSound: filmSound ?? this.filmSound,
    filmSubtitles: filmSubtitles ?? this.filmSubtitles,
    messageSound: messageSound ?? this.messageSound,
    messageText: messageText ?? this.messageText,
    hideNotificationOffer: hideNotificationOffer ?? this.hideNotificationOffer,
    admin: admin ?? this.admin,
    effectsOff: effectsOff ?? this.effectsOff,
    speechMark: speechMark == null ? this.speechMark : speechMark.$1,
    talk: talk ?? this.talk,
  );

  ChannelPreferences withLines(Map<LineChoice, bool?> changes) =>
      changes.isEmpty
      ? this
      : copyWith(
          lines: {
            for (final choice in LineChoice.values)
              choice: ?(changes.containsKey(choice)
                  ? changes[choice]
                  : lines[choice]),
          },
        );

  ChannelPreferences switched(Map<VoiceEffect, bool> to) => copyWith(
    effectsOff: {
      for (final effect in VoiceEffect.values)
        if (!(to[effect] ?? !effectsOff.contains(effect))) effect,
    },
  );

  bool enabled(String id, ChannelOption option) => switch (option) {
    ChannelOption.dim => dimmed.contains(id),
  };

  ChannelPreferences toggle(String id, ChannelOption option, {bool? target}) {
    if (target != null && enabled(id, option) == target) return this;
    Set<String> flip(Set<String> ids) => Set.unmodifiable(
      ids.contains(id) ? ({...ids}..remove(id)) : {...ids, id},
    );
    return switch (option) {
      ChannelOption.dim => copyWith(dimmed: flip(dimmed)),
    };
  }

  Map<String, Object?> toJson() => {
    'dimmed': dimmed.toList(),
    if (order.isNotEmpty) 'channelOrder': order,
    if (pinned.isNotEmpty) 'pinnedChannels': pinned,
    if (quietDays != firstQuietDays) 'quietDays': quietDays,
    'window': ?window?.json,
    'windowFolds': ?window?.folds,
    if (theme case final kept?) 'theme': base64Encode(kept.file.bytes),
    'lastChat': ?lastChat,
    // Existing sidecars without this key represent monospace.
    if (variableWidth) 'variableWidth': true,
    for (final choice in lines.entries) choice.key.name: choice.value,
    if (!externalMedia) 'externalMedia': false,
    if (filmVolume != 100) 'filmVolume': filmVolume,
    'filmSound': ?filmSound,
    if (!filmSubtitles.isEmpty) 'filmSubtitles': filmSubtitles.toJson(),
    if (!messageSound) 'messageSound': false,
    if (!messageText) 'messageText': false,
    if (hideNotificationOffer) 'hideNotificationOffer': true,
    if (admin) 'admin': true,
    for (final effect in VoiceEffect.values)
      if (effectsOff.contains(effect) !=
          VoiceEffect.offAtFirst.contains(effect))
        effect.key: !effectsOff.contains(effect),
    'speechMark': ?speechMark,
    if (talk != initialTalkChoice)
      'talk': {'key': talk.key, 'trigger': ?talk.trigger},
  };
}

/// A file that is being copied for the next message of [chat]: a path, or the
/// name of what is no file.
typedef AddingFile = ({String chat, String path});

/// Something from the clipboard or another window that is no file: its name,
/// which may be empty, and its bytes, or why there are none.
typedef LooseFile = ({String name, Uint8List? bytes, String? problem});

/// A file of a message: its chat, its message and its place there.
typedef FilePlace = (String, String?, int);
FilePlace _filePlace(Row row, int part) => (row.chat, row.eventId, part);

/// A picture up to here is fetched without a click (doc/design/files.md 7).
const int unaskedBytes = 20 * 1000 * 1000;

sealed class Dialog {
  bool get fromSettings => false;
  const Dialog();

  /// The form of this dialog, if something can be entered that only it has.
  /// Whatever takes it away unasked sets it aside, see [_toChats]. The same
  /// form shows it again when it is opened.
  Object? get form => null;

  /// Whether something was entered.
  bool holds(UiState s) => false;

  /// What to show when this form is opened and [kept] was set aside.
  Dialog _with(Dialog kept) => kept;
  Map<String, Object?> toJson();
}

class SettingsDialog extends Dialog {
  const SettingsDialog();
  @override
  Map<String, Object?> toJson() => {'dialog': 'settings'};
}

/// Asks for another folder for a file that could not be saved.
class SaveElsewhereDialog extends Dialog {
  const SaveElsewhereDialog(this.use, {this.path = ''});
  @override
  Object get form => (SaveElsewhereDialog, use.chat, use.item, use.part);
  @override
  bool holds(UiState s) => path.isNotEmpty;

  /// The folder typed before, for the file as it is now.
  @override
  Dialog _with(Dialog kept) => kept is SaveElsewhereDialog
      ? SaveElsewhereDialog(use, path: kept.path)
      : kept;
  final FileUse use;
  final String path;
  @override
  Map<String, Object?> toJson() => {
    'dialog': 'save-elsewhere',
    'chat': use.chat,
    'item': use.item,
    'part': use.part,
    'path': path,
  };
}

class OverviewDialog extends Dialog {
  const OverviewDialog();
  @override
  Map<String, Object?> toJson() => {'dialog': 'overview'};
}

class NewChannelDialog extends Dialog {
  const NewChannelDialog();
  @override
  Map<String, Object?> toJson() => {'dialog': 'new-channel'};
}

// For local typing, handle full-width ASCII and invisible characters.
// The driver supplies the full NFKC comparison key for published names;
// locally typed combining marks aren't recomposed.
final _ignorable = RegExp(r'\p{Default_Ignorable_Code_Point}', unicode: true);

String foldName(String text) => String.fromCharCodes(
  text.runes.map(
    (c) => switch (c) {
      >= 0xff01 && <= 0xff5e => c - 0xfee0,
      0x3000 => 0x20,
      _ => c,
    },
  ),
).toLowerCase().replaceAll(_ignorable, '');

/// Why this cannot be sent as the name of a channel, or null. Whether the name
/// is good, the core says.
String? channelNameError(String name) => name.trim().isEmpty
    ? 'Enter a channel name.'
    : wellFormed(name) != name
    ? 'This name has a damaged character. Type it again.'
    : null;

/// The dialog can close and reopen independently of a signed creation.
/// Keep the retry ID until the core confirms, or refuses it because it has
/// already made a channel. A lost answer then cannot leave two channels.
sealed class ChannelCreation {
  const ChannelCreation(this.name);
  final String name;
  String? get id;
  int? get sent => null;
  String? get error => null;

  Map<String, Object?> toJson() => {
    'name': name,
    'id': ?id,
    'sent': ?sent,
    'error': ?error,
  };
}

final class _Naming extends ChannelCreation {
  const _Naming([super.name = '', this.id]);
  @override
  final String? id;
}

final class _Creating extends ChannelCreation {
  const _Creating(super.name, this.id, this.sent);
  @override
  final String id;
  @override
  final int sent;
}

final class _CreationRefused extends ChannelCreation {
  const _CreationRefused(super.name, this.error, [this.id]);
  @override
  final String error;
  @override
  final String? id;
}

enum _Problem { command, unprompted, rename, creation }

class DraftsDialog extends Dialog {
  const DraftsDialog();
  @override
  Map<String, Object?> toJson() => {'dialog': 'note-drafts'};
}

class NetworkSetupDialog extends Dialog {
  const NetworkSetupDialog({required this.alerts, this.fromSettings = false});
  @override
  final bool fromSettings;
  final bool alerts;
  @override
  Map<String, Object?> toJson() => {
    'dialog': alerts ? 'replacement' : 'network-setup',
  };
}

/// Keep the message the person opened even if a later reply clears it.
class StatusDialog extends Dialog {
  const StatusDialog(
    this.message, {
    this.commandHelp = false,
    this.showChatKeys = false,
  });
  final String message;
  final bool commandHelp;
  final bool showChatKeys;
  @override
  Map<String, Object?> toJson() => {
    'dialog': 'status',
    'message': message,
    if (commandHelp) 'commandHelp': true,
    if (showChatKeys) 'showChatKeys': true,
  };
}

enum PickerFilter { all, people, channels, messages, files }

class PickerDialog extends Dialog {
  const PickerDialog({
    this.query = '',
    this.beside = false,
    this.target,
    this.filter = PickerFilter.all,
    this.chat,
  });
  final PickerFilter filter;

  /// Only the messages of this chat are searched.
  final String? chat;
  final String query;
  final bool beside;
  final String? target;
  @override
  Map<String, Object?> toJson() => {
    'dialog': 'picker',
    if (filter != PickerFilter.all) 'filter': filter.name,
    'query': query,
    'beside': beside,
    'target': ?target,
    'chat': ?chat,
  };
}

/// A picture of a message, large.
class PictureDialog extends Dialog {
  const PictureDialog(this.chat, this.item, this.part);
  final String chat;
  final String item;
  final int part;
  @override
  Map<String, Object?> toJson() => {
    'dialog': 'picture',
    'chat': chat,
    'item': item,
    'part': part,
  };
}

class LinkDialog extends Dialog {
  const LinkDialog(this.url);
  final String url;
  @override
  Map<String, Object?> toJson() => {'dialog': 'link', 'url': url};
}

/// The account screen; what it shows is `account.dart`'s to say.
class AccountDialog extends Dialog {
  const AccountDialog();
  @override
  Map<String, Object?> toJson() => {'dialog': 'account'};
}

class CalendarDialog extends Dialog {
  const CalendarDialog(this.chat);
  final String chat;

  @override
  Map<String, Object?> toJson() => {'dialog': 'calendar', 'chat': chat};
}

/// The notes of a chat. What it shows is `note_desk.dart`'s to say.
class NotesDialog extends Dialog {
  const NotesDialog(this.chat);
  final String chat;

  @override
  Map<String, Object?> toJson() => {'dialog': 'notes', 'chat': chat};
}

enum CalendarStatus { saving, refreshing, done }

/// One write per occurrence, even if the dialog closes before its answer.
class CalendarRequest {
  const CalendarRequest(
    this.action,
    this.seq, {
    this.error,
    this.draft,
    this.status = CalendarStatus.saving,
  });
  final CalendarAction action;
  final int seq;
  final String? error;
  final String? draft;
  final CalendarStatus status;
  bool get done => status == CalendarStatus.done;
  bool get refreshing => status == CalendarStatus.refreshing;
  bool get unresolved => !done || error == 'unconfirmed' || error == 'reopen';
  bool get retain => unresolved || error == 'stale_revision';
  CalendarRequestKey get key =>
      action.before?.requestKey ?? (action.chat, null, action.id);

  Map<String, Object?> toJson() => {
    'action': action.toJson(),
    'seq': seq,
    'error': ?error,
    'draft': ?draft,
    'status': status.name,
  };
}

/// The files shared in [chat] (W02, "Shared > Files").
class FilesDialog extends Dialog {
  const FilesDialog(this.chat, {this.first});
  final String chat;
  final FileKey? first;
  @override
  Map<String, Object?> toJson() => {
    'dialog': 'files',
    'chat': chat,
    if (first case final f?) 'first': [f.chat, f.sender, f.id],
  };
}

/// Says that a simulated core has no file to open or save: [op] is the
/// `open` or `export` that it accepted for [filename].
class FileDemoDialog extends Dialog {
  const FileDemoDialog(this.filename, this.op);
  final String filename;
  final String op;
  @override
  Map<String, Object?> toJson() => {
    'dialog': 'file-demo',
    'filename': filename,
    'op': op,
  };
}

/// Asks where on this device a copy of [file] is to be saved, and with
/// [open] is to be opened once it is.  A received name is never used
/// as a path.  The path is the person's own and is kept here alone, as
/// an offer's is ([FileOfferDialog]): once it is sent, [sent] is the
/// `seq` of the `export` and the path cannot be changed until the core
/// has answered.  A copy saved closes the dialog, and is opened from
/// the path the dialog still has; a refusal, [refused], is said over
/// the path as typed.  Closed before the answer, the dialog takes the
/// path with it: the copy is saved all the same and is not opened. Nor is it
/// if the form was set aside.
class FileExportDialog extends Dialog {
  const FileExportDialog(
    this.file, {
    this.folderRevision,
    this.path = '',
    this.open = false,
    this.sent,
    this.refused,
  });
  @override
  Object get form => (FileExportDialog, file, open);
  @override
  bool holds(UiState s) => path.isNotEmpty;

  /// The place typed before, for the file as it is now.
  @override
  Dialog _with(Dialog kept) => switch (kept) {
    FileExportDialog(sent: null, :final path, :final refused) =>
      FileExportDialog(
        file,
        folderRevision: folderRevision,
        path: path,
        open: open,
        refused: refused,
      ),
    _ => kept,
  };
  final FileKey file;
  final String? folderRevision;
  final String path;
  final bool open;
  final int? sent;
  final String? refused;
  @override
  Map<String, Object?> toJson() => {
    'dialog': 'file-export',
    'file': [file.chat, file.sender, file.id],
    'path': path,
    'open': open,
    'sent': ?sent,
    'refused': ?refused,
  };
}

/// Asks for the full path of a file on this device that is to be
/// offered in [chat].  The path is the person's own and is kept here
/// alone, for as long as the dialog is open or set aside: once it is sent,
/// [sent] is its `seq` and the path cannot be changed until the core
/// has answered; an answer that refuses it leaves the path as typed
/// with the refusal, [refused], in words. For a desktop selection the
/// dialog alone also owns the queue, starting with the current file.
class FileOfferDialog extends Dialog {
  const FileOfferDialog(this.chat, {String path = '', this.sent, this.refused})
    : _typed = path,
      selection = null;
  FileOfferDialog._files(
    this.chat,
    List<String> paths, {
    this.sent,
    this.refused,
  }) : _typed = '',
       selection = List.unmodifiable(paths);
  @override
  Object get form => (FileOfferDialog, chat);
  @override
  bool holds(UiState s) => path.isNotEmpty;

  /// The files chosen now join those that were left. Nothing joins a queue
  /// that goes on, as there would be no go-ahead for it.
  @override
  Dialog _with(Dialog kept) => switch ((selection, kept)) {
    (final now?, FileOfferDialog(sent: null, selection: final before?)) =>
      FileOfferDialog._files(chat, {...before, ...now}.toList()),
    (final now?, FileOfferDialog(sent: null, :final path)) =>
      FileOfferDialog._files(
        chat,
        {if (pathProblem(path) == null) path, ...now}.toList(),
      ),
    (_?, FileOfferDialog(:final sent?, :final path, selection: final before)) =>
      FileOfferDialog._files(
        chat,
        before ?? [path],
        sent: sent,
        refused:
            'The new files were not added. '
            'Share them when these are done.',
      ),
    _ => kept,
  };
  final String chat;
  final String _typed;
  final List<String>? selection;
  String get path => selection?.first ?? _typed;
  final int? sent;
  final String? refused;

  FileOfferDialog _update({int? sent, String? refused}) => switch (selection) {
    null => FileOfferDialog(chat, path: path, sent: sent, refused: refused),
    final paths => FileOfferDialog._files(
      chat,
      paths,
      sent: sent,
      refused: refused,
    ),
  };

  @override
  Map<String, Object?> toJson() => {
    'dialog': 'file-offer',
    'chat': chat,
    'path': path,
    'selection': ?selection,
    'sent': ?sent,
    'refused': ?refused,
  };
}

/// Asks whether to watch [file] together, once it has been opened and
/// measured on this device (`player.dart` has what is shown).
class WatchHostDialog extends Dialog {
  const WatchHostDialog(this.file, {this.back});
  final FileKey file;
  final FilesDialog? back;
  @override
  Map<String, Object?> toJson() => {
    'dialog': 'watch-host',
    'file': [file.chat, file.sender, file.id],
    'back': ?back?.toJson(),
  };
}

/// What singles a file out: the key of its card.
typedef FileKey = ({String chat, String sender, String id});

/// A file action the core has not answered yet: which card and which
/// control, and never a path.
typedef FileAsked = ({FileKey file, String op});

/// A submission whose row the core has not shown yet.  The draft stays
/// here, exactly as typed, so it can go back into the composer if the
/// core refuses it or stops.
class PendingSubmit {
  const PendingSubmit(
    this.chat,
    this.id,
    this.copy, {
    required this.retry,
    this.files = const [],
  });
  final String chat;
  final String id;
  final DraftCopy copy;

  /// They belong to this message, unless it comes back.
  final List<SentFile> files;
  final bool retry;
  String get draft => copy.draft.text;
  String? get quote => copy.draft.quote;

  Map<String, Object?> toJson() => {
    'chat': chat,
    'id': id,
    'draft': draft,
    'quote': quote,
  };
}

/// A file of a message that has been sent: its number, or the `seq` of the
/// request that chose it if it was still being read then.
typedef SentFile = ({String name, int? number, int? asked});

/// A message that has not gone yet. [reading] is the first of its files that
/// is not read to the end, and how much of it is, once that is known.
typedef NotGone = ({
  String id,
  String words,
  List<String> files,
  ({String name, int? percent, bool mayHavePlace})? reading,
});

const _wasReading = 'This file was still being read.';

/// A reaction change the core has not answered yet.
class PendingReact {
  const PendingReact(this.chat, this.msg, this.emoji, this.want);
  final String chat;
  final String msg;
  final String emoji;
  final bool want;

  Map<String, Object?> toJson() => {
    'chat': chat,
    'msg': msg,
    'emoji': emoji,
    'want': want,
  };
}

/// A text of the person, and where it was going.
typedef Unsent = ({String title, String text});

/// The page of the film.
const filmPane = 'film';

class UiState {
  UiState({required this.clientId, this.matchWindow = referenceMatches});

  final MatchWindow matchWindow;

  /// Prefix that makes this session's message and operation ids unique.
  final String clientId;
  int nextId = 1;
  // A restarted window may use the same prefix. Never allocate an old
  // submission ID for fresh typing, even after the copy has been edited.
  Set<String> recoveredPostIds = const {};

  /// Changed texts from before a restart whose message is not here yet.
  final Map<EditKey, EditDraft> edits = {};
  int nextSeq = 1;

  /// The chats that the core was last told somebody can see.
  Set<String> _looking = const {};

  /// The messages being edited there, by chat.
  Map<String, String> _editing = const {};

  /// The latest snapshot from the core.
  Snapshot core = Snapshot.empty;

  /// Whether any snapshot has arrived.  Rows in the first one are history.
  bool baseline = false;

  /// A GIF chosen before this changed is not put in any more, even if
  /// pictures from outside are allowed again.
  int previewEpoch = 0;

  /// The core's last refusal, shown until the next accepted command.
  ({String text, _Problem source})? _refusal;
  String? get lastError => _refusal?.text;
  set lastError(String? message) {
    _refusal = message == null
        ? null
        : (text: message, source: _Problem.command);
  }

  void _problem(String text, _Problem source) =>
      _refusal = (text: text, source: source);

  /// Whether [lastError] came unprompted, as a failure to save does,
  /// and not as the answer to a command.
  bool get errorUnprompted => _refusal?.source == _Problem.unprompted;

  /// Why the core is no longer running, or null while it is.  Nothing
  /// can be sent once it has stopped; drafts stay as they are.
  String? coreStopped;

  final Map<String, Conv> convs = {};
  final Map<String, int> numbers = {};
  List<String> _firstSeen = const [];
  ChannelPreferences channelPrefs = const ChannelPreferences();
  String? channelError;
  ChannelScope get channelScope => core.identity;

  /// Whether the roster names whoever has this device an admin. Null while
  /// the device is not in it.
  bool? get isAdmin => core.devices
      .where((d) => d.id == core.localEndpoint && d.active)
      .firstOrNull
      ?.admin;

  /// What this person is beside a member.
  String? roleOf(String account) {
    final person = core.devices.where((d) => d.member == account && d.here);
    return switch (person.firstOrNull) {
      NetworkDevice(founder: true) => 'Made this network',
      NetworkDevice(admin: true) => 'Admin',
      _ => null,
    };
  }

  /// They were one, and have to know that it is over.
  bool get noLongerAdmin => channelPrefs.admin && isAdmin == false;

  /// The rows of the window, top to bottom.  The last one is empty and
  /// waits for a column; no other one is.
  List<Space> spaces = [Space()];
  _PreviousLayout? _previousLayout;
  LayoutTrial? trial;
  ThemeTrial? themeTrial;
  String? _themePath;
  _PreviousTheme? _previousTheme;

  /// The name of the film that I watch.
  String? film;

  /// The shared folders on the screen.
  FilesUi files = const FilesUi();
  ({Set<String> waiting, String? keepFocus})? _restoring;

  /// The position in [spaces] of the space on screen.  The active item,
  /// where typing goes, is its focused column's focused item.
  int space = 0;
  Dialog? dialog;
  ({int seq, CourierChange change})? _courierRequest;
  ({int seq, BlockReview review})? _blockRequest;
  bool get savingBlocks => _blockRequest != null;
  bool get savingCouriers => _courierRequest != null;
  bool get _needsDisclosure => core.useCouriers && !core.couriersDisclosed;
  String? courierError;
  final calendarRequests = <CalendarRequestKey, CalendarRequest>{};
  CalendarRequest? get calendarRequest => calendarRequests.values.lastOrNull;
  CalendarRequest? requestFor(CalendarRow row) =>
      calendarRequests[row.requestKey];
  CalendarAgenda? agenda;
  // Parked forms are never mutated. Resume a copy in a fresh dialog.
  final calendarDrafts = <String, CalendarAgenda>{};
  final dismissedEvents = <((String, String, String), int, String?)>{};

  bool hasCalendar(String chat) =>
      activeChat == chat &&
      listed(chat) &&
      coreStopped == null &&
      (core.networkId == null
          ? chat != safeChannel.id &&
                (core.calendar != null || core.calendarError != null)
          : chat == generalChannel.id && core.calendar != null);

  bool calendarCurrent(CalendarRow row) {
    if (core.networkId == null) {
      final endpoint = row.mine ? core.localEndpoint : core.remoteEndpoint;
      if (endpoint != null && endpoint != row.organizer) return false;
    } else if (row.scheduleId == null) {
      return false;
    }
    final request = requestFor(row);
    if (request == null) return true;
    if (request.unresolved) return false;
    final prior = request.action.before;
    return request.error != 'stale_revision' ||
        prior?.key != row.key ||
        prior?.revision != row.revision ||
        prior?.scheduleId != row.scheduleId;
  }

  bool canSchedule(CalendarDialog view, CalendarAction action) {
    final rows = core.calendar;
    if (core.textOnly ||
        core.networkReadOnly != null ||
        dialog != view ||
        view.chat != action.chat ||
        !hasCalendar(view.chat) ||
        rows == null ||
        !core.calendarUsable) {
      return false;
    }
    if (action.before case final row? when !calendarCurrent(row)) return false;
    if (action.before == null && _duplicateCreate(action)) return false;
    return action.allowed(rows);
  }

  bool _duplicateCreate(CalendarAction action) => calendarRequests.values.any(
    (r) =>
        r.unresolved &&
        r.action.chat == action.chat &&
        r.action.op == 'create' &&
        (r.action.id == action.id || r.action.details == action.details),
  );

  // Private to this pairing. Closing the catalog doesn't cancel a write
  // or discard a draft. No unreviewed text goes into diagnostics.
  final Map<String, CatalogEdit> catalogDrafts = {};

  /// The forms that were set aside, by [Dialog.form]. Those without one keep
  /// what is typed in this state from the start.
  final Map<Object, Dialog> aside = {};
  CatalogDialog? catalogWaiting;
  ({int seq, String chat})? catalogUnconfirmed;
  String? catalogNotice;
  int? folderSeq;
  String? folderError;
  FolderBatch? folderBatch;

  /// The digits typed since Alt+J, or null outside jump mode.
  String? jump;
  int jumpToken = 0;
  bool quietOpen = false;
  bool archivedOpen = false;

  /// When the channels were last sorted, and which of them are quiet since.
  CalendarMoment? _sortedAt;
  Map<String, bool> _quiet = const {};

  /// Whether the numbers stay with their chats from now on.
  bool _numbered = false;
  bool windowFocused = true;
  // Window memory only. A draft never restores a command recipient.
  List<CommandRecipient>? _recipients;
  List<CommandRecipient> _atSlash = const [];
  CommandRecipient? commandChoice;
  PrivateCard? privateCard;
  int commandEpoch = 0;
  bool windowHidden = false;

  /// The last message sound did not come out on this computer.
  bool silent = false;

  /// How many columns fit side by side.  A strip with more shows [fit]
  /// neighbours, scrolled no further than brings the focused column in.
  int fit = 2;

  /// The lines of log a column shows when it holds one item.
  int lines = 40;

  /// Whether the sidebar is open as a drawer over the chat.
  bool drawerOpen = false;

  /// Whether a dialog of the system for files or folders is open. There is
  /// one at a time, whether or not it keeps our window from being used.
  bool choosing = false;

  /// Commands awaiting their answer, by `seq`, oldest first.
  final Map<int, PendingSubmit> pending = {};
  final Map<int, PendingReact> reacting = {};

  /// Files that are still being read, for the next message or for one that has
  /// been sent.
  final Map<int, AddingFile> adding = {};

  /// Their place and camera data could not be removed. The person decides,
  /// and nothing is sent in this chat before.
  final Map<int, AddingFile> undecided = {};

  /// Why files were not taken, each with its name, until the next file or
  /// message of the chat. The answer for another file must not wipe it out.
  /// [unread]: the name of one that the last run had not read to its end.
  final List<({String chat, String text, String? unread})> notTaken = [];

  void _forgetRefusals(String chat) =>
      notTaken.removeWhere((file) => file.chat == chat);

  void _refuse(String chat, String name, String reason) => notTaken.add((
    chat: chat,
    text: '${isolated(name)}: $reason',
    unread: null,
  ));

  /// The files of [chat] that a start after this run has to name: they were
  /// chosen, and nothing waits for them on the disk.
  List<String> unreadFiles(String chat) => [
    for (final file in notTaken)
      if (file.chat == chat) ?file.unread,
    for (final file in adding.values)
      if (file.chat == chat) splitPath(file.path).$2,
  ];

  /// What [unreadFiles] was at the end of the last run.
  void sayUnread(String chat, List<String> names) => notTaken.addAll([
    for (final name in names)
      (
        chat: chat,
        text: '${isolated(name)}: $_wasReading Choose it again.',
        unread: name,
      ),
  ]);

  /// Waiting pictures that change places with their originals, or back.
  final Map<int, FileUse> exchanging = {};

  /// Waiting files that are being removed, by the `seq` of the request.
  final Map<int, FileUse> removing = {};

  /// The chats of files that are left out before they were read, by the `seq`
  /// of that request.
  final Map<int, String> leaving = {};

  /// Requests for these files, and those to take a message back. Nobody waits
  /// for their answers.
  final Set<int> leftOut = {};

  /// Pictures whose content was asked for in this run, and the requests that
  /// are not answered: true if no person asked.
  final Set<FilePlace> _shown = {};
  final Map<int, (FilePlace, bool)> _showing = {};

  /// Pictures that a person no longer waits for, although the core keeps their
  /// bytes and goes on by itself.
  final Set<FilePlace> _putAway = {};

  /// Content that claimed a shape and is no picture that we show.
  final Set<String> notPictures = {};

  /// By chat and message.
  final Map<EditKey, Voting> voting = {};
  // Only mounted transcript cards retain replies. The single disk worker
  // verifies them in turn; a long log must not become an image cache.
  final _images = <String, ({int seq, FileRow card, String? hex})>{};
  final _hiddenImages = <String>{};

  /// The spoilers that are open in this window, by where they begin in the
  /// text that they were opened in. Nothing saves or sends this.
  final _openSpoilers = <(String chat, String id), (String, Set<int>)>{};
  bool spoilerOpen(Row row, int start) =>
      switch (_openSpoilers[(row.chat, row.id)]) {
        (_, final open) => open.contains(start),
        null => false,
      };

  bool _spoilersStay((String, String) message, String text) =>
      isOpen(message.$1) &&
      !core.rows.any(
        (r) => r.chat == message.$1 && r.id == message.$2 && r.text != text,
      );
  final _copies = <FileKey, _Copy>{};
  final _folderCopies = <(String, String, FolderEntry), String>{};
  DownloadReceipt? completedDownload;
  DownloadQueue? downloads;
  String? downloadError;
  final Map<int, (String, String)> displaying = {};
  final Map<int, FileAsked> filing = {};

  // The core replaces just the Discord window. A request is outstanding
  // until its own receipt, even when unrelated snapshots arrive first.
  ({int seq, String chat, DiscordDirection direction})? discordRequest;
  final revealDiscord = <String, String>{};
  final _subscribing = <int>{};

  /// The chats whose rows the core was asked for. They stay open.
  final _askedRows = <String, ({String? at, int? limit})>{};

  bool isDiscord(String id) =>
      core.networkId != null && id.startsWith('#discord-');

  /// A chat that was made in the network, so any but General. The old core
  /// marks its ID, the new one has the ID alone, for private chats too.
  bool isNative(String id) =>
      core.networkId != null && (isNativeChannel(id) || isEndpointId(id));

  bool isDirect(String id) => core.networkId != null && isDirectChat(id);

  ChannelCreation creation = const _Naming();

  /// The private chat that the node was asked for. It opens if the person
  /// has not gone elsewhere since.
  ({int seq, String account, bool beside, String? from})? _startingChat;
  PendingRename? _renaming;
  List<RecalledCommand> _commands = const [];
  List<RecalledCommand> get commandHistory => _commands;
  // Until the first successful snapshot reply the capability is unknown.
  int? _commandRequest;
  bool? _saveCommands;
  final _savingCommands = <int>{};

  bool get canCreateChannel =>
      core.createsChannels &&
      coreStopped == null &&
      core.networkReadOnly == null;

  /// Null without voice. It outlives a stopped core: as long as voice goes
  /// on, the person must see the microphone and be able to leave.
  /// It has the volumes and places that I asked for last, also while the
  /// core has not told them yet.
  VoiceView? voice;
  VoiceView? _voiceTold;

  /// Last choice for this share, even between offers or without a tile.
  /// Only an explicit "No sound" carries over to a different window.
  ({String key, bool off})? pickedChoice;

  _Tuning _tuning = const _Tuning();
  String? voiceNotice;

  /// Voice cannot be read, and [voiceNotice] says so.
  bool voiceFailed = false;
  BigInt _noticed = BigInt.zero;

  /// What holds the microphone open until it is let go.
  ({Object by, HoldPress press})? _talking;
  Object? get talking => _talking?.by;
  int _binding = 0, _pressNumber = 0;
  int? _shortcut;
  bool _choosingTalk = false;
  bool get choosingTalk => _choosingTalk;
  bool get globalTalk => _shortcut != null;

  /// The worker can start capture before the next voice view arrives.
  BigInt _capturing = BigInt.zero;

  /// The latest opening that the core has told of.
  BigInt _micOpening = BigInt.zero;

  /// The devices whose sound arrives just now.
  Set<String> speaking = const {};

  /// Whether the sound worker of this join sees one. Null: it cannot tell.
  bool? _microphones;

  /// The one that I chose, while it is not connected.
  String? missingMicrophone;

  /// The system has no speaker that opens, and the call waits for one.
  bool waitsForSpeaker = false;

  /// Why the strong noise suppression of this join gave up. Null: it did not.
  NoiseGaveUp? noiseGaveUp;

  DiscordHistory? get discordHistory => _history(core, activeChat);

  DiscordHistory? _history(Snapshot snapshot, String? chat) {
    if (coreStopped != null || chat == null || !listed(chat)) return null;
    if (chat == generalChannel.id) return snapshot.discordHistory;
    final page = snapshot.discordChannels?[chat];
    return page != null && page.loaded
        ? (older: page.older, newer: page.newer)
        : null;
  }

  // Compare requested order, not acknowledgements: a fast focus switch
  // A → B → A can finish before the first answer arrives.
  List<String> get _discordPanes {
    final directory = core.discordChannels;
    if (directory == null || directory.isEmpty) return const [];
    return {
      if (directory.containsKey(activeChat)) activeChat!,
      for (final item in visibleItems)
        if (directory.containsKey(item.chat)) item.chat,
    }.take(32).toList();
  }

  /// The `seq` of each offer of a file the core has not answered yet,
  /// and nothing else of it: the path that was sent is nobody's to keep.
  final Set<int> offering = {};

  /// Receipts still due, including for a browser that has been closed.
  final Set<int> browsing = {};
  // Check the original push, before the UI consumes command errors and
  // replaces their snapshots with unprompted views.
  bool _cleanReviewPush = false;

  /// Requests to stop a file command that have no answer yet: by their
  /// own `seq`, the `seq` of the command each is to stop.
  final Map<int, int> stopping = {};

  /// The file whose post the log of its chat is to bring into view,
  /// until it has; [revealToken] tells one request from the next.
  FileKey? reveal;
  int revealToken = 0;
  ({String chat, String query, LogPosition? target})? finding;
  ({String chat, String query, List<Row> rows, List<Row> hits})? _findResult;

  /// What the open palette asks the core, and what came back.
  MessageSearch? search;
  int _searches = 0;
  int? unreadMentions;
  int? _counting, _readingMentions;
  bool mentionsColumn = false;
  MentionsDialog? _sideMentions;
  ({int revision, bool capped})? _counted;
  int _mentionCalls = 0;
  MentionReturn? mentionReturn;
  ({int seq, String? writer})? _writerSave;
  String? writerError;
  TitleEdit? title;

  /// The header of the active chat has a field with the keyboard.
  bool get typesInHeader => finding != null || title != null;

  /// Whether Escape ends something here. Else it closes a list that has opened
  /// by itself.
  bool get takesEscape {
    final conv = convs[activeChat];
    return jump != null ||
        dialog != null ||
        drawerOpen ||
        typesInHeader ||
        conv?.quote != null ||
        conv?.editing != null ||
        _filesEscape(activeChat) != null;
  }

  /// The form that waits for an answer, in front or set aside.
  D? _asked<D extends Dialog>(bool Function(D d) sent) =>
      [?dialog, ...aside.values].whereType<D>().where(sent).firstOrNull;

  /// Whether files to share in this chat were set aside.
  bool offerWaits(String chat) => aside.containsKey((FileOfferDialog, chat));

  /// Puts [next] in the place of [d], in front or set aside.
  void _change(Dialog d, Dialog? next) {
    if (dialog == d) {
      dialog = next;
    } else if (next == null) {
      aside.remove(d.form);
    } else {
      aside[d.form!] = next;
    }
  }

  UiState copy() {
    final n = UiState(clientId: clientId, matchWindow: matchWindow)
      ..nextId = nextId
      ..recoveredPostIds = recoveredPostIds
      ..edits.addAll(edits)
      ..nextSeq = nextSeq
      .._looking = _looking
      .._used = _used
      ..search = search
      .._searches = _searches
      ..unreadMentions = unreadMentions
      .._counting = _counting
      .._counted = _counted
      .._readingMentions = _readingMentions
      ..mentionsColumn = mentionsColumn
      .._sideMentions = _sideMentions
      .._mentionCalls = _mentionCalls
      ..mentionReturn = mentionReturn
      .._writerSave = _writerSave
      ..writerError = writerError
      .._editing = _editing
      ..core = core
      .._nameView = _nameView
      .._nameCodes = _nameCodes
      .._accountEndpoints = _accountEndpoints
      ..channelPrefs = channelPrefs
      ..channelError = channelError
      .._cleanReviewPush = _cleanReviewPush
      ..previewEpoch = previewEpoch
      ..baseline = baseline
      .._refusal = _refusal
      ..coreStopped = coreStopped
      ..spaces = [for (final sp in spaces) sp.copy()]
      .._previousLayout = _previousLayout
      ..trial = trial
      ..themeTrial = themeTrial
      .._themePath = _themePath
      .._previousTheme = _previousTheme
      ..film = film
      ..files = files
      .._restoring = _restoring
      ..space = space
      ..dialog = dialog
      .._courierRequest = _courierRequest
      .._blockRequest = _blockRequest
      ..voice = voice
      .._voiceTold = _voiceTold
      ..pickedChoice = pickedChoice
      .._tuning = _tuning
      ..voiceNotice = voiceNotice
      ..voiceFailed = voiceFailed
      .._noticed = _noticed
      .._talking = _talking
      .._binding = _binding
      .._pressNumber = _pressNumber
      .._shortcut = _shortcut
      .._choosingTalk = _choosingTalk
      .._capturing = _capturing
      .._micOpening = _micOpening
      .._microphones = _microphones
      ..missingMicrophone = missingMicrophone
      ..waitsForSpeaker = waitsForSpeaker
      ..noiseGaveUp = noiseGaveUp
      ..speaking = speaking
      ..courierError = courierError
      ..creation = creation
      .._startingChat = _startingChat
      .._renaming = _renaming
      .._commands = _commands
      .._commandRequest = _commandRequest
      .._saveCommands = _saveCommands
      ..agenda = agenda?.copy()
      ..catalogWaiting = catalogWaiting
      ..catalogUnconfirmed = catalogUnconfirmed
      ..catalogNotice = catalogNotice
      ..folderSeq = folderSeq
      ..folderBatch = folderBatch
      ..folderError = folderError
      ..jump = jump
      ..jumpToken = jumpToken
      ..quietOpen = quietOpen
      ..archivedOpen = archivedOpen
      .._sortedAt = _sortedAt
      .._quiet = _quiet
      .._numbered = _numbered
      ..windowFocused = windowFocused
      .._recipients = _recipients
      .._atSlash = _atSlash
      ..commandChoice = commandChoice
      ..privateCard = privateCard
      ..commandEpoch = commandEpoch
      ..windowHidden = windowHidden
      ..silent = silent
      ..fit = fit
      ..lines = lines
      ..drawerOpen = drawerOpen
      ..choosing = choosing
      ..discordRequest = discordRequest
      ..reveal = reveal
      ..finding = finding
      .._findResult = _findResult
      ..title = title
      ..revealToken = revealToken;
    n.filing.addAll(filing);
    n._images.addAll(_images);
    n._hiddenImages.addAll(_hiddenImages);
    n._openSpoilers.addAll(_openSpoilers);
    n._copies.addAll(_copies);
    n._folderCopies.addAll(_folderCopies);
    n.completedDownload = completedDownload;
    n.downloads = downloads?.copy();
    n.downloadError = downloadError;
    n.revealDiscord.addAll(revealDiscord);
    n._subscribing.addAll(_subscribing);
    n._askedRows.addAll(_askedRows);
    n._savingCommands.addAll(_savingCommands);
    n.calendarRequests.addAll(calendarRequests);
    n.calendarDrafts.addAll(calendarDrafts);
    n.dismissedEvents.addAll(dismissedEvents);
    n.catalogDrafts.addAll(catalogDrafts);
    n.aside.addAll(aside);
    n.offering.addAll(offering);
    n.browsing.addAll(browsing);
    n.stopping.addAll(stopping);
    for (final e in convs.entries) {
      n.convs[e.key] = e.value.copy();
    }
    n.numbers.addAll(numbers);
    n._firstSeen = _firstSeen;
    n.pending.addAll(pending);
    n.reacting.addAll(reacting);
    n.adding.addAll(adding);
    n.undecided.addAll(undecided);
    n.notTaken.addAll(notTaken);
    n.exchanging.addAll(exchanging);
    n.removing.addAll(removing);
    n.leaving.addAll(leaving);
    n.leftOut.addAll(leftOut);
    n._shown.addAll(_shown);
    n._showing.addAll(_showing);
    n._putAway.addAll(_putAway);
    n.notPictures.addAll(notPictures);
    n.voting.addAll(voting);
    n.displaying.addAll(displaying);
    return n;
  }

  /// Everything except the core snapshot, for comparing states.
  Map<String, Object?> toJson() => {
    'nextId': nextId,
    'nextSeq': nextSeq,
    'rev': core.rev,
    'baseline': baseline,
    'lastError': lastError,
    'problemSource': ?_refusal?.source.name,
    'errorUnprompted': errorUnprompted,
    'coreStopped': coreStopped,
    'search': ?search?.toJson(),
    'convs': {for (final e in convs.entries) e.key: e.value.toJson()},
    'numbers': numbers,
    if (channelPrefs.dimmed.isNotEmpty ||
        channelPrefs.order.isNotEmpty ||
        channelPrefs.pinned.isNotEmpty ||
        channelPrefs.quietDays != firstQuietDays ||
        channelPrefs.variableWidth ||
        channelPrefs.lines.isNotEmpty ||
        !channelPrefs.externalMedia ||
        !channelPrefs.messageSound ||
        !channelPrefs.messageText ||
        channelPrefs.hideNotificationOffer ||
        channelPrefs.admin ||
        channelPrefs.lastChat != null)
      'channelPrefs': channelPrefs.toJson(),
    'channelError': ?channelError,
    'spaces': [for (final sp in spaces) sp.toJson()],
    'film': ?film,
    if (files.isOn) 'files': files.toJson(),
    'space': space,
    'dialog': dialog?.toJson(),
    'creating': creation.toJson(),
    'title': ?title?.toJson(),
    if (_renaming case final r?) 'renaming': [r.seq, r.chat, r.name],
    if (calendarRequests.isNotEmpty)
      'calendarRequests': [for (final r in calendarRequests.values) r.toJson()],
    if (calendarDrafts.isNotEmpty)
      'calendarDrafts': calendarDrafts.keys.toList(),
    'agenda': ?agenda?.toJson(),
    'catalogWaiting': ?catalogWaiting?.sent,
    'catalogUnconfirmed': ?catalogUnconfirmed?.seq,
    'catalogNotice': ?catalogNotice,
    'folderSeq': ?folderSeq,
    'folderError': ?folderError,
    if (catalogDrafts.isNotEmpty) 'catalogDrafts': catalogDrafts.keys.toList(),
    'jump': jump,
    'jumpToken': jumpToken,
    'quietOpen': quietOpen,
    'archivedOpen': archivedOpen,
    if (_sortedAt case final at?) 'sortedAt': at.nowMs,
    if (_quiet.isNotEmpty) 'quiet': _quiet,
    'windowFocused': windowFocused,
    if (windowHidden) 'windowHidden': true,
    'silent': silent,
    'fit': fit,
    'lines': lines,
    'drawerOpen': drawerOpen,
    if (choosing) 'choosing': true,
    if (discordRequest case final request?)
      'discordRequest': [request.seq, request.chat, request.direction.name],
    if (revealDiscord.isNotEmpty) 'revealDiscord': revealDiscord,
    if (_subscribing.isNotEmpty) 'subscribing': _subscribing.toList(),
    'pending': {for (final e in pending.entries) '${e.key}': e.value.toJson()},
    if (displaying.isNotEmpty)
      'displaying': {
        for (final MapEntry(:key, value: (chat, event)) in displaying.entries)
          '$key': [chat, event],
      },
    'reacting': {
      for (final e in reacting.entries) '${e.key}': e.value.toJson(),
    },
    if (voting.isNotEmpty)
      'voting': [
        for (final MapEntry(key: (chat, msg), :value) in voting.entries)
          [chat, msg, value.seq, value.sent.toList(), value.want.toList()],
      ],
    'filing': {
      for (final MapEntry(key: seq, value: (:file, :op)) in filing.entries)
        '$seq': [file.chat, file.sender, file.id, op],
    },
    'offering': offering.toList(),
    if (browsing.isNotEmpty) 'browsing': browsing.toList(),
    'stopping': {for (final e in stopping.entries) '${e.key}': e.value},
    'reveal': switch (reveal) {
      final r? => [r.chat, r.sender, r.id, revealToken],
      null => null,
    },
  };

  // Derived views.

  bool listed(String id) =>
      core.chats.any((c) => c.id == id) ||
      isDirect(id) && convs.containsKey(id) && canMessage(id.substring(1));
  bool get hasSafeChannel => listed(safeChannel.id);

  // A channel may disappear on reconnect. Keep its composer and any draft
  // reachable, but only the current directory can enable sending.
  List<Chat> get chats {
    bool keep(Chat chat) {
      final saved = convs[chat.id];
      return saved != null &&
          !listed(chat.id) &&
          (saved.keeps || isOpen(chat.id));
    }

    final safe = keep(safeChannel);
    final general = core.networkId != null && keep(generalChannel);
    // A withdrawn channel loses its rows and name immediately. Don't tear
    // down a pane under the keyboard or lose a local draft with it.
    final missing = [
      for (final id in convs.keys)
        if ((isDiscord(id) && core.discordChannels?.containsKey(id) != true ||
                isNative(id) && !listed(id)) &&
            (isOpen(id) || conv(id).keeps))
          id,
    ]..sort();
    final absent = [
      for (final (i, id) in missing.indexed)
        Chat(
          id: id,
          name: missing.length == 1
              ? 'Unavailable conversation'
              : 'Unavailable conversation ${i + 1}',
          kind: 'channel',
        ),
    ];
    // A private pane can exist before either person has sent a message.
    // Once history arrives, use the same account and the same composer.
    final direct = <String, Chat>{};
    if (core.networkId != null) {
      for (final id in convs.keys) {
        if (isDirect(id)) direct[id] = _directChat(id);
      }
    }
    if (!safe && !general && absent.isEmpty && direct.isEmpty) {
      return core.chats;
    }
    return [
      for (final chat in core.chats) direct.remove(chat.id) ?? chat,
      ...direct.values,
      if (general) generalChannel,
      if (safe) safeChannel,
      ...absent,
    ];
  }

  bool get online => coreStopped == null && core.online;

  /// Use the certified endpoint, even for relayed posts and former members.
  String? networkName(String endpoint) {
    final hint = core.networkNames[endpoint];
    return hint?.localLabel ?? hint?.selfName;
  }

  /// Match what Members shows, even if only one device has a name hint.
  String memberEndpoint(List<String> devices) => devices.firstWhere(
    (id) => core.networkNames[id]?.localLabel != null,
    orElse: () => devices.firstWhere(
      (id) => core.networkNames[id]?.selfName != null,
      orElse: () => devices.first,
    ),
  );

  // Only live membership certifies a destination. Historical name hints
  // remain useful for reading but must never grant someone a new message.
  Snapshot? _memberView;
  final _members = <String, String>{};
  final _presence = <String, Presence>{};
  Map<String, String> get _activeAccounts {
    if (!identical(_memberView, core)) {
      _memberView = core;
      _members.clear();
      _presence.clear();
      final groups = <String, List<String>>{};
      for (final e
          in (core.networkMembers ?? const <String, String>{}).entries) {
        (groups[e.value] ??= []).add(e.key);
      }
      for (final group in groups.entries) {
        _members[group.key] = memberEndpoint(group.value);
        _presence[group.key] = Presence.of(this, group.value);
      }
    }
    return _members;
  }

  MemberScope get memberScope => (
    profile: core.identity,
    localAccount: core.networkMembers?[core.localEndpoint],
  );
  bool get hasFriends =>
      core.networkId != null &&
      !core.simulated &&
      memberScope.localAccount != null;
  bool get inFriends => switch (dialog) {
    MembersDialog(:final friends) => friends,
    _ => false,
  };

  bool canMessage(String account) =>
      coreStopped == null &&
      directMember(account) &&
      !core.dmBlocked(account) &&
      !(_blockRequest?.review.holds(account) ?? false);

  String blockLabel(String account) {
    if (core.pendingBlock(account)) return 'Checking block settings…';
    if (core.blockedAfterReset(account)) {
      return 'Blocked after reset: unblock to message';
    }
    return core.blockReview == null
        ? 'Messages blocked on this device'
        : 'Direct messages and voice blocked';
  }

  // A paired link identifies a conversation only with a single DM.
  Presence? directPresence(String id) {
    if (core.simulated) return null;
    if (core.networkId == null) {
      if (core.remoteEndpoint == null ||
          dms.length != 1 ||
          dms.single.id != id) {
        return null;
      }
      if (coreStopped != null) return Presence.unknown;
      return online ? Presence.online : Presence.inactive;
    }
    final account = isDirect(id) ? id.substring(1) : chat(id)?.person;
    if (account == null) return null;
    if (coreStopped != null || !otherMember(account)) return Presence.unknown;
    return _presence[account];
  }

  String blockedHint(String chat) =>
      '${blockLabel(chat.substring(1))}. Check Friends.';

  bool directMember(String account) =>
      core.messagesPeople && otherMember(account);

  /// The chat of two with [account], where it has an ID of its own.
  Chat? privateChat(String account) =>
      core.chats.where((c) => c.person == account).firstOrNull;

  bool otherMember(String account) {
    final local = core.networkMembers?[core.localEndpoint];
    return local != null &&
        account != local &&
        _activeAccounts.containsKey(account);
  }

  Chat _directChat(String id) {
    final account = id.substring(1);
    final endpoint = _activeAccounts[account];
    final name = endpoint == null
        ? networkAccountName(account)
        : memberName(endpoint);
    return Chat(id: id, name: '@$name', kind: 'dm', encrypted: true);
  }

  // Compute disambiguators once per directory, not once per message.
  Snapshot? _nameView;
  Map<(String, String), String> _nameCodes = const {};
  Map<String, String> _accountEndpoints = const {};
  String _person(String id) =>
      core.networkMembers?[id] ?? core.networkNames[id]?.account ?? id;

  void _indexNames() {
    if (!identical(_nameView, core)) {
      _nameView = core;
      // Copies can share the index until the next snapshot. Keep each
      // alias separate: two devices on one account may have different
      // namesakes, or only one may have a name at all.
      _nameCodes = {};
      _accountEndpoints = {};
      final groups = <String, Set<String>>{};
      final devices = <String, List<String>>{};
      for (final id in {
        ...core.networkNames.keys,
        ...?core.networkMembers?.keys,
        ...core.routes.keys,
        for (final row in core.rows)
          if (!row.outgoing &&
              row.gap == null &&
              row.discord == null &&
              isEndpointId(row.author))
            row.author,
      }) {
        final hint = core.networkNames[id];
        final person = _person(id);
        (groups[hint?.collisionKey ?? ''] ??= {}).add(person);
        (devices[person] ??= []).add(id);
      }
      for (final MapEntry(key: account, value: ids) in devices.entries) {
        _accountEndpoints[account] = memberEndpoint(ids..sort());
      }
      for (final MapEntry(key: name, value: ids) in groups.entries) {
        if (ids.length == 1 &&
            name != 'you' &&
            name != 'this device' &&
            name != 'other device' &&
            name != 'unnamed member' &&
            name != 'your other device' &&
            name != 'unknown' &&
            !_hexLabel.hasMatch(name)) {
          continue;
        }
        for (final (i, id) in (ids.toList()..sort()).indexed) {
          _nameCodes[(name, id)] = '#${i + 1}';
        }
      }
    }
  }

  String networkAccountName(String account) {
    _indexNames();
    final endpoint = _activeAccounts[account] ?? _accountEndpoints[account];
    return endpoint == null ? 'Unnamed member' : memberName(endpoint);
  }

  String? networkCode(String endpoint) {
    _indexNames();
    return _nameCodes[(
      core.networkNames[endpoint]?.collisionKey ?? '',
      _person(endpoint),
    )];
  }

  /// Who wrote it, also if a bridge's device signed it.
  String writerName(Row row) => switch (row.outside) {
    final outside? => '\u2068${outside.writer}\u2069',
    null => memberName(row.author),
  };

  /// Isolate a name from surrounding punctuation in notices and excerpts.
  String memberName(String author) {
    if (core.simulated) return author;
    if (author == localMember) return 'You';
    if (author.isEmpty) return 'Unknown';
    if (core.networkId != null) {
      if (!isEndpointId(author)) return 'Unknown';
      final name = networkName(author);
      final code = networkCode(author);
      if (name == null) {
        if (author == core.localEndpoint) return 'This device';
        if (core.localEndpoint case final local?
            when _person(local) == _person(author)) {
          return 'Other device';
        }
        return code == null ? 'Unnamed member' : 'Unnamed member $code';
      }
      return '\u2068$name\u2069${code == null ? '' : ' · $code'}';
    }
    final names = dms;
    if ((core.remoteEndpoint == null || author == core.remoteEndpoint) &&
        names.length == 1 &&
        names.single.name.startsWith('@') &&
        names.single.name.length > 1) {
      return names.single.name.substring(1);
    }
    return isEndpointId(author) ? 'Unnamed member' : author;
  }

  Chat? chat(String id) {
    for (final c in chats) {
      if (c.id == id) return c;
    }
    return null;
  }

  Conv conv(String id) => convs[id] ?? Conv();

  bool canCustomizeChannel(String id) => chat(id)?.kind == 'channel';

  /// The core keeps what is announced for every chat, private ones too.
  bool hasOptions(String id) =>
      canCustomizeChannel(id) || core.keepsFlags && chat(id) != null;

  /// The person chose "Nothing" for this chat itself.
  bool silenced(String id) => chat(id)?.ownAlert == AlertLevel.nothing;
  bool dimmed(String id) =>
      canCustomizeChannel(id) &&
      (core.keepsFlags ? chat(id)!.dimmed : channelPrefs.dimmed.contains(id));

  /// The last choice wins even if silenced or dimmed. Only use the current
  /// directory: a draft for a missing channel cannot make it a destination.
  String? get initialNetworkChat {
    if (core.networkId == null) return null;
    if (initialPane case final chat?) return chat;
    if (core.paneLayout?.panes.any((pane) => mayComeBack(pane.chat)) ?? false) {
      return null;
    }
    final last = channelPrefs.lastChat;
    if (last != null && listed(last)) return last;
    // An invitation must never opt the person into public Safe mode.
    final suggested = core.defaultChat;
    return suggested == generalChannel.id && listed(generalChannel.id)
        ? suggested
        : null;
  }

  /// The number at the chat itself.
  int badgeCount(String id) => conv(id).unread;

  /// What a chat adds to the numbers for several. Nothing is announced there
  /// at the level "Nothing", so its own number is grey and is not counted.
  int loudCount(String id) => quiet(id) ? 0 : badgeCount(id);
  bool quiet(String id) => chat(id)?.alert == AlertLevel.nothing;

  /// The core counts no further than 1,000 for each chat.
  static String unreadLabel(int count) => count > 999 ? '999+' : '$count';

  /// What an item shows under [key], or null if that is no page or cannot be
  /// shown now.
  PanePage? page(String key) => switch (key.split(':').first) {
    'choose' when items.any((item) => item.chat == key && item.slot != null) =>
      (name: 'Choose a chat', kind: 'Chat', stays: false),
    filmPane when film != null => (name: film!, kind: 'Video', stays: false),
    _files => _filesPage(key),
    'extension' => _extensionPage(key, items),
    _ => null,
  };

  /// Whether the saved layout names it.
  bool comesBack(String key) => listed(key) || (page(key)?.stays ?? false);

  /// Whether [key] is something an item can show: a conversation or a page.
  bool known(String key) => chat(key) != null || page(key) != null;

  static final _hexLabel = RegExp(r'^[a-f0-9]{8,64}$', caseSensitive: false);

  /// What an item showing [key] is called.
  String? name(String key) => page(key)?.name ?? chat(key)?.name;

  /// Who wrote, and where unless it is the chat with just that person.
  String alertTitle(Alert alert) {
    final name = switch (alert.outside) {
      final outside? => '\u2068${outsideName(outside)}\u2069',
      null => memberName(alert.author),
    };
    return isDirect(alert.chat) || chat(alert.chat)?.person != null
        ? name
        : '$name in ${labelName(alert.chat)}';
  }

  /// How a message that names the channel [chat] reads: with the name that
  /// the channel has now.
  String channelLabel(String chat) =>
      listed(chat) ? '#${labelName(chat)}' : 'a channel that is not here';

  /// Isolate peer-supplied titles when combining them with local text.
  /// Keep other labels verbatim, including desktop accessibility names.
  String labelName(String id, [String? title]) {
    final text =
        title ??
        name(id) ??
        (isDirect(id)
            ? 'Unnamed member'
            : isDiscord(id) || isNative(id)
            ? 'Unavailable conversation'
            : id);
    return isDiscord(id) || isNative(id)
        ? '\u2068${text.replaceAll(_titleControls, '\uFFFD')}\u2069'
        : text;
  }

  static final _titleControls = RegExp(
    r'[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]',
  );

  Space get activeSpace => spaces[space];

  /// The item typing goes to, or null when nothing is open.
  LayoutItem? get activeItem => activeSpace.column?.item;

  String? get activeChat => activeItem?.chat;

  /// Every open item, space by space, column by column, top to bottom.
  List<LayoutItem> get items => [
    for (final sp in spaces)
      for (final c in sp.columns) ...c.items,
  ];

  /// Where [id] is open.  A conversation is open in at most one place.
  Place? place(String id) {
    for (var i = 0; i < spaces.length; i++) {
      final columns = spaces[i].columns;
      for (var j = 0; j < columns.length; j++) {
        final k = columns[j].items.indexWhere((item) => item.chat == id);
        if (k >= 0) return (space: i, column: j, item: k);
      }
    }
    return null;
  }

  bool isOpen(String id) => place(id) != null;

  bool closes(String id) => items.length > 1 || page(id) != null;

  /// Whether [id] has an input line of its own below the panes. A page
  /// may have fields of its own.
  bool composes(String id) => page(id) == null;

  /// The chats that were active, the latest one last.
  List<String> _used = const [];

  /// The chat of the input line. While a page is active that is the chat that
  /// was active last of those beside it, so the panes keep their height.
  String? get composeChat {
    final active = activeChat;
    if (active == null || composes(active)) return active;
    final shown = [
      for (final LayoutItem(:chat) in visibleItems)
        if (composes(chat)) chat,
    ];
    return _used.reversed.where(shown.contains).firstOrNull ??
        shown.firstOrNull;
  }

  /// Whether the film goes on without its pane. A dialog over the panes does
  /// not count, or the small bar would come and go with each question.
  bool get filmHidden => film != null && (inFriends || !visible(filmPane));

  /// Whether the window is too narrow to show two columns side by side.
  bool get narrow => fit == 1;

  /// Unnamed destinations describe their contents, independent of focus.
  String spaceLabel(int index) {
    final space = spaces[index];
    if (space.name case final name?) return name;
    if (space.columns.isEmpty) return 'New space';
    final first = labelName(space.columns.first.items.first.chat);
    final count = space.columns.expand((column) => column.items).length;
    return count == 1 ? first : '$first + ${count - 1} more';
  }

  /// The activity count of the conversations open in a space.
  int unreadIn(int index) => [
    for (final c in spaces[index].columns)
      for (final item in c.items) loudCount(item.chat),
  ].fold(0, (sum, n) => sum + n);

  /// The conversations with unread messages that are open in a space
  /// other than the one on screen.
  List<String> get activity => [
    for (var i = 0; i < spaces.length; i++)
      if (i != space)
        for (final c in spaces[i].columns)
          for (final item in c.items)
            if (loudCount(item.chat) > 0) item.chat,
  ];

  /// The spaces the column holding [chat] can move to: any other one,
  /// except that a lone column does not move to the empty space, which
  /// would only lose its space's name.
  List<int> moveTargets(String chat) {
    final at = place(chat);
    if (at == null) return const [];
    if (!_canLeaveSpace(this, at)) return const [];
    final alone = spaces[at.space].columns.length == 1;
    return [
      for (var i = 0; i < spaces.length; i++)
        if (i != at.space && !(alone && spaces[i].columns.isEmpty)) i,
    ];
  }

  /// The lines of log each item of [column] gets in a column of [lines]
  /// lines, in proportion to the weights and never fewer than
  /// [minItemLines]; or null when the column is too short for that, and
  /// shows only its focused item.
  List<int>? heights(Col column, [int? lines]) {
    final n = column.items.length;
    final total = (lines ?? this.lines) - (n - 1) * itemChromeLines;
    if (n == 1) return [total];
    if (total < n * minItemLines) return null;
    // Items whose share would fall short get the minimum, and the rest
    // share what is left in proportion; the lines a whole division
    // leaves over go to the largest remainders, earlier items first.
    // So a heavier item is never shorter than a lighter one.
    final h = List.filled(n, minItemLines);
    final open = [for (var i = 0; i < n; i++) i];
    while (true) {
      final left = total - (n - open.length) * minItemLines;
      final sum = open.fold<int>(0, (sum, i) => sum + column.items[i].weight);
      final short = [
        for (final i in open)
          if (left * column.items[i].weight < minItemLines * sum) i,
      ];
      if (short.isEmpty) {
        for (final i in open) {
          h[i] = left * column.items[i].weight ~/ sum;
        }
        int rest(int i) => left * column.items[i].weight % sum;
        final spare = left - open.fold<int>(0, (sum, i) => sum + h[i]);
        final order = [...open]
          ..sort((a, b) {
            final byRest = rest(b).compareTo(rest(a));
            return byRest != 0 ? byRest : a.compareTo(b);
          });
        for (final i in order.take(spare)) {
          h[i] += 1;
        }
        break;
      }
      open.removeWhere(short.contains);
    }
    return h;
  }

  /// The columns of the active space that a strip [fit] columns wide
  /// shows.
  List<Col> columnsFor(int fit) => activeSpace.columnsFor(fit);

  /// The items on screen in a window [fit] columns wide and [lines]
  /// lines high: every item of the columns shown, or only the focused
  /// one of a column too short for its stack, and only the active item
  /// when a single column fits.
  List<LayoutItem> itemsFor(int fit, int lines) => [
    for (final c in columnsFor(fit))
      if (fit == 1 || heights(c, lines) == null) c.item else ...c.items,
  ];

  List<Col> get visibleColumns => columnsFor(fit);

  List<LayoutItem> get visibleItems => itemsFor(fit, lines);

  /// Whether [id] is on screen: an item in another space, scrolled off
  /// the strip or folded away in its stack is not.
  bool visible(String id) => visibleItems.any((item) => item.chat == id);

  /// Whether [id] takes typing: it is on screen with nothing over it,
  /// and no jump is waiting for digits.
  bool canCompose(String id) => visible(id) && canComposeIfVisible(id);

  bool canRecall(String chat, {required bool older}) {
    final c = conv(chat);
    return activeChat == chat &&
        composes(chat) &&
        canCompose(chat) &&
        !c.awaitingName &&
        c.editing == null &&
        c.composer.postId == null &&
        (older ? _commands.isNotEmpty : c._recall != null);
  }

  /// A pane being laid out already knows it is visible. On a resize,
  /// [visible] describes the previous frame until [ViewportChanged].
  /// Building a button disabled first would expose its tap action a
  /// frame before Flutter exposes its focus action.
  bool canComposeIfVisible(String id) =>
      dialog == null &&
      !typesInHeader &&
      jump == null &&
      !drawerOpen &&
      page(id) == null &&
      coreStopped == null;

  // Root text can queue even on restricted links. Replies, reactions
  // and file actions each require a separate network grant.
  bool _allowsPlainText(String id) =>
      id == safeChannel.id || core.networkId != null && !isDiscord(id);

  bool canShare(String id) =>
      !core.recoveryHold &&
      !core.textOnly &&
      !_allowsPlainText(id) &&
      !isDiscord(id);

  bool canSendText(String id) =>
      !core.recoveryHold &&
      (core.networkReadOnly == null ||
          id == safeChannel.id && core.networkSafeSend) &&
      (isDirect(id) ? canMessage(id.substring(1)) : listed(id)) &&
      !isDiscord(id) &&
      (!isNative(id) || core.nativeChannels) &&
      !archived(id) &&
      (_allowsPlainText(id) || !core.textOnly);

  bool archived(String id) => chat(id)?.archived ?? false;

  bool canSubmit(String id) => visible(id) && canSubmitIfVisible(id);

  bool hasCommand(String id) {
    final c = conv(id);
    return c.editing == null &&
        c.composer.postId == null &&
        c.draft.startsWith('/') &&
        !c.draft.startsWith('//');
  }

  bool canSubmitIfVisible(String id) {
    if (core.recoveryHold || !canComposeIfVisible(id)) return false;
    // Navigation, help and errors are local even when posting is paused.
    // The command handler checks posting permissions before releasing text.
    if (hasCommand(id)) return true;
    if (conv(id).editing case final e?) {
      return e.sent == null &&
          core.changesPosts &&
          canSendText(id) &&
          !overTextLimit(id);
    }
    // First the person says what the text is; see [Conv.sentAs].
    return conv(id).sentAs == null && canPostDraft(id);
  }

  bool canPostDraft(String id) {
    final c = conv(id);
    return canSendText(id) &&
        (c.draft.trim().isNotEmpty ||
            waitingFiles(id).isNotEmpty ||
            readingFiles(id).isNotEmpty) &&
        filesPause(id) == null &&
        replyPause(id, c.composer) == null &&
        !overTextLimit(id);
  }

  /// Why the files of the next message of [chat] hold it back, if they do.
  String? filesPause(String chat) {
    if (undecided.values.any((file) => file.chat == chat)) {
      return 'Choose first: send the original or leave it out.';
    }
    if (exchanges(chat).isNotEmpty) return 'A file is being prepared.';
    // If that fails, the file is there again, and the message is not.
    if (removing.values.any((use) => use.chat == chat) ||
        leaving.values.contains(chat)) {
      return 'A file is being removed.';
    }
    return null;
  }

  /// The messages of [chat] that wait for their files, in the order in which
  /// they were sent.
  Iterable<NotGone> held(String chat) => [
    for (final sent in pending.values)
      if (sent.chat == chat && sent.files.isNotEmpty)
        (
          id: sent.id,
          words: sent.draft,
          files: [
            for (final file in [
              ...sent.files,
            ]..sort((a, b) => (_numberOf(a) ?? 0).compareTo(_numberOf(b) ?? 0)))
              file.name,
          ],
          reading: [
            for (final file in sent.files)
              if (adding.containsKey(file.asked))
                (
                  name: file.name,
                  percent: core.chosenFiles[file.asked]?.percent,
                  mayHavePlace:
                      core.chosenFiles[file.asked]?.mayHavePlace ?? false,
                ),
          ].firstOrNull,
        ),
  ];

  /// The files that are being read for the next message of [chat].
  List<MapEntry<int, AddingFile>> readingFiles(String chat) {
    final held = {
      for (final sent in pending.values)
        for (final file in sent.files) ?file.asked,
    };
    return [
      for (final file in adding.entries)
        if (file.value.chat == chat && !held.contains(file.key)) file,
    ];
  }

  /// The files that go with the next message of [chat].
  List<FileUse> waitingFiles(String chat) {
    final busy = {
      for (final seq in adding.keys) ?core.chosenFiles[seq]?.number,
      for (final use in removing.values) use.part,
      for (final sent in pending.values)
        for (final file in sent.files) ?file.number,
    };
    return [
      for (final use in core.fileUses ?? const <FileUse>[])
        if (use.chat == chat && use.item.isEmpty && !busy.contains(use.part))
          use,
    ];
  }

  int? _numberOf(SentFile file) =>
      file.number ?? core.chosenFiles[file.asked]?.number;

  /// Only the lines of the next message count. The core can already have a
  /// draft row while the field still shows progress, or another post owns it.
  Set<int> placeWarnings(String chat) => {
    if (conv(chat).editing == null)
      for (final use in waitingFiles(chat))
        if (use.state == FileUseState.draft &&
            use.placeData == PlaceData.unknown)
          use.part,
    for (final file in readingFiles(chat))
      if (core.chosenFiles[file.key] case (
        :final number,
        percent: _,
        mayHavePlace: true,
      ))
        number,
  };

  /// Whether the waiting picture [use] and its original can change places.
  bool canExchange(FileUse use) =>
      use.originalKnown && !_exchanges((other) => other.part == use.part);

  bool _exchanges(bool Function(FileUse use) which) =>
      exchanging.values.any(which);

  /// Those of [chat] that still wait, by their numbers, which no other file
  /// gets in this run. The disk with an original may not
  /// answer, and then the person removes the file.
  Iterable<FileUse> exchanges(String chat) => exchanging.values.where(
    (use) =>
        use.chat == chat &&
        (core.fileUses?.any((o) => o.item.isEmpty && o.part == use.part) ??
            false),
  );

  bool askedToShow(Row row, int part) => _shown.contains(_filePlace(row, part));

  /// Whether a person can ask for a picture that this device does not have.
  bool canShow(Row row, int part) =>
      row.eventId != null &&
      (askedToShow(row, part) || row.files[part].size > unaskedBytes) &&
      !_showing.values.any((e) => e.$1 == _filePlace(row, part));

  Row? pictureRow(PictureDialog d) => core.rows
      .where(
        (row) =>
            row.chat == d.chat &&
            row.eventId == d.item &&
            row.files.length > d.part,
      )
      .firstOrNull;

  /// What this device does with a file of [row] now, unless it was put away.
  FileUse? fileUse(Row row, int part) =>
      _putAway.contains(_filePlace(row, part))
      ? null
      : core.fileUses
            ?.where(
              (use) =>
                  use.chat == row.chat &&
                  use.item == row.eventId &&
                  use.part == part,
            )
            .firstOrNull;

  bool overTextLimit(String chat) =>
      (networkTextCount(chat) ?? 0) > networkTextLimit;

  /// Count bytes just as for submission. Each UTF-16 unit can contribute
  /// at most three, so short drafts need no conversion on each frame.
  int? networkTextCount(String chat) {
    if (core.networkId == null || !_allowsPlainText(chat)) return null;
    final draft = conv(chat).box.text;
    const near = networkTextLimit * 9 ~/ 10;
    if (draft.length * 3 < near) return null;
    final bytes = utf8.encode(draft).length;
    return bytes >= near ? bytes : null;
  }

  bool canRetry(Row row) =>
      row.gap == null &&
      !row.undeliverable &&
      !row.confirmed &&
      row.status == 'unconfirmed' &&
      canSendText(row.chat) &&
      (!_allowsPlainText(row.chat) ||
          row.outgoing && row.text.trim().isNotEmpty && !row.hasRichContent);

  /// In a browser, the field being left can still receive input meant
  /// for the active item until the next frame. Only the destination's
  /// permission matters: a rejected edit must not enter the old field.
  bool canTypeIn(String id, {required bool passOn}) {
    final to = passOn ? activeChat ?? id : id;
    return canCompose(to) && conv(to).editing?.sent == null;
  }

  List<Chat> get _channels {
    final channels = chats.where((c) => !c.isDm);
    if (core.networkId == null) return channels.toList();
    // The wire directory can reorder on every sync. Keep the order in which
    // they came first, and new ones after them.
    return _sorted(channels, _firstSeen);
  }

  /// Number new conversations in sidebar order, including local panes
  /// opened before the first message. Known numbers never change.
  /// What is open and what has a draft becomes known one after the other at a
  /// start. So until a chat is open the numbers follow the list.
  void _giveNumbers() {
    if (_numbered) return;
    numbers.clear();
    numberChats();
    _numbered = activeItem != null;
  }

  void numberChats() {
    _firstSeen = {..._firstSeen, for (final c in chats) c.id}.toList();
    var next = 1;
    final used = numbers.values.toSet();
    final firstGroup = [...channels, ...dms];
    final reserved = firstGroup.length + roomSlots;
    // Alt+J takes exactly two digits. Further entries use the picker.
    void number(Chat c) {
      if (numbers.containsKey(c.id)) return;
      while (next <= 99 &&
          (used.contains(next) ||
              next > firstGroup.length && next <= reserved)) {
        next++;
      }
      if (next <= 99) numbers[c.id] = next++;
    }

    for (final c in firstGroup) {
      number(c);
    }
    next = max(next, reserved + 1);
    for (final c in [...quietChannels, ...archivedChannels]) {
      if (next > 99) break;
      number(c);
    }
  }

  List<Row> rowsOf(String id) => [
    for (final r in core.rows)
      if (r.chat == id) r,
  ];

  // An opaque client ID may have exactly the same spelling as an event ID.
  LogPosition positionOf(Row row) {
    final event = core.networkId == null ? null : row.eventId;
    return (event: event != null, id: event ?? row.id);
  }

  /// The loaded messages of [chat] that have every word of [query], in their
  /// text or in the name of a file.
  Iterable<Row> messageMatches(String query, String chat) {
    // Find and the count in the header use the same immutable snapshot.
    // A new list of loaded rows also covers edits, paging and removals.
    final previous = _findResult;
    if (previous != null &&
        previous.chat == chat &&
        previous.query == query &&
        identical(previous.rows, core.rows)) {
      return previous.hits;
    }
    final hits = _matching(query, [
      for (final r in core.rows.reversed)
        if (r.chat == chat && r.gap == null && r.file == null) r,
    ], (r) => [r.text, for (final file in r.files) file.name]);
    _findResult = (chat: chat, query: query, rows: core.rows, hits: hits);
    return hits;
  }

  Row? row(String chat, String id) {
    for (final r in core.rows) {
      if (r.chat == chat && r.id == id && r.gap == null) return r;
    }
    return null;
  }

  bool _hasPostId(String chat, String id) =>
      core.rows.any((r) => r.id == id && core.sameWriter(chat, r.chat));

  bool canReleasePost(PendingSubmit post) {
    if (!canSendText(post.chat) || replyPause(post.chat, post.copy) != null) {
      return false;
    }
    if (core.answersActions) return true;
    if (!post.retry) return !_hasPostId(post.chat, post.id);
    return core.matchPost(post.chat, post.copy).retryable;
  }

  void reconcilePosts(String chat) {
    final c = convs[chat]!;
    if (core.posted(chat, c.composer)) c.composer = Conv.empty;
    c.copies.removeWhere((copy) => core.posted(chat, copy));
  }

  /// What to call [who], one of the sides of the file [f]: its sender,
  /// recipient or recorder.  Which side is this device's is what the
  /// core says, by its own id or else by the card being `outgoing`,
  /// and never a guess from names: a paired peer names both sides by
  /// ids of 64 hex digits, and this device is then [me].  The other is
  /// called what its conversation is, or else left unnamed.
  String fileParty(FileRow f, String who, {String me = 'You'}) {
    final local = core.localEndpoint ?? (f.outgoing ? f.sender : f.recipient);
    if (who == local) return me;
    if (core.networkId != null) return memberName(who);
    return peerName(who);
  }

  String peerName(String who) {
    if (core.simulated) return who;
    final names = dms;
    final remote = core.remoteEndpoint ?? core.filePeer;
    if ((remote == null || who == remote) &&
        names.length == 1 &&
        names.single.name.startsWith('@') &&
        names.single.name.length > 1) {
      return names.single.name.substring(1);
    }
    return unnamedParty(who);
  }

  /// The card of the file with that key, if the core lists it.
  FileRow? file(FileKey key) {
    for (final f in core.sharedFiles) {
      if (f.sameKey(key.chat, key.sender, key.id)) return f;
    }
    return folderFile(key);
  }

  /// The files shared in [chat], in the core's order, which is not the
  /// order they were offered in.
  List<FileRow> filesOf(String chat) => [
    for (final f in core.sharedFiles)
      if (f.chat == chat) f,
  ];

  /// The row that is the post of [f], if it is among the rows: the one
  /// the card names, or else the one that names the card.
  Row? filePost(FileRow f) {
    if (f.folder) return null;
    final id = f.postId;
    if (id != null) return row(f.chat, id);
    for (final r in core.rows) {
      if (r.chat == f.chat &&
          r.file?.sender == f.sender &&
          r.file?.id == f.id) {
        return r;
      }
    }
    return null;
  }

  /// Whether something asked of [f] has no answer yet, here or on the
  /// core's disk: nothing more is asked of it until then.
  ///
  /// A command on disk that does not say which of two cards of one
  /// chat and id it is about holds both.
  bool fileBusy(FileRow f) =>
      filing.values.any(
        (asked) => f.sameKey(asked.file.chat, asked.file.sender, asked.file.id),
      ) ||
      switch (core.filePending) {
        null => false,
        final pending =>
          pending.chat == f.chat &&
              pending.id == f.id &&
              (pending.sender == null || pending.sender == f.sender),
      };

  bool _fileChat(String chat) =>
      core.networkId == null ||
      isPublicChannel(chat) && listed(chat) ||
      isDirect(chat) && core.directFiles && canMessage(chat.substring(1));

  bool hasSharedFiles(String chat) =>
      _fileChat(chat) &&
      (hasFolders(chat) ||
          filesOf(chat).isNotEmpty ||
          core.networkId == null && catalogIn(chat));

  Iterable<FileRow> get searchableFiles =>
      core.sharedFiles.where((f) => _fileChat(f.chat));

  bool canTransferIn(String chat) => core.networkId == null
      ? canShare(chat)
      : _fileChat(chat) && !core.textOnly && core.networkReadOnly == null;

  bool canPreviewImage(FileRow f) =>
      coreStopped == null &&
      core.networkId != null &&
      canTransferIn(f.chat) &&
      !f.folder &&
      f.controls.contains('preview') &&
      f.download == 'cached' &&
      f.bytes == f.blob.size &&
      f.bytes > 0 &&
      f.bytes <= 2 * 1024 * 1024 &&
      _imageName.hasMatch(f.filename) &&
      _media.files[f.id] == f;

  static final _imageName = RegExp(
    const bool.fromEnvironment('dart.library.js_interop')
        ? r'\.png$'
        : r'\.(jpe?g|png)$',
    caseSensitive: false,
  );

  ({int seq, String? hex})? imageFor(FileRow f) {
    final image = _images[f.id];
    if (image == null || !_sameFile(image.card, f)) return null;
    return (seq: image.seq, hex: image.hex);
  }

  bool get imageSlotFree => _images.length < 8;
  bool imageHidden(FileRow file) => _hiddenImages.contains(file.id);
  static bool _sameFile(FileRow a, FileRow b) =>
      a.sameKey(b.chat, b.sender, b.id) &&
      a.blob.id == b.blob.id &&
      a.blob.size == b.blob.size;

  Snapshot? _mediaSource;
  ({Map<String, FileRow> files, Set<String> chats})? _mediaIndex;

  ({Map<String, FileRow> files, Set<String> chats}) get _media {
    if (_mediaSource != core) {
      _mediaSource = core;
      _mediaIndex = (
        files: core.verifiedMediaFiles,
        chats: core.publicWatchChats.toSet(),
      );
    }
    return _mediaIndex!;
  }

  /// An unplayable card can still point to the files list.
  FileRow? generalWatchFile(
    String? media,
    String? chat, {
    bool playable = true,
  }) {
    if (media == null ||
        chat == null ||
        !isPublicChannel(chat) ||
        core.watch?.localOnly == true) {
      return null;
    }
    final index = _media;
    final file = index.files[generalMediaEvent(media)];
    if (file == null ||
        generalMediaId(file) != media ||
        file.chat != chat ||
        !index.chats.contains(chat)) {
      return null;
    }
    if (!core.generalWatchReady) {
      // Losing the last watch link need not stop an authorized local
      // player. This exception is only for its exact signed file.
      final room = core.watch;
      if (room == null ||
          room.chat != chat ||
          room.mediaId != media ||
          !(room.solo || room.canContinue)) {
        return null;
      }
    }
    if (playable && !generalPlayable(file, streaming: core.watchStreaming)) {
      return null;
    }
    return file;
  }

  bool canPlayFile(FileRow file) => core.networkId == null
      ? canShare(file.chat) && file.controls.contains('open')
      : generalWatchFile(generalMediaId(file), file.chat) == file;

  /// Only a pairing or simulator can fall back to the presence of
  /// `files` when `file_offer_chats` is absent.
  bool canAttachIn(String chat) => core.fileUses != null
      ? canSendText(chat)
      : canTransferIn(chat) &&
            (!isNative(chat) || core.nativeChannels) &&
            (isDirect(chat) ||
                switch (core.fileOfferChats) {
                  final chats? => chats.contains(chat),
                  null => core.networkId == null && core.files != null,
                });

  /// Why no file can be offered anywhere, where the core lists no chat
  /// and says what is wrong; null otherwise.  What is wrong is said in
  /// the person's words, and a code this app does not know not at all.
  String? get attachNotice => switch (core.fileOfferChats) {
    [] when core.fileError == 'storage' =>
      'Files cannot be shared from this device right now: its storage is '
          'unavailable.',
    [] when core.fileError != null =>
      'Files cannot be shared from this device right now.',
    _ => null,
  };

  /// Why no file can be offered in [chat] just now, whatever its path;
  /// null if one can.  The core may stop listing a chat at any time,
  /// and reads or saves one file at a time.
  String? attachBlocked(String chat) => coreStopped != null
      ? 'Lalia has stopped.'
      : core.textOnly
      ? 'File sharing is paused in safe mode.'
      : !canAttachIn(chat)
      ? '${this.chat(chat)?.name ?? chat} no longer takes files from this '
            'device.'
      : diskNotice;

  String? get diskNotice => diskBusy
      ? 'Another file is being read or saved. Wait for it to finish.'
      : null;

  /// The command the core is carrying out on disk for a file of [chat]
  /// that has no card to show it on, as an offer has none until the
  /// file has been read; else null.
  FilePending? fileWork(String chat) => switch (core.filePending) {
    final pending?
        when pending.chat == chat &&
            _fileChat(chat) &&
            !(core.files ?? const <FileRow>[]).any(
              (f) =>
                  f.chat == chat &&
                  f.id == pending.id &&
                  (pending.sender == null || pending.sender == f.sender),
            ) =>
      pending,
    _ => null,
  };

  /// Whether the core can be asked to stop [pending]: it can be named,
  /// it is not past stopping, and it has not been asked already.
  bool fileStoppable(FilePending pending) =>
      coreStopped == null &&
      _fileChat(pending.chat) &&
      (core.networkId == null ||
          const {
            'offer',
            'export',
            'verify',
            'preview',
          }.contains(pending.op)) &&
      pending.seq != null &&
      pending.phase != 'finishing' &&
      !pending.cancelling &&
      !stopping.containsValue(pending.seq);

  /// Local copies and disk cancellation need no peer. Only the pending
  /// work itself authorizes `cancel_pending`, never a card's controls.
  bool fileActionAllowed(String chat, String op) {
    if (!_fileChat(chat)) return false;
    if (op == stopWork) return true;
    if (core.networkId != null && !networkFileControls.contains(op)) {
      return false;
    }
    if (_diskAction(op)) return !diskBusy;
    return canTransferIn(chat);
  }

  static bool _diskAction(String op) =>
      const {'open', 'stream', 'export', 'verify', 'preview'}.contains(op);

  FileRow? _exportCard(FileExportDialog d) {
    final f = file(d.file);
    if (f == null ||
        folderRevision(f) != d.folderRevision ||
        !_fileChat(d.file.chat) ||
        !f.controls.contains('export') ||
        d.open && !f.controls.contains('open')) {
      return null;
    }
    return f;
  }

  /// Whether the other side has a card with the chat and id of [f].
  bool fileTwin(FileRow f) => (core.files ?? const <FileRow>[]).any(
    (other) =>
        other.chat == f.chat && other.id == f.id && other.sender != f.sender,
  );

  /// Opening a preview needs the one disk worker, also used for saving
  /// and sharing files. Count our requests even before a progress push.
  bool get diskBusy =>
      core.filePending != null ||
      offering.isNotEmpty ||
      filing.values.any((a) => _diskAction(a.op));

  /// What the core says is wrong with files as things stand, in words;
  /// not the refusal of a command, which is [lastError].  Read from
  /// each snapshot anew: it lasts as long as the core says it.
  String? get fileNotice => switch (core.fileError) {
    final code? when core.error != code => fileErrorText(code),
    _ => null,
  };

  /// A late insertion can move a network post to a different display ID
  /// and give its old one to another post. Bind gestures and outstanding
  /// changes to the signed event from the start.
  String? messageId(Row row) => core.networkId == null ? row.id : row.eventId;

  // Each network event identifies just one position per snapshot. Share
  // the lookup across visible excerpts, drafts and reaction chips.
  List<Row>? _indexedRows;
  Map<(String, String), Row> _events = const {};

  Row? messageRow(String chat, String msg) => _message(chat, msg);

  Row? _message(String chat, String msg) {
    if (core.networkId == null) return row(chat, msg);
    if (!identical(_indexedRows, core.rows)) {
      _indexedRows = core.rows;
      _events = {
        for (final r in core.rows)
          if (r.gap == null)
            if (r.eventId case final event?) (r.chat, event): r,
      };
    }
    return _events[(chat, msg)];
  }

  bool _takesReply(Row row) =>
      row.gap == null &&
      row.status != 'rejected' &&
      (row.file != null ||
          row.files.isNotEmpty ||
          row.text.trim().isNotEmpty ||
          (row.outside?.lines.isNotEmpty ?? false)) &&
      isMessageId(row.eventId ?? '');

  /// Look up excerpts in the current log, independent of write access.
  Row? replyTarget(String chat, String? msg) {
    if (msg == null) return null;
    final target = _message(chat, msg);
    if (target == null || core.networkId == null) return target;
    return _takesReply(target) ? target : null;
  }

  ReplyPause? _replyRestriction(String chat) {
    if (core.networkId == null) {
      return canShare(chat) ? null : ReplyPause.disabled;
    }
    if (!canSendText(chat)) return ReplyPause.readOnly;
    if (!core.replies || core.textOnly || chat == safeChannel.id) {
      return ReplyPause.disabled;
    }
    return null;
  }

  bool canReply(Row row) =>
      _replyRestriction(row.chat) == null &&
      (core.networkId == null || _takesReply(row) && canCompose(row.chat));

  /// Recheck even after Send: a checkpoint may be overtaken by a new
  /// view. Leaving the pane alone does not retract an explicit Send.
  ReplyPause? replyPause(String chat, DraftCopy copy) {
    final quote = copy.draft.quote;
    if (quote == null) return null;
    if (copy.legacyQuote) return ReplyPause.legacy;
    if (_replyRestriction(chat) case final reason?) return reason;
    if (core.networkId != null && replyTarget(chat, quote) == null) {
      return ReplyPause.missing;
    }
    return null;
  }

  /// Whether the local member reacts to [messageId] [msg] with [emoji],
  /// counting changes the core has not answered yet.
  bool reacted(String chat, String msg, String emoji) {
    var mine = _message(chat, msg)?.reactions[emoji]?.mine ?? false;
    for (final r in reacting.values) {
      if (r.chat == chat && r.msg == msg && r.emoji == emoji) mine = r.want;
    }
    return mine;
  }

  /// Peers can queue reactions offline, but not on a rejected post.
  /// Whether the person may edit or delete this message.
  bool canChange(Row row) =>
      coreStopped == null &&
      core.changesPosts &&
      row.outgoing &&
      row.status != 'rejected' &&
      isMessageId(row.eventId ?? '') &&
      visible(row.chat) &&
      canSendText(row.chat) &&
      !_saving(row);

  /// An edit would drop a part of the text that this version cannot show.
  bool canEdit(Row row) => canChange(row) && !row.textNewer;

  /// An answer about this message is still to come.
  bool _saving(Row row) {
    final e = convs[row.chat]?.editing;
    return e != null && e.sent != null && e.msg == row.eventId;
  }

  bool canReact(Row row) {
    if (row.gap != null || coreStopped != null || core.textOnly) return false;
    if (core.networkId != null) {
      final event = row.eventId;
      return core.reactions == true &&
          row.chat != safeChannel.id &&
          canSendText(row.chat) &&
          visible(row.chat) &&
          row.status != 'rejected' &&
          event != null &&
          isMessageId(event);
    }
    return canShare(row.chat) &&
        (core.simulated ||
            (core.reactions == true && row.status != 'rejected'));
  }

  /// Every text that is here alone, or perhaps so.
  List<Unsent> get unsent => [
    for (final post in pending.values)
      (
        title: '${labelName(post.chat)} · Pending · May already be posted',
        text: post.draft,
      ),
    for (final MapEntry(key: chat, value: c) in convs.entries)
      for (final copy in [c.composer, ...c.copies])
        if (copy.draft.text.isNotEmpty)
          (
            title: copy.postId == null
                ? '${labelName(chat)} · Unsent'
                : '${labelName(chat)} · Not confirmed · May already be posted',
            text: copy.draft.text,
          ),
    for (final MapEntry(key: (chat, _), value: edit) in unsavedEdits.entries)
      (
        title:
            '${labelName(chat)} · Edit of a message · '
            '${edit.action == null ? 'Not saved' : 'May already be saved'}',
        text: edit.text,
      ),
  ];

  /// Whether words of the person wait here, unsent. [flagged] wins over it.
  bool waiting(String id) {
    final c = conv(id);
    return activeChat != id &&
        !flagged(id) &&
        (c.draft.isNotEmpty || c.box.text.isNotEmpty || c.copies.isNotEmpty);
  }

  /// Whether a message of this conversation was not sent: a row says so, or
  /// its text came back to the drafts.
  bool flagged(String id) =>
      [conv(id).saved(core), ...conv(id).copies].any((d) => d.postId != null) ||
      core.rows.any(
        (r) =>
            r.chat == id &&
            r.outgoing &&
            !r.confirmed &&
            (r.status == 'unconfirmed' || r.status == 'rejected'),
      );

  // A temporary focus while the saved destination is being checked
  // must not acknowledge anything on the person's behalf.
  bool _reading(String id) =>
      windowFocused &&
      dialog == null &&
      !drawerOpen &&
      activeChat == id &&
      (_restoring?.keepFocus != null ||
          !(_restoring?.waiting.contains(core.paneLayout?.focus) ?? false));

  /// W10: only reading at the end clears the unread count.
  bool readable(String id) {
    if (!_reading(id) || !conv(id).atEnd) return false;
    final page = core.discordChannels?[id];
    return page == null || page.loaded && page.newer == null;
  }

  bool canReportEdits(String id) =>
      core.networkId != null &&
      coreStopped == null &&
      listed(id) &&
      _reading(id) &&
      !loading(id);

  /// A reader of older history can see an event without reading to the end.
  bool canReportDisplay(String id) =>
      canReportEdits(id) &&
      // The messages above were never on the screen.
      !conv(id).jumped &&
      // What is unread among the later messages is not known here.
      core.loadedPart(id)?.hasNewer != true;

  /// Whether the rows here are not yet those that were asked for.
  bool loading(String id) {
    final part = core.loadedPart(id);
    final Conv(:at, :limit) = conv(id);
    return part != null &&
        (part.at != at || limit != null && part.limit != limit);
  }

  /// What names [row] as the end of what was seen, if it can be the end. A
  /// core with windows takes the place of any row: also one that cannot be
  /// shown was looked at.
  String? endAt(Row row) => core.opensWindows
      ? row.place
      : row.gap == null
      ? row.eventId
      : null;

  /// Compare positions, not event IDs or indices from a previous snapshot.
  /// A gap with an event ID can still anchor the old position after expiry.
  bool shouldReportDisplay(Row row) {
    final event = endAt(row);
    if (event == null || !canReportDisplay(row.chat)) return false;
    final c = conv(row.chat);
    if (core.opensWindows) {
      if ((chat(row.chat)?.unread ?? 0) == 0 || !core.rows.contains(row)) {
        return false;
      }
      final arrival = core.arrivalOf(row.chat);
      return arrival != null &&
          ((event, arrival) != (c.displayed, c.displayedArrival) ||
              c.displayFailedAt != null && c.displayFailedAt != core.rev);
    }
    if (event == c.displayed &&
        (c.displayFailedAt == null || c.displayFailedAt == core.rev)) {
      return false;
    }
    for (final entry in core.rows.reversed) {
      if (entry.chat != row.chat) continue;
      if (entry == row) return true;
      if (c.displayed != null && entry.eventId == c.displayed) return false;
    }
    return false; // a callback from an old view
  }

  bool _exactMatch(Chat c, String q) {
    final number = numbers[c.id];
    final name = c.name.toLowerCase();
    return c.id.toLowerCase() == q ||
        number != null && (q == '$number' || q == '0$number' && number < 10) ||
        name == q ||
        name == '#$q' ||
        name == '@$q';
  }

  /// The conversations offered by the picker, best match first.
  List<Chat> get pickerMatches => switch (dialog) {
    PickerDialog d => _matches(d),
    _ => const [],
  };

  List<Chat> _matches(PickerDialog d) {
    if (d.filter != PickerFilter.all &&
        d.filter != PickerFilter.channels &&
        d.filter != PickerFilter.people) {
      return const [];
    }
    final q = d.query.trim().toLowerCase();
    final folded = foldName(q);
    final exact = <Chat>[];
    final partial = <Chat>[];
    final aliases = <Chat>[];
    final candidates = sidebarOrder;
    if (d.filter != PickerFilter.channels && core.messagesPeople) {
      final existing = {
        for (final c in candidates) c.person == null ? c.id : '@${c.person}',
      };
      for (final account in _activeAccounts.keys) {
        if (canMessage(account) && !existing.contains('@$account')) {
          candidates.add(_directChat('@$account'));
        }
      }
    }
    for (final c in candidates) {
      if (d.filter == PickerFilter.people && !c.isDm ||
          d.filter == PickerFilter.channels && c.isDm) {
        continue;
      }
      if (d.beside && c.id == activeChat) continue;
      if (_exactMatch(c, q)) {
        exact.add(c);
      } else if (c.name.toLowerCase().contains(q)) {
        partial.add(c);
      } else if (core.networkId != null &&
          folded.isNotEmpty &&
          (c.searchKey ?? foldName(c.name)).contains(folded)) {
        aliases.add(c);
      }
    }
    return exact
      ..addAll(partial)
      ..addAll(aliases);
  }

  // A live directory can reorder, rename or withdraw the best match
  // between the last keystroke and Enter. Require an explicit choice
  // rather than silently switching to a different result.
  String? _pickerTarget(PickerDialog d, List<Chat> matches) {
    if (matches.isEmpty) return null;
    final q = d.query.trim().toLowerCase();
    // A compatibility spelling can reveal a result but cannot address it.
    if (matches.length == 1) {
      final only = matches.single;
      return _exactMatch(only, q) || only.name.toLowerCase().contains(q)
          ? only.id
          : null;
    }
    if (_exactMatch(matches[1], q)) return null;
    return core.networkId == null || _exactMatch(matches.first, q)
        ? matches.first.id
        : null;
  }

  String? pickerTarget(List<Chat> matches) {
    final d = dialog;
    if (d is! PickerDialog) return null;
    final target = _pickerTarget(d, matches);
    return core.networkId == null || target == d.target ? target : null;
  }
}

/// Where the strip of [sp] is scrolled to in a window [fit] columns
/// wide: where it was, moved only as far as brings the focused column on
/// screen and leaves no gap at the right.
int _first(Space sp, int fit) => min(
  max(min(sp.first, sp.focus), sp.focus - fit + 1),
  max(0, sp.columns.length - fit),
);

/// The text shown beside a row for its delivery state, or null for none.
/// Built from the independent facts first, so an unknown `status` from a
/// newer core still reads correctly.
String? deliveryLabel(Row row) {
  if (!row.outgoing) return null;
  if (row.confirmed && row.viaCourier) return 'Delivered via courier';
  if (row.device) return 'Delivered to device';
  if (row.history) return 'Retained';
  if (row.peer) return 'Sent to a peer';
  if (row.undeliverable) {
    return row.reason ?? 'Delivery uncertain. This message cannot be retried.';
  }
  if (row.courier case final copy? when row.status == 'queued') {
    switch (copy.state) {
      case 'deposited':
        return 'Deposited with ${copy.count} of 2 couriers';
      case 'expired':
        return 'Courier copy expired';
      case 'unavailable':
        return 'Courier unavailable';
    }
  }
  return switch (row.status) {
    'checking' => null, // A verified window has no delivery evidence.
    'queued' => 'Queued on this device',
    'sending' => row.attempt > 1 ? 'Retrying…' : 'Sending…',
    'unconfirmed' => 'No confirmation',
    'rejected' => 'Not sent: ${row.reason ?? 'rejected'}',
    final other => other,
  };
}

// Events.

sealed class UiEvent {
  const UiEvent();
}

class CoreSnapshot extends UiEvent {
  /// The window keeps what it is shown, so it is never shown what only
  /// the account screen may have.
  CoreSnapshot(Snapshot snapshot, {this.located})
    : preview = snapshot.filePreview,
      snapshot = snapshot.settled;
  final Snapshot snapshot;
  final String? preview;

  /// A player open has its own consumer. It releases the card but must
  /// never launch an external application or expose a path here.
  final int? located;
}

/// The film is called so now, or there is none any more and its pane goes.
class FilmNamed extends UiEvent {
  const FilmNamed(this.name);
  final String? name;
}

class ReviewDrafts extends UiEvent {
  const ReviewDrafts();
}

class CopyRecovered extends UiEvent {
  const CopyRecovered(this.row);
  final RecoveredText row;
}

class OpenNetworkSetup extends UiEvent {
  const OpenNetworkSetup({this.alerts = false});
  final bool alerts;
}

class RecognizeSignIn extends UiEvent {
  const RecognizeSignIn(this.grant);
  final String grant;
}

class DismissHomeNotice extends UiEvent {
  const DismissHomeNotice(this.database);
  final String database;
}

class DiscardRecovered extends UiEvent {
  const DiscardRecovered(this.review);
  final String review;
}

class ManageDevices extends UiEvent {
  const ManageDevices();
}

class OpenNewChannel extends UiEvent {
  const OpenNewChannel();
}

class ChannelNameChanged extends UiEvent {
  const ChannelNameChanged(this.name);
  final String name;
}

class CreateChannel extends UiEvent {
  const CreateChannel();
}

class ShowStatus extends UiEvent {
  const ShowStatus(this.message);
  final String message;
}

/// A network post lost permission or its fresh ID while waiting to send.
class SubmitWithheld extends UiEvent {
  const SubmitWithheld(this.seq);
  final int seq;
}

/// The core exited or could not be started.
class CoreStopped extends UiEvent {
  const CoreStopped(this.reason);
  final String reason;
}

class Escape extends UiEvent {
  const Escape();
}

class OpenSettings extends UiEvent {
  const OpenSettings();
}

/// Opens a folder of this computer in its file manager.
class ShowOwnFolder extends UiEvent {
  const ShowOwnFolder(this.path);
  final String path;
}

class OpenOverview extends UiEvent {
  const OpenOverview();
}

/// The item showing [chat] was chosen in Overview.
class OverviewChoose extends UiEvent {
  const OverviewChoose(this.chat);
  final String chat;
}

class OpenPicker extends UiEvent {
  const OpenPicker({
    this.beside = false,
    this.filter = PickerFilter.all,
    this.chat,
  });
  final PickerFilter filter;
  final bool beside;

  /// See [PickerDialog.chat].
  final String? chat;
}

class PickerQuery extends UiEvent {
  const PickerQuery(this.query, {this.filter});
  final String query;
  final PickerFilter? filter;
}

typedef LogPosition = ({bool event, String id});

class FindInChat extends UiEvent {
  const FindInChat(
    this.chat, {
    this.query = '',
    this.target,
    this.beside = false,
  });
  final String chat;
  final String query;
  final LogPosition? target;
  final bool beside;
}

/// Chooses [chat] in the picker, or its first match when null (Enter).
class PickerChoose extends UiEvent {
  const PickerChoose({this.chat, this.beside = false});
  final String? chat;
  final bool beside;
}

class OpenAccount extends UiEvent {
  const OpenAccount();
}

class OpenLink extends UiEvent {
  const OpenLink(this.url);
  final String url;
}

class LinkFailed extends UiEvent {
  const LinkFailed(this.url);
  final String url;
}

sealed class ChannelInput extends UiEvent {
  const ChannelInput(this.scope);
  final ChannelScope scope;
}

class ToggleChannelOption extends ChannelInput {
  const ToggleChannelOption(super.scope, this.chat, this.option, {this.target});
  final String chat;
  final ChannelOption option;

  /// The choice offered when the menu opened, even if the initial load
  /// finishes before the person chooses it.
  final bool? target;
}

/// Dim a chat in a core that keeps this, see [Snapshot.keepsFlags].
class SetChatDim extends UiEvent {
  const SetChatDim(this.scope, this.chat, {required this.on});
  final ChannelScope scope;
  final String chat;
  final bool on;
}

/// What is announced in a chat, or without one in all channels that have no
/// choice of their own. No [level] takes that choice back.
class SetAlertLevel extends UiEvent {
  const SetAlertLevel(this.scope, this.chat, this.level);
  final ChannelScope scope;
  final String? chat;
  final AlertLevel? level;
}

class SetExternalMedia extends ChannelInput {
  const SetExternalMedia(super.scope, this.enabled);
  final bool enabled;
}

class SetVoiceEffect extends ChannelInput {
  const SetVoiceEffect(super.scope, this.effect, this.enabled);
  final VoiceEffect effect;
  final bool enabled;
}

/// Both switches change together, including when the first read comes late.
class SetNoiseChoice extends ChannelInput {
  const SetNoiseChoice(super.scope, this.choice);
  final NoiseChoice choice;
}

class SetFilmVolume extends ChannelInput {
  const SetFilmVolume(super.scope, this.level);
  final int level;
}

class SetFilmSound extends ChannelInput {
  const SetFilmSound(super.scope, this.language);
  final String language;
}

class SetFilmSubtitles extends ChannelInput {
  const SetFilmSubtitles(super.scope, this.changes);
  final SubtitleChoices changes;
}

class SetSpeechMark extends ChannelInput {
  const SetSpeechMark(super.scope, this.mark);

  /// Null: automatic.
  final int? mark;
}

class SetChatFont extends ChannelInput {
  const SetChatFont(super.scope, {required this.variableWidth});
  final bool variableWidth;
}

class SetLineChoice extends ChannelInput {
  const SetLineChoice(super.scope, this.choice, this.value);
  final LineChoice choice;
  final bool? value;
}

/// "You are no longer an admin." was read.
class NoLongerAdminRead extends ChannelInput {
  const NoLongerAdminRead(super.scope);
}

/// What a notification does on this device. Only the given choice changes.
class SetMessageAlerts extends ChannelInput {
  const SetMessageAlerts(super.scope, {this.sound, this.text, this.hideOffer});
  final bool? sound;
  final bool? text;
  final bool? hideOffer;
}

/// The latest result for this opening of the profile. A failed read has
/// no choices to install: keep any changes made while it was in progress.
class ChannelPreferencesReceived extends ChannelInput {
  const ChannelPreferencesReceived(super.scope, this.choices, {this.error});
  final ChannelPreferences? choices;
  final String? error;
}

class JumpStart extends UiEvent {
  const JumpStart();
}

class JumpDigit extends UiEvent {
  const JumpDigit(this.digit, {this.beside = false});
  final int digit;
  final bool beside;
}

/// Any other key was pressed while waiting for jump digits.
class JumpCancel extends UiEvent {
  const JumpCancel();
}

class JumpTimeout extends UiEvent {
  const JumpTimeout(this.token);
  final int token;
}

enum Nav { previousChannel, nextChannel, nextUnread, lastBuffer, back, forward }

class Navigate extends UiEvent {
  const Navigate(this.nav);
  final Nav nav;
}

/// The log of [chat] was scrolled by the person.
class Scrolled extends UiEvent {
  const Scrolled(this.chat, {required this.atEnd});
  final String chat;
  final bool atEnd;
}

/// The log of [chat] is near the end of its rows, or has left the latest one.
/// [middle] is the place of the row in the middle of the [count] on screen, or
/// null at the latest message.
class LoadAround extends UiEvent {
  const LoadAround(this.chat, this.middle, this.count);
  final String chat;
  final String? middle;
  final int count;
}

/// Reads the rows of [chat] once more after a failure.
class LoadAgain extends UiEvent {
  const LoadAgain(this.chat);
  final String chat;
}

/// The last network event at least partly visible in the painted log.
class Displayed extends UiEvent {
  const Displayed(this.row);
  final Row row;
}

/// The button of the spoiler that begins at [start] in the text of [row].
class ToggleSpoiler extends UiEvent {
  const ToggleSpoiler(this.row, this.start);
  final Row row;
  final int start;
}

/// The "N new messages" control of [chat] was chosen.  Whoever chooses
/// it is reading that item, so the item becomes the active one.
class JumpToLatest extends UiEvent {
  const JumpToLatest(this.chat);
  final String chat;
}

class BrowseDiscord extends UiEvent {
  const BrowseDiscord(this.history, this.direction, {this.chat = '#general'});
  final String chat;
  final DiscordHistory history;
  final DiscordDirection direction;
}

/// A notification of [chat] was clicked, which was about the message [id].
class OpenMessage extends UiEvent {
  const OpenMessage(this.chat, this.id);
  final String chat;
  final String? id;
}

class DiscordRevealed extends UiEvent {
  const DiscordRevealed(this.id);
  final String id;
}

/// Whether the last message sound failed. The first one that plays ends it.
class SoundReported extends UiEvent {
  const SoundReported({required this.silent});
  final bool silent;
}

class WindowFocusChanged extends UiEvent {
  const WindowFocusChanged(this.focused, {this.hidden = false});
  final bool focused;
  final bool hidden;
}

/// The window now fits [fit] columns side by side, each showing [lines]
/// lines of log when it holds one item.
class ViewportChanged extends UiEvent {
  const ViewportChanged({
    required this.fit,
    required this.lines,
    this.mentions = false,
  });
  final bool mentions;
  final int fit;
  final int lines;
}

class ShowNotes extends UiEvent {
  const ShowNotes(this.chat);
  final String chat;
}

class ShowCalendar extends UiEvent {
  const ShowCalendar(this.chat, {required this.time});
  final String chat;
  final CalendarMoment time;
}

class Schedule extends UiEvent {
  const Schedule(this.view, this.action);
  final CalendarDialog view;
  final CalendarAction action;
}

class CalendarSave extends UiEvent {
  const CalendarSave(this.view, this.draft);
  final CalendarDialog view;
  final String draft;
}

class DrawerChanged extends UiEvent {
  const DrawerChanged(this.open);
  final bool open;
}

/// Asks the core to do [op], one of its card's controls, with a file.
class FileAct extends UiEvent {
  const FileAct(this.file, this.op, {this.folderRevision, this.folderDialog});
  final FileKey file;
  final String op;
  final String? folderRevision;
  final FolderDialog? folderDialog;
}

class ShowFileImage extends UiEvent {
  const ShowFileImage(this.card);
  final FileRow card;
}

class HideFileImage extends UiEvent {
  const HideFileImage(this.seq, {this.remember = true});
  final int seq;
  final bool remember;
}

class ShowSavedFolder extends UiEvent {
  const ShowSavedFolder(this.card);
  final FileRow card;
}

/// Opens the list of the files shared in [chat].
class ShowFiles extends UiEvent {
  const ShowFiles(this.chat, {this.first});
  final String chat;
  final FileKey? first;
}

/// Goes to the chat of a file and brings its post into view (W02).
/// Asked again, it shows the same card again.
class RevealFile extends UiEvent {
  const RevealFile(this.file);
  final FileKey file;
}

/// The log has brought into view what request [token] asked for.
class FileRevealed extends UiEvent {
  const FileRevealed(this.token);
  final int token;
}

/// Asks to offer a file of this device in [chat].
class AttachFile extends UiEvent {
  const AttachFile(this.chat, {this.paths, this.afterwards = false});
  final String chat;
  final List<String>? paths;

  /// The person may be elsewhere by now, and stays there.
  final bool afterwards;
}

/// What came from the clipboard or another window and is no file.
class AttachLoose extends UiEvent {
  const AttachLoose(
    this.chat,
    this.files, {
    required this.nowMs,
    this.afterwards = false,
  });
  final String chat;
  final List<LooseFile> files;
  final int nowMs;
  final bool afterwards;
}

/// Nothing was taken for [chat], and why.
class FilesRefused extends UiEvent {
  const FilesRefused(this.chat, this.reason, {this.afterwards = false});
  final String chat, reason;
  final bool afterwards;
}

/// Send the waiting picture [use] with its place and camera data, or without
/// them again.
class UseOriginal extends UiEvent {
  const UseOriginal(this.use, {required this.original});
  final FileUse use;
  final bool original;
}

/// The answer for a file of [UiState.undecided].
class DecideOriginal extends UiEvent {
  const DecideOriginal(this.id, {required this.send});
  final int id;
  final bool send;
}

/// Fetch a picture to show it. [unasked]: no person asked, so once a run.
class ShowFile extends UiEvent {
  const ShowFile(this.row, this.part, {this.unasked = false});
  final Row row;
  final int part;
  final bool unasked;
}

class NotAPicture extends UiEvent {
  const NotAPicture(this.hash);
  final String hash;
}

class OpenPicture extends UiEvent {
  const OpenPicture(this.row, this.part);
  final Row row;
  final int part;
}

/// The buttons of a file of a message, or of one that waits.
class SaveFile extends UiEvent {
  const SaveFile(this.row, this.part);
  final Row row;
  final int part;
}

/// The person does not wait for a file of [UiState.adding].
class LeaveOut extends UiEvent {
  const LeaveOut(this.id);
  final int id;
}

/// The person does not wait until a message of [UiState.held] goes.
class TakeBack extends UiEvent {
  const TakeBack(this.id);
  final String id;
}

class CancelFile extends UiEvent {
  const CancelFile(this.use);
  final FileUse use;
}

class Choosing extends UiEvent {
  const Choosing(this.open);
  final bool open;
}

/// The folder of a copy was not there. This asks for the file as [ShowFile]
/// does, without a new place, since any such wish lets the core look again.
class TrySaveAgain extends UiEvent {
  const TrySaveAgain(this.use);
  final FileUse use;
}

/// Asks for another folder; then its path; then the go-ahead.
class SaveElsewhere extends UiEvent {
  const SaveElsewhere(this.use);
  final FileUse use;
}

class SaveElsewherePath extends UiEvent {
  const SaveElsewherePath(this.path);
  final String path;
}

class ConfirmSaveElsewhere extends UiEvent {
  const ConfirmSaveElsewhere();
}

class ShowSavedFile extends UiEvent {
  const ShowSavedFile(this.use);
  final FileUse use;
}

class RemoveOffer extends UiEvent {
  const RemoveOffer(this.review, this.path);
  final FileOfferDialog review;
  final String path;
}

/// The path typed of a file to offer, and the go-ahead to offer it.
class OfferPath extends UiEvent {
  const OfferPath(this.path);
  final String path;
}

class ConfirmOffer extends UiEvent {
  const ConfirmOffer([this.review]);
  final FileOfferDialog? review;
}

/// Asks the core to stop the file command it is carrying out on disk,
/// if that is still the one sent as [seq].
class StopFileWork extends UiEvent {
  const StopFileWork(this.seq);
  final int seq;
}

/// The place typed for a copy of a file, and the go-ahead to save it.
class ExportPath extends UiEvent {
  const ExportPath(this.path);
  final String path;
}

class ConfirmExport extends UiEvent {
  const ConfirmExport();
}

/// Asks whether to watch [file] together; and puts the question away.
class HostFileOpened extends UiEvent {
  const HostFileOpened(this.file);
  final FileKey file;
}

class HostFileClosed extends UiEvent {
  const HostFileClosed();
}

/// Sends a command straight to the core: the connection switch and the
/// scenario controls that simulate network events.
class Inject extends UiEvent {
  const Inject(this.command, {this.locating}) : watchSource = null;
  const Inject.watch(this.command, this.watchSource, {this.locating});
  final Command command;
  final FileKey? locating;

  /// The view against which the room or player issued this command.
  final Snapshot? watchSource;

  bool permitsNetworkWatch(UiState s) {
    final view = s.core;
    if (watchSource != view) return false;
    final action = command.args['action'];
    final room = view.generalRoom;
    final restricted = !view.generalWatch || room?.localOnly == true;
    if (locating case final key?) {
      final card = s.file(key);
      return !restricted &&
          command.op == 'file' &&
          card != null &&
          s.canPlayFile(card) &&
          action is Map<String, Object?> &&
          action.length == 4 &&
          action['op'] == view.playerOp &&
          action['chat'] == key.chat &&
          action['sender'] == key.sender &&
          action['id'] == key.id;
    }
    if (command.op != 'watch' || action is! Map<String, Object?>) return false;
    final op = action['op'];
    if (op is! String || restricted && room?.localControl(op) != true) {
      return false;
    }
    if (op == 'host') {
      final media = action['media_id'];
      final chat = action['chat'];
      return chat is String &&
          media is String &&
          s.generalWatchFile(media, chat) != null;
    }
    return room != null &&
        room.allows(op) &&
        command.args['session'] == room.session &&
        command.args['revision'] == room.revision;
  }
}

// Effects.

sealed class Effect {
  const Effect();
}

class LaunchLink extends Effect {
  const LaunchLink(this.uri);
  final Uri uri;
}

class SendCommand extends Effect {
  const SendCommand(this.command, this.seq);
  final Command command;
  final int seq;
}

/// Show the person the copy of a file at [path], which they chose and
/// the core has saved there.  Never the file the core keeps: the path
/// an `open` is answered with is that of its only copy, which another
/// program could write over (`doc/files.md`).
class OpenFile extends Effect {
  const OpenFile(this.path);
  final String path;
}

/// Deliver [JumpTimeout] with [token] after [jumpWait].
class StartJumpTimer extends Effect {
  const StartJumpTimer(this.token);
  final int token;
}

const Duration jumpWait = Duration(milliseconds: 1800);

class Step {
  const Step(this.state, this.effects);
  final UiState state;
  final List<Effect> effects;
}

/// The transition function.  [state] is left untouched.
/// [calendarTime] refreshes an already open agenda. Without a new
/// reading, the agenda keeps the time from [ShowCalendar] or its last refresh.
Step step(
  UiState state,
  UiEvent event, {
  CalendarMoment? calendarTime,
  List<CommandRecipient>? recipients,
}) {
  final s = state.copy();
  if (recipients != null) s._acceptCommands(recipients);
  final effects = <Effect>[];
  // Personal presentation neither settles pending commands nor rechecks
  // reading. In particular a disk completion cannot send anything.
  if (event is ChannelInput) {
    _apply(s, event, effects);
    s._giveNumbers();
    return Step(s, effects);
  }
  if (calendarTime != null) {
    s.agenda?.time = calendarTime;
    if (event is CoreSnapshot) s._sortList(calendarTime);
  }
  _apply(s, event, effects);
  if (s.dialog is ExtensionDialog &&
      (s.coreStopped != null || s.core.identity != state.core.identity)) {
    s.dialog = null;
  }
  if (state._restoring case final restore?) {
    if (event is LayoutEvent ||
        event is Navigate ||
        s.dialog != null ||
        state.activeChat != s.activeChat ||
        state.core.layoutDatabase != s.core.layoutDatabase) {
      s._restoring = null;
    } else if (event is ComposerEvent) {
      // A draft or Send chooses the current pane, not a different
      // layout. Keep its siblings and never move focus when they arrive.
      s._restoring = (waiting: restore.waiting, keepFocus: s.activeChat);
    } else if ((event is CoreSnapshot || event is FoldersTold) &&
        (restore.waiting.any(s.comesBack) ||
            !restore.waiting.any(s.mayComeBack))) {
      _restorePanes(s, keepFocus: restore.keepFocus);
    }
  }
  s
    ..settleEdits()
    .._settleJumps();
  _settle(s);
  _settleCommands(state, s, event);
  _settleAppearance(state, s);
  if (s.activeChat case final active?
      when s.composes(active) && s._used.lastOrNull != active) {
    s._used = [
      for (final chat in s._used)
        if (chat != active) chat,
      active,
    ];
  }
  if ((s.finding?.chat ?? s.title?.chat) != s.activeChat ||
      s.dialog != null ||
      s.drawerOpen ||
      event is FocusItem ||
      event is SelectChat ||
      event is Reply ||
      event is JumpToLatest) {
    s
      ..finding = null
      ..title = null;
  }
  _settleTitle(s);
  if (s.activeChat != state.activeChat) s.convs[state.activeChat]?._endRecall();
  if (s.coreStopped == null &&
      (s.core.discordChannels != null || state.core.discordChannels != null)) {
    final before = state._discordPanes;
    final after = s._discordPanes;
    if (after.length != before.length ||
        after.indexed.any((entry) => before[entry.$1] != entry.$2)) {
      s._subscribing.add(s.nextSeq);
      _send(s, effects, Command.discordChannels(after));
    }
  }
  if (s.coreStopped == null && s.core.opensWindows) {
    for (final LayoutItem(chat: id) in s.visibleItems) {
      if (!s.listed(id)) continue;
      final c = s.conv(id);
      final part = s.core.loadedPart(id);
      if (part != null && part.badPlace && part.at == c.at) c.toLatest();
      final asked =
          s._askedRows[id] ?? (part == null ? null : (at: null, limit: null));
      if (asked != (at: c.at, limit: c.limit)) _ask(s, effects, id);
    }
    final looking = {
      if (s.windowFocused && s.dialog == null && !s.drawerOpen)
        for (final LayoutItem(:chat) in s.visibleItems)
          if (s.listed(chat)) chat,
    };
    final editing = {
      for (final LayoutItem(:chat) in s.visibleItems)
        if (s.listed(chat)) chat: ?s.conv(chat).editing?.msg,
    };
    if (!setEquals(looking, s._looking) || !mapEquals(editing, s._editing)) {
      s._looking = looking;
      s._editing = editing;
      s._subscribing.add(s.nextSeq);
      _send(s, effects, Command.looking([...looking], editing: editing));
    }
  }
  s._openSpoilers.removeWhere(
    (message, open) => !s._spoilersStay(message, open.$1),
  );
  _settleLibrary(state, s, effects);
  s._settleWriter(state);
  _settleFolders(state, s);
  _advanceFolderBatch(state, s, effects);
  _downloads(s, event, effects);
  if (!s.windowFocused && s._talking?.press.source != HoldSource.global) {
    _letGo(s, effects);
  }
  if (state.voice?.mine?.join != s.voice?.mine?.join ||
      !s.holdsToTalk ||
      event is DoVoice &&
          (event.deed is LeaveVoice || event.deed is ChooseWay)) {
    s._choosingTalk = false;
  }
  // The path typed for a file to share is dropped with its dialog, and
  // the dialog goes with the chat it was for and with the core.
  final review = switch (s.dialog) {
    final FileOfferDialog d => d,
    CourierDialog(:final offer) => offer,
    _ => null,
  };
  bool gone(FileOfferDialog d) =>
      s.coreStopped != null ||
      s.chat(d.chat) == null ||
      !s._fileChat(d.chat) ||
      s.isDirect(d.chat) && s.memberScope != state.memberScope ||
      d.selection != null &&
          (!s.canAttachIn(d.chat) || s.core.identity != state.core.identity);
  if (review case final d? when gone(d) || s.activeChat != d.chat) {
    s.dialog = null;
  }
  s.aside.removeWhere((_, d) => d is FileOfferDialog && gone(d));
  // Forget an unsent destination if a new view withdraws the action.
  // Once sent, wait for its receipt: the card may already be busy.
  if (s.dialog case FileExportDialog d
      when s.coreStopped != null ||
          event is CoreSnapshot && d.sent == null && s._exportCard(d) == null) {
    s.dialog = null;
  }
  if (s.dialog case NotesDialog(
    :final chat,
  ) when s.activeChat != chat || !s.listed(chat)) {
    s.dialog = null;
  }
  if (s.dialog case CalendarDialog(:final chat)
      when s.activeChat != chat ||
          !s.listed(chat) ||
          s.core.networkId != null && s.core.calendar == null) {
    s.dialog = null;
  }
  if (s.agenda case final form? when s.dialog is! CalendarDialog) {
    if (form.dirty && s.listed(form.chat)) {
      s.calendarDrafts[form.draft!] = form;
    }
    s.agenda = null;
    s.calendarRequests.removeWhere(
      (_, r) => r.action.chat == form.chat && !r.retain,
    );
  }
  if (s.dialog case final d? when d != state.dialog) {
    if (s.aside.remove(d.form) case final kept?) s.dialog = d._with(kept);
  }
  // A dialog owns the keyboard, even if opened by a click mid-jump.
  // Its first Cancel or Escape must close it.
  if (s.dialog != null) s.jump = null;
  if (s._findResult case final cached?
      when s.finding?.chat != cached.chat ||
          s.finding?.query != cached.query ||
          !identical(s.core.rows, cached.rows)) {
    s._findResult = null;
  }
  s
    .._settleSearch(state, effects)
    .._settleMentions(state, effects)
    .._settleFiles(effects);
  s
    .._findQuiet()
    .._giveNumbers();
  // W10: every change is followed by a recheck of the active item.
  final id = s.activeChat;
  if (id != null && !s.core.opensWindows && s.readable(id)) {
    s.convs[id]?.unread = 0;
  }
  return Step(s, effects);
}

void _ask(UiState s, List<Effect> effects, String chat) {
  final Conv(:at, :limit) = s.conv(chat);
  s._askedRows[chat] = (at: at, limit: limit);
  s._subscribing.add(s.nextSeq);
  _send(s, effects, Command.openWindow(chat, at: at, limit: limit));
}

void _send(UiState s, List<Effect> effects, Command c) {
  if (s.coreStopped != null) return;
  if (c.op == 'snapshot' && s._saveCommands == null) {
    s._commandRequest ??= s.nextSeq;
  }
  effects.add(SendCommand(c, s.nextSeq));
  s.nextSeq += 1;
}

void _browseDiscord(
  UiState s,
  List<Effect> effects,
  DiscordDirection direction,
) {
  final history = s.discordHistory;
  if (history == null || s.discordRequest != null) return;
  final edge = direction == DiscordDirection.older
      ? history.older
      : history.newer;
  if (edge == null) return;
  final cursor = direction == DiscordDirection.latest ? null : edge;
  final chat = s.activeChat!;
  s.discordRequest = (seq: s.nextSeq, chat: chat, direction: direction);
  _send(s, effects, Command.discordHistory(direction, cursor, chat: chat));
}

String _newId(UiState s) {
  String id;
  do {
    id = '${s.clientId}-${s.nextId++}';
  } while (s.recoveredPostIds.contains(id));
  return id;
}

enum _PostMatch {
  absent,
  uncertain,
  confirmed,
  undeliverable,
  conflict;

  bool get retryable => this == absent || this == uncertain;
}

extension _NetworkPosts on Snapshot {
  // Only General and its native channels share a writer's retry IDs.
  // A matching ID in another scope is a conflict, never a receipt.
  bool sameWriter(String a, String b) =>
      a == b || networkId != null && isPublicChannel(a) && isPublicChannel(b);

  // The driver reuses the signed record for an exact retry by this
  // device. An unsigned or disputed match permits that explicit retry,
  // but cannot by itself justify removing a recovered copy.
  _PostMatch matchPost(String chat, DraftCopy copy) {
    final id = copy.postId;
    if (id == null) return _PostMatch.absent;
    if (copy.legacyQuote) return _PostMatch.conflict;
    Row? match;
    for (final row in rows) {
      if (row.id != id || !sameWriter(chat, row.chat)) continue;
      if (row.chat == chat && row.outgoing && row.undeliverable) {
        return _PostMatch.undeliverable;
      }
      if (row.chat != chat ||
          match != null ||
          !row.outgoing ||
          row.status == 'rejected' ||
          row.file != null ||
          row.text != wellFormed(copy.draft.text) ||
          row.reply != null ||
          row.replyEvent != copy.draft.quote ||
          row.replyUnavailable && row.replyEvent == null) {
        return _PostMatch.conflict;
      }
      match = row;
    }
    if (match == null) return _PostMatch.absent;
    return match.eventId == null || match.disputed
        ? _PostMatch.uncertain
        : _PostMatch.confirmed;
  }

  bool posted(String chat, DraftCopy copy) =>
      matchPost(chat, copy) == _PostMatch.confirmed;
}

String _newPostId(UiState s, String chat) {
  if (s.core.networkId == null) return _newId(s);
  // A reused network ID names the earlier post; the next one may be
  // displayed as event:EVENT_ID and can't be matched to our command.
  var id = _newId(s);
  if (!s._hasPostId(chat, id)) return id;
  final taken = {
    for (final r in s.core.rows)
      if (s.core.sameWriter(chat, r.chat)) r.id,
  };
  while (taken.contains(id)) {
    id = _newId(s);
  }
  return id;
}

void _installView(UiState s, Snapshot snap) {
  if (s.baseline && s.core.identity != snap.identity) {
    s.convs[s.activeChat]?._endRecall();
    s._saveCommands = false;
    s._commandRequest = null;
    s._commands = const [];
  }
  if (s.core.localEndpoint != snap.localEndpoint ||
      s.core.remoteEndpoint != snap.remoteEndpoint) {
    if (s.dialog is CalendarDialog) s.dialog = null;
    s.agenda = null;
    s.calendarDrafts.clear();
    s.dismissedEvents.clear();
    s.calendarRequests.clear();
    s.catalogDrafts.clear();
    s.catalogNotice = null;
    s.catalogWaiting = null;
    s.catalogUnconfirmed = null;
  }
  s.calendarRequests.removeWhere(
    (key, _) => !snap.chats.any((c) => c.id == key.$1),
  );
  s.calendarDrafts.removeWhere(
    (_, form) => !snap.chats.any((c) => c.id == form.chat),
  );
  if (s.dismissedEvents.isNotEmpty && snap.calendarUsable) {
    s.dismissedEvents.retainAll({
      for (final row in snap.calendar!) row.bannerKey,
    });
  }
  s.catalogDrafts.removeWhere(
    (chat, _) => !snap.chats.any((c) => c.id == chat),
  );
  final known = {
    for (final r in s.core.rows)
      if (r.gap == null) (r.chat, r.id),
  };
  final listed = {for (final chat in snap.chats) chat.id};
  // Retention may drop the reported event altogether. Keep the boundary
  // at the last surviving predecessor rather than reporting it again.
  for (final MapEntry(key: chat, value: c) in s.convs.entries) {
    if (s.isNative(chat) && !listed.contains(chat)) c.unread = 0;
    final displayed = c.displayed;
    // A place stays good when its row is gone.
    if (displayed == null ||
        snap.opensWindows ||
        snap.rows.any((r) => r.chat == chat && r.eventId == displayed)) {
      continue;
    }
    final remaining = {
      for (final row in snap.rows)
        if (row.chat == chat) ?row.eventId,
    };
    c.displayed = s.core.rows
        .where((r) => r.chat == chat)
        .takeWhile((r) => r.eventId != displayed)
        .where((r) => remaining.contains(r.eventId))
        .lastOrNull
        ?.eventId;
    c.displayFailedAt = null;
  }
  final wasBaseline = s.baseline;
  // Replacing history (including restoring the latest window) is not
  // delivery of new messages. Native arrivals still count as usual.
  final previousChannels = s.core.discordChannels;
  final browsingDiscord =
      snap.discordChannels != null ||
      s.discordRequest != null ||
      s.core.discordHistory?.newer != null ||
      snap.discordHistory?.newer != null;
  if (snap.textOnly && !s.core.textOnly) s.previewEpoch++;
  s.core = snap.withoutCommandHistory;
  s.baseline = true;
  // A newer directory can withdraw the file being revealed. A replay
  // cannot cancel navigation that started after that view arrived.
  if (s.reveal case final wanted? when s.file(wanted) == null) s.reveal = null;
  s.revealDiscord.removeWhere(
    (chat, id) =>
        snap.discordChannels?[chat]?.loaded != false &&
        !snap.rows.any((r) => r.chat == chat && r.id == id),
  );

  for (final c in snap.chats) {
    final conv = s.convs.putIfAbsent(c.id, Conv.new);
    // A number that the core does not know, as while a chat is prepared, is
    // not shown.
    final unread = snap.opensWindows ? c.unread ?? 0 : conv.unread;
    conv.unread = unread;
    if (snap.networkId != null) s.reconcilePosts(c.id);
  }
  s
    .._findQuiet()
    ..numberChats();
  if (s.activeItem == null && snap.networkId == null) {
    // In a pair the public channel is never the default. A network
    // window waits for its own channel preferences before opening a chat.
    final first = snap.chats.where((c) => c.id != safeChannel.id).firstOrNull;
    if (first != null) _select(s, first.id, beside: false);
  }

  if (wasBaseline && !snap.opensWindows) {
    // Directory counts include tombstones. Loading, paging or renaming a
    // channel doesn't count as a new delivery; neither does an edit.
    final channels = snap.discordChannels;
    if (previousChannels != null && channels != null) {
      for (final MapEntry(:key, :value) in channels.entries) {
        final delta = value.count - (previousChannels[key]?.count ?? 0);
        final c = s.convs[key]!;
        c.unread = (c.unread + delta).clamp(0, value.count);
      }
      for (final id in previousChannels.keys) {
        if (!channels.containsKey(id)) s.convs[id]?.unread = 0;
      }
    }
    for (final r in snap.rows) {
      if (r.gap == null &&
          !(browsingDiscord && r.discord != null) &&
          !r.outgoing &&
          !r.alreadyDisplayed &&
          !known.contains((r.chat, r.id))) {
        // A delayed DM can sort before the reported end. Let the next
        // painted viewport report that same end again to release capacity.
        if (s.isDirect(r.chat) && r.late) s.convs[r.chat]?.displayed = null;
        s.convs[r.chat]?.unread += 1;
      }
    }
  }
}

void _onSnapshot(
  UiState s,
  Snapshot snap,
  List<Effect> effects,
  String? preview,
) {
  // A stop ends this driver, even if a buffered answer has a newer view.
  // Only reopening the profile can reconcile uncertain edits and posts.
  if (s.coreStopped != null) return;
  final seq = snap.seq;
  // Revisions order views. Sequence numbers answer commands. Drivers
  // promise ordered output; defensively settle a receipt overtaken by
  // a push without replaying its old view or answering a command twice.
  final late = s.baseline && snap.rev <= s.core.rev;
  final changedProfile = s.baseline && snap.identity != s.core.identity;
  if (late && (seq == null || changedProfile)) {
    return;
  }
  // A Store belongs to one running core. Never bind a public composer,
  // pending submission or paired editor to a different network on a push.
  if (changedProfile && (s.core.networkId != null || snap.networkId != null)) {
    _apply(
      s,
      const CoreStopped('Chat identity changed. Reopen Lalia.'),
      effects,
    );
    return;
  }
  final watchNotice = snap.watchProbeFailure != null;
  final folderReply = seq != null && seq == s.folderSeq;
  final libraryReply = _libraryReply(s, snap, late: late);
  if (!late) {
    if (changedProfile) {
      _disarmTalk(s, effects);
      s._choosingTalk = false;
      s.previewEpoch++;
      s.channelPrefs = const ChannelPreferences();
      s.themeTrial = null;
      s._previousTheme = null;
      s._themePath = null;
      s.channelError = null;
    }
    s._cleanReviewPush =
        snap.library?.review != null &&
        seq == null &&
        snap.error == null &&
        snap.fileError == null &&
        !watchNotice;
    _installView(
      s,
      watchNotice || libraryReply || folderReply ? snap.unprompted : snap,
    );
    if (s.isAdmin ?? false) {
      s.channelPrefs = s.channelPrefs.copyWith(admin: true);
    }
    // A network card keeps its local controls while busy. Forget the
    // launch intent on withdrawal, even if the final export succeeded
    // and the same card returns before its receipt.
    if (s.dialog case FileExportDialog d
        when s.core.networkId != null &&
            d.sent != null &&
            s._exportCard(d) == null) {
      s.dialog = null;
    }
    _checkBlockReview(s);
  }
  // Retire withdrawn requests before accepting a reply. A returning card
  // needs fresh verification, even if its digest did not change.
  for (final image in s._images.values.toList()) {
    final card = image.card;
    final current = s._media.files[card.id];
    if (current == null ||
        !UiState._sameFile(card, current) ||
        !s.canPreviewImage(current)) {
      s._images.remove(card.id);
    } else if (seq == image.seq && image.hex == null) {
      if (late || snap.error != null || snap.fileError != null) {
        s._images.remove(card.id);
        s._hiddenImages.add(card.id);
      } else {
        s._images[card.id] = (
          seq: image.seq,
          card: card,
          hex: preview?.length == card.blob.size * 2 ? preview : '',
        );
      }
    }
  }
  if (s._copies.isNotEmpty) {
    final cards = {for (final f in s.searchableFiles) keyOf(f): f};
    s._copies.removeWhere((key, saved) {
      final card = saved.file.folder ? s.folderFile(key) : cards[key];
      return changedProfile || card == null || s.savedPath(card) == null;
    });
  }
  if (s.completedDownload?.file case final key?
      when !s._copies.containsKey(key)) {
    s.completedDownload = null;
  }
  s._folderCopies.removeWhere(
    (key, _) => s.liveFolder(key.$1)?.revision != key.$2,
  );
  // An unsolicited push can overtake the directory reply. Settle this
  // receipt even then, without replacing the newer directory or losing
  // commands accepted while the request was outstanding.
  if (seq != null && s._commandRequest == seq) {
    s._commandRequest = null;
    if (snap.error == null) {
      final history = snap.commandHistory;
      if (history != null &&
          snap.networkId != null &&
          snap.localEndpoint != null &&
          !snap.simulated &&
          snap.remoteEndpoint == null) {
        s._saveCommands = true;
        for (final entry in s._commands) {
          s._savingCommands.add(s.nextSeq);
          _send(s, effects, Command.rememberCommand(entry));
        }
        s._commands = _restoreCommands([...history, ...s._commands]);
      } else {
        s._saveCommands = false;
      }
    }
  }
  if (s.discordRequest case final request? when request.seq == seq) {
    s.discordRequest = null;
    final chat = request.chat;
    if (snap.error == null &&
        s.listed(chat) &&
        s._history(s.core, chat) != null &&
        (!late || s._history(snap, chat) == s._history(s.core, chat))) {
      final latest = request.direction == DiscordDirection.latest;
      final rows = s.core.rows.where(
        (r) => r.chat == chat && r.discord != null,
      );
      // Land beside the boundary just crossed, even when the page lies
      // many screens above the end of the native conversation.
      final target = switch (request.direction) {
        DiscordDirection.older => rows.lastOrNull?.id,
        DiscordDirection.newer => rows.firstOrNull?.id,
        DiscordDirection.latest => null,
      };
      if (target == null) {
        s.revealDiscord.remove(chat);
      } else {
        s.revealDiscord[chat] = target;
      }
      if (latest || target != null) s.conv(chat).atEnd = latest;
    }
  }
  if (folderReply) {
    s.folderSeq = null;
    final refusal = _folderRefusal(snap);
    if (s.folderBatch?.sent == seq && (refusal != null || late)) {
      s.folderBatch = null;
    }
    if ((s.dialog is FolderDialog || s.dialog is SettingsDialog) &&
        s.hasFolders(s.folderChat ?? '')) {
      s.folderError = refusal;
    } else if (refusal != null) {
      s.lastError = refusal;
    }
  }
  final calendarReceipt = _calendarSnapshot(s, snap, late: late);

  // Keep the operation for a correlated refusal even if the work ended.
  final stopping = s.stopping.containsKey(seq);
  if (s.dialog case PictureDialog d when s.pictureRow(d) == null) {
    s.dialog = null;
  }
  if (!late) {
    s.stopping.removeWhere((_, target) => snap.filePending?.seq != target);
  }
  final error = snap.error;
  if (s.catalogUnconfirmed case final lost? when lost.seq == seq) {
    s.catalogUnconfirmed = null;
    final result = snap.error == null
        ? 'Saved here.'
        : catalogErrorText(snap.error!);
    s.catalogNotice = '${lost.chat} · $result Check the list.';
    return;
  }
  if (s.catalogWaiting case final d? when d.sent == seq) {
    _catalogLate(s, d, snap);
    return;
  }
  // A lost capability ends the wait, not the draft. We cannot infer
  // successful publication from a snapshot without a correlated answer.
  if (s.catalogWaiting case final d? when !d._samePair(s)) {
    _catalogLost(s, d);
    s.catalogWaiting = null;
  }
  if (s.dialog case CatalogDialog d when !late || d.sent == seq) {
    _catalogSnapshot(s, d, effects, snap);
    // A catalog answer belongs to its dialog, not to the chat.
    if (d.sent != null && d.sent == seq) return;
  }
  // Background work can neither refuse a successful post nor clear an
  // unrelated problem the person needs to see.
  if (seq != null) {
    if (s._blockRequest case (
      seq: final pending,
      :final review,
    ) when pending == seq) {
      s._blockRequest = null;
      _blockReply(s, review, snap);
      return;
    }
    if (s._courierRequest case (
      seq: final pending,
      :final change,
    ) when seq == pending) {
      s._courierRequest = null;
      _courierReply(s, effects, change, snap);
      return;
    }
    if (s._savingCommands.remove(seq)) {
      if (snap.error != null) {
        s._saveCommands = false;
        s.lastError ??= 'Could not save command history on this device.';
      }
      return;
    }
    if (s._renaming case final r? when r.seq == seq) {
      s._renaming = null;
      final confirmed = snap.error == null && snap.selfNameSet == r.name;
      s.convs[r.chat]?._finishRename(r, confirmed: confirmed);
      if (!confirmed) {
        s._problem(
          snap.error ?? 'Name change could not be confirmed.',
          _Problem.rename,
        );
      } else if (s._refusal?.source == _Problem.rename) {
        s.lastError = null;
      }
      return;
    }
    if (s._startingChat case final asked? when asked.seq == seq) {
      s._startingChat = null;
      final chat = s.privateChat(asked.account);
      if (error != null || chat == null) {
        final reason = error ?? 'The private chat could not be confirmed.';
        s._problem(reason, _Problem.creation);
      } else if (s.dialog == null && s.activeChat == asked.from) {
        _select(s, chat.id, beside: asked.beside);
      }
      return;
    }
    if (s._asked<PollDialog>((d) => d.sent == seq) case final d?) {
      _pollAnswered(s, d, snap);
      return;
    }
    if (s.dialog case PostDialog d when d.sent == seq) {
      s.dialog = error == null ? null : d._refused(error);
      return;
    }
    if (_editAnswered(s, seq, snap, effects)) return;
    if (s.dialog case ChannelDialog d when d.sent == seq) {
      s.dialog = error == null ? null : d._refused(error);
      return;
    }
    if (s.title case final d? when d.sent == seq) {
      s.title = error == null ? null : d._refused(error, refused: snap.refused);
      return;
    }
    if (s.creation case _Creating d when d.sent == seq) {
      final created = snap.createdChannel;
      if (snap.error == null && created != null && s.listed(created)) {
        s.creation = const _Naming();
        if (s.dialog is! NewChannelDialog) return;
        s.dialog = null;
        _select(s, created, beside: false);
      } else {
        final error = snap.error ?? 'Channel creation could not be confirmed.';
        s.creation = _CreationRefused(
          d.name,
          error,
          snap.alreadySent == null ? d.id : null,
        );
        if (s.dialog is! NewChannelDialog) {
          s._problem('Channel creation: $error', _Problem.creation);
        }
      }
      return;
    }
    // The log itself says what is wrong with its rows.
    if (s._subscribing.remove(seq) &&
        (snap.error == null || snap.opensWindows)) {
      return;
    }
    if (s.displaying.remove(seq) case (final chat, final event)) {
      final c = s.convs[chat]!;
      if (snap.error != null && event == c.displayed) {
        c.displayFailedAt = s.core.rev;
      }
      return;
    }
    if (s.leftOut.remove(seq)) return;
    // A picture that nobody asked for says it in its box.
    if (s._showing.remove(seq) case (_, true)) return;
    // An automatic image read must not clear an unrelated send error.
    // Failed images already fall back to the ordinary file card.
    if (s.filing[seq]?.op == 'preview') {
      s.filing.remove(seq);
      return;
    }
  }
  // A watch probe neither raises nor clears a chat or file error.
  if (s._writerSave case final save? when save.seq == seq) {
    s._writerSaved(save.writer, snap.error);
    return;
  }
  if (watchNotice || libraryReply || folderReply) return;
  if (calendarReceipt) return;
  if (late &&
      !s.pending.containsKey(seq) &&
      !s.reacting.containsKey(seq) &&
      !s.adding.containsKey(seq) &&
      !s.removing.containsKey(seq) &&
      !s.leaving.containsKey(seq) &&
      !s.exchanging.containsKey(seq) &&
      !s.voting.values.any((vote) => vote.seq == seq) &&
      !s.filing.containsKey(seq) &&
      !s.offering.contains(seq) &&
      !stopping) {
    return;
  }
  // A file command is refused by a code; say what it means.
  var message = snap.error;
  if (snap.fileError case final code? when snap.error == code) {
    message = fileErrorText(
      code,
      op: s.offering.contains(seq)
          ? 'offer'
          : stopping
          ? 'cancel_pending'
          : s.filing[seq]?.op,
      limit: snap.networkId == null ? snap.fileMaxBytes : null,
    );
  }
  // The composer asks about it.
  if (snap.alreadySent != null && s.pending.containsKey(seq)) message = null;
  if (snap.placeDataStays && s.adding.containsKey(seq)) message = null;
  if (snap.error == takenBack) message = null;
  if (snap.error == stillReading) {
    message = null;
    final sent = s.pending[seq];
    for (final file in sent?.files ?? const <SentFile>[]) {
      if (!s.adding.containsKey(file.asked)) continue;
      const kept = 'The message has not been sent.';
      s._refuse(sent!.chat, file.name, '$_wasReading $kept');
    }
  }
  final file = s.adding.remove(seq);
  // The next frame no longer lists this request. Keep the numbered row
  // with its post until the post goes or comes back to the field.
  if (snap.waitingFile case final number? when file != null) {
    for (final MapEntry(:key, value: post) in s.pending.entries) {
      if (!post.files.any((f) => f.asked == seq)) continue;
      s.pending[key] = PendingSubmit(
        post.chat,
        post.id,
        post.copy,
        retry: post.retry,
        files: [
          for (final f in post.files)
            if (f.asked == seq)
              (name: f.name, number: number, asked: null)
            else
              f,
        ],
      );
      break;
    }
  }
  s.leaving.remove(seq);
  final waiting = s.removing.remove(seq) ?? s.exchanging.remove(seq);
  if (message != null && seq != null) {
    if (file != null) {
      s._refuse(file.chat, splitPath(file.path).$2, message);
      message = null;
    } else if (waiting != null) {
      // Nothing is said of a file that was removed during its exchange.
      if (s.core.fileUses?.any(
            (use) => use.item.isEmpty && use.part == waiting.part,
          ) ??
          false) {
        s._refuse(waiting.chat, waiting.file.name, message);
      }
      message = null;
    }
  }
  if (snap.error == 'catalog_handoff_failed') {
    message = catalogErrorText(snap.error!);
  }
  // A fresh answer replaces the last refusal. An unprompted snapshot
  // can report a problem of its own; it never clears a refusal.
  if (seq != null && (!late || message != null)) {
    if (s.catalogUnconfirmed == null) s.catalogNotice = null;
    s.lastError = message;
  } else if (message != null) {
    s._problem(message, _Problem.unprompted);
  } else if (!late && s.errorUnprompted) {
    s.lastError = null;
  }
  if (seq == null) return;
  s.reacting.remove(seq);
  if (file != null && snap.placeDataStays) s.undecided[seq] = file;
  _voted(s, seq, saved: snap.error == null, effects: effects);
  s.stopping.remove(seq);
  if (s.offering.remove(seq)) {
    // Only a successful receipt for this exact review advances the
    // queue. If the person closes it, that abandons every unstarted offer.
    if (s._asked<FileOfferDialog>((d) => d.sent == seq) case final d?) {
      final paths = d.selection;
      final shown = s.dialog == d;
      FileOfferDialog? next;
      if (snap.error != null) {
        next = d._update(refused: s.lastError);
        if (shown) s.lastError = null;
      } else if (paths != null && paths.length > 1 && !changedProfile) {
        next = FileOfferDialog._files(
          d.chat,
          paths.sublist(1),
          refused: d.refused,
        );
      }
      s._change(d, next);
      if (snap.error == null) {
        // What was said while the row went on is said until it ends, and
        // then in the chat.
        if (next != null) {
          _offer(s, effects, next, said: d.refused);
        } else if (d.refused != null && !changedProfile) {
          s.lastError = d.refused;
        }
      }
      // It stopped where nobody sees it.
      if (next != null && !shown && s.aside[next.form] == next) {
        s.lastError = [
          ?s.lastError,
          if (d.selection case final paths? when paths.length > 1)
            'Not every file was shared to ${s.labelName(d.chat)}. '
                'What is left waits. Press the button for files there to go on.'
          else
            'The file was not shared to ${s.labelName(d.chat)}. '
                'Press the button for files there to go on.',
        ].join(' ');
      }
    }
  }
  final asked = s.filing.remove(seq);
  if (asked != null && s.dialog is FolderDialog) {
    s.folderError = snap.error == null ? null : s.lastError;
  }
  // The dialog that asked for a copy is still open: a copy saved closes
  // it, and is opened from the path it has;
  // a refusal is said in it, over the path as it was typed.
  if (s._asked<FileExportDialog>((d) => d.sent == seq && asked != null)
      case final d?) {
    final FileExportDialog(:file, :folderRevision, :path, :open) = d;
    final shown = s.dialog == d;
    if (snap.error == null) {
      s._change(d, null);
      // That copy, and nothing the answer names, is opened.
      if (shown && open && !snap.simulated) effects.add(OpenFile(path));
      final card = s.file(file);
      if (!snap.simulated &&
          snap.networkId != null &&
          !late &&
          snap.fileError == null &&
          card != null &&
          s.folderRevision(card) == folderRevision) {
        s._copies[file] = (file: card, revision: folderRevision, path: path);
      }
    } else {
      s._change(
        d,
        FileExportDialog(
          file,
          folderRevision: folderRevision,
          path: path,
          open: open,
          refused: s.lastError,
        ),
      );
      if (shown) s.lastError = null;
    }
  }
  if (asked case (:final file, :final op)?
      when snap.error == null &&
          (op == 'open' || op == 'export' || op == 'verify')) {
    if (snap.simulated) {
      // Accepted, with nothing behind it to open or save.
      if (s.dialog == null || s.dialog is FilesDialog) {
        s.dialog = FileDemoDialog(s.file(file)?.filename ?? file.id, op);
      }
    }
  }
  final sent = s.pending.remove(seq);
  // The draft is only let go once its row has been seen.
  if (sent == null) return;
  final row = s.row(sent.chat, sent.id);
  // A window may have moved past the post since the write. Its original
  // receipt can prove delivery.
  // In General the same client ID may now label a different post, even
  // one with identical text in reply to a different event.
  bool matches(Row r) => r.chat == sent.chat && r.id == sent.id;
  final seen = snap.answersActions
      ? snap.error == null
      : snap.networkId == null
      ? row != null || late && snap.rows.any((r) => matches(r) && r.outgoing)
      : sent.retry ||
            sent.chat != safeChannel.id && s._allowsPlainText(sent.chat)
      ? snap.posted(sent.chat, sent.copy)
      : snap.rows.where(matches).singleOrNull?.outgoing == true;
  if (snap.error != null || !seen) {
    _restore(s, sent, ambiguous: snap.error == null);
    final c = s.convs[sent.chat];
    if (c?.composer.postId == sent.id) c?.sentAs = snap.alreadySent;
  }
}

/// Keep each submission with its own reply target. A person may already
/// be typing another message or have selected a different reply.
void _restore(
  UiState s,
  PendingSubmit sent, {
  bool ambiguous = false,
  bool withheld = false,
}) {
  final c = s.convs[sent.chat];
  if (c == null) return;
  // A push before release can prove a previous attempt, never a new one.
  if (sent.retry && s.core.posted(sent.chat, sent.copy)) return;
  final copy = withheld && !sent.retry && sent.copy.postId != null
      ? (
          draft: _unsentDraft(sent.copy.draft),
          legacyQuote: false,
          postId: null,
          tail: sent.copy.tail,
          rename: null,
        )
      : sent.copy;
  if (c.editing != null ||
      c.hasDraft ||
      c.composer.tail.isNotEmpty ||
      ambiguous && s.core.networkId != null) {
    // Its files are above the field again. Without words nothing else is left.
    if (ambiguous || copy.draft.text.isNotEmpty || copy.draft.quote != null) {
      c.copies.add(copy);
    }
  } else {
    c.composer = copy;
  }
}

/// Nothing stands in front of the chats any more. What was typed or chosen in
/// it stays, and an answer that is still to come finds its place without it.
void _toChats(UiState s) {
  switch (s.dialog) {
    case CatalogDialog d when d.sent != null && s.coreStopped == null:
      s.catalogWaiting = d;
    default:
  }
  // An offer that waits for a yes to its couriers waits as a form.
  final d = switch (s.dialog) {
    CourierDialog(:final offer?) => offer,
    final d => d,
  };
  if (d != null && d.holds(s)) s.aside[d.form!] = d;
  s.dialog = null;
  s.jump = null;
}

void _apply(UiState s, UiEvent event, List<Effect> effects) {
  switch (event) {
    case VoiceEvent():
      _voiceEvent(s, event, effects);
    case FolderEvent():
      _folderEvent(s, event, effects);
    case CatalogEvent():
      _catalogEvent(s, event, effects);
    case ExtensionEvent():
      _extensionEvent(s, event);
    case CoreSnapshot(:final snapshot, :final located):
      if (located != null) s.filing.remove(located);
      _onSnapshot(s, snapshot, effects, event.preview);
    case CoreStopped(:final reason):
      // The chat stream stopped. Voice has its own stream and the local
      // controls of a continuing call must keep working.
      if (s._talking?.press.source == HoldSource.global) _letGo(s, effects);
      s._shortcut = null;
      s._choosingTalk = false;
      s.coreStopped ??= reason;
      s._startingChat = null;
      s._blockRequest = null;
      if (s.dialog case MembersDialog(:final review) when review != null) {
        s.dialog = null;
      }
      s._courierRequest = null;
      if (s.dialog is CourierDialog) s.dialog = null;
      s._savingCommands.clear();
      s._commandRequest = null;
      s._saveCommands = false;
      s._commands = const [];
      s.convs[s.activeChat]?._endRecall();
      if (s.dialog case PostDialog d) s.dialog = d._refused(reason);
      for (final c in s.convs.values) {
        if (c.editing case final e? when e.sent != null) {
          c.editing = e._refused(reason);
        }
      }
      for (final d in [s.dialog, ...s.aside.values]) {
        if (d is PollDialog) {
          s._change(d, d._next(action: d.action, error: reason));
        }
      }
      if (s.dialog case ChannelDialog d) s.dialog = d._refused(reason);
      if (s.title case final d?) s.title = d._refused(reason, refused: false);
      s.creation = s.dialog is NewChannelDialog
          ? _CreationRefused(s.creation.name, reason)
          : const _Naming();
      if (s.dialog case CatalogDialog d when d.sent != null) {
        _catalogLost(s, d);
        s.dialog = d._show(edit: d.edit);
      } else if (s.catalogWaiting case final d?) {
        _catalogLost(s, d);
      }
      s.catalogWaiting = null;
      if (s._renaming case final r?) {
        s.convs[r.chat]?._finishRename(r, confirmed: false);
      }
      s._renaming = null;
      s.catalogUnconfirmed = null;
      s.folderSeq = null;
      s.folderBatch = null;
      for (final sent in s.pending.values) {
        _restore(s, sent, ambiguous: true);
      }
      s.pending.clear();
      s.reacting.clear();
      s.adding.clear();
      s.removing.clear();
      s.leaving.clear();
      s.leftOut.clear();
      s.exchanging.clear();
      s._showing.clear();
      s.voting.clear();
      s.displaying.clear();
      s.discordRequest = null;
      s.revealDiscord.clear();
      s._subscribing.clear();
      s.filing.clear();
      s._images.clear();
      s._hiddenImages.clear();
      s._copies.clear();
      s._folderCopies.clear();
      s.completedDownload = null;
      s.downloads = null;
      // Nothing that waited for an answer will have one.
      s.calendarRequests.clear();
      s.offering.clear();
      s.browsing.clear();
      s.stopping.clear();
    case ReviewDrafts():
      if (s.dialog == null || s.dialog is NetworkSetupDialog || s.inFriends) {
        s.dialog = const DraftsDialog();
      }
    case CopyRecovered(:final row):
      if (s.dialog is! DraftsDialog ||
          s.inFriends ||
          s.coreStopped != null ||
          row.note != null ||
          !s.core.recoveredWork.contains(row) ||
          !(s.listed(row.chat) ||
              s.isDirect(row.chat) && s.canMessage(row.chat.substring(1)))) {
        return;
      }
      _select(s, row.chat, beside: false);
      if (s.activeChat != row.chat) return;
      final c = s.conv(row.chat);
      c._endRecall();
      if (c.hasDraft || c.composer.tail.isNotEmpty) c.copies.add(c.composer);
      final end = row.text.length;
      c.composer = (
        draft: _unsentDraft((
          text: row.text,
          quote: null,
          base: end,
          extent: end,
        )),
        legacyQuote: false,
        postId: null,
        tail: [],
        rename: null,
      );
      s.dialog = null;
    case DiscardRecovered(:final review):
      if (s.dialog is DraftsDialog &&
          !s.inFriends &&
          s.coreStopped == null &&
          s.core.recoveryReview == review) {
        _send(s, effects, Command.discardRecovered(review));
      }
    case DismissHomeNotice(:final database):
      if (s.dialog == null &&
          !s.drawerOpen &&
          s.core.homeNoticeDatabase == database) {
        _send(s, effects, Command.dismissHomeNotice(database));
      }
    case RecognizeSignIn(:final grant):
      if (s.dialog == null &&
          !s.drawerOpen &&
          s.core.signInNotice?.grant == grant) {
        _send(s, effects, Command.recognizeSignIn(grant));
      }
    case ManageDevices():
      if (s.core.networkId != null &&
          (s.dialog is NetworkSetupDialog ||
              s.dialog == null && !s.drawerOpen && s.jump == null)) {
        s.dialog = null;
        effects.add(LaunchLink(deviceManagementPage));
      }
    case OpenNetworkSetup(:final alerts):
      if ((s.dialog == null || s.dialog is SettingsDialog && !alerts) &&
          s.core.networkId != null &&
          (!alerts || s.core.networkReplacement != null && !s.drawerOpen)) {
        s.drawerOpen = false;
        s.dialog = NetworkSetupDialog(
          alerts: alerts,
          fromSettings: s.dialog is SettingsDialog,
        );
      }
    case SubmitWithheld(:final seq):
      final sent = s.pending.remove(seq);
      if (sent != null) _restore(s, sent, withheld: true);
    case ShowStatus(:final message):
      s.dialog ??= StatusDialog(message);
    case FilmNamed(:final name):
      if (name == null) _close(s, filmPane);
      s.film = name;
    case SelectChat(:final chat, :final beside) when s.isDirect(chat):
      _openPerson(s, effects, chat.substring(1), beside: beside);
    // Like a viewport change, this doesn't move a pane or cancel a pending
    // room join. A press from an earlier layout must not change a later one.
    case ToggleSide(:final layout, :final part):
      if (s.dialog == null &&
          !s.drawerOpen &&
          s.activeSpace.layout == layout &&
          layout.fixed.any((c) => c.items.single.key == part)) {
        s.activeSpace.layout = layout._toggle(part);
      }
    case LayoutEvent():
      _layoutEvent(s, event);
    case FilesEvent():
      s._filesEvent(event, effects);
    case PollEvent():
      _pollEvent(s, event, effects);
    case ChannelEvent():
      _channelEvent(s, event, effects);
    case PostEvent():
      _postEvent(s, event, effects);
    case CommandCardEvent():
      _cardEvent(s, event);
    case ComposerEvent():
      _composerEvent(s, event, effects);
    case Escape():
      // A branch below needs its condition in takesEscape as well: without it the
      // branch never runs.
      if (!s.takesEscape) {
        if (s.trial case final trial?) _endTrial(s, trial, keep: false);
        s.themeTrial = null;
        return;
      }
      if (s.jump != null) {
        s.jump = null;
      } else if (s.dialog case MembersDialog d when d.review != null) {
        if (s.savingBlocks) return;
        s.dialog = d.review!.fromChat ? null : d.update();
      } else if (s.dialog case WatchHostDialog(:final back)) {
        s.dialog = back;
      } else if (s.dialog is CatalogDialog) {
        _toChats(s);
      } else if (s.dialog case PostDialog(sent: _?)) {
        // Its answer is on the way.
        return;
      } else if (s.dialog case PollDialog d) {
        _closePoll(s, d);
      } else if (s.dialog != null) {
        s.dialog = null;
      } else if (s.drawerOpen) {
        s.drawerOpen = false;
      } else if (s.typesInHeader) {
        s
          ..finding = null
          ..title = null;
      } else if (s._filesEscape(s.activeChat) case final end?) {
        end();
      } else if (s.convs[s.activeChat] case final c?) {
        if (c.editing == null) {
          c.quote = null;
        } else if (c.editing!.sent == null) {
          c._endEdit();
        }
      }
    case OpenDownloads():
      if (s.dialog is SettingsDialog &&
          s.canSetDownloads &&
          s.folderSeq == null &&
          s.folderBatch == null) {
        s.dialog = FolderDialog(
          FolderPanel.downloads,
          fromSettings: true,
          path: s.core.folders!.destination ?? '',
        );
      }
    case OpenSettings():
      if (s.dialog == null || s.dialog!.fromSettings) {
        s.drawerOpen = false;
        s.dialog = const SettingsDialog();
      }
    case AppearanceEvent():
      _appearance(s, event);
    case ShowOwnFolder(:final path):
      effects.add(OpenFile(path));
    case OpenOverview():
      if (s.dialog == null && s.activeItem != null) {
        s.dialog = const OverviewDialog();
      }
    case OpenCouriers():
      if ((s.dialog == null || s.dialog is SettingsDialog) &&
          s.core.hasStorageSettings &&
          s.coreStopped == null) {
        s.drawerOpen = false;
        s.courierError = null;
        s.dialog = CourierDialog(
          s.memberScope,
          fromSettings: s.dialog is SettingsDialog,
        );
      }
    case CourierChange():
      _changeCouriers(s, effects, event);
    case DirectoryEvent():
      _directoryEvent(s, event, effects);
    case BlockEvent():
      _blockEvent(s, event, effects);
    case OpenNewChannel():
      if (s.dialog == null && s.canCreateChannel) {
        s.drawerOpen = false;
        if (s._refusal?.source == _Problem.creation) s.lastError = null;
        s.dialog = const NewChannelDialog();
      }
    case ChannelNameChanged(:final name):
      final d = s.creation;
      if (s.dialog is NewChannelDialog && d is! _Creating) {
        s.creation = _Naming(name, d.id);
      }
    case CreateChannel():
      final d = s.creation;
      if (s.dialog is NewChannelDialog &&
          d is! _Creating &&
          s.canCreateChannel) {
        if (channelNameError(d.name) case final error?) {
          s.creation = _CreationRefused(d.name, error, d.id);
          return;
        }
        final id = d.id ?? _newId(s);
        s.creation = _Creating(d.name, id, s.nextSeq);
        _send(s, effects, Command.createChannel(id, d.name.trim()));
      }
    case OverviewChoose(:final chat):
      if (s.dialog is OverviewDialog && _focus(s, chat)) {
        s.drawerOpen = false;
        s.dialog = null;
      }
    case OpenPicker(:final beside, :final filter, :final chat):
      if (s.dialog == null && (s.activeItem != null || s.chats.isNotEmpty)) {
        s.dialog = PickerDialog(
          beside: beside,
          filter: filter,
          chat: chat,
          query: filter == PickerFilter.messages ? s.finding?.query ?? '' : '',
        );
      }
    case PickerQuery(:final query, :final filter):
      final d = s.dialog;
      if (d is PickerDialog) {
        final next = PickerDialog(
          query: query,
          beside: d.beside,
          filter: filter ?? d.filter,
          // Another part of the palette is not about one chat.
          chat: filter == null ? d.chat : null,
        );
        s.dialog = s.core.networkId == null
            ? next
            : PickerDialog(
                query: query,
                filter: next.filter,
                beside: d.beside,
                chat: next.chat,
                target: s._pickerTarget(next, s._matches(next)),
              );
      }
    case PickerChoose(:final chat, :final beside):
      final d = s.dialog;
      if (d is! PickerDialog) return;
      final matches = s.pickerMatches;
      final target = chat == null
          ? s.pickerTarget(matches)
          : (matches.any((c) => c.id == chat) ? chat : null);
      if (target == null) return;
      s.dialog = null;
      if (s.isDirect(target)) {
        final account = target.substring(1);
        _openPerson(s, effects, account, beside: d.beside || beside);
      } else {
        _select(s, target, beside: d.beside || beside);
      }
    case FindInChat(:final chat, :final query, :final target, :final beside):
      if (s.chat(chat) == null) return;
      final matches = s.messageMatches(query, chat);
      final hit =
          target ??
          (query.trim().isEmpty ? null : matches.map(s.positionOf).firstOrNull);
      if (target != null && !matches.any((r) => s.positionOf(r) == target)) {
        return;
      }
      if (s.dialog is PickerDialog && target != null) {
        s.dialog = null;
        _select(s, chat, beside: beside);
        if (beside) _focus(s, chat);
      }
      if (s.dialog != null || s.activeChat != chat || s.drawerOpen) return;
      if (hit != null && s.finding?.target != hit) {
        s.conv(chat)
          ..atEnd = false
          ..restoreAnchor = null
          ..catchUp = null;
      }
      s
        ..title = null
        ..finding = (chat: chat, query: query, target: hit);
    case OpenFound():
      s._openFound(event);
    case MentionEvent():
      s._mentions(event);
    case WriterEvent():
      s._writerEvent(event, effects);
    case SearchAnswered():
      s._found(event);
    case SearchFurther(:final index):
      s._further(index);
    case Jumped(:final chat):
      s.convs[chat]?.jump = null;
    case OpenAccount():
      if (s.dialog == null) {
        s.drawerOpen = false;
        s.dialog = const AccountDialog();
      }
    case OpenLink(:final url):
      if (s.dialog != null || s.drawerOpen) return;
      final uri = webAddress(url);
      if (uri != null) effects.add(LaunchLink(uri));
    case LinkFailed(:final url):
      s.dialog ??= LinkDialog(url);
    case ToggleGroup(:final archived):
      if (archived) {
        s.archivedOpen = !s.archivedOpen;
      } else {
        s.quietOpen = !s.quietOpen;
      }
    case ListChoice(:final scope):
      if (scope == s.channelScope) s._chooseList(event);
    case SetExternalMedia(:final scope, :final enabled):
      if (scope == s.channelScope && enabled != s.channelPrefs.externalMedia) {
        s.channelPrefs = s.channelPrefs.copyWith(externalMedia: enabled);
        s.previewEpoch++;
      }
    case SetMessageAlerts(
      :final scope,
      :final sound,
      :final text,
      :final hideOffer,
    ):
      if (scope == s.channelScope) {
        s.channelPrefs = s.channelPrefs.copyWith(
          messageSound: sound,
          messageText: text,
          hideNotificationOffer: hideOffer,
        );
      }
    case NoLongerAdminRead(:final scope):
      if (scope == s.channelScope && s.noLongerAdmin) {
        s.channelPrefs = s.channelPrefs.copyWith(admin: false);
      }
    case SetVoiceEffect(:final scope, :final effect, :final enabled):
      if (scope == s.channelScope) {
        s.channelPrefs = s.channelPrefs.switched({effect: enabled});
      }
    case SetNoiseChoice(:final scope, :final choice):
      if (scope == s.channelScope) {
        s.channelPrefs = s.channelPrefs.switched(choice.switches);
        if (choice != NoiseChoice.strong) s.noiseGaveUp = null;
      }
    case SetSpeechMark(:final scope, :final mark):
      if (scope == s.channelScope && mark != s.channelPrefs.speechMark) {
        s.channelPrefs = s.channelPrefs.copyWith(speechMark: (mark,));
      }
    case SetFilmVolume(:final scope, :final level):
      if (scope == s.channelScope) {
        s.channelPrefs = s.channelPrefs.copyWith(filmVolume: level);
      }
    case SetFilmSound(:final scope, :final language):
      if (scope == s.channelScope) {
        s.channelPrefs = s.channelPrefs.copyWith(filmSound: language);
      }
    case SetFilmSubtitles(:final scope, :final changes):
      if (scope == s.channelScope) {
        s.channelPrefs = s.channelPrefs.copyWith(
          filmSubtitles: s.channelPrefs.filmSubtitles.withChanges(changes),
        );
      }
    case SetChatFont(:final scope, :final variableWidth):
      if (scope == s.channelScope &&
          variableWidth != s.channelPrefs.variableWidth) {
        s.channelPrefs = s.channelPrefs.copyWith(variableWidth: variableWidth);
      }
    case SetLineChoice(:final scope, :final choice, :final value):
      if (scope == s.channelScope) {
        s.channelPrefs = s.channelPrefs.withLines({choice: value});
      }
    case ToggleChannelOption(
      :final scope,
      :final chat,
      :final option,
      :final target,
    ):
      if (scope == s.channelScope && s.canCustomizeChannel(chat)) {
        s.channelPrefs = s.channelPrefs.toggle(chat, option, target: target);
      }
    // No second copy here: the next snapshot shows it, or a refusal.
    case SetChatDim(:final scope, :final chat, :final on):
      if (scope == s.channelScope && s.canCustomizeChannel(chat)) {
        _send(s, effects, Command.setDim(chat, on: on));
      }
    case SetAlertLevel(:final scope, :final chat, :final level):
      if (scope == s.channelScope && (chat == null || s.hasOptions(chat))) {
        _send(s, effects, Command.setAlert(chat, level));
      }
    case OpeningTheme(:final scope, :final saved, :final forUndo):
      if (!s.baseline || scope != s.channelScope) return;
      if (forUndo) {
        s._previousTheme = (
          theme: saved.theme,
          unknown: saved.unknownTheme,
          path: null,
        );
      } else {
        s.channelPrefs = s.channelPrefs.copyWith(
          theme: (saved.theme, saved.unknownTheme),
        );
      }
    case ChannelPreferencesReceived(:final scope, :final choices, :final error):
      if (!s.baseline || scope != s.channelScope) return;
      if (choices != null) {
        if (s.channelPrefs.externalMedia != choices.externalMedia) {
          s.previewEpoch++;
        }
        s._installSaved(
          choices.copyWith(admin: choices.admin || (s.isAdmin ?? false)),
        );
      }
      s.channelError = error;
    case JumpStart():
      if (s.dialog != null) return;
      s.jump = '';
      s.jumpToken += 1;
      effects.add(StartJumpTimer(s.jumpToken));
    case JumpDigit(:final digit, :final beside):
      final typed = s.jump;
      if (typed == null || digit < 0 || digit > 9) return;
      if (typed.isEmpty) {
        s.jump = '$digit';
        return;
      }
      s.jump = null;
      _apply(s, GoToNumber(int.parse('$typed$digit'), beside: beside), effects);
    case JumpCancel():
      s.jump = null;
    case JumpTimeout(:final token):
      if (token == s.jumpToken) s.jump = null;
    case Navigate(:final nav):
      if (s.dialog == null) _navigate(s, nav);
    case Scrolled(:final chat, :final atEnd):
      final c = s.convs[chat];
      if (c == null) return;
      if (atEnd) return c.toLatest();
      c.atEnd = false;
      c.restoreAnchor = null;
      c.catchUp = null;
    case LoadAround(:final chat, :final middle, :final count):
      final c = s.convs[chat], part = s.core.loadedPart(chat);
      if (c == null || part == null) return;
      c.at = middle;
      if (!part.fits(count)) c.limit = (4 * count / 200).ceil() * 200;
    case LoadAgain(:final chat):
      if (s.core.loadedPart(chat)?.failure != null) _ask(s, effects, chat);
    case ToggleSpoiler(:final row, :final start):
      final open = {
        for (final spoiler in spoilers(row.text))
          if (s.spoilerOpen(row, spoiler.start) != (spoiler.start == start))
            spoiler.start,
      };
      s._openSpoilers[(row.chat, row.id)] = (row.text, open);
    case Displayed(:final row):
      if (!s.shouldReportDisplay(row)) return;
      final end = s.endAt(row)!;
      final arrival = s.core.arrivalOf(row.chat);
      s.convs[row.chat]!
        ..displayed = end
        ..displayedArrival = arrival
        ..displayFailedAt = null;
      s.displaying[s.nextSeq] = (row.chat, end);
      _send(
        s,
        effects,
        s.core.opensWindows
            ? Command.displayedTo(row.chat, end, arrival: arrival!)
            : Command.displayed(row.chat, end),
      );
    case JumpToLatest(:final chat):
      if (!_focus(s, chat)) return;
      if (s.discordHistory?.newer != null) {
        s.convs[chat]?.restoreAnchor = null;
        s.convs[chat]?.catchUp = null;
        _browseDiscord(s, effects, DiscordDirection.latest);
      } else {
        if (chat == generalChannel.id || s.isDiscord(chat)) {
          s.revealDiscord.remove(chat);
        }
        s.convs[chat]?.toLatest();
      }
    case BrowseDiscord(:final chat, :final history, :final direction):
      // A menu can outlive the view and cursor it was opened for.
      if (s.activeChat == chat &&
          s.dialog == null &&
          history == s.discordHistory) {
        _browseDiscord(s, effects, direction);
      }
    case OpenMessage(:final chat, :final id):
      if (s.coreStopped != null || !s.listed(chat)) return;
      _toChats(s);
      _select(s, chat, beside: false);
      final last = s.rowsOf(chat).lastOrNull?.id;
      if (id != null && id != last && s.row(chat, id) != null) {
        s.revealDiscord[chat] = id;
        s.conv(chat).atEnd = false;
      } else if (id == last) {
        _apply(s, JumpToLatest(chat), effects);
      }
    case DiscordRevealed(:final id):
      s.revealDiscord.removeWhere((_, target) => target == id);
    case SoundReported(:final silent):
      s.silent = silent;
    case WindowFocusChanged(:final focused, :final hidden):
      s.windowFocused = focused;
      s.windowHidden = hidden;
    case ViewportChanged(:final fit, :final lines, :final mentions):
      s.fit = max(1, fit);
      s.lines = max(0, lines);
      s.mentionsColumn = mentions;
    case DrawerChanged(:final open):
      s.drawerOpen = open;
    case Inject(:final command, :final locating):
      if (s.coreStopped != null || command.op == 'folder') return;
      // Watch, player and preview callbacks can outlive their controls.
      // Chat submissions go through Submit, never this side channel.
      final action = command.args['action'];
      if ((s.core.networkId != null ||
              s.core.textOnly ||
              command.args['chat'] == safeChannel.id ||
              action is Map<String, Object?> &&
                  action['chat'] == safeChannel.id) &&
          !const {
            'snapshot',
            'register_begin',
            'register_status',
            'register_finish',
            'register_cancel',
          }.contains(command.op) &&
          !event.permitsNetworkWatch(s)) {
        return;
      }
      if (locating != null) {
        s.filing[s.nextSeq] = (file: locating, op: s.core.playerOp);
      }
      _send(s, effects, command);
    case ShowFileImage(:final card):
      final key = (chat: card.chat, sender: card.sender, id: card.id);
      final current = s.file(key);
      if (current == null ||
          !UiState._sameFile(card, current) ||
          !s.canPreviewImage(current) ||
          !s.imageSlotFree ||
          s._images.containsKey(card.id) ||
          s.diskBusy ||
          s.fileBusy(current)) {
        return;
      }
      s._hiddenImages.remove(card.id);
      s._images[card.id] = (seq: s.nextSeq, card: current, hex: null);
      _askFile(s, effects, key, 'preview');
    case HideFileImage(:final seq, :final remember):
      s._images.removeWhere((id, image) {
        if (image.seq != seq) return false;
        if (remember) s._hiddenImages.add(id);
        return true;
      });
    case DownloadFiles(:final files):
      final listed = {for (final f in s.searchableFiles) keyOf(f): f};
      if (s.downloads != null ||
          files.isEmpty ||
          files.map(keyOf).toSet().length != files.length ||
          files.any(
            (file) =>
                file.chat != files.first.chat ||
                !s.canDownload(file) ||
                listed[keyOf(file)] != file,
          )) {
        return;
      }
      s.downloadError = null;
      s.completedDownload = null;
      s.downloads = DownloadQueue(event, s.core.folders?.destination);
    case DownloadReady(:final request, :final path):
      final queue = s.downloads;
      if (queue == null || queue.preparing != request) return;
      if (path == null) {
        s.downloads = null;
        s.lastError = s.downloadError =
            'Cannot use the Downloads folder. Try Save as…';
      } else {
        queue.path = path;
        queue.preparing = null;
      }
    case CancelDownloads():
      break;
    case FinishDownload(:final receipt, :final reveal):
      if (s.completedDownload != receipt) return;
      if (reveal) effects.add(OpenFile(receipt.directory));
      s.completedDownload = null;
    case OpenFolderCopy(:final dialog, :final entry, :final reveal):
      final view = s.core.folders;
      final share = dialog.target;
      if (s.dialog != dialog ||
          view == null ||
          share == null ||
          !s.hasFolders(s.folderChat ?? '') ||
          s.liveFolder(share.sender) != share ||
          dialog.pageIn(view)?.entries.contains(entry) != true) {
        return;
      }
      if (s.folderCopy(share, entry) case final path?) {
        effects.add(OpenFile(reveal ? splitPath(path).$1 : path));
      }
    case ShowSavedFolder(:final card):
      final current = s.file(keyOf(card));
      final path = s.savedPath(card);
      if (current != null &&
          UiState._sameFile(card, current) &&
          path != null &&
          (s.dialog == null ||
              s.dialog is FilesDialog ||
              s.dialog is FolderDialog)) {
        effects.add(OpenFile(splitPath(path).$1));
      }
    case FileAct(:final file, :final op):
      final f = s.file(file);
      // Only what the card's controls allow, and one thing at a time.
      if (f == null ||
          s.folderRevision(f) != event.folderRevision ||
          f.folder &&
              (event.folderDialog == null ||
                  s.dialog != event.folderDialog ||
                  s.folderSeq != null) ||
          op == stopWork ||
          op == 'preview' ||
          !f.controls.contains(op) ||
          !s.fileActionAllowed(file.chat, op) ||
          s.fileBusy(f) ||
          s.coreStopped != null) {
        return;
      }
      if (op == 'open' && s.savedPath(f) != null) {
        effects.add(OpenFile(s.savedPath(f)!));
        return;
      }
      // A real core has a file to save, and is asked where. To open
      // it externally is to save a copy and open that. Only the in-app
      // player may ask for the verified file itself.
      if ((op == 'export' || op == 'open') && !s.core.simulated) {
        // From the card in the chat or from the one in the list.
        if (f.controls.contains('export') &&
            (s.dialog == null || s.dialog is FilesDialog || f.folder)) {
          s.dialog = FileExportDialog(
            file,
            open: op == 'open',
            folderRevision: event.folderRevision,
          );
        }
        return;
      }
      _askFile(s, effects, file, op, path: op == 'export' ? 'demo' : null);
    case DismissEvent(:final row):
      if (s.hasCalendar(row.chat) && s.core.calendar?.contains(row) == true) {
        s.dismissedEvents.add(row.bannerKey);
      }
    case ShowNotes(:final chat):
      if (s.dialog == null && s.listed(chat)) s.dialog = NotesDialog(chat);
    case ShowCalendar(:final chat, :final time):
      if (s.dialog == null && s.hasCalendar(chat)) {
        s.dialog = CalendarDialog(chat);
        s.agenda = CalendarAgenda(chat, time);
        // On reopening after a lost answer, read the current calendar.
        // Never repeat the write, even if the result remains unreadable.
        if (!s.core.textOnly) _refreshCalendar(s, chat, effects);
      }
    case CalendarInput():
      if (s.dialog == event.view) s.agenda?._apply(s, event);
    case CalendarSave(:final view, :final draft):
      if (s.dialog != view || s.agenda?.draft != draft) return;
      final agenda = s.agenda!;
      if (agenda.request(s)?.unresolved == true ||
          s.core.textOnly ||
          s.core.networkReadOnly != null) {
        return;
      }
      final action = agenda._prepare();
      if (action == null) return;
      if (!s.canSchedule(view, action)) {
        agenda.problem = action.before != null
            ? 'This event changed. Check the latest details before saving.'
            : s._duplicateCreate(action)
            ? 'This event is awaiting confirmation. Reopen the calendar to check it.'
            : 'This event ID is already in use. Check the calendar before creating a new event.';
        return;
      }
      _sendCalendar(s, effects, action, draft: draft);
    case Schedule(:final view, :final action):
      if (!s.canSchedule(view, action) || s.agenda!.editing) return;
      switch (action.op) {
        case 'rsvp' when action.before!.rsvp != action.response!.name:
        case 'cancel'
            when action.before == s.agenda!.cancelling &&
                action.resolveShown == s.agenda!.resolveShown:
          s.agenda!
            ..cancelling = null
            ..resolveShown = false;
        default:
          return;
      }
      _sendCalendar(s, effects, action);
    case ShowFiles(:final chat, :final first):
      if (s.dialog is PickerDialog &&
          first != null &&
          first.chat == chat &&
          s.file(first) != null &&
          s._fileChat(chat) &&
          s.chat(chat) != null) {
        s.dialog = null;
        _select(s, chat, beside: false);
      }
      if (s.dialog == null && s.chat(chat) != null && s._fileChat(chat)) {
        s.dialog = FilesDialog(chat, first: first);
      }
    case RevealFile(:final file):
      if (s.dialog is! FilesDialog && s.dialog != null) return;
      if (s.chat(file.chat) == null) return;
      final f = s.file(file);
      if (f != null && s.filePost(f) == null) {
        // The card is here and its post is not among the rows.
        s._problem(
          'Could not find the post of ${f.filename}.',
          _Problem.unprompted,
        );
        return;
      }
      s.dialog = null;
      _select(s, file.chat, beside: false);
      s.reveal = file;
      s.revealToken += 1;
    case FileRevealed(:final token):
      if (token == s.revealToken) s.reveal = null;
    case AttachFile(:final chat, :final paths, :final afterwards):
      final waits = afterwards && s.core.fileUses != null;
      if (s.dialog != null && !waits ||
          s.chat(chat) == null ||
          !s.canAttachIn(chat)) {
        return;
      }
      if (s.coreStopped != null) return;
      if (s._editHolds(chat)) {
        if (!waits) _focus(s, chat);
        return;
      }
      if (paths != null &&
          (!waits && !s.canCompose(chat) || selectionProblem(paths) != null)) {
        return;
      }
      // The file is for the chat whose composer was used.
      if (!afterwards) _focus(s, chat);
      if (s.core.fileUses != null && paths != null) {
        s._forgetRefusals(chat);
        for (final path in paths.toSet()) {
          _addFile(s, effects, chat, path);
        }
        return;
      }
      // A simulated core reads no file: it says what a peer would do.
      s.dialog = s.core.simulated
          ? const FileDemoDialog('', 'offer')
          : paths == null
          ? FileOfferDialog(chat)
          : FileOfferDialog._files(chat, paths.toSet().toList());
    case AttachLoose(
      :final chat,
      :final files,
      :final nowMs,
      :final afterwards,
    ):
      if (s.dialog != null && !afterwards ||
          s.coreStopped != null ||
          s.core.fileUses == null ||
          s.chat(chat) == null ||
          !s.canAttachIn(chat) ||
          !afterwards && !s.canCompose(chat)) {
        return;
      }
      if (s._editHolds(chat)) {
        if (!afterwards) _focus(s, chat);
        return;
      }
      if (!afterwards) _focus(s, chat);
      s._forgetRefusals(chat);
      for (final (:name, :bytes, :problem) in files) {
        final shown = validFolderComponent(name)
            ? name
            : looseName(nowMs, picture: name.isEmpty);
        if (bytes == null) {
          s._refuse(chat, shown, problem!);
        } else {
          _addFile(s, effects, chat, shown, bytes: bytes);
        }
      }
    case FilesRefused(:final chat, :final reason, :final afterwards):
      if (!afterwards) _focus(s, chat);
      s._forgetRefusals(chat);
      s.notTaken.add((chat: chat, text: reason, unread: null));
    case SaveFile(:final row, :final part):
      final item = row.eventId;
      if (s.coreStopped != null || item == null) return;
      s._putAway.remove(_filePlace(row, part));
      _send(s, effects, Command.saveFile(row.chat, item, part));
    case LeaveOut(:final id):
      if (s.coreStopped != null) return;
      // The button may be from the frame before Send.
      if (s.pending.values.any(
        (sent) => sent.files.any((file) => file.asked == id),
      )) {
        return;
      }
      final file = s.adding.remove(id);
      if (file == null) return;
      s.leftOut.add(id);
      s.leaving[s.nextSeq] = file.chat;
      _send(s, effects, Command.leaveOut(id));
    case TakeBack(:final id):
      if (s.coreStopped != null) return;
      if (!s.pending.values.any((sent) => sent.id == id)) return;
      s.leftOut.add(s.nextSeq);
      _send(s, effects, Command.takeBack(id));
    case CancelFile(:final use):
      if (s.coreStopped != null) return;
      if (use.item.isEmpty) {
        if (!s.waitingFiles(use.chat).any((other) => other.part == use.part)) {
          return;
        }
        s.removing[s.nextSeq] = use;
        _send(s, effects, Command.removeFile(use.part));
      } else {
        if (use.state case FileUseState.noAccess || FileUseState.unreadable) {
          // The core ends a copy that is still to be made, and keeps the
          // bytes and the state: they could be the last ones.
          final place = (use.chat, use.item, use.part);
          s._shown.add(place);
          s._putAway.add(place);
        }
        _send(s, effects, Command.cancelFile(use.chat, use.item, use.part));
      }
    case Choosing(:final open):
      s.choosing = open;
    case UseOriginal(:final use, :final original):
      if (s.coreStopped != null || !s.canExchange(use)) return;
      s._forgetRefusals(use.chat);
      s.exchanging[s.nextSeq] = use;
      _send(s, effects, Command.useOriginal(use.part, original: original));
    case DecideOriginal(:final id, :final send):
      if (s.coreStopped != null) return;
      final file = s.undecided.remove(id);
      if (file == null || !send) return;
      s._forgetRefusals(file.chat);
      _addFile(s, effects, file.chat, file.path, original: true);
    case ShowFile(:final row, :final part, :final unasked):
      final item = row.eventId;
      if (s.coreStopped != null || item == null) return;
      if (unasked ? s.askedToShow(row, part) : !s.canShow(row, part)) return;
      final ref = _filePlace(row, part);
      s._shown.add(ref);
      s._putAway.remove(ref);
      s._showing[s.nextSeq] = (ref, unasked);
      _send(s, effects, Command.showFile(row.chat, item, part));
    case NotAPicture(:final hash):
      s.notPictures.add(hash);
    case OpenPicture(:final row, :final part):
      final item = row.eventId;
      if (s.dialog != null || item == null) return;
      _focus(s, row.chat);
      s.dialog = PictureDialog(row.chat, item, part);
    case TrySaveAgain(:final use):
      if (s.coreStopped != null) return;
      _send(s, effects, Command.showFile(use.chat, use.item, use.part));
    case SaveElsewhere(:final use):
      // The large view of a picture has this button too, and makes way.
      if (s.coreStopped == null &&
          (s.dialog == null || s.dialog is PictureDialog)) {
        s.dialog = SaveElsewhereDialog(use);
      }
    case SaveElsewherePath(:final path):
      if (s.dialog case SaveElsewhereDialog(:final use)) {
        s.dialog = SaveElsewhereDialog(use, path: path);
      }
    case ConfirmSaveElsewhere():
      final d = s.dialog;
      if (s.coreStopped != null ||
          d is! SaveElsewhereDialog ||
          pathProblem(d.path, folder: true) != null) {
        return;
      }
      final FileUse(:chat, :item, :part) = d.use;
      s.dialog = null;
      _send(s, effects, Command.saveFile(chat, item, part, folder: d.path));
    case ShowSavedFile(:final use):
      if (use.savedPath case final path?) {
        effects.add(OpenFile(splitPath(path).$1));
      }
    case RemoveOffer(:final review, :final path):
      final paths = review.selection;
      if (s.dialog != review || review.sent != null || paths == null) return;
      final rest = paths.where((p) => p != path).toList();
      s.dialog = rest.isEmpty
          ? null
          : FileOfferDialog._files(review.chat, rest);
    case BrowseLibrary():
      if (s.dialog case FileOfferDialog(
        :final chat,
        sent: null,
      ) when s.canChooseFolder(chat)) {
        s.dialog = LibraryDialog._(chat, s.core._libraryRecipient(chat)!);
      }
    case LibraryAct(:final dialog, :final action):
      if (dialog == s.dialog && dialog.allows(s, action)) {
        s.dialog = LibraryDialog._(
          dialog.chat,
          dialog.recipient,
          root: action is LibraryChoose ? action.path : dialog.root,
          pending: action,
          sent: s.nextSeq,
          review: action is LibraryConfirm ? dialog.review : null,
        );
        _askLibrary(s, effects, action);
      }
    case OfferPath(:final path):
      final d = s.dialog;
      // What has been sent is not changed under the answer to it.
      if (d is FileOfferDialog && d.sent == null && d.selection == null) {
        s.dialog = FileOfferDialog(d.chat, path: path);
      }
    case ConfirmOffer(:final review):
      final d = s.dialog;
      // Nothing is sent of a path the core would have to guess at, nor
      // while it is busy with another file, which it would refuse.
      if (d is! FileOfferDialog ||
          (review != null || d.selection != null) && review != d) {
        return;
      }
      if (s.activeChat == d.chat) _offer(s, effects, d);
    case StopFileWork(:final seq):
      final pending = s.core.filePending;
      if (pending == null || pending.seq != seq || !s.fileStoppable(pending)) {
        return;
      }
      // If Stop races a successful receipt, don't start the next file.
      final d = s._asked<FileOfferDialog>((d) => d.sent == seq);
      if (d?.selection != null) {
        s._change(d!, FileOfferDialog._files(d.chat, [d.path], sent: seq));
      }
      s.stopping[s.nextSeq] = seq;
      _send(s, effects, Command.fileCancelPending(seq));
    case HostFileOpened(:final file):
      // From its card, in the log or in the list of files.
      final back = s.dialog;
      if (back is! FilesDialog?) return;
      final f = s.file(file);
      if (f == null ||
          !s.canPlayFile(f) ||
          s.fileBusy(f) ||
          s.diskBusy ||
          s.coreStopped != null) {
        return;
      }
      s.dialog = WatchHostDialog(file, back: back);
    case HostFileClosed():
      if (s.dialog is WatchHostDialog) s.dialog = null;
    case ExportPath(:final path):
      final d = s.dialog;
      // What has been sent is not changed under the answer to it.
      if (d is FileExportDialog && d.sent == null) {
        s.dialog = FileExportDialog(
          d.file,
          path: path,
          open: d.open,
          folderRevision: d.folderRevision,
        );
      }
    case ConfirmExport():
      final d = s.dialog;
      // Nothing is sent of a place the core would have to guess at.
      if (d is! FileExportDialog ||
          d.sent != null ||
          s.diskBusy ||
          pathProblem(d.path) != null) {
        return;
      }
      final f = s._exportCard(d);
      if (f == null || s.fileBusy(f) || s.coreStopped != null) {
        s.dialog = null;
        return;
      }
      // The dialog waits for the answer, and alone has the path.
      s.dialog = FileExportDialog(
        d.file,
        folderRevision: d.folderRevision,
        path: d.path,
        open: d.open,
        sent: s.nextSeq,
      );
      _askFile(s, effects, d.file, 'export', path: d.path);
  }
}

/// Offers the first file of [d], in front or set aside.
void _offer(
  UiState s,
  List<Effect> effects,
  FileOfferDialog d, {
  String? said,
}) {
  if (d.sent != null ||
      pathProblem(d.path) != null ||
      s.attachBlocked(d.chat) != null ||
      s.core.simulated ||
      s.chat(d.chat) == null) {
    return;
  }
  if (s.isDirect(d.chat)) {
    if (s.savingCouriers) return;
    if (s._needsDisclosure) {
      if (s.dialog != d) return;
      s.courierError = null;
      s.dialog = CourierDialog(s.memberScope, offer: d);
      return;
    }
  }
  if (s.core.fileUses != null) {
    s._change(d, null);
    _addFile(s, effects, d.chat, d.path);
    return;
  }
  // A new id each time: the same id with another file is a conflict.
  final id = _newPostId(s, d.chat);
  s.offering.add(s.nextSeq);
  s._change(d, d._update(sent: s.nextSeq, refused: said));
  _send(
    s,
    effects,
    Command.file(op: 'offer', chat: d.chat, id: id, path: d.path),
  );
}

void _askFile(
  UiState s,
  List<Effect> effects,
  FileKey file,
  String op, {
  String? path,
}) {
  s.filing[s.nextSeq] = (file: file, op: op);
  _send(
    s,
    effects,
    Command.file(
      op: op,
      chat: file.chat,
      id: file.id,
      sender: file.sender,
      path: path,
    ),
  );
}
