import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/network_connection.dart';
import 'package:lalia/core/network_pairing.dart';
import 'package:lalia/core/network_pairing_io.dart';
import 'package:lalia/core/network_signup.dart';
import 'package:lalia/core/network_signup_io.dart';
import 'package:lalia/core/open_io.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/network_pairing_screen.dart';
import 'package:lalia/ui/network_signup_screen.dart';
import 'package:lalia/ui/theme.dart';

import 'support/recovery_review.dart' show fingerprint, displayedFingerprint;

PeerSignup _offlineSignup(String peer, String profile) =>
    PeerSignup(peer, profile, environment: const {});

// Public test vector from doc/recovery.md.
const _code =
    '000G-40R4-0M30-E209-185G-R38E-1W81-24GK-2GAH-C5RR-34D1-P70X-3RFH-QGRK';
final _pin = jsonEncode({
  for (final key in ['network', 'safe_conversation', 'initial_key', 'genesis'])
    key: List.filled(32, 12),
});
final _contact = {
  'address': '127.0.0.1:48102',
  'endpoint': 'ab' * 32,
  'signature': 'cd' * 64,
};
final _request = jsonEncode({
  'pin': jsonDecode(_pin),
  'account': {
    'record': [1, 2, 3],
  },
  'contact': _contact,
});
final _invitation = jsonEncode({
  'directory': {'changes': []},
  'contact': {..._contact, 'address': '127.0.0.1:48101', 'endpoint': 'ef' * 32},
});
final _service = 'ab' * 32;
const _origin = 'https://recovery.invalid:8443';
final _settings = {
  'LALIA_RECOVERY_ORIGIN': _origin,
  'LALIA_RECOVERY_SERVICE': _service,
};
final _challenge = {
  'service': _service,
  'nonce': '01' * 32,
  'signature': '02' * 64,
};
final _receipt = {
  'network': '03' * 32,
  'root': '04' * 32,
  'revision': '05' * 32,
  'service': _service,
  'link': '06' * 32,
  'signature': '07' * 64,
};
final _enrollmentRequest = jsonEncode({
  ..._receipt,
  'nonce': _challenge['nonce'],
  'signature': '08' * 64,
});
final _freshChallenge = {
  'service': _service,
  'nonce': '09' * 32,
  'signature': '0a' * 64,
};
final _renewedRequest = jsonEncode({
  ..._receipt,
  'nonce': _freshChallenge['nonce'],
  'signature': '0b' * 64,
});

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

class _Signup implements NetworkSignup, LocalAddressPicker {
  _Signup(this.state);
  SignupProfile state;
  @override
  final profile = '/home/alice/network profile';
  final calls = <String>[];
  Completer<void>? wait;
  bool fail = false;
  Map<String, String> environment = const {};
  bool signed = false, guest = false;
  bool unreadable = false;
  bool fingerprintUnavailable = false;
  String draft = _enrollmentRequest;

  @override
  Future<String> localAddress() async => '127.0.0.1:48101';

  @override
  EnrollmentService? get enrollment =>
      EnrollmentService.configured(environment);

  @override
  Future<String> prepareEnrollment(
    String address,
    String challenge, {
    SignupPin? pin,
    String? name,
  }) async {
    calls.add('prepare $address $name');
    expect(challenge, jsonEncode(_challenge));
    guest = pin != null;
    if (pin != null) expect(pin.json, _pin);
    state = SignupProfile.enrolling;
    if (fail) throw const CoreFailure('private error');
    return _enrollmentRequest;
  }

  @override
  Future<String?> pendingEnrollment() async {
    calls.add('pending');
    if (unreadable) throw const CoreFailure('private error');
    return signed ? null : draft;
  }

  @override
  Future<String> renewEnrollment(String challenge) async {
    calls.add('renew');
    expect(signed, isFalse);
    expect(challenge, jsonEncode(_freshChallenge));
    draft = _renewedRequest;
    if (fail) throw const CoreFailure('private error');
    return draft;
  }

  @override
  Future<SignupResult> finishEnrollment(
    String receipt,
    RecoveryCode code,
  ) async {
    calls.add('finish');
    expect(receipt, jsonEncode(_receipt));
    expect(code.printed == _code, isTrue);
    signed = true;
    if (fail) throw const CoreFailure('private error');
    state = guest ? SignupProfile.requested : SignupProfile.installed;
    return guest ? SignupContact.request(_request) : SignupPin(_pin);
  }

  @override
  Future<SignupProfile> status() async => state;

  @override
  Future<SignupPin> pin() async => SignupPin(_pin);

  @override
  Future<String?> accountFingerprint() async {
    expect(state, SignupProfile.installed);
    if (fingerprintUnavailable) throw const CoreFailure('private error');
    return fingerprint;
  }

  @override
  Future<SignupContact> pending() async {
    calls.add('resume');
    return SignupContact.request(_request);
  }

