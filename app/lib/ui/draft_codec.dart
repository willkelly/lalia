part of 'drafts.dart';

typedef _Fields = Map<String, Object?>;

// The checksum covers the actual UTF-8 payload, not a second encoding of
// the fields this reader understands. Key order and spacing are immaterial.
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

T _require<T>(Object? value) =>
    value is T ? value : throw const FormatException();
T _take<T>(_Fields fields, String key) => fields.containsKey(key)
    ? _require<T>(fields.remove(key))
    : throw const FormatException();
