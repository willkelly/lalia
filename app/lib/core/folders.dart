part of 'protocol.dart';

const folderPageSize = 25;

typedef _FolderJson = Map<String, Object?>;

int _amount(_FolderJson j, String key) {
  final n = _need<int>(j, key);
  if (n < 0) throw const FormatException('Negative folder count');
  return n;
}

String _folderKey(_FolderJson j, String key) =>
    _networkKey(_need<String>(j, key));

final _unsafeComponent = RegExp(r'[/\\:\u00ad\u200b\u2060\ufeff]');

bool validFolderComponent(String name) =>
    safeLibraryLabel(name) &&
    !name.startsWith('.') &&
    !_unsafeComponent.hasMatch(name) &&
    utf8.encode(name).length <= 255;

String _folderName(String name) {
  if (!validFolderComponent(name)) {
    throw const FormatException('Invalid folder name');
  }
  return name;
}

String _relative(_FolderJson j, [String key = 'path']) {
  final path = _need<String>(j, key);
  if (key == 'prefix' && path.isEmpty) return '';
  return _relativePath(path);
}

String _relativePath(String path) {
  for (final part in path.split('/')) {
    _folderName(part);
  }
  return path;
}

enum FolderChange { added, changed, removed, unchanged }

typedef FolderShare = ({
  String sender,
  String revision,
  String? name,
  int count,
  int bytes,
  bool online,
  bool autoPublish,
});

typedef FolderEntry = ({
  String path,
  int size,
  bool directory,
  int count,
  String? id,
  String? digest,
});

enum FolderSync { waiting, syncing, current, failed }

typedef FolderRemoval = ({String path, bool available});

List<FolderRemoval>? _removedFiles(_FolderJson follow) {
  // An empty list supports checking for new removals; absence does not.
  if (!follow.containsKey('removed')) return null;
  final paths = <String>{};
  return List.unmodifiable(
    _need<List<Object?>>(follow, 'removed').map((value) {
      final row = _as<_FolderJson>(value);
      final path = _relative(row);
      if (!paths.add(path)) {
        throw const FormatException('Duplicate removed file');
      }
      return (path: path, available: _need<bool>(row, 'available'));
    }),
  );
}

List<String> _removedFolders(_FolderJson follow) {
  if (!follow.containsKey('removed_folders')) return const [];
  final paths = <String>{};
  for (final value in _need<List<Object?>>(follow, 'removed_folders')) {
    if (!paths.add(_relativePath(_as<String>(value)))) {
      throw const FormatException('Duplicate removed folder');
    }
  }
  return List.unmodifiable(paths);
}

typedef FolderSubscription = ({
  String sender,
  String name,
  String prefix,
  String path,
  FolderSync status,
  String? replacement,
  bool? replacementEmpty,
  List<FolderRemoval>? removed,
  List<String> removedFolders,
});
typedef FolderDiff = ({String path, int size, FolderChange change});
typedef FolderSaving = ({
  String sender,
  String revision,
  int count,
  int done,
  String name,
});

/// A partial or unrecognised diff must not become an approvable review.
abstract class FolderSlice<T> {
  FolderSlice._(_FolderJson j, T Function(_FolderJson) decode)
    : offset = _amount(j, 'offset'),
      total = _amount(j, 'total') {
    final rows = _need<List<Object?>>(j, 'entries');
    if (offset % folderPageSize != 0 ||
        offset > total ||
        rows.length != (total - offset).clamp(0, folderPageSize)) {
      throw const FormatException('Invalid folder page');
    }
    entries = List.unmodifiable(
      rows.map((row) => decode(_as<_FolderJson>(row))),
    );
  }

  final int offset, total;
  late final List<T> entries;
}

class FolderPage extends FolderSlice<FolderEntry> {
  FolderPage._(_FolderJson j)
    : sender = _folderKey(j, 'sender'),
      revision = _folderKey(j, 'revision'),
      prefix = j.containsKey('prefix') ? _relative(j, 'prefix') : '',
      super._(j, (row) {
        final directory = _opt<bool>(row, 'directory') ?? false;
        return (
          path: _relative(row),
          size: _amount(row, 'size'),
          directory: directory,
          count: directory ? _amount(row, 'count') : 1,
          id: directory ? null : _folderKey(row, 'id'),
          digest: directory ? null : _folderKey(row, 'digest'),
        );
      }) {
    final ids = <String>{}, paths = <String>{};
    for (final entry in entries) {
      // A legacy flat page has no prefix. In tree mode a path addresses
      // exactly one child of this directory, never an arbitrary descendant.
      final slash = entry.path.lastIndexOf('/');
      if (!paths.add(entry.path) ||
          entry.id != null && !ids.add(entry.id!) ||
          j.containsKey('prefix') &&
              (slash < 0 ? '' : entry.path.substring(0, slash)) != prefix) {
        throw const FormatException('Ambiguous folder entry');
      }
    }
  }

