import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/network_connection.dart';
import 'package:lalia/core/network_pairing.dart';
import 'package:lalia/core/protocol.dart'
    show ReplacementAlert, ReplacementPhase;
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/main.dart' show launchDefaultNetwork;
import 'package:lalia/ui/app.dart' show LaliaApp;
import 'package:lalia/ui/network_pairing_screen.dart';
import 'package:lalia/ui/theme.dart';

import 'support/hegel.dart';
import 'support/recovery_review.dart';

const _offer = '{"private":"offer"}';
const _request = '{"private":"request"}';
const _reveal = '{"private":"reveal"}';
const _digits = '0123456abdef';
const _approval = '{"private":"approval"}';
// Public test vector from doc/recovery.md.
const _recovery =
    '000G-40R4-0M30-E209-185G-R38E-1W81-24GK-2GAH-C5RR-34D1-P70X-3RFH-QGRK';
final _old = '1${_recovery.substring(1)}';
const _reply = '{"private":"recovery reply"}';
const _page = 'https://recovery.invalid:8443/account#recovery';
final _begin = replacementPackageJson('begin');
final _final = replacementPackageJson('finalize');
const _pending = '{"private":"pending", "evidence":9007199254740995}';
const _finalized = '{"private":"finalized", "evidence":9007199254740996}';
const _directory = '{"pin":{}, "directory":{"private":9007199254740995}}';

ReplacementAlert _localAlert(String phase) => ReplacementAlert.fromJson({
  ...replacementAlertRow(phase),
  'known_initiator': true,
  'this_device': true,
});

class _Peer implements NetworkPairing {
  _Peer(this.initial);
  @override
  final PairProfile initial;
  @override
  final profile = '/home/alice/profiles/pairing-on-the-laptop';
  final calls = <String>[];
  final approvals = <(String, String)>[];
  final joins = <String>[];
  final chat = ReferenceCore();
  bool fail = false;
  bool ownHelper = false;
  bool alertUnavailable = false;
  ReplacementAlert? saved, verified;
  @override
  bool canSendStop = false;
  @override
  Uri? recoveryPage;
  bool prepared = false;
  int days = 14;
  final recovered = <Set<String>>[];
  Completer<void>? wait;

  bool busy = false;

  @override
  Future<PairMessage> offer() async {
    calls.add('offer');
    if (busy) throw const ProfileBusy();
    return PairMessage(_offer);
  }

  @override
  Future<PairMessage> pending() async {
    calls.add('pending');
    return PairMessage(_request);
  }

  @override
  Future<PairMessage> request(String address, PairMessage offer) async {
    expect(offer.json, _offer);
    calls.add('request $address');
    if (fail) throw const FormatException('private error');
    return PairMessage(_request);
  }

  @override
  Future<PairMessage> reveal(PairMessage request) async {
    calls.add('reveal ${request.json}');
    if (fail) throw const CoreFailure('private error');
    return PairMessage(_reveal);
  }

  @override
  Future<String> code(PairMessage reveal) async {
    calls.add('code ${reveal.json}');
    if (reveal.json != _reveal) throw const CoreFailure('private error');
    return _digits;
  }

  @override
  Future<PairMessage> approve(PairMessage request, String typedCode) async {
    approvals.add((request.json, typedCode));
    await wait?.future;
    if (typedCode != _digits) throw const CoreFailure('private error');
    if (fail) throw const FormatException('private error');
    return PairMessage(_approval);
  }

  @override
  Future<void> cancel() async {
    calls.add('cancel');
    if (fail) throw const CoreFailure('private error');
  }

  @override
  Future<void> join(PairMessage approval) async {
    joins.add(approval.json);
    if (fail) throw const CoreFailure('private error');
  }

  @override
  Future<RecoveryCode> recoveryCode() async {
    calls.add('generate');
    if (fail) throw const CoreFailure('private error');
    return RecoveryCode.parse(_recovery)!;
  }

  @override
  Future<void> checkRecovery(RecoveryCode code) async {
    calls.add('check');
    if (code.printed != _recovery) throw const CoreFailure('private error');
  }

  @override
  Future<void> unlockHistory(RecoveryCode code) async {
    calls.add('unlock');
    if (code.printed != _recovery) throw const CoreFailure('private error');
  }

  @override
  Future<ReplacementAlert?> replacementAlert() async {
    if (fail || alertUnavailable) throw const CoreFailure('private error');
    return saved;
  }

  @override
  Future<ReplacementScope> replacementScope() async {
    calls.add('scope');
    if (fail) throw const CoreFailure('private error');
    return ReplacementScope.fromJson({
      'network': helperEndpoint,
      'account': keptEndpoint,
    });
  }

  @override
  Future<void> mergeReplacementView(PairMessage view) async {
    calls.add('merge ${view.json}');
    await wait?.future;
    if (fail) throw const CoreFailure('private error');
  }

  @override
  Future<PairMessage> savedReplacementStatus(ReplacementAlert alert) async {
    if (fail || saved?.binding != alert.binding) {
      throw const CoreFailure('changed');
    }
    return PairMessage(
      alert.phase == ReplacementPhase.pending ? _pending : _finalized,
    );
  }

  @override
  Future<ReplacementAlert> recordReplacementNotice(PairMessage status) async {
    calls.add('record ${status.json}');
    if (fail) throw const CoreFailure('private error');
    return saved = verified!;
  }

  @override
  Future<ReplacementPlan> replacementPlan() async {
    calls.add('plan');
    if (fail) throw const CoreFailure('private error');
    return ReplacementPlan.fromJson({
      'attempt': 7,
      'days': days,
      'prepared': prepared,
    });
  }

  @override
  Future<ReplacementPackage> replacementPackage(
    int attempt,
    RecoveryCode code,
  ) async {
    calls.add('begin $attempt');
    expect(code.printed == _recovery, isTrue);
    prepared = true;
    if (fail) throw const CoreFailure('private error');
    return ReplacementPackage(_begin, attempt, approval: false);
  }

  @override
  Future<ReplacementPackage> approvalPackage(
    int attempt,
    PairMessage status,
    RecoveryCode code,
  ) async {
    calls.add('approval $attempt');
    expect(code.printed == _recovery, isTrue);
    expect(status.json, _pending);
    if (fail) throw const CoreFailure('private error');
    return ReplacementPackage(_final, attempt, approval: true);
  }

  @override
  Future<void> installReplacement(PairMessage status, RecoveryCode code) async {
    calls.add('install');
    expect(code.printed == _recovery, isTrue);
    expect(status.json, _finalized);
    await wait?.future;
    if (fail) throw const CoreFailure('private error');
    saved = null;
  }

  @override
  Future<PairMessage> stopReplacement(
    ReplacementAlert alert, {
    RecoveryCode? code,
  }) async {
    expect(alert, same(saved));
    calls.add('stop');
    if (fail || code != null && code.printed != _old) {
      throw const CoreFailure('private error');
    }
    return PairMessage(code == null ? '{"discord":true}' : '{"signed":true}');
  }

  @override
  Future<ReplacementAlert> sendStopReplacement(
    ReplacementAlert alert,
    RecoveryCode code,
  ) async {
    expect(alert, same(saved));
    expect(code.printed == _old, isTrue);
    calls.add('send stop');
    await wait?.future;
    if (fail) throw const CoreFailure('private error');
    return saved = verified!;
  }

  static const otherPrint = 'L-0001-0002-0003-0004-0005-0006';
  String? offerTarget;
  @override
  Future<List<RecoveryAccount>> recoveryAccounts() async {
    calls.add('accounts');
    return RecoveryAccount.parse([
      {
        'account': '66' * 32,
        'account_fingerprint': otherPrint,
        'name': {'self_name': 'Sam'},
      },
      {
        'account': '55' * 32,
        'account_fingerprint': fingerprint,
        'name': {'local_label': 'Sam from work'},
      },
    ]);
  }

  @override
  Future<PairMessage> recoveryOffer(String target) async {
    calls.add('offer recovery');
    offerTarget = target;
    return PairMessage(_offer);
  }

  @override
  Future<RecoveryReview> reviewRecovery(PairMessage offer) async {
    calls.add('review');
    if (fail) throw const CoreFailure('private error');
    expect(offer.json, _offer);
    return RecoveryReview.parse(
      offer,
      jsonEncode(recoveryReview(ownHelper: ownHelper)),
    );
  }

  @override
  Future<PairMessage> recover({
    required RecoveryReview review,
    required String address,
    required Set<String> survivors,
    required RecoveryCode previous,
    required RecoveryCode fresh,
  }) async {
    expect(previous.printed == _old, isTrue);
    expect(fresh.printed == _recovery, isTrue);
    expect(address, '[::1]:4455');
    expect(review.offer.json, _offer);
    expect(review.tip, reviewedTip);
    recovered.add(survivors);
    await wait?.future;
    if (fail) throw const CoreFailure('private error');
    return PairMessage(_reply);
  }

  @override
  Future<RecoveryReply> savedRecoveryReply() async {
    calls.add('resume reply');
    if (fail) throw const CoreFailure('private error');
    return RecoveryReply.parse(
      PairMessage(_reply),
      replyReview(ownHelper: ownHelper),
    );
  }

  Map<String, Object?> replyFields = {};

  @override
  Future<RecoveryReply> reviewRecoveryReply(PairMessage message) async {
    calls.add('review reply');
    expect(message.json, _reply);
    return RecoveryReply.parse(message, {...replyReview(), ...replyFields});
  }

  @override
  Future<void> acceptRecovery(RecoveryReply reply) async {
    calls.add('accept');
    expect(reply.message.json, _reply);
    if (fail) throw const CoreFailure('private error');
  }

  @override
  Future<Core> openChat() async {
    calls.add('open');
    return chat;
  }
}

DeviceReview _roster({
  bool root = true,
  bool lost = true,
  bool other = false,
}) => DeviceReview.fromJson({
  'tip': lost ? reviewedTip : 'ff' * 32,
  'local': keptEndpoint,
  'account_fingerprint': fingerprint,
  'can_revoke': root,
  'devices': [
    if (lost)
      {'endpoint': lostEndpoint, 'device': '11' * 32, 'revocable': true},
    if (other) {'endpoint': 'ab' * 32, 'device': '22' * 32, 'revocable': true},
    // The peer does not authorize a cut for this device.
    {
      'endpoint': helperEndpoint,
      'device': '33' * 32,
      'revocable': false,
      'signup': true,
    },
    {'endpoint': keptEndpoint, 'device': '44' * 32, 'revocable': false},
  ],
});

