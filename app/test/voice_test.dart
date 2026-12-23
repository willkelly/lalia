import 'package:flutter/material.dart'
    show Focus, FocusManager, Size, TargetPlatform;
import 'package:flutter/services.dart'
    show LogicalKeyboardKey, MethodCall, MethodChannel;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show sampled, booleans;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/player.dart' show Staged;
import 'support/room.dart' show tabTo;

final _me = 'a' * 64, _mira = 'b' * 64;
final _local = '1' * 64, _remote = '2' * 64, _other = '3' * 64;
final _root = 'c' * 64;
final _dm = '@$_mira';

Map<String, Object?> _room({
  bool general = false,
  bool here = true,
  bool remote = true,
  String? move,
  bool ready = true,
}) => {
  'root': _root,
  'target': general ? '#general' : _dm,
  'general': general,
  'limit': general ? 16 : 2,
  'movable': move,
  'members': [
    if (here || move != null)
      {
        'account': _me,
        'endpoint': move == null ? _local : _other,
        'ready': false,
      },
    if (remote) {'account': _mira, 'endpoint': _remote, 'ready': ready},
  ],
};

CoreSnapshot _view(
  int rev,
  String phase, {
  int generation = 1,
  int? seq,
  String? error,
  bool blocked = false,
  bool output = true,
  Object? route = 'mono_aec',
  Object? interval = 0,
  bool dialing = false,
  List<Object?>? rooms,
  String? moved,
  String? ended,
  bool rejoin = false,
  Map<String, Object?> extra = const {},
}) => CoreSnapshot(
  Snapshot.fromJson({
    'network_id': '0' * 64,
    'local_endpoint': _local,
    'online': true,
    'rev': rev,
    'seq': seq,
    'error': error,
    'direct_messages': true,
    'routes': <String, Object?>{},
    'network_members': {_local: _me, _other: _me, _remote: _mira},
    'network_names': {
      _remote: {'account': _mira, 'self_name': 'Mira'},
    },
    'chats': [
      generalChannel.toJson(),
      Chat(id: _dm, kind: 'dm', name: '@Mira', encrypted: true).toJson(),
    ],
    'rows': <Object?>[],
    if (blocked) 'blocked_accounts': [_mira],
    'voice_runner': 'connected',
    'voice_call': {
      'generation': generation,
      'phase': phase,
      'output': output,
      'route': ?route,
      'interval': ?interval,
      'root': phase == 'idle' ? null : _root,
      'dialing': dialing,
      'moved_to': moved,
      'ended': ended,
      'rejoin': rejoin ? _root : null,
    },
    'voice_rooms':
        rooms ??
        [
          if (phase != 'idle')
            _room(here: phase != 'ringing', remote: !dialing),
        ],
    ...extra,
  }),
);

UiState _start(CoreSnapshot first) => step(UiState(clientId: 'v'), first).state;