  @override
  Future<RecoveryCode> recoveryCode() async {
    calls.add('generate');
    return RecoveryCode.parse(_code)!;
  }

  @override
  Future<SignupPin> create(
    String address,
    RecoveryCode code, {
    String? name,
  }) async {
    calls.add('create $address $name');
    expect(code.printed == _code, isTrue);
    await wait?.future;
    state = SignupProfile.installed;
    return SignupPin(_pin);
  }

  @override
  Future<SignupContact> request(
    String address,
    SignupPin pin,
    RecoveryCode code, {
    String? name,
  }) async {
    calls.add('request $address $name');
    expect(code.printed == _code, isTrue);
    expect(pin.json, _pin);
    state = SignupProfile.requested;
    if (fail) throw const CoreFailure('private error');
    return SignupContact.request(_request);
  }

  @override
  Future<SignupContact> invite(SignupContact request) async {
    calls.add('invite');
    expect(request.json, _request);
    if (fail) throw const CoreFailure('private error');
    return SignupContact.invitation(_invitation);
  }

  @override
  Future<void> join(SignupContact invitation) async {
    calls.add('join');
    expect(invitation.json, _invitation);
    if (fail) throw const CoreFailure('private error');
    state = SignupProfile.installed;
  }
}

void main() {
  String? clipboard;
  var reads = 0;
  var ready = false;
  Core? opened;

  test('comparison binds every pin field and ignores JSON formatting', () {
    final original = SignupPin(_pin);
    final fields = jsonDecode(_pin);
    if (fields is! Map<String, Object?>) fail('Expected a network pin');
    expect(
      SignupPin(const JsonEncoder.withIndent('  ').convert(fields)).comparison,
      original.comparison,
    );
    for (final key in fields.keys) {
      final changed = SignupPin(
        jsonEncode({...fields, key: List.filled(32, 13)}),
      );
      expect(changed.comparison, isNot(original.comparison));
    }
  });

  void mockClipboard(WidgetTester t) {
    clipboard = null;
    reads = 0;
    t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        switch (call.method) {
          case 'Clipboard.setData':
            clipboard = call.arguments['text'];
          case 'Clipboard.getData':
            reads++;
            return clipboard == null ? null : {'text': clipboard};
        }
        return null;
      },
    );
  }

  Future<_Signup> start(
    WidgetTester t, [
    SignupProfile state = SignupProfile.empty,
  ]) async {
    mockClipboard(t);
    ready = false;
    final peer = _Signup(state);
    await t.pumpWidget(
      MaterialApp(
        theme: Lalia.theme(),
        home: NetworkSignupScreen(
          signup: peer,
          onBack: () => fail('Unexpected back'),
          onReady: () => ready = true,
        ),
      ),
    );
    await t.pumpAndSettle();
    return peer;
  }

  Future<void> launch(WidgetTester t, _Launcher peer) async {
    mockClipboard(t);
    opened = null;
    addTearDown(peer.chat.close);
    await t.pumpWidget(
      MaterialApp(
        theme: Lalia.theme(),
        home: NetworkPairingScreen(
          pairing: peer,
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

  Future<void> paste(WidgetTester t) async {
    await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await t.sendKeyEvent(LogicalKeyboardKey.keyV);
    await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await t.pumpAndSettle();
  }

  final field = find.byType(TextField);
  final shown = find.text(_code.replaceAll('-', ' '));

  testWidgets(
    'partial settings explain the problem and never offer offline signup',
    (t) async {
      final signup = _Signup(SignupProfile.empty)
        ..environment = {'LALIA_RECOVERY_ORIGIN': _origin};
      await launch(t, _Launcher(PairProfile.empty, signup));
      await press(t, 'Create or join a network');
      expect(find.textContaining('LALIA_RECOVERY_SERVICE'), findsOneWidget);
      expect(find.text('Start a network'), findsNothing);
      expect(find.text('Paste network pin'), findsNothing);
      expect(signup.calls, isEmpty);
    },
  );

  testWidgets(
    'linked founder exchanges only enrollment JSON and confirms the hidden code',
    (t) async {
      await t.binding.setSurfaceSize(const Size(340, 480));
      addTearDown(() => t.binding.setSurfaceSize(null));
      final signup = _Signup(SignupProfile.empty)..environment = _settings;
      await launch(t, _Launcher(PairProfile.empty, signup));
      await press(t, 'Create or join a network');
      await press(t, 'Start a network');
      await press(t, 'Choose a local port');
      expect(find.text('127.0.0.1:48101'), findsOneWidget);
      await t.enterText(field.last, 'Alice');
      expect(find.text('Generate recovery code'), findsNothing);
      await press(t, 'Link recovery');
      Object? page;
      t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        const MethodChannel('lalia/launch'),
        (call) async {
          page = call.arguments;
          return true;
        },
      );
      await press(t, 'Open in browser');
      expect(page, '$_origin/account#recovery');
      for (final bad in [
        'not JSON',
        jsonEncode({..._challenge, 'service': 'cd' * 32}),
        jsonEncode({..._challenge, 'code': _code}),
        _enrollmentRequest,
      ]) {
        clipboard = bad;
        await press(t, 'Paste challenge');
        expect(signup.calls, isEmpty);
      }
      clipboard = jsonEncode(_challenge);
      await paste(t);
      expect(find.text('Back'), findsNothing);
      expect(clipboard, jsonEncode(_challenge));
      await press(t, 'Copy enrollment request');
      expect(clipboard, _enrollmentRequest);
      for (final bad in [
        _enrollmentRequest,
        jsonEncode({..._receipt, 'link': 'ff' * 32}),
        jsonEncode({..._receipt, 'code': _code}),
      ]) {
        clipboard = bad;
        await press(t, 'Paste receipt');
        expect(find.text('Generate recovery code'), findsNothing);
      }
      clipboard = jsonEncode(_receipt);
      await paste(t);
      await press(t, 'Generate recovery code');
      expect(shown, findsOneWidget);
      await press(t, 'Hide and retype');
      expect(shown, findsNothing);
      await t.enterText(field, '1${_code.substring(1)}');
      await press(t, 'Finish signup');
      expect(signup.calls, ['prepare 127.0.0.1:48101 Alice', 'generate']);
      await t.enterText(field, _code);
      await press(t, 'Finish signup');
      expect(clipboard, jsonEncode(_receipt));
      expect(signup.calls.last, 'finish');
      await press(t, 'Copy network pin');
      expect(clipboard, _pin);
      expect(opened, isNull);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'a failed state read blocks signing until the saved draft is confirmed',
    (t) async {
      final signup = _Signup(SignupProfile.enrolling)
        ..environment = _settings
        ..unreadable = true;
      await launch(t, _Launcher(PairProfile.enrolling, signup));
      expect(
        find.textContaining('Could not read this profile'),
        findsOneWidget,
      );
      expect(find.text('Paste receipt'), findsNothing);
      expect(find.text('Paste new challenge'), findsNothing);
      expect(find.text('Open chat'), findsNothing);
      clipboard = jsonEncode(_receipt);
      await paste(t);
      expect(reads, 0);
      expect(field, findsNothing);
      signup.unreadable = false;
      await press(t, 'Check profile');
      await press(t, 'Copy enrollment request');
      expect(clipboard, _enrollmentRequest);
      expect(signup.calls, ['pending', 'pending']);
    },
  );

  testWidgets(
    'a draft can resend the original request or explicitly refresh an expired challenge',
    (t) async {
      final signup = _Signup(SignupProfile.enrolling)..environment = _settings;
      await launch(t, _Launcher(PairProfile.enrolling, signup));
      expect(find.textContaining('original Discord account'), findsOneWidget);
      expect(find.textContaining('original request unchanged'), findsOneWidget);
      for (final invalid in [
        jsonEncode(_receipt),
        jsonEncode(_challenge),
        jsonEncode({..._freshChallenge, 'service': 'ff' * 32}),
        jsonEncode({..._freshChallenge, 'code': _code}),
      ]) {
        clipboard = invalid;
        await press(t, 'Paste new challenge');
      }
      clipboard = jsonEncode(_freshChallenge);
      await paste(t); // The ordinary paste shortcut is still for receipts.
      expect(signup.calls, ['pending']);
      await press(t, 'Copy enrollment request');
      expect(clipboard, _enrollmentRequest);
      clipboard = jsonEncode(_freshChallenge);
      await press(t, 'Paste new challenge');
      expect(clipboard, jsonEncode(_freshChallenge));
      expect(find.textContaining('Request refreshed'), findsOneWidget);
      await press(t, 'Copy enrollment request');
      expect(clipboard, _renewedRequest);
      clipboard = jsonEncode(_receipt);
      await press(t, 'Paste receipt');
      expect(find.text('Generate recovery code'), findsOneWidget);
      expect(field, findsNothing);
      expect(signup.calls, ['pending', 'renew']);
    },
  );

  testWidgets('lost renewal output requires checking the saved request', (
    t,
  ) async {
    final signup = _Signup(SignupProfile.enrolling)
      ..environment = _settings
      ..fail = true;
    await launch(t, _Launcher(PairProfile.enrolling, signup));
    clipboard = jsonEncode(_freshChallenge);
    await press(t, 'Paste new challenge');
    expect(find.text('Copy enrollment request'), findsNothing);
    expect(find.text('Paste receipt'), findsNothing);
    await press(t, 'Check profile');
    await press(t, 'Copy enrollment request');
    expect(clipboard, _renewedRequest);
    expect(signup.calls, ['pending', 'renew', 'pending']);
  });

  testWidgets(
    'linked guest resumes the draft, then retries a signed signup without a new code',
    (t) async {
      final signup = _Signup(SignupProfile.empty)
        ..environment = _settings
        ..fail = true;
      await launch(t, _Launcher(PairProfile.empty, signup));
      await press(t, 'Create or join a network');
      clipboard = _pin;
      await press(t, 'Paste network pin');
      await t.enterText(field.first, '[::1]:48102');
      await press(t, 'Link recovery');
      clipboard = jsonEncode(_challenge);
      await press(t, 'Paste challenge');
      await press(t, 'Check profile');
      await press(t, 'Copy enrollment request');
      expect(clipboard, _enrollmentRequest);
      clipboard = jsonEncode(_receipt);
      await press(t, 'Paste receipt');
      await press(t, 'Generate recovery code');
      await press(t, 'Hide and retype');
      await t.enterText(field, _code);
      await press(t, 'Finish signup');
      expect(find.text('Open chat'), findsNothing);
      expect(find.text('Copy request'), findsNothing);

      await t.pumpWidget(const SizedBox());
      signup.fail = false;
      await launch(t, _Launcher(PairProfile.enrolling, signup));
      expect(find.text('Copy enrollment request'), findsNothing);
      expect(find.text('Paste new challenge'), findsNothing);
      expect(find.textContaining('already signed'), findsOneWidget);
      expect(find.text('Open chat'), findsNothing);
      clipboard = jsonEncode(_receipt);
      await press(t, 'Paste receipt');
      expect(find.text('Generate recovery code'), findsNothing);
      expect(find.text('Discard code'), findsNothing);
      expect(t.widget<TextField>(field).obscureText, isTrue);
      await t.enterText(field, _code);
      await press(t, 'Finish signup');
      await press(t, 'Copy request');
      expect(clipboard, _request);
      expect(signup.calls, [
        'prepare [::1]:48102 null',
        'pending',
        'generate',
        'finish',
        'pending',
        'finish',
      ]);
      expect(find.text('Open chat'), findsNothing);
    },
  );

  testWidgets('new profile offers signup, pairing and recovery before chat', (
    t,
  ) async {
    final peer = _Launcher(PairProfile.empty, _Signup(SignupProfile.empty));
    await launch(t, peer);
    expect(find.text('Paste offer'), findsOneWidget);
    expect(find.text('Replace a lost device'), findsOneWidget);
    expect(find.text('Open chat'), findsNothing);
    await t.sendKeyEvent(LogicalKeyboardKey.enter);
    await t.pumpAndSettle();
    expect(reads, 0);
    expect(find.text('Start a network'), findsOneWidget);
    await press(t, 'Back');
    await press(t, 'Create or join a network');
    await press(t, 'Start a network');
    await t.enterText(field.first, '127.0.0.1:48101');
    await press(t, 'Generate recovery code');
    await press(t, 'Hide and retype');
    await t.enterText(field, _code);
    await press(t, 'Create network');
    expect(find.text(displayedFingerprint), findsOneWidget);
    await press(t, 'Copy fingerprint');
    expect(clipboard, fingerprint);
    await press(t, 'Copy network pin');
    expect(clipboard, _pin);
    await press(t, 'Done');
    expect(find.text('Create or join a network'), findsNothing);
    expect(find.text('Invite a member'), findsOneWidget);
    expect(find.text('Check recovery code'), findsOneWidget);
    expect(opened, isNull);
    await press(t, 'Open chat');
    expect(opened, same(peer.chat));
  });

  testWidgets('installed profile invites a guest without starting pairing', (
    t,
  ) async {
    t.view.devicePixelRatio = 1;
    t.view.physicalSize = const Size(800, 320);
    addTearDown(t.view.reset);
    final peer = _Launcher(
      PairProfile.installed,
      _Signup(SignupProfile.installed),
    );
    await launch(t, peer);
    expect(find.text('Invite a member').hitTestable(), findsOneWidget);
    await press(t, 'Invite a member');
    clipboard = _request;
    await paste(t);
    await press(t, 'Invite member');
    await press(t, 'Copy invitation');
    expect(clipboard, _invitation);
    await press(t, 'Done');
    expect(find.text('Create offer'), findsOneWidget);
    expect(opened, isNull);
    await press(t, 'Open chat');
    expect(opened, same(peer.chat));
  });

  testWidgets('launcher resumes a guest and waits for a confirmed join', (
    t,
  ) async {
    final guest = _Signup(SignupProfile.requested);
    final peer = _Launcher(PairProfile.requested, guest);
    await launch(t, peer);
    expect(find.text('Resume request'), findsNothing);
    expect(find.text('Create or join a network'), findsNothing);
    expect(find.text('Open chat'), findsNothing);
    await press(t, 'Copy request');
    expect(clipboard, _request);
    clipboard = _invitation;
    await press(t, 'Paste invitation');
    guest.fail = true;
    await press(t, 'Join network');
    expect(find.text('Open chat'), findsNothing);
    expect(find.text('Back'), findsNothing);
    guest.fail = false;
    await press(t, 'Check profile');
    await press(t, 'Paste invitation');
    await press(t, 'Join network');
    await press(t, 'Done');
    expect(find.text('Invite a member'), findsOneWidget);
    expect(guest.calls, ['resume', 'join', 'resume', 'join']);
    expect(opened, isNull);
    await press(t, 'Open chat');
    expect(opened, same(peer.chat));
  });

  testWidgets(
    'founder must retype the hidden code before creating exactly once',
    (t) async {
      final peer = await start(t);
      await press(t, 'Start a network');
      await t.enterText(field.first, '127.0.0.1:0');
      await press(t, 'Generate recovery code');
      await t.enterText(field.first, '127.0.0.1:48101');
      await t.enterText(field.last, 'Dara  Fields');
      await press(t, 'Generate recovery code');
      expect(peer.calls, isEmpty);
      await t.enterText(field.last, 'Dara Fields');
      await press(t, 'Generate recovery code');
      expect(shown, findsOneWidget);
      expect(field, findsNothing);
      expect(clipboard, isNull);
      await press(t, 'Hide and retype');
      expect(shown, findsNothing);
      final input = t.widget<TextField>(field);
      expect(input.obscureText, isTrue);
      expect(input.enableInteractiveSelection, isFalse);
      clipboard = _code;
      await paste(t);
      expect(reads, 0);
      expect(input.controller!.text, isEmpty);
      clipboard = 'unrelated';
      for (final wrong in [_code.substring(1), '1${_code.substring(1)}']) {
        await t.enterText(field, wrong);
        await press(t, 'Create network');
        expect(shown, findsNothing);
        expect(input.controller!.text, isEmpty);
      }
      expect(peer.calls, ['generate']);
      await t.enterText(field, _code.toLowerCase().replaceAll('-', ' '));
      peer.wait = Completer<void>();
      await t.tap(find.text('Create network'));
      await t.pump();
      await t.tap(find.text('Create network'));
      await t.tap(find.text('Discard code'));
      peer.wait!.complete();
      await t.pumpAndSettle();
      expect(peer.calls, ['generate', 'create 127.0.0.1:48101 Dara Fields']);
      expect(shown, findsNothing);
      expect(field, findsNothing);
      expect(clipboard, 'unrelated');
      await press(t, 'Copy network pin');
      expect(clipboard, _pin);
      await press(t, 'Done');
      expect(ready, isTrue);
    },
  );

  testWidgets(
    'guest sends only the public request and finishes with an invitation',
    (t) async {
      final peer = await start(t);
      clipboard = _pin;
      await paste(t);
      await t.enterText(field.first, '127.0.0.1:48102');
      await t.enterText(field.last, 'Bob');
      await press(t, 'Generate recovery code');
      await press(t, 'Hide and retype');
      await t.enterText(field, _code);
      await press(t, 'Create request');
      expect(clipboard, _pin);
      await press(t, 'Copy request');
      expect(clipboard, _request);
      expect(ready, isFalse);
      clipboard = _invitation;
      await paste(t);
      await press(t, 'Join network');
      expect(find.text(displayedFingerprint), findsOneWidget);
      expect(peer.calls, ['generate', 'request 127.0.0.1:48102 Bob', 'join']);
      await press(t, 'Done');
      expect(ready, isTrue);
    },
  );

  testWidgets(
    'guest keeps the trusted pin, confirms a fresh code and can resume lost stdout',
    (t) async {
      final peer = await start(t);
      for (final invalid in ['not JSON', '{"code":"$_code"}', _request]) {
        clipboard = invalid;
        await press(t, 'Paste network pin');
        expect(field, findsNothing);
      }
      clipboard = _pin;
      await press(t, 'Paste network pin');
      expect(find.textContaining('0c' * 32), findsOneWidget);
      await t.enterText(field.first, '[::1]:48102');
      await press(t, 'Generate recovery code');
      await press(t, 'Discard code');
      expect(shown, findsNothing);
      await press(t, 'Generate recovery code');
      await press(t, 'Hide and retype');
      await t.enterText(field, 'wrong');
      await press(t, 'Create request');
      expect(peer.calls, ['generate', 'generate']);
      peer.fail = true;
      clipboard = 'unrelated';
      await t.enterText(field, _code.replaceAll('-', ''));
      await t.testTextInput.receiveAction(TextInputAction.done);
      await t.pumpAndSettle();
      expect(shown, findsNothing);
      expect(clipboard, 'unrelated');
      await press(t, 'Check profile');
      await press(t, 'Copy request');
      expect(clipboard, _request);
      expect(peer.calls, [
        'generate',
        'generate',
        'request [::1]:48102 null',
        'resume',
      ]);
      expect(ready, isFalse);
    },
  );

  testWidgets(
    'resume and review the invitation before joining, including after rejection',
    (t) async {
      final peer = await start(t, SignupProfile.requested);
      expect(find.text('Start a network'), findsNothing);
      await press(t, 'Copy request');
      expect(clipboard, _request);
      await press(t, 'Paste invitation');
      expect(find.text('Join network'), findsNothing);
      clipboard = _invitation;
      await press(t, 'Paste invitation');
      expect(find.textContaining('ef' * 32), findsOneWidget);
      expect(peer.calls, ['resume']);
      peer.fail = true;
      await press(t, 'Join network');
      expect(ready, isFalse);
      expect(find.text('Done'), findsNothing);
      await press(t, 'Check profile');
      await press(t, 'Paste invitation');
      clipboard = null;
      peer.fail = false;
      peer.fingerprintUnavailable = true;
      await press(t, 'Join network');
      expect(find.textContaining('fingerprint is unavailable'), findsOneWidget);
      expect(find.text('Check profile'), findsNothing);
      expect(find.textContaining('private error'), findsNothing);
      expect(peer.calls, ['resume', 'join', 'resume', 'join']);
      await press(t, 'Done');
      expect(ready, isTrue);
    },
  );

  testWidgets(
    'member reviews the exact guest and only copies the resulting invitation',
    (t) async {
      t.view.devicePixelRatio = 1;
      t.view.physicalSize = const Size(320, 280);
      t.platformDispatcher.textScaleFactorTestValue = 3;
      addTearDown(t.view.reset);
      addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
      final peer = await start(t, SignupProfile.installed);
      await press(t, 'Copy network pin');
      expect(clipboard, _pin);
      clipboard = _request;
      await press(t, 'Paste request');
      expect(find.textContaining('127.0.0.1:48102'), findsOneWidget);
      expect(find.textContaining('ab' * 32), findsOneWidget);
      expect(peer.calls, isEmpty);
      clipboard = null;
      peer.fail = true;
      await press(t, 'Invite member');
      expect(find.text('Copy invitation'), findsNothing);
      peer.fail = false;
      await press(t, 'Invite member');
      expect(clipboard, isNull);
      await press(t, 'Copy invitation');
      expect(clipboard, _invitation);
      expect(peer.calls, ['invite', 'invite']);
    },
  );

  test('only two absent settings allow offline signup', () async {
    final dir = await Directory.systemTemp.createTemp('lalia-config-');
    addTearDown(() => dir.delete(recursive: true));
    final code = RecoveryCode.parse(_code)!;
    for (final settings in [
      {'LALIA_RECOVERY_ORIGIN': _origin},
      {'LALIA_RECOVERY_SERVICE': _service},
      {..._settings, 'LALIA_RECOVERY_SERVICE': ''},
      {..._settings, 'LALIA_RECOVERY_SERVICE': _service.toUpperCase()},
      for (final origin in [
        '',
        'http://example.org',
        '$_origin/',
        '$_origin?x',
        'https://user@example.org',
      ])
        {..._settings, 'LALIA_RECOVERY_ORIGIN': origin},
    ]) {
      final signup = PeerSignup('/unused', dir.path, environment: settings);
      final blocked = throwsA(isA<EnrollmentConfigurationFailure>());
      expect(() => signup.enrollment, blocked);
      await expectLater(signup.create('127.0.0.1:1234', code), blocked);
      await expectLater(
        signup.request('127.0.0.1:1234', SignupPin(_pin), code),
        blocked,
      );
    }
    expect(await dir.list().isEmpty, isTrue);
  });

  test(
    'CLI uses private stdin and ephemeral exchange files, including on failure',
    () async {
      final temp = await Directory.systemTemp.createTemp('signup test ');
      addTearDown(() => temp.delete(recursive: true));
      final base = temp.path;
      await File('$base/pin').writeAsString(_pin);
      await File('$base/request').writeAsString(_request);
      await File('$base/invitation').writeAsString(_invitation);
      await File('$base/challenge').writeAsString(jsonEncode(_challenge));
      await File('$base/enrollment').writeAsString(_enrollmentRequest);
      await File('$base/fresh').writeAsString(jsonEncode(_freshChallenge));
      await File('$base/renewed').writeAsString(_renewedRequest);
      await File('$base/receipt').writeAsString(jsonEncode(_receipt));
      final peer = File('$base/lalia-peer');
      await peer.writeAsString(
        r'''#!/bin/sh
set -eu
base=$(dirname "$0")
check_input() {
  # The release shell has coreutils but no cmp. Compare even trailing newlines.
  actual=$(base64 < "$1")
  expected=$(base64 < "$base/$2")
  test "$actual" = "$expected"
  test "$(stat -c %a "$1")" = 600
  test "$(stat -c %a "$(dirname "$1")")" = 700
  dirname "$1" >> "$base/temps"
}
test "$2" = network
case "$3" in
  recovery-code)
    test "$#" = 3
    echo 'TEST_VECTOR'
    exit 0 ;;
  create|request|finish-enrollment)
    read -r code
    test "$code" = 'TEST_VECTOR' ;;
esac
if read -r extra; then exit 1; fi
case "$3" in
  prepare-enrollment)
    test "$#" = 10
    test "$4" = 'SERVICE_KEY'
    check_input "$5" challenge
    test "$6" = request
    test "$7" = '[::1]:48103'
    check_input "$8" pin
    test "$9" = '--name'
    test "${10}" = 'Bob'
    mkdir "$1"
    cp "$base/enrollment" "$1/network.enrollment"
    cat "$1/network.enrollment" ;;
  enrollment-state)
    test "$#" = 3
    if test -f "$base/fail"; then
      echo null
      exit 1
    fi
    if test -f "$1/network.request"; then
      echo null
    else
      cat "$1/network.enrollment"
    fi ;;
  renew-enrollment)
    test "$#" = 5
    test "$4" = 'SERVICE_KEY'
    test ! -f "$1/network.request"
    check_input "$5" fresh
    cp "$base/renewed" "$1/network.enrollment"
    cat "$1/network.enrollment" ;;
  finish-enrollment)
    test "$#" = 5
    test "$4" = 'SERVICE_KEY'
    check_input "$5" receipt
    cp "$base/request" "$1/network.request"
    if test -f "$base/fail"; then
      echo "$code" >&2
      exit 1
    fi
    rm "$1/network.enrollment"
    cat "$base/request" ;;
  create)
    test "$#" = 6
    test "$4" = '127.0.0.1:48101'
    test "$5" = '--name'
    test "$6" = 'Dara Fields'
    mkdir "$1"
    echo "{\"routes\":\"private\",\"pin\":$(cat "$base/pin")}" > "$1/network.json"
    cat "$base/pin" ;;
  request)
    test "$#" = 5
    test "$4" = '[::1]:48102'
    check_input "$5" pin
    if test -f "$base/fail"; then
      echo "$code" >&2
      echo "$code"
      exit 1
    fi
    mkdir "$1"
    cp "$base/request" "$1/network.request"
    cat "$base/request" ;;
  invite)
    test "$#" = 4
    check_input "$4" request
    cat "$base/invitation" ;;
  join)
    test "$#" = 4
    check_input "$4" invitation
    touch "$1/network.json" ;;
  *) exit 2 ;;
esac
'''
            .replaceAll('TEST_VECTOR', _code)
            .replaceAll('SERVICE_KEY', _service),
      );
      expect((await Process.run('chmod', ['700', peer.path])).exitCode, 0);
      final founder = _offlineSignup(peer.path, '$base/founder');
      final guest = _offlineSignup(peer.path, '$base/new guest');
      expect(await founder.status(), SignupProfile.empty);
      final code = await founder.recoveryCode();
      final pin = await founder.create(
        '127.0.0.1:48101',
        code,
        name: 'Dara Fields',
      );
      expect((await founder.pin()).json, pin.json);
      expect(pin.json, _pin);
      final fail = await File('$base/fail').create();
      await expectLater(
        guest.request('[::1]:48102', pin, code),
        throwsA(
          isA<CoreFailure>().having(
            (e) => e.reason,
            'message',
            isNot(contains(_code)),
          ),
        ),
      );
      await fail.delete();
      final request = await guest.request('[::1]:48102', pin, code);
      expect(await guest.status(), SignupProfile.requested);
      final resumed = await guest.pending();
      expect(resumed.json, request.json);
      final file = File('${guest.profile}/network.request');
      await file.writeAsString('{"routes":"private","code":"$_code"}');
      await expectLater(guest.pending(), throwsFormatException);
      await file.writeAsString(request.json);
      await guest.join(await founder.invite(resumed));
      expect(await guest.status(), SignupProfile.installed);
      await expectLater(guest.pending(), throwsA(isA<CoreFailure>()));
      final profile = '$base/linked guest';
      Future<PeerPairing> launchLinked(PairProfile state) async {
        final pairing = await openPairing(
          environment: {
            ..._settings,
            'LALIA_PAIR_PROFILE': profile,
            'LALIA_PEER': peer.path,
          },
        );
        if (pairing is! PeerPairing) throw TestFailure('Expected Linux setup');
        expect(pairing.initial, state);
        return pairing;
      }

      final linked = (await launchLinked(PairProfile.empty)).signup;
      await expectLater(
        linked.create('127.0.0.1:48101', code, name: 'Dara Fields'),
        throwsA(isA<CoreFailure>()),
      );
      final sent = await linked.prepareEnrollment(
        '[::1]:48103',
        jsonEncode(_challenge),
        pin: pin,
        name: 'Bob',
      );
      expect(sent, _enrollmentRequest);
      final draft = (await launchLinked(PairProfile.enrolling)).signup;
      expect(await draft.pendingEnrollment(), sent);
      final other = PeerSignup(
        peer.path,
        profile,
        environment: {..._settings, 'LALIA_RECOVERY_SERVICE': 'cd' * 32},
      );
      await expectLater(other.pendingEnrollment(), throwsFormatException);
      await fail.create();
      await expectLater(draft.pendingEnrollment(), throwsA(isA<CoreFailure>()));
      await fail.delete();
      final marker = File('$profile/network.enrollment');
      await marker.writeAsString('"null"');
      await expectLater(draft.pendingEnrollment(), throwsFormatException);
      await marker.writeAsString(sent);
      expect(
        await draft.renewEnrollment(jsonEncode(_freshChallenge)),
        _renewedRequest,
      );
      expect(await draft.pendingEnrollment(), _renewedRequest);
      await fail.create();
      await expectLater(
        draft.finishEnrollment(jsonEncode(_receipt), code),
        throwsA(isA<CoreFailure>()),
      );
      await fail.delete();
      final interrupted = await launchLinked(PairProfile.enrolling);
      await expectLater(interrupted.openChat(), throwsA(isA<CoreFailure>()));
      expect(await interrupted.signup.pendingEnrollment(), isNull);
      await expectLater(
        interrupted.signup.pending(),
        throwsA(isA<CoreFailure>()),
      );
      final result = await interrupted.signup.finishEnrollment(
        jsonEncode(_receipt),
        code,
      );
      expect(result, isA<SignupContact>());
      final requested = await launchLinked(PairProfile.requested);
      expect((await requested.signup.pending()).json, _request);
      final dirs = await File('$base/temps').readAsLines();
      expect(dirs, hasLength(9));
      for (final dir in dirs) {
        expect(await Directory(dir).exists(), isFalse);
      }
    },
    skip: !Platform.isLinux,
  );

  test(
    'interrupted enrollment takes precedence over visible signup files',
    () async {
      final dir = await Directory.systemTemp.createTemp('lalia-enrollment-');
      addTearDown(() => dir.delete(recursive: true));
      final signup = _offlineSignup('/unused', dir.path);
      final marker = await File('${dir.path}/network.enrollment').create();
      final blocked = throwsA(
        isA<CoreFailure>().having(
          (error) => error.reason,
          'reason',
          contains('recovery enrollment'),
        ),
      );
      for (final file in [null, 'network.request', 'network.json']) {
        if (file != null) {
          await File(
            '${dir.path}/$file',
          ).writeAsString(file == 'network.json' ? '{"pin":$_pin}' : _request);
        }
        await expectLater(pairProfile(dir.path), blocked);
        await expectLater(signup.status(), blocked);
        await expectLater(signup.pending(), blocked);
        await expectLater(signup.pin(), blocked);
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
      expect((await signup.pin()).json, _pin);
    },
  );

  final peer = Platform.environment['LALIA_PEER'];
  test(
    'real peer: founder and resumed guest each have their own enrolled code',
    () async {
      final temp = await Directory.systemTemp.createTemp('lalia-signup-');
      addTearDown(() => temp.delete(recursive: true));
      final founder = _offlineSignup(peer!, '${temp.path}/founder');
      final guest = _offlineSignup(peer, '${temp.path}/guest');
      final first = await founder.recoveryCode();
      final second = await guest.recoveryCode();
      expect(first.printed == second.printed, isFalse);
      final pin = await founder.create('127.0.0.1:48101', first, name: 'Alice');
      final original = await founder.accountFingerprint();
      expect(original, isNotNull);
      final request = await guest.request(
        '127.0.0.1:48102',
        pin,
        second,
        name: 'Bob',
      );
      final resumed = _offlineSignup(peer, guest.profile);
      expect(await pairProfile(guest.profile), PairProfile.requested);
      expect((await resumed.pending()).json == request.json, isTrue);
      await resumed.join(await founder.invite(await resumed.pending()));
      expect(await resumed.status(), SignupProfile.installed);
      expect(await pairProfile(guest.profile), PairProfile.installed);
      expect((await resumed.pin()).genesis, pin.genesis);
      expect(await founder.accountFingerprint(), original);
      final guestPrint = await resumed.accountFingerprint();
      expect(guestPrint, isNotNull);
      expect(guestPrint, isNot(original));
      final helper = PeerPairing(peer, founder.profile, PairProfile.installed);
      final members = await helper.recoveryAccounts();
      expect(members, hasLength(2));
      final selected = members.singleWhere((m) => m.fingerprint == guestPrint);
      expect(selected.name.selfName, 'Bob');
      final offer = await helper.recoveryOffer(selected.target);
      expect((await helper.reviewRecovery(offer)).fingerprint, guestPrint);
      for (final (profile, own, other) in [
        (founder.profile, first, second),
        (guest.profile, second, first),
      ]) {
        final account = PeerPairing(peer, profile, PairProfile.installed);
        // Inspect the real signup defaults without starting either endpoint.
        final connection = await account.connection();
        expect(connection.mode, ConnectionMode.lalia);
        expect(connection.members, isTrue);
        await account.checkRecovery(own);
        await expectLater(
          account.checkRecovery(other),
          throwsA(isA<CoreFailure>()),
        );
      }
    },
    skip: peer == null ? 'LALIA_PEER is not set' : null,
  );
}
