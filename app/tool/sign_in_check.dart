// Private pipes to the synthetic Worker test. Never use a real account.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:http/http.dart' as http;
import 'package:http/testing.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/network_pairing_io.dart';
import 'package:lalia/core/network_signup.dart';
import 'package:lalia/core/network_signup_io.dart';

import '../bin/lalia_service.dart';

Future<void> main(List<String> args) async {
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
    if (args.isNotEmpty) {
      await setupService(
        args,
        Platform.environment['LALIA_PEER']!,
        (line) => stdout.writeln(jsonEncode(line)),
        client: MockClient((post) async {
          if (post.url.origin != 'https://auth.wilk.dev' ||
              post.method != 'POST' ||
              post.followRedirects ||
              jsonEncode(
                jsonDecode(post.body)['request'],
              ).contains('127.0.0.1:')) {
            throw StateError('Unexpected native service request');
          }
          stdout.writeln(jsonEncode([post.url.path, jsonDecode(post.body)]));
          final body = await read();
          return http.Response(
            body,
            body.isEmpty ? 503 : 200,
            headers: {'content-type': 'application/json'},
          );
        }),
      );
      return;
    }
    final profile = Platform.environment['LALIA_NATIVE_TRIAL']!;
    if (Platform.environment['LALIA_REGISTER_TRIAL'] == '1') {
      final binary = Platform.environment['LALIA_PEER']!;
      PeerSignup reopen() => PeerSignup(binary, profile);
      final invited = Platform.environment['LALIA_INVITE_TRIAL'] == '1';
      final invitation = invited ? InvitationLink(await read()) : null;
      final code = await reopen().recoveryCode();
      Future<bool> launch(Uri page) async {
        stdout.writeln(jsonEncode(page.toString()));
        return true;
      }

      http.Client client() => MockClient((post) async {
        if (post.url.origin != 'https://auth.wilk.dev' ||
            post.method != 'POST' ||
            post.followRedirects ||
            post.body.contains(code.printed) ||
            jsonEncode(
              jsonDecode(post.body)['request'],
            ).contains('127.0.0.1:')) {
          throw StateError('Unexpected registration request');
        }
        stdout.writeln(jsonEncode([post.url.path, jsonDecode(post.body)]));
        final body = await read();
        return http.Response(
          body,
          body.isEmpty ? 503 : 200,
          headers: {'content-type': 'application/json'},
        );
      });

      try {
        await reopen().register(
          launch,
          code,
          name: 'Guest',
          client: client(),
          invitation: invitation,
        );
        throw StateError('Missing injected enrollment failure');
      } on CoreFailure {
        if (await reopen().status() != SignupProfile.enrolling) rethrow;
      }
      await reopen().register(
        launch,
        code,
        client: client(),
        invitation: invitation,
      );
      final revision = await reopen().signupRevision();
      try {
        await reopen().joinWithDiscord(
          launch,
          client: client(),
          invitation: invitation,
        );
        throw StateError('Missing injected delivery failure');
      } on CoreFailure {
        if (await reopen().status() != SignupProfile.requested) rethrow;
      }
      await reopen().joinWithDiscord(
        launch,
        client: client(),
        invitation: invitation,
      );
      await NetworkCommands(
        binary,
        profile,
      ).run('check-recovery', code: code.printed);
      if (invited) {
        final review = await reopen().reviewInvitations();
        final created = await reopen().createInvitation(
          launch,
          review.tip,
          client: client(),
        );
        stdout.writeln(jsonEncode([created.address, revision]));
      }
      return;
    }
    Future<void> signIn() async {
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
          if (post.url.toString() !=
                  'https://auth.wilk.dev/native/$operation' ||
              post.method != 'POST' ||
              post.followRedirects) {
            throw StateError('Unexpected native request');
          }
          stdout.writeln(post.body);
          final body = await read();
          return http.Response(
            body,
            body.isEmpty ? 503 : 200,
            headers: {'content-type': 'application/json'},
          );
        }),
      );
    }

    if (Platform.environment['LALIA_LOST_DEVICE'] == '1') {
      try {
        await signIn();
        throw StateError('Missing injected device delivery failure');
      } on CoreFailure {
        // Reopen with a fresh browser login and the same local writer.
      }
    }
    await signIn();
  } on CoreFailure {
    if (args.isEmpty) rethrow;
    exitCode = 1;
  } finally {
    await lines.cancel();
  }
}
