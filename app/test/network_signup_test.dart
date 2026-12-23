import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/network_pairing.dart';
import 'package:lalia/core/network_pairing_io.dart';
import 'package:lalia/core/network_signup.dart';
import 'package:lalia/core/network_signup_io.dart';
import 'package:lalia/core/open_io.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/network_pairing_screen.dart';
import 'package:lalia/ui/theme.dart';

import 'support/hegel.dart';
import 'support/recovery_review.dart' show fingerprint, displayedFingerprint;

// Public test vector from doc/recovery.md.
const _code =
    '000G-40R4-0M30-E209-185G-R38E-1W81-24GK-2GAH-C5RR-34D1-P70X-3RFH-QGRK';
final _settings = {
  'LALIA_RECOVERY_ORIGIN': 'https://auth.wilk.dev',
  'LALIA_RECOVERY_SERVICE': 'ab' * 32,
};

class _Launcher extends Fake implements NetworkPairing, SignupCapable {
  _Launcher(this.initial, this.signup);
  @override
  final PairProfile initial;
  @override
  final _Signup signup;
  @override
  String get profile => signup.profile;
  final chat = ReferenceCore();

  @override
  Future<Core> openChat() async {
    expect(signup.state, SignupProfile.installed);
    return chat;
  }
}

class _Signup implements NetworkSignup {
  _Signup(this.state);
  SignupProfile state;
  @override
  final profile = '/home/alice/network profile';
  final calls = <String>[];
  bool fail = false, fingerprintUnavailable = false;
  Completer<void>? enrollment;
  @override
  bool canRegister = true;
  InvitationLink? enrolled, joined;
  Readmission? approved;

  @override
  Future<SignupProfile> status() async => state;

  @override
  Future<String?> accountFingerprint() async {
    expect(state, SignupProfile.installed);
    if (fingerprintUnavailable) throw const CoreFailure('private error');
    return fingerprint;
  }

  @override
  Future<RecoveryCode> recoveryCode() async {
    calls.add('generate');
    return RecoveryCode.parse(_code)!;
  }

  @override
  void cancelRegistration() {
    calls.add('cancel');
    enrollment!.completeError(const SignInCancelled());
  }

  @override
  Future<InviteReview> reviewInvitations() async {
    if (fail) throw const CoreFailure('private error');
    return (tip: 'ab' * 32, removed: {'12' * 32: 'River'});
  }

  @override
  Future<String> signupRevision() async => '34' * 32;

  @override
  Future<InvitationLink> createInvitation(
    Future<bool> Function(Uri) launch,
    String tip, {
    Readmission? readmit,
  }) async {
    expect(tip, 'ab' * 32);
    approved = readmit;
    calls.add('invite');
    return InvitationLink('${InvitationLink.prefix}${'A' * 43}');
  }

  @override
  Future<void> register(
    Future<bool> Function(Uri) launch,
    RecoveryCode code, {
    String? name,
    InvitationLink? invitation,
  }) async {
    enrolled = invitation;
    expect(code.printed == _code, isTrue);
    calls.add('register $name');
    await enrollment?.future;
    state = SignupProfile.requested;
  }

  @override
  Future<void> joinWithDiscord(
    Future<bool> Function(Uri) launch, {
    bool refresh = false,
    InvitationLink? invitation,
  }) async {
    joined = invitation;
    calls.add(refresh ? 'refresh' : 'admit');
    if (fail) throw const CoreFailure('private error');
    state = SignupProfile.installed;
  }
}

