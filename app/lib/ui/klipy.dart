import 'dart:convert';
import 'dart:typed_data';

import 'package:http/http.dart' as http;

import '../core/links.dart';
import 'klipy_web.dart' if (dart.library.io) 'klipy_io.dart';

/// Keep the exact delivery URLs, including their query parameters. Neither
/// the search term nor the app key belongs in a message or a draft.
typedef KlipyGif = ({String title, String thumbnail, String url});

bool isKlipyGif(String address) {
  final uri = webAddress(address);
  return uri != null &&
      uri.scheme == 'https' &&
      !uri.hasPort &&
      const {
        'static.klipy.com',
        'static1.klipy.com',
        'static2.klipy.com',
      }.contains(uri.host) &&
      uri.path.startsWith('/ii/') &&
      uri.path.endsWith('.gif');
}

/// Client-side only. No persistent results, media cache, or Lalia identity.
class Klipy {
  Klipy(this._key, {this.client = http.Client.new});
  Klipy.fromEnvironment()
    : this(
        (const bool.hasEnvironment('KLIPY_API_KEY')
                ? const String.fromEnvironment('KLIPY_API_KEY')
                : klipyKey ?? '')
            .trim(),
      );
  final String _key;
  final http.Client Function() client;
  bool get configured => _key.isNotEmpty;

  Uri _endpoint(List<String> route, [Map<String, String>? query]) => Uri(
    scheme: 'https',
    host: 'api.klipy.com',
    pathSegments: ['api', 'v1', _key, 'gifs', ...route],
    queryParameters: query,
  );

  Future<List<KlipyGif>> search(http.Client client, String query) async {
    if (!configured) throw StateError('KLIPY is not configured');
    final uri = _endpoint(
      [query.isEmpty ? 'trending' : 'search'],
      {
        if (query.isNotEmpty) 'q': query,
        'per_page': '24',
        'format_filter': 'gif',
      },
    );
    final bytes = await _load(client, uri, 1024 * 1024);
    final Object? result = jsonDecode(utf8.decode(bytes));
    if (result case {'result': true, 'data': {'data': List<Object?> items}}) {
      return items.map(_gif).toList();
    }
    throw const FormatException();
  }

  // Bound the animation and its canvas before passing it to Flutter.
  Future<Uint8List> media(http.Client client, String url) async {
    if (!isKlipyGif(url)) throw const FormatException();
    final bytes = await _load(client, Uri.parse(url), 8 * 1024 * 1024);
    if (bytes.length < 10 ||
        !const {
          'GIF87a',
          'GIF89a',
        }.contains(String.fromCharCodes(bytes, 0, 6))) {
      throw const FormatException();
    }
    final header = ByteData.sublistView(bytes);
    final width = header.getUint16(6, Endian.little);
    final height = header.getUint16(8, Endian.little);
    if (width < 1 || height < 1 || width > 2048 || height > 2048) {
      throw const FormatException();
    }
    return bytes;
  }

  Future<Uint8List> _load(http.Client client, Uri uri, int limit) async {
    final response = await client.send(
      http.Request('GET', uri)..followRedirects = false,
    );
    if (response.statusCode != 200) throw const FormatException();
    final bytes = BytesBuilder(copy: false);
    await for (final chunk in response.stream) {
      if (bytes.length + chunk.length > limit) throw const FormatException();
      bytes.add(chunk);
    }
    return bytes.takeBytes();
  }

  // Reject an invalid response as a whole rather than altering the ordering
  // or composition of the provider's results.
  static KlipyGif _gif(Object? item) {
    if (item case {
      'title': String title,
      'file': {
        'sm': {'gif': {'url': String thumbnail}},
        'md': {'gif': {'url': String url}},
      },
    } when isKlipyGif(thumbnail) && isKlipyGif(url)) {
      return (title: title, thumbnail: thumbnail, url: url);
    }
    throw const FormatException();
  }
}
