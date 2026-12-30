/// One submission from the composer. Names here are what the person typed,
/// not routing keys. The caller must resolve them unambiguously in context.
sealed class ComposerCommand {
  const ComposerCommand();
}

class PlainText extends ComposerCommand {
  const PlainText(this.text);
  final String text;
}

/// Requires the selected reply in the current chat. Never fall back to a
/// standalone post if that selection is missing or no longer available.
class ReplyCommand extends ComposerCommand {
  const ReplyCommand(this.text);
  final String text;
}

class MsgCommand extends ComposerCommand {
  const MsgCommand(this.target, this.text);
  final String target, text;
}

class JoinCommand extends ComposerCommand {
  const JoinCommand(this.channel);
  final String channel;
}

class QueryCommand extends ComposerCommand {
  const QueryCommand(this.target);
  final String target;
}

class NickCommand extends ComposerCommand {
  const NickCommand(this.name);
  final String name;
}

class HelpCommand extends ComposerCommand {
  const HelpCommand(this.command);

  /// A native or enabled extension word, or null for the whole list.
  final String? command;
}

class PrivateCommand extends ComposerCommand {
  const PrivateCommand(this.word, this.argument);
  final String word, argument;
}

class MeCommand extends ComposerCommand {
  const MeCommand(this.text);
  final String text;
}

class PollCommand extends ComposerCommand {
  const PollCommand(this.question);

  /// What to ask, or nothing yet.
  final String question;
}

/// Show [message] locally and keep the draft. Nothing should be sent.
class InvalidCommand extends ComposerCommand {
  const InvalidCommand(this.message);
  final String message;
}

const commandUsage = {
  'reply': '/reply TEXT',
  'msg': '/msg TARGET TEXT',
  'join': '/join CHANNEL',
  'query': '/query TARGET',
  'nick': '/nick NAME',
  'help': '/help [COMMAND]',
  'me': '/me TEXT',
  'poll': '/poll [QUESTION]',
};

final _lineBreak = RegExp(r'[\n\v\f\r\x85\u2028\u2029]');
final _separator = RegExp(r'[ \t]');
final _control = RegExp(r'[\x00-\x1f\x7f-\x9f]');
const _quotes = {'"': '"', "'": "'", '“': '”', '‘': '’'};

/// Only a slash at offset zero introduces a command. `//` escapes one
/// slash, even across lines. Reject a slash-led
/// paste rather than executing its first line or posting a private message
/// in the current chat.
///
/// Command words ignore case. A space or tab separates arguments; after
/// the separator before TEXT everything is literal, including more spaces.
/// `/join`, `/query` and `/nick` take the whole remaining name, trimmed.
/// For `/msg`, quote a name containing spaces: `/msg "Sam Lee" hello`.
/// Single and typographic quotes work too. Inside quotes a backslash
/// escapes the closing quote or another backslash.
ComposerCommand parseCommand(String draft, {Iterable<String>? extensions}) =>
    _parse(draft, editing: false, extensions: extensions);

/// Bind a destination as soon as the name is typed. The directory can
/// change even between `/msg NAME` and the space introducing its body.
({String name, bool dm})? commandAddress(String draft) {
  if (!draft.startsWith('/') || draft.startsWith('//')) return null;
  return switch (_parse(draft, editing: true)) {
    JoinCommand(:final channel) => (name: channel, dm: false),
    MsgCommand(:final target) ||
    QueryCommand(:final target) => (name: target, dm: true),
    _ => null,
  };
}

ComposerCommand _parse(
  String draft, {
  required bool editing,
  Iterable<String>? extensions,
}) {
  if (!draft.startsWith('/')) return PlainText(draft);
  if (draft.startsWith('//')) return PlainText(draft.substring(1));
  if (!editing && _lineBreak.hasMatch(draft)) {
    return const InvalidCommand(
      'Commands take one line. Start with // to send this text literally.',
    );
  }

  final split = draft.indexOf(_separator);
  final word = draft.substring(1, split < 0 ? null : split).toLowerCase();
  final usage = commandUsage[word];
  final args = split < 0 ? '' : draft.substring(split + 1);
  if (usage == null) {
    if (extensions != null) {
      return extensions.contains(word)
          ? PrivateCommand(word, args)
          : const InvalidCommand('No such command.');
    }
    return const InvalidCommand(
      'Unknown command. Try /help or start with // to send a literal slash.',
    );
  }
  if (word == 'help') {
    final topic = args.trim().toLowerCase();
    if (topic.isEmpty) return const HelpCommand(null);
    final key = topic.startsWith('/') ? topic.substring(1) : topic;
    if (commandUsage.containsKey(key) || extensions?.contains(key) == true) {
      return HelpCommand(key);
    }
    if (extensions != null) return const InvalidCommand('No such command.');
    return const InvalidCommand('Unknown command. Try /help for the list.');
  }
  if (word == 'poll') return PollCommand(args.trim());
  InvalidCommand invalid() => InvalidCommand(
    word == 'msg'
        ? 'Usage: $usage. Quote names with spaces: /msg "Sam Lee" hello'
        : 'Usage: $usage',
  );
  if (args.trim().isEmpty) return invalid();
  if (word == 'reply') return ReplyCommand(args);
  if (word == 'me') return MeCommand(args);

  final input = args.trimLeft();
  final parsed = _name(input, whole: word != 'msg');
  if (parsed == null) return invalid();
  final (name, rest) = parsed;
  if (name.trim().isEmpty || _control.hasMatch(name)) return invalid();
  if (word == 'msg') {
    if (editing && rest.isEmpty) return MsgCommand(name, '');
    if (!rest.startsWith(_separator) || !editing && rest.trim().isEmpty) {
      return invalid();
    }
    return MsgCommand(name, rest.substring(1));
  }
  if (rest.trim().isNotEmpty) return invalid();
  return switch (word) {
    'join' => JoinCommand(name),
    'query' => QueryCommand(name),
    'nick' => NickCommand(name),
    _ => invalid(),
  };
}

// Never reinterpret a broken quoted target as a shorter, unquoted one.
(String, String)? _name(String input, {required bool whole}) {
  final close = _quotes[input[0]];
  if (close != null) {
    final name = StringBuffer();
    for (var i = 1; i < input.length; i++) {
      if (input[i] == close) return (name.toString(), input.substring(i + 1));
      if (input[i] == r'\') {
        i++;
        if (i == input.length || (input[i] != close && input[i] != r'\')) {
          return null;
        }
      }
      name.write(input[i]);
    }
    return null;
  }
  final end = whole ? -1 : input.indexOf(_separator);
  final name = end < 0 ? input.trimRight() : input.substring(0, end);
  if (name.contains('"')) return null;
  return (name, end < 0 ? '' : input.substring(end));
}
