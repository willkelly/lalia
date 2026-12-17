/// One page of the paired catalog (`doc/catalog.md`). Only labels and an
/// optional reference to an independent offer can go into a publication.
library;

import 'dart:convert';

typedef CatalogMetadata = ({
  String title,
  String? edition,
  String? episode,
  String? category,
  String? offerId,
});

final _id = RegExp(r'^[a-zA-Z0-9_-]{1,128}$');
final _unsafe = RegExp(
  r'[\x00-\x1f\x7f-\x9f\u00ad\u061c\u200b\u200e\u200f'
  r'\u2028-\u202e\u2060\u2066-\u2069\ufeff\ud800-\udfff]',
  unicode: true,
);
final _path = RegExp(
  r'^(?:/|[A-Za-z]:/|file:|\.{1,2}/|~/)',
  caseSensitive: false,
);

bool validCatalogId(String id) => _id.hasMatch(id);

bool validCatalogOffer(String value) =>
    value.trim().isNotEmpty &&
    !_unsafe.hasMatch(value) &&
    utf8.encode(value).length <= 1024;

extension CatalogPublication on CatalogMetadata {
  Map<String, String> get labels => {
    'Title': title,
    'Edition': ?edition,
    'Episode': ?episode,
    'Category': ?category,
  };

  String? _problem({required bool publishing}) {
    for (final MapEntry(key: name, :value) in labels.entries) {
      if (value.trim().isEmpty) return '$name cannot be blank.';
      if (_unsafe.hasMatch(value)) {
        return '$name contains a control or invisible formatting mark.';
      }
      if (value.startsWith('/') ||
          value.contains(r'\') ||
          publishing && _path.hasMatch(value.trimLeft())) {
        return 'Use a label instead of a file path for $name.';
      }
      if (utf8.encode(value).length > 512) {
        return 'Shorten $name to at most 512 UTF-8 bytes.';
      }
    }
    if (offerId case final id? when !validCatalogOffer(id)) {
      return 'Remove the invalid file link.';
    }
    return null;
  }

  String? get problem => _problem(publishing: true);

  Map<String, String> toJson() => {
    'title': title,
    'edition': ?edition,
    'episode': ?episode,
    'category': ?category,
    'offer_id': ?offerId,
  };
}

typedef _Json = Map<String, Object?>;

T _read<T>(Object? value) =>
    value is T ? value : throw const FormatException('Invalid catalog field');

/// A row failure can outlive the row (an unlisting). Unknown reasons
/// remain visible as failures, not as evidence of delivery.
typedef CatalogFailure = ({String id, String reason});

String _reason(Object? failure) => switch (failure) {
  {'reason': final String reason} => reason,
  _ => 'unknown',
};

CatalogFailure _failure(_Json item) {
  final id = _read<String>(item['id']);
  if (!validCatalogId(id)) throw const FormatException('Invalid failure ID');
  return (id: id, reason: _reason(item['failure']));
}

class CatalogRow {
  CatalogRow._(_Json j)
    : chat = _read<String>(j['chat']),
      owner = _read<String>(j['owner']),
      id = _read<String>(j['id']),
      mine = _read<bool?>(j['mine']) ?? false,
      controls = [
        for (final op in _read<List<Object?>?>(j['controls']) ?? const [])
          _read<String>(op),
      ],
      metadata = (
        title: _read<String>(j['title']),
        edition: _read<String?>(j['edition']),
        episode: _read<String?>(j['episode']),
        category: _read<String?>(j['category']),
        offerId: _read<String?>(j['offer_id']),
      ),
      failure = switch (j['handoff_errors']) {
        {'catalog': final failure} => _reason(failure),
        _ => null,
      } {
    if (j['listed_only'] != true ||
        !validCatalogId(id) ||
        owner.isEmpty ||
        metadata._problem(publishing: false) != null) {
      throw const FormatException('Invalid listing');
    }
  }

  final String chat;
  final String owner;
  final String id;
  final bool mine;
  final List<String> controls;
  final CatalogMetadata metadata;
  final String? failure;
}

class CatalogPage {
  CatalogPage._(this._json)
    : chat = _read<String>(_json['chat']),
      revision = _read<String>(_json['revision']),
      offset = _read<int>(_json['offset']),
      limit = _read<int>(_json['limit']),
      total = _read<int>(_json['total']),
      handoffTotal = _read<int?>(_json['handoff_total']) ?? 0 {
    final entries = _read<List<Object?>>(_json['rows']);
    final errors = _read<List<Object?>?>(_json['handoff_errors']) ?? const [];
    if (offset < 0 ||
        limit < 1 ||
        limit > 100 ||
        total < 0 ||
        handoffTotal < 0) {
      throw const FormatException('Invalid catalog page');
    }
    final expected = (total - offset).clamp(0, limit);
    final expectedErrors = (handoffTotal - offset).clamp(0, limit);
    if (entries.length > expected || errors.length > expectedErrors) {
      throw const FormatException('Invalid catalog page');
    }
    // A bad listing doesn't invalidate its neighbours. Never choose
    // between two versions of a key, even if only one looks usable.
    final seen = <(String, String)>{};
    final ambiguous = <(String, String)>{};
    for (final entry in entries) {
      if (entry case {
        'owner': final String owner,
        'id': final String id,
        'chat': final String scope,
      } when scope == chat && !seen.add((owner, id))) {
        ambiguous.add((owner, id));
      }
      try {
        final row = CatalogRow._(_read<_Json>(entry));
        if (row.chat == chat) rows.add(row);
      } on FormatException {
        // Counted below, without rendering the invalid fields.
      }
    }
    rows.removeWhere((r) => ambiguous.contains((r.owner, r.id)));
    for (final error in errors) {
      try {
        failures.add(_failure(_read<_Json>(error)));
      } on FormatException {
        // The number of failures is known even if one ID is unreadable.
      }
    }
    skipped = expected - rows.length + expectedErrors - failures.length;
  }

  final _Json _json;
  final String chat;
  final String revision;
  final int offset;
  final int limit;
  final int total;
  final rows = <CatalogRow>[];
  final int handoffTotal;
  final failures = <CatalogFailure>[];
  late final int skipped;

  bool get hasNext => offset + limit < total || offset + limit < handoffTotal;

  /// An unusable optional page must not stop the chat. Keep additions to
  /// a valid view on round trips, but never copy them into a command.
  static CatalogPage? decode(Object? value) {
    if (value == null) return null;
    try {
      return CatalogPage._(_read<_Json>(value));
    } on FormatException {
      return null;
    }
  }

  Map<String, Object?> toJson() => _json;
}
