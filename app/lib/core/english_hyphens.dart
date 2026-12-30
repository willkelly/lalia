import 'dart:typed_data';

import 'english_patterns.dart';

final _word = RegExp(r'[\p{L}\p{M}\p{N}_]+', unicode: true);
const _small = {
  'a',
  'an',
  'and',
  'are',
  'as',
  'at',
  'be',
  'but',
  'by',
  'for',
  'from',
  'has',
  'have',
  'he',
  'her',
  'his',
  'if',
  'in',
  'is',
  'it',
  'my',
  'of',
  'on',
  'or',
  'our',
  'she',
  'so',
  'that',
  'the',
  'their',
  'they',
  'this',
  'to',
  'was',
  'we',
  'were',
  'what',
  'when',
  'will',
  'with',
  'you',
  'your',
};

/// Look for two distinct small words, at least one fairly characteristic
/// of English. A stray phrase in a longer message isn't enough.
bool looksEnglish(String text) {
  const shared = {
    'a',
    'an',
    'as',
    'at',
    'be',
    'by',
    'in',
    'is',
    'on',
    'or',
    'so',
    'to',
  };
  var words = 0;
  var hits = 0;
  final seen = <String>{};
  for (final match in _word.allMatches(text)) {
    words++;
    if (match.end - match.start > 5) continue;
    final word = match[0]!.toLowerCase();
    if (_small.contains(word)) {
      hits++;
      seen.add(word);
    }
  }
  return hits * 10 >= words &&
      seen.length >= 2 &&
      seen.any((w) => !shared.contains(w));
}

// Each edge in the trie is a lower-case ASCII letter or a word boundary.
// Terminal nodes hold the weights before, between and after the letters.
class _Node {
  final children = <int, _Node>{};
  List<int>? weights;
}

final _tokens = RegExp(r'\S+');
final _root = _patterns();

_Node _patterns() {
  final root = _Node();
  for (final token in _tokens.allMatches(englishPatterns)) {
    var node = root;
    final scores = [0];
    for (final c in token[0]!.codeUnits) {
      if (c >= 48 && c <= 57) {
        scores.last = c - 48;
      } else {
        node = node.children.putIfAbsent(c, _Node.new);
        scores.add(0);
      }
    }
    node.weights = scores;
  }
  return root;
}

final _exceptions = {
  for (final token in _tokens.allMatches(englishExceptions))
    token[0]!.replaceAll('-', ''): token[0]!,
};

/// UTF-16 offsets in the original, unmodified word. The caller supplies
/// only ordinary prose from an English message, never code or names.
List<int> englishBreaks(String word) {
  if (word.length < 6 || word.codeUnits.any((c) => c < 97 || c > 122)) {
    return const [];
  }
  final exception = _exceptions[word];
  if (exception != null) {
    final breaks = <int>[];
    var offset = 0;
    for (final part in exception.split('-')) {
      offset += part.length;
      if (offset >= 2 && offset <= word.length - 3) breaks.add(offset);
    }
    return breaks;
  }

  // Liang's pattern overlay. At each gap the highest weight wins; an
  // even weight can suppress a break from a shorter matching pattern.
  final padded = '.$word.';
  final scores = Uint8List(padded.length + 1);
  for (var i = 0; i < padded.length; i++) {
    var node = _root;
    for (var j = i; j < padded.length; j++) {
      final next = node.children[padded.codeUnitAt(j)];
      if (next == null) break;
      node = next;
      final weights = node.weights;
      if (weights == null) continue;
      for (var k = 0; k < weights.length; k++) {
        if (weights[k] > scores[i + k]) scores[i + k] = weights[k];
      }
    }
  }
  return [
    for (var i = 2; i <= word.length - 3; i++)
      if (scores[i + 1].isOdd) i,
  ];
}
