import 'dart:convert';

import '../core/core.dart' show DraftStore;
import 'model.dart';

/// Where the person's own choices on this device are kept.
abstract interface class ChoiceStore {
  /// Null if there is a text that cannot be read. The next [write] then puts
  /// it aside. If reading fails, nothing may be written.
  Future<ChannelPreferences?> read();
  Future<void> write(ChannelPreferences choices);
}

/// In the profile, beside the messages and the drafts.
class NodeChoices implements ChoiceStore {
  NodeChoices(this._node);
  final DraftStore _node;

  Future<SavedChoices?> _load() async {
    final saved = await _node.loadSettings();
    try {
      return readChoices(saved == null ? null : utf8.decode(saved));
    } on FormatException {
      return null;
    }
  }

  @override
  Future<ChannelPreferences?> read() async => (await _load())?.choices;

  @override
  Future<void> write(ChannelPreferences choices) async {
    final saved = await _load();
    await _node.saveSettings(
      utf8.encode(writeChoices(saved?.fields ?? const {}, choices)),
      keepOld: saved == null,
    );
  }
}

typedef SavedChoices = ({
  ChannelPreferences choices,
  Map<String, Object?> fields,
});

/// A field that is missing, or that a later version writes in another form,
/// has its first value.
SavedChoices readChoices(String? saved) {
  if (saved == null) {
    return (choices: const ChannelPreferences(), fields: const {});
  }
  final Object? json = jsonDecode(saved);
  if (json is! Map<String, Object?>) throw const FormatException();
  Set<String> ids(String key) => Set.unmodifiable(_ids(json[key]) ?? const {});
  final lastChat = json['lastChat'];
  return (
    choices: ChannelPreferences(
      dimmed: ids('dimmed'),
      hiddenNotes: ids('hiddenNotes'),
      lastChat: lastChat is String ? lastChat : null,
      variableWidth: json['variableWidth'] == true,
      externalMedia:
          !json.containsKey('externalMedia') || json['externalMedia'] == true,
      messageSound: json['messageSound'] != false,
      messageText: json['messageText'] != false,
    ),
    fields: json,
  );
}

Iterable<String>? _ids(Object? value) =>
    value is List<Object?> && value.every((id) => id is String)
    ? value.whereType<String>()
    : null;

/// [choices] over [fields]. What a later version wrote stays, also where it
/// has another form for a field that is known here.
String writeChoices(Map<String, Object?> fields, ChannelPreferences choices) {
  bool known(String key, Object? value) => switch (key) {
    'lastChat' => value is String?,
    'variableWidth' ||
    'externalMedia' ||
    'messageSound' ||
    'messageText' => value is bool,
    _ => _ids(value) != null,
  };
  final all = {
    ...choices.toJson(),
    // These are left out while they have their first value.
    if (fields.containsKey('hiddenNotes'))
      'hiddenNotes': choices.hiddenNotes.toList(),
    if (fields.containsKey('variableWidth'))
      'variableWidth': choices.variableWidth,
    if (fields.containsKey('externalMedia'))
      'externalMedia': choices.externalMedia,
    if (fields.containsKey('messageSound'))
      'messageSound': choices.messageSound,
    if (fields.containsKey('messageText')) 'messageText': choices.messageText,
  };
  return jsonEncode({
    ...fields,
    for (final MapEntry(:key, :value) in all.entries)
      if (!fields.containsKey(key) || known(key, fields[key])) key: value,
  });
}
