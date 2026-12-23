import 'dart:math';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart' show kIsWeb;
import 'package:flutter/widgets.dart';

/// One verified reply, keyed by request. Never put the image in Flutter's
/// shared image cache or let a late decode replace a newer selection.
class InlineImage extends StatefulWidget {
  const InlineImage({
    required super.key,
    required this.hex,
    required this.identifier,
    required this.name,
    required this.height,
    this.onReady,
  });

  final String hex;
  final String identifier;
  final String name;
  final double height;
  final VoidCallback? onReady;

  @override
  State<InlineImage> createState() => _InlineImageState();
}

class _InlineImageState extends State<InlineImage> {
  ui.Image? _image;
  bool _failed = false;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final image = await decodeInlineImage(widget.hex, () => mounted);
      if (mounted) {
        setState(() => _image = image);
        if (image != null) widget.onReady?.call();
      } else {
        image?.dispose();
      }
    } on Exception {
      if (mounted) setState(() => _failed = true);
    }
  }

  @override
  void dispose() {
    _image?.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (_failed) return const Text('Image preview unavailable.');
    if (_image == null) {
      return SizedBox(
        height: widget.height,
        child: const Text('Loading image…'),
      );
    }
    return Semantics(
      identifier: widget.identifier,
      image: true,
      label: widget.name,
      child: ConstrainedBox(
        constraints: BoxConstraints(maxHeight: widget.height),
        child: AspectRatio(
          aspectRatio: _image!.width / _image!.height,
          child: ClipRRect(
            borderRadius: BorderRadius.circular(8),
            child: RawImage(image: _image, fit: BoxFit.contain),
          ),
        ),
      ),
    );
  }
}

/// Read the dimensions before requesting any pixels. The caller owns the
/// first frame, if still wanted, and must dispose it even after withdrawal.
Future<ui.Image?> decodeInlineImage(
  String hex,
  bool Function() wanted, {
  bool original = false,
}) async {
  final bytes = _bytes(hex);
  final buffer = await ui.ImmutableBuffer.fromUint8List(bytes);
  ui.ImageDescriptor? descriptor;
  ui.Codec? codec;
  try {
    if (!wanted()) return null;
    descriptor = await ui.ImageDescriptor.encoded(buffer);
    if (!wanted()) return null;
    // Web's descriptor has no dimensions, and its getTargetSize callback
    // decodes a full frame. Only accept PNG with a leading IHDR there.
    final (w, h) = kIsWeb
        ? _pngDimensions(bytes)
        : (descriptor.width, descriptor.height);
    if (w <= 0 || h <= 0 || w > 4096 || h > 4096 || w * h > 8000000) {
      throw const FormatException();
    }
    // Fit a 480 × 240 card at double density, without upscaling.
    final scale = original ? 1.0 : min(1.0, min(960 / w, 480 / h));
    codec = await descriptor.instantiateCodec(
      targetWidth: max(1, (w * scale).round()),
      targetHeight: max(1, (h * scale).round()),
    );
    if (!wanted()) return null;
    return (await codec.getNextFrame()).image;
  } finally {
    codec?.dispose();
    descriptor?.dispose();
    buffer.dispose();
  }
}

(int, int) _pngDimensions(Uint8List bytes) {
  final header = ByteData.sublistView(bytes);
  if (bytes.length < 33 ||
      header.getUint32(0) != 0x89504e47 ||
      header.getUint32(4) != 0x0d0a1a0a ||
      header.getUint32(8) != 13 ||
      header.getUint32(12) != 0x49484452) {
    throw const FormatException();
  }
  return (header.getUint32(16), header.getUint32(20));
}

Uint8List _bytes(String hex) {
  if (hex.length.isOdd ||
      hex.length > 4 * 1024 * 1024 ||
      !(hex.startsWith('89504e470d0a1a0a') || hex.startsWith('ffd8ff'))) {
    throw const FormatException();
  }
  int nibble(int c) => switch (c) {
    >= 48 && <= 57 => c - 48,
    >= 97 && <= 102 => c - 87,
    _ => throw const FormatException(),
  };
  final bytes = Uint8List(hex.length ~/ 2);
  for (var i = 0; i < bytes.length; i++) {
    bytes[i] =
        nibble(hex.codeUnitAt(2 * i)) * 16 + nibble(hex.codeUnitAt(2 * i + 1));
  }
  return bytes;
}
