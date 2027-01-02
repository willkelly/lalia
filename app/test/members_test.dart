import 'package:flutter/gestures.dart' show kPrimaryButton, kSecondaryButton;
import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/members.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/person_row.dart';

import 'scale_test.dart' show checkFit;
import 'support/app.dart';
import 'support/room.dart' show pressKey;
import 'support/wire.dart';

final _local = 'a' * 64;
final _own = '1' * 64;
final _phone = 'b' * 64;
final _laptop = 'c' * 64;
final _sam = '2' * 64;
final _other = '22222222${'3' * 56}';
final _unknown = 'd' * 64;
final _query = find.descendant(
  of: byId('members-query'),
  matching: find.byType(TextField),
);

CoreSnapshot _snapshot({
  int rev = 1,
  bool linked = true,
  bool direct = false,
  String name = 'Sam',
  String? labelKey,
  String otherName = 'sam',
  String phoneName = 'Older name',
  int? count,
  Map<String, String>? members,
  List<Object?> rows = const [],
}) => CoreSnapshot(
  Snapshot.fromJson({
    'rev': rev,
    'network_id': '0' * 64,
    'local_endpoint': _local,
    'online': linked,
    if (direct) 'direct_messages': true,
    'network_member_count': ?count,
    'network_members': ?members,
    'network_names': {
      _local: {'account': _own, 'self_name': 'Em'},
      'f' * 64: {'account': _own, 'self_name': 'Em'},
      _phone: {'account': _sam, 'self_name': phoneName},
      _laptop: {
        'account': _sam,
        'local_label': name,
        'collision_key': ?labelKey,
      },
      'e' * 64: {'account': _other, 'self_name': otherName},
      _unknown: {'self_name': 'sam'},
    },
    'routes': {
      _phone: {'status': linked ? 'online' : 'offline', 'path': 'relay'},
      _laptop: {'status': 'offline'},
    },
    'chats': [generalChannel.toJson()],
    'rows': rows,
  }),
);

Future<void> _open(WidgetTester tester) async {
  await tester.ensureVisible(byId('members'));
  await tester.pumpAndSettle();
  await tester.tap(byId('members'));
  await tester.pumpAndSettle();
  expect(textIn('dialog', 'Members'), findsOneWidget);
  expect(exposedIds(tester), contains('members-dialog'));
  expect(exposedIds(tester), contains('members-query'));
  expect(exposedIds(tester), isNot(contains('sidebar')));
  expect(tester.widget<TextField>(_query).focusNode!.hasPrimaryFocus, isTrue);
}