  final String sender, revision, prefix;
}

class FolderReview extends FolderSlice<FolderDiff> {
  FolderReview._(_FolderJson j)
    : id = _folderKey(j, 'id'),
      name = _folderName(_need<String>(j, 'name')),
      count = _amount(j, 'count'),
      bytes = _amount(j, 'bytes'),
      skipped = _amount(j, 'skipped'),
      added = _amount(j, 'added'),
      changed = _amount(j, 'changed'),
      removed = _amount(j, 'removed'),
      super._(
        j,
        (row) => (
          path: _relative(row),
          size: _amount(row, 'size'),
          change: switch (row['change']) {
            'added' => FolderChange.added,
            'changed' => FolderChange.changed,
            'removed' => FolderChange.removed,
            'unchanged' => FolderChange.unchanged,
            _ => throw const FormatException('Unknown folder change'),
          },
        ),
      ) {
    if (added + changed > count ||
        total != count + removed ||
        entries.map((e) => e.path).toSet().length != entries.length) {
      throw const FormatException('Invalid folder review');
    }
  }

  final String id, name;
  final int count, bytes, skipped, added, changed, removed;
}

enum FolderScanPhase { discover, measure, verify }

class FolderScan {
  FolderScan._(_FolderJson j)
    : phase = switch (j['phase']) {
        'discover' => FolderScanPhase.discover,
        'measure' => FolderScanPhase.measure,
        'verify' => FolderScanPhase.verify,
        _ => throw const FormatException('Unknown scan phase'),
      },
      name = _folderName(_need<String>(j, 'name')),
      path = j['path'] == '' ? '' : _relative(j),
      count = _amount(j, 'count'),
      bytes = _amount(j, 'bytes'),
      done = _amount(j, 'done'),
      doneBytes = _amount(j, 'done_bytes'),
      seconds = j['seconds'] == null ? null : _amount(j, 'seconds') {
    if (done > count || doneBytes > bytes) {
      throw const FormatException('Invalid scan progress');
    }
  }

  // An unfamiliar progress report must not take away Cancel scan.
  static FolderScan? decode(Object? data) {
    if (data is! _FolderJson) return null;
    try {
      return FolderScan._(data);
    } on FormatException {
      return null;
    }
  }

  final FolderScanPhase phase;
  final String name, path;
  final int count, bytes, done, doneBytes;
  final int? seconds;

  double get fraction => bytes > 0
      ? doneBytes / bytes
      : count > 0
      ? done / count
      : 0;
}

class FolderView {
  /// As with the private library, a malformed optional view never grants
  /// controls or prevents the person from using the rest of chat.
  static FolderView? decode(Object? value) {
    if (value is! _FolderJson) return null;
    try {
      return FolderView._(value);
    } on FormatException {
      return null;
    }
  }

