import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';

void main() {
  final generation = 'a' * 64;
  final next = 'b' * 64;
  final hit = 'c' * 64;
  final first = {
    'chat': '#general',
    'generation': generation,
    'checked': 1024,
    'unavailable': 1,
    'hits': <String>[],
    'coverage': 'more',
    'next': next,
  };
  Snapshot snapshot([Map<String, Object?>? page]) => Snapshot.fromJson({
    'rev': 1,
    'online': false,
    'network_id': 'd' * 64,
    'local_endpoint': 'e' * 64,
    'routes': <String, Object?>{},
    'chats': [generalChannel.toJson()],
    'rows': <Object?>[],
    'history_search': ?page,
  });

  test('zero-hit progress, partial exhaustion, and pushed invalidation', () {
    final copy = Snapshot.decode(jsonEncode(snapshot(first).unprompted));
    final page = copy.historySearch!;
    expect(page.hits, isEmpty);
    expect(page.more!.toJson(2), {
      'op': 'history-search',
      'more': next,
      'seq': 2,
    });
    final end = snapshot({
      ...first,
      'checked': 1025,
      'hits': [hit],
      'coverage': 'partial',
      'next': null,
    });
    final last = end.historySearch!;
    expect(page.currentIn(end), isTrue);
    expect(last.hits, [hit]);
    expect(last.more, isNull);
    expect(last.coverage, SearchCoverage.partial);
    expect(last.cancel.toJson(3), {
      'op': 'history-search',
      'cancel': generation,
      'seq': 3,
    });
    for (final old in [page, last]) {
      expect(old.currentIn(snapshot()), isFalse);
      expect(
        old.currentIn(snapshot({...first, 'generation': 'f' * 64})),
        isFalse,
      );
    }
  });

  test('reject a different source, malformed progress or false completion', () {
    final discord = {
      ...first,
      'chat': '#discord-7-8',
      'hits': ['discord:7:8:9007199254740995'],
    };
    expect(snapshot(discord).historySearch!.hits, discord['hits']);
    for (final patch in [
      {
        'hits': ['discord:7:9:9007199254740995'],
      },
      {
        'hits': [hit],
      },
      {
        'hits': ['discord:7:8:1', 'discord:7:8:1'],
      },
      {'unavailable': 1024},
      {'coverage': 'complete', 'next': null},
      {'next': 'not a token'},
      {'chat': '#safe-mode'},
    ]) {
      expect(snapshot({...discord, ...patch}).historySearch, isNull);
    }
  });

  test('progress uses the original size even if newer messages arrive', () {
    final page = snapshot({...first, 'total': 1000000}).historySearch!;
    expect(page.total, 1000000);
    expect(page.currentIn(snapshot({...first, 'total': 1000001})), isFalse);
    for (final total in [1023, 'many']) {
      expect(snapshot({...first, 'total': total}).historySearch, isNull);
    }
    expect(
      snapshot({
        ...first,
        'total': 1000000,
        'unavailable': 0,
        'coverage': 'complete',
        'next': null,
      }).historySearch,
      isNull,
    );
  });

  test('query limits count UTF-8 bytes and do not normalize literals', () {
    final literal = '🌱' * 64;
    expect(
      Command.historySearch('#general', literal).toJson(1)['literal'],
      literal,
    );
    expect(
      () => Command.historySearch('#general', '${literal}x'),
      throwsFormatException,
    );
    expect(() => Command.historySearch('#general', ''), throwsFormatException);
    expect(() => Command.historySearch('@$hit', 'test'), throwsFormatException);
  });
}
