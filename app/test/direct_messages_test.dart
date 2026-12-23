import 'dart:ui' show Size;

import 'package:flutter/material.dart' show Focus, ListView, Scrollable;
import 'package:flutter/services.dart' show LogicalKeyboardKey, SystemChannels;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart' show Log;

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/wire.dart';
import 'transcript_test.dart' show copy, drag, glyph;

final _local = '1' * 64;
final _phone = '2' * 64;
final _desktop = '3' * 64;
final _third = '4' * 64;
final _sibling = '5' * 64;
final _own = 'a' * 64;
final _sam = 'b' * 64;
final _other = 'c' * 64;
const _general = '#general';

CoreSnapshot _view({
  int rev = 1,
  String name = 'Sam Lee',
  String other = 'Zoe',
  bool removed = false,
  bool paused = false,
  bool blocked = false,
  bool pending = false,
  bool checking = false,
  String? source,
  String? wait,
  String? owner,
  String? network,
  bool fenced = false,
  String? review,
  String? returned,
  bool history = false,
  bool files = false,
  bool? couriers,
  bool disclosed = false,
  int? seq,
  String? error,
  int budget = 0,
  int? sharing,
  int? stored,
  Map<String, Object?>? alwaysOn,
  bool partial = false,
  String? copies,
  List<Row> rows = const [],
}) => CoreSnapshot(
  Snapshot.fromJson({
    'rev': rev,
    'online': false,
    'network_id': network ?? '0' * 64,
    'local_endpoint': _local,
    'direct_messages': !checking,
    if (files) 'direct_files': true,
    'block_review': ?review,
    if (checking) 'direct_state': 'checking_blocks',
    if (source != null) 'block_sources': {_sibling: source},
    if (wait != null) 'block_waits': {_sibling: wait},
    if (fenced) ...{
      'blocked_after_reset': [_sam],
      'block_recovery': 'partial',
    },
    if (returned != null)
      'block_return': {
        'view': returned,
        'unblock': [_sam],
        'keep': <String>[],
      },
    'seq': ?seq,
    'error': ?error,
    'history_sharing_bytes': ?sharing,
    'history_sharing_used': ?stored,
    'always_on': ?alwaysOn,
    if (partial) 'private_history_partial': true,
    'history_sharing_review': ?copies,
    if (couriers != null) ...{
      'use_couriers': couriers,
      'couriers_disclosed': disclosed,
      'courier_bytes': budget,
      'courier_used': 0,
    },
    if (blocked || fenced || pending) 'blocked_accounts': [_sam],
    if (pending) 'pending_blocks': [_sam],
    if (paused) 'network_read_only': 'Sending paused.',
    'network_members': {
      _local: owner ?? _own,
      if (source != null) _sibling: owner ?? _own,
      if (!removed) ...{_phone: _sam, _desktop: _sam},
      _third: _other,
    },
    'network_names': {
      _local: {'account': owner ?? _own, 'self_name': 'Me'},
      _phone: {'account': _sam, 'self_name': 'Public name'},
      _desktop: {'account': _sam, 'local_label': name},
      _third: {'account': _other, 'self_name': other},
    },
    'routes': <String, Object?>{},
    'chats': [
      generalChannel.toJson(),
      if (history)
        Chat(
          id: '@$_sam',
          kind: 'dm',
          name: '@Sam Lee',
          encrypted: true,
        ).toJson(),
    ],
    'rows': [for (final row in rows) row.toJson()],
  }),
);

UiState _start() {
  final initial = step(UiState(clientId: 'test'), _view()).state;
  return step(initial, const SelectChat(_general)).state;
}

UiState _type(UiState state, String text) =>
    step(state, DraftChanged(_general, text, text.length, text.length)).state;

