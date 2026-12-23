part of 'protocol.dart';

enum SearchCoverage { more, partial, complete }

/// Key-only results. Resolve a hit against the current authorized view,
/// never against a row retained from the original search.
class HistorySearchPage {
  const HistorySearchPage._(
    this.chat,
    this.generation,
    this.hits,
    this.checked,
    this.total,
    this.unavailable,
    this.coverage,
    this._next,
  );

  final String chat, generation;
  final List<String> hits;
  final int checked, unavailable;

  /// The original number of positions, including gaps and deletions.
  final int? total;
  final SearchCoverage coverage;
  final String? _next;

  Command? get more => switch (_next) {
    final token? => Command('history-search', {'more': token}),
    null => null,
  };

  Command get cancel => Command('history-search', {'cancel': generation});

  /// Also check buffered or already displayed pages on every push.
  bool currentIn(Snapshot snapshot) {
    final current = snapshot.historySearch;
    return current != null &&
        current.chat == chat &&
        current.generation == generation &&
        current.total == total &&
        current.checked >= checked;
  }

  static HistorySearchPage? _read(Object? value) {
    if (value
        case {
          'generation': String generation,
          'chat': String chat,
          'checked': int checked,
          'unavailable': int unavailable,
          'coverage': String status,
          'hits': List<Object?> hits,
        }
        when _hexId.hasMatch(generation) &&
            unavailable >= 0 &&
            checked >= unavailable + hits.length &&
            hits.length <= 100) {
      final source = discordSource(chat);
      if (source == null && !isPublicChannel(chat)) return null;
      final ids = <String>{};
      for (final hit in hits) {
        if (hit is! String || !ids.add(hit)) return null;
        if (source == null) {
          if (!_hexId.hasMatch(hit)) return null;
        } else {
          final prefix = 'discord:${source.guild}:${source.channel}:';
          if (!hit.startsWith(prefix) ||
              !_validSnowflake(hit.substring(prefix.length))) {
            return null;
          }
        }
      }
      final next = value['next'];
      final coverage = switch (status) {
        'more' when checked > 0 && next is String && _hexId.hasMatch(next) =>
          SearchCoverage.more,
        'partial' when next == null && unavailable > 0 =>
          SearchCoverage.partial,
        'complete' when next == null && unavailable == 0 =>
          SearchCoverage.complete,
        _ => null,
      };
      if (coverage == null) return null;
      final total = value['total'];
      if (total != null &&
          (total is! int ||
              total < checked ||
              (coverage == SearchCoverage.complete && total != checked))) {
        return null;
      }
      return HistorySearchPage._(
        chat,
        generation,
        List.unmodifiable(ids),
        checked,
        total is int ? total : null,
        unavailable,
        coverage,
        next is String ? next : null,
      );
    }
    return null;
  }
}
