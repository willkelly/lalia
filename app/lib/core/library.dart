/// A private directory listing, never a list of offers (`doc/library.md`).
library;

import 'dart:convert';
import 'dart:math';

import 'protocol.dart' show Blob, wellFormed;

typedef _Json = Map<String, Object?>;

T _field<T>(Object? value, String key) => value is T
    ? value
    : throw FormatException('library.$key is ${value.runtimeType}, not $T');

List<String> _strings(_Json j, String key) => List.unmodifiable([
  for (final item in _field<List<Object?>>(j[key], key))
    _field<String>(item, key),
]);

final _unsafe = RegExp(
  r'[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]',
);
final _separator = RegExp(r'[/\\:]');

/// Never repair text that identifies an entry or the audience of a share.
bool safeLibraryLabel(String text) =>
    text.trim().isNotEmpty &&
    !_unsafe.hasMatch(text) &&
    wellFormed(text) == text;

/// A full path of Windows: `C:\…`, or `\\computer\share\…`.
bool isWindowsPath(String path) =>
    RegExp(r'^(?:[A-Za-z]:[\\/]|\\\\)').hasMatch(path);

/// Whether [path] is a full one, in the form of whichever system.
bool isFullPath(String path) => path.startsWith('/') || isWindowsPath(path);

String _name(String name) {
  if (name.length > 255 ||
      !safeLibraryLabel(name) ||
      name == '.' ||
      name == '..' ||
      name.contains(_separator) ||
      utf8.encode(name).length > 255) {
    throw const FormatException('Invalid library name');
  }
  return name;
}

// Native profiles can use the full signed 64-bit range. Only JavaScript
// numbers need the smaller bound for an exact round trip.
bool _invalidSize(int bytes) =>
    bytes < 0 || (identical(1, 1.0) && bytes > 9007199254740991);

/// The view is also kept as received, including newer fields and kinds.
class LibraryView {
  /// A bad optional view disables browsing for this snapshot, not chat.
  /// An unreadable row, by contrast, only disables that slot in the page.
  static LibraryView? decode(Object? value) {
    if (value is! _Json) return null;
    try {
      return LibraryView.fromJson(value);
    } on FormatException {
      return null;
    }
  }

  LibraryView.fromJson(Map<String, Object?> j)
    : _json = j,
      maxBytes = _field<int>(j['max_bytes'], 'max_bytes'),
      busy = _field<String?>(j['busy'], 'busy'),
      controls = j.containsKey('controls') ? _strings(j, 'controls') : null,
      page = switch (_field<_Json?>(j['page'], 'page')) {
        final page? => LibraryPage.fromJson(page),
        null => null,
      },
      review = switch (_field<_Json?>(j['review'], 'review')) {
        final review? => LibraryReview.fromJson(review),
        null => null,
      } {
    if (_invalidSize(maxBytes)) {
      throw const FormatException('Invalid library size limit');
    }
  }

  final _Json _json;
  final int maxBytes;
  final String? busy;
  final List<String>? controls;
  final LibraryPage? page;
  final LibraryReview? review;

  Map<String, Object?> toJson() => _json;

  /// Keep only capability and worker status while closed. In particular
  /// don't keep the last page until a round trip to the core completes.
  LibraryView get cleared => LibraryView.fromJson({
    'max_bytes': maxBytes,
    'controls': ?controls,
    'busy': busy,
    'page': null,
    'review': null,
  });
}

class LibraryPage {
  LibraryPage.fromJson(Map<String, Object?> j)
    : revision = _field<int>(j['revision'], 'revision'),
      stale = _field<bool>(j['stale'], 'stale'),
      breadcrumbs = _strings(j, 'breadcrumbs'),
      offset = _field<int>(j['offset'], 'offset'),
      limit = _field<int>(j['limit'], 'limit'),
      sort = _field<String>(j['sort'], 'sort'),
      total = _field<int>(j['total'], 'total'),
      skipped = _field<int>(j['skipped'], 'skipped') {
    final rows = _field<List<Object?>>(j['entries'], 'entries');
    if (revision < 0 ||
        offset < 0 ||
        offset > total ||
        skipped < 0 ||
        limit < 1 ||
        rows.length > limit ||
        rows.length > total - offset) {
      throw const FormatException('Invalid library page');
    }
    for (final component in breadcrumbs) {
      _name(component);
    }
    // Commands address entries by name. Even an unreadable or off-screen
    // duplicate makes that name ambiguous, but needn't hide other entries.
    final slots = List<LibraryEntry?>.filled(
      min(rows.length, displayLimit),
      null,
    );
    final first = <String, int>{};
    for (final (i, row) in rows.indexed) {
      if (row is! _Json) continue;
      final name = row['name'];
      if (name is! String) continue;
      if (first[name] case final index?) {
        slots[index] = null;
        continue;
      }
      if (i >= slots.length) continue;
      first[name] = i;
      try {
        slots[i] = LibraryEntry.fromJson(row);
      } on FormatException {
        // Keep the slot so the next page starts at the right offset.
      }
    }
    entries = List.unmodifiable(slots);
  }

