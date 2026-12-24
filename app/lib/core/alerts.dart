/// What the core announces now (doc/design/notifications.md). It is the
/// whole state and not a list of events, so the same one can come twice.
typedef Alerts = ({int rings, List<Alert> chats});

/// All that is announced in one chat. [number] grows with every new call;
/// [author] and [text] are those of the message [item].
typedef Alert = ({
  String chat,
  int number,
  int count,
  String item,
  String author,
  String text,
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
            text: text,
          ),
    ],
  ),
  _ => null,
};