void main() {
  test('unknown direct notices round-trip without asserting a gap', () {
    final row = Row(
      chat: '@$_sam',
      id: '$_phone:1',
      eventId: '1' * 64,
      author: _phone,
      text: 'message',
      status: 'received',
    );
    for (final fields in <Map<String, Object?>>[
      {},
      {'suppressed': 2},
      {'missing': 256},
      {'conflict': false},
      {'missing': 1, 'unavailable': true},
    ]) {
      final decoded = Row.fromJson({...row.toJson(), 'direct_gap': fields});
      expect(decoded.directGap, isNull);
      expect(decoded.toJson()['direct_gap'], fields);
    }
    final extended = {'missing': 2, 'detail': 'future'};
    final decoded = Row.fromJson({...row.toJson(), 'direct_gap': extended});
    expect(decoded.directGap?.missing, 2);
    expect(decoded.toJson()['direct_gap'], extended);
  });

  property('first-use receipt releases only the original authorized DM file', (
    tc,
  ) {
    final chat = '@$_sam';
    final enabled = tc.draw(booleans());
    final paste = tc.draw(booleans());
    final loss = tc.draw(
      sampled([
        'none',
        'block',
        'remove',
        'pause',
        'cancel',
        'capability',
        'checking',
      ]),
    );
    const path = '/private/score.png';
    var s = step(
      _start(),
      _view(rev: 2, history: true, couriers: true, files: true),
    ).state;
    s = step(s, SelectChat(chat)).state;
    s = step(s, DraftChanged(chat, 'draft', 1, 3)).state;
    s = step(s, AttachFile(chat, paths: paste ? [path] : null)).state;
    if (!paste) s = step(s, const OfferPath(path)).state;
    final review = switch (s.dialog) {
      final FileOfferDialog d => d,
      _ => fail('Expected file review'),
    };
    final first = step(s, ConfirmOffer(review));
    expect(first.effects.whereType<SendCommand>(), isEmpty);
    final choice = switch (first.state.dialog) {
      CourierDialog d => step(first.state, UseCouriers(d, enabled)),
      _ => fail('Missing disclosure'),
    };
    final seq = choice.effects.whereType<SendCommand>().single.seq;
    s = choice.state;
    if (loss == 'cancel') s = step(s, const Escape()).state;
    s = step(
      s,
      _view(
        rev: 3,
        history: true,
        couriers: true,
        blocked: loss == 'block',
        removed: loss == 'remove',
        paused: loss == 'pause',
        checking: loss == 'checking',
        files: loss != 'capability',
      ),
    ).state;
    final reply = _view(
      rev: 4,
      history: true,
      files: true,
      couriers: enabled,
      disclosed: true,
      seq: seq,
    );
    final answered = step(s, reply);
    final sent = answered.effects.whereType<SendCommand>();
    if (loss == 'none') {
      expect(sent.single.command.op, 'file');
      expect(sent.single.command.args['action'], {
        'op': 'offer',
        'chat': chat,
        'id': isA<String>(),
        'path': path,
      });
    } else {
      expect(sent, isEmpty);
      expect(answered.state.dialog, isNull);
    }
    expect(
      step(answered.state, reply).effects.whereType<SendCommand>(),
      isEmpty,
    );
    expect(answered.state.conv(chat).draft, 'draft');
  });

  property('first-use receipt cannot release a changed draft or retry', (tc) {
    final chat = '@$_sam';
    final retry = tc.draw(booleans());
    final changed = tc.draw(booleans());
    final stopped = tc.draw(booleans());
    final mismatch = tc.draw(booleans());
    final original = '5' * 64;
    Row row(String event) => Row(
      chat: chat,
      id: 'again',
      eventId: event,
      author: localMember,
      text: 'previous',
      status: 'unconfirmed',
    );
    var s = step(
      _start(),
      _view(rev: 2, history: true, couriers: true, rows: [row(original)]),
    ).state;
    s = step(s, SelectChat(chat)).state;
    s = step(s, DraftChanged(chat, 'new message', 3, 5)).state;
    final first = step(
      s,
      retry ? RetrySend(chat, 'again', eventId: original) : Submit(chat),
    );
    expect(first.effects.whereType<SendCommand>(), isEmpty);
    final choice = switch (first.state.dialog) {
      CourierDialog d => step(first.state, UseCouriers(d, false)),
      _ => fail('missing first-use disclosure'),
    };
    final seq = choice.effects.whereType<SendCommand>().single.seq;
    s = choice.state;
    if (!retry && changed) {
      s = step(s, DraftChanged(chat, 'edited', 0, 0)).state;
    }
    if (stopped) s = step(s, const CoreStopped('Stopped')).state;
    final answer = step(
      s,
      _view(
        rev: 3,
        history: true,
        couriers: mismatch,
        disclosed: true,
        seq: seq,
        rows: [row(changed ? '6' * 64 : original)],
      ),
    );
    final sent = answer.effects.whereType<SendCommand>();
    if (changed || stopped || mismatch) {
      expect(sent, isEmpty);
    } else {
      expect(sent.single.command.op, retry ? 'retry' : 'submit');
      expect(sent.single.command.args['chat'], chat);
    }
    if (retry) expect(answer.state.conv(chat).draft, 'new message');
  });

  property('only the confirmed first choice can post the bound draft once', (
    tc,
  ) {
    final enabled = tc.draw(booleans());
    final cancel = tc.draw(booleans());
    final refused = tc.draw(booleans());
    final removed = tc.draw(booleans());
    final retargeted = tc.draw(booleans());
    final paused = tc.draw(booleans());
    final start = step(_start(), _view(rev: 2, couriers: true)).state;
    const text = '/msg "Sam Lee" original';
    final first = step(_type(start, text), const Submit(_general));
    expect(first.effects.whereType<SendCommand>(), isEmpty);
    final dialog = switch (first.state.dialog) {
      CourierDialog d => d,
      _ => fail('missing disclosure'),
    };
    expect(dialog.post?.destination, '@$_sam');
    final change = UseCouriers(dialog, enabled);
    final choosing = step(first.state, change);
    final send = choosing.effects.whereType<SendCommand>().single;
    expect(send.command.toJson(send.seq), {
      'op': 'use_couriers',
      'enabled': enabled,
      'disclosed': true,
      'seq': send.seq,
    });
    expect(step(choosing.state, change).effects, isEmpty);
    var state = choosing.state;
    if (cancel) state = step(state, const Escape()).state;
    final newer = step(
      state,
      _view(
        rev: 4,
        couriers: refused || enabled,
        disclosed: !refused,
        removed: removed,
        paused: paused,
        name: retargeted ? 'Other name' : 'Sam Lee',
        other: retargeted ? 'Sam Lee' : 'Zoe',
      ),
    );
    expect(newer.state.savingCouriers, isTrue);
    expect(newer.state.pending, isEmpty);
    final answer = _view(
      rev: 3,
      seq: send.seq,
      couriers: enabled,
      disclosed: true,
      error: refused ? 'Disk full' : null,
    );
    final after = step(newer.state, answer);
    final post = !cancel && !refused && !removed && !paused && !retargeted;
    expect(after.state.savingCouriers, isFalse);
    expect(after.state.conv(_general).draft, post ? '' : text);
    expect(after.state.pending.length, post ? 1 : 0);
    if (post) expect(after.state.pending.values.single.chat, '@$_sam');
    expect(step(after.state, answer).effects.whereType<SendCommand>(), isEmpty);
  });

  test(
    'only a recipient acceptance makes a courier deposit a confirmation',
    () {
      final row = Row(
        chat: '@$_sam',
        id: 'offline',
        author: localMember,
        text: 'hi',
        status: 'queued',
      );
      for (final (state, label) in [
        ('deposited', 'Deposited with 1 of 2 couriers'),
        ('expired', 'Courier copy expired'),
        ('unavailable', 'Courier unavailable'),
      ]) {
        final wire = {
          ...row.toJson(),
          'courier': {
            'state': state,
            'count': state == 'deposited' ? 1 : 0,
            if (state == 'deposited') 'until_ms': 1800000000000,
            'future': 42,
          },
        };
        final pending = Row.fromJson(wire);
        expect(pending.confirmed, isFalse);
        expect(deliveryLabel(pending), label);
        expect(pending.toJson(), wire);
      }
      final delivered = Row.fromJson({
        ...row.toJson(),
        'peer': true,
        'status': 'sent',
        'via_courier': true,
      });
      expect(deliveryLabel(delivered), 'Delivered via courier');
    },
  );

  for (final width in [360.0, 1280.0]) {
    testWidgets(
      'DM backfill preserves selected text and the reader at $width',
      (t) async {
        final wire = Wire(ReferenceMachine())..hold = true;
        final store = await pumpApp(t, core: wire, size: Size(width, 640));
        final chat = '@$_sam';
        Row post(int n, [Map<String, Object?>? gap]) => Row(
          chat: chat,
          id: '$_phone:$n',
          eventId: n.toRadixString(16).padLeft(64, '0'),
          author: _phone,
          text: 'Message $n!',
          ts: DateTime.utc(2026, 12, 15, 12).millisecondsSinceEpoch + n,
          status: 'received',
          directGap: gap == null ? null : DirectGap.fromJson(gap),
        );
        final before = [for (var n = 1; n < 21; n++) post(n)];
        final after = [for (var n = 24; n < 90; n++) post(n)];
        void push(int rev, List<Row> middle) => store.dispatch(
          _view(
            rev: rev,
            history: true,
            rows: [...before, ...middle, ...after],
          ),
        );
        push(1, [
          post(23, {'missing': 2}),
        ]);
        store.dispatch(SelectChat(chat));
        await t.pumpAndSettle();
        final list = find.descendant(
          of: find.byType(Log),
          matching: find.byType(ListView),
        );
        final scroll = t.widget<ListView>(list).controller!;
        scroll.jumpTo(0);
        await t.pumpAndSettle();
        const plural = '2 earlier messages from this device not received';
        await t.scrollUntilVisible(
          find.text(plural),
          150,
          scrollable: find
              .descendant(of: list, matching: find.byType(Scrollable))
              .first,
        );
        await t.pumpAndSettle();
        expect(find.bySemanticsLabel(plural), findsOneWidget);
        final anchor = find.text('Message 23!', findRichText: true);
        final top = t.getTopLeft(anchor).dy;
        expect(store.state.conv(chat).atEnd, isFalse);
        final copies = <String>[];
        t.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          SystemChannels.platform,
          (call) async {
            if (call.method == 'Clipboard.setData') {
              copies.add(call.arguments['text']);
            }
            return null;
          },
        );
        await drag(t, glyph(t, anchor, 0), glyph(t, anchor, 10));
        await copy(t);
        expect(copies.single, contains('essage'));
        push(2, [
          post(21),
          post(23, {'missing': 1}),
        ]);
        await t.pumpAndSettle();
        expect(find.text(plural), findsNothing);
        expect(
          find.text('1 earlier message from this device not received'),
          findsOneWidget,
        );
        expect(t.getTopLeft(anchor).dy, closeTo(top, 0.01));
        push(3, [post(21), post(22), post(23)]);
        await t.pumpAndSettle();
        expect(find.textContaining('not received'), findsNothing);
        expect(t.getTopLeft(anchor).dy, closeTo(top, 0.01));
        await copy(t);
        expect(copies, [copies.first, copies.first]);
        expect(wire.ops('submit'), isEmpty);
      },
    );

    testWidgets(
      'always-on storage shows pressure and withdraws stale coverage at $width',
      (tester) async {
        final wire = Wire(ReferenceMachine())..hold = true;
        final store = await pumpApp(tester, core: wire, size: Size(width, 640));
        void report(int rev, String state, String status) {
          store.dispatch(
            _view(
              rev: rev,
              sharing: 0,
              stored: 0,
              alwaysOn: {
                'state': state,
                'conflict': false,
                'stores': [
                  {
                    'device': _third,
                    'status': status,
                    if (status == 'almost_full') ...{
                      'used': 90000000,
                      'limit': 100000000,
                    },
                  },
                ],
              },
            ),
          );
        }

        report(1, 'covered', 'almost_full');
        store.dispatch(const OpenCouriers());
        await tester.pumpAndSettle();
        expect(
          find.textContaining('Almost full · At least 90 MB of 100 MB used'),
          findsOneWidget,
        );
        expect(
          find.textContaining('confirmed for each eligible DM'),
          findsOneWidget,
        );
        report(2, 'waiting', 'offline');
        await tester.pumpAndSettle();
        expect(find.textContaining('91 MB'), findsNothing);
        expect(
          find.textContaining('confirmed for each eligible DM'),
          findsNothing,
        );
        expect(find.text('Waiting for an always-on copy'), findsOneWidget);
        expect(find.textContaining('· Offline'), findsOneWidget);
        expect(wire.ops('set_history_sharing'), isEmpty);
      },
    );
    testWidgets(
      'turning off history sharing keeps copies until reviewed at $width',
      (tester) async {
        final wire = Wire(ReferenceMachine())..hold = true;
        final store = await pumpApp(tester, core: wire, size: Size(width, 640));
        final couriers = width > 1000 ? true : null;
        store.dispatch(
          _view(
            couriers: couriers,
            sharing: 100000000,
            stored: 2000000,
            partial: true,
          ),
        );
        store.dispatch(const OpenCouriers());
        await tester.pumpAndSettle();
        expect(find.text('2 MB of 100 MB used'), findsOneWidget);
        expect(
          find.textContaining('Some earlier DMs are missing'),
          findsOneWidget,
        );
        await tester.ensureVisible(find.text('Off'));
        await tester.tap(find.text('Off'));
        await tester.pumpAndSettle();
        expect(wire.ops('set_history_sharing').single['bytes'], 0);
        expect(wire.ops('free_history_copies'), isEmpty);
        final dialog = switch (store.state.dialog) {
          CourierDialog d => d,
          _ => throw StateError('Missing storage settings'),
        };
        store.dispatch(
          _view(
            rev: 2,
            seq: wire.seqs('set_history_sharing').single,
            couriers: couriers,
            sharing: 0,
            stored: 2000000,
            copies: _sam,
          ),
        );
        await tester.pumpAndSettle();
        expect(
          find.textContaining('Some earlier DMs are missing'),
          findsNothing,
        );
        expect(
          find.textContaining('Members may lose a backup copy.'),
          findsOneWidget,
        );
        store.dispatch(
          _view(
            rev: 3,
            couriers: couriers,
            sharing: 0,
            stored: 1000000,
            copies: _other,
          ),
        );
        store.dispatch(FreeHistoryCopies(dialog, _sam));
        expect(wire.ops('free_history_copies'), isEmpty);
        await tester.pumpAndSettle();
        final free = find.text('Free 1 MB of stored copies');
        await tester.ensureVisible(free);
        await tester.tap(free);
        await tester.pumpAndSettle();
        expect(wire.ops('free_history_copies').single['review'], _other);
        expect(wire.ops('set_courier'), isEmpty);
        store.dispatch(
          _view(
            rev: 4,
            seq: wire.seqs('free_history_copies').single,
            couriers: couriers,
            sharing: 0,
            stored: 0,
          ),
        );
        await tester.pumpAndSettle();
        expect(free, findsNothing);
        expect(find.textContaining('0 MB stored.'), findsOneWidget);
      },
    );
    testWidgets(
      'courier choices preserve drafts and wait for storage at $width',
      (tester) async {
        final wire = Wire(ReferenceMachine())..hold = true;
        final store = await pumpApp(tester, core: wire, size: Size(width, 640));
        store.dispatch(_view(couriers: true));
        store.dispatch(const SelectChat(_general));
        const text = '/msg "Sam Lee" hello';
        store.dispatch(const DraftChanged(_general, text, 3, 6));
        store.dispatch(const Submit(_general));
        await tester.pumpAndSettle();
        expect(find.textContaining('padded message size'), findsOneWidget);
        expect(find.textContaining('who messages whom'), findsOneWidget);
        expect(wire.ops('submit'), isEmpty);
        final direct = find.text('Send directly only');
        await tester.ensureVisible(direct);
        await tester.tap(direct);
        await tester.pumpAndSettle();
        final seq = wire.seqs('use_couriers').single;
        expect(find.text('Saving…'), findsOneWidget);
        store.dispatch(
          _view(rev: 2, seq: seq, couriers: true, error: 'Disk full'),
        );
        await tester.pumpAndSettle();
        expect(find.text('Disk full'), findsOneWidget);
        store.dispatch(const Escape());
        await tester.pumpAndSettle();
        expect(store.state.conv(_general).draft, text);
        expect(wire.ops('submit'), isEmpty);
        if (width > 1000) {
          await tester.tap(byId('settings'));
          await tester.pumpAndSettle();
          await tester.ensureVisible(byId('courier-settings'));
          await tester.tap(byId('courier-settings'));
        } else {
          store.dispatch(const OpenCouriers());
        }
        await tester.pumpAndSettle();
        final limit = find.text('16 MiB');
        await tester.ensureVisible(limit);
        await tester.tap(limit);
        await tester.pumpAndSettle();
        expect(wire.ops('set_courier').single['bytes'], 16 << 20);
        expect(find.text('Storage off'), findsOneWidget);
        store.dispatch(
          _view(
            rev: 3,
            couriers: true,
            seq: wire.seqs('set_courier').single,
            budget: 16 << 20,
          ),
        );
        await tester.pumpAndSettle();
        expect(find.text('0 B of 16 MiB used'), findsOneWidget);
        expect(store.state.core.couriersDisclosed, isFalse);
      },
    );
  }

  property('a retired DM cannot be resent from a row or a recovered draft', (
    tc,
  ) {
    final sent = step(
      _type(_start(), '/msg $_sam hello'),
      const Submit(_general),
    );
    final post = sent.state.pending.values.single;
    final chat = post.chat;
    const reason = 'Delivery may already have occurred.';
    final status = tc.draw(sampled(['rejected', 'unconfirmed', 'queued']));
    final row = Row(
      chat: chat,
      id: post.id,
      author: localMember,
      text: 'hello',
      status: status,
      reason: reason,
      undeliverable: true,
      eventId: '5' * 64,
    );
    final view = _view(
      rev: 2,
      history: true,
      rows: [row],
      blocked: tc.draw(booleans()),
      removed: tc.draw(booleans()),
    );
    final state = step(sent.state, view).state;
    final received = state.rowsOf(chat).single;
    expect(deliveryLabel(received), reason);
    expect(state.canReleasePost(post), isFalse);
    expect(state.canRetry(received), isFalse);
    expect(
      step(state, RetrySend(chat, post.id, eventId: row.eventId)).effects,
      isEmpty,
    );
    state.conv(chat).composer = post.copy;
    final retry = step(state, Submit(chat));
    expect(retry.effects.whereType<SendCommand>(), isEmpty);
    expect(retry.state.conv(chat).draft, 'hello');
    // A blocked or removed thread already disables the submit action.
    if (state.canSendText(chat)) {
      expect(
        retry.state.conv(chat).commandError,
        contains('cannot be retried'),
      );
    }
  });

  property('a command can only address the account originally named', (tc) {
    final query = tc.draw(booleans());
    final target = tc.draw(sampled(['@Sam Lee', 'SAM LEE', _sam, '@$_sam']));
    final byId = target.contains(_sam);
    final command = query ? '/query "$target"' : '/msg "$target"';
    final typed = _type(_start(), command);
    final removed = tc.draw(booleans());
    final renamed = tc.draw(booleans());
    final taken = tc.draw(booleans());
    final paused = tc.draw(booleans());
    final blocked = tc.draw(booleans());
    final updated = step(
      typed,
      _view(
        rev: 2,
        removed: removed,
        name: renamed ? 'River' : 'Sam Lee',
        other: taken ? 'Sam Lee' : 'Zoe',
        paused: paused,
        blocked: blocked,
        history: tc.draw(booleans()),
      ),
    ).state;
    final text = query ? command : '$command only for Sam';
    final result = step(_type(updated, text), const Submit(_general));
    final sends = result.effects.whereType<SendCommand>();
    final valid =
        !removed &&
        !blocked &&
        (byId || !renamed && !taken) &&
        (query || !paused);
    expect(result.state.activeChat, valid ? '@$_sam' : _general);
    expect(result.state.dialog, isNull);
    expect(
      result.state.conv(_general).commandError,
      valid ? isNull : isNotEmpty,
    );
    expect(result.state.conv(_general).draft, valid ? '' : text);
    if (valid && !query) {
      expect(sends.single.command.args['chat'], '@$_sam');
      expect(sends.single.command.args['text'], 'only for Sam');
    } else {
      expect(sends, isEmpty);
    }
  });

  property('Friends rechecks both ends of a selection before opening', (tc) {
    var s = _type(_start(), 'public draft');
    s = step(s, const OpenMembers(friends: true)).state;
    final scope = s.memberScope;
    s = step(s, const FilterMembers('Sam')).state;
    final removed = tc.draw(booleans());
    final blocked = tc.draw(booleans());
    final differentLocal = tc.draw(booleans());
    final paused = tc.draw(booleans());
    s = step(
      s,
      _view(
        rev: 2,
        removed: removed,
        blocked: blocked,
        name: 'River',
        other: 'Sam Lee',
        paused: paused,
      ),
    ).state;
    final selection = differentLocal
        ? (profile: scope.profile, localAccount: _other)
        : scope;
    final result = step(s, MessageMember(selection, _sam));
    final valid = !removed && !blocked && !differentLocal;
    expect(result.effects.whereType<SendCommand>(), isEmpty);
    expect(result.state.inFriends, !valid);
    expect(result.state.activeChat, valid ? '@$_sam' : _general);
    expect(result.state.conv(_general).draft, 'public draft');
    if (valid) {
      expect(result.state.canSendText('@$_sam'), !paused);
    } else {
      expect(
        result.state.dialog,
        isA<MembersDialog>().having((d) => d.query, 'query', 'Sam'),
      );
      expect(step(result.state, const Escape()).state.activeChat, _general);
    }
  });

  test('member actions check current membership and reviewed blocks', () {
    final open = step(_start(), const OpenMembers()).state;
    final block = SetDmBlock(open.memberScope, _sam, blocked: true);
    final message = MessageMember(open.memberScope, _sam);
    final preview = step(open, block);
    expect(preview.effects, isEmpty);
    ConfirmBlocks confirm(UiState s) {
      final d = s.dialog;
      if (d is MembersDialog && d.review != null) {
        return ConfirmBlocks(d.review!);
      }
      throw StateError('Expected review');
    }

    final send = step(
      preview.state,
      confirm(preview.state),
    ).effects.whereType<SendCommand>().single;
    expect(send.command.op, 'set_dm_block');
    expect(send.command.args, {'account': _sam, 'blocked': true});
    final blocked = step(open, _view(rev: 2, blocked: true)).state;
    final removed = step(open, _view(rev: 2, removed: true)).state;
    for (final state in [removed, blocked]) {
      expect(step(state, block).effects, isEmpty);
      expect(step(state, message).state.activeChat, _general);
    }
    final unblock = step(
      blocked,
      SetDmBlock(open.memberScope, _sam, blocked: false),
    );
    expect(unblock.effects, isEmpty);
    expect(step(unblock.state, confirm(unblock.state)).effects, hasLength(1));
    final chat = step(open, message).state;
    expect(chat.numbers['@$_sam'], isNotNull);
    final delivered = step(chat, _view(rev: 2, history: true)).state;
    expect(delivered.numbers, chat.numbers);
    expect(delivered.dms.single.id, '@$_sam');
  });

  property('only the current recovery review can release a fence', (tc) {
    final bulk = tc.draw(booleans());
    final changed = tc.draw(booleans());
    final replaced = bulk && tc.draw(booleans());
    final cancel = tc.draw(booleans());
    final token = '8' * 64;
    final view = '9' * 64;
    var state = _type(_start(), 'draft');
    state = step(
      state,
      _view(rev: 2, review: token, fenced: true, returned: view),
    ).state;
    state = step(state, OpenMembers(friends: tc.draw(booleans()))).state;
    final action = bulk
        ? ReviewRecovery(state.memberScope, view: view)
        : SetDmBlock(state.memberScope, _sam, blocked: false);
    final preview = step(state, action);
    expect(preview.effects, isEmpty);
    final d = preview.state.dialog;
    if (d is! MembersDialog || d.review == null) fail('Missing review');
    final confirm = ConfirmBlocks(d.review!);
    state = step(
      preview.state,
      _view(
        rev: 3,
        review: changed ? '7' * 64 : token,
        fenced: true,
        returned: replaced ? '6' * 64 : view,
      ),
    ).state;
    if (cancel) state = step(state, const Escape()).state;
    final result = step(state, confirm);
    final valid = !cancel && !changed && !replaced;
    expect(result.effects, hasLength(valid ? 1 : 0));
    expect(result.state.conv(_general).draft, 'draft');
    expect(result.state.canMessage(_sam), isFalse);
    if (valid) {
      final sent = result.effects.whereType<SendCommand>().single;
      expect(sent.command.op, bulk ? 'apply_dm_baseline' : 'set_dm_block');
      expect(sent.command.args['review'], token);
      if (bulk) expect(sent.command.args['view'], view);
      expect(step(result.state, confirm).effects, isEmpty);
      final pushed = step(result.state, _view(rev: 4)).state;
      expect(pushed.canMessage(_sam), isFalse);
      final refused = step(
        pushed,
        _view(
          rev: 5,
          seq: sent.seq,
          error: 'Storage unavailable',
          fenced: true,
          review: token,
        ),
      ).state;
      expect(refused.canMessage(_sam), isFalse);
      expect(
        refused.dialog,
        isA<MembersDialog>().having(
          (d) => d.error,
          'error',
          'Storage unavailable',
        ),
      );
    }
  });

  test(
    'a returned list must identify exactly the active fences it would lift',
    () {
      final base = _view(
        review: '8' * 64,
        fenced: true,
        returned: '9' * 64,
      ).snapshot.toJson();
      for (final ids in [
        <String>[],
        [_sam, _sam],
        [_other],
        [_own],
      ]) {
        expect(
          () => Snapshot.fromJson({
            ...base,
            'block_return': {
              'view': '9' * 64,
              'unblock': ids,
              'keep': <String>[],
            },
          }),
          throwsFormatException,
        );
      }
    },
  );

  test('an overtaken success cannot confirm a stale or foreign review', () {
    final initial = step(_start(), const OpenMembers()).state;
    final preview = step(
      initial,
      SetDmBlock(initial.memberScope, _sam, blocked: true),
    ).state;
    final review = (preview.dialog as MembersDialog).review!;
    final saving = step(preview, ConfirmBlocks(review));
    final seq = saving.effects.whereType<SendCommand>().single.seq;
    final success = _view(rev: 2, seq: seq, blocked: true);
    final newer = step(saving.state, _view(rev: 3)).state;
    final stale = step(newer, success).state;
    expect(stale.savingBlocks, isFalse);
    expect(
      (stale.dialog as MembersDialog).error,
      'Block settings changed. Review them again.',
    );
    expect(stale.core.dmBlocked(_sam), isFalse);
    final changed = step(saving.state, _view(rev: 3, owner: 'e' * 64)).state;
    final after = step(changed, success).state;
    expect(after.savingBlocks, isFalse);
    final dialog = after.dialog as MembersDialog;
    expect(dialog.scope, after.memberScope);
    expect(dialog.saved, isFalse);
    expect(dialog.review, isNull);
    expect(dialog.error, isNull);
    final stopped = step(saving.state, _view(rev: 3, network: 'f' * 64)).state;
    final closed = step(stopped, success).state;
    expect(closed.coreStopped, isNotNull);
    expect(closed.savingBlocks, isFalse);
    expect(closed.dialog, isNull);
  });

  test(
    'checking permits a block but refuses an unblock and stale recovery',
    () {
      final token = '8' * 64;
      final initial = step(_start(), const OpenMembers()).state;
      UiState checking(String source, {bool blocked = false}) => step(
        initial,
        _view(
          rev: 2,
          checking: true,
          review: token,
          source: source,
          blocked: blocked,
        ),
      ).state;
      final ready = checking('unavailable');
      final missing = ready.core.toJson()..remove('block_sources');
      expect(Snapshot.fromJson(missing).canContinueBlocks, isFalse);
      expect(
        () => Snapshot.fromJson({
          ...missing,
          'block_sources': {_phone: 'unavailable'},
        }),
        throwsFormatException,
      );
      final action = ReviewRecovery(ready.memberScope);
      final preview = step(ready, action).state;
      final review = (preview.dialog as MembersDialog).review!;
      for (final status in ['checking', 'future']) {
        final changed = step(
          preview,
          _view(rev: 3, checking: true, review: token, source: status),
        ).state;
        expect((changed.dialog as MembersDialog).review, isNull);
        expect(step(changed, ConfirmBlocks(review)).effects, isEmpty);
        expect(
          (step(changed, action).state.dialog as MembersDialog).review,
          isNull,
        );
      }
      final block = SetDmBlock(ready.memberScope, _sam, blocked: true);
      final consent = step(checking('checking'), block).state;
      final send = step(
        consent,
        ConfirmBlocks((consent.dialog as MembersDialog).review!),
      );
      expect(
        send.effects.whereType<SendCommand>().single.command.args['blocked'],
        true,
      );
      final unblock = SetDmBlock(ready.memberScope, _sam, blocked: false);
      final refused = step(checking('checking', blocked: true), unblock);
      expect((refused.state.dialog as MembersDialog).review, isNull);
      expect(refused.effects, isEmpty);
    },
  );

  testWidgets(
    'stop only the displayed wait and require separate recovery consent',
    (tester) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(
        tester,
        core: wire,
        size: const Size(360, 640),
      );
      final review = '7' * 64;
      final first = '1' * 64;
      final second = '2' * 64;
      void update(int rev, String? wait) => store.dispatch(
        _view(
          rev: rev,
          checking: true,
          review: review,
          source: wait == null ? 'unavailable' : 'checking',
          wait: wait,
        ),
      );
      update(1, first);
      store.dispatch(const OpenMembers());
      await tester.pumpAndSettle();
      final stale = StopBlockWait(store.state.memberScope, _sibling, first);
      update(2, second);
      store.dispatch(stale);
      await tester.pumpAndSettle();
      expect(wire.ops('stop_block_wait'), isEmpty);
      final stop = byId('stop-block-wait:$_sibling');
      await tester.tap(stop);
      await tester.pumpAndSettle();
      expect(wire.ops('stop_block_wait').single, containsPair('wait', second));
      expect(
        wire.ops('stop_block_wait').single,
        containsPair('endpoint', _sibling),
      );
      expect(byId('review-recovery'), findsNothing);
      update(3, null);
      await tester.pumpAndSettle();
      expect(stop, findsNothing);
      expect(byId('review-recovery'), findsOneWidget);
      expect(wire.ops('continue_dm_recovery'), isEmpty);
      expect(store.state.core.directMessages, isFalse);
    },
  );

  testWidgets(
    'show sibling coverage separately from routes and pending blocks',
    (tester) async {
      final wire = Wire(ReferenceMachine())..hold = true;
      final store = await pumpApp(tester, core: wire);
      final token = '7' * 64;
      var rev = 0;
      void update(String source) => store.dispatch(
        _view(
          rev: ++rev,
          checking: true,
          review: token,
          source: source,
          pending: true,
        ),
      );
      update('checking');
      store.dispatch(const OpenMembers());
      await tester.pumpAndSettle();
      expect(byId('review-recovery'), findsNothing);
      await tester.tap(byId('member:$_sam'));
      await tester.pumpAndSettle();
      expect(find.textContaining('Checking block settings…'), findsNWidgets(2));
      expect(byId('unblock-member:$_sam'), findsNothing);
      expect(byId('message-member:$_sam'), findsNothing);
      for (final (status, label) in [
        ('future', 'Block sync status unknown'),
        ('unsupported', 'Update needed to sync blocks'),
        ('incomplete', 'Block list incomplete'),
        ('unavailable', 'Unavailable'),
      ]) {
        update(status);
        await tester.pumpAndSettle();
        expect(find.text('Other device · $label'), findsOneWidget);
        expect(
          byId('review-recovery'),
          status == 'future' ? findsNothing : findsOneWidget,
        );
      }
    },
  );

  testWidgets('cancel from a fenced conversation returns to that DM', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    store.dispatch(_view(history: true, fenced: true, review: '7' * 64));
    store.dispatch(SelectChat('@$_sam'));
    await tester.pumpAndSettle();
    await tester.tap(
      find.text('Blocked after reset: unblock to message').hitTestable().first,
    );
    await tester.pumpAndSettle();
    expect(find.text('Unblock \u2068Sam Lee\u2069?'), findsOneWidget);
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull);
    expect(store.state.activeChat, '@$_sam');
    expect(wire.ops('set_dm_block'), isEmpty);
    store.dispatch(_view(rev: 2, history: true, blocked: true));
    store.dispatch(const OpenMembers());
    await tester.pumpAndSettle();
    await tester.tap(byId('member:$_sam'));
    await tester.pumpAndSettle();
    await tester.tap(byId('unblock-member:$_sam'));
    await tester.pumpAndSettle();
    expect(find.textContaining('on this device only.'), findsOneWidget);
  });

  for (final width in [360.0, 1200.0]) {
    testWidgets(
      'partial recovery preserves chat and requires confirmation at $width',
      (tester) async {
        final wire = Wire(ReferenceMachine())..hold = true;
        final store = await pumpApp(tester, core: wire, size: Size(width, 640));
        final token = '7' * 64;
        store.dispatch(_view(checking: true, review: token));
        store.dispatch(const SelectChat(_general));
        store.dispatch(const DraftChanged(_general, 'draft', 3, 3));
        store.dispatch(const OpenMembers());
        await tester.pumpAndSettle();
        Future<void> tap(String id) async {
          final target = byId(id);
          await tester.ensureVisible(target);
          await tester.pumpAndSettle();
          await tester.tap(target);
          await tester.pumpAndSettle();
        }

        await tap('review-recovery');
        expect(find.textContaining('Anyone whose settings'), findsOneWidget);
        final title = tester
            .getSemantics(byId('block-review-title'))
            .getSemanticsData();
        expect(title.flagsCollection.isHeader, isTrue);
        expect(title.flagsCollection.isLiveRegion, isTrue);
        expect(
          Focus.of(tester.element(find.text('Cancel'))).hasPrimaryFocus,
          isTrue,
        );
        expect(wire.ops('continue_dm_recovery'), isEmpty);
        await tester.tap(find.text('Cancel'));
        await tester.pumpAndSettle();
        expect(wire.ops('continue_dm_recovery'), isEmpty);
        await tap('review-recovery');
        await tap('confirm-block-settings');
        final seq = wire.seqs('continue_dm_recovery').single;
        expect(wire.ops('continue_dm_recovery').single['review'], token);
        expect(find.text('Saving block settings…'), findsOneWidget);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(find.text('Saving block settings…'), findsOneWidget);
        store.dispatch(
          _view(
            rev: 2,
            seq: seq,
            fenced: true,
            review: '8' * 64,
            returned: '9' * 64,
          ),
        );
        await tester.pumpAndSettle();
        expect(store.state.canMessage(_sam), isFalse);
        await tap('review-recovery');
        expect(
          find.textContaining('1 person will be unblocked'),
          findsOneWidget,
        );
        expect(find.textContaining('Sam Lee'), findsOneWidget);
        await tap('confirm-block-settings');
        expect(wire.ops('apply_dm_baseline').single['view'], '9' * 64);
        expect(store.state.conv(_general).draft, 'draft');
        expect(store.state.activeChat, _general);
      },
    );
  }

  test('a withdrawn member cannot receive a pending or restored draft', () {
    final sent = step(
      _type(_start(), '/msg "$_sam" hello'),
      const Submit(_general),
    );
    final pending = sent.state.pending.values.single;
    final id = pending.chat;
    expect(sent.state.canReleasePost(pending), isTrue);
    final typed = step(sent.state, DraftChanged(id, 'private', 3, 5)).state;
    final removed = step(
      typed,
      _view(rev: 2, removed: true, history: true),
    ).state;
    expect(removed.canReleasePost(pending), isFalse);
    expect(removed.dms.single.id, id);
    final blocked = step(removed, Submit(id));
    expect(blocked.effects, isEmpty);
    expect(blocked.state.conv(id).composer, typed.conv(id).composer);
  });

  test(
    'discovery aliases, self, device IDs and partial names cannot address DMs',
    () {
      for (final target in [
        'Ｓam Lee',
        'Sam',
        'Public name',
        'Me',
        _own,
        _phone,
      ]) {
        final text = '/msg "$target" hello';
        final result = step(_type(_start(), text), const Submit(_general));
        expect(result.effects, isEmpty, reason: target);
        expect(result.state.dms, isEmpty);
        expect(result.state.conv(_general).draft, text);
      }
    },
  );
}