void main() {
  test('only current devices contribute to the best live route', () {
    const paths = ['direct', 'relay', 'unreported', 'offline', 'unknown'];
    for (final phone in paths) {
      for (final laptop in paths) {
        for (final remove in [false, true]) {
          final live = [if (!remove) phone, laptop];
          final state = step(
            UiState(clientId: 'test'),
            CoreSnapshot(
              Snapshot.fromJson({
                'rev': 1,
                'online': true,
                'network_id': '0' * 64,
                'local_endpoint': _local,
                'direct_messages': true,
                'network_members': {
                  _local: _own,
                  if (!remove) _phone: _sam,
                  _laptop: _sam,
                },
                'routes': {
                  for (final (id, path) in [(_phone, phone), (_laptop, laptop)])
                    id: {
                      'status': switch (path) {
                        'offline' || 'unknown' => path,
                        _ => 'online',
                      },
                      'path': path,
                    },
                },
                'chats': [generalChannel.toJson()],
                'rows': <Object?>[],
              }),
            ),
          ).state;
          final expected = live.contains('direct')
              ? Presence.direct
              : live.contains('relay')
              ? Presence.relay
              : live.contains('unreported')
              ? Presence.online
              : live.contains('unknown')
              ? Presence.unknown
              : Presence.inactive;
          expect(state.directPresence('@$_sam'), expected);
          final stopped = step(state, const CoreStopped('Disconnected')).state;
          expect(stopped.directPresence('@$_sam'), Presence.unknown);
          expect(state.directPresence('@$_sam'), expected);
        }
      }
    }
  });

  for (final width in [360.0, 1280.0]) {
    testWidgets(
      'Members preserves chat focus, selection and devices at $width',
      (tester) async {
        final wire = Wire(ReferenceMachine())..hold = true;
        final store = await pumpApp(tester, core: wire, size: Size(width, 720));
        final roster = {_local: _own, _phone: _sam, _laptop: _sam};
        store.dispatch(_snapshot(direct: true, members: roster));
        store.dispatch(const SelectChat('#general'));
        store.dispatch(const DraftChanged('#general', 'unfinished', 7, 2));
        await tester.pumpAndSettle();
        final draft = store.state.conv('#general').composer;
        for (final exit in ['close', 'escape', 'message']) {
          if (width == 360) store.dispatch(const DrawerChanged(true));
          await tester.pumpAndSettle();
          await _open(tester);
          expect(exposedIds(tester), isNot(contains('compose:#general')));
          expect(
            tester.widget<TextField>(_query).focusNode!.hasPrimaryFocus,
            isTrue,
            reason: 'the search field has the keyboard',
          );
          await tester.enterText(_query, 'sam');
          await tester.pumpAndSettle();
          expect(find.text('1 match'), findsOneWidget);
          await click(tester, byId('member-details:$_sam'));
          await tester.pumpAndSettle();
          expect(find.text(_sam), findsOneWidget);
          expect(find.text(_phone), findsOneWidget);
          expect(find.text(_laptop), findsOneWidget);
          checkFit(tester, 'expanded Members at $width');
          switch (exit) {
            case 'close':
              await click(tester, byHint('Close'));
            case 'escape':
              await pressKey(tester, LogicalKeyboardKey.escape);
            case 'message':
              await click(tester, byId('member:$_sam'));
          }
          await tester.pumpAndSettle();
          expect(typingIn(tester), [exit == 'message' ? '@$_sam' : '#general']);
          expect(store.state.conv('#general').composer, draft);
          expect(wire.ops('submit'), isEmpty);
        }
        expect(textIn('sidebar', 'CONNECTED'), findsNothing);
      },
    );
  }

  testWidgets('Members at 3× follows membership and stops offering actions', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire, size: const Size(320, 480));
    final roster = {_local: _own, _phone: _sam};
    store.dispatch(_snapshot(members: roster, direct: true, phoneName: 'Sam'));
    store.dispatch(const SelectChat('#general'));
    await tester.pumpAndSettle();
    store.dispatch(const DrawerChanged(true));
    await tester.pumpAndSettle();
    await _open(tester);
    await tester.enterText(_query, 'Sam');
    await tester.pumpAndSettle();
    final message = byId('member:$_sam');
    await tester.ensureVisible(message);
    await tester.pumpAndSettle();
    expect(message.hitTestable(), findsOneWidget);
    expectButtonName(
      tester,
      byId('member-details:$_sam'),
      'Show details of ${store.state.memberName(_phone)}',
    );
    checkFit(tester, 'Members search at 3×');
    store.dispatch(_snapshot(rev: 2, members: {_local: _own}, direct: true));
    await tester.pumpAndSettle();
    expect(message, findsNothing);
    expect(find.text('No matches. Try a name or ID.'), findsOneWidget);
    store.dispatch(
      _snapshot(rev: 3, members: roster, direct: true, phoneName: 'Sam'),
    );
    await tester.pumpAndSettle();
    expect(message, findsOneWidget);
    store.dispatch(const CoreStopped('Disconnected'));
    await tester.pumpAndSettle();
    await click(tester, message);
    await tester.pumpAndSettle();
    expect(store.state.dialog, isA<MembersDialog>());
    expect(store.state.activeChat, '#general');
    expect(find.text('Last known accounts'), findsNothing);
    await tester.enterText(_query, '');
    await tester.pumpAndSettle();
    expect(find.text('Last known accounts'), findsOneWidget);
  });

  testWidgets('a click in People writes to that person, and never to me', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    void members(Map<String, String> who, int rev) =>
        store.dispatch(_snapshot(rev: rev, direct: true, members: who));
    members({_local: _own, _phone: _sam}, 1);
    store.dispatch(const SelectChat('#general'));
    await tester.pumpWidget(
      MaterialApp(
        home: ListenableBuilder(
          listenable: store,
          builder: (_, _) => PeopleColumn(
            state: store.state,
            dispatch: store.dispatch,
            fold: const SizedBox(),
          ),
        ),
      ),
    );
    final sam = byId('people:$_sam');
    await tester.tap(sam);
    expect(store.state.activeChat, '@$_sam');
    expect(store.state.items.map((i) => i.chat), ['@$_sam']);
    expect(store.state.dialog, isNull);

    store.dispatch(const SelectChat('#general'));
    await tester.pump();
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.tap(sam);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    expect(store.state.items.map((i) => i.chat), ['#general', '@$_sam']);

    // The same from the keyboard.
    final place = tester.getRect(sam);
    final tile = find.byWidgetPredicate(
      (w) => w is ListTile && tester.getRect(find.byWidget(w)) == place,
    );
    final focus = Focus.of(
      tester.element(
        find.descendant(of: tile, matching: find.byType(Text)).first,
      ),
    );
    for (final (key, beside) in [
      (LogicalKeyboardKey.enter, true),
      (LogicalKeyboardKey.contextMenu, false),
    ]) {
      store.dispatch(const SelectChat('#general'));
      await tester.pump();
      focus.requestFocus();
      await tester.pump();
      if (beside) await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      await tester.sendKeyEvent(key);
      if (beside) await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      expect(store.state.dialog, beside ? isNull : isA<MembersDialog>());
      expect(store.state.activeChat, beside ? '@$_sam' : '#general');
      store.dispatch(const Escape());
      await tester.pump();
    }

    for (final (target, button) in [
      (sam, kSecondaryButton),
      (byId('people:$_own'), kPrimaryButton),
    ]) {
      store.dispatch(const SelectChat('#general'));
      await tester.pump();
      await tester.tap(target, buttons: button);
      expect(store.state.dialog, isA<MembersDialog>());
      expect(store.state.activeChat, '#general');
      store.dispatch(const Escape());
      await tester.pump();
    }
    expect(wire.ops('submit'), isEmpty);
  });

  testWidgets('a connected person is one click away from a message', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    final chat = '4' * 64;
    PeerRoute route() =>
        PeerRoute.fromJson({'status': 'online', 'path': 'direct'});
    void tell(int rev, Map<String, String>? members) => store.dispatch(
      CoreSnapshot(
        Snapshot(
          rev: rev,
          online: true,
          networkId: '0' * 64,
          localEndpoint: _local,
          defaultChat: generalChannel.id,
          chats: [
            generalChannel,
            Chat(id: chat, name: 'Sam', kind: 'dm', person: _sam),
          ],
          rows: const [],
          networkMembers: members,
          routes: {_phone: route(), _unknown: route()},
          extensions: const {'private_chats': true},
        ),
      ),
    );
    tell(1, {_local: _own, _phone: _sam});
    store.dispatch(const SelectChat('#general'));
    await tester.pumpAndSettle();
    final sam = byId('connected:$_sam');
    await tester.tap(sam);
    await tester.pumpAndSettle();
    expect(store.state.items.map((i) => i.chat), [chat]);

    final focus = Focus.of(
      tester.element(
        find.descendant(of: sam, matching: find.byType(PersonRow)),
      ),
    );
    for (final byKey in [false, true]) {
      store.dispatch(const SelectChat('#general'));
      await tester.pumpAndSettle();
      if (byKey) {
        store.dispatch(CloseItem(chat));
        await tester.pumpAndSettle();
      }
      expect(store.state.items.map((i) => i.chat), ['#general']);
      focus.requestFocus();
      await tester.pump();
      await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      byKey
          ? await tester.sendKeyEvent(LogicalKeyboardKey.enter)
          : await tester.tap(sam);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      await tester.pumpAndSettle();
      expect(store.state.items.map((i) => i.chat), ['#general', chat]);
    }

    // Somebody without a known account cannot be messaged.
    Future<void> details(Finder who, int button, String id) async {
      await tester.tap(who, buttons: button);
      await tester.pumpAndSettle();
      expect(
        store.state.dialog,
        isA<MembersDialog>().having((d) => d.expanded, 'expanded', {id}),
      );
      store.dispatch(const Escape());
      await tester.pumpAndSettle();
    }

    await details(sam, kSecondaryButton, 'member:$_sam');
    tell(2, null);
    await tester.pumpAndSettle();
    await details(
      byId('connected:$_unknown'),
      kPrimaryButton,
      'member-device:$_unknown',
    );
    expect(wire.ops('create_dm'), isEmpty);
  });

  testWidgets('start a message with one account, even with two devices', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    store.dispatch(
      _snapshot(
        direct: true,
        members: {_local: _own, _phone: _sam, _laptop: _sam},
      ),
    );
    store.dispatch(const SelectChat('#general'));
    await tester.pumpAndSettle();
    tester.testTextInput.enterText('public draft');
    await tester.pump();
    await click(tester, byId('new-message'));
    await tester.pumpAndSettle();
    expect(byId('picker:@$_own'), findsNothing);
    expect(byId('picker:@$_other'), findsNothing);
    expect(byId('picker:@$_sam'), findsOneWidget);
    await click(tester, byId('picker:@$_sam'));
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull);
    expect(typingIn(tester), ['@$_sam']);
    expect(store.state.conv('#general').draft, 'public draft');
    expect(wire.ops('submit'), isEmpty);
    final dm = byId('chat:@$_sam');
    expect(tester.getSemantics(dm).label, contains(', online via relay'));
    final shortcut = textIn('chat:@$_sam', '02');
    expect(shortcut, findsOneWidget);
    await alt(tester, LogicalKeyboardKey.digit1);
    expect(typingIn(tester), ['#general']);
    await alt(tester, LogicalKeyboardKey.digit2);
    expect(typingIn(tester), ['@$_sam']);
    store.dispatch(
      _snapshot(
        rev: 2,
        linked: false,
        direct: true,
        members: {_local: _own, _phone: _sam, _laptop: _sam},
      ),
    );
    await tester.pumpAndSettle();
    expect(tester.getSemantics(dm).label, contains(', not connected'));
    expect(shortcut, findsOneWidget);
    await alt(tester, LogicalKeyboardKey.digit1);
    await alt(tester, LogicalKeyboardKey.keyJ);
    expect(shortcut, findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.digit0);
    await tester.sendKeyEvent(LogicalKeyboardKey.digit2);
    await tester.pumpAndSettle();
    expect(typingIn(tester), ['@$_sam']);
    expect(store.state.conv('#general').draft, 'public draft');
    tester.testTextInput.enterText('private');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(wire.ops('submit').single['chat'], '@$_sam');
    expect(wire.ops('submit').single['text'], 'private');
  });

  testWidgets('the header count opens Members without losing the draft', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    store.dispatch(_snapshot(members: {_local: _own, _phone: _sam}, count: 2));
    store.dispatch(const SelectChat('#general'));
    await tester.pumpAndSettle();
    tester.testTextInput.enterText('keep here');
    await tester.pump();
    await click(tester, byId('members:#general'));
    await tester.pumpAndSettle();
    expect(textIn('members-dialog', '2 active members'), findsOneWidget);
    await pressKey(tester, LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(store.state.conv('#general').draft, 'keep here');
    expect(typingIn(tester), ['#general']);
    tester.testTextInput.enterText('keep here too');
    await tester.pump();
    expect(store.state.conv('#general').draft, 'keep here too');
  });

  testWidgets('only network profiles offer Members', (tester) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    expect(byId('members'), findsNothing);
    store.dispatch(
      CoreSnapshot(
        Snapshot.fromJson({
          'rev': 1,
          'online': true,
          'local_endpoint': _local,
          'remote_endpoint': _phone,
          'chats': [safeChannel.toJson()],
          'rows': <Object?>[],
        }),
      ),
    );
    await tester.pumpAndSettle();
    expect(byId('members'), findsNothing);
  });

  testWidgets('an open Members list follows a remote rename in place', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    final members = {_local: _own, _phone: _sam};
    // Avoid the fixture's historical "Sam" namesakes and their ID suffixes.
    CoreSnapshot revision(int rev, String name) => _snapshot(
      rev: rev,
      members: members,
      name: 'Retired laptop',
      phoneName: name,
    );
    store.dispatch(revision(1, 'Older name'));
    await tester.pumpAndSettle();
    await _open(tester);
    final member = byId('member:$_sam');
    final oldName = textIn('member:$_sam', '\u2068Older name\u2069');
    expect(oldName, findsOneWidget);
    final color = tester.widget<Text>(oldName).style!.color;
    await tester.tap(member);
    await tester.pumpAndSettle();
    expect(find.text(_phone), findsOneWidget);

    store.dispatch(revision(2, 'River'));
    await tester.pumpAndSettle();
    expect(oldName, findsNothing);
    final renamed = textIn('member:$_sam', '\u2068River\u2069');
    expect(tester.widget<Text>(renamed).style!.color, color);
    expect(find.text(_phone), findsOneWidget);
    expect(textIn('members-dialog', '2 active members'), findsOneWidget);
  });

  testWidgets('Members distinguishes and finds compatibility namesakes', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    // The second hint lacks an owner. Only the active roster knows the
    // two account codes agree through digit eight.
    store.dispatch(
      _snapshot(
        name: 'Ｓam',
        labelKey: 'sam',
        otherName: 'Former member',
        members: {_local: _own, _laptop: _sam, _unknown: _other},
      ),
    );
    await tester.pumpAndSettle();
    await _open(tester);
    expect(textIn('member:$_sam', '\u2068Ｓam\u2069 · #1'), findsOneWidget);
    expect(textIn('member:$_other', '\u2068sam\u2069 · #2'), findsOneWidget);
    await tester.enterText(_query, 'sa');
    await tester.pumpAndSettle();
    expect(find.text('2 matches'), findsOneWidget);
    await tester.enterText(_query, 'Ｓam');
    await tester.pumpAndSettle();
    expect(find.text('2 matches'), findsOneWidget);
    await tester.enterText(_query, 's\u200bam');
    await tester.pumpAndSettle();
    expect(find.text('2 matches'), findsOneWidget);
    expect(byId('member:$_own'), findsNothing);
  });

  testWidgets('only active devices contribute names, links and IDs', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    final unnamed = '8' * 64;
    final namesake = '88888888${'9' * 56}';
    final members = {
      _local: _own,
      _phone: _sam,
      _laptop: _sam,
      _unknown: _other, // Named endpoint with no owner in network_names.
      '6' * 64: unnamed,
      '7' * 64: namesake,
    };
    store.dispatch(_snapshot(members: members, count: 5));
    await tester.pumpAndSettle();
    expect(textIn('sidebar', 'CONNECTED'), findsOneWidget);
    await _open(tester);
    expect(store.state.dialog, isA<MembersDialog>());
    expect(textIn('members-dialog', '5 active members'), findsOneWidget);
    expect(find.textContaining('former members'), findsNothing);
    expect(textIn('member:$_own', 'You'), findsOneWidget);
    expect(textIn('member:$unnamed', 'Unnamed member #1'), findsOneWidget);
    expect(textIn('member:$namesake', 'Unnamed member #2'), findsOneWidget);
    expect(textIn('member:$_other', '\u2068sam\u2069 · #2'), findsOneWidget);
    expect(
      textIn('member:$_sam', 'Online via relay · 2 devices'),
      findsOneWidget,
    );
    await tester.enterText(_query, 'Sam');
    await tester.pumpAndSettle();
    expect(find.text('2 matches'), findsOneWidget);
    await tester.tap(byId('member:$_sam'));
    await tester.pumpAndSettle();
    expect(textIn('members-dialog', _phone), findsOneWidget);
    expect(textIn('members-dialog', _laptop), findsOneWidget);

    // The old route still reports a connection. The name hints include
    // both devices, even after the last grant for the account goes away.
    members.remove(_phone);
    store.dispatch(_snapshot(rev: 2, members: members));
    await tester.pumpAndSettle();
    expect(textIn('members-dialog', _phone), findsNothing);
    expect(textIn('members-dialog', _laptop), findsOneWidget);
    expect(textIn('member:$_sam', 'Not connected'), findsOneWidget);
    members.remove(_laptop);
    store.dispatch(_snapshot(rev: 3, members: members));
    await tester.pumpAndSettle();
    expect(find.text('1 match'), findsOneWidget);
    expect(byId('member:$_sam'), findsNothing);
    expect(textIn('members-dialog', _laptop), findsNothing);
    await tester.enterText(_query, _phone);
    await tester.pumpAndSettle();
    expect(find.text('No matches. Try a name or ID.'), findsOneWidget);
    await tester.tap(byHint('Clear search'));
    await tester.pumpAndSettle();
    expect(textIn('members-dialog', '4 active members'), findsOneWidget);
    store.dispatch(_snapshot(rev: 4, members: const {}));
    await tester.pumpAndSettle();
    expect(textIn('members-dialog', '0 active members'), findsOneWidget);
    expect(byId('member:$_own'), findsNothing);
    expect(byId('member:$_other'), findsNothing);
    expect(byId('member-device:$_unknown'), findsNothing);
    await pressKey(tester, LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(textIn('sidebar', 'CONNECTED'), findsNothing);
  });

  testWidgets('legacy hints group devices and the dialog suspends reading', (
    tester,
  ) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    store.dispatch(_snapshot(count: 2));
    store.dispatch(const SelectChat('#general'));
    await tester.pumpAndSettle();
    await tester.enterText(composer('#general'), 'keep this draft');
    await _open(tester);
    expect(textIn('members-dialog', '2 active members'), findsOneWidget);
    expect(find.textContaining('former members'), findsOneWidget);
    expect(
      textIn('member:$_own', 'You · Not connected · 2 known devices'),
      findsOneWidget,
    );
    expect(textIn('member:$_sam', '\u2068Sam\u2069 · #1'), findsOneWidget);
    expect(textIn('member:$_other', '\u2068sam\u2069 · #2'), findsOneWidget);
    expect(
      textIn('member:$_sam', 'Online via relay · 2 known devices'),
      findsOneWidget,
    );
    expect(textIn('members-dialog', '\u2068Older name\u2069'), findsNothing);
    expect(textIn('member:$_other', 'Not connected'), findsOneWidget);
    expect(
      textIn('member-device:$_unknown', 'Not connected · Account unknown'),
      findsOneWidget,
    );

    await tester.enterText(_query, '  sAM ');
    await tester.pumpAndSettle();
    expect(find.text('3 matches'), findsOneWidget);
    expect(byId('member:$_own'), findsNothing);
    await tester.enterText(_query, _phone.toUpperCase());
    await tester.pumpAndSettle();
    expect(find.text('1 match'), findsOneWidget);
    await tester.tap(byId('member:$_sam'));
    await tester.pumpAndSettle();
    expect(find.text(_sam), findsOneWidget);
    expect(find.text(_phone), findsOneWidget);
    expect(find.text(_laptop), findsOneWidget);
    expect(find.text('Device ID · Online via relay'), findsOneWidget);
    expect(find.text('Device ID · Link inactive'), findsOneWidget);

    store.dispatch(
      _snapshot(
        rev: 2,
        linked: false,
        rows: [
          Row(
            chat: '#general',
            author: _phone,
            id: 'new',
            text: 'Received behind the dialog',
            status: 'received',
            eventId: '4' * 64,
          ).toJson(),
        ],
      ),
    );
    await tester.pumpAndSettle();
    expect(
      textIn('member:$_sam', 'Not connected · 2 known devices'),
      findsOneWidget,
    );
    expect(find.text('Device ID · Online via relay'), findsNothing);
    expect(store.state.activeChat, '#general');
    expect(store.state.conv('#general').unread, 1);
    expect(wire.ops('displayed'), isEmpty);
    await tester.tap(byHint('Clear search'));
    await tester.pumpAndSettle();
    expect(find.text('Active member count unavailable'), findsOneWidget);
    expect(store.state.conv('#general').unread, 1);
    await pressKey(tester, LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(byId('members-dialog'), findsNothing);
    expect(store.state.conv('#general').unread, 0);
    expect(typingGoesTo(tester, '#general'), isTrue);
    expect(store.state.conv('#general').draft, 'keep this draft');
    expect(wire.ops('submit'), isEmpty);
  });

  testWidgets('an imported author is not a network member', (tester) async {
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire);
    store.dispatch(
      _snapshot(
        rows: [
          {
            'chat': '#general',
            'id': 'discord:1:2:3',
            'message_id': '3',
            'author': 'discord:4',
            'text': 'Imported',
            'ts': 1700000000000,
            'status': 'received',
            'attempt': 0,
            'peer': false,
            'device': false,
            'history': false,
            'reactions': <String, Object?>{},
            'origin': {
              'source': 'discord',
              'guild': '1',
              'channel': '2',
              'author_id': '4',
              'author_name': 'Bridge author',
            },
            'edited': false,
            'deleted': false,
            'disputed': false,
            'attachments': <Object?>[],
          },
        ],
      ),
    );
    await tester.pumpAndSettle();
    expect(store.state.core.rows.single.discord, isNotNull);
    await _open(tester);
    store.dispatch(const CoreStopped('Disconnected'));
    await tester.pumpAndSettle();
    expect(find.text('Last known accounts'), findsOneWidget);
    expect(
      textIn('member:$_sam', 'Link status unavailable · 2 known devices'),
      findsOneWidget,
    );
    await tester.enterText(_query, 'Bridge author');
    await tester.pumpAndSettle();
    expect(find.text('No matches. Try a name or ID.'), findsOneWidget);
    await tester.tap(byHint('Close'));
    await tester.pumpAndSettle();
    expect(byId('members-dialog'), findsNothing);
  });

  testWidgets('large type in a narrow drawer can reach full IDs', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final wire = Wire(ReferenceMachine())..hold = true;
    final store = await pumpApp(tester, core: wire, size: const Size(320, 480));
    store.dispatch(_snapshot(name: 'LongName' * 6, members: {_laptop: _sam}));
    store.dispatch(const DrawerChanged(true));
    await tester.pumpAndSettle();
    await _open(tester);
    expect(store.state.drawerOpen, isFalse);
    await tester.enterText(_query, _sam);
    await tester.pumpAndSettle();
    checkFit(tester, 'narrow member search');
    final member = byId('member:$_sam');
    await tester.ensureVisible(member);
    await tester.pumpAndSettle();
    await tester.tapAt(tester.getTopLeft(member) + const Offset(12, 12));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text(_laptop));
    await tester.pumpAndSettle();
    checkFit(tester, 'expanded devices');
    expect(
      find.text(_laptop).hitTestable(at: const Alignment(-0.9, -0.95)),
      findsOneWidget,
    );
  });
}