  final int revision, offset, limit, total, skipped;
  final bool stale;
  final String sort;
  final List<String> breadcrumbs;

  /// Keep the wire limit for page identity. Request the next window at
  /// the first undisplayed offset even if a newer core returned more.
  int get displayLimit => min(limit, 200);
  late final List<LibraryEntry?> entries;
  late final _byName = {for (final e in entries.nonNulls) e.name: e};
  LibraryEntry? entry(String name) => _byName[name];

  /// Paging and sorting don't change the directory revision.
  bool samePage(LibraryPage other) =>
      revision == other.revision &&
      offset == other.offset &&
      limit == other.limit &&
      sort == other.sort;
}

class LibraryEntry {
  LibraryEntry.fromJson(Map<String, Object?> j)
    : name = _name(_field<String>(j['name'], 'name')),
      kind = _field<String>(j['kind'], 'kind'),
      size = _field<int>(j['size'], 'size'),
      modified = _field<int>(j['modified'], 'modified') {
    if (_invalidSize(size)) {
      throw const FormatException('Invalid library entry size');
    }
  }

  final String name, kind;
  final int size, modified;

  bool get isFile => const {
    'audio',
    'video',
    'audiobook',
    'ebook',
    'image',
    'other',
  }.contains(kind);
}

class LibraryReview {
  LibraryReview.fromJson(Map<String, Object?> j)
    : id = _field<String>(j['id'], 'id'),
      filename = _name(_field<String>(j['filename'], 'filename')),
      chat = _field<String>(j['chat'], 'chat'),
      recipient = _field<String>(j['recipient'], 'recipient'),
      retention = _field<String>(j['retention'], 'retention'),
      blob = Blob.fromJson(_field<_Json>(j['blob'], 'blob')) {
    if (id.isEmpty ||
        wellFormed(id) != id ||
        !safeLibraryLabel(chat) ||
        !safeLibraryLabel(recipient) ||
        !RegExp(r'^[0-9a-f]{64}$').hasMatch(blob.id) ||
        _invalidSize(blob.size)) {
      throw const FormatException('Invalid library review');
    }
  }

  final String id, filename, chat, recipient, retention;
  final Blob blob;

  bool matches(LibraryReview other) =>
      id == other.id &&
      filename == other.filename &&
      chat == other.chat &&
      recipient == other.recipient &&
      retention == other.retention &&
      blob.id == other.blob.id &&
      blob.size == other.blob.size;
}

enum LibrarySort { name, size, modified, kind }

/// A page action always names the page the person saw. Only choose
/// carries a path, and only confirm can release a file to the offer job.
sealed class LibraryAction {
  const LibraryAction(this.op);
  final String op;

  Map<String, Object?> toJson() => {
    'op': op,
    if (this case LibraryChoose(:final path)) 'path': path,
    if (this case LibraryPageAction(:final page)) 'revision': page.revision,
    if (this case LibraryPageTo(:final page, :final offset, :final sort)) ...{
      'offset': offset,
      if (page.limit > page.displayLimit) 'limit': page.displayLimit,
      'sort': ?sort?.name,
    },
    if (this case LibraryEnter(:final name)) 'name': name,
    if (this case LibraryMeasure(:final name, :final chat)) ...{
      'name': name,
      'chat': chat,
    },
    if (this case LibraryConfirm(:final id)) 'id': id,
  };
}

final class LibraryChoose extends LibraryAction {
  const LibraryChoose(this.path) : super('choose');
  final String path;
}

sealed class LibraryPageAction extends LibraryAction {
  const LibraryPageAction(super.op, this.page);
  final LibraryPage page;
}

final class LibraryEnter extends LibraryPageAction {
  const LibraryEnter(LibraryPage page, this.name) : super('enter', page);
  final String name;
}

final class LibraryUp extends LibraryPageAction {
  const LibraryUp(LibraryPage page) : super('up', page);
}

final class LibraryPageTo extends LibraryPageAction {
  const LibraryPageTo(LibraryPage page, this.offset, {this.sort})
    : super('page', page);
  final int offset;
  final LibrarySort? sort;
}

final class LibraryMeasure extends LibraryPageAction {
  const LibraryMeasure(LibraryPage page, this.name, this.chat)
    : super('review', page);
  final String name, chat;
}

final class LibraryRefresh extends LibraryAction {
  const LibraryRefresh() : super('refresh');
}

final class LibraryConfirm extends LibraryAction {
  const LibraryConfirm(this.id) : super('confirm');
  final String id;
}

final class LibraryCancel extends LibraryAction {
  const LibraryCancel() : super('cancel');
}

final class LibraryClose extends LibraryAction {
  const LibraryClose() : super('close');
}
