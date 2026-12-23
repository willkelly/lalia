part of 'protocol.dart';

/// The two boundaries of the current imported window. Cursors are opaque.
typedef DiscordHistory = ({String? older, String? newer});

/// `count` covers the whole source, even when its window is not loaded.
typedef DiscordChannelWindow = ({
  int count,
  String? older,
  String? newer,
  bool loaded,
});

enum DiscordDirection { older, newer, latest }

const _maxDiscordChannels = 32;
final _discordToken = RegExp(r'^[0-9a-f]{48}$');

// Snowflakes are positive u64s. Keep the exact digits even on the web.
const _maxSnowflake = '18446744073709551615';
final _snowflakeDigits = RegExp(r'^[1-9][0-9]{0,19}$');

bool _validSnowflake(String value) =>
    _snowflakeDigits.hasMatch(value) &&
    (value.length < _maxSnowflake.length ||
        value.compareTo(_maxSnowflake) <= 0);

String _snowflake(String value) {
  if (!_validSnowflake(value)) {
    throw const FormatException('Invalid Discord ID');
  }
  return value;
}

/// A canonical source may have a saved draft even after leaving the directory.
({String guild, String channel})? discordSource(String chat) {
  if (chat.split('-') case [
    '#discord',
    final guild,
    final channel,
  ] when _validSnowflake(guild) && _validSnowflake(channel)) {
    return (guild: guild, channel: channel);
  }
  return null;
}

({String guild, String channel}) _discordSource(String chat) =>
    discordSource(chat) ??
    (throw const FormatException('Invalid Discord chat ID'));

DiscordChannelWindow _discordWindow(String chat, Object? value) {
  final source = _discordSource(chat);
  if (value case {
    'count': int count,
    'older': String? older,
    'newer': String? newer,
    'loaded': bool loaded,
  } when count >= 0) {
    for (final token in [older, newer].nonNulls) {
      // Three big-endian u64s, including IDs beyond JS integer precision.
      String id(int start) => BigInt.parse(
        token.substring(start, start + 16),
        radix: 16,
      ).toString();
      if (!_discordToken.hasMatch(token) ||
          id(0) == '0' ||
          id(16) != source.guild ||
          id(32) != source.channel) {
        throw const FormatException('Invalid Discord channel cursor');
      }
    }
    return (count: count, older: older, newer: newer, loaded: loaded);
  }
  throw const FormatException('Invalid Discord channel window');
}

/// Metadata only. Neither an offer nor a source of links.
class DiscordAttachment {
  DiscordAttachment._(Map<String, Object?> j)
    : id = _snowflake(_need<String>(j, 'id')),
      filename = _need<String>(j, 'filename'),
      contentType = _opt<String>(j, 'content_type'),
      _size = switch (j['size']) {
        final int n when n >= 0 => n,
        // The VM decodes u64s above the signed range as doubles.
        final double n
            when n >= 9223372036854775808.0 && n <= 18446744073709551616.0 =>
          n,
        '0' => '0',
        final String s => _snowflake(s),
        _ => throw const FormatException('Invalid Discord attachment size'),
      };

  final String id, filename;
  final String? contentType;
  final Object _size;

  // JSON numbers outside the exact integer range can have been rounded.
  String? get bytes => switch (_size) {
    final String s => s,
    final int n when n <= 9007199254740991 => '$n',
    _ => null,
  };

  Map<String, Object?> toJson() => {
    'id': id,
    'filename': filename,
    'size': _size,
    'content_type': contentType,
  };
}

/// The bridge's attribution, never a network account or signed chat event.
class DiscordImport {
  DiscordImport._(Map<String, Object?> row, Map<String, Object?> origin)
    : guild = _snowflake(_need<String>(origin, 'guild')),
      channel = _snowflake(_need<String>(origin, 'channel')),
      authorId = switch (_opt<String>(origin, 'author_id')) {
        final id? => _snowflake(id),
        null => null,
      },
      authorName = _opt<String>(origin, 'author_name'),
      messageId = _snowflake(_need<String>(row, 'message_id')),
      edited = _need<bool>(row, 'edited'),
      deleted = _need<bool>(row, 'deleted'),
      unavailable = _opt<bool>(row, 'discord_gap') ?? false,
      damaged = _opt<bool>(row, 'discord_damaged') ?? false,
      attachments = [
        for (final item in _need<List<Object?>>(row, 'attachments'))
          DiscordAttachment._(_as<Map<String, Object?>>(item)),
      ] {
    if (origin['source'] != 'discord' || attachments.length > 10) {
      throw const FormatException('Invalid Discord import');
    }
  }

  final String guild, channel, messageId;
  final String? authorId, authorName;
  final bool edited, deleted, unavailable, damaged;
  final List<DiscordAttachment> attachments;

  String get scopedId => 'discord:$guild:$channel:$messageId';

  void _check(Row row, {required bool scoped}) {
    if (row.chat != (scoped ? '#discord-$guild-$channel' : generalChannel.id) ||
        row.author != 'discord:${authorId ?? 'unknown'}' ||
        (row.id != scopedId && (scoped || row.id != 'discord:$messageId')) ||
        row.ts == null ||
        row.status != 'received' ||
        row.attempt != 0 ||
        row.confirmed ||
        row.eventId != null ||
        row.gap != null ||
        row.hasRichContent ||
        (unavailable || damaged) &&
            (unavailable && damaged ||
                edited ||
                deleted ||
                row.disputed ||
                authorId != null ||
                authorName != null ||
                attachments.isNotEmpty ||
                row.text !=
                    (damaged
                        ? 'This message is damaged on this device'
                        : 'Discord message unavailable')) ||
        deleted &&
            (row.text != 'deleted on Discord' || attachments.isNotEmpty)) {
      throw const FormatException('Invalid Discord row');
    }
  }

  Map<String, Object?> toJson() => {
    'origin': {
      'source': 'discord',
      'guild': guild,
      'channel': channel,
      'author_id': authorId,
      'author_name': authorName,
    },
    'message_id': messageId,
    'edited': edited,
    'deleted': deleted,
    if (unavailable) 'discord_gap': true,
    if (damaged) 'discord_damaged': true,
    'attachments': [for (final a in attachments) a.toJson()],
  };
}
