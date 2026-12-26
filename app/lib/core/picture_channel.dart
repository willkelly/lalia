import 'package:flutter/services.dart';

import 'share.dart';

/// Textures of the runner. [feed] gets the address of the pictures from the
/// core, and the runner owns it from then on.
class ChannelPictures implements PictureDevice {
  ChannelPictures._(this.feed);
  final int? Function(String device, BigInt stream) feed;

  static const _runner = MethodChannel('lalia/pictures');

  /// Null if the runner was built without them.
  static Future<ChannelPictures?> find(
    int? Function(String device, BigInt stream) feed,
  ) async {
    try {
      await _runner.invokeMethod<void>('ready');
      return ChannelPictures._(feed);
    } on MissingPluginException {
      return null;
    }
  }

  final _open = <(String, BigInt), _Shared>{};

  @override
  Future<int?> open(String device, BigInt stream) {
    final shared = _open.putIfAbsent((device, stream), _Shared.new);
    shared.users++;
    return shared.opening ??= _start(device, stream, shared);
  }

  Future<int?> _start(String device, BigInt stream, _Shared shared) async {
    try {
      final address = feed(device, stream);
      if (address == null) return null;
      return shared.texture = await _runner.invokeMethod<int>('open', address);
    } on PlatformException catch (error) {
      if (error.code != 'texture') rethrow;
      return null;
    } finally {
      // Without a texture no view will call close.
      if (shared.texture == null) _open.remove((device, stream));
    }
  }

  @override
  Future<void> close(int texture) async {
    final MapEntry(:key, value: shared) = _open.entries.firstWhere(
      (entry) => entry.value.texture == texture,
    );
    if (--shared.users > 0) return;
    _open.remove(key);
    await _runner.invokeMethod<void>('close', texture);
  }
}

class _Shared {
  Future<int?>? opening;
  int? texture;
  var users = 0;
}
