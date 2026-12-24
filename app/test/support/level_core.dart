import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';

/// A reference core that also keeps the settings of each chat, as the real
/// one does. A refusal is for the test to add.
class LevelCore extends ReferenceCore {
  LevelCore({super.chats});

  /// The choice of each chat, and under null the one for all channels.
  final own = <String?, AlertLevel>{};
  final dimmed = <String>{};

  @override
  Stream<Snapshot> get snapshots => super.snapshots.map((s) {
    final ofChannels = own[null] ?? AlertLevel.mentions;
    return Snapshot.fromJson({
      ...s.toJson(),
      'chat_flags': true,
      'channel_alert': ofChannels.name,
      'alerts': {'rings': 0, 'chats': <Object?>[]},
      'chats': [
        for (final chat in s.chats)
          {
            ...chat.toJson(),
            'own_alert': ?own[chat.id]?.name,
            'alert':
                (own[chat.id] ??
                        (chat.isDm ? AlertLevel.everything : ofChannels))
                    .name,
            'dimmed': dimmed.contains(chat.id),
          },
      ],
    });
  });

  @override
  void send(Command command, int seq) {
    final chat = command.args['chat'] as String?;
    switch (command.op) {
      case 'set_alert':
        if (alertLevelFrom(command.args['level']) case final level?) {
          own[chat] = level;
        } else {
          own.remove(chat);
        }
      case 'set_dim':
        command.args['on']! as bool ? dimmed.add(chat!) : dimmed.remove(chat);
      case _:
        return super.send(command, seq);
    }
    super.send(const Command('snapshot'), seq);
  }
}
