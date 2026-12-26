/// What the core announces now (doc/design/notifications.md). It is the
/// whole state and not a list of events, so the same one can come twice.
typedef Alerts = ({int rings, List<Alert> chats});

/// All that is announced in one chat. [number] grows with every new call;
/// [author], [text] and its [channels] are those of the message [item], and
/// [outside] is the name of a writer whose message a bridge brought here, empty
/// if nobody could read it.
typedef Alert = ({
  String chat,
  int number,
  int count,
  String item,
  String author,
  String? outside,
  String text,
  Map<String, String> channels,
});

/// What of a chat is announced.
enum AlertLevel { nothing, mentions, everything }

AlertLevel? alertLevelFrom(Object? wire) => AlertLevel.values.asNameMap()[wire];

/// Null for a core that announces nothing itself.
Alerts? alertsFrom(Object? wire) => switch (wire) {
  {'rings': int rings, 'chats': List<Object?> chats} => (
    rings: rings,
    chats: [
      for (final chat in chats)
        if (chat case {
          'chat': String id,
          'number': int number,
          'count': int count,
          'item': String item,
          'author': String author,
          'text': String text,
        })
          (
            chat: id,
            number: number,
            count: count,
            item: item,
            author: author,
            outside: switch (chat['outside']) {
              final String name => name,
              _ => null,
            },
            text: text,
            channels: switch (chat['channels']) {
              final Map<String, String> channels => channels,
              _ => const {},
            },
          ),
    ],
  ),
  _ => null,
};
