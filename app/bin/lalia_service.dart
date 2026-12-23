// Linux service setup. Compile next to lalia-peer; reuse the desktop's native
// consent, local signing and resumable installation, without starting Flutter.
import 'dart:io';

import 'package:http/http.dart' as http;
import 'package:lalia/core/core.dart';
import 'package:lalia/core/network_pairing.dart';
import 'package:lalia/core/network_pairing_io.dart';
import 'package:lalia/core/network_sign_in_io.dart';
import 'package:lalia/core/network_signup.dart';
import 'package:lalia/core/network_signup_io.dart';
import 'package:lalia/core/setup.dart';

const usage = '''usage: lalia-service code CODE_FILE
       lalia-service register HOST PROFILE CAPS CODE_FILE PROOF_FILE
       lalia-service invite FOUNDER_PROFILE CAPS REVISION PROOF_FILE LINK_FILE
       lalia-service join HOST PROFILE CAPS LINK_FILE [--refresh]
       lalia-service install HOST PROFILE REVISION
Use a private directory for the exchange files. CAPS is a comma-separated
subset in this order: blind_custody,public_read,search_helper.''';

String forwardingCommand(String host, Uri page) {
  // This string will be pasted into a shell on a different machine.
  if (!RegExp(
        r'^(?:[A-Za-z0-9_][A-Za-z0-9_.-]*@)?[A-Za-z0-9][A-Za-z0-9_.-]*$',
      ).hasMatch(host) ||
      page.removeFragment().toString() != '$signInIssuer/account/native') {
    throw const FormatException();
  }
  final redirect = Uri.parse(
    Uri.splitQueryString(page.fragment)['redirect_uri']!,
  );
  final socket = '127.0.0.1:${redirect.port}';
  if (redirect.toString() != 'http://$socket/lalia' || redirect.port < 1024) {
    throw const FormatException();
  }
  return 'ssh -N -o ExitOnForwardFailure=yes -L $socket:$socket $host';
}

Future<String> _read(String path, {bool secret = true}) async {
  final file = File(path);
  final stat = await file.stat();
  if (await FileSystemEntity.type(path, followLinks: false) !=
          FileSystemEntityType.file ||
      stat.size > 64 * 1024 ||
      secret && stat.mode & 0x3f != 0) {
    throw const FormatException();
  }
  return (await file.readAsString()).trim();
}

Future<void> _output(String path, Future<String> Function() generate) async {
  final target = File(path);
  if ((await target.parent.stat()).mode & 0x3f != 0 ||
      await FileSystemEntity.type(path, followLinks: false) !=
          FileSystemEntityType.notFound) {
    throw const CoreFailure(
      'Choose a new file in a private directory (mode 0700).',
    );
  }
  final text = await generate();
  final file = await NetworkCommands.createPrivateFile(path);
  await file.writeAsString('$text\n', flush: true);
}

Future<void> setupService(
  List<String> args,
  String peer,
  void Function(String) show, {
  http.Client? client,
}) async {
  void Function()? cancel;
  final interrupt = ProcessSignal.sigint.watch().listen((_) => cancel?.call());
  Future<bool> launch(Uri page) async {
    if (args.first != 'invite') {
      show(
        'On your computer run ${forwardingCommand(args[1], page)}, then open',
      );
    }
    show(page.toString());
    return true;
  }

  try {
    switch (args) {
      case ['code', final path]:
        await _output(
          path,
          () async => (await NetworkCommands(peer, '.').recoveryCode()).printed,
        );
      case [
        'register',
        _,
        final profile,
        final caps,
        final codePath,
        final proofPath,
      ]:
        final signup = PeerSignup.service(peer, profile, caps);
        cancel = signup.cancelRegistration;
        late String revision;
        await _output(proofPath, () async {
          if (await signup.status() != SignupProfile.requested) {
            final code = RecoveryCode.parse(await _read(codePath));
            if (code == null) throw const FormatException();
            await signup.register(launch, code, client: client);
          }
          final result = await signup.serviceProof();
          revision = result.revision;
          return result.proof;
        });
        show('Service account: $revision');
      case [
        'invite',
        final founder,
        final caps,
        final revision,
        final proofPath,
        final linkPath,
      ]:
        final signup = PeerSignup(peer, founder);
        cancel = signup.cancelRegistration;
        await _output(linkPath, () async {
          final proof = await _read(proofPath, secret: false);
          final review = await signup.reviewInvitations();
          final link = await signup.createInvitation(
            launch,
            review.tip,
            serviceGuest: (
              revision: revision,
              capabilities: caps,
              proof: proof,
            ),
            client: client,
          );
          return link.address;
        });
      case [
            'join',
            _,
            final profile,
            final caps,
            final linkPath,
            ...final flags,
          ]
          when flags.isEmpty ||
              (flags.length == 1 && flags.single == '--refresh'):
        final signup = PeerSignup.service(peer, profile, caps);
        cancel = signup.cancelRegistration;
        await signup.joinWithDiscord(
          launch,
          invitation: InvitationLink(await _read(linkPath)),
          refresh: flags.isNotEmpty,
          client: client,
        );
      case ['install', _, final profile, final revision]
          when isEndpoint(revision):
        final pairing = PeerPairing(peer, profile, await pairProfile(profile));
        cancel = pairing.cancelSignIn;
        await pairing.signIn(
          launch,
          () {},
          serviceAccount: revision,
          client: client,
        );
      default:
        throw const CoreFailure(usage);
    }
  } finally {
    await interrupt.cancel();
  }
}

Future<void> main(List<String> args) async {
  final peer =
      Platform.environment['LALIA_PEER'] ??
      '${File(Platform.resolvedExecutable).parent.path}/lalia-peer';
  try {
    await setupService(args, peer, stdout.writeln);
  } on CoreFailure catch (error) {
    stderr.writeln(error.reason);
    exitCode = 1;
  } catch (_) {
    // Never quote private inputs or a browser return in diagnostics.
    stderr.writeln(
      'Service setup failed. Check the arguments and private exchange files.',
    );
    exitCode = 1;
  }
}