class _SignInPeer extends _Peer implements SignInCapable {
  _SignInPeer(super.initial);
  @override
  bool canSignIn = true;
  @override
  Future<void> signIn(
    Future<bool> Function(Uri) launch,
    void Function() installing,
  ) async {
    calls.add('browser');
    await wait?.future;
    installing();
    calls.add('install');
    if (this.fail) throw const CoreFailure('private error');
  }

  @override
  void cancelSignIn() {
    calls.add('cancel');
    wait!.completeError(const SignInCancelled());
  }
}

class _DevicesPeer extends _Peer implements NetworkDevices {
  _DevicesPeer([super.initial = PairProfile.installed]);

  DeviceReview roster = _roster();
  bool stale = false;
  final revocations = <(DeviceReview, String)>[];

  @override
  Future<DeviceReview> devices() async {
    calls.add('devices');
    if (this.fail) throw const CoreFailure('private error');
    return roster;
  }

  @override
  Future<void> revokeDevice(DeviceReview review, String endpoint) async {
    revocations.add((review, endpoint));
    await wait?.future;
    if (stale) throw const StaleDeviceReview();
    if (this.fail) throw const CoreFailure('private error');
  }
}

class _ConnectedPeer extends _Peer
    implements NetworkConnections, LocalAddressPicker {
  _ConnectedPeer(super.initial);
  bool managed = false;
  bool customCa = false;
  bool members = true;
  bool full = false;
  ConnectionMode mode = ConnectionMode.lalia;
  String? url;

  @override
  Future<String> localAddress() async {
    if (this.fail) throw const CoreFailure('private error');
    return '127.0.0.1:48118';
  }

  @override
  Future<ConnectionSettings> connection() async => ConnectionSettings.fromJson({
    'bind': '127.0.0.1:4567',
    'revision': reviewedTip,
    'managed': managed,
    'custom_ca': customCa,
    if (full) 'member_links_full': true,
    'connection': {
      'mode': mode.wire,
      if (url != null) 'url': url,
      if (mode != ConnectionMode.direct) 'members': members,
    },
  });

  @override
  Future<ConnectionSettings> setConnection(
    ConnectionSettings current,
    ConnectionMode next,
    String? address, {
    required bool members,
  }) async {
    expect(current.mode, mode);
    expect(current.url, url);
    calls.add('set connection');
    if (this.fail) throw const CoreFailure('private error');
    mode = next;
    url = address;
    this.members = members;
    return connection();
  }
}

