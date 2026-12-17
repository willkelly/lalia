import 'dart:convert';
import 'dart:typed_data';

import 'package:html/parser.dart' as html;
import 'package:http/http.dart' as http;

import 'preview_io.dart';
import 'protocol.dart';

/// Only the sending device requests metadata. No script, image or stylesheet
/// is loaded. Limit both bytes read and text shared with peers.
Future<LinkPreview?> loadPreview(String url, {http.Client? client}) async {
  if (utf8.encode(url).length > 4096) return null;
  final transport = client ?? previewClient();
  try {
    return await _read(transport, url).timeout(const Duration(seconds: 8));
  } on Exception {
    return null;
  } finally {
    transport.close();
  }
}

bool _supportedEncoding(String? value) {
  final charset = RegExp(
    r'''(?:^|;)\s*charset\s*=\s*["']?([^;"'\s]+)''',
    caseSensitive: false,
  ).firstMatch(value ?? '')?.group(1)?.toLowerCase();
  return charset == null || charset == 'utf-8' || charset == 'utf8';
}

Future<LinkPreview?> _read(http.Client client, String url) async {
  final uri = Uri.parse(url);
  if (uri.userInfo.isNotEmpty ||
      uri.host.isEmpty ||
      !(uri.isScheme('http') || uri.isScheme('https'))) {
    return null;
  }
  final request = http.Request('GET', uri.removeFragment())
    ..maxRedirects = 4
    ..headers['Accept'] = 'text/html, application/xhtml+xml';
  final response = await client.send(request);
  final type = response.headers['content-type']
      ?.split(';')
      .first
      .trim()
      .toLowerCase();
  if (response.statusCode != 200 ||
      !_supportedEncoding(response.headers['content-type']) ||
      (type != 'text/html' && type != 'application/xhtml+xml')) {
    await response.stream.listen(null).cancel();
    return null;
  }
  const limit = 64 * 1024;
  final bytes = BytesBuilder(copy: false);
  await for (final chunk in response.stream) {
    final remaining = limit - bytes.length;
    bytes.add(chunk.length <= remaining ? chunk : chunk.sublist(0, remaining));
    if (bytes.length == limit) break;
  }
  final source = utf8.decode(bytes.takeBytes(), allowMalformed: true);
  final end = source.indexOf(RegExp('</head>', caseSensitive: false));
  final markup = end < 0 ? source : source.substring(0, end);
  if (markup.contains('\uFFFD')) return null;
  final head = html.parse(markup).head;
  if (head == null) return null;
  final fields = <String, String>{};
  for (final meta in head.querySelectorAll('meta')) {
    final charset = meta.attributes['charset'];
    if (charset != null && !_supportedEncoding('charset=$charset')) return null;
    if (meta.attributes['http-equiv']?.toLowerCase() == 'content-type' &&
        !_supportedEncoding(meta.attributes['content'])) {
      return null;
    }
    final key = meta.attributes['property'] ?? meta.attributes['name'];
    final value = meta.attributes['content']?.trim();
    if (key != null && value != null && value.isNotEmpty) {
      fields[key.toLowerCase()] ??= value;
    }
  }
  String clean(String? text, int count) => String.fromCharCodes(
    (text ?? '')
        .replaceAll(
          RegExp(r'[\s\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]+'),
          ' ',
        )
        .trim()
        .runes
        .take(count),
  );
  final title = clean(
    fields['og:title'] ??
        fields['twitter:title'] ??
        head.querySelector('title')?.text,
    240,
  );
  final description = clean(
    fields['og:description'] ??
        fields['description'] ??
        fields['twitter:description'],
    480,
  );
  if (title.isEmpty && description.isEmpty) return null;
  return LinkPreview(url, title.isEmpty ? uri.host : title, description);
}
