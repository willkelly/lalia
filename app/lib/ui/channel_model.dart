part of 'model.dart';

enum ChannelChange { rename, archive, restore }

/// Change a channel for everyone. It stays open until the core has answered.
/// If the person closes it before, a refusal shows above the chat.
class ChannelDialog extends Dialog {
  const ChannelDialog(
    this.chat,
    this.change, {
    required this.name,
    required this.text,
    this.sent,
    this.error,
  });
  final String chat;
  final ChannelChange change;

  /// The name that the person has seen. The core renames only from this one.
  final String name;
  final String text;
  final int? sent;
  final String? error;

  /// The next try starts from the present name [now], so say it if the person
  /// has not seen it yet.
  ChannelDialog _refused(String error, [String? now]) => ChannelDialog(
    chat,
    change,
    name: now ?? name,
    text: text,
    error: now == null || now == name || error.contains('“$now”')
        ? error
        : '$error Meanwhile somebody has renamed this channel to “$now”.',
  );

  @override
  Map<String, Object?> toJson() => {
    'dialog': '${change.name}-channel',
    'chat': chat,
    'name': name,
    'text': text,
    'sent': ?sent,
    'error': ?error,
  };
}

sealed class ChannelEvent extends UiEvent {
  const ChannelEvent();
}

class OpenChannel extends ChannelEvent {
  const OpenChannel(this.chat, this.change);
  final String chat;
  final ChannelChange change;
}

class ChannelRenamed extends ChannelEvent {
  const ChannelRenamed(this.text);
  final String text;
}

class SaveChannel extends ChannelEvent {
  const SaveChannel();
}

extension ChannelRights on UiState {
  bool canChangeChannel(String id) =>
      core.changesChannels && coreStopped == null && isNative(id) && listed(id);
}

void _channelEvent(UiState s, ChannelEvent event, List<Effect> effects) {
  final d = s.dialog;
  switch (event) {
    case OpenChannel(:final chat, :final change):
      if (d != null || !s.canChangeChannel(chat)) return;
      final name = s.chat(chat)!.name;
      s.dialog = ChannelDialog(chat, change, name: name, text: name);
    case ChannelRenamed(:final text):
      if (d is! ChannelDialog || d.sent != null) return;
      s.dialog = ChannelDialog(d.chat, d.change, name: d.name, text: text);
    case SaveChannel():
      if (d is! ChannelDialog || d.sent != null) return;
      if (!s.canChangeChannel(d.chat)) {
        s.dialog = d._refused('This channel cannot be changed now.');
        return;
      }
      final typed = _Naming(d.text);
      final Command command;
      if (d.change == ChannelChange.rename) {
        if (typed.nameError case final error?) {
          s.dialog = d._refused(error);
          return;
        }
        command = Command.renameChannel(
          d.chat,
          from: d.name,
          to: typed.bareName,
        );
      } else {
        command = Command.archiveChannel(
          d.chat,
          archived: d.change == ChannelChange.archive,
        );
      }
      s.dialog = ChannelDialog(
        d.chat,
        d.change,
        name: d.name,
        text: d.text,
        sent: s.nextSeq,
      );
      _send(s, effects, command);
  }
}
