part of 'drafts.dart';

typedef _Fields = Map<String, Object?>;
typedef _Book = ({_Fields history, _Fields extra, Map<String, _Draft> notes});

// The checksum covers the actual UTF-8 payload, not a second encoding of
// the fields this reader understands. Key order and spacing are immaterial.
Uint8List _encode(_Fields history, _Fields extra, List<_Fields> notes) =>
    _pack({...extra, ...history, 'notes': notes});

Uint8List _pack(_Fields fields) {
  final body = utf8.encode(jsonEncode(fields));
  return (BytesBuilder(copy: false)
        ..add(ascii.encode('${sha256.convert(body)}\n'))
        ..add(body))
      .takeBytes();
}

// jsonDecode otherwise silently replaces duplicate fields, including ones
// this reader does not understand. Count pairs before and after decoding.
Object? _json(String source) {
  var pairs = 0;
  final result = jsonDecode(
    source,
    reviver: (key, value) {
      if (key is String) pairs++;
      if (value is _Fields) pairs -= value.length;
      return value;
    },
  );
  if (pairs != 0) throw const FormatException();
  return result;
}

_Fields _legacy(Uint8List bytes) {
  // The old checksum omitted the first array element and its comma.
  final source = utf8.decode(bytes);
  const prefix = '["'.length + 64 + '",'.length;
  if (source.length <= prefix) throw const FormatException();
  final payload = '[${source.substring(prefix)}';
  final digest = sha256.convert(utf8.encode(payload));
  if (!source.startsWith('["$digest",')) throw const FormatException();
  if (_json(payload) case [final String binding, final List<Object?> notes]) {
    if (jsonDecode(binding) case [
      final path,
      final stamp,
      final simulated,
      final local,
      final remote,
    ]) {
      return {
        'path': path,
        'changed': stamp,
        'simulated': simulated,
        'local': local,
        'remote': remote,
        'notes': notes,
      };
    }
  }
  throw const FormatException();
}

_Fields _unpack(Uint8List bytes) {
  if (bytes.length < 66) throw const FormatException();
  final body = Uint8List.sublistView(bytes, 65);
  if (bytes[64] != 10 ||
      ascii.decode(Uint8List.sublistView(bytes, 0, 64)) !=
          '${sha256.convert(body)}') {
    throw const FormatException();
  }
  return _require<_Fields>(_json(utf8.decode(body)));
}

_Book _decode(Uint8List bytes) {
  if (bytes.length < 66) throw const FormatException();
  final legacy = bytes.first == 0x5b; // ["digest","history",[...]]
  final fields = legacy ? _legacy(bytes) : _unpack(bytes);
  final history = <String, Object?>{
    'path': _text(fields.remove('path')),
    'changed': _require<int>(fields.remove('changed')),
    'simulated': _require<bool>(fields.remove('simulated')),
    'local': _take<String?>(fields, 'local'),
    'remote': _take<String?>(fields, 'remote'),
  };
  final entries = _require<List<Object?>>(fields.remove('notes'));
  return (
    history: history,
    extra: fields,
    notes: _readNotes(entries, legacy: legacy),
  );
}

Map<String, _Draft> _readNotes(List<Object?> entries, {bool legacy = false}) {
  final notes = <String, _Draft>{};
  for (final entry in entries) {
    final data = _require<_Fields>(entry);
    if (legacy) {
      _expand(data, 'seen', ['seen', 'committed', 'last_edit']);
      _expand(data, 'base', ['revision', 'base']);
      _expand(data, 'draft', ['draft', 'ours', 'anchor', 'head']);
      _expand(data, 'refusal', ['refusal', 'reason']);
      _expand(data, 'sent', ['seq', 'sent', 'token', 'known', 'from', 'since']);
    }
    final draft = _readDraft(data);
    final key = noteLink(draft.note.chat, draft.note.id);
    if (notes.containsKey(key)) throw const FormatException();
    notes[key] = draft;
  }
  return notes;
}

