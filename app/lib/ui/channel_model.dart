part of 'model.dart';

/// Archive or restore a channel for everyone. It stays open until the core has answered.
/// If the person closes it before, a refusal shows above the chat.
class ChannelDialog extends Dialog {
  const ChannelDialog(
    this.chat, {
    required this.name,
    required this.archive,
    this.sent,
    this.error,
  });
  final String chat, name;
  final bool archive;
  final int? sent;
  final String? error;

  ChannelDialog _refused(String error) =>
      ChannelDialog(chat, name: name, archive: archive, error: error);

  @override
  Map<String, Object?> toJson() => {
    'dialog': archive ? 'archive-channel' : 'restore-channel',
    'chat': chat,
    'name': name,
    'sent': ?sent,
    'error': ?error,
  };
}

/// A new name for a channel, typed at the place of its title.
class TitleEdit {
  const TitleEdit(
    this.chat, {
    required this.name,
    required this.text,
    this.sent,
    this.error,
    this.tried = const {},
  });
  final String chat;

  /// The name that the person has seen. The core renames only from this one.
  final String name;
  final String text;
  final int? sent;
  final String? error;

  /// The names that were sent, and nobody knows yet whether they were saved.
  final Set<String> tried;

  /// What was typed stays. An answer that is no refusal says nothing about
  /// whether it was done.
  TitleEdit _refused(String error, {required bool refused}) => TitleEdit(
    chat,
    name: name,
    text: text,
    error: error,
    tried: {...tried, if (sent != null && !refused) text.trim()},
  );

  /// The channel is called [now], which the person has not seen yet. If that
  /// is what they wanted, it was done, and there is nothing left to say.
  TitleEdit? _news(String now) {
    if (tried.isNotEmpty && text.trim() == now) return null;
    final untouched = text == name && tried.isEmpty;
    return TitleEdit(
      chat,
      name: now,
      text: untouched ? now : text,
      error: tried.contains(now)
          ? '“$now” was saved after all. Press Enter to change it.'
          : untouched || (error ?? '').contains('“$now”')
          ? error
          : [
              if (tried.isEmpty) ?error,
              'Somebody has renamed this channel to “$now”.',
            ].join(' '),
    );
  }

  Map<String, Object?> toJson() => {
    'chat': chat,
    'name': name,
    'text': text,
    'sent': ?sent,
    'error': ?error,
    if (tried.isNotEmpty) 'tried': [...tried],
  };
}

sealed class ChannelEvent extends UiEvent {
  const ChannelEvent();
}

class OpenChannel extends ChannelEvent {
  const OpenChannel(this.chat, {required this.archive});
  final String chat;
  final bool archive;
}

class EditTitle extends ChannelEvent {
  const EditTitle(this.chat);
  final String chat;
}

class SaveTitle extends ChannelEvent {
  const SaveTitle();
}

class ChannelRenamed extends ChannelEvent {
  const ChannelRenamed(this.text);
  final String text;
}

class SaveChannel extends ChannelEvent {
  const SaveChannel();
}

/// Stops waiting for the network. The core then answers the command.
class StopChannel extends ChannelEvent {
  const StopChannel();
}

const nameTaken = 'A channel already has this name.';

extension ChannelRights on UiState {
  /// The change of a channel that the open dialog or the title waits for.
  int? get channelSent => switch ((dialog, creation)) {
    (ChannelDialog(:final sent), _) => sent,
    (NewChannelDialog(), _Creating(:final sent)) => sent,
    (null, _) => title?.sent,
    _ => null,
  };

  /// Only a core that changes channels may have to ask the network.
  bool get canStopChannel =>
      channelSent != null && (core.changesChannels || core.renamesChannels);

  bool canChangeChannel(String id) =>
      core.changesChannels && coreStopped == null && isNative(id) && listed(id);

  /// Whether another channel than [except] has this name already. That is
  /// allowed, but worth a word.
  bool channelNameTaken(String name, {String? except}) {
    String bare(String name) =>
        foldName(name.trim()).replaceFirst(RegExp('^#'), '');
    final key = bare(name);
    return key.isNotEmpty &&
        core.chats.any(
          (c) =>
              c.id != except &&
              isPublicChannel(c.id) &&
              (bare(c.name) == key || c.searchKey == '#$key'),
        );
  }

  /// More people may rename a channel than archive it, and General too.
  bool canRenameChannel(String id) =>
      core.renamesChannels &&
      coreStopped == null &&
      isPublicChannel(id) &&
      listed(id);
}

const _cannotChange = 'This channel cannot be changed now.';

void _channelEvent(UiState s, ChannelEvent event, List<Effect> effects) {
  final d = s.dialog, title = s.title;
  switch (event) {
    case OpenChannel(:final chat, :final archive):
      if (d != null || !s.canChangeChannel(chat)) return;
      s.dialog = ChannelDialog(
        chat,
        name: s.chat(chat)!.name,
        archive: archive,
      );
    case StopChannel():
      if (s.canStopChannel) {
        _send(s, effects, Command.stopChannel(s.channelSent!));
      }
    case SaveChannel():
      if (d is! ChannelDialog || d.sent != null) return;
      if (!s.canChangeChannel(d.chat)) {
        s.dialog = d._refused(_cannotChange);
        return;
      }
      s.dialog = ChannelDialog(
        d.chat,
        name: d.name,
        archive: d.archive,
        sent: s.nextSeq,
      );
      _send(s, effects, Command.archiveChannel(d.chat, archived: d.archive));
    case EditTitle(:final chat):
      if (d != null || !s.canRenameChannel(chat)) return;
      if (s.activeChat != chat) _select(s, chat, beside: false);
      s
        ..drawerOpen = false
        ..finding = null;
      final name = s.chat(chat)!.name;
      s.title = TitleEdit(chat, name: name, text: name);
    case ChannelRenamed(:final text):
      if (title == null || title.sent != null) return;
      s.title = TitleEdit(
        title.chat,
        name: title.name,
        text: text,
        tried: title.tried,
      );
    case SaveTitle():
      if (title == null || title.sent != null) return;
      final typed = title.text.trim();
      // After an attempt without an answer it may not be the name any more.
      if (typed == title.name && title.tried.isEmpty) {
        s.title = null;
        return;
      }
      final error = s.canRenameChannel(title.chat)
          ? channelNameError(typed)
          : _cannotChange;
      if (error != null) {
        s.title = title._refused(error, refused: true);
        return;
      }
      s.title = TitleEdit(
        title.chat,
        name: title.name,
        text: title.text,
        sent: s.nextSeq,
        tried: title.tried,
      );
      _send(
        s,
        effects,
        Command.renameChannel(title.chat, from: title.name, to: typed),
      );
  }
}

/// While nothing is sent, the field knows the present name of the channel.
void _settleTitle(UiState s) {
  final title = s.title;
  if (title == null || title.sent != null) return;
  final now = s.chat(title.chat)?.name ?? title.name;
  if (now != title.name) s.title = title._news(now);
}
