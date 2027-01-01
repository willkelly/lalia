import 'dart:convert';

import '../core/core.dart' show Core, DraftStore;
import '../core/voice.dart' show VoiceEffect;
import 'appearance_file.dart';
import 'model.dart';
import 'subtitle_choices.dart';
import 'theme_file.dart';

/// Where the person's own choices on this device are kept.
abstract interface class ChoiceStore {
  /// Null if there is a text that cannot be read. The next [write] then puts
  /// it aside. If reading fails, nothing may be written.
  Future<ChannelPreferences?> read();
  Future<void> write(
    ChannelPreferences choices, {
    bool replaceWindow = false,
    bool replaceTheme = false,
  });
}

/// In the profile, beside the messages and the drafts.
class NodeChoices implements ChoiceStore {
  NodeChoices(this._node);
  final DraftStore _node;

  /// The first window needs the colours before it has a chat. Leave the
  /// very same answer (including a read error) for the first history.
  static Future<NodeChoices?> open(Core? core) async {
    if (core is! DraftStore) return null;
    final file = NodeChoices(core);
    final first = file.read();
    file._first = first;
    try {
      file._theme = (await first)?.theme;
    } on Object {
      // The history reports the failure and prevents writes as usual.
    }
    return file;
  }

  Future<ChannelPreferences?>? _first;
  SharedTheme? _theme;
  SharedTheme? openingTheme(Core core) {
    if (!identical(core, _node)) throw StateError('Different profile');
    return _theme;
  }

  Future<SavedChoices?> _load() async {
    final saved = await _node.loadSettings();
    try {
      return readChoices(saved == null ? null : utf8.decode(saved));
    } on FormatException {
      return null;
    }
  }

  @override
  Future<ChannelPreferences?> read() async {
    final first = _first;
    _first = null;
    if (first != null) return first;
    return (await _load())?.choices;
  }

  @override
  Future<void> write(
    ChannelPreferences choices, {
    bool replaceWindow = false,
    bool replaceTheme = false,
  }) async {
    final saved = await _load();
    await _node.saveSettings(
      utf8.encode(
        (saved ?? readChoices(null)).encode(
          choices,
          replaceWindow: replaceWindow,
          replaceTheme: replaceTheme,
        ),
      ),
      keepOld: saved == null,
    );
  }
}

class SavedChoices {
  const SavedChoices._(this.choices, this.fields, this._unknownWindow);
  final ChannelPreferences choices;
  final Map<String, Object?> fields;
  final String? _unknownWindow;

  String encode(
    ChannelPreferences next, {
    required bool replaceWindow,
    bool replaceTheme = false,
  }) {
    final raw = _unknownWindow;
    final rest = {...fields};
    if (!replaceTheme) {
      next = next.copyWith(theme: (choices.theme, choices.unknownTheme));
    }
    if (raw != null) {
      rest.remove('window');
      if (replaceWindow) {
        rest.remove('windowFolds');
      } else {
        next = next.copyWith(window: (null,));
      }
    }
    final text = writeChoices(rest, next);
    return raw != null && !replaceWindow
        ? '{"window":$raw,${text.substring(1)}'
        : text;
  }
}

// The JSON is already validated. Retain the original spelling, even of
// numbers that would lose precision on a decode/encode round trip.
String _fieldSource(String source, String key) {
  final tokens = RegExp(r'[{}\[\],]|("(?:[^"\\]|\\.)*")\s*(:)?');
  var depth = 0;
  int? start;
  String? result;
  for (final token in tokens.allMatches(source)) {
    if (depth == 1 && start != null && (token[0] == ',' || token[0] == '}')) {
      result = source.substring(start, token.start);
      start = null;
    }
    switch (token[0]) {
      case '{' || '[':
        depth++;
      case '}' || ']':
        depth--;
      default:
        if (depth == 1 && token[2] != null && jsonDecode(token[1]!) == key) {
          start = token.end;
        }
    }
  }
  return result!;
}

TalkChoice? _talk(Object? field) {
  if (field is! Map<String, Object?>) return null;
  final key = field['key'];
  if (key is! int || !availableTalkKey(key)) return null;
  if (field.length == 1) return (key: key, trigger: null);
  final trigger = field['trigger'];
  if (field.length != 2 || trigger is! String || trigger.trim().isEmpty) {
    return null;
  }
  return (key: key, trigger: trigger);
}