void _expand(_Fields fields, String name, List<String> names) {
  if (!fields.containsKey(name)) return;
  final values = _require<List<Object?>>(fields.remove(name));
  if (values.length != names.length || names.any(fields.containsKey)) {
    throw const FormatException();
  }
  fields.addAll(Map.fromIterables(names, values));
}

T _require<T>(Object? value) =>
    value is T ? value : throw const FormatException();
T _take<T>(_Fields fields, String key) => fields.containsKey(key)
    ? _require<T>(fields.remove(key))
    : throw const FormatException();

// Consume every known key. The rest belongs to other readers; retain it
// verbatim as JSON values for as long as the entry survives.
_Draft _readDraft(_Fields fields) {
  final note =
      NotesSync(
          chat: _text(fields.remove('chat')),
          id: _text(fields.remove('id')),
        )
        ..wasEditable = true
        ..kept = _require<List<Object?>>(
          fields.remove('kept'),
        ).map(_text).toList();
  if (note.chat.isEmpty || note.id.isEmpty) throw const FormatException();
  var seen = 0;
  var committed = '';
  String? last;
  _Displaced? proof;
  if (fields.containsKey('displaced_token')) {
    final token = _text(fields.remove('displaced_token'));
    final digest = _text(fields.remove('displaced_digest'));
    final after = _take<int>(fields, 'displaced_after');
    if (!_token.hasMatch(token) || after < 0) throw const FormatException();
    // An older reader may have retained the extension while editing the
    // note or discarding this copy. It then no longer applies.
    if (!fields.containsKey('draft') &&
        note.kept.isNotEmpty &&
        _digest(note.kept.last) == digest) {
      proof = (token: token, digest: digest, after: after);
    }
  }
  if (fields.containsKey('draft')) {
    seen = _take<int>(fields, 'seen');
    committed = _text(fields.remove('committed'));
    last = _take<String?>(fields, 'last_edit');
    note
      ..base = _text(fields.remove('base'))
      ..revision = _take<int>(fields, 'revision')
      ..text = _text(fields.remove('draft'))
      ..ours = _origin(fields.remove('ours'), note.base, note.text)
      ..selBase = _take<int>(fields, 'anchor')
      ..selExtent = _take<int>(fields, 'head')
      ..field = note.text
      ..shown = same(note.text.length);
    if (note.revision < 0 ||
        seen < note.revision ||
        seen == note.revision && committed != note.base ||
        last != null && !_token.hasMatch(last) ||
        !_offset(note.text, note.selBase) ||
        !_offset(note.text, note.selExtent)) {
      throw const FormatException();
    }
    if (fields.containsKey('sent')) {
      final sent = _text(fields.remove('sent'));
      final seq = _take<int>(fields, 'seq');
      final token = _text(fields.remove('token'));
      if (seq < 0 || !_token.hasMatch(token) || sent == note.base) {
        throw const FormatException();
      }
      note
        ..sent = InFlight(
          seq,
          sent,
          token,
          _origin(fields.remove('from'), note.base, sent),
          base: note.revision,
          known: _take<bool>(fields, 'known'),
        )
        ..since = _origin(fields.remove('since'), sent, note.text);
    } else if (fields.containsKey('refusal')) {
      note.problem = Refusal(
        _text(fields.remove('refusal')),
        _text(fields.remove('reason')),
      );
    }
  }
  // Fail on partial proof instead of mistaking a damaged submission for
  // text that has never been offered.
  if (note.sent == null && note.text == note.base && !note.conflict ||
      fields.keys.any(_reserved.contains)) {
    throw const FormatException();
  }
  return _Draft(note, seen, committed, last, fields, proof: proof);
}

const _reserved = {
  'seen',
  'committed',
  'last_edit',
  'revision',
  'base',
  'draft',
  'ours',
  'anchor',
  'head',
  'refusal',
  'reason',
  'sent',
  'seq',
  'token',
  'from',
  'known',
  'since',
};
