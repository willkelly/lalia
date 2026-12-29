import 'dart:convert';

import 'package:crypto/crypto.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import 'theme.dart';

/// The private faces travel in one packed file beside the public fonts, as
/// fonts travel inside a Word document. A build without it, or with a
/// damaged one, uses the public fonts. `tool/private-fonts.py pack` writes
/// it and describes the format.
const privatePack = 'typefaces.pack';
const _families = {'Concourse', 'Heliotrope', 'Triplicate'};
final _magic = ascii.encode('LALIATF1');

/// Not a secret. It keeps the faces from lying around as font files.
final Uint8List _key = base64.decode(
  'n1u0S6eR8c0mZk5yVbQ3x7Jr2Hd9TgLwApXfOeMiCsE=',
);

/// Call this before anything reads a style of [Lalia].
Future<void> loadPrivateFonts({AssetBundle? bundle}) async {
  final ByteData data;
  try {
    data = await (bundle ?? rootBundle).load(privatePack);
  } on FlutterError {
    return; // The public build has no pack.
  }
  final faces = unpackFonts(Uint8List.sublistView(data));
  if (faces == null) {
    debugPrint('The font pack is damaged. Using the public fonts.');
    return;
  }
  for (final MapEntry(key: family, value: files) in faces.entries) {
    final loader = FontLoader(family);
    for (final file in files) {
      loader.addFont(Future.value(ByteData.sublistView(file)));
    }
    await loader.load();
  }
  Lalia.privateFonts = true;
  try {
    await const MethodChannel(
      'lalia/player',
    ).invokeMethod<void>('readingFaces', faces['Concourse']);
  } on MissingPluginException {
    // A runner without subtitle support.
  } on PlatformException {
    // The player has its own public fallback.
  }
}

/// The faces of each family, or null unless every byte is as it was packed.
Map<String, List<Uint8List>>? unpackFonts(Uint8List pack) {
  final start = _magic.length + 32;
  if (pack.length < start ||
      !listEquals(Uint8List.sublistView(pack, 0, _magic.length), _magic)) {
    return null;
  }
  final plain = Uint8List.fromList(Uint8List.sublistView(pack, start));
  for (var i = 0; i < plain.length; i++) {
    plain[i] ^= _key[i % _key.length];
  }
  final sum = Uint8List.sublistView(pack, _magic.length, start);
  if (!listEquals(sha256.convert(plain).bytes, sum)) return null;
  final faces = <String, List<Uint8List>>{};
  final view = ByteData.sublistView(plain);
  // The checksum covers the lengths, so they are the ones that were packed.
  for (var at = 0; at < plain.length;) {
    final name = at + 1 + plain[at];
    final family = ascii.decode(Uint8List.sublistView(plain, at + 1, name));
    final end = name + 4 + view.getUint32(name);
    faces
        .putIfAbsent(family, () => [])
        .add(Uint8List.sublistView(plain, name + 4, end));
    at = end;
  }
  return setEquals(faces.keys.toSet(), _families) ? faces : null;
}