  FolderView._(_FolderJson j)
    : _wire = j,
      busy = _need<bool>(j, 'busy'),
      publicChannels = _opt<bool>(j, 'public_channels') ?? false,
      reviewChat = _opt<String>(j, 'review_chat'),
      scan = j['busy'] == true ? FolderScan.decode(j['scan']) : null,
      connected = _amount(j, 'connected'),
      problem = _opt<String>(j, 'problem'),
      saved = _opt<String>(j, 'saved'),
      destination = _opt<String>(j, 'destination'),
      freeBytes = j['free_bytes'] == null ? null : _amount(j, 'free_bytes'),
      supportsSync = j['reshare'] is bool,
      canRetry = j['can_retry'] == true,
      canRestore = j['can_restore'] == true,
      canRestoreFolder = j['can_restore_folder'] == true,
      reshare = _opt<bool>(j, 'reshare') ?? true,
      autoPublish = _opt<bool>(j, 'auto_publish') ?? false,
      save = switch (_opt<_FolderJson>(j, 'save')) {
        null => null,
        final data => (
          sender: _folderKey(data, 'sender'),
          revision: _folderKey(data, 'revision'),
          name: _folderName(_need<String>(data, 'name')),
          count: _amount(data, 'count'),
          done: _amount(data, 'done'),
        ),
      },
      review = switch (_opt<_FolderJson>(j, 'review')) {
        null => null,
        final data => FolderReview._(data),
      },
      page = switch (_opt<_FolderJson>(j, 'page')) {
        null => null,
        final data => FolderPage._(data),
      } {
    if (destination case final path?
        when !path.startsWith('/') || !safeLibraryLabel(path)) {
      throw const FormatException('Invalid download destination');
    }
    final keys = <(String, String, String)>{};
    follows = List.unmodifiable(
      (_opt<List<Object?>>(j, 'follows') ?? const []).map((value) {
        final row = _as<_FolderJson>(value);
        final sender = _folderKey(row, 'sender');
        final name = _folderName(_need<String>(row, 'name'));
        final prefix = _relative(row, 'prefix');
        final path = _need<String>(row, 'path');
        if (!keys.add((sender, name, prefix)) || !safeLibraryLabel(path)) {
          throw const FormatException('Invalid followed folder');
        }
        return (
          sender: sender,
          name: name,
          prefix: prefix,
          path: path,
          replacement: switch (row['replacement']) {
            final String token when isEndpointId(token) => token,
            _ => null,
          },
          replacementEmpty: _opt<bool>(row, 'replacement_empty'),
          removed: _removedFiles(row),
          removedFolders: _removedFolders(row),
          status: switch (row['status']) {
            'waiting' => FolderSync.waiting,
            'syncing' => FolderSync.syncing,
            'current' => FolderSync.current,
            'failed' => FolderSync.failed,
            _ => throw const FormatException('Unknown folder sync status'),
          },
        );
      }),
    );
    final devices = <String, FolderShare>{};
    for (final value in _need<List<Object?>>(j, 'shares')) {
      final row = _as<_FolderJson>(value);
      final sender = _folderKey(row, 'sender');
      if (devices.containsKey(sender) || row['status'] != 'listed') {
        throw const FormatException('Invalid folder listing');
      }
      devices[sender] = (
        sender: sender,
        revision: _folderKey(row, 'revision'),
        name: switch (_opt<String>(row, 'name')) {
          null => null,
          final name => _folderName(name),
        },
        count: _amount(row, 'count'),
        bytes: _amount(row, 'bytes'),
        online: _need<bool>(row, 'online'),
        autoPublish: _opt<bool>(row, 'auto_publish') ?? false,
      );
    }
    shares = Map.unmodifiable(devices);
  }

  final _FolderJson _wire;

  /// The sync commands and tree browser arrived with the reshare setting.
  /// A false setting is supported; a missing setting is not.
  final bool supportsSync, canRetry, canRestore, canRestoreFolder;
  final bool busy, reshare, autoPublish;
  final bool publicChannels;
  final String? reviewChat;
  final int connected;
  final int? freeBytes;
  final String? problem, saved, destination;
  late final List<FolderSubscription> follows;
  final FolderSaving? save;
  final FolderScan? scan;
  late final Map<String, FolderShare> shares;
  final FolderReview? review;
  final FolderPage? page;

  FolderSubscription? following(FolderShare share, String prefix) => follows
      .where(
        (f) =>
            f.sender == share.sender &&
            f.name == share.name &&
            f.prefix == prefix,
      )
      .firstOrNull;

  Map<String, Object?> toJson() => _wire;
}

sealed class FolderAction {
  const FolderAction(this.op);
  final String op;

  Map<String, Object?> toJson(String chat) => {
    'op': op,
    'chat': chat,
    ...switch (this) {
      FolderChoose(:final path) => {'path': path},
      FolderRescan() ||
      FolderCancel() ||
      FolderCancelSave() => <String, Object?>{},
      FolderReviewPage(:final id, :final offset) => {
        'id': id,
        'offset': offset,
      },
      FolderConfirm(:final id, :final autoPublish) => {
        'id': id,
        if (autoPublish) 'auto_publish': true,
      },
      FolderStop(:final revision) => {'revision': revision},
      FolderBrowse(
        :final sender,
        :final revision,
        :final prefix,
        :final offset,
      ) =>
        {
          'sender': sender,
          'revision': revision,
          'prefix': ?prefix,
          'offset': offset,
        },
      FolderDownload(
        :final sender,
        :final revision,
        :final prefix,
        :final file,
      ) =>
        {
          'sender': sender,
          'revision': revision,
          'prefix': prefix,
          'file': file,
        },
      FolderFollow(:final sender, :final revision, :final prefix) ||
      FolderCheck(:final sender, :final revision, :final prefix) ||
      FolderRetry(
        :final sender,
        :final revision,
        :final prefix,
      ) => {'sender': sender, 'revision': revision, 'prefix': prefix},
      FolderRebind(
        :final sender,
        :final revision,
        :final prefix,
        :final replacement,
      ) =>
        {
          'sender': sender,
          'revision': revision,
          'prefix': prefix,
          'replacement': replacement,
        },
      FolderRestore(
        :final sender,
        :final revision,
        :final prefix,
        :final path,
      ) ||
      FolderRestoreSubfolder(
        :final sender,
        :final revision,
        :final prefix,
        :final String? path,
      ) => {
        'sender': sender,
        'revision': revision,
        'prefix': prefix,
        'path': ?path,
      },
      FolderUnfollow(:final sender, :final name, :final prefix) => {
        'sender': sender,
        'name': name,
        'prefix': prefix,
      },
      FolderDestination(:final path) => {'path': path},
      FolderReshare(:final enabled) => {'enabled': enabled},
      FolderAutoPublish(:final revision, :final enabled) => {
        'revision': revision,
        'enabled': enabled,
      },
      FolderSave(:final sender, :final revision, :final path) => {
        'sender': sender,
        'revision': revision,
        'path': path,
      },
    },
  };
}

