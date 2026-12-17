/// The historical "general" namespace names a public file by both
/// the signed offer and its ciphertext, not its destination channel.
/// Neither a paired digest nor the mutable post ID identifies that offer.
library;

import '../core/protocol.dart';

String? generalMediaEvent(String id) => switch (id.split(':')) {
  ['general', final event, final blob]
      when isEndpointId(event) && isEndpointId(blob) =>
    event,
  _ => null,
};

bool generalMedia(String id) => generalMediaEvent(id) != null;

String generalMediaId(FileRow file) => 'general:${file.id}:${file.blob.id}';

/// Streaming also works while a separate download is in progress.
bool generalPlayable(FileRow file, {required bool streaming}) {
  if (streaming && file.blob.size <= 0) return false;
  if (file.controls.contains('open')) return true;
  if (!streaming) return false;
  return switch (file.download) {
    'offered' || 'failed' => file.controls.contains('download'),
    'waiting' || 'fetching' => file.controls.contains('cancel'),
    _ => false,
  };
}

/// Compare the canonical size to the signed offer, not just to a
/// syntactically valid number. Never interpret a stream as a URI.
bool validStream(String path, String? stamp, int size) =>
    size > 0 && stamp == 'stream:$size' && _streamPath.hasMatch(path);

final _streamPath = RegExp(r'^lalia-stream:[0-9a-f]{64}$');

extension GeneralWatch on Snapshot {
  String get playerOp => watchStreaming ? 'stream' : 'open';

  // Unlike paired cores, an older network core grants nothing by omission.
  bool get generalWatch =>
      networkId != null &&
      watches &&
      !textOnly &&
      networkReadOnly == null &&
      chats.any((chat) => chat.id == generalChannel.id) &&
      (watchChats?.contains(generalChannel.id) ?? false);

  bool get generalWatchReady =>
      generalWatch && watchAvailable && watchStream == 'ready';

  List<String> get publicWatchChats {
    if (!generalWatch) return const [];
    final allowed = watchChats!.toSet();
    return [
      for (final chat in chats)
        if (chat.id == generalChannel.id ||
            nativeChannels &&
                isNativeChannel(chat.id) &&
                chat.encrypted == true &&
                allowed.contains(chat.id))
          chat.id,
    ];
  }

  WatchRoom? get generalRoom {
    final room = watch;
    final chat = room?.chat;
    if (room == null ||
        chat == null ||
        !isPublicChannel(chat) ||
        room.me != null && room.me != localEndpoint) {
      return null;
    }
    if (room.localOnly) return networkId != null && !textOnly ? room : null;
    if (!publicWatchChats.contains(chat) ||
        generalMediaFiles[room.mediaId]?.chat != chat) {
      return null;
    }
    return room;
  }

  Map<String, FileRow> get generalMediaFiles => {
    for (final file in verifiedMediaFiles.values)
      if (isPublicChannel(file.chat)) generalMediaId(file): file,
  };

  /// Watch and inline images both require a unique, visible signed offer.
  Map<String, FileRow> get verifiedMediaFiles {
    final rejected = {
      for (final row in rows.followedBy(extra ?? const []))
        if (row.status == 'rejected') row.eventId,
    };
    final unique = <String, FileRow>{};
    for (final file in sharedFiles) {
      if (unique.containsKey(file.id)) rejected.add(file.id);
      unique[file.id] = file;
    }
    unique.removeWhere(
      (id, file) =>
          file.access != 'open' ||
          file.postRejected == true ||
          rejected.contains(id) ||
          !isEndpointId(id) ||
          !isEndpointId(file.blob.id),
    );
    return unique;
  }
}

/// Control belongs to a device, not an account. Even two devices of the
/// same person must be distinguishable. Never use labels from the room.
Map<String, String> watchNames(Snapshot view, WatchRoom? room) {
  final ids = {
    ?room?.host,
    ?room?.controller,
    if (room != null)
      for (final member in room.members) member.id,
  }..removeWhere((id) => !isEndpointId(id));
  int width(Set<String> ids) {
    var length = 8;
    while (ids.map((id) => id.substring(0, length)).toSet().length <
        ids.length) {
      length++;
    }
    return length;
  }

  final devices = width(ids);
  final accounts = width({
    for (final id in ids) ?view.networkNames[id]?.account,
  });
  String label(String id) {
    final hint = view.networkNames[id];
    final name = hint?.localLabel ?? hint?.selfName;
    final device = id.substring(0, devices);
    final account = hint?.account?.substring(0, accounts);
    final code = account == null ? device : '$account / $device';
    return name == null ? code : '\u2068$name\u2069 · $code';
  }

  return {for (final id in ids) id: label(id)};
}