void main() {
  testWidgets(
    'Audio binds the exact call and list, discards removed routes and warns before leaving headphones',
    (t) async {
      const channel = MethodChannel('lalia/voice');
      final messenger = t.binding.defaultBinaryMessenger;
      final applied = <Object?>[];
      List<Object?> devices(
        int rev, {
        bool spatial = false,
        bool mic = true,
        bool failed = false,
        bool fallback = false,
      }) => [
        rev,
        1,
        spatial ? 8 : 4,
        0xffffffff,
        spatial,
        [
          [4, 'Speakers', '', false],
          [8, 'Headset', 'USB', true],
        ],
        [
          if (mic) [7, 'Desk mic', '', false],
        ],
        failed,
        fallback,
      ];
      messenger.setMockMethodCallHandler(channel, (call) async {
        if (call.method == 'devices') return devices(1);
        expect(call.method, 'applyAudio');
        applied.add(call.arguments);
        return true;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
      Future<void> update(List<Object?> list) async {
        await messenger.handlePlatformMessage(
          channel.name,
          channel.codec.encodeMethodCall(MethodCall('devices', list)),
          null,
        );
        await t.pumpAndSettle();
      }

      Future<void> press(String text) async {
        final item = text == 'Audio' ? find.byTooltip(text) : find.text(text);
        await t.ensureVisible(item);
        await t.pumpAndSettle();
        await t.tap(item);
        await t.pumpAndSettle();
      }

      final store = await pumpApp(
        t,
        core: Staged(),
        size: const Size(370, 720),
      );
      store.dispatch(_view(1, 'talking'));
      await t.pumpAndSettle();
      await press('Audio');
      expect(find.text('Output · Mono (echo control)'), findsOneWidget);
      const spatial = 'Use headphones for spatial audio';
      expect(find.text(spatial), findsNothing);
      final headset = find.text('Headset · USB');
      await t.ensureVisible(headset);
      await t.pumpAndSettle();
      final stale = await t.startGesture(t.getCenter(headset));
      await update(devices(2));
      await stale.up();
      await t.pumpAndSettle();
      expect(find.text(spatial), findsNothing);
      await press('Desk mic');
      await update(devices(3, mic: false));
      await update(devices(1));
      expect(find.text('Desk mic'), findsNothing);
      await press('Apply and mute');
      expect(applied, isEmpty);
      await press('Headset · USB');
      await press(spatial);
      expect(find.byTooltip('Mute').hitTestable(), findsOneWidget);
      expect(find.byTooltip('Leave').hitTestable(), findsOneWidget);
      await press('Apply and mute');
      expect(applied, [
        [1, 3, 8, 0xffffffff, true],
      ]);
      expect(find.byTooltip('Mute'), findsOneWidget);
      expect(find.byTooltip('Leave'), findsOneWidget);
      expect(find.textContaining('Mic on'), findsOneWidget);
      store.dispatch(_view(2, 'listening', route: 'headphones'));
      await update(devices(4, spatial: true));
      await press('Audio');
      expect(find.text('Output · Spatial audio'), findsOneWidget);
      await press('Speakers');
      expect(find.textContaining('through speakers'), findsOneWidget);
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.text('Apply and mute'), findsNothing);
      await press('Audio');
      expect(find.textContaining('through speakers'), findsNothing);
      await press('Desk mic');
      await press('Apply and mute');
      expect(applied.last, [1, 4, 8, 7, true]);
      store.dispatch(_view(3, 'listening'));
      await update(devices(5, fallback: true));
      expect(
        find.textContaining(
          'Selected device unavailable, using system default',
        ),
        findsOneWidget,
      );
      expect(find.textContaining('Muted'), findsOneWidget);
      store.dispatch(_view(4, 'idle', generation: 2, ended: 'RunnerClosed'));
      await t.pumpAndSettle();
      await update([6, 1, 0xffffffff, 0xffffffff, false, [], [], true, false]);
      expect(find.textContaining("Can't read audio devices"), findsOneWidget);
      expect(find.textContaining('using system default'), findsNothing);
      expect(find.byTooltip('Audio'), findsNothing);
      store.dispatch(_view(5, 'listening', generation: 3));
      await t.pumpAndSettle();
      await update(devices(7, failed: true, fallback: true));
      expect(find.textContaining("Can't read audio devices"), findsNothing);
      expect(find.textContaining('using system default'), findsNothing);
      expect(find.byTooltip('Audio'), findsNothing);
      expect(applied, hasLength(2));
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  property('withdrawal before confirmation never redirects a reviewed call', (
    tc,
  ) {
    var s = _start(_view(1, 'idle'));
    final action = s.control(VoiceOp.dial, dial: _dm)!;
    s = step(s, VoiceEvent(action)).state;
    final confirm = VoiceEvent.confirm(s.voiceReview!);
    final loss = tc.draw(
      sampled([
        'block',
        'stop',
        'pause',
        'checking',
        'replace',
        'ring',
        'none',
      ]),
    );
    s = step(s, switch (loss) {
      'stop' => const CoreStopped('Closed'),
      'replace' => VoiceEvent(s.control(VoiceOp.dial, dial: '#general')),
      'ring' => _view(2, 'ringing', generation: 2),
      _ => _view(
        2,
        'idle',
        blocked: loss == 'block',
        extra: {
          if (loss == 'pause') 'network_read_only': 'Paused',
          if (loss == 'checking') ...{
            'direct_state': 'checking_blocks',
            'direct_messages': false,
          },
        },
      ),
    }).state;
    s = step(s, _view(3, 'idle')).state;
    final result = step(s, confirm);
    final commands = result.effects.whereType<SendCommand>();
    expect(commands.length, loss == 'none' ? 1 : 0);
    if (commands.isNotEmpty) {
      expect(commands.single.command.args, {
        'action': 'dial',
        'generation': 1,
        'target': _dm,
      });
    }
    expect(
      step(result.state, confirm).effects.whereType<SendCommand>(),
      isEmpty,
    );
  });

  test('Unmute cannot cross a recovery on the same output and call', () {
    var s = _start(_view(1, 'listening', interval: 3));
    final press = VoiceEvent(s.control(VoiceOp.unmute)!);
    s = step(s, _view(2, 'suspended', output: false)).state;
    expect(step(s, press).effects, isEmpty);
    s = step(s, _view(3, 'listening', interval: 4)).state;
    expect(step(s, press).effects, isEmpty);
    final fresh = step(s, VoiceEvent(s.control(VoiceOp.unmute)!));
    expect(fresh.effects.whereType<SendCommand>().single.command.args, {
      'action': 'unmute',
      'generation': 1,
      'interval': 4,
    });
    for (final interval in [null, -1, '4']) {
      final mixed = _start(_view(1, 'listening', interval: interval));
      expect(mixed.control(VoiceOp.unmute), isNull);
    }
  });

  testWidgets('only confirmed mic-capable routes offer Unmute', (t) async {
    final store = await pumpApp(t, core: Staged(), size: const Size(370, 720));
    var rev = 0;
    for (final (route, label, allowed) in [
      ('mono_aec', 'Muted', true),
      ('headphones', 'Muted', true),
      ('listen_only', 'Listen only · Muted', false),
      (null, 'Audio route unknown', false),
      ('future', 'Audio route unknown', false),
    ]) {
      store.dispatch(_view(++rev, 'listening', route: route));
      await t.pumpAndSettle();
      expect(find.textContaining(label), findsOneWidget);
      expect(find.byTooltip('Unmute'), allowed ? findsOneWidget : findsNothing);
      expect(byId('voice:ptt'), allowed ? findsOneWidget : findsNothing);
      expect(find.byTooltip('Deafen'), findsOneWidget);
      expect(find.byTooltip('Leave'), findsOneWidget);
    }
    store.dispatch(_view(++rev, 'talking', route: null, interval: null));
    await t.pumpAndSettle();
    expect(find.textContaining('Mic on'), findsOneWidget);
    expect(find.byTooltip('Mute'), findsOneWidget);
    expect(find.byTooltip('Leave'), findsOneWidget);
  });

  testWidgets(
    'hold to talk stops on release, cancellation or focus loss, even before a receipt',
    (t) async {
      final core = Staged();
      final store = await pumpApp(t, core: core, size: const Size(370, 720));
      var rev = 0;
      for (final end in ['up', 'cancel', 'blur', 'escape']) {
        store.dispatch(const WindowFocusChanged(true));
        store.dispatch(_view(++rev, 'listening', interval: rev));
        await t.pumpAndSettle();
        final press = await t.startGesture(t.getCenter(byId('voice:ptt')));
        await t.pump();
        final (start, seq) = core.asked('voice').last;
        expect(start.args, {
          'action': 'unmute',
          'generation': 1,
          'interval': rev,
        });
        expect(find.textContaining('Mic on'), findsNothing);
        if (end == 'up') {
          store.dispatch(_view(++rev, 'preparing', seq: seq));
          store.dispatch(_view(++rev, 'talking'));
          await t.pump();
          expect(find.textContaining('Mic on'), findsOneWidget);
        }
        if (end == 'blur') store.dispatch(const WindowFocusChanged(false));
        if (end == 'escape') await t.sendKeyEvent(LogicalKeyboardKey.escape);
        if (end == 'blur' || end == 'escape') {
          expect(core.asked('voice').last.$1.args['action'], 'mute');
        }
        if (end == 'cancel') {
          await press.cancel();
        } else {
          await press.up();
        }
        final (stop, receipt) = core.asked('voice').last;
        expect(stop.args, {'action': 'mute', 'generation': 1}, reason: end);
        store.dispatch(_view(++rev, 'listening', seq: receipt));
        if (end != 'up') store.dispatch(_view(++rev, 'talking', seq: seq));
        await t.pump();
        expect(find.textContaining('Mic on'), findsNothing);
      }
      expect(core.asked('voice'), hasLength(8));
    },
  );

  testWidgets(
    'Space holds only on the talk button and never mutes a replacement call',
    (t) async {
      final core = Staged();
      final store = await pumpApp(t, core: core);
      store.dispatch(_view(1, 'listening'));
      store.dispatch(const SelectChat('#general'));
      await t.pumpAndSettle();
      await t.sendKeyEvent(LogicalKeyboardKey.space);
      expect(core.asked('voice'), isEmpty);
      await tabTo(t, 'voice:ptt');
      await t.sendKeyDownEvent(LogicalKeyboardKey.space);
      await t.pump();
      expect(core.asked('voice').single.$1.args['action'], 'unmute');
      await t.sendKeyUpEvent(LogicalKeyboardKey.space);
      expect(core.asked('voice').last.$1.args['action'], 'mute');
      store.dispatch(_view(2, 'listening', seq: core.asked('voice').last.$2));
      await t.pumpAndSettle();
      final press = await t.startGesture(t.getCenter(byId('voice:ptt')));
      store.dispatch(_view(3, 'talking', generation: 2));
      await t.pump();
      await press.up();
      expect(core.asked('voice'), hasLength(3));
      expect(find.textContaining('Mic on'), findsOneWidget);
    },
  );

  testWidgets(
    'message a participant without leaving the call or losing the draft',
    (t) async {
      final core = Staged();
      final store = await pumpApp(t, core: core, size: const Size(370, 720));
      store.dispatch(_view(1, 'listening', rooms: [_room(general: true)]));
      store.dispatch(const SelectChat('#general'));
      store.dispatch(const DraftChanged('#general', 'draft', 5, 5));
      await t.pumpAndSettle();
      await t.tap(byId('voice:participants'));
      await t.pumpAndSettle();
      await t.tap(find.textContaining('Mira').hitTestable().last);
      await t.pumpAndSettle();
      expect(store.state.activeChat, _dm);
      expect(store.state.conv('#general').draft, 'draft');
      expect(find.byTooltip('Leave').hitTestable(), findsOneWidget);
      expect(core.asked('voice'), isEmpty);
    },
  );

  property(
    'pending consent can be cancelled; late receipts never reopen capture',
    (tc) {
      var s = _start(_view(1, 'listening'));
      final unmute = VoiceEvent(s.control(VoiceOp.unmute));
      final sent = step(s, unmute);
      final first = sent.effects.whereType<SendCommand>().single.seq;
      s = sent.state;
      expect(step(s, unmute).effects, isEmpty);
      if (tc.draw(booleans())) {
        s = step(s, _view(2, 'preparing', seq: first)).state;
      }
      final op = tc.draw(
        sampled([VoiceOp.mute, VoiceOp.deafen, VoiceOp.leave]),
      );
      final cancel = step(s, VoiceEvent(s.control(op)));
      final command = cancel.effects.whereType<SendCommand>().single;
      expect(command.command.args, {'generation': 1, 'action': op.name});
      s = cancel.state;
      for (final seq in [null, first]) {
        s = step(
          s,
          _view(3, 'talking', seq: seq, error: seq == null ? null : 'Late'),
        ).state;
        expect(s.micOn, isFalse);
        expect(s.voicePending, op);
        expect(s.voiceError, isNull);
      }
      final end = op == VoiceOp.leave;
      s = step(
        s,
        _view(
          4,
          end
              ? 'idle'
              : op == VoiceOp.deafen
              ? 'deafened'
              : 'listening',
          generation: end ? 2 : 1,
          seq: command.seq,
        ),
      ).state;
      expect(s.voicePending, isNull);
      expect(step(s, _view(2, 'talking', seq: first)).state.micOn, isFalse);
      if (end) expect(step(s, _view(5, 'talking')).state.micOn, isFalse);
    },
  );

  test('unverified audiences keep only safe controls', () {
    for (final rooms in <List<Object?>>[
      [],
      [_room(), _room()],
      [
        {..._room(), 'limit': 3},
      ],
      [
        {..._room(), 'target': '@${'d' * 64}'},
      ],
      [
        {..._room(), 'movable': '4' * 64},
      ],
      [
        {..._room(), 'target': '@$_me'},
      ],
      [
        {..._room(), 'target': '#general'},
      ],
      [
        {
          ..._room(),
          'members': [
            {'endpoint': _remote, 'account': _me, 'ready': true},
          ],
        },
      ],
    ]) {
      final ring = _start(_view(1, 'ringing', rooms: rooms));
      expect(ring.control(VoiceOp.accept), isNull);
      expect(ring.control(VoiceOp.decline), isNotNull);
      final live = _start(_view(1, 'talking', rooms: rooms));
      expect(live.control(VoiceOp.mute), isNotNull);
      expect(live.control(VoiceOp.leave), isNotNull);
      expect(
        _start(_view(1, 'listening', rooms: rooms)).control(VoiceOp.unmute),
        isNull,
      );
    }
  });

  test('a mixed view keeps safety actions and withholds new consent', () {
    for (final extra in <Map<String, Object?>>[
      {'voice_runner': 'connecting'},
      {'voice_runner': 'unavailable'},
      {'network_read_only': 'Paused'},
      {'direct_messages': false, 'direct_state': 'checking_blocks'},
      {'safe_mode': 'text_only'},
    ]) {
      final live = _start(_view(1, 'talking', extra: extra));
      expect(live.micOn, isTrue);
      expect(live.control(VoiceOp.mute), isNotNull);
      expect(live.control(VoiceOp.leave), isNotNull);
      expect(
        _start(_view(1, 'listening', extra: extra)).control(VoiceOp.unmute),
        isNull,
      );
      expect(
        _start(_view(1, 'ringing', extra: extra)).control(VoiceOp.accept),
        isNull,
      );
    }
    final blocked = _start(_view(1, 'ringing', blocked: true));
    expect(blocked.control(VoiceOp.accept), isNull);
    final decline = step(blocked, VoiceEvent(blocked.control(VoiceOp.decline)));
    expect(
      decline.effects.whereType<SendCommand>().single.command.args['action'],
      'decline',
    );
    final ringing = _start(_view(1, 'ringing'));
    final answering = step(
      ringing,
      VoiceEvent(ringing.control(VoiceOp.accept)),
    ).state;
    expect(VoiceOp.values.where((op) => answering.control(op) != null), [
      VoiceOp.leave,
    ]);
    final newer = step(answering, _view(2, 'deafened', generation: 4)).state;
    final old = step(newer, _view(3, 'talking', generation: 3)).state;
    expect(old.micOn, isFalse);
    expect(old.control(VoiceOp.undeafen)?.generation, 4);
  });

  test('a full General room refuses another account', () {
    final full = _start(
      _view(
        1,
        'idle',
        rooms: [
          {
            ..._room(general: true),
            'limit': 2,
            'members': [
              {'account': _mira, 'endpoint': _remote, 'ready': true},
              {'account': 'd' * 64, 'endpoint': '4' * 64, 'ready': true},
            ],
          },
        ],
        extra: {
          'network_members': {_local: _me, _remote: _mira, '4' * 64: 'd' * 64},
        },
      ),
    );
    expect(
      full.control(VoiceOp.join, room: full.voice!.rooms.values.single),
      isNull,
    );
  });

  testWidgets('keyboard traversal from Friends reaches Answer muted', (
    t,
  ) async {
    final store = await pumpApp(t, core: Staged());
    store.dispatch(_view(1, 'idle', generation: 0));
    store.dispatch(const OpenMembers(friends: true));
    await t.pumpAndSettle();
    final search = FocusManager.instance.primaryFocus;
    store.dispatch(_view(2, 'ringing'));
    await t.pumpAndSettle();
    expect(FocusManager.instance.primaryFocus, same(search));
    final answer = Focus.of(t.element(find.text('Answer muted')));
    final visited = <Object?>{};
    while (!answer.hasFocus &&
        visited.add(FocusManager.instance.primaryFocus)) {
      await t.sendKeyEvent(LogicalKeyboardKey.tab);
      await t.pumpAndSettle();
    }
    expect(answer.hasFocus, isTrue);
    await t.sendKeyEvent(LogicalKeyboardKey.enter);
    await t.pumpAndSettle();
    expect(store.state.voicePending, VoiceOp.accept);
  });

  testWidgets('dialing, deafen, interruption and audio loss are explicit', (
    t,
  ) async {
    final core = Staged();
    final store = await pumpApp(t, core: core);
    store.dispatch(_view(1, 'listening', dialing: true));
    await t.pumpAndSettle();
    expect(find.textContaining('Calling · Muted'), findsOneWidget);
    await t.tap(find.byTooltip('Deafen'));
    store.dispatch(_view(2, 'deafened', seq: core.asked('voice').last.$2));
    await t.pumpAndSettle();
    expect(find.textContaining('Deafened'), findsOneWidget);
    await t.tap(find.byTooltip('Undeafen'));
    expect(core.asked('voice').last.$1.args['action'], 'undeafen');
    store.dispatch(_view(3, 'suspended', seq: core.asked('voice').last.$2));
    await t.pumpAndSettle();
    expect(find.textContaining('Audio interrupted'), findsOneWidget);
    store.dispatch(_view(4, 'idle', generation: 2, ended: 'Replaced'));
    await t.pumpAndSettle();
    expect(find.text('Call ended on this device.'), findsOneWidget);
    store.dispatch(_view(5, 'talking', generation: 3));
    await t.pumpAndSettle();
    store.dispatch(
      _view(
        6,
        'idle',
        generation: 4,
        extra: {'voice_runner': 'unavailable', 'voice_call': null},
      ),
    );
    await t.pumpAndSettle();
    expect(find.text('Call ended: audio stopped.'), findsOneWidget);
    await t.tap(find.text('Dismiss'));
    await t.pumpAndSettle();
    expect(find.text('Call ended: audio stopped.'), findsNothing);
  });

  property('cancel before startup leaves only that call, once', (tc) {
    final idle = _start(_view(1, 'idle'));
    final review = step(
      idle,
      VoiceEvent(idle.control(VoiceOp.dial, dial: _dm)),
    ).state;
    final sent = step(review, VoiceEvent.confirm(review.voiceReview!));
    final seq = sent.effects.whereType<SendCommand>().single.seq;
    expect(sent.state.cancellableStart, seq);
    final cancel = CancelVoiceStart(seq);
    final waiting = step(sent.state, cancel);
    expect(waiting.effects, isEmpty);
    expect(waiting.state.cancellableStart, isNull);
    final outcome = tc.draw(
      sampled([
        'connecting',
        'listening',
        'later',
        'ringing',
        'refused',
        'different',
      ]),
    );
    final pushed = tc.draw(booleans()) && outcome != 'refused';
    final answer = step(
      waiting.state,
      _view(
        2,
        switch (outcome) {
          'later' || 'different' => 'listening',
          'refused' => 'idle',
          _ => outcome,
        },
        generation: outcome == 'later'
            ? 4
            : outcome == 'refused'
            ? 1
            : 2,
        seq: pushed ? null : seq,
        rooms: outcome == 'different' ? [_room(general: true)] : null,
        error: outcome == 'refused' ? 'Unavailable' : null,
      ),
    );
    final leave = outcome == 'connecting' || outcome == 'listening';
    final commands = answer.effects.whereType<SendCommand>();
    expect(commands.length, leave ? 1 : 0);
    if (leave) {
      expect(commands.single.command.args, {
        'action': 'leave',
        'generation': 2,
      });
      expect(answer.state.control(VoiceOp.unmute), isNull);
    }
    if (outcome == 'ringing') {
      expect(answer.state.control(VoiceOp.accept), isNotNull);
    }
    if (pushed) {
      final late = step(
        answer.state,
        _view(1, 'listening', generation: 2, seq: seq),
      );
      expect(late.effects, isEmpty);
      expect(late.state.voicePending, leave ? VoiceOp.leave : null);
    }
  });

  test('only the confirmed phase permits new consent or a live mic', () {
    for (final phase in VoicePhase.values) {
      final s = _start(_view(1, phase.name));
      expect(s.micOn, phase == VoicePhase.talking);
      expect(s.control(VoiceOp.unmute) != null, phase == VoicePhase.listening);
      expect(s.control(VoiceOp.undeafen) != null, phase == VoicePhase.deafened);
      expect(s.control(VoiceOp.leave) != null, phase != VoicePhase.idle);
    }
    expect(_start(_view(1, 'talking', output: false)).micOn, isFalse);
    expect(
      _start(_view(1, 'listening', dialing: true)).control(VoiceOp.unmute),
      isNull,
    );
    expect(
      _start(_view(1, 'ringing', rooms: [_room()])).control(VoiceOp.accept),
      isNull,
    );
  });

  test('move and rejoin are bound to this seat and this device', () {
    final tenure = '4' * 64;
    final moving = _start(_view(1, 'idle', rooms: [_room(move: tenure)]));
    final room = moving.voice!.rooms[_root]!;
    expect(room.full, isTrue);
    expect(moving.control(VoiceOp.join, room: room), isNull);
    final move = VoiceEvent(moving.control(VoiceOp.moveHere, room: room));
    expect(
      step(moving, move).effects.whereType<SendCommand>().single.command.args,
      {'action': 'move_here', 'generation': 1, 'target': tenure, 'root': _root},
    );
    final replacement = step(
      moving,
      _view(2, 'idle', rooms: [_room(move: '5' * 64)]),
    ).state;
    expect(step(replacement, move).effects, isEmpty);
    for (final device in [_remote, _other]) {
      final s = _start(
        _view(
          3,
          'idle',
          moved: device,
          rejoin: true,
          rooms: [_room(here: false)],
        ),
      );
      final join = s.control(VoiceOp.join, room: s.voice!.rooms[_root]);
      expect(join != null, device == _other);
    }
    final rooms = [_room(general: true, here: false)];
    final displaced = _start(
      _view(1, 'idle', moved: _other, rejoin: true, rooms: rooms),
    );
    final back = displaced.control(
      VoiceOp.join,
      room: displaced.voice!.rooms[_root],
    )!;
    final expired = step(displaced, _view(2, 'idle', rooms: rooms)).state;
    expect(step(expired, VoiceEvent(back)).effects, isEmpty);
    expect(
      expired.control(VoiceOp.join, room: expired.voice!.rooms[_root]),
      isNotNull,
    );
  });

  testWidgets(
    'answer from Friends without taking focus; cancel a preparing mic',
    (t) async {
      final core = Staged();
      final store = await pumpApp(t, core: core, size: const Size(370, 720));
      store.dispatch(_view(1, 'idle', generation: 0));
      store.dispatch(const SelectChat('#general'));
      store.dispatch(const DraftChanged('#general', 'draft', 5, 5));
      store.dispatch(const OpenMembers(friends: true));
      await t.pumpAndSettle();
      final focus = FocusManager.instance.primaryFocus;
      store.dispatch(_view(2, 'ringing'));
      await t.pumpAndSettle();
      expect(FocusManager.instance.primaryFocus, same(focus));
      expect(find.textContaining('Incoming call · \u2068Mira'), findsOneWidget);
      expect(core.asked('voice'), isEmpty);
      await t.tap(find.text('Answer muted'));
      await t.pump();
      final (answer, seq) = core.asked('voice').single;
      expect(answer.args, {'action': 'accept', 'generation': 1});
      store.dispatch(_view(3, 'listening', seq: seq));
      await t.pump();
      await t.tap(find.byTooltip('Unmute'));
      store.dispatch(_view(4, 'preparing', seq: core.asked('voice').last.$2));
      await t.pump();
      await t.tap(find.byTooltip('Mute'));
      store.dispatch(_view(5, 'talking'));
      await t.pump();
      expect(find.textContaining('Mic on'), findsNothing);
      expect(core.asked('voice').last.$1.args['action'], 'mute');
      store.dispatch(_view(6, 'listening', seq: core.asked('voice').last.$2));
      await t.pump();
      await t.tap(find.byTooltip('Leave'));
      expect(core.asked('voice').last.$1.args['action'], 'leave');
      expect(store.state.conv('#general').draft, 'draft');
      expect(store.state.inFriends, isTrue);
    },
  );

  testWidgets('General rooms and DM calls stay separate on screen', (t) async {
    final core = Staged();
    final store = await pumpApp(t, core: core);
    store.dispatch(
      _view(1, 'idle', rooms: [_room(general: true, here: false)]),
    );
    store.dispatch(SelectChat(_dm));
    await t.pumpAndSettle();
    expect(find.text('Everyone in this network'), findsOneWidget);
    expect(find.text('General · 1/16'), findsOneWidget);
    await t.tap(await headerAction(t, _dm, 'call'));
    await t.pumpAndSettle();
    expect(core.asked('voice'), isEmpty);
    expect(find.textContaining('Only your two accounts'), findsOneWidget);
    await t.tap(find.text('Call'));
    final (dial, seq) = core.asked('voice').single;
    expect(dial.args['target'], _dm);
    store.dispatch(
      _view(
        2,
        'idle',
        seq: seq,
        error: 'No voice connection to this account.',
        rooms: [_room(general: true, here: false)],
      ),
    );
    await t.pumpAndSettle();
    expect(find.text('No voice connection to this account.'), findsOneWidget);
    await t.tap(find.text('Join muted'));
    expect(core.asked('voice').last.$1.args, {
      'action': 'join',
      'generation': 1,
      'root': _root,
    });
    store.dispatch(
      _view(
        3,
        'talking',
        generation: 2,
        rooms: [_room(general: true, ready: false)],
      ),
    );
    await t.pumpAndSettle();
    expect(find.textContaining('Not connected to voice'), findsNothing);
    await t.tap(byId('voice:participants'));
    await t.pumpAndSettle();
    expect(find.textContaining('Not connected to voice'), findsOneWidget);
    expect(find.textContaining('General · Mic on'), findsOneWidget);
    expect(store.state.activeChat, _dm);
    store.dispatch(const CoreStopped('Closed'));
    await t.pump();
    expect(find.textContaining('Mic on'), findsNothing);
  });
}