/// A field that is missing, or that a later version writes in another form,
/// has its first value.
SavedChoices readChoices(String? saved) {
  if (saved == null) {
    return const SavedChoices._(ChannelPreferences(), {}, null);
  }
  final Object? json = jsonDecode(saved);
  if (json is! Map<String, Object?>) throw const FormatException();
  Set<String> ids(String key) => Set.unmodifiable(_ids(json[key]) ?? const {});
  final lastChat = json['lastChat'];
  final window = SavedWindow.read(json['window'], folds: json['windowFolds']);
  SharedTheme? theme;
  final encoded = json['theme'];
  if (encoded is String &&
      encoded.length <= (AppearanceFile.limit + 2) ~/ 3 * 4) {
    try {
      theme = SharedTheme.read(
        AppearanceFile.read(AppearanceKind.theme.suffix, base64Decode(encoded)),
      );
    } on FormatException {
      // A newer theme format must not cost the person their other choices.
    }
  }
  return SavedChoices._(
    ChannelPreferences(
      theme: theme,
      unknownTheme: theme == null && encoded != null
          ? _fieldSource(saved, 'theme')
          : null,
      window: window,
      dimmed: ids('dimmed'),
      order: List.unmodifiable(ids('channelOrder')),
      pinned: List.unmodifiable(ids('pinnedChannels')),
      quietDays: switch (json['quietDays']) {
        final int days when isQuietDays(days) => days,
        _ => firstQuietDays,
      },
      lastChat: lastChat is String ? lastChat : null,
      variableWidth: json['variableWidth'] == true,
      lines: {
        for (final choice in LineChoice.values)
          if (json[choice.name] case final bool value) choice: value,
      },
      externalMedia:
          !json.containsKey('externalMedia') || json['externalMedia'] == true,
      filmVolume: switch (json['filmVolume']) {
        final int level when _level(level) => level,
        _ => 100,
      },
      filmSound: switch (json['filmSound']) {
        final String code when code.isNotEmpty && code.length <= 35 => code,
        _ => null,
      },
      filmSubtitles: SubtitleChoices.read(json['filmSubtitles']),
      messageSound: json['messageSound'] != false,
      messageText: json['messageText'] != false,
      hideNotificationOffer: json['hideNotificationOffer'] == true,
      admin: json['admin'] == true,
      talk: _talk(json['talk']) ?? initialTalkChoice,
      effectsOff: {
        for (final effect in VoiceEffect.values)
          if (switch (json[effect.key]) {
            final bool on => !on,
            _ => VoiceEffect.offAtFirst.contains(effect),
          })
            effect,
      },
      speechMark: switch (json['speechMark']) {
        final int mark when mark >= 0 && mark <= 100 => mark,
        _ => null,
      },
    ),
    json,
    window == null && json['window'] != null
        ? _fieldSource(saved, 'window')
        : null,
  );
}

bool _level(Object? value) => value is int && value >= 1 && value <= 100;

Iterable<String>? _ids(Object? value) =>
    value is List<Object?> && value.every((id) => id is String)
    ? value.whereType<String>()
    : null;

/// [choices] over [fields]. What a later version wrote stays, also where it
/// has another form for a field that is known here.
String writeChoices(Map<String, Object?> fields, ChannelPreferences choices) {
  final switches = {for (final effect in VoiceEffect.values) effect.key};
  bool known(String key, Object? value) => switch (key) {
    'window' => value == null || SavedWindow.read(value) != null,
    'windowFolds' => true,
    'lastChat' || 'filmSound' => value is String?,
    'speechMark' => value is int?,
    // An unknown form stays until this particular choice is made here.
    'quietDays' => isQuietDays(value) || choices.quietDays != firstQuietDays,
    'straightEdge' || 'hyphens' =>
      value is bool? || choices.lines.keys.any((choice) => choice.name == key),
    'talk' => _talk(value) != null,
    'filmVolume' => _level(value),
    'filmSubtitles' => value is Map<String, Object?>,
    'variableWidth' ||
    'externalMedia' ||
    'messageSound' ||
    'messageText' ||
    'hideNotificationOffer' ||
    'admin' => value is bool,
    _ when switches.contains(key) => value is bool,
    _ => _ids(value) != null,
  };
  if (fields.containsKey('window') &&
      !known('window', fields['window']) &&
      choices.window != null) {
    throw const FormatException('Unknown saved layout');
  }
  if (fields.containsKey('talk') &&
      !known('talk', fields['talk']) &&
      choices.talk != initialTalkChoice) {
    throw const FormatException('Unknown talk key settings');
  }
  final all = {
    ...choices.toJson(),
    if (choices.window == null &&
        fields.containsKey('windowFolds') &&
        fields.containsKey('window') &&
        known('window', fields['window']))
      'windowFolds': const <String, bool>{},
    if (fields.containsKey('window')) 'window': choices.window?.json,
    // These are left out while they have their first value.
    if (fields.containsKey('variableWidth'))
      'variableWidth': choices.variableWidth,
    for (final choice in LineChoice.values)
      if (fields.containsKey(choice.name)) choice.name: choices.lines[choice],
    if (fields.containsKey('channelOrder')) 'channelOrder': choices.order,
    if (fields.containsKey('pinnedChannels')) 'pinnedChannels': choices.pinned,
    if (fields.containsKey('quietDays')) 'quietDays': choices.quietDays,
    if (fields.containsKey('externalMedia'))
      'externalMedia': choices.externalMedia,
    if (fields.containsKey('filmVolume')) 'filmVolume': choices.filmVolume,
    if (fields.containsKey('messageSound'))
      'messageSound': choices.messageSound,
    if (fields.containsKey('messageText')) 'messageText': choices.messageText,
    if (fields.containsKey('hideNotificationOffer'))
      'hideNotificationOffer': choices.hideNotificationOffer,
    if (fields.containsKey('admin')) 'admin': choices.admin,
    if (fields.containsKey('speechMark')) 'speechMark': choices.speechMark,
    if (fields.containsKey('talk') && choices.talk == initialTalkChoice)
      'talk': {'key': choices.talk.key},
    for (final effect in VoiceEffect.values)
      if (fields.containsKey(effect.key))
        effect.key: !choices.effectsOff.contains(effect),
  };
  if (fields['filmSubtitles'] case final Map<String, Object?> previous) {
    final updated = choices.filmSubtitles.toJson();
    final known = SubtitleChoices.read(previous).toJson();
    all['filmSubtitles'] = {
      ...previous,
      for (final entry in updated.entries)
        if (!previous.containsKey(entry.key) || known.containsKey(entry.key))
          entry.key: entry.value,
    };
  }
  final text = jsonEncode({
    ...({...fields}..remove('theme')),
    for (final MapEntry(:key, :value) in all.entries)
      if (key == 'theme' || !fields.containsKey(key) || known(key, fields[key]))
        key: value,
  });
  final raw = choices.unknownTheme;
  return raw == null ? text : '{"theme":$raw,${text.substring(1)}';
}
