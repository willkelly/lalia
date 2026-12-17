// Private pipes to the synthetic Worker test. Never use a real account.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:lalia/core/network_pairing_io.dart';

Future<void> main() async {
  final lines = StreamIterator(
    stdin.transform(utf8.decoder).transform(const LineSplitter()),
  );
  Future<String> read() async {
    if (!await lines.moveNext()) {
      throw StateError('Missing sign-in trial input');
    }
    return lines.current;
  }

  try {
    final profile = Platform.environment['LALIA_NATIVE_TRIAL']!;
    final peer = PeerPairing(
      Platform.environment['LALIA_PEER']!,
      profile,
      await pairProfile(profile),
    );
    var requests = 0;
    await peer.signIn(
      (page) async {
        stdout.writeln(jsonEncode(page.toString()));
        return true;
      },
      () {},
      client: MockClient((post) async {
        final operation = ['directory', 'device'][requests++];
        if (post.url.toString() != 'https://auth.wilk.dev/native/$operation' ||
            post.method != 'POST' ||
            post.followRedirects) {
          throw StateError('Unexpected native request');
        }
        stdout.writeln(post.body);
        return http.Response(
          await read(),
          200,
          headers: {'content-type': 'application/json'},
        );
      }),
    );
  } finally {
    await lines.cancel();
  }
}