class FolderChoose extends FolderAction {
  const FolderChoose(this.path) : super('choose');
  final String path;
}

class FolderRescan extends FolderAction {
  const FolderRescan() : super('rescan');
}

class FolderCancel extends FolderAction {
  const FolderCancel() : super('cancel');
}

class FolderReviewPage extends FolderAction {
  const FolderReviewPage(this.id, this.offset) : super('review');
  final String id;
  final int offset;
}

class FolderConfirm extends FolderAction {
  const FolderConfirm(this.id, {this.autoPublish = false}) : super('confirm');
  final String id;
  final bool autoPublish;
}

class FolderStop extends FolderAction {
  const FolderStop(this.revision) : super('stop');
  final String revision;
}

class FolderBrowse extends FolderAction {
  const FolderBrowse(
    this.sender,
    this.revision,
    this.offset, {
    this.prefix = '',
  }) : super('browse');
  final String sender, revision;

  /// Only legacy cores need the field omitted. The tree root is ''.
  final String? prefix;
  final int offset;
}

class FolderDownload extends FolderAction {
  const FolderDownload(
    this.sender,
    this.revision,
    this.prefix, {
    required this.file,
  }) : super('download');
  final String sender, revision, prefix;
  final bool file;
}

class FolderFollow extends FolderAction {
  const FolderFollow(this.sender, this.revision, this.prefix) : super('follow');
  final String sender, revision, prefix;
}

class FolderRetry extends FolderAction {
  const FolderRetry(this.sender, this.revision, this.prefix) : super('retry');
  final String sender, revision, prefix;
}

class FolderRebind extends FolderAction {
  const FolderRebind(this.sender, this.revision, this.prefix, this.replacement)
    : super('rebind');
  final String sender, revision, prefix, replacement;
}

class FolderCheck extends FolderAction {
  const FolderCheck(this.sender, this.revision, this.prefix) : super('check');
  final String sender, revision, prefix;
}

class FolderRestore extends FolderAction {
  const FolderRestore(this.sender, this.revision, this.prefix, String file)
    : path = file,
      super('restore');
  const FolderRestore.all(this.sender, this.revision, this.prefix)
    : path = null,
      super('restore');
  final String sender, revision, prefix;

  /// Relative to the followed destination, or null for all available files.
  final String? path;
}

class FolderRestoreSubfolder extends FolderAction {
  const FolderRestoreSubfolder(
    this.sender,
    this.revision,
    this.prefix,
    this.path,
  ) : super('restore_folder');
  final String sender, revision, prefix, path;
}

class FolderUnfollow extends FolderAction {
  const FolderUnfollow(this.sender, this.name, this.prefix) : super('unfollow');
  final String sender, name, prefix;
}

class FolderDestination extends FolderAction {
  const FolderDestination(this.path) : super('destination');
  final String path;
}

class FolderReshare extends FolderAction {
  const FolderReshare(this.enabled) : super('reshare');
  final bool enabled;
}

class FolderAutoPublish extends FolderAction {
  const FolderAutoPublish(this.revision, this.enabled) : super('auto_publish');
  final String revision;
  final bool enabled;
}

class FolderSave extends FolderAction {
  const FolderSave(this.sender, this.revision, this.path) : super('save');
  final String sender, revision, path;
}

class FolderCancelSave extends FolderAction {
  const FolderCancelSave() : super('cancel_save');
}