void main() {
  String? clipboard;
  int clipboardReads = 0;
  bool clipboardDown = false;
  Core? opened;

  Future<_Peer> launch(
    WidgetTester t,
    _Peer peer, {
    Future<void> Function()? demo,
  }) async {
    clipboard = null;
    clipboardReads = 0;
    clipboardDown = false;
    opened = null;
    t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        switch (call.method) {
          case 'Clipboard.setData':
            if (clipboardDown) throw PlatformException(code: 'private error');
            clipboard = call.arguments['text'];
          case 'Clipboard.getData':
            clipboardReads++;
            return {'text': clipboard};
        }
        return null;
      },
    );
    addTearDown(peer.chat.close);
    await t.pumpWidget(
      MaterialApp(
        key: ObjectKey(peer),
        theme: Lalia.theme(),
        home: NetworkPairingScreen(
          pairing: peer,
          onReady: (core) => opened = core,
          onDemo: demo,
        ),
      ),
    );
    await t.pumpAndSettle();
    expect(peer.calls, isEmpty);
    expect(find.textContaining('Never paste it into a shell'), findsOneWidget);
    return peer;
  }

  Future<_Peer> start(WidgetTester t, PairProfile profile) =>
      launch(t, _Peer(profile));

  Future<void> press(WidgetTester t, String text) async {
    await t.pumpAndSettle();
    final target = find.text(text);
    await Scrollable.ensureVisible(t.element(target), alignment: 0.5);
    await t.pumpAndSettle();
    await t.tap(target);
    await t.pumpAndSettle();
    expect(find.textContaining('private error'), findsNothing);
    expect(find.textContaining('"private"'), findsNothing);
  }

  const code = '0123 456a bdef';

  testWidgets(
    'browser sign-in cancels cleanly and opens chat after installation',
    (t) async {
      final peer = _SignInPeer(PairProfile.empty)..wait = Completer<void>();
      await launch(t, peer);
      await t.tap(find.text('Sign in'));
      await t.pump();
      expect(find.text('Paste offer'), findsNothing);
      await t.tap(find.text('Cancel sign-in'));
      await t.pumpAndSettle();
      expect(peer.calls, ['browser', 'cancel']);
      expect(opened, isNull);
      peer.wait = null;
      await press(t, 'Sign in');
      expect(peer.calls, ['browser', 'cancel', 'browser', 'install', 'open']);
      expect(opened, same(peer.chat));
      expect(clipboardReads, 0);
      expect(clipboard, isNull);
    },
  );

  testWidgets('unfinished sign-in only offers the original installation', (
    t,
  ) async {
    final peer = _SignInPeer(PairProfile.signingIn)..fail = true;
    await launch(t, peer);
    await press(t, 'Continue sign-in');
    expect(find.text('Open chat'), findsNothing);
    expect(find.text('Paste offer'), findsNothing);
    expect(opened, isNull);
    peer.fail = false;
    await press(t, 'Continue sign-in');
    expect(opened, same(peer.chat));
  });

  testWidgets('a second window explains why pairing cannot start', (t) async {
    final peer = await start(t, PairProfile.installed);
    peer.busy = true;
    await press(t, 'Create offer');
    expect(
      find.textContaining('already open in another window'),
      findsOneWidget,
    );
    expect(clipboard, isNull);
    peer.busy = false;
    await press(t, 'Create offer');
    expect(find.textContaining('already open in another window'), findsNothing);
    expect(peer.calls, ['offer', 'offer']);
  });

  testWidgets('plain launch keeps the demo separate from installed chat', (
    t,
  ) async {
    final empty = _Peer(PairProfile.empty);
    final demo = ReferenceCore();
    await launchDefaultNetwork(empty, demo: () async => demo);
    await t.pumpAndSettle();
    await press(t, 'Try the offline demo');
    final app = t.widget<LaliaApp>(find.byType(LaliaApp));
    expect(app.store.core, same(demo));
    expect(app.store.preview, isNull);
    expect(app.onOpenSetup, isNull);
    expect(empty.calls, isEmpty);
    expect(find.textContaining('Offline demo · No network'), findsOneWidget);
    await t.pumpWidget(const SizedBox.shrink());
    await app.store.close();
    await empty.chat.close();

    final installed = _Peer(PairProfile.installed);
    await launchDefaultNetwork(
      installed,
      demo: () async => fail('unexpected demo'),
    );
    await t.pumpAndSettle();
    final chat = t.widget<LaliaApp>(find.byType(LaliaApp));
    expect(chat.store.core, same(installed.chat));
    expect(find.textContaining('Offline demo'), findsNothing);
    await t.pumpWidget(const SizedBox.shrink());
    await chat.store.close();
  });

  testWidgets(
    'the offline demo never opens a peer or reads a pairing message',
    (t) async {
      var demos = 0;
      Future<void> demo() async {
        demos++;
      }

      final peer = await launch(t, _Peer(PairProfile.empty), demo: demo);
      await press(t, 'Try the offline demo');
      expect(demos, 1);
      expect(peer.calls, isEmpty);
      expect(opened, isNull);
      expect(clipboardReads, 0);
      await t.pumpWidget(const SizedBox.shrink());
      await launch(t, _Peer(PairProfile.pending), demo: demo);
      expect(find.text('Try the offline demo'), findsNothing);
      expect(find.text('Resume request'), findsOneWidget);
    },
  );

  testWidgets(
    'choose a local pairing port, review and override before sending',
    (t) async {
      final peer = _ConnectedPeer(PairProfile.empty);
      await launch(t, peer);
      clipboard = _offer;
      await press(t, 'Paste offer');
      final field = find.byType(TextField);
      await t.enterText(field, '[::1]:48101');
      peer.fail = true;
      await press(t, 'Choose a local port');
      expect(find.textContaining('Could not choose'), findsOneWidget);
      expect(find.text('[::1]:48101'), findsOneWidget);
      peer.fail = false;
      await press(t, 'Choose a local port');
      expect(find.text('127.0.0.1:48118'), findsOneWidget);
      expect(peer.calls, isEmpty);
      await t.enterText(field, '127.0.0.1:48119');
      await press(t, 'Create request');
      expect(peer.calls, ['request 127.0.0.1:48119']);
    },
  );

  testWidgets('Lalia relays need no URL and remember the member opt-out', (
    t,
  ) async {
    final peer = _ConnectedPeer(PairProfile.installed);
    await launch(t, peer);
    await press(t, 'Connection settings');
    final choice = find.widgetWithText(
      RadioListTile<ConnectionMode>,
      'Lalia relays',
    );
    expect(t.widget<RadioListTile<ConnectionMode>>(choice).selected, isTrue);
    expect(find.textContaining('relay1.wilk.dev'), findsOneWidget);
    expect(find.textContaining('relay2.wilk.dev'), findsOneWidget);
    expect(find.textContaining('public Iroh relays'), findsOneWidget);
    expect(find.byType(TextField), findsNothing);
    final members = find.byType(CheckboxListTile);
    expect(t.widget<CheckboxListTile>(members).value, isTrue);
    await press(t, 'Connect to other members');
    await press(t, 'Save connection');
    expect(peer.mode, ConnectionMode.lalia);
    expect(peer.members, isFalse);
    expect(peer.url, isNull);

    await press(t, 'Connection settings');
    expect(t.widget<CheckboxListTile>(members).value, isFalse);
    await press(t, 'Direct and relay');
    await t.enterText(find.byType(TextField), 'https://custom.example.org/');
    await press(t, 'Lalia relays');
    expect(find.byType(TextField), findsNothing);
    await press(t, 'Connect to other members');
    await press(t, 'Save connection');
    expect(peer.mode, ConnectionMode.lalia);
    expect(peer.members, isTrue);
    expect(peer.url, isNull);
    expect(peer.calls, ['set connection', 'set connection']);
  });

  testWidgets(
    'an unsaved connection survives switching between wide and narrow setup',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1152, 700));
      addTearDown(() => t.binding.setSurfaceSize(null));
      final peer = _ConnectedPeer(PairProfile.installed);
      await launch(t, peer);
      await press(t, 'Connection settings');
      await press(t, 'Direct and relay');
      const relay = 'https://example.net/';
      await t.enterText(find.byType(TextField), relay);
      await t.binding.setSurfaceSize(const Size(340, 480));
      await t.pumpAndSettle();
      expect(find.text(relay), findsOneWidget);
      await press(t, 'Save connection');
      expect(peer.mode, ConnectionMode.automatic);
      expect(peer.url, relay);
      expect(peer.members, isTrue);
    },
  );

  testWidgets(
    'relay selection is local, explicit and recoverable after a failed save',
    (t) async {
      t.view.devicePixelRatio = 1;
      t.view.physicalSize = const Size(340, 380);
      t.platformDispatcher.textScaleFactorTestValue = 2;
      addTearDown(t.view.reset);
      addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
      final peer = _ConnectedPeer(PairProfile.installed);
      await launch(t, peer);
      await press(t, 'Connection settings');
      expect(find.text('127.0.0.1:4567'), findsOneWidget);
      expect(find.byType(TextField), findsNothing);
      await press(t, 'Relay only');
      expect(find.textContaining('Both devices need'), findsOneWidget);
      for (final invalid in [
        'http://relay.example.org',
        'https://alice@relay.example.org/',
        'https://relay.example.org/?secret',
      ]) {
        await t.enterText(find.byType(TextField), invalid);
        await press(t, 'Save connection');
        expect(find.textContaining('Enter an HTTPS'), findsOneWidget);
      }
      expect(peer.calls, isEmpty);
      const url = 'https://my-relay.example.org/';
      await t.enterText(find.byType(TextField), url);
      const expand = 'Connect to other members on this relay';
      peer.fail = true;
      await press(t, 'Save connection');
      expect(find.textContaining('Could not confirm'), findsOneWidget);
      expect(find.text(url), findsOneWidget);
      peer.fail = false;
      await press(t, 'Save connection');
      expect(peer.mode, ConnectionMode.relayOnly);
      expect(peer.members, isTrue);
      expect(peer.url, url);
      expect(find.textContaining('Connection saved'), findsOneWidget);
      await press(t, 'Connection settings');
      expect(find.text(url), findsOneWidget);
      await press(t, 'Direct and relay');
      expect(
        t.widget<CheckboxListTile>(find.byType(CheckboxListTile)).value,
        isTrue,
      );
      await press(t, expand);
      await t.enterText(find.byType(TextField), 'https://other.example.org/');
      await t.pumpAndSettle();
      expect(
        t.widget<CheckboxListTile>(find.byType(CheckboxListTile)).value,
        isFalse,
      );
      await press(t, 'Back');
      expect(peer.mode, ConnectionMode.relayOnly);
      expect(peer.members, isTrue);
      await press(t, 'Connection settings');
      await press(t, 'Direct only');
      await press(t, 'Save connection');
      expect(peer.mode, ConnectionMode.direct);
      expect(peer.url, isNull);
      expect(peer.members, isFalse);
      expect(clipboardReads, 0);
    },
  );

  testWidgets('relay edits validate locally and preserve the member choice', (
    t,
  ) async {
    const custom = [
      (ConnectionMode.automatic, 'Direct and relay'),
      (ConnectionMode.relayOnly, 'Relay only'),
    ];
    const relays = [(ConnectionMode.lalia, 'Lalia relays'), ...custom];
    const choices = [(ConnectionMode.direct, 'Direct only'), ...relays];
    final field = find.byType(TextField);
    final members = find.byType(CheckboxListTile);
    await checkProperty((tc) async {
      final (initial, _) = tc.draw(sampled(relays));
      final enabled = tc.draw(booleans());
      final full = tc.draw(booleans());
      final peer = _ConnectedPeer(PairProfile.installed)
        ..mode = initial
        ..url = initial == ConnectionMode.lalia ? null : 'https://old.example/'
        // Start opposite the desired choice unless a full list bars opt-in.
        ..members = !enabled || full
        ..full = full;
      final port = tc.draw(integers(min: 1, max: 65535));
      final host = tc.draw(
        sampled(['relay.example.org', '127.0.0.1', '[::1]']),
      );
      final segment = tc.draw(
        oneOf([
          text(minSize: 1, maxSize: 8, minCodepoint: 0x80),
          sampled(['\x00', '\t', '\u202e', '\u2066', '\u2069']),
        ]),
      );
      final url = 'https://$host:$port/${Uri.encodeComponent(segment)}/';
      final invalid = tc.draw(booleans())
          ? 'https://$host:$port/$segment/'
          : tc.draw(
              sampled([
                'http://$host:$port/',
                'https://user@$host:$port/',
                '$url?key=$port',
                '$url#fragment',
                'https://$host:${65535 + port}/',
                'https://$host:0/',
              ]),
            );

      void checkMembers(bool expected) {
        final box = t.widget<CheckboxListTile>(members);
        expect(box.value, expected);
        expect(box.onChanged == null, full && !expected);
      }

      await launch(t, peer);
      await press(t, 'Connection settings');
      await press(t, tc.draw(sampled(custom)).$2);
      checkMembers(peer.members);
      if (peer.members != enabled) {
        await press(t, 'Connect to other members on this relay');
      }
      await t.enterText(field, invalid);
      await press(t, 'Save connection');
      expect(find.textContaining('Enter an HTTPS'), findsOneWidget);
      expect(find.text(invalid), findsOneWidget);
      checkMembers(enabled);

      await t.enterText(field, ' $url ');
      final edits = tc.draw(lists(sampled(choices), maxSize: 4));
      final choice = tc.draw(sampled(choices));
      for (final (mode, label) in [...edits, choice]) {
        await press(t, label);
        if (mode == ConnectionMode.direct) {
          expect(members, findsNothing);
        } else {
          checkMembers(enabled);
        }
      }
      final (mode, label) = choice;
      expect(peer.calls, isEmpty);
      await press(t, 'Save connection');
      expect(peer.calls, ['set connection']);
      expect(peer.mode, mode);
      expect(peer.url, custom.contains(choice) ? url : null);
      expect(peer.members, mode != ConnectionMode.direct && enabled);
      await press(t, 'Connection settings');
      final selected = find.widgetWithText(
        RadioListTile<ConnectionMode>,
        label,
      );
      expect(
        t.widget<RadioListTile<ConnectionMode>>(selected).selected,
        isTrue,
      );
      if (mode == ConnectionMode.direct) {
        expect(members, findsNothing);
        await press(t, 'Lalia relays');
        checkMembers(!full);
      } else {
        checkMembers(enabled);
      }
      expect(clipboardReads, 0);
    }, testCases: 20);
  });

  testWidgets('member opt-out survives reopening and editing the relay', (
    t,
  ) async {
    final peer = _ConnectedPeer(PairProfile.installed);
    await launch(t, peer);
    await press(t, 'Connection settings');
    await press(t, 'Direct and relay');
    await press(t, 'Connect to other members on this relay');
    await t.enterText(find.byType(TextField), 'https://relay.example.org/');
    await press(t, 'Save connection');
    expect(peer.members, isFalse);
    await press(t, 'Connection settings');
    await press(t, 'Direct only');
    await press(t, 'Relay only');
    await t.enterText(find.byType(TextField), 'https://other.example.org/');
    await press(t, 'Save connection');
    expect(peer.mode, ConnectionMode.relayOnly);
    expect(peer.members, isFalse);
  });

  testWidgets('a full contact list explains the saved opt-out on a new relay', (
    t,
  ) async {
    final peer = _ConnectedPeer(PairProfile.installed)
      ..mode = ConnectionMode.direct
      ..members = false
      ..full = true;
    await launch(t, peer);
    await press(t, 'Connection settings');
    expect(find.byType(CheckboxListTile), findsNothing);
    await press(t, 'Lalia relays');
    final defaults = t.widget<CheckboxListTile>(find.byType(CheckboxListTile));
    expect(defaults.value, isFalse);
    expect(defaults.onChanged, isNull);
    await press(t, 'Save connection');
    expect(peer.mode, ConnectionMode.lalia);
    expect(peer.members, isFalse);
    await press(t, 'Connection settings');
    await press(t, 'Direct and relay');
    final box = t.widget<CheckboxListTile>(find.byType(CheckboxListTile));
    expect(box.value, isFalse);
    expect(box.onChanged, isNull);
    expect(
      find.textContaining('will be saved with member connections off'),
      findsOneWidget,
    );
    expect(find.textContaining('Additional links are paused'), findsNothing);
    await t.enterText(find.byType(TextField), 'https://relay.example.org/');
    await press(t, 'Save connection');
    expect(peer.mode, ConnectionMode.automatic);
    expect(peer.members, isFalse);
    peer.full = false;
    await press(t, 'Connection settings');
    final reopened = t.widget<CheckboxListTile>(find.byType(CheckboxListTile));
    expect(reopened.value, isFalse);
    expect(reopened.onChanged, isNotNull);
  });

  testWidgets('a full contact list still allows opting out', (t) async {
    final peer = _ConnectedPeer(PairProfile.installed)
      ..full = true
      ..members = true
      ..mode = ConnectionMode.relayOnly
      ..url = 'https://relay.example.org/';
    await launch(t, peer);
    await press(t, 'Connection settings');
    expect(find.textContaining('Additional links are paused'), findsOneWidget);
    await press(t, 'Connect to other members on this relay');
    expect(
      find.textContaining('will be saved with member connections off'),
      findsOneWidget,
    );
    expect(
      t.widget<CheckboxListTile>(find.byType(CheckboxListTile)).onChanged,
      isNull,
    );
    await press(t, 'Save connection');
    expect(peer.members, isFalse);
  });

  testWidgets('launcher relay stays read-only', (t) async {
    final peer = _ConnectedPeer(PairProfile.installed)
      ..managed = true
      ..mode = ConnectionMode.automatic
      ..url = 'https://relay.example.org/';
    await launch(t, peer);
    await press(t, 'Connection settings');
    expect(find.textContaining('Your launcher sets'), findsOneWidget);
    expect(find.text('Save connection'), findsNothing);
    expect(t.widget<TextField>(find.byType(TextField)).readOnly, isTrue);
    await press(t, 'Back');
    expect(peer.calls, isEmpty);
  });

  testWidgets('a private relay certificate requires a custom relay URL', (
    t,
  ) async {
    final peer = _ConnectedPeer(PairProfile.installed)
      ..customCa = true
      ..mode = ConnectionMode.automatic
      ..url = 'https://relay.example.org/';
    await launch(t, peer);
    await press(t, 'Connection settings');
    await press(t, 'Lalia relays');
    expect(find.byType(TextField), findsOneWidget);
    await press(t, 'Direct only');
    expect(find.byType(TextField), findsOneWidget);
    await press(t, 'Relay only');
    await press(t, 'Save connection');
    expect(peer.mode, ConnectionMode.relayOnly);
  });

  void mockBrowser(WidgetTester t, List<String> opened) {
    t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      const MethodChannel('lalia/launch'),
      (call) async {
        expect(call.method, 'open');
        opened.add(call.arguments);
        return true;
      },
    );
  }

  testWidgets('Devices needs an installed, capable peer and no open offer', (
    t,
  ) async {
    for (final peer in [
      _Peer(PairProfile.installed),
      _DevicesPeer(PairProfile.empty),
      _DevicesPeer(PairProfile.pending),
    ]) {
      await launch(t, peer);
      expect(find.text('Devices'), findsNothing);
      await t.pumpWidget(const SizedBox());
    }
    final peer = _DevicesPeer();
    await launch(t, peer);
    expect(find.text('Devices'), findsOneWidget);
    await press(t, 'Create offer');
    expect(find.text('Devices'), findsNothing);
    expect(peer.calls, ['offer']);
  });

  testWidgets(
    'review identifies this device and cancellation keeps every device',
    (t) async {
      final peer = _DevicesPeer();
      await launch(t, peer);
      await press(t, 'Devices');
      expect(find.text('This device'), findsOneWidget);
      expect(
        t
            .widgetList<SelectableText>(find.byType(SelectableText))
            .map((w) => w.data),
        [
          keptEndpoint,
          '44' * 32,
          lostEndpoint,
          '11' * 32,
          helperEndpoint,
          '33' * 32,
        ],
      );
      expect(find.textContaining('can’t be revoked here'), findsOneWidget);
      expect(find.text('Signup device'), findsOneWidget);
      expect(find.text(displayedFingerprint), findsOneWidget);
      expect(
        find.textContaining('holds the current account root key'),
        findsOneWidget,
      );
      expect(find.text('Revoke device'), findsOneWidget);
      await press(t, 'Revoke device');
      expect(find.text(lostEndpoint), findsOneWidget);
      expect(find.text('11' * 32), findsOneWidget);
      expect(find.text(keptEndpoint), findsNothing);
      expect(find.text(helperEndpoint), findsNothing);
      expect(
        find.textContaining('stop sharing future history'),
        findsOneWidget,
      );
      expect(find.textContaining('keeps existing copies'), findsOneWidget);
      expect(find.textContaining('Unseen posts'), findsOneWidget);
      expect(find.textContaining('pair a new profile'), findsOneWidget);
      await t.sendKeyEvent(LogicalKeyboardKey.enter);
      await t.pumpAndSettle();
      expect(peer.revocations, isEmpty);
      await press(t, 'Cancel');
      await press(t, 'Back to pairing');
      expect(find.text('Devices'), findsOneWidget);
      expect(peer.calls, ['devices']);
      expect(peer.revocations, isEmpty);
    },
  );

  testWidgets('only the confirmed endpoint and review are sent once at 3×', (
    t,
  ) async {
    t.view.devicePixelRatio = 1;
    t.view.physicalSize = const Size(320, 280);
    t.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(t.view.reset);
    addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
    final reviewed = _roster(other: true);
    final peer = _DevicesPeer()..roster = reviewed;
    await launch(t, peer);
    await press(t, 'Devices');
    final revoke = find.text('Revoke device');
    expect(revoke, findsNWidgets(2));
    await Scrollable.ensureVisible(t.element(revoke.last), alignment: 0.5);
    await t.pumpAndSettle();
    await t.tap(revoke.last);
    await t.pumpAndSettle();
    expect(find.text('ab' * 32), findsOneWidget);
    expect(find.text('22' * 32), findsOneWidget);
    expect(find.text(lostEndpoint), findsNothing);
    expect(peer.revocations, isEmpty);
    peer.roster = _roster();
    peer.wait = Completer<void>();
    final confirm = find.text('Confirm revocation');
    await Scrollable.ensureVisible(t.element(confirm), alignment: 0.5);
    await t.pumpAndSettle();
    await t.tap(confirm);
    await t.pump();
    expect(confirm, findsNothing);
    expect(revoke, findsNothing);
    expect(find.text('Device revoked'), findsNothing);
    peer.wait!.complete();
    await t.pumpAndSettle();
    expect(peer.revocations, [(reviewed, 'ab' * 32)]);
    expect(find.text('Device revoked'), findsOneWidget);
    expect(find.text('ab' * 32), findsOneWidget);
    expect(find.textContaining('Open chat to sync'), findsOneWidget);
    expect(find.textContaining('Check recovery code'), findsOneWidget);
    expect(opened, isNull);
    await press(t, 'Open chat');
    expect(opened, same(peer.chat));
    expect(peer.calls, ['devices', 'open']);
  });

  testWidgets('a stale review is refused before signing and requires refresh', (
    t,
  ) async {
    final peer = _DevicesPeer()..stale = true;
    await launch(t, peer);
    await press(t, 'Devices');
    await press(t, 'Revoke device');
    await press(t, 'Confirm revocation');
    expect(find.textContaining('Device list changed'), findsOneWidget);
    expect(find.textContaining('may already be saved'), findsNothing);
    expect(find.text('Revoke device'), findsNothing);
    expect(find.text('Confirm revocation'), findsNothing);
    peer.roster = _roster(other: true);
    await press(t, 'Refresh devices');
    expect(find.textContaining('Device list changed'), findsNothing);
    expect(find.text('Revoke device'), findsNWidgets(2));
    expect(peer.revocations, hasLength(1));
  });

  testWidgets('lost revocation output requires a fresh review, never a retry', (
    t,
  ) async {
    final peer = _DevicesPeer();
    final reviewed = peer.roster;
    await launch(t, peer);
    await press(t, 'Devices');
    await press(t, 'Revoke device');
    peer.fail = true;
    await press(t, 'Confirm revocation');
    expect(find.textContaining('Revocation not confirmed'), findsOneWidget);
    expect(find.textContaining('may already be saved'), findsOneWidget);
    expect(find.text('Device revoked'), findsNothing);
    expect(find.text('Confirm revocation'), findsNothing);
    expect(find.text('Revoke device'), findsNothing);
    expect(peer.calls, ['devices']);
    await press(t, 'Refresh devices');
    expect(
      find.textContaining('Could not read active devices'),
      findsOneWidget,
    );
    expect(find.text('Revocation not confirmed'), findsOneWidget);
    expect(find.text(lostEndpoint), findsOneWidget);
    expect(find.text('Revoke device'), findsNothing);
    peer.fail = false;
    peer.roster = _roster(lost: false, other: true);
    await press(t, 'Refresh devices');
    expect(find.text('Revocation not confirmed'), findsNothing);
    expect(find.text(lostEndpoint), findsNothing);
    await press(t, 'Revoke device');
    expect(find.text('ab' * 32), findsOneWidget);
    expect(peer.revocations, [(reviewed, lostEndpoint)]);
    await press(t, 'Confirm revocation');
    expect(peer.revocations, [
      (reviewed, lostEndpoint),
      (peer.roster, 'ab' * 32),
    ]);
    expect(peer.calls, ['devices', 'devices', 'devices']);
  });

  testWidgets('a paired device can compare IDs but cannot revoke', (t) async {
    final peer = _DevicesPeer()..roster = _roster(root: false);
    await launch(t, peer);
    await press(t, 'Devices');
    expect(find.textContaining('account root key'), findsOneWidget);
    expect(find.text(lostEndpoint), findsOneWidget);
    expect(find.text('11' * 32), findsOneWidget);
    expect(find.text('Revoke device'), findsNothing);
    expect(find.text('Confirm revocation'), findsNothing);
    await press(t, 'Back to pairing');
    expect(peer.revocations, isEmpty);
  });

  testWidgets(
    'catch-up copies only the IDs and merges the confirmed clipboard snapshot',
    (t) async {
      final peer = await start(t, PairProfile.installed);
      final pages = <String>[];
      mockBrowser(t, pages);
      peer.recoveryPage = Uri.parse(_page);
      peer.saved = _localAlert('pending');
      await press(t, 'Replacement alerts');
      await press(t, 'Catch up directory');
      expect(clipboard, isNull);
      expect(clipboardReads, 0);
      expect(find.textContaining(helperEndpoint), findsOneWidget);
      expect(find.textContaining(keptEndpoint), findsOneWidget);
      await press(t, 'Open in browser');
      expect(pages, [_page]);
      await press(t, 'Copy scope');
      expect(jsonDecode(clipboard!), {
        'network': helperEndpoint,
        'account': keptEndpoint,
      });
      for (final bad in [
        clipboard,
        _pending,
        '{"pin":{},"directory":{},"code":1}',
      ]) {
        clipboard = bad;
        await press(t, 'Paste directory');
        expect(find.text('Merge directory'), findsNothing);
      }
      clipboard = _directory;
      await press(t, 'Paste directory');
      expect(find.textContaining('revoke this device'), findsOneWidget);
      await press(t, 'Back to alerts');
      expect(peer.calls, ['scope']);
      expect(find.textContaining('pending · Attempt 7'), findsOneWidget);

      clipboard = _pending;
      peer.verified = peer.saved;
      await press(t, 'Paste status');
      expect(find.text('Prepare final approval'), findsOneWidget);
      await press(t, 'Catch up directory');
      clipboard = _directory;
      await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await t.sendKeyEvent(LogicalKeyboardKey.keyV);
      await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await t.pumpAndSettle();
      expect(peer.calls, ['scope', 'record $_pending', 'scope']);
      clipboard = 'changed';
      peer.wait = Completer<void>();
      final merge = find.text('Merge directory');
      await t.ensureVisible(merge);
      await t.tap(merge);
      await t.pump();
      await t.tap(merge);
      peer.saved = _localAlert('finalized');
      peer.wait!.complete();
      await t.pumpAndSettle();
      expect(peer.calls, [
        'scope',
        'record $_pending',
        'scope',
        'merge $_directory',
      ]);
      expect(find.textContaining('finalized · Attempt 7'), findsOneWidget);
      expect(find.text('Prepare final approval'), findsNothing);
      expect(find.text('Install replacement'), findsNothing);
      expect(find.text('Use saved status'), findsOneWidget);
      expect(clipboard, 'changed');
      expect(opened, isNull);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('distinguish a rejected merge from loss of access after merge', (
    t,
  ) async {
    final peer = await start(t, PairProfile.installed);
    peer.saved = _localAlert('pending');
    await press(t, 'Replacement alerts');
    expect(find.text('Catch up directory'), findsNothing);
    await press(t, 'Back to pairing');
    peer.recoveryPage = Uri.parse(_page);
    await press(t, 'Replacement alerts');
    peer.fail = true;
    await press(t, 'Catch up directory');
    expect(clipboard, isNull);
    expect(find.text('Copy scope'), findsNothing);
    peer.fail = false;
    await press(t, 'Catch up directory');
    clipboard = _directory;
    await press(t, 'Paste directory');
    peer.fail = true;
    await press(t, 'Merge directory');
    expect(find.textContaining('merge not confirmed'), findsOneWidget);
    peer.fail = false;
    peer.alertUnavailable = true;
    await press(t, 'Merge directory');
    expect(find.textContaining('may have been revoked'), findsOneWidget);
    expect(find.textContaining('pending · Attempt 7'), findsNothing);
    expect(find.textContaining('No verified alert'), findsNothing);
    expect(find.text('Copy device cancellation'), findsNothing);
    expect(find.text('Replace a lost code'), findsNothing);
    await press(t, 'Back to pairing');
    await press(t, 'Open chat');
    expect(opened, same(peer.chat));
  });

  testWidgets(
    'replace a lost code on this device using only verified, complete statuses',
    (t) async {
      await t.binding.setSurfaceSize(const Size(340, 480));
      addTearDown(() => t.binding.setSurfaceSize(null));
      final peer = await start(t, PairProfile.installed);
      final pages = <String>[];
      mockBrowser(t, pages);
      peer.recoveryPage = Uri.parse(_page);
      await press(t, 'Replacement alerts');
      await press(t, 'Replace a lost code');
      expect(find.textContaining('14 days'), findsOneWidget);
      expect(find.textContaining('network membership'), findsOneWidget);
      await press(t, 'Generate replacement code');
      final shown = find.text(_recovery.replaceAll('-', ' '));
      expect(shown, findsOneWidget);
      await press(t, 'Hide and retype');
      expect(shown, findsNothing);
      final field = find.byType(TextField);
      final input = t.widget<TextField>(field);
      expect(input.obscureText, isTrue);
      expect(input.enableInteractiveSelection, isFalse);
      await t.enterText(field, _old);
      await press(t, 'Prepare request');
      expect(input.controller!.text, isEmpty);
      expect(peer.calls, ['plan', 'generate']);
      await t.enterText(field, _recovery.replaceAll('-', ' '));
      await press(t, 'Prepare request');
      expect(clipboard, isNull);
      expect(field, findsNothing);
      for (final id in [helperEndpoint, keptEndpoint, lostEndpoint]) {
        expect(find.textContaining(id), findsOneWidget);
      }
      await press(t, 'Open in browser');
      await press(t, 'Copy replacement request');
      expect(clipboard, _begin);
      expect(find.text('Prepare final approval'), findsNothing);

      peer.verified = _localAlert('pending');
      clipboard = _pending;
      await press(t, 'Paste status');
      expect(
        find.textContaining('does not change automatically'),
        findsOneWidget,
      );
      expect(find.textContaining('cancellation now'), findsNothing);
      expect(find.text('Install replacement'), findsNothing);
      clipboard = '{"private":"clipboard changed"}';
      await press(t, 'Prepare final approval');
      expect(t.widget<TextField>(field).obscureText, isTrue);
      await t.enterText(field, _recovery);
      await press(t, 'Sign final approval');
      expect(find.textContaining('another fresh Discord'), findsOneWidget);
      await press(t, 'Open in browser');
      await press(t, 'Copy final approval');
      expect(clipboard, _final);
      expect(pages, [_page, _page]);
      expect(find.text('Install replacement'), findsNothing);

      peer.verified = _localAlert('finalized');
      clipboard = _finalized;
      await press(t, 'Paste status');
      expect(find.text('Copy device cancellation'), findsNothing);
      expect(find.text('Prepare final approval'), findsNothing);
      clipboard = 'unrelated';
      await press(t, 'Install replacement');
      expect(t.widget<TextField>(field).obscureText, isTrue);
      await t.enterText(field, _recovery);
      await t.testTextInput.receiveAction(TextInputAction.done);
      await t.pumpAndSettle();
      expect(peer.calls.last, 'record $_finalized');
      peer.fail = true;
      await press(t, 'Confirm installation');
      expect(find.textContaining('Installation not confirmed'), findsOneWidget);
      expect(t.widget<TextField>(field).controller!.text, isEmpty);
      peer.fail = false;
      await t.enterText(field, _recovery);
      await press(t, 'Confirm installation');
      expect(find.textContaining('Replacement installed'), findsOneWidget);
      expect(clipboard, 'unrelated');
      expect(clipboardReads, 2);
      expect(peer.calls, [
        'plan',
        'generate',
        'begin 7',
        'record $_pending',
        'approval 7',
        'record $_finalized',
        'install',
        'install',
      ]);
      expect(opened, isNull);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('lost begin output resumes with the same paper code at 3×', (
    t,
  ) async {
    t.view.devicePixelRatio = 1;
    t.view.physicalSize = const Size(320, 480);
    t.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(t.view.reset);
    addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
    final peer = await start(t, PairProfile.installed);
    peer.recoveryPage = Uri.parse(_page);
    peer.days = 7;
    await press(t, 'Replacement alerts');
    await press(t, 'Replace a lost code');
    expect(find.textContaining('7 days'), findsOneWidget);
    await press(t, 'Generate replacement code');
    await press(t, 'Hide and retype');
    final field = find.byType(TextField);
    await t.enterText(field, _recovery);
    peer.fail = true;
    await press(t, 'Prepare request');
    expect(t.widget<TextField>(field).controller!.text, isEmpty);
    expect(clipboard, isNull);
    peer.fail = false;
    await press(t, 'Back to alerts');
    await press(t, 'Replace a lost code');
    expect(find.text('Generate replacement code'), findsNothing);
    await press(t, 'Use saved paper code');
    await t.enterText(field, _recovery);
    await press(t, 'Prepare request');
    await press(t, 'Copy replacement request');
    expect(clipboard, _begin);
    expect(peer.calls, ['plan', 'generate', 'begin 7', 'plan', 'begin 7']);
  });

  testWidgets(
    'resume signed approvals on restart without using the clipboard',
    (t) async {
      final peer = await start(t, PairProfile.installed);
      peer.recoveryPage = Uri.parse(_page);
      clipboard = 'unrelated';
      for (final phase in ['pending', 'finalized']) {
        peer.saved = peer.verified = _localAlert(phase);
        await press(t, 'Replacement alerts');
        await press(t, 'Use saved status');
        expect(
          find.text(
            phase == 'pending'
                ? 'Prepare final approval'
                : 'Install replacement',
          ),
          findsOneWidget,
        );
        await press(t, 'Back to pairing');
      }
      expect(clipboard, 'unrelated');
      expect(peer.calls, ['record $_pending', 'record $_finalized']);
    },
  );

  testWidgets(
    'restore a finalized status after restart with the original request',
    (t) async {
      final peer = await start(t, PairProfile.installed);
      peer.recoveryPage = Uri.parse(_page);
      peer.saved = _localAlert('finalized');
      await press(t, 'Replacement alerts');
      await press(t, 'Prepare request again');
      expect(find.text('Generate replacement code'), findsNothing);
      expect(find.textContaining('Could not plan'), findsOneWidget);
      peer.prepared = true;
      await press(t, 'Prepare request again');
      await press(t, 'Use saved paper code');
      await t.enterText(find.byType(TextField), _recovery);
      await press(t, 'Prepare request');
      await press(t, 'Copy replacement request');
      expect(clipboard, _begin);
      clipboard = _finalized;
      peer.verified = _localAlert('finalized');
      await press(t, 'Paste status');
      expect(find.text('Install replacement'), findsOneWidget);
      expect(find.text('Prepare final approval'), findsNothing);
      expect(peer.calls, ['plan', 'plan', 'begin 7', 'record $_finalized']);
    },
  );

  testWidgets(
    'saved rows, failed reads and other devices cannot authorize a replacement',
    (t) async {
      final peer = await start(t, PairProfile.installed);
      peer.recoveryPage = Uri.parse(_page);
      for (final phase in ['pending', 'finalized']) {
        peer.saved = _localAlert(phase);
        await press(t, 'Replacement alerts');
        expect(find.text('Prepare final approval'), findsNothing);
        expect(find.text('Install replacement'), findsNothing);
        expect(find.text('Replace a lost code'), findsNothing);
        clipboard = _pending;
        peer.verified = _localAlert('pending');
        await press(t, 'Paste status');
        expect(find.text('Prepare final approval'), findsOneWidget);
        peer.fail = true;
        clipboard = _finalized;
        await press(t, 'Paste status');
        expect(find.text('Prepare final approval'), findsNothing);
        expect(find.text('Install replacement'), findsNothing);
        peer.fail = false;
        peer.verified = ReplacementAlert.fromJson(replacementAlertRow(phase));
        await press(t, 'Paste status');
        expect(find.text('Prepare final approval'), findsNothing);
        expect(find.text('Install replacement'), findsNothing);
        expect(find.text('Replace a lost code'), findsNothing);
        await press(t, 'Back to pairing');
      }
      expect(peer.calls.every((call) => call.startsWith('record ')), isTrue);
    },
  );

  testWidgets('returning from chat opens alerts and reads the saved status', (
    t,
  ) async {
    final peer = _Peer(PairProfile.installed)
      ..saved = ReplacementAlert.fromJson(replacementAlertRow('pending'));
    addTearDown(peer.chat.close);
    await t.pumpWidget(
      MaterialApp(
        home: NetworkPairingScreen(
          pairing: peer,
          onReady: (_) {},
          showAlerts: true,
        ),
      ),
    );
    await t.pumpAndSettle();
    expect(find.textContaining('pending · Attempt 7'), findsOneWidget);
    expect(find.text('Use old recovery code'), findsOneWidget);
    await press(t, 'Back to pairing');
    expect(find.text('Open chat'), findsOneWidget);
  });

  testWidgets('only installed profiles offer backup and helper tools', (
    t,
  ) async {
    for (final profile in [PairProfile.empty, PairProfile.pending]) {
      await start(t, profile);
      expect(find.text('Replacement alerts'), findsNothing);
      expect(find.text('Check recovery code'), findsNothing);
      expect(find.text('Help recover an account'), findsNothing);
      expect(
        find.text('Replace a lost device'),
        profile == PairProfile.empty ? findsOneWidget : findsNothing,
      );
      await t.pumpWidget(const SizedBox());
    }
    await start(t, PairProfile.installed);
    await press(t, 'Check recovery code');
    expect(find.textContaining('lost device'), findsOneWidget);
    await press(t, 'Back to pairing');
    await press(t, 'Create offer');
    expect(find.text('Replacement alerts'), findsNothing);
    expect(find.text('Check recovery code'), findsNothing);
    expect(find.text('Help recover an account'), findsNothing);
  });

  testWidgets(
    'only a verified service update confirms cancellation',
    (t) async {
      final peer = await start(t, PairProfile.installed);
      peer.recoveryPage = Uri.parse(_page);
      final pages = <String>[];
      mockBrowser(t, pages);
      await press(t, 'Replacement alerts');
      expect(find.textContaining('No verified alert'), findsOneWidget);
      expect(find.text('Use old recovery code'), findsNothing);
      clipboard = '{"phase":"cancelled"}';
      peer.verified = ReplacementAlert.fromJson(replacementAlertRow('pending'));
      await press(t, 'Paste status');
      expect(peer.calls, ['record $clipboard']);
      expect(find.textContaining('unknown device'), findsOneWidget);
      expect(find.textContaining(lostEndpoint), findsOneWidget);
      expect(find.textContaining('2027-01-15'), findsOneWidget);
      expect(find.textContaining('2027-01-01'), findsOneWidget);
      expect(find.textContaining('pending · Attempt 7'), findsOneWidget);
      await press(t, 'Copy device cancellation');
      expect(clipboard, '{"discord":true}');
      expect(find.textContaining('Sign in again'), findsOneWidget);
      await press(t, 'Open in browser');
      expect(pages, [_page]);
      expect(clipboard, '{"discord":true}');
      expect(find.textContaining('pending · Attempt 7'), findsOneWidget);
      expect(find.textContaining('cancelled'), findsNothing);
      clipboard = '{"stale":true}';
      peer.fail = true;
      await press(t, 'Paste status');
      expect(find.textContaining('Could not verify'), findsOneWidget);
      expect(find.textContaining('pending · Attempt 7'), findsOneWidget);
      peer.fail = false;
      peer.verified = ReplacementAlert.fromJson(
        replacementAlertRow('cancelled'),
      );
      clipboard = '{"signed":"updated"}';
      await press(t, 'Paste status');
      expect(find.textContaining('cancelled · Attempt 7'), findsOneWidget);
      expect(find.text('Copy device cancellation'), findsNothing);
      expect(find.text('Use old recovery code'), findsNothing);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'old code signs a request locally and is cleared even on failure',
    (t) async {
      final peer = await start(t, PairProfile.installed);
      peer.saved = ReplacementAlert.fromJson({
        ...replacementAlertRow('pending'),
        'known_initiator': true,
        'this_device': true,
      });
      await press(t, 'Replacement alerts');
      expect(find.textContaining('This device started'), findsOneWidget);
      await press(t, 'Use old recovery code');
      expect(find.text('Send cancellation request'), findsNothing);
      final field = find.byType(TextField);
      final input = t.widget<TextField>(field);
      expect(input.obscureText, isTrue);
      expect(input.enableInteractiveSelection, isFalse);
      await t.enterText(field, '1234');
      await press(t, 'Copy cancellation request');
      expect(peer.calls, isEmpty);
      await t.enterText(field, _recovery);
      await press(t, 'Copy cancellation request');
      expect(input.controller!.text, isEmpty);
      expect(clipboard, isNull);
      await t.enterText(field, _old.replaceAll('-', ' '));
      await press(t, 'Copy cancellation request');
      expect(peer.calls, ['stop', 'stop']);
      expect(clipboard, '{"signed":true}');
      expect(clipboardReads, 0);
      expect(find.textContaining('without Discord'), findsOneWidget);
      expect(find.textContaining('never copied'), findsOneWidget);
      expect(find.textContaining('pending · Attempt 7'), findsOneWidget);
      await press(t, 'Back');
      await press(t, 'Use old recovery code');
      expect(t.widget<TextField>(field).controller!.text, isEmpty);
    },
  );

  testWidgets(
    'direct cancellation is explicit and waits for a verified reply',
    (t) async {
      final peer = await start(t, PairProfile.installed);
      peer.canSendStop = true;
      peer.saved = ReplacementAlert.fromJson(replacementAlertRow('pending'));
      clipboard = 'untouched';
      await press(t, 'Replacement alerts');
      const send = 'Send cancellation request';
      expect(find.text(send), findsNothing);
      await press(t, 'Use old recovery code');
      expect(find.text('Copy cancellation request'), findsOneWidget);
      final field = find.byType(TextField);
      await t.enterText(field, '1234');
      await press(t, send);
      expect(t.widget<TextField>(field).controller!.text, isEmpty);
      await t.enterText(field, _old);
      await t.testTextInput.receiveAction(TextInputAction.done);
      await t.pumpAndSettle();
      expect(peer.calls, isEmpty);
      peer.fail = true;
      await press(t, send);
      expect(find.textContaining('Cancellation not confirmed'), findsOneWidget);
      expect(find.textContaining('Open chat to refresh'), findsOneWidget);
      expect(t.widget<TextField>(field).controller!.text, isEmpty);
      await press(t, 'Back');
      expect(find.textContaining('pending · Attempt 7'), findsOneWidget);
      await press(t, 'Use old recovery code');
      peer.fail = false;
      peer.wait = Completer<void>();
      peer.verified = ReplacementAlert.fromJson(
        replacementAlertRow('cancelled'),
      );
      await t.enterText(field, _old.replaceAll('-', ' '));
      await t.pumpAndSettle();
      await t.ensureVisible(find.text(send));
      await t.tap(find.text(send));
      await t.pump();
      expect(t.widget<TextField>(field).controller!.text, isEmpty);
      expect(find.textContaining('cancelled'), findsNothing);
      await t.tap(find.text(send));
      peer.wait!.complete();
      await t.pumpAndSettle();
      expect(peer.calls, ['send stop', 'send stop']);
      expect(find.textContaining('cancelled · Attempt 7'), findsOneWidget);
      expect(find.text('Use old recovery code'), findsNothing);
      expect(clipboard, 'untouched');
      expect(clipboardReads, 0);
    },
  );

  testWidgets('unreadable and terminal alerts never offer a stop request', (
    t,
  ) async {
    final peer = await start(t, PairProfile.installed);
    peer.fail = true;
    await press(t, 'Replacement alerts');
    expect(find.textContaining('alert unavailable'), findsOneWidget);
    expect(find.textContaining('No verified alert'), findsNothing);
    peer.fail = false;
    for (final phase in ['superseded', 'finalized']) {
      peer.saved = ReplacementAlert.fromJson(replacementAlertRow(phase));
      await press(t, 'Back to pairing');
      await press(t, 'Replacement alerts');
      expect(find.textContaining('status: $phase'), findsOneWidget);
      expect(find.text('Paste status'), findsOneWidget);
      expect(find.text('Copy device cancellation'), findsNothing);
      expect(find.text('Use old recovery code'), findsNothing);
    }
  });

  testWidgets('helper selects a namesake by fingerprint and checks the offer', (
    t,
  ) async {
    final peer = await start(t, PairProfile.installed);
    await press(t, 'Help recover an account');
    await press(t, 'Choose a member');
    for (final (id, name) in [
      (fingerprint, 'Your label: \u2068Sam from work\u2069'),
      (_Peer.otherPrint, 'Self-set name: \u2068Sam\u2069'),
    ]) {
      final row = find.ancestor(
        of: find.text(id),
        matching: find.byType(OutlinedButton),
      );
      expect(
        find.descendant(of: row, matching: find.text(name)),
        findsOneWidget,
      );
    }
    expect(peer.calls, ['accounts']);
    await press(t, _Peer.otherPrint);
    expect(peer.offerTarget, 'revision:${'66' * 32}');
    expect(find.text('Copy recovery offer'), findsNothing);
    expect(find.textContaining('Could not verify an offer'), findsOneWidget);
    await press(t, fingerprint);
    expect(peer.offerTarget, 'revision:${'55' * 32}');
    expect(find.textContaining('Sam'), findsNothing);
    expect(find.text('Public account fingerprint'), findsOneWidget);
    expect(
      find.textContaining('Never share your recovery code.'),
      findsOneWidget,
    );
    expect(
      t.widget<Text>(find.text(displayedFingerprint)).semanticsLabel,
      'L, 2 3 4 5, 6 7 8 9, a b c d, e 0 1 2, 3 4 5 6, 7 8 9 a',
    );
    await press(t, 'Copy recovery offer');
    expect(clipboard, _offer);
  });

  testWidgets('helper exchanges only signed messages and confirms acceptance', (
    t,
  ) async {
    final peer = await start(t, PairProfile.installed);
    await press(t, 'Help recover an account');
    await t.enterText(find.byType(TextField), 'abcd');
    await press(t, 'Create recovery offer');
    expect(peer.calls, isEmpty);
    await t.enterText(find.byType(TextField), lostEndpoint);
    await press(t, 'Create recovery offer');
    expect(peer.calls, ['offer recovery', 'review']);
    expect(peer.offerTarget, lostEndpoint);
    expect(find.textContaining(reviewedTip), findsOneWidget);
    expect(find.text(comparison), findsOneWidget);
    await press(t, 'Copy recovery offer');
    expect(clipboard, _offer);
    clipboard = _reply;
    await press(t, 'Paste recovery reply');
    expect(peer.calls, isNot(contains('accept')));
    expect(find.text(replyComparison), findsOneWidget);
    expect(find.text('ff' * 32), findsOneWidget);
    clipboard = null;
    peer.fail = true;
    await press(t, 'Accept recovery');
    expect(find.text('Recovery accepted'), findsNothing);
    await press(t, 'Back');
    await press(t, 'Back to pairing');
    await press(t, 'Help recover an account');
    clipboard = _reply;
    await press(t, 'Paste recovery reply');
    peer.fail = false;
    await press(t, 'Accept recovery');
    expect(peer.calls, [
      'offer recovery',
      'review',
      'review reply',
      'accept',
      'review reply',
      'accept',
    ]);
    await press(t, 'Open chat');
    expect(opened, same(peer.chat));
  });

  testWidgets(
    'helper refuses replies for a different offer or malformed review',
    (t) async {
      final peer = await start(t, PairProfile.installed);
      await press(t, 'Help recover an account');
      await press(t, 'Choose a member');
      await press(t, fingerprint);
      clipboard = _reply;
      for (final change in [
        {'account': '66' * 32},
        {'account_fingerprint': _Peer.otherPrint},
        {'helper': lostEndpoint},
        {'comparison': 'abcd'},
        {'address': 'localhost:443'},
        {'endpoint': helperEndpoint},
      ]) {
        peer.replyFields = change;
        await press(t, 'Paste recovery reply');
        expect(find.text('Accept recovery'), findsNothing);
        expect(
          find.textContaining('Could not verify this reply'),
          findsOneWidget,
        );
      }
      expect(peer.calls, isNot(contains('accept')));
    },
  );

  testWidgets(
    'resume a verified reply without entering a code or repeating the reset',
    (t) async {
      final peer = await start(t, PairProfile.installed);
      peer.fail = true;
      await press(t, 'Resume recovery reply');
      expect(find.text('Copy recovery reply'), findsNothing);
      peer.fail = false;
      await press(t, 'Resume recovery reply');
      expect(find.text(replyComparison), findsOneWidget);
      expect(find.text(displayedFingerprint), findsOneWidget);
      expect(find.text(helperEndpoint), findsOneWidget);
      expect(find.text('[::1]:4455'), findsOneWidget);
      expect(clipboardReads, 0);
      await press(t, 'Copy recovery reply');
      expect(clipboard, _reply);
      expect(peer.calls, ['resume reply', 'resume reply']);
      expect(peer.recovered, isEmpty);
      await press(t, 'Back to pairing');
      expect(find.text('Copy recovery reply'), findsNothing);
    },
  );

  testWidgets(
    'replacement checks the offer, masks both codes and retires all by default',
    (t) async {
      final peer = await start(t, PairProfile.empty);
      await press(t, 'Replace a lost device');
      expect(find.textContaining('at sign-up'), findsOneWidget);
      clipboard = _offer;
      peer.fail = true;
      await press(t, 'Paste recovery offer');
      expect(find.text('I verified these details'), findsNothing);
      peer.fail = false;
      await press(t, 'Paste recovery offer');
      expect(find.text(comparison), findsOneWidget);
      expect(find.text(displayedFingerprint), findsOneWidget);
      expect(find.textContaining('with your offline copy'), findsOneWidget);
      for (final value in ['11', '22', '33', '44', '55', 'dd', 'ee']) {
        expect(find.textContaining(value * 32), findsOneWidget);
      }
      clipboard = 'unrelated';
      await press(t, 'I verified these details');
      expect(find.byType(CheckboxListTile), findsNWidgets(2));
      expect(find.textContaining(revokedEndpoint), findsOneWidget);
      await press(t, keptEndpoint);
      await press(t, 'Back');
      await press(t, 'Back');
      clipboard = _offer;
      await press(t, 'Paste recovery offer');
      clipboard = 'unrelated';
      await press(t, 'I verified these details');
      await press(t, 'Retire all old devices');
      await press(t, 'Generate new code');
      expect(peer.calls, isNot(contains('generate')));
      final fields = find.byType(TextField);
      await t.enterText(fields, '[::1]:4455');
      peer.fail = true;
      await press(t, 'Generate new code');
      expect(find.text('Hide and retype'), findsNothing);
      peer.fail = false;
      await press(t, 'Generate new code');
      final shown = find.text(_recovery.replaceAll('-', ' '));
      expect(shown, findsOneWidget);
      await press(t, 'Hide and retype');
      expect(shown, findsNothing);
      expect(fields, findsNWidgets(2));
      for (final field in t.widgetList<TextField>(fields)) {
        expect(field.obscureText, isTrue);
        expect(field.enableInteractiveSelection, isFalse);
        expect(field.enableIMEPersonalizedLearning, isFalse);
      }
      await t.enterText(
        fields.first,
        _recovery.toLowerCase().replaceAll('-', ''),
      );
      await t.enterText(fields.last, _recovery);
      await press(t, 'Recover account');
      expect(find.textContaining('must be different'), findsOneWidget);
      await t.enterText(fields.first, _old);
      await t.enterText(fields.last, _old);
      await press(t, 'Recover account');
      expect(peer.recovered, isEmpty);
      expect(find.textContaining('does not match'), findsOneWidget);
      await t.enterText(fields.last, _recovery);
      peer.fail = true;
      await press(t, 'Recover account');
      expect(find.textContaining('Resume recovery reply'), findsOneWidget);
      expect(find.text('Copy recovery reply'), findsNothing);
      for (final field in t.widgetList<TextField>(fields)) {
        expect(field.controller!.text, isEmpty);
      }
      peer.fail = false;
      await t.enterText(fields.first, _old);
      await t.enterText(
        fields.last,
        _recovery.toLowerCase().replaceAll('-', ' '),
      );
      await t.pumpAndSettle();
      final recover = find.text('Recover account');
      await t.ensureVisible(recover);
      peer.wait = Completer<void>();
      await t.tap(recover);
      await t.pump();
      await t.tap(recover);
      await t.tap(find.text('Cancel'));
      peer.wait!.complete();
      await t.pumpAndSettle();
      expect(peer.recovered, [isEmpty, isEmpty]);
      expect(clipboardReads, 3);
      expect(clipboard, 'unrelated');
      expect(fields, findsNothing);
      expect(find.text(replyComparison), findsOneWidget);
      await press(t, 'Copy recovery reply');
      expect(clipboard, _reply);
      await press(t, 'Open chat');
      expect(opened, same(peer.chat));
    },
  );

  testWidgets(
    'same-account helper needs an explicit selection at triple text size',
    (t) async {
      t.view.devicePixelRatio = 1;
      t.view.physicalSize = const Size(320, 280);
      t.platformDispatcher.textScaleFactorTestValue = 3;
      addTearDown(t.view.reset);
      addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
      final peer = await start(t, PairProfile.empty);
      peer.ownHelper = true;
      await press(t, 'Replace a lost device');
      clipboard = _offer;
      await press(t, 'Paste recovery offer');
      await press(t, 'I verified these details');
      await press(t, 'Retire all old devices');
      expect(find.text('Keep helper'), findsOneWidget);
      await press(t, 'Keep helper');
      await press(t, 'Keep selected devices');
      await t.enterText(find.byType(TextField), '[::1]:4455');
      await press(t, 'Generate new code');
      await press(t, 'Discard code');
      await press(t, 'Keep selected devices');
      await press(t, 'Generate new code');
      await press(t, 'Hide and retype');
      await t.enterText(find.byType(TextField).first, _old);
      await t.enterText(find.byType(TextField).last, _recovery);
      await press(t, 'Recover account');
      expect(peer.recovered, [
        {keptEndpoint},
      ]);
      await press(t, 'Copy recovery reply');
      expect(clipboard, _reply);
    },
  );

  testWidgets(
    'installed profiles privately check a saved code without enrollment',
    (t) async {
      final peer = await start(t, PairProfile.installed);
      final field = find.byType(TextField);
      await press(t, 'Check recovery code');
      expect(find.text('Generate code'), findsNothing);
      clipboard = _recovery;
      final input = t.widget<TextField>(field);
      expect(input.obscureText, isTrue);
      expect(input.enableInteractiveSelection, isFalse);
      await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await t.sendKeyEvent(LogicalKeyboardKey.keyV);
      await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await t.pumpAndSettle();
      expect(input.controller!.text, isEmpty);
      expect(clipboardReads, 0);
      for (final wrong in [
        _recovery.substring(1),
        _recovery.replaceFirst('000G-', '000-G'),
      ]) {
        await t.enterText(field, wrong);
        await press(t, 'Check code');
        expect(input.controller!.text, isEmpty);
      }
      expect(peer.calls, isEmpty);
      clipboard = null;
      await t.enterText(field, _old);
      await press(t, 'Check code');
      expect(peer.calls, ['check']);
      expect(find.textContaining('Could not verify'), findsOneWidget);
      await t.enterText(field, '1234');
      await press(t, 'Back to pairing');
      await press(t, 'Check recovery code');
      expect(t.widget<TextField>(field).controller!.text, isEmpty);
      await t.enterText(field, _recovery.replaceAll('-', ''));
      await t.testTextInput.receiveAction(TextInputAction.done);
      await t.pumpAndSettle();
      expect(find.text('Backup keys verified'), findsOneWidget);
      expect(peer.calls, ['check', 'check']);
      expect(clipboard, isNull);
      expect(clipboardReads, 0);
    },
  );

  testWidgets('unlock saves keys only by explicit choice and clears the code', (
    t,
  ) async {
    final peer = await start(t, PairProfile.installed);
    await press(t, 'Unlock earlier messages');
    final field = find.byType(TextField);
    final input = t.widget<TextField>(field);
    expect(input.obscureText, isTrue);
    expect(input.enableInteractiveSelection, isFalse);
    await t.enterText(field, _old);
    await press(t, 'Unlock');
    expect(input.controller!.text, isEmpty);
    expect(find.textContaining('Could not unlock'), findsOneWidget);
    expect(find.textContaining('private error'), findsNothing);
    await t.enterText(field, _recovery);
    await press(t, 'Unlock');
    expect(find.text('History keys saved'), findsOneWidget);
    expect(peer.calls, ['unlock', 'unlock']);
    expect(clipboardReads, 0);
  });

  testWidgets('recovery fits narrow, short windows at triple text size', (
    t,
  ) async {
    t.view.devicePixelRatio = 1;
    t.view.physicalSize = const Size(320, 280);
    t.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(t.view.reset);
    addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
    final peer = await start(t, PairProfile.installed);
    await press(t, 'Check recovery code');
    await t.enterText(find.byType(TextField), _recovery);
    await press(t, 'Check code');
    await press(t, 'Back to pairing');
    expect(peer.calls, ['check']);
  });

  testWidgets(
    'root locks the request and retries only the typed code after lost output',
    (t) async {
      final root = await start(t, PairProfile.installed);
      await press(t, 'Create offer');
      expect(clipboard, isNull);
      clipboardDown = true;
      await press(t, 'Copy offer');
      expect(find.textContaining('Clipboard unavailable'), findsOneWidget);
      clipboardDown = false;
      await press(t, 'Copy offer');
      expect(clipboard, _offer);
      for (final bad in ['oops', '{}', '{"code":"$_digits"}']) {
        clipboard = bad;
        await press(t, 'Paste request');
        expect(find.text('Approve device'), findsNothing);
      }
      expect(root.calls, ['offer']);
      clipboard = _request;
      root.fail = true;
      await press(t, 'Paste request');
      expect(find.text('Copy reveal'), findsNothing);
      root.fail = false;
      await press(t, 'Paste request');
      expect(root.calls, ['offer', 'reveal $_request', 'reveal $_request']);
      expect(find.text(code), findsNothing);
      await press(t, 'Copy reveal');
      expect(clipboard, _reveal);
      final field = find.byType(TextField);
      expect(t.widget<TextField>(field).controller!.text, isEmpty);
      await t.tap(field);
      clipboard = _digits;
      await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await t.sendKeyEvent(LogicalKeyboardKey.keyV);
      await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await t.pumpAndSettle();
      expect(t.widget<TextField>(field).controller!.text, isEmpty);
      for (final bad in ['0123456abde', '0123456abdeg', '0123456abdef0']) {
        await t.enterText(field, bad);
        await press(t, 'Approve device');
      }
      expect(root.approvals, isEmpty);
      await t.enterText(field, _digits);
      clipboard = '{"private":"other request"}';
      root.fail = true;
      await press(t, 'Approve device');
      expect(find.text('Copy approval'), findsNothing);
      root.fail = false;
      await press(t, 'Retry approval');
      expect(root.approvals, [(_request, _digits), (_request, _digits)]);
      await press(t, 'Copy approval');
      expect(clipboard, _approval);
      clipboard = null;
      await press(t, 'Copy approval');
      expect(clipboard, _approval);
      await press(t, 'Open chat');
      expect(opened, same(root.chat));
    },
  );

  testWidgets('a mismatch locks the request and code until discard succeeds', (
    t,
  ) async {
    final field = find.byType(TextField);
    await checkProperty((tc) async {
      final id = tc.draw(integers(min: 0, max: 1000000));
      String request(int n) =>
          '{"private":"request $n", "proof":9007199254740993}';
      final first = request(id);
      final next = request(id + 1);
      final index = tc.draw(integers(min: 0, max: 11));
      final digit = int.parse(_digits[index], radix: 16);
      final mask = tc.draw(integers(min: 1, max: 15));
      final wrong = _digits.replaceRange(
        index,
        index + 1,
        (digit ^ mask).toRadixString(16),
      );
      final root = await start(t, PairProfile.installed);
      clipboard = first;
      await press(t, 'Paste request');
      clipboard = next;
      await t.enterText(field, wrong.substring(0, index));
      await press(t, 'Approve device');
      expect(root.approvals, isEmpty);
      await t.enterText(field, wrong.toUpperCase());
      await press(t, 'Approve device');
      expect(root.approvals, [(first, wrong)]);
      expect(find.text('Copy approval'), findsNothing);

      final failed = tc.draw(booleans());
      root.fail = failed;
      await press(t, 'Cancel pairing');
      await press(t, failed ? 'Discard pairing' : 'Keep pairing');
      expect(root.calls, ['reveal $first', if (failed) 'cancel']);
      expect(t.widget<TextField>(field).readOnly, isTrue);
      root.fail = false;
      await press(t, 'Retry approval');
      expect(root.approvals, [(first, wrong), (first, wrong)]);
      expect(clipboardReads, 1);
      expect(find.text('Copy approval'), findsNothing);

      await press(t, 'Cancel pairing');
      await press(t, 'Discard pairing');
      expect(root.calls, ['reveal $first', if (failed) 'cancel', 'cancel']);
      expect(find.text('Retry approval'), findsNothing);
      await press(t, 'Create offer');
      await press(t, 'Paste request');
      expect(t.widget<TextField>(field).controller!.text, isEmpty);
      await t.enterText(field, _digits);
      await press(t, 'Approve device');
      expect(root.approvals, [(first, wrong), (first, wrong), (next, _digits)]);
      await press(t, 'Copy approval');
      expect(clipboard, _approval);
      expect(opened, isNull);
    }, testCases: 16);
  });

  testWidgets(
    'wrong code offers a fresh start only after explicit cancellation',
    (t) async {
      final root = await start(t, PairProfile.installed);
      clipboard = _request;
      await press(t, 'Paste request');
      const wrong = '0123456abdee';
      await t.enterText(find.byType(TextField), wrong);
      await press(t, 'Approve device');
      expect(root.approvals, [(_request, wrong)]);
      expect(find.textContaining('No approval received'), findsOneWidget);
      expect(find.text('Copy approval'), findsNothing);
      expect(find.text('Create offer'), findsNothing);
      expect(t.widget<TextField>(find.byType(TextField)).readOnly, isTrue);
      await press(t, 'Cancel pairing');
      await press(t, 'Keep pairing');
      expect(root.calls, ['reveal $_request']);
      await press(t, 'Cancel pairing');
      await press(t, 'Discard pairing');
      expect(root.calls, ['reveal $_request', 'cancel']);
      expect(find.text('Open chat'), findsOneWidget);
      expect(find.text('Retry approval'), findsNothing);
      await press(t, 'Create offer');
      clipboard = '{"private":"new request"}';
      await press(t, 'Paste request');
      expect(
        t.widget<TextField>(find.byType(TextField)).controller!.text,
        isEmpty,
      );
      await press(t, 'Approve device');
      expect(root.approvals, [(_request, wrong)]);
    },
  );

  testWidgets('cancel pending pairing resets only after peer success', (
    t,
  ) async {
    final device = await start(t, PairProfile.pending);
    device.fail = true;
    await press(t, 'Cancel pairing');
    await press(t, 'Discard pairing');
    expect(find.text('Resume request'), findsOneWidget);
    expect(find.text('Paste offer'), findsNothing);
    device.fail = false;
    await press(t, 'Cancel pairing');
    await press(t, 'Discard pairing');
    expect(device.calls, ['cancel', 'cancel']);
    expect(find.text('Paste offer'), findsOneWidget);
    expect(find.text('Resume request'), findsNothing);
    expect(find.text('Open chat'), findsNothing);
    expect(opened, isNull);
  });

  testWidgets('a restarted device can finish with an existing approval', (
    t,
  ) async {
    final device = await start(t, PairProfile.pending);
    clipboard = _approval;
    await press(t, 'Paste approval');
    await press(t, 'Join network');
    expect(device.joins, [_approval]);
    expect(find.text('Open chat'), findsOneWidget);
  });

  testWidgets(
    'a resumed approval cannot run twice while waiting for the peer',
    (t) async {
      final root = await start(t, PairProfile.installed);
      clipboard = _request;
      await press(t, 'Paste request');
      await t.enterText(find.byType(TextField), _digits);
      await t.pumpAndSettle();
      root.wait = Completer<void>();
      await t.tap(find.text('Approve device'));
      await t.pump();
      await t.tap(find.text('Retry approval'));
      await t.tap(find.text('Cancel pairing'));
      root.wait!.complete();
      await t.pumpAndSettle();
      expect(root.calls, ['reveal $_request']);
      expect(root.approvals, [(_request, _digits)]);
      expect(find.text('Copy approval'), findsOneWidget);
    },
  );

  testWidgets(
    'new device uses its own code and opens only after a successful join',
    (t) async {
      final device = await start(t, PairProfile.empty);
      clipboard = _offer;
      await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await t.sendKeyEvent(LogicalKeyboardKey.keyV);
      await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await t.pumpAndSettle();
      expect(
        t.widget<EditableText>(find.byType(EditableText)).focusNode.hasFocus,
        isTrue,
      );
      t.testTextInput.enterText(_offer);
      await t.pumpAndSettle();
      expect(find.text(_offer), findsNothing);
      await t.enterText(find.byType(TextField), 'not an address');
      await press(t, 'Create request');
      expect(device.calls, isEmpty);
      await t.enterText(find.byType(TextField), '127.0.0.1:1234');
      await t.testTextInput.receiveAction(TextInputAction.done);
      await t.pumpAndSettle();
      expect(device.calls, ['request 127.0.0.1:1234']);
      expect(find.text(code), findsNothing);
      expect(find.text('Paste approval'), findsNothing);
      await press(t, 'Copy request');
      expect(clipboard, _request);
      clipboard = '{"private":"wrong reveal"}';
      await press(t, 'Paste reveal');
      expect(find.text(code), findsNothing);
      expect(find.text('Paste approval'), findsNothing);
      clipboard = _reveal;
      await press(t, 'Paste reveal');
      expect(device.calls.last, 'code $_reveal');
      expect(find.text(code), findsOneWidget);
      expect(clipboard, _reveal);
      await press(t, 'Copy request again');
      expect(clipboard, _request);
      expect(find.text(code), findsOneWidget);
      clipboard = '{"private":"wrong"}';
      await press(t, 'Paste approval');
      expect(device.joins, isEmpty);
      device.fail = true;
      await press(t, 'Join network');
      expect(find.text('Open chat'), findsNothing);
      expect(device.joins, [clipboard]);
      await press(t, 'Back');
      expect(find.text(code), findsOneWidget);
      clipboard = _approval;
      await press(t, 'Paste approval');
      expect(device.joins, hasLength(1));
      device.fail = false;
      await press(t, 'Join network');
      expect(device.joins.last, _approval);
      expect(opened, isNull);
      await press(t, 'Open chat');
      expect(opened, same(device.chat));
    },
  );

  testWidgets('a saved request survives losing the original output', (t) async {
    final device = await start(t, PairProfile.empty);
    clipboard = _offer;
    await press(t, 'Paste offer');
    await t.enterText(find.byType(TextField), '[::1]:2345');
    device.fail = true;
    await press(t, 'Create request');
    await press(t, 'Resume request');
    expect(device.calls, ['request [::1]:2345', 'pending']);
    expect(find.text(code), findsNothing);
    await press(t, 'Copy request');
    expect(clipboard, _request);
  });

  testWidgets(
    'pending keyboard flow and narrow, short windows at triple text size',
    (t) async {
      t.view.devicePixelRatio = 1;
      t.view.physicalSize = const Size(320, 280);
      t.platformDispatcher.textScaleFactorTestValue = 3;
      addTearDown(t.view.reset);
      addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
      final device = await start(t, PairProfile.pending);
      Future<void> key(LogicalKeyboardKey key) async {
        await t.sendKeyEvent(key);
        await t.pumpAndSettle();
      }

      await key(LogicalKeyboardKey.enter);
      expect(device.calls, ['pending']);
      expect(find.text(code), findsNothing);
      await key(LogicalKeyboardKey.enter);
      expect(clipboard, _request);
      clipboard = _reveal;
      await key(LogicalKeyboardKey.tab);
      await key(LogicalKeyboardKey.enter);
      expect(find.text(code), findsOneWidget);
      clipboard = _approval;
      await key(LogicalKeyboardKey.enter);
      await key(LogicalKeyboardKey.enter);
      expect(device.joins, [_approval]);
      await key(LogicalKeyboardKey.enter);
      expect(opened, same(device.chat));
    },
  );
}