void main() {
  final link = '${InvitationLink.prefix}${'A' * 43}';
  property(
    'only the exact invitation origin and canonical token are accepted',
    (tc) {
      final bytes = tc.draw(
        lists(integers(min: 0, max: 255), minSize: 32, maxSize: 32),
      );
      final token = base64Url.encode(bytes).replaceAll('=', '');
      final address = 'https://auth.wilk.dev/invite#$token';
      expect(InvitationLink(address).address, address);
      final uri = Uri.parse(address);
      expect(uri.removeFragment().toString(), 'https://auth.wilk.dev/invite');
      expect(uri.fragment, token);
      for (final bad in [
        'https://auth.wilk.dev/invite/$token',
        'https://auth.wilk.dev/invite?$token',
        address.replaceFirst('https:', 'http:'),
        address.replaceFirst('dev/', 'dev.example/'),
        address.replaceFirst('dev/', 'dev@other.example/'),
        '$address#secret',
        '$address?join=1',
        '$address=',
        '${address.substring(0, address.length - 1)}B',
      ]) {
        expect(() => InvitationLink(bad), throwsFormatException);
      }
    },
  );

  test('all four fixed-width pin fields are required before drafting', () {
    final pin = {
      for (final field in [
        'network',
        'genesis',
        'initial_key',
        'safe_conversation',
      ])
        field: List.filled(32, 1),
    };
    expect(SignupPin(jsonEncode(pin)).json, jsonEncode(pin));
    for (final key in pin.keys) {
      for (final bad in [null, List.filled(31, 0), List.filled(32, -1)]) {
        expect(
          () => SignupPin(jsonEncode({...pin, key: bad})),
          throwsFormatException,
        );
      }
    }
  });

  String? clipboard;
  Core? opened;
  Future<void> launch(
    WidgetTester t,
    _Launcher peer, {
    Future<void> Function()? onNewFolder,
  }) async {
    clipboard = null;
    t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        switch (call.method) {
          case 'Clipboard.setData':
            clipboard = call.arguments['text'];
          case 'Clipboard.getData':
            return clipboard == null ? null : {'text': clipboard};
        }
        return null;
      },
    );
    opened = null;
    addTearDown(peer.chat.close);
    await t.pumpWidget(
      MaterialApp(
        theme: Lalia.theme(),
        home: NetworkPairingScreen(
          pairing: peer,
          onNewFolder: onNewFolder,
          onReady: (core) => opened = core,
        ),
      ),
    );
    await t.pumpAndSettle();
  }

  Future<void> press(WidgetTester t, String label) async {
    final button = find.text(label);
    await Scrollable.ensureVisible(t.element(button), alignment: 0.5);
    await t.pumpAndSettle();
    await t.tap(button);
    await t.pumpAndSettle();
    expect(find.textContaining('private error'), findsNothing);
    expect(find.textContaining('"signature"'), findsNothing);
  }

  testWidgets('missing service never falls back to unlinked or JSON signup', (
    t,
  ) async {
    for (final state in [
      PairProfile.empty,
      PairProfile.requested,
      PairProfile.installed,
    ]) {
      final peer = _Signup(SignupProfile.empty)..canRegister = false;
      await launch(t, _Launcher(state, peer));
      for (final label in [
        'Register',
        'Create or join a network',
        'Start a network',
        'Paste network pin',
        'Paste invitation',
        'Invite a member',
      ]) {
        expect(find.text(label), findsNothing);
      }
      if (state == PairProfile.installed) {
        expect(find.text('Open chat'), findsOneWidget);
      } else {
        expect(find.textContaining('auth.wilk.dev'), findsOneWidget);
      }
      expect(peer.calls, isEmpty);
      await t.pumpWidget(const SizedBox());
    }
  });

  testWidgets('the invitation is used for both logins and never displayed', (
    t,
  ) async {
    final peer = _Signup(SignupProfile.empty);
    final launcher = _Launcher(PairProfile.empty, peer);
    await launch(t, launcher);
    await press(t, 'Register');
    clipboard = '$link?invalid';
    await press(t, 'Use invitation link');
    expect(find.textContaining('Copy the full'), findsOneWidget);
    expect(peer.calls, isEmpty);
    clipboard = link;
    await t.enterText(find.byType(TextField), link);
    expect(find.textContaining(link), findsNothing);
    await press(t, 'Use invitation link');
    expect(find.textContaining(link), findsNothing);
    await press(t, 'Generate recovery code');
    await press(t, 'I saved the code');
    expect(peer.enrolled?.address, link);
    expect(peer.calls, ['generate', 'register null']);
    await press(t, 'Copy new account ID');
    expect(clipboard, '34' * 32);
    await press(t, 'Join with Discord');
    expect(peer.joined?.address, link);
    expect(find.text('You joined the network'), findsOneWidget);
    expect(find.text(displayedFingerprint), findsOneWidget);
    await press(t, 'Done');
    expect(opened, isNull);
    await press(t, 'Open chat');
    expect(opened, same(launcher.chat));
  });

  testWidgets(
    'cancel rechecks a saved draft before offering another registration',
    (t) async {
      final peer = _Signup(SignupProfile.empty)..enrollment = Completer<void>();
      await launch(t, _Launcher(PairProfile.empty, peer));
      await press(t, 'Register');
      await press(t, 'Generate recovery code');
      await t.ensureVisible(find.text('I saved the code'));
      await t.tap(find.text('I saved the code'));
      await t.pump();
      expect(find.textContaining(_code.replaceAll('-', ' ')), findsNothing);
      peer.state = SignupProfile.enrolling;
      await t.tap(find.text('Cancel sign-in'));
      await t.pumpAndSettle();
      await press(t, 'Check profile');
      expect(find.text('Generate recovery code'), findsNothing);
      expect(find.text('Enter the original recovery code'), findsOneWidget);
      expect(peer.calls, ['generate', 'register null', 'cancel']);
      expect(clipboard, isNull);
    },
  );

  testWidgets('return invitation requires review and explicit copy', (t) async {
    final peer = _Signup(SignupProfile.installed);
    await launch(t, _Launcher(PairProfile.installed, peer));
    await press(t, 'Invite a member');
    expect(find.text('Paste request'), findsNothing);
    clipboard = '34' * 32;
    expect(find.textContaining('12' * 32), findsNothing);
    await press(t, 'Review return for River');
    expect(find.textContaining('12' * 32), findsOneWidget);
    expect(find.textContaining('34' * 32), findsOneWidget);
    await press(t, 'Cancel');
    expect(peer.calls, isEmpty);
    await press(t, 'Review return for River');
    await press(t, 'Create return invitation');
    expect(peer.approved, (predecessor: '12' * 32, guest: '34' * 32));
    expect(clipboard, '34' * 32);
    await press(t, 'Copy invitation link');
    expect(clipboard, link);
    expect(peer.calls, ['invite']);
  });

  testWidgets('failed review leaves a way back to chat', (t) async {
    final peer = _Signup(SignupProfile.installed)..fail = true;
    final launcher = _Launcher(PairProfile.installed, peer);
    await launch(t, launcher);
    await press(t, 'Invite a member');
    expect(find.text('Create invitation link'), findsNothing);
    await press(t, 'Done');
    await press(t, 'Open chat');
    expect(opened, same(launcher.chat));
  });

  testWidgets(
    'Discord registration saves locally and retries the same admission',
    (t) async {
      final peer = _Signup(SignupProfile.empty);
      await launch(t, _Launcher(PairProfile.empty, peer));
      await press(t, 'Register');
      await t.enterText(find.byType(TextField), 'Guest');
      await press(t, 'Generate recovery code');
      expect(
        find.textContaining('Clear your clipboard history'),
        findsOneWidget,
      );
      await press(t, 'Copy recovery code');
      expect(clipboard == _code, isTrue);
      await press(t, 'I saved the code');
      expect(clipboard, isEmpty);
      expect(peer.calls, ['generate', 'register Guest']);
      expect(find.textContaining('Paste'), findsNothing);
      expect(peer.enrolled, isNull);
      peer.fail = true;
      await press(t, 'Join with Discord');
      expect(find.text('Request a new offer'), findsOneWidget);
      peer.fail = false;
      peer.fingerprintUnavailable = true;
      await press(t, 'Join with Discord');
      expect(peer.calls, ['generate', 'register Guest', 'admit', 'admit']);
      expect(find.text('You joined the network'), findsOneWidget);
      expect(find.textContaining('fingerprint is unavailable'), findsOneWidget);
    },
  );

  testWidgets('lost signup code can leave an unfinished registration intact', (
    t,
  ) async {
    final signup = _Signup(SignupProfile.enrolling);
    final peer = _Launcher(PairProfile.enrolling, signup);
    var choices = 0;
    await launch(
      t,
      peer,
      onNewFolder: () async {
        if (++choices == 1) throw const CoreFailure('private error');
      },
    );
    const label = 'Choose an empty folder…';
    await t.enterText(find.byType(TextField), 'partial');
    await press(t, label);
    expect(
      t.widget<TextField>(find.byType(TextField)).controller!.text,
      isEmpty,
    );
    expect(find.textContaining('outside this profile'), findsOneWidget);
    await press(t, label);
    expect(choices, 2);
    expect(find.text('Enter the original recovery code'), findsOneWidget);
    expect(signup.state, SignupProfile.enrolling);
    expect(signup.calls, isEmpty);
  });

  testWidgets(
    'resuming enrollment uses a masked code and a separately pasted invitation',
    (t) async {
      final peer = _Signup(SignupProfile.enrolling);
      await launch(t, _Launcher(PairProfile.enrolling, peer));
      expect(find.text('Generate recovery code'), findsNothing);
      clipboard = link;
      await press(t, 'Use invitation link');
      final field = find.byType(TextField);
      expect(t.widget<TextField>(field).obscureText, isTrue);
      await t.enterText(field, 'invalid');
      await press(t, 'Continue registration');
      expect(peer.calls, isEmpty);
      await t.enterText(field, _code.replaceAll('-', ' '));
      await press(t, 'Continue registration');
      expect(clipboard, link);
      expect(peer.enrolled?.address, link);
      expect(peer.calls, ['register null']);
      expect(find.text('Join with Discord'), findsOneWidget);
    },
  );

  testWidgets(
    'reopening a prepared registration only resumes the saved attempt',
    (t) async {
      final peer = _Signup(SignupProfile.requested);
      await launch(t, _Launcher(PairProfile.requested, peer));
      await press(t, 'Join with Discord');
      expect(peer.calls, ['admit']);
      expect(clipboard, isNull);
    },
  );

  test(
    'interrupted enrollment takes precedence over visible signup files',
    () async {
      final dir = await Directory.systemTemp.createTemp('lalia-enrollment-');
      addTearDown(() => dir.delete(recursive: true));
      final marker = await File('${dir.path}/network.enrollment').create();
      final blocked = throwsA(isA<EnrollmentConfigurationFailure>());
      for (final file in [null, 'network.request', 'network.json']) {
        if (file != null) await File('${dir.path}/$file').writeAsString('{}');
        for (final env in [
          <String, String>{},
          {'LALIA_RECOVERY_SERVICE': 'ab' * 32},
          {..._settings, 'LALIA_RECOVERY_ORIGIN': 'https://other.invalid'},
        ]) {
          final peer = PeerSignup('/unused', dir.path, environment: env);
          expect(peer.canRegister, isFalse);
          await expectLater(pairProfile(dir.path, environment: env), blocked);
          await expectLater(peer.status(), blocked);
          await expectLater(
            peer.register(
              (_) async => fail('browser'),
              RecoveryCode.parse(_code)!,
            ),
            blocked,
          );
        }
        expect(
          await pairProfile(dir.path, environment: _settings),
          PairProfile.enrolling,
        );
        final core = await openCore(environment: {'LALIA_PROFILE': dir.path});
        expect(
          core,
          isA<FailedCore>().having(
            (core) => core.reason,
            'reason',
            contains('recovery enrollment'),
          ),
        );
      }
      await marker.delete();
      expect(await pairProfile(dir.path), PairProfile.installed);
    },
  );

  test(
    'signed enrollment retries only local publication with private stdin and files',
    () async {
      final base = await Directory.systemTemp.createTemp('signup test ');
      addTearDown(() => base.delete(recursive: true));
      final profile = await Directory('${base.path}/profile').create();
      await File('${profile.path}/network.enrollment').create();
      final failOnce = await File('${profile.path}/fail').create();
      final binary = File('${base.path}/lalia-peer');
      await binary.writeAsString(
        r'''#!/bin/sh
set -eu
test "$2" = network
case "$3" in
  enrollment-state)
    test "$#" = 3
    echo null ;;
  finish-enrollment)
    test "$#" = 5
    test "$4" = SERVICE_KEY
    test "$(cat "$5")" = null
    test "$(stat -c %a "$5")" = 600
    test "$(stat -c %a "$(dirname "$5")")" = 700
    dirname "$5" >> "$1/temps"
    read -r code
    test "$code" = TEST_VECTOR
    if test -f "$1/fail"; then
      echo "$code" >&2
      exit 1
    fi
    touch "$1/network.request"
    rm "$1/network.enrollment" ;;
  *) exit 2 ;;
esac
'''
            .replaceAll('TEST_VECTOR', _code)
            .replaceAll('SERVICE_KEY', _settings['LALIA_RECOVERY_SERVICE']!),
      );
      expect((await Process.run('chmod', ['700', binary.path])).exitCode, 0);
      final peer = PeerSignup(
        binary.path,
        profile.path,
        environment: _settings,
      );
      Future<void> resume() => peer.register(
        (_) async => fail('unexpected browser'),
        RecoveryCode.parse(_code)!,
      );
      await expectLater(
        resume(),
        throwsA(
          isA<CoreFailure>().having(
            (e) => e.reason,
            'error',
            isNot(contains(_code)),
          ),
        ),
      );
      expect(await peer.status(), SignupProfile.enrolling);
      await failOnce.delete();
      await resume();
      expect(await peer.status(), SignupProfile.requested);
      final paths = await File('${profile.path}/temps').readAsLines();
      expect(paths, hasLength(2));
      for (final path in paths) {
        expect(await Directory(path).exists(), isFalse);
      }
    },
  );
}
