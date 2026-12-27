import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:ui' show SemanticsAction, Tristate;

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/rendering.dart' show RenderParagraph;
import 'package:flutter/semantics.dart' show SemanticsNode;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show TestCase, booleans, fromRegex, integers, lists, sampled, text;
import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/drafts.dart';
import 'package:lalia/ui/file_view.dart' show FileCard;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart';
import 'package:lalia/ui/store.dart';

import 'scale_test.dart' show checkFit, cutText;
import 'support/app.dart';
import 'support/catalog.dart' show offer;
import 'support/hegel.dart';
import 'support/recovery_review.dart' show replacementAlertRow;
import 'support/room.dart' show pressKey, tabTo;
import 'support/wire.dart';

const _chat = '#safe-mode';
const _general = '#general';
const _upgrade = 'Update Lalia to keep sending.';
const _both = [generalChannel, safeChannel];
final _sealed = Chat.fromJson({...generalChannel.toJson(), 'encrypted': true});
const _private = Chat(id: '#dev', name: '#dev', kind: 'channel');
final _local = 'a' * 64;
final _network = 'b' * 64;
final _author = 'c' * 64;
final _relay = 'd' * 64;

// Make prefix matching fail even when the two events differ only in the
// last digit. Either one can sort first, independently of log order.
(String, String, String) _events(TestCase tc) {
  final prefix = tc.draw(fromRegex('[0-9a-f]{63}'));
  final (a, b) = tc.draw(booleans()) ? ('0', '1') : ('1', '0');
  return ('$prefix$a', '$prefix$b', '${prefix}2');
}

// Account names and signed reaction keys allow RTL text, but not bidi
// controls. Message bodies can contain both.
String _bidiWord(TestCase tc) {
  final rtl = tc.draw(
    text(minSize: 1, maxSize: 6, minCodepoint: 0x5d0, maxCodepoint: 0x5ea),
  );
  final latin = tc.draw(
    text(minSize: 1, maxSize: 6, minCodepoint: 0x61, maxCodepoint: 0x7a),
  );
  return tc.draw(booleans()) ? '$rtl-$latin' : '$latin-$rtl';
}

Row _post(String id, {String chat = _chat, bool late = false, String? event}) =>
    Row(
      chat: chat,
      id: '$_author:$id',
      author: _author,
      text: 'From the original author: $id',
      status: 'received',
      late: late,
      eventId: event,
    );

Row _disputed(Row post) => Row.fromJson({...post.toJson(), 'disputed': true});

const _retry = Row(
  chat: _chat,
  id: 'retry',
  author: localMember,
  text: 'previous post',
  status: 'unconfirmed',
);

Row _gap(String id, String reason, {String? event, String chat = _chat}) => Row(
  chat: chat,
  id: 'gap:$id',
  author: '',
  text: '',
  status: 'received',
  gap: reason,
  eventId: event,
);

/// Only chat command handling is simulated. Send the window the actual
/// unwindowed wire shape, with no paired or simulated capabilities.
class _Driver extends Wire implements LocalCore {
  _Driver({this.stateFile}) : super(ReferenceMachine(chats: _both));

  @override
  final String? stateFile;
  String local = _local;
  String? network = _network;
  String? defaultChat;
  String? safeMode;
  String? readOnly;
  bool receiveOnly = false;
  bool safeSend = false;
  String? warning;
  Map<String, Object?>? replacement;
  bool replaceAccountKey = false;
  Map<String, Object?>? signIn;
  int? memberCount;
  Map<String, Map<String, String>>? names;
  Map<String, Map<String, String>> routes = {};
  List<Row> history = [];
  List<Chat> chats = const [safeChannel];
  bool? reactions;
  bool? replies;
  bool canRename = false;
  bool discordPreparing = false;
  List<Map<String, Object?>>? files;
  String? displayError;

  /// What is loaded of each chat. Without it the core sends whole chats.
  Map<String, Map<String, Object?>>? parts;

  @override
  Stream<Snapshot> get snapshots => super.snapshots.map((s) {
    final rename = ops(
      'set_self_name',
    ).where((op) => op['seq'] == s.seq).singleOrNull;
    final wire = {
      'rev': s.rev,
      'seq': s.seq,
      // The reference machine does not implement the network-only
      // displayed command. Supply the requested outcome instead.
      'error': seqs('displayed').contains(s.seq)
          ? displayError
          : rename == null
          ? s.error
          : null,
      if (canRename) 'can_set_self_name': true,
      if (rename != null) 'self_name_set': rename['name'],
      'online': routes.values.any((r) => r['status'] == 'online'),
      'local_endpoint': local,
      'safe_mode': ?safeMode,
      if (network != null) ...{
        'network_id': network,
        'default_chat': ?defaultChat,
        'network_read_only': ?readOnly,
        if (receiveOnly) 'network_receive_only': true,
        if (safeSend) 'network_safe_send': true,
        'network_warning': ?warning,
        if (discordPreparing) 'discord_preparing': true,
        'network_replacement': ?replacement,
        if (replaceAccountKey) 'network_replace_account_key': true,
        'network_sign_in': ?signIn,
        'network_member_count': ?memberCount,
        'network_names': ?names,
        'routes': routes,
        if (parts != null) ...{'chat_windows': true, 'timeline_bounds': parts},
      } else
        'remote_endpoint': _network,
      'chats': [
        for (final chat in chats) {...chat.toJson(), 'unread': ?chat.unread},
      ],
      'reactions': ?reactions,
      'replies': ?replies,
      'files': ?files,
      'rows': [
        for (final r in [...history, ...s.rows]) r.toJson(),
      ],
    };
    return Snapshot.decode(jsonEncode(wire));
  });

  void push() => happen(const Command.snapshot());
}

/// The file of the drafts, without a disk.
class Memory implements DraftFile {
  Uint8List? data;
  Object? failure;

  @override
  (String, int) open(DraftProfile profile) => ('here', 10);
  @override
  Uint8List? read() => data;
  @override
  void replace(Uint8List? contents) {
    if (failure case final error?) throw error;
    data = contents;
  }

  @override
  String setAside() => throw UnsupportedError('memory');
  @override
  void close() {}
}

// Let focus, layout and link changes overtake a checkpoint before release.
class _AsyncDisk extends NetworkDraftStorage {
  _AsyncDisk() : super(Memory());

  @override
  Future<void> replace(DraftCheckpoint chats) async => super.replace(chats);
}

Future<Store> _open(_Driver driver, {bool healthy = true}) async {
  final store = Store(driver, clientId: 'test');
  addTearDown(() async {
    await store.close();
    await driver.close();
  });
  expect(await store.flushDrafts(), healthy, reason: store.draftError);
  expect(store.state.activeChat, isNull);
  expect(store.state.pending, isEmpty);
  expect(driver.ops('submit'), isEmpty);
  return store;
}

void _checkReadOnly(WidgetTester tester, String chat, String reason) {
  final button = byId('read-only:$chat');
  final data = tester.getSemantics(button).getSemanticsData();
  expect(data.label, 'Read-only: $reason');
  expect(data.hasAction(SemanticsAction.tap), isTrue);
  expect(data.flagsCollection.isFocused, isNot(Tristate.none));
  expect(button.hitTestable(), findsOneWidget);
  final target = tester.getRect(button);
  expect(target.shortestSide, greaterThanOrEqualTo(48));
  final bar = tester.getRect(find.byType(ComposerBar));
  expect(target.intersect(bar), target);
  expect(
    target.top,
    greaterThanOrEqualTo(tester.getBottomLeft(composer(chat)).dy),
  );

  // Check the painted size: fitting a perfectly laid-out paragraph into
  // a smaller box passes the ordinary checks for overflow and clipping.
  final label = find.descendant(of: button, matching: find.byType(Text));
  final text = tester.renderObject<RenderParagraph>(label);
  expect(text.text.toPlainText(), anyOf('Read-only', 'Paused'));
  final em = text.textScaler.scale(text.text.style!.fontSize!);
  final painted = MatrixUtils.transformRect(
    text.getTransformTo(null),
    Offset.zero & Size.square(em),
  );
  expect(painted.shortestSide, greaterThanOrEqualTo(12 * 3));
  expect(text.didExceedMaxLines, isFalse);
  expect(target.intersect(tester.getRect(label)), tester.getRect(label));
}

Future<void> _readExplanation(WidgetTester tester, String reason) async {
  await tester.pumpAndSettle();
  checkFit(tester, 'read-only details');
  expect(typingIn(tester), isEmpty);
  final details = find.descendant(
    of: byId('dialog'),
    matching: find.text(reason),
  );
  expect(tester.getSemantics(details).label, reason);
  expect(
    tester.renderObject<RenderParagraph>(details).didExceedMaxLines,
    isFalse,
  );
  expect(beginningOf(details), findsOneWidget);
  final before = tester.getTopLeft(details).dy;
  await pressKey(tester, LogicalKeyboardKey.pageDown);
  await tester.pumpAndSettle();
  expect(tester.getTopLeft(details).dy, lessThan(before));
  await Scrollable.ensureVisible(tester.element(details), alignment: 1);
  await tester.pumpAndSettle();
  expect(details.hitTestable(at: const Alignment(0, 0.99)), findsOneWidget);
}

Future<void> _copyAuthor(WidgetTester tester, Row row) async {
  Object? copied;
  tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
    SystemChannels.platform,
    (call) async {
      if (call.method == 'Clipboard.setData') copied = call.arguments;
      return null;
    },
  );
  await tester.tap(byId(ident('actions', row.chat, row.id)));
  await tester.pumpAndSettle();
  expect(find.text(row.author), findsNothing);
  final copy = find.text('Copy author ID');
  await tester.ensureVisible(copy);
  await tester.pumpAndSettle();
  await tester.tap(copy);
  await tester.pumpAndSettle();
  expect(copied, {'text': row.author});
}

void main() {
  final needsDrafts = Platform.isLinux
      ? null
      : 'needs the Linux local draft file worker';
  final wire = {
    'rev': 1,
    'online': false,
    'local_endpoint': _local,
    'network_id': _network,
    'routes': <String, Object?>{},
    'rows': <Object?>[],
    'chats': [safeChannel.toJson()],
  };
  test(
    'malformed or ambiguous network identities are not pairing fallbacks',
    () {
      for (final change in [
        {'network_id': 'short'},
        {'network_id': _network.toUpperCase()},
        {'network_read_only': false},
        {'default_chat': true},
        {'network_warning': 1},
        {'remote_endpoint': _network},
        {'simulated': true},
        {'local_endpoint': null},
        {'local_endpoint': _local.toUpperCase()},
        {'routes': null},
        {
          'chats': [safeChannel.toJson(), safeChannel.toJson()],
        },
        {
          'routes': {
            'not an endpoint': {'status': 'online'},
          },
        },
      ]) {
        expect(
          () => Snapshot.fromJson({...wire, ...change}),
          throwsFormatException,
        );
      }
    },
  );

  test('explicit nulls mean the same as absent network optionals', () {
    final snapshot = Snapshot.fromJson({
      ...wire,
      'remote_endpoint': null,
      'network_read_only': null,
      'default_chat': null,
      'network_warning': null,
      'safe_mode': null,
      'update_needed': null,
      'routes': {
        _relay: {'status': 'offline', 'safe_mode': null, 'update_needed': null},
      },
      'rows': [
        {
          ..._post('one').toJson(),
          'gap': null,
          'event_id': null,
          'disputed': null,
          'late': null,
        },
      ],
    });
    expect(snapshot.rows.single.toJson(), _post('one').toJson());
    expect(snapshot.networkReadOnly, isNull);
    expect(snapshot.defaultChat, isNull);
    expect(snapshot.networkWarning, isNull);
    expect(snapshot.textOnly, isFalse);
    expect(snapshot.routes[_relay]!.safeMode, isNull);
    expect(snapshot.routes[_relay]!.updateNeeded, isNull);
    final paired = Snapshot.fromJson({
      ...wire,
      'network_id': null,
      'routes': null,
      'remote_endpoint': _relay,
      'rows': [
        {..._post('one').toJson(), 'author': 'mira'},
      ],
    });
    expect(paired.networkId, isNull);
    expect(paired.remoteEndpoint, _relay);
    expect(paired.rows.single.author, 'mira');
  });

  test('only a network roster can supply the member count', () {
    for (final count in [null, -1, 2.5, '8', 0, 8]) {
      final copy = Snapshot.fromJson({
        ...wire,
        'network_member_count': count,
      }).unprompted;
      expect(
        copy.networkMemberCount,
        count is int && count >= 0 ? count : null,
      );
      expect(copy.toJson()['network_member_count'], count);
    }
    final paired = Snapshot.fromJson({
      ...wire,
      'network_id': null,
      'remote_endpoint': _relay,
      'network_member_count': 8,
    });
    expect(paired.networkMemberCount, isNull);
  });

  testWidgets(
    'live device links distinguish personal devices and follow path changes',
    (tester) async {
      final driver = _Driver()
        ..chats = _both
        ..defaultChat = _general
        ..names = {
          _local: {'account': _local},
          _relay: {'account': _local},
          _author: {'local_label': 'Sam', 'account': _network},
          'e' * 64: {'account': '9' * 64},
        }
        ..routes = {
          _relay: {'status': 'online', 'path': 'relay'},
          _author: {'status': 'offline', 'path': 'direct'},
          'e' * 64: {'status': 'offline'},
        };
      await pumpApp(tester, core: driver);
      await tester.enterText(composer(_general), 'keep this');
      await tester.tap(byId('presence'));
      await tester.pumpAndSettle();
      expect(find.text('Device connections · 1 of 3'), findsOneWidget);
      expect(find.text('Other device'), findsOneWidget);
      expect(textIn('dialog', '\u2068Sam\u2069'), findsOneWidget);
      expect(find.textContaining('Unnamed member'), findsOneWidget);
      expect(find.text('Relayed'), findsOneWidget);
      expect(find.text('No link'), findsNWidgets(2));
      expect(find.text(_relay), findsNothing);
      await tester.tap(find.text('Other device'));
      await tester.pumpAndSettle();
      expect(find.text(_relay), findsOneWidget);
      driver.routes[_relay]!['path'] = 'direct';
      driver.routes[_author] = {'status': 'online', 'safe_mode': 'text_only'};
      driver.push();
      await tester.pumpAndSettle();
      expect(find.text('Device connections · 2 of 3'), findsOneWidget);
      expect(find.text('Connected · Safe mode'), findsOneWidget);
      expect(find.text('Direct'), findsOneWidget);
      expect(find.text(_relay), findsOneWidget);
      driver.routes.remove(_relay);
      driver.push();
      await tester.pumpAndSettle();
      expect(find.text(_relay), findsNothing);
      expect(find.text(_author), findsNothing);
      await pressKey(tester, LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(find.text('keep this'), findsOneWidget);
      expect(typingGoesTo(tester, _general), isTrue);
    },
  );

  testWidgets('network membership and live peers change independently', (
    tester,
  ) async {
    final driver = _Driver()
      ..chats = [_sealed, safeChannel, _private]
      ..defaultChat = _general
      ..names = {
        _author: {'self_name': 'Former'},
        _relay: {'local_label': 'Sam', 'account': _network},
        'e' * 64: {'self_name': 'Sam', 'account': _network},
      }
      ..routes = {
        _relay: {'status': 'online'},
        'e' * 64: {'status': 'online'},
        _author: {'status': 'offline'},
      };
    final store = await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    expect(find.textContaining('Members ·'), findsNothing);
    expect(textIn('sidebar', '\u2068Sam\u2069'), findsOneWidget);
    expect(find.bySemanticsLabel(RegExp('Sam.*online')), findsOneWidget);
    expect(find.textContaining('Former'), findsNothing);
    expect(textIn('presence', 'Chat online'), findsNothing);
    expect(textIn('presence', 'Online'), findsOneWidget);
    driver.routes[_relay]!['path'] = 'direct';
    driver.routes['e' * 64]!['path'] = 'relay';
    driver.push();
    await tester.pumpAndSettle();
    expect(textIn('presence', 'Online'), findsOneWidget);
    expect(find.byTooltip('Peer links: 1 direct · 1 relayed'), findsOneWidget);
    expect(
      tester.getSemantics(byId('presence')).label,
      'Online. Peer links: 1 direct · 1 relayed. Show device connections',
    );
    expect(textIn('sidebar', '\u2068Sam\u2069'), findsOneWidget);
    driver.routes[_relay]!['status'] = 'offline';
    driver.push();
    await tester.pumpAndSettle();
    expect(textIn('presence', 'Online via relay'), findsOneWidget);
    expect(
      tester.getSemantics(byId('presence')).label,
      'Online via relay. Peer links: 1 relayed. Show device connections',
    );
    driver.routes['e' * 64]!['path'] = 'direct';
    driver.push();
    await tester.pumpAndSettle();
    expect(textIn('presence', 'Online'), findsOneWidget);
    expect(
      tester.getSemantics(byId('presence')).label,
      'Online. Peer links: 1 direct. Show device connections',
    );
    driver.routes['e' * 64]!['path'] = 'future';
    driver.push();
    await tester.pumpAndSettle();
    expect(textIn('presence', 'Online'), findsOneWidget);
    driver
      ..memberCount = 8
      ..routes = {}
      ..push();
    await tester.pumpAndSettle();
    expect(find.text('CONNECTED'), findsNothing);
    expect(find.text('Encrypted channel'), findsNothing);
    expect(textIn('pane:$_general', 'Members · 8'), findsOneWidget);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    expect(textIn('pane:$_chat', 'Members · 8'), findsOneWidget);
    store.dispatch(SelectChat(_private.id));
    await tester.pumpAndSettle();
    expect(find.textContaining('Members ·'), findsNothing);
  });

  testWidgets(
    'native titles cannot reorder composer or stack labels',
    (tester) async {
      final id = '#native-${'1' * 64}';
      const name = '#חדר\u2069\u2028dev';
      const label = '\u2068#חדר\uFFFD\uFFFDdev\u2069';
      final store = await pumpApp(
        tester,
        core: Wire(ReferenceMachine())..hold = true,
        size: const Size(1600, 900),
      );
      store.dispatch(
        CoreSnapshot(
          // Exercise label isolation even if an in-process source bypasses
          // the wire decoder's control-character checks.
          Snapshot(
            rev: 1,
            online: false,
            networkId: _network,
            localEndpoint: _local,
            extensions: const {'native_channels': true},
            rows: const [],
            chats: [
              generalChannel,
              Chat(id: id, name: name, kind: 'channel', encrypted: true),
            ],
          ),
        ),
      );
      store.dispatch(SelectChat(id));
      await tester.pumpAndSettle();
      const destination = 'Typing in $label. Change conversation';
      expect(tester.getSemantics(byId('destination:$id')).label, destination);
      expect(find.byTooltip(destination), findsOneWidget);
      expect(find.byTooltip('Insert emoji in $label'), findsOneWidget);
      expect(
        tester.getSemantics(byId('compose:$id')).label,
        '$label\nMessage $label',
      );
      expect(find.bySemanticsLabel('Send to $label'), findsOneWidget);
      await tester.enterText(composer(id), 'draft');
      await tester.pumpAndSettle();
      expect(tester.getSemantics(byId('compose:$id')).label, label);
      expect(find.byTooltip('Send to $label'), findsOneWidget);

      store.dispatch(const SelectChat(_general, beside: true));
      store.dispatch(const FocusItem(_general));
      await tester.pumpAndSettle();
      expect(find.byTooltip('Close $label'), findsOneWidget);
      await tester.tap(byId('pane-actions:$_general'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Stack under $label'));
      await tester.pumpAndSettle();
      expect(
        tester.getSemantics(byId('divider:$id')).label,
        'Resize $label and General',
      );
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'paired composer keeps the AT-SPI names across chat switches',
    (tester) async {
      const other = Chat(id: '#other', name: '#other', kind: 'channel');
      final driver = _Driver()
        ..network = null
        ..chats = const [_private, other];
      final store = await pumpApp(tester, core: driver);
      for (final chat in ['#dev', '#other']) {
        store.dispatch(SelectChat(chat));
        await tester.pumpAndSettle();
        expect(
          tester.getSemantics(byId('destination:$chat')).label,
          'Typing in $chat. Change conversation',
        );
        expect(
          tester.getSemantics(byId('compose:$chat')).label,
          '$chat\nMessage $chat',
        );
        expect(find.byTooltip('Send to $chat'), findsOneWidget);
      }
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('a single paired DM reflects the connection until it stops', (
    tester,
  ) async {
    const dm = Chat(id: '@sam', name: '@Sam', kind: 'dm');
    final driver = _Driver()
      ..network = null
      ..chats = [dm];
    final store = await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    expect(textIn('pane:@sam', '· online'), findsNothing);
    driver
      ..routes = {
        _network: {'status': 'online'},
      }
      ..push();
    await tester.pumpAndSettle();
    expect(textIn('pane:@sam', '· online'), findsOneWidget);
    expect(find.textContaining('Members ·'), findsNothing);
    store.dispatch(const CoreStopped('Disconnected'));
    await tester.pumpAndSettle();
    expect(textIn('pane:@sam', '· online'), findsNothing);
  });

  testWidgets('the roster count stays accessible as a 3× header narrows', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final driver = _Driver()
      ..chats = [_sealed, safeChannel]
      ..defaultChat = _general
      ..memberCount = 18;
    await pumpApp(tester, core: driver, size: const Size(1600, 900));
    await tester.pumpAndSettle();
    checkFit(tester, 'wide network header');
    expect(textIn('pane:$_general', 'Members · 18'), findsOneWidget);
    tester.view.physicalSize = const Size(1280, 800);
    await tester.pumpAndSettle();
    checkFit(tester, 'resized network header');
    expect(find.bySemanticsLabel(RegExp('18 members')), findsOneWidget);
    tester.view.physicalSize = const Size(320, 480);
    await tester.pumpAndSettle();
    checkFit(tester, 'narrow network header');
    expect(
      find.bySemanticsLabel('General, Encrypted channel, 18 members'),
      findsOneWidget,
    );
  });

  test(
    'unsafe network names fall back without losing posts or metadata',
    () async {
      final driver = _Driver()..history = [_post('one')];
      final store = await _open(driver);
      for (final invalid in [
        '  ',
        'A  B',
        'A\nB',
        'A\u202eB',
        'A\u2066B',
        'A\u2800B',
        'é' * 65,
      ]) {
        driver
          ..names = {
            _author: {'self_name': invalid, 'future': 'kept'},
          }
          ..push();
        expect(store.state.memberName(_author), 'Unnamed member');
        expect(store.state.core.rows.single.author, _author);
        expect(
          store.state.core.unprompted.toJson()['network_names'],
          driver.names,
        );
      }
    },
  );

  test('malformed name hints do not hide posts or other usable hints', () {
    Snapshot decode(Object names) => Snapshot.decode(
      jsonEncode({
        ...wire,
        'network_names': names,
        'rows': [_post('one').toJson()],
      }),
    ).unprompted;

    for (final names in [
      false,
      {_author: 'Sam'},
      {
        _author: {'self_name': 42},
      },
    ]) {
      final snapshot = decode(names);
      expect(snapshot.rows.single.author, _author);
      expect(snapshot.networkNames, isEmpty);
      expect(snapshot.toJson()['network_names'], names);
    }
    final names = {
      'will': {'local_label': 'Sam'},
      'g' * 64: {'self_name': 'Unknown', 'future': true},
      _author: {
        'local_label': false,
        'self_name': 'Sam',
        'collision_key': false,
      },
      _local: {'local_label': 'Here', 'self_name': []},
      _relay: null,
    };
    final mixed = decode(names);
    expect(mixed.rows.single.author, _author);
    expect(mixed.toJson()['network_names'], names);
    expect(mixed.networkNames.keys, unorderedEquals([_author, _local]));
    expect(mixed.networkNames[_author]?.localLabel, isNull);
    expect(mixed.networkNames[_author]?.selfName, 'Sam');
    expect(mixed.networkNames[_author]?.collisionKey, 'sam');
    expect(mixed.networkNames[_local]?.localLabel, 'Here');
    expect(mixed.networkNames[_local]?.selfName, isNull);
  });

  test('paired devices represent one person even among namesakes', () async {
    final account = '5' * 64;
    final driver = _Driver()
      ..names = {
        _author: {'self_name': 'Sam', 'account': account},
        _relay: {'self_name': 'Sam', 'account': account},
      };
    final store = await _open(driver);
    driver.push();
    expect(store.state.networkCode(_author), isNull);
    expect(store.state.networkCode(_relay), isNull);
    driver.names![_local] = {
      'self_name': 'sam',
      'account': '55555555${'6' * 56}',
    };
    driver.push();
    expect(store.state.networkCode(_author), '#1');
    expect(store.state.networkCode(_relay), '#1');
    expect(store.state.networkCode(_local), '#2');
  });

  test('each alias is numbered among its own namesakes', () async {
    final account = '5' * 64;
    final other = 'e' * 64;
    final driver = _Driver()
      ..names = {
        _author: {'self_name': 'Sam', 'account': account},
        _relay: {'local_label': 'River', 'account': account},
        _local: {'self_name': 'Sam', 'account': '6' * 64},
        other: {'self_name': 'River', 'account': '4' * 64},
      };
    final store = await _open(driver);
    for (final reversed in [false, true]) {
      if (reversed) {
        driver.names = Map.fromEntries(driver.names!.entries.toList().reversed);
      }
      driver.push();
      expect(store.state.networkCode(_author), '#1');
      expect(store.state.networkCode(_local), '#2');
      expect(store.state.networkCode(_relay), '#2');
      expect(store.state.networkCode(other), '#1');
      expect(store.state.networkAccountName(account), '\u2068River\u2069 · #2');
    }
  });

  test(
    'compatibility namesakes keep their spelling and distinct IDs',
    () async {
      final driver = _Driver()
        ..names = {
          _author: {'self_name': 'Ｍira', 'collision_key': 'mira'},
          _local: {'local_label': 'Mira'},
          _relay: {'self_name': 'ccccccccc'},
        };
      final store = await _open(driver);
      driver.push();
      expect(store.state.memberName(_author), '\u2068Ｍira\u2069 · #2');
      expect(store.state.memberName(_local), '\u2068Mira\u2069 · #1');
      expect(store.state.networkCode(_relay), '#1');
      expect(
        store.state.core.unprompted.toJson()['network_names'],
        driver.names,
      );
    },
  );

  test(
    'a unique name keeps punctuation and stays isolated in notices',
    () async {
      final driver = _Driver()
        ..names = {
          _author: {'self_name': r'Sam “A\B”'},
        };
      final store = await _open(driver);
      driver.push();
      expect(store.state.memberName(_author), '\u2068Sam “A\\B”\u2069');
    },
  );

  testWidgets(
    'namesakes keep distinct codes and copy actions without prefixes',
    (tester) async {
      final first = Row.fromJson({..._post('same').toJson(), 'text': 'Hello'});
      final second = Row.fromJson({
        ...first.toJson(),
        'id': '$_relay:same',
        'author': _relay,
      });
      final driver = _Driver()
        ..history = [first, second]
        ..names = {
          _author: {'local_label': 'Sam', 'self_name': 'Hidden'},
          _relay: {'self_name': 'Sam'},
        }
        ..routes = {
          _relay: {'status': 'online', 'safe_mode': 'text_only'},
        };
      final store = await pumpApp(
        tester,
        core: driver,
        size: const Size(320, 720),
      );
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      expect(find.textContaining('Hidden'), findsNothing);
      expect(find.text('Self-set name:'), findsNothing);
      expect(find.text('Local label:'), findsNothing);
      for (final (row, code) in [(first, '#1'), (second, '#2')]) {
        final line = byId(ident('msg', _chat, row.id));
        expect(
          tester
              .renderObject<RenderParagraph>(find.text(code))
              .didExceedMaxLines,
          isFalse,
        );
        for (final target in [
          find.text('<Sam>'),
          find.text(code),
          find.byTooltip('\u2068Sam\u2069 · $code'),
        ]) {
          expect(find.descendant(of: line, matching: target), findsOneWidget);
        }
      }
      final notice = tester.getSemantics(byId('safe-mode')).label;
      expect(notice, contains('\u2068Sam\u2069 · #2'));
      expect(notice, isNot(contains('cccccccc')));
      await _copyAuthor(tester, first);
      driver
        ..names = {
          _author: {'self_name': 'Arrived late'},
        }
        ..push();
      await tester.pumpAndSettle();
      expect(find.text('<Sam>'), findsNothing);
      expect(find.text('<Arrived late>'), findsOneWidget);
      expect(find.text('<Unnamed member>'), findsOneWidget);
      expect(find.text('cccccccc'), findsNothing);
      expect(driver.ops('submit'), isEmpty);
    },
  );

  testWidgets('distinguish and copy long RTL namesakes at 320 × 480 and 3×', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final name = 'غرفة' * 16;
    final post = _post('one');
    final driver = _Driver()
      ..history = [post]
      ..names = {
        _author: {'self_name': name},
        _relay: {'local_label': name},
      };
    final store = await pumpApp(
      tester,
      core: driver,
      size: const Size(320, 480),
    );
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    final nick = find.text('<$name>');
    await tester.ensureVisible(nick);
    await tester.pumpAndSettle();
    final paragraph = tester.renderObject<RenderParagraph>(
      find.descendant(of: nick, matching: find.byType(RichText)),
    );
    expect(paragraph.maxLines, 2);
    expect(paragraph.didExceedMaxLines, isTrue);
    expect(paragraph.overflow, TextOverflow.ellipsis);
    expect(tester.getSemantics(nick).label, contains(name));
    final code = find.text('#1');
    await tester.ensureVisible(code);
    await tester.pumpAndSettle();
    checkFit(tester, 'long right-to-left author');
    expect(tester.getSemantics(code).label, contains('#1'));
    final text = tester.renderObject<RenderParagraph>(code);
    expect(text.didExceedMaxLines, isFalse);
    final transform = text.getTransformTo(null);
    final bounds = MatrixUtils.transformRect(
      transform,
      Offset.zero & text.size,
    );
    expect(bounds.intersect(tester.getRect(find.byType(Log))), bounds);
    // A wide fallback font may need to fit, but keep at least 2× type.
    final em = text.textScaler.scale(text.text.style!.fontSize!);
    expect(
      MatrixUtils.transformRect(
        transform,
        Offset.zero & Size.square(em),
      ).shortestSide,
      greaterThanOrEqualTo(12 * 2),
    );
    expect(find.byTooltip('\u2068$name\u2069 · #1'), findsOneWidget);
    expect(find.text('Self-set name:'), findsNothing);
    await _copyAuthor(tester, post);
    expect(driver.ops('submit'), isEmpty);
  });

  testWidgets(
    'General keeps the time, name and first word together without a name column',
    (tester) async {
      final driver = _Driver()
        ..chats = _both
        ..defaultChat = _general
        ..history = [
          for (final (author, minute) in [(_author, 14), (_relay, 15)])
            Row(
              chat: _general,
              id: '$author:$minute',
              author: author,
              ts: DateTime(2026, 1, 2, 18, minute).millisecondsSinceEpoch,
              text: 'Hi $minute',
              status: 'received',
            ),
        ]
        ..names = {
          _author: {'self_name': 'Jo'},
          _relay: {'local_label': 'Mira'},
        };
      await pumpApp(tester, core: driver);
      for (final width in [1280.0, 320.0]) {
        tester.view.physicalSize = Size(width, 720);
        await tester.pumpAndSettle();
        for (final (name, minute) in [('Jo', 14), ('Mira', 15)]) {
          final stamp = tester.getRect(find.text('18:$minute'));
          final nick = find.text('<$name>');
          final author = tester.getRect(nick);
          final message = tester.getRect(find.text('Hi $minute'));
          expect(tester.getSemantics(nick).label, name);
          expect(stamp.top, author.top);
          expect(author.top, message.top);
          expect(author.left - stamp.right, inInclusiveRange(4, 12));
          expect(message.left - author.right, inInclusiveRange(4, 12));
          expect(message.height, lineHeight);
        }
        expect(
          tester.getTopLeft(find.text('Hi 14')).dx,
          lessThan(tester.getTopLeft(find.text('Hi 15')).dx),
        );
      }
    },
  );

  testWidgets('General adds a code only for a namesake', (tester) async {
    final post = _post('hello', chat: _general);
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..history = [post]
      ..names = {
        _author: {'self_name': 'Mira'},
      };
    await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    expect(find.text('cccccccc'), findsNothing);
    expect(find.text('Self-set name:'), findsNothing);
    expect(find.text('<Mira>'), findsOneWidget);
    expect(find.byTooltip('\u2068Mira\u2069'), findsOneWidget);
    driver
      ..names = {
        _author: {'self_name': 'Mira'},
        'cccccccc${'d' * 56}': {'local_label': 'mira'},
      }
      ..push();
    await tester.pumpAndSettle();
    expect(find.text('#1'), findsOneWidget);
    expect(find.text('<Mira>'), findsOneWidget);
  });

  testWidgets('Discord preparation leaves General available', (tester) async {
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..discordPreparing = true;
    await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    expect(find.text('Preparing Discord history'), findsOneWidget);
    await tester.enterText(composer(_general), 'draft during preparation');
    driver
      ..discordPreparing = false
      ..push();
    await tester.pumpAndSettle();
    expect(find.text('Preparing Discord history'), findsNothing);
    expect(find.text('draft during preparation'), findsOneWidget);
  });

  test('network notices and compatible extensions survive snapshot copies', () {
    final notices = {
      'default_chat': _general,
      'network_read_only': 'The journal is damaged.',
      'network_warning': 'Some history could not be restored.',
      'network_replacement': replacementAlertRow('pending'),
      'future_field': {'hint': true},
    };
    final snapshot = Snapshot.fromJson({...wire, ...notices}).unprompted;
    expect(snapshot.defaultChat, _general);
    expect(snapshot.networkReadOnly, notices['network_read_only']);
    expect(snapshot.networkWarning, notices['network_warning']);
    expect(snapshot.networkReplacement, isA<ReplacementAlert>());
    final copy = snapshot.toJson();
    for (final entry in notices.entries) {
      expect(copy[entry.key], entry.value);
    }
  });

  testWidgets('recognition is tied to the displayed sign-in grant', (
    tester,
  ) async {
    final driver = _Driver()
      ..signIn = {'grant': _network, 'endpoint': _author, 'issued_ms': 0};
    final store = await pumpApp(
      tester,
      core: driver,
      size: const Size(320, 480),
    );
    await tester.pumpAndSettle();
    final label = tester.getSemantics(byId('safe-mode')).label;
    expect(
      label,
      contains('New device added via sign-in · 1970-01-01 00:00:00 UTC'),
    );
    expect(label, isNot(contains(_author)));
    expect(find.byTooltip(_author), findsOneWidget);
    checkFit(tester, 'sign-in notice');
    await tester.ensureVisible(find.text('Recognize'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Recognize'));
    await tester.pumpAndSettle();
    expect(driver.ops('recognize_sign_in').single['grant'], _network);
    driver
      ..signIn = {'grant': _local, 'endpoint': _author, 'issued_ms': 1}
      ..push();
    await tester.pumpAndSettle();
    store.dispatch(RecognizeSignIn(_network));
    expect(driver.ops('recognize_sign_in'), hasLength(1));
    driver
      ..signIn = {'grant': 'bad'}
      ..push();
    await tester.pumpAndSettle();
    expect(find.text('Recognize'), findsNothing);
    expect(
      find.textContaining('Could not read the new device alert'),
      findsOneWidget,
    );
  });

  testWidgets('device management opens only the fixed account page', (
    tester,
  ) async {
    final driver = _Driver()
      ..signIn = {
        'grant': _network,
        'endpoint': _author,
        'issued_ms': 0,
        'remove_at': _local,
      };
    final opened = <Uri>[];
    final store = await pumpApp(
      tester,
      core: driver,
      launch: (uri) async {
        opened.add(uri);
        return true;
      },
      size: const Size(320, 480),
    );
    await tester.pumpAndSettle();
    checkFit(tester, 'device management');
    expect(find.text('Remove'), findsNothing);
    await tester.ensureVisible(find.text('Manage devices'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Manage devices'));
    await tester.pumpAndSettle();
    final page = Uri.parse('https://auth.wilk.dev/account#devices');
    expect(opened, [page]);
    expect(driver.ops('remove_sign_in'), isEmpty);
    expect(driver.ops('recognize_sign_in'), isEmpty);
    expect(find.text('Recognize'), findsOneWidget);
    driver
      ..readOnly = 'Update needed'
      ..signIn = null
      ..push();
    await tester.pumpAndSettle();
    store.dispatch(const OpenNetworkSetup());
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text('Manage devices'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Manage devices'));
    await tester.pumpAndSettle();
    expect(opened, [page, page]);
  });

  testWidgets('the account key warning is independent of code replacement', (
    tester,
  ) async {
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..replaceAccountKey = true
      ..replacement = replacementAlertRow('cancelled');
    await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    const warning = 'Replace your account key with your recovery code';
    expect(tester.getSemantics(byId('safe-mode')).label, contains(warning));
    driver
      ..replacement = null
      ..push();
    await tester.pumpAndSettle();
    expect(find.textContaining(warning), findsOneWidget);
    driver
      ..replaceAccountKey = false
      ..push();
    await tester.pumpAndSettle();
    expect(find.textContaining(warning), findsNothing);
  });

  testWidgets('replacement alerts lead the standing warnings until cancelled', (
    tester,
  ) async {
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..replacement = replacementAlertRow('pending');
    await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    String notice() => tester.getSemantics(byId('safe-mode')).label;
    expect(notice(), startsWith('Alert: unknown device started'));
    expect(notice(), contains('pending'));
    expect(notice(), contains('Started: 2027-01-01 08:00:00 UTC'));
    expect(notice(), contains('Earliest completion: 2027-01-15 08:00:00 UTC'));
    expect(notice(), contains('Close chat'));
    expect(notice(), contains('Replacement alerts'));
    expect(notice(), contains('request cancellation'));
    for (final here in [true, false]) {
      driver
        ..replacement = {
          ...replacementAlertRow('pending'),
          'known_initiator': true,
          'this_device': here,
          'device': here ? _local : _author,
        }
        ..push();
      await tester.pumpAndSettle();
      expect(
        notice(),
        contains(
          here ? 'started on this device.' : 'started on another known device.',
        ),
      );
      expect(notice(), isNot(contains('unknown device')));
      expect(notice(), isNot(contains('You requested')));
      expect(notice(), contains('Earliest completion:'));
      if (here) {
        expect(notice(), contains('keep the new code'));
        expect(notice(), contains('cancel there'));
        expect(notice(), isNot(contains('cancellation now')));
      } else {
        expect(notice(), contains('request cancellation now'));
      }
    }
    driver.warning = 'History incomplete';
    for (final phase in ['finalized', 'superseded', 'unavailable']) {
      driver
        ..replacement = phase == 'unavailable'
            ? {'phase': phase}
            : replacementAlertRow(phase)
        ..push();
      await tester.pumpAndSettle();
      expect(notice().split('\n').first, contains(phase));
      expect(notice(), contains('Warning: History incomplete'));
      expect(notice(), isNot(contains('request cancellation')));
    }
    driver
      ..replacement = replacementAlertRow('cancelled')
      ..push();
    await tester.pumpAndSettle();
    expect(notice(), 'Warning: History incomplete');
    expect(find.text('Review'), findsNothing);
    for (final phase in ['cancelled', 'pending', 'superseded', 'finalized']) {
      driver
        ..replacement = {
          ...replacementAlertRow(phase),
          'live_status_lost': true,
        }
        ..push();
      await tester.pumpAndSettle();
      expect(notice(), contains('Live status lost.'));
      expect(notice(), contains('Last verified status: $phase'));
      expect(notice(), contains('Warning: History incomplete'));
      expect(find.text('Review').hitTestable(), findsOneWidget);
    }
  });

  testWidgets(
    'review shows full details alongside warnings at 320 × 480 and 3×',
    (tester) async {
      tester.platformDispatcher.textScaleFactorTestValue = 3;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final driver = _Driver()
        ..replacement = replacementAlertRow('pending')
        ..warning = 'History incomplete';
      final store = await pumpApp(
        tester,
        core: driver,
        size: const Size(320, 480),
      );
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      checkFit(tester, 'replacement warning');
      final notice = tester.getSemantics(byId('safe-mode')).label;
      expect(notice, contains('History incomplete'));
      expect(
        tester.getSemantics(byId('safe-audience')).label,
        contains('Safe mode: text only'),
      );
      await tester.tap(find.byTooltip('Review replacement alert'));
      await tester.pumpAndSettle();
      checkFit(tester, 'replacement review');
      final details = find.descendant(
        of: byId('dialog'),
        matching: find.textContaining(_local),
      );
      expect(details, findsOneWidget);
      expect(tester.widget<Text>(details).data, contains('old recovery code'));
      await pressKey(tester, LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(typingGoesTo(tester, _chat), isTrue);
    },
  );

  testWidgets(
    'empty General offers invitations, then follows live membership',
    (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(340, 460);
      addTearDown(tester.view.reset);
      final driver = _Driver()
        ..chats = [_sealed, safeChannel]
        ..defaultChat = _general
        ..memberCount = 1;
      final store = Store(driver, clientId: 'test');
      addTearDown(store.close);
      await tester.pumpWidget(
        LaliaApp(
          store: store,
          onOpenSetup: ({required showAlerts}) =>
              fail('must ask before closing chat'),
        ),
      );
      await tester.pumpAndSettle();
      final invite = find.text('Invite a member');
      expect(find.textContaining('people who join later'), findsOneWidget);
      expect(typingGoesTo(tester, _general), isTrue);
      await tester.ensureVisible(invite);
      await tester.tap(invite);
      await tester.pumpAndSettle();
      expect(find.text('Open account setup'), findsOneWidget);
      await pressKey(tester, LogicalKeyboardKey.escape);
      driver
        ..memberCount = 2
        ..push();
      await tester.pumpAndSettle();
      expect(invite, findsNothing);
      expect(find.text('View connections'), findsOneWidget);
      await tester.ensureVisible(find.text('View connections'));
      await tester.tap(find.text('View connections'));
      await tester.pumpAndSettle();
      expect(find.text('Device connections · 0 of 0'), findsOneWidget);
      await pressKey(tester, LogicalKeyboardKey.escape);
      driver.routes[_author] = {'status': 'online'};
      driver.push();
      await tester.pumpAndSettle();
      expect(find.text('View connections'), findsNothing);
      expect(find.text('Waiting for a connection'), findsNothing);
      expect(find.text('Start the conversation'), findsOneWidget);
      driver
        ..routes.clear()
        ..readOnly = _upgrade
        ..receiveOnly = true
        ..push();
      await tester.pumpAndSettle();
      expect(find.textContaining('post now'), findsNothing);
      expect(find.text('View connections'), findsNothing);
      driver.history.add(_post('first', chat: _general));
      driver.push();
      await tester.pumpAndSettle();
      expect(find.text('No messages on this device'), findsNothing);
      expect(store.state.rowsOf(_general), hasLength(1));
      await tester.pumpWidget(const SizedBox());
    },
  );

  testWidgets('a solo account without setup does not wait for a peer', (
    tester,
  ) async {
    final driver = _Driver()
      ..chats = [_sealed]
      ..defaultChat = _general
      ..memberCount = 1;
    await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    expect(find.text('Start the conversation'), findsOneWidget);
    expect(find.textContaining('when a peer connects'), findsNothing);
    expect(find.text('Invite a member'), findsNothing);
  });

  testWidgets(
    'devices and recovery opens setup from the drawer without an alert',
    (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(320, 480);
      addTearDown(tester.view.reset);
      final driver = _Driver()..defaultChat = _chat;
      final store = Store(driver, clientId: 'test');
      final events = <String>[];
      driver.snapshots.listen(null, onDone: () => events.add('closed'));
      await tester.pumpWidget(
        LaliaApp(
          store: store,
          onOpenSetup: ({required showAlerts}) =>
              events.add(showAlerts ? 'alerts' : 'profile'),
        ),
      );
      await tester.pumpAndSettle();
      store.dispatch(const DrawerChanged(true));
      await tester.pumpAndSettle();
      await tester.tap(byId('settings'));
      await tester.pumpAndSettle();
      await tester.ensureVisible(byId('network-setup'));
      await tester.tap(byId('network-setup'));
      await tester.pumpAndSettle();
      expect(store.state.drawerOpen, isFalse);
      expect(events, isEmpty);
      expect(
        find.textContaining('saves your drafts and closes chat'),
        findsOneWidget,
      );
      expect(find.text('Manage devices'), findsNothing);
      final confirm = find.text('Open account setup');
      await tester.ensureVisible(confirm);
      await tester.tap(confirm);
      await tester.pump();
      expect(events, ['closed', 'profile']);
      await tester.pumpWidget(const SizedBox());
    },
  );

  testWidgets(
    'review waits for consent and a clean shutdown before opening setup',
    (tester) async {
      final driver = _Driver()
        ..chats = _both
        ..defaultChat = _general
        ..replacement = replacementAlertRow('pending');
      final memory = Memory();
      final store = Store(
        driver,
        clientId: 'test',
        drafts: SessionDrafts(NetworkDraftStorage(memory)),
      );
      final events = <String>[];
      driver.snapshots.listen(null, onDone: () => events.add('closed'));
      await tester.pumpWidget(
        LaliaApp(
          store: store,
          onOpenSetup: ({required showAlerts}) =>
              events.add(showAlerts ? 'setup' : 'profile'),
        ),
      );
      await tester.pumpAndSettle();
      Future<void> review() async {
        await tester.tap(find.text('Review'));
        await tester.pumpAndSettle();
        expect(events, isEmpty);
      }

      final confirm = find.text('Close chat and open alerts in setup');
      await review();
      await pressKey(tester, LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(events, isEmpty);
      memory.failure = DraftFailure.full;
      await tester.enterText(composer(_general), 'save this');
      await review();
      await tester.ensureVisible(confirm);
      await tester.tap(confirm);
      await tester.pumpAndSettle();
      expect(store.state.dialog, isA<DraftsDialog>());
      expect(events, isEmpty);
      memory.failure = null;
      await pressKey(tester, LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(store.state.conv(_general).draft, 'save this');
      await review();
      await tester.ensureVisible(confirm);
      await tester.tap(confirm);
      await tester.pump();
      expect(events, ['closed', 'setup']);
      await tester.pumpWidget(const SizedBox());
    },
  );

  test('only a true receive-only hint explains a network restriction', () {
    for (final hint in [
      true,
      false,
      null,
      'true',
      {'future': 1},
    ]) {
      final fields = {...wire, 'network_receive_only': hint};
      expect(Snapshot.fromJson(fields).networkReceiveOnly, isFalse);
      final snapshot = Snapshot.fromJson({
        ...fields,
        'network_read_only': 'Sending paused.',
      }).unprompted;
      expect(snapshot.networkReceiveOnly, hint == true);
      expect(snapshot.toJson(), containsPair('network_receive_only', hint));
    }
  });

  test('chat snapshots omit private setup replies on decode and copy', () {
    final snapshot = Snapshot.decode(
      jsonEncode({
        ...wire,
        'setup': {'name': 'Private'},
        'invite_created': {
          'link': 'lalia:invite/SECRET',
          'expires': 1800000000,
        },
        'future_field': true,
      }),
    );
    for (final view in [snapshot, snapshot.unprompted]) {
      final json = view.toJson();
      expect(json, isNot(contains('setup')));
      expect(json, isNot(contains('invite_created')));
      expect(json['future_field'], isTrue);
    }
  });

  test('only Safe mode and gaps reject rich history', () {
    for (final row in [
      _post('one'),
      _post('ordinary', chat: _general),
      Row.fromJson({..._retry.toJson(), 'chat': _general}),
      _retry,
      _gap(_author, 'author'),
      _gap(_author, 'missing', chat: _general),
      _gap(_author, 'unknown', chat: _private.id),
    ]) {
      Snapshot decode(Map<String, Object?> fields) => Snapshot.fromJson({
        ...wire,
        'rows': [
          {...row.toJson(), ...fields},
        ],
      });
      decode({'future_field': true, 'reply': null});
      for (final fields in [
        {'reply': 'one'},
        {'reply_event': _author},
        {'reply_event': _author, 'reply_unavailable': true},
        {'file': FileRef(sender: _author, id: 'file').toJson()},
        {
          'preview': const LinkPreview(
            'https://example.org',
            'title',
            '',
          ).toJson(),
        },
        {
          'reactions': {
            '👍': Reaction(members: [_author], pending: false).toJson(),
          },
        },
      ]) {
        if (row.chat == _general && row.gap == null) {
          final snapshot = decode(fields);
          expect(snapshot.rows.single.toJson(), {...row.toJson(), ...fields});
        } else {
          expect(
            () => decode(fields),
            throwsFormatException,
            reason: '$row $fields',
          );
        }
      }
    }
  });

  test('legacy General quotes cannot be mistaken for signed targets', () async {
    final reply = Row.fromJson({
      ..._retry.toJson(),
      'chat': _general,
      'id': _author,
      'reply': 'earlier',
    });
    final driver = _Driver()
      ..chats = _both
      ..replies = true
      ..history = [reply, _post('different', chat: _general, event: _author)];
    final disk = NetworkDraftStorage(Memory());
    disk.open(Snapshot.fromJson(wire).identity);
    disk.replace(
      DraftCheckpoint(
        chats: [
          {
            'chat': _general,
            'drafts': [
              ['draft', 5, 5, reply.id],
            ],
          },
        ],
      ),
    );
    disk.close();
    final store = Store(driver, clientId: 'test', drafts: SessionDrafts(disk));
    addTearDown(driver.close);
    addTearDown(store.close);
    expect(await store.flushDrafts(), isTrue);
    store.dispatch(const SelectChat(_general));
    expect(store.state.row(_general, reply.id)!.reply, 'earlier');
    expect(store.state.canShare(_general), isFalse);
    store.dispatch(const DraftChanged(_general, 'draft', 0, 2));
    store.dispatch(RetrySend(_general, reply.id));
    store.dispatch(const Submit(_general));
    expect(await store.flushDrafts(), isTrue);
    expect(driver.ops('retry'), isEmpty);
    expect(driver.ops('submit'), isEmpty);
    expect(store.state.conv(_general).draft, 'draft');
    store.dispatch(Reply(_general, _author));
    expect(store.state.canSubmit(_general), isTrue);
    store.dispatch(const CancelQuote(_general));
    store.dispatch(const Submit(_general));
    expect(await store.flushDrafts(), isTrue);
    expect(driver.ops('submit').single['reply'], isNull);
  });

  test('only an inert gap may omit a network author identity', () {
    final post = _post('one').toJson();
    final gap = _gap('1' * 64, 'future').toJson();
    for (final row in [
      for (final author in ['', 'You', 'mira', _author.toUpperCase(), 'f' * 63])
        {...post, 'author': author, 'gap': null},
      {...post, 'event_id': 'abc'},
      {...post, 'reply_event': _author.toUpperCase()},
      {...post, 'reply_event': 'abc'},
      {...post, 'reply_unavailable': 'true'},
      {...post, 'disputed': 'true'},
      {...post, 'already_displayed': 'true'},
      {...post, 'gap': false},
      {...gap, 'text': 'hidden post'},
      {...gap, 'author': 'mira'},
      {...gap, 'author': localMember},
      {...gap, 'peer': true},
      {...gap, 'reply': 'one'},
    ]) {
      expect(
        () => Snapshot.fromJson({
          ...wire,
          'rows': [row],
        }),
        throwsFormatException,
        reason: '$row',
      );
    }
    expect(
      Snapshot.fromJson({
        ...wire,
        'rows': [gap],
      }).rows.single.gap,
      'future',
    );
  });

  test('duplicate row and event identities cannot alias a log position', () {
    final first = _post('one', event: _local).toJson();
    final second = _post('two', event: _network).toJson();
    for (final duplicate in [
      first,
      {...second, 'id': first['id']},
      {...second, 'event_id': first['event_id']},
      {..._gap('1' * 64, 'missing').toJson(), 'id': first['id']},
    ]) {
      expect(
        () => Snapshot.fromJson({
          ...wire,
          'rows': [first, duplicate],
        }),
        throwsFormatException,
      );
    }
  });

  testWidgets('Safe mode waits for an explicit choice at 320 × 480 and 3×', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final driver = _Driver()
      ..chats = [
        Chat.fromJson({...safeChannel.toJson(), 'encrypted': true}),
      ]
      ..routes = {
        _relay: {'status': 'online', 'safe_mode': 'text_only'},
      };
    final store = await pumpApp(
      tester,
      core: driver,
      size: const Size(320, 480),
    );
    await tester.pumpAndSettle();
    expect(store.state.activeChat, isNull);
    expect(find.byType(Log), findsNothing);
    expect(composer(_chat), findsNothing);
    expect(cutText(tester), isEmpty);
    await tester.tap(find.text('Open Safe mode'));
    await tester.pumpAndSettle();
    expect(store.state.activeChat, _chat);
    expect(driver.ops('submit'), isEmpty);
    expect(find.bySemanticsLabel('Safe mode, Channel'), findsOneWidget);
    final notice = tester.getSemantics(byId('safe-audience')).label;
    expect(notice, contains('Everyone on the network'));
    expect(notice, contains('No conversation encryption'));
    expect(notice, contains('about a week after first receipt'));
    expect(
      tester.getSemantics(byId('safe-mode')).label,
      contains('Unnamed member · text only'),
    );
    expect(typingGoesTo(tester, _chat), isTrue);
    expect(composer(_chat).hitTestable(), findsOneWidget);
    expect(tester.getSize(find.byType(Log)).height, greaterThan(75));
    expect(byId('attach:$_chat'), findsNothing);
    expect(byId('calendar:$_chat'), findsNothing);
    expect(byId('watch-open:$_chat'), findsNothing);
    await tester.enterText(composer(_chat), '😀' * 4000);
    await tester.pumpAndSettle();
    final counter = find.text('16,000 / 16,384 UTF-8 bytes');
    expect(counter.hitTestable(), findsOneWidget);
    expect(composer(_chat).hitTestable(), findsOneWidget);
    const url = 'https://example.org/';
    await tester.enterText(composer(_chat), url);
    driver.routes = {};
    driver.push();
    await tester.pumpAndSettle();
    expect(store.state.online, isFalse);
    expect(counter, findsNothing);
    expect(store.state.conv(_chat).draft, url);
    expect(driver.ops('submit'), isEmpty);
    await chord(tester, LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    final post = driver.ops('submit').single;
    expect(post['chat'], _chat);
    expect(post['text'], url);
    expect(post['reply'], isNull);
    expect(driver.ops('preview'), isEmpty);
    expect(store.state.pending, isEmpty);
    expect(store.state.memberName(localMember), 'You');
    expect(find.text('Queued on this device'), findsOneWidget);
    expect(
      tester.getSemantics(byId('safe-audience')).label,
      contains('text only'),
    );
  });

  testWidgets(
    'a late /nick receipt preserves a new GTK preedit and keyboard focus',
    (tester) async {
      final driver = _Driver()
        ..chats = _both
        ..defaultChat = _general
        ..canRename = true;
      final store = await pumpApp(tester, core: driver);
      await tester.pumpAndSettle();
      driver.hold = true;
      await tester.enterText(composer(_general), '/nick Sam Lee');
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      expect(driver.ops('set_self_name').single['name'], 'Sam Lee');
      expect(driver.ops('submit'), isEmpty);
      tester.testTextInput.updateEditingValue(
        const TextEditingValue(
          text: '/nick Sam Lee',
          selection: TextSelection(baseOffset: 0, extentOffset: 13),
        ),
      );
      const preview = TextEditingValue(
        text: 'ㅎ',
        composing: TextRange(start: 0, end: 1),
        selection: TextSelection.collapsed(offset: 1),
      );
      tester.testTextInput.updateEditingValue(preview);
      driver.deliverAll();
      await tester.pump();
      expect(
        tester.widget<TextField>(composer(_general)).controller!.value,
        preview,
      );
      expect(typingGoesTo(tester, _general), isTrue);
      tester.testTextInput.enterText('한');
      expect(store.state.conv(_general).draft, '한');
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'only a listed, ordinary invitation default opens a fresh window',
    (tester) async {
      final driver = _Driver()
        ..chats = _both
        ..history = [_post('public', event: _relay)];
      final store = await pumpApp(tester, core: driver);
      expect(store.state.activeChat, isNull);
      for (final suggestion in [_chat, '#unknown', _private.id, _general]) {
        driver
          ..defaultChat = suggestion
          ..chats = suggestion == _general
              ? const [safeChannel]
              : const [..._both, _private]
          ..push();
        await tester.pumpAndSettle();
        expect(store.state.activeChat, isNull);
        expect(find.byType(Log), findsNothing);
        expect(driver.ops('displayed'), isEmpty);
      }
      driver
        ..chats = const [safeChannel, generalChannel]
        ..push();
      await tester.pumpAndSettle();
      expect(typingGoesTo(tester, _general), isTrue);
      expect(byId('safe-mode'), findsNothing);
      expect(driver.ops('displayed'), isEmpty);
      await tester.tap(byId('chat:$_chat'));
      driver.push();
      await tester.pumpAndSettle();
      expect(typingGoesTo(tester, _chat), isTrue);
      expect(driver.ops('displayed').single['chat'], _chat);
    },
  );

  testWidgets('a late default leaves keyboard navigation in progress', (
    tester,
  ) async {
    final driver = _Driver()..chats = _both;
    final store = await pumpApp(tester, core: driver);
    await tabTo(tester, 'chat:$_chat');
    driver
      ..defaultChat = _general
      ..history = [_post('new', chat: _general, event: _author)]
      ..push();
    await tester.pumpAndSettle();
    expect(store.state.activeChat, isNull);
    expect(driver.ops('displayed'), isEmpty);
    await pressKey(tester, LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, _chat), isTrue);
    expect(driver.ops('displayed'), isEmpty);
  });

  test('the open conversation is saved without a close', () async {
    final dir = Directory.systemTemp.createTempSync('network-browse-');
    addTearDown(() => dir.deleteSync(recursive: true));
    final file = File('${dir.path}/network-$_network-$_local.channels');
    final store = await _open(_Driver(stateFile: dir.path)..chats = _both);
    await store.flushChannelPreferences();
    for (final chat in [_chat, _general, _chat]) {
      store.dispatch(SelectChat(chat));
      expect(store.channelPreferencesBusy, isTrue, reason: 'saves by itself');
      expect(file.existsSync(), isFalse, reason: 'one write for all of them');
    }
    await store.flushChannelPreferences();
    expect(jsonDecode(file.readAsStringSync())['lastChat'], _chat);
    store.dispatch(const SelectChat(_general));
    await store.flushChannelPreferences();
    expect(jsonDecode(file.readAsStringSync())['lastChat'], _general);
    store.dispatch(const SelectChat(_chat));
    await store.close();
    expect(jsonDecode(file.readAsStringSync())['lastChat'], _chat);
    final saved = file.statSync().modified;
    final next = await _open(_Driver(stateFile: dir.path)..chats = _both);
    await next.flushChannelPreferences();
    expect(next.initialNetworkChat, _chat);
    next.dispatch(const SelectChat(_general));
    next.dispatch(const SelectChat(_chat));
    await next.close();
    expect(file.statSync().modified, saved);
  });

  test(
    'a busy preferences writer cannot hide the saved conversation',
    () async {
      final dir = Directory.systemTemp.createTempSync('network-busy-');
      addTearDown(() => dir.deleteSync(recursive: true));
      final first = await _open(_Driver(stateFile: dir.path)..chats = _both);
      first.dispatch(const SelectChat(_general));
      first.dispatch(const DraftChanged(_general, 'private', 7, 7));
      first.dispatch(const SelectChat(_chat));
      first.dispatch(const DraftChanged(_chat, 'public', 6, 6));
      await first.close();

      final driver = _Driver(stateFile: dir.path)
        ..defaultChat = _general
        ..chats = _both;
      final store = await _open(driver);
      await store.flushChannelPreferences();
      store.dispatch(
        ToggleChannelOption(store.state.channelScope, _chat, ChannelOption.dim),
      );
      expect(store.channelPreferencesBusy, isTrue);
      driver
        ..history = [_post('new', chat: _general, event: _author)]
        ..push();
      expect(store.initialNetworkChat, _chat);
      expect(store.state.conv(_general).draft, 'private');
      expect(store.state.conv(_chat).draft, 'public');
      driver
        ..chats = const [generalChannel]
        ..push();
      expect(store.initialNetworkChat, _general);
      store.dispatch(const SelectChat(_general));
      await store.flushChannelPreferences();
      expect(store.state.channelPrefs.lastChat, _general);
      expect(store.state.activeChat, _general);
      expect(driver.ops('submit'), isEmpty);
    },
    skip: needsDrafts,
  );

  testWidgets('busy saved Safe mode wins; only the foreground log advances', (
    tester,
  ) async {
    final driver = _Driver()
      ..chats = _both
      ..history = [
        _post('first', chat: _general, event: _author),
        _post('same id', event: _relay),
      ];
    final store = await pumpApp(tester, core: driver);
    store.dispatch(
      ChannelPreferencesReceived(
        store.state.channelScope,
        const ChannelPreferences(lastChat: _chat, dimmed: {_chat}),
      ),
    );
    driver
      ..defaultChat = _general
      ..hold = true
      ..history.add(_post('busy', event: _network))
      ..push();
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, _chat), isTrue);
    expect(find.textContaining('No conversation encryption'), findsOneWidget);
    List<(Object?, Object?)> reports() => [
      for (final op in driver.ops('displayed')) (op['chat'], op['event_id']),
    ];
    expect(reports(), [(_chat, _network)]);
    store.dispatch(const WindowFocusChanged(false));
    store.dispatch(const SelectChat(_general, beside: true));
    store.dispatch(const FocusItem(_general));
    await tester.pumpAndSettle();
    expect(byId('safe-mode'), findsNothing);
    final audience = byId('safe-audience');
    expect(
      find.descendant(of: pane(_chat), matching: audience),
      findsOneWidget,
    );
    expect(
      tester.getSemantics(audience).label,
      contains('No conversation encryption'),
    );
    expect(
      find.descendant(of: pane(_general), matching: audience),
      findsNothing,
    );
    expect(reports(), [(_chat, _network)]);
    store.dispatch(const WindowFocusChanged(true));
    await tester.pumpAndSettle();
    expect(reports(), [(_chat, _network), (_general, _author)]);
    driver
      ..hold = false
      ..deliverAll();
    // Expiring Safe's latest event must not move General's boundary.
    driver.history.removeLast();
    driver.push();
    store.dispatch(const FocusItem(_chat));
    await tester.pumpAndSettle();
    store.dispatch(const FocusItem(_general));
    driver.history.add(
      _disputed(_post('same id', chat: _general, event: _local)),
    );
    driver.push();
    await tester.pumpAndSettle();
    expect(find.textContaining('Disputed order'), findsOneWidget);
    expect(reports(), [
      (_chat, _network),
      (_general, _author),
      (_general, _local),
    ]);
    expect(store.state.displaying, isEmpty);
  });

  testWidgets('only a current per-chat assertion labels General encrypted', (
    tester,
  ) async {
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general;
    final store = await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    expect(find.text('Channel'), findsNothing);
    for (final encrypted in [true, false, true, null, true, 'true', 1]) {
      final snapshot = Snapshot.fromJson({
        ...wire,
        'rev': store.state.core.rev + 1,
        'chats': [
          safeChannel.toJson(),
          {...generalChannel.toJson(), 'encrypted': encrypted},
        ],
      });
      expect(
        snapshot.chats.last.encrypted,
        encrypted is bool ? encrypted : null,
      );
      store.dispatch(CoreSnapshot(snapshot));
      await tester.pumpAndSettle();
      expect(
        find.bySemanticsLabel('General, Encrypted channel'),
        encrypted == true ? findsOneWidget : findsNothing,
      );
      expect(find.text('Channel'), findsNothing);
      expect(find.textContaining('No conversation encryption'), findsNothing);
    }
  });

  testWidgets('General keeps the draft when unlisted at 320 × 480 and 3×', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final driver = _Driver()
      ..chats = [_sealed, safeChannel]
      ..defaultChat = _general;
    await pumpApp(tester, core: driver, size: const Size(320, 480));
    await tester.pumpAndSettle();
    await tester.enterText(composer(_general), 'keep this');
    driver
      ..chats = const [safeChannel]
      ..push();
    await tester.pumpAndSettle();
    checkFit(tester, 'unavailable General');
    const notice = 'General is unavailable. Your draft is kept.';
    expect(beginningOf(find.text(notice)), findsOneWidget);
    expect(tester.getSemantics(byId('safe-mode')).label, notice);
    expect(typingGoesTo(tester, _general), isTrue);
    expect(
      tester.widget<TextField>(composer(_general)).controller!.text,
      'keep this',
    );
  });

  testWidgets('General queues under snapshot text_only at 320 × 480 and 3×', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final driver = _Driver()
      ..chats = [_sealed, safeChannel]
      ..defaultChat = _general
      ..safeMode = 'text_only';
    await pumpApp(tester, core: driver, size: const Size(320, 480));
    await tester.pumpAndSettle();
    checkFit(tester, 'restricted General');
    expect(find.bySemanticsLabel('General, Encrypted channel'), findsOneWidget);
    final notice = tester.getSemantics(byId('safe-mode')).label;
    expect(notice, contains('text only'));
    expect(notice, isNot(contains('Sending is paused')));
    expect(notice, isNot(contains('No conversation encryption')));
    expect(typingGoesTo(tester, _general), isTrue);
    expect(composer(_general).hitTestable(), findsOneWidget);
    await tester.enterText(composer(_general), 'queued');
    await tester.pumpAndSettle();
    await tester.tap(byId('send:$_general'));
    await tester.pumpAndSettle();
    checkFit(tester, 'queued General');
    expect(driver.ops('submit').single['chat'], _general);
    expect(find.text('Queued on this device'), findsOneWidget);
  });

  testWidgets(
    'switching from Safe mode restores the General audience and draft',
    (tester) async {
      final driver = _Driver()
        ..chats = _both
        ..defaultChat = _general;
      final store = await pumpApp(tester, core: driver);
      await tester.pumpAndSettle();
      await tester.enterText(composer(_general), 'for General');
      store.dispatch(const SelectChat(_chat, beside: true));
      store.dispatch(const FocusItem(_chat));
      await tester.pumpAndSettle();
      await tester.enterText(composer(_chat), 'for everyone');
      await tester.pumpAndSettle();
      expect(typingGoesTo(tester, _chat), isTrue);
      expect(store.state.activeChat, _chat);
      expect(byId('send:$_general'), findsNothing);
      await tester.tap(pane(_general));
      await tester.pumpAndSettle();
      expect(typingGoesTo(tester, _general), isTrue);
      expect(composer(_chat), findsNothing);
      await tester.tap(byId('send:$_general'));
      await tester.pumpAndSettle();
      final post = driver.ops('submit').single;
      expect((post['chat'], post['text']), (_general, 'for General'));
      expect(store.state.conv(_chat).draft, 'for everyone');
      expect(store.state.conv(_general).draft, isEmpty);
    },
  );

  property('pane, focus and link changes cannot redirect a queued Send', (
    tc,
  ) async {
    final driver = _Driver()..chats = _both;
    final store = Store(
      driver,
      clientId: 'test',
      drafts: SessionDrafts(_AsyncDisk()),
    );
    try {
      expect(await store.flushDrafts(), isTrue);
      driver.hold = true;
      store.dispatch(const SelectChat(_general));
      store.dispatch(const SelectChat(_chat, beside: true));
      final drafts = {_general: '', _chat: ''};
      final sent = <(String, String)>[];
      for (var i = 0; i < 8; i++) {
        final chat = tc.draw(sampled([_general, _chat]));
        final other = chat == _general ? _chat : _general;
        store.dispatch(const ViewportChanged(fit: 2, lines: 40));
        store.dispatch(FocusItem(chat));
        final text = '$chat draft $i';
        store.dispatch(DraftChanged(chat, text, 0, 0));
        drafts[chat] = text;
        store.dispatch(FocusItem(other));
        final folded = tc.draw(booleans());
        if (folded) store.dispatch(const ViewportChanged(fit: 1, lines: 40));
        expect(store.state.activeChat, other);
        store.dispatch(Submit(chat));
        expect(driver.ops('submit'), hasLength(sent.length));
        if (!folded) {
          sent.add((chat, text));
          drafts[chat] = '';
        }
        if (tc.draw(booleans())) store.dispatch(FocusItem(chat));
        store.dispatch(WindowFocusChanged(tc.draw(booleans())));
        driver
          ..safeMode = tc.draw(booleans()) ? 'text_only' : null
          ..push();
        if (driver.waiting.isNotEmpty && tc.draw(booleans())) driver.deliver();
        expect(await store.flushDrafts(), isTrue);
        expect([
          for (final op in driver.ops('submit')) (op['chat'], op['text']),
        ], sent);
        for (final entry in drafts.entries) {
          expect(store.state.conv(entry.key).draft, entry.value);
        }
      }
      driver.deliverAll();
      expect(store.state.pending, isEmpty);
    } finally {
      await store.close();
      await driver.close();
    }
  });

  testWidgets(
    'network menu names a single operable button with its time and actions',
    (tester) async {
      final post = Row.fromJson({
        ..._post('question', chat: _general, event: _author).toJson(),
        'ts': 1,
      });
      final driver = _Driver()
        ..chats = _both
        ..defaultChat = _general
        ..history = [post];
      await pumpApp(tester, core: driver);
      final actions = ident('actions', _general, post.id);
      for (final (reply, react) in [
        (false, false),
        (false, true),
        (true, true),
        (true, false),
      ]) {
        driver
          ..replies = reply
          ..reactions = react
          ..push();
        await tester.pumpAndSettle();
        final button = tester.getSemantics(byId(actions));
        expect(focusActions(tester, actions), 1);
        expect(
          button,
          isSemantics(isButton: true, hasTapAction: true, isFocusable: true),
        );
        expect(button.label, contains(clock(1)));
        expect(button.label, contains('Copy author ID'));
        expect(button.label.contains('Reply'), reply);
        expect(button.label.contains('React'), react);
      }
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('an open file reply follows the signed event across ID reuse', (
    tester,
  ) async {
    final event = '1' * 64;
    final post = Row(
      chat: _general,
      id: 'same',
      eventId: event,
      author: _author,
      text: 'report.zip',
      file: FileRef(sender: _author, id: event),
      status: 'received',
    );
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..replies = true
      ..history = [post]
      ..names = {
        _author: {'local_label': 'שלום', 'account': _network},
        _relay: {'self_name': 'שלום'},
      };
    final store = await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    await tester.tap(byId(ident('actions', _general, post.id)));
    await tester.pumpAndSettle();
    expect(find.bySemanticsLabel('React 👍'), findsNothing);
    final replacement = Row.fromJson({
      ..._post('replacement', chat: _general, event: _relay).toJson(),
      'id': post.id,
    });
    final moved = Row.fromJson({...post.toJson(), 'id': 'event:$event'});
    driver
      ..history = [replacement, moved]
      ..push();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Reply in General'));
    await tester.pumpAndSettle();
    final quote = byId(ident('quote', _general));
    expect(store.state.conv(_general).quote, event);
    expect(tester.getSemantics(quote).label, contains('\u2068שלום\u2069 · #1'));
    expect(tester.getSemantics(quote).label, contains('report.zip'));
    expect(store.state.canShare(_general), isFalse);
    expect(store.state.canAttachIn(_general), isFalse);
    await tester.enterText(composer(_general), 'https://example.org');
    for (final (flag, rows, reason) in [
      (false, [moved], 'Replies disabled'),
      (true, [replacement], 'Original message unavailable'),
    ]) {
      driver
        ..replies = flag
        ..history = rows
        ..push();
      await tester.pumpAndSettle();
      expect(
        tester.getSemantics(quote).label,
        contains('Reply paused: $reason'),
      );
      expect(tester.getSemantics(quote).label, isNot(contains('replacement')));
      expect(focusActions(tester, 'send:$_general'), 0);
      await chord(tester, LogicalKeyboardKey.enter);
      expect(driver.ops('submit'), isEmpty);
      expect(store.state.conv(_general).draft, 'https://example.org');
      expect(store.state.conv(_general).quote, event);
    }
    driver
      ..history = [replacement, moved]
      ..push();
    await tester.pumpAndSettle();
    driver.hold = true;
    await tester.tap(byId('send:$_general'));
    final sent = driver.ops('submit').single;
    expect(sent['reply'], event);
    expect(sent['text'], 'https://example.org');
    expect(driver.ops('preview'), isEmpty);
    expect(driver.ops('file'), isEmpty);
  });

  testWidgets('only current General history can supply a signed excerpt', (
    tester,
  ) async {
    final event = '1' * 64;
    final parent = Row.fromJson({
      ..._post('parent', chat: _general, event: event).toJson(),
      'text': 'hello\u2069\u202eworld',
    });
    final other = Row.fromJson({
      ..._post('wrong', chat: _general, event: _relay).toJson(),
      'id': event,
    });
    final reply = Row.fromJson({
      ..._post('answer', chat: _general, event: _local).toJson(),
      'reply_event': event,
      'reply': other.id,
    });
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..history = [other, reply];
    final store = await pumpApp(tester, core: driver);
    final excerpt = ident('excerpt', _general, reply.id);
    for (final history in [
      [other, reply],
      [_post('Safe', event: event), reply],
      [_gap('gone', 'missing', chat: _general, event: event), reply],
      [
        parent,
        Row.fromJson({...reply.toJson(), 'reply_unavailable': true}),
      ],
    ]) {
      driver
        ..history = history
        ..push();
      await tester.pumpAndSettle();
      expect(textIn(excerpt, '↳ Original message unavailable'), findsOneWidget);
      expect(focusActions(tester, excerpt), 0);
      expect(find.text(reply.text), findsOneWidget);
      expect(find.textContaining('forged'), findsNothing);
    }
    driver
      ..history = [other, parent, reply]
      ..push();
    await tester.pumpAndSettle();
    expect(
      textIn(excerpt, '↳ \u2066Unnamed member\u2069: \u2068hello  world\u2069'),
      findsOneWidget,
    );
    expect(focusActions(tester, excerpt), 1);
    expect(store.state.core.replies, isFalse);
    expect(store.state.canReply(reply), isFalse);
    final prefix = 'a' * 79;
    driver
      ..history = [
        Row.fromJson({...parent.toJson(), 'text': '${prefix}e\u0301 and more'}),
        reply,
      ]
      ..push();
    await tester.pumpAndSettle();
    expect(
      textIn(excerpt, '↳ \u2066Unnamed member\u2069: \u2068$prefix…\u2069'),
      findsOneWidget,
    );
    driver
      ..replies = true
      ..history = [_disputed(other), _disputed(parent), reply]
      ..push();
    await tester.pumpAndSettle();
    const cited =
        'Disputed order · \u2066Unnamed member\u2069: \u2068hello  world\u2069';
    expect(textIn(excerpt, '↳ $cited'), findsOneWidget);
    expect(store.state.canReply(driver.history[1]), isTrue);
    final menu = tester.getSemantics(
      byId(ident('actions', _general, parent.id)),
    );
    expect(menu.label, startsWith('Reply, '));
    expect(menu.label, endsWith(cited));
    store.dispatch(Reply(_general, event));
    await tester.pumpAndSettle();
    expect(find.text('Replying to $cited'), findsOneWidget);
    store.dispatch(Reply(_general, _local));
    expect(store.state.conv(_general).quote, _local);
  });

  testWidgets('a disputed parent keeps its identity and bounded excerpt '
      'through replacement, absence and return', (tester) async {
    await checkProperty((tc) async {
      final (event, other, answer) = _events(tc);
      final oldId = '$_author:${_bidiWord(tc)}';
      final name = _bidiWord(tc);
      final controls = tc
          .draw(
            lists(
              sampled(const [
                '\n',
                '\r',
                '\u061c',
                '\u200f',
                '\u202e',
                '\u2029',
                '\u2066',
                '\u2069',
              ]),
              minSize: 1,
              maxSize: 5,
            ),
          )
          .join();
      // Generate arbitrary scalars above the control ranges so only
      // the explicit run of controls needs replacing in the excerpt.
      final extra = tc.draw(text(minCodepoint: 0x2100, minSize: 1, maxSize: 8));
      final marks = tc.draw(
        text(minSize: 1, maxSize: 90, minCodepoint: 0x300, maxCodepoint: 0x36f),
      );
      // A cluster either fits exactly or crosses the excerpt boundary.
      final cluster = tc.draw(
        sampled([
          'e$marks',
          '👍🏽',
          '👩‍💻',
          'a${marks.padRight(90, marks[0])}',
        ]),
      );
      final lead = '${_bidiWord(tc)}$extra$controls';
      final room = tc.draw(
        integers(min: 1, max: cluster.length.clamp(1, 79 - lead.length)),
      );
      final prefix = lead.padRight(80 - room, 'x');
      final tail = tc.draw(booleans()) ? ' hidden tail' : '';
      final parent = Row(
        chat: _general,
        id: oldId,
        author: _author,
        eventId: event,
        text: '$prefix$cluster$tail',
        status: 'received',
        disputed: true,
      );
      final replacement = Row(
        chat: _general,
        id: oldId,
        author: _author,
        eventId: other,
        text: 'replacement',
        status: 'received',
        disputed: tc.draw(booleans()),
      );
      final reply = Row(
        chat: _general,
        id: '$_relay:reply',
        author: _relay,
        eventId: answer,
        text: 'answer',
        status: 'received',
        replyEvent: event,
        // A conflicting legacy hint must never supply a signed excerpt.
        reply: oldId,
      );
      final driver = _Driver()
        ..chats = _both
        ..defaultChat = _general
        ..replies = true
        ..names = {
          _author: {'self_name': name, 'account': _network},
          _relay: {'self_name': name, 'account': _local},
        }
        ..history = [parent, reply];
      final store = await pumpApp(tester, core: driver, disposeAtEnd: false);
      try {
        final excerpt = ident('excerpt', _general, reply.id);
        final quote = byId(ident('quote', _general));
        final end = room == cluster.length ? cluster : '';
        final ellipsis = end.isEmpty || tail.isNotEmpty ? '…' : '';
        final body =
            '${prefix.replaceFirst(controls, ' ' * controls.length)}$end$ellipsis';
        final cited =
            'Disputed order · \u2066\u2068$name\u2069 · #2\u2069: \u2068$body\u2069';
        void checkParent(String id) {
          expect(store.state.conv(_general).quote, event);
          expect(textIn(excerpt, '↳ $cited'), findsOneWidget);
          expect(
            tester.getSemantics(byId(excerpt)),
            isSemantics(label: '↳ $cited', isButton: true, hasTapAction: true),
          );
          expect(focusActions(tester, excerpt), 1);
          expect(tester.getSemantics(quote).label, 'Replying to $cited');
          expect(
            tester.getSemantics(byId(ident('actions', _general, id))).label,
            'Reply, Copy author ID or copy text, $cited',
          );
        }

        void checkUnavailable() {
          const missing = '↳ Original message unavailable';
          expect(textIn(excerpt, missing), findsOneWidget);
          expect(
            tester.getSemantics(byId(excerpt)),
            isSemantics(label: missing, isButton: false, hasTapAction: false),
          );
          expect(focusActions(tester, excerpt), 0);
        }

        await tester.pumpAndSettle();
        await tester.tap(byId(ident('actions', _general, oldId)));
        await tester.pumpAndSettle();
        final moved = Row.fromJson({
          ...parent.toJson(),
          'id': '$_author:event:$event',
        });
        final overtake = tc.draw(booleans());
        if (overtake) {
          driver
            ..history = [replacement, moved, reply]
            ..push();
          await tester.pumpAndSettle();
        }
        await tester.tap(find.text('Reply in General'));
        final draftText = _bidiWord(tc);
        store.dispatch(
          DraftChanged(_general, draftText, draftText.length, draftText.length),
        );
        await tester.pumpAndSettle();
        checkParent(overtake ? moved.id : oldId);
        for (final absent in [
          <Row>[],
          [_post('foreign', event: event)],
          [_gap('missing', 'missing', chat: _general, event: event)],
        ]) {
          driver
            ..history = [replacement, ...absent, reply]
            ..push();
          await tester.pumpAndSettle();
          checkUnavailable();
          expect(
            tester.getSemantics(quote).label,
            'Reply paused: Original message unavailable',
          );
          store.dispatch(const Submit(_general));
          expect(driver.ops('submit'), isEmpty);
          final draft = store.state.conv(_general);
          expect((draft.quote, draft.draft), (event, draftText));
        }

        // A later or same-depth parent can be quoted now, but is not
        // a verified ancestor, even when it sorts before the reply.
        final unavailable = Row.fromJson({
          ...reply.toJson(),
          'reply_unavailable': true,
        });
        driver
          ..history = tc.draw(booleans())
              ? [replacement, unavailable, moved]
              : [replacement, moved, unavailable]
          ..push();
        await tester.pumpAndSettle();
        checkUnavailable();
        expect(tester.getSemantics(quote).label, 'Replying to $cited');
        driver
          ..history = [replacement, moved, reply]
          ..push();
        await tester.pumpAndSettle();
        checkParent(moved.id);
        driver.hold = true;
        await tester.tap(byId('send:$_general'));
        final sent = driver.ops('submit').single;
        expect(
          (sent['chat'], sent['reply'], sent['text']),
          (_general, event, draftText),
        );
      } finally {
        await tester.pumpWidget(const SizedBox());
        await store.close();
        await driver.close();
      }
    }, testCases: 40);
  });

  testWidgets('General keeps the quoted draft usable at 320 × 480 and 3×', (
    tester,
  ) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final post = _post('long question', chat: _general, event: _author);
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..replies = true
      ..history = [post];
    final store = await pumpApp(
      tester,
      core: driver,
      size: const Size(320, 480),
    );
    await tester.pumpAndSettle();
    final actions = ident('actions', _general, post.id);
    expect(tester.getSemantics(byId(actions)).label, contains('Reply'));
    expect(focusActions(tester, actions), 1);
    await tester.ensureVisible(byId(actions));
    await tester.pumpAndSettle();
    await tester.tap(byId(actions));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Reply in General'));
    await tester.pumpAndSettle();
    await tester.enterText(composer(_general), 'one\ntwo\nthree\nfour');
    for (final (readOnly, enabled, label) in [
      ('Membership ended', true, 'Paused'),
      (null, false, 'Blocked'),
      (null, true, 'Missing'),
    ]) {
      driver
        ..history.clear()
        ..readOnly = readOnly
        ..replies = enabled
        ..push();
      await tester.pumpAndSettle();
      checkFit(tester, label);
      expect(composer(_general).hitTestable(), findsOneWidget);
      expect(byId('quote:$_general').hitTestable(), findsOneWidget);
      expect(
        tester.getSemantics(byId('quote:$_general')).label,
        contains('Reply paused'),
      );
      final reason = find.descendant(
        of: textIn('quote:$_general', label),
        matching: find.byType(RichText),
      );
      expect(
        tester.renderObject<RenderParagraph>(reason).didExceedMaxLines,
        isFalse,
        reason: label,
      );
    }
    await tester.tap(find.byTooltip('Cancel reply'));
    await tester.pumpAndSettle();
    expect(store.state.conv(_general).quote, isNull);
    expect(store.state.canSubmit(_general), isTrue);
  });

  test(
    'only a visible writable post outside Safe mode can start a reply',
    () async {
      final event = '1' * 64;
      final post = _post('one', chat: _general, event: event);
      final driver = _Driver()
        ..chats = [..._both, _private]
        ..replies = true
        ..history = [post];
      final store = await _open(driver);
      void refuse(String chat, String target) {
        store.dispatch(Reply(chat, target));
        expect(store.state.conv(chat).quote, isNull);
      }

      refuse(_general, event);
      store.dispatch(const SelectChat(_general));
      refuse(_general, post.id);
      for (final row in [
        _post('unsigned', chat: _general),
        _gap(event, 'missing', chat: _general, event: event),
        Row.fromJson({...post.toJson(), 'status': 'rejected'}),
      ]) {
        driver
          ..history = [row]
          ..push();
        refuse(_general, event);
      }
      driver
        ..history = [post]
        ..readOnly = 'No permission'
        ..push();
      refuse(_general, event);
      driver
        ..readOnly = null
        ..safeMode = 'text_only'
        ..push();
      refuse(_general, event);
      void open(String chat) {
        driver
          ..safeMode = null
          ..history = [_post('other', chat: chat, event: event)]
          ..push();
        store.dispatch(SelectChat(chat));
      }

      open(_chat);
      refuse(_chat, event);
      // Any other chat takes a reply, as General does.
      open(_private.id);
      store.dispatch(Reply(_private.id, event));
      expect(store.state.conv(_private.id).quote, event);
    },
  );

  test('losing the reply grant or target during save withholds Send', () async {
    final post = _post('parent', chat: _general, event: _author);
    final driver = _Driver()
      ..chats = _both
      ..replies = true
      ..history = [post];
    final store = Store(
      driver,
      clientId: 'test',
      drafts: SessionDrafts(_AsyncDisk()),
    );
    addTearDown(driver.close);
    addTearDown(store.close);
    expect(await store.flushDrafts(), isTrue);
    store.dispatch(const SelectChat(_general));
    store.dispatch(Reply(_general, _author));
    store.dispatch(const DraftChanged(_general, 'answer', 6, 6));
    for (final grant in [false, true]) {
      store.dispatch(const Submit(_general));
      expect(store.state.pending.values.single.quote, _author);
      driver
        ..replies = grant
        ..history = grant ? [] : [post]
        ..push();
      driver
        ..replies = true
        ..history = [post]
        ..push();
      expect(await store.flushDrafts(), isTrue);
      expect(driver.ops('submit'), isEmpty);
      final c = store.state.conv(_general);
      expect((c.draft, c.quote), ('answer', _author));
      expect(store.state.canSubmit(_general), isTrue);
    }
  });

  testWidgets('a stale General retry cannot refresh a replacement post', (
    tester,
  ) async {
    Row post(String event) =>
        Row.fromJson({..._retry.toJson(), 'chat': _general, 'event_id': event});
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..history = [post(_author)];
    await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    driver
      ..history = [post(_relay)]
      ..push();
    await tester.tap(find.text('Retry'));
    expect(driver.ops('retry'), isEmpty);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Retry'));
    expect(driver.ops('retry').single['id'], _retry.id);
  });

  testWidgets('General file reactions count accounts and toggle offline', (
    tester,
  ) async {
    final event = '1' * 64;
    final post = Row(
      chat: _general,
      id: '$_author:report',
      eventId: event,
      author: _author,
      text: 'report.zip',
      file: FileRef(sender: _author, id: event),
      status: 'received',
      reactions: {
        '👍': Reaction(
          members: [localMember, '2' * 64, '3' * 64],
          pending: true,
        ),
      },
    );
    final driver = _Driver()
      ..chats = [_sealed, safeChannel]
      ..defaultChat = _general
      ..reactions = true
      ..history = [post]
      ..files = [
        {
          ...offer(sender: _author, chat: _general, id: event).toJson(),
          'recipient': _general,
          'post_id': post.id,
          'filename': post.text,
        },
      ];
    final store = await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    expect(find.byType(FileCard), findsOneWidget);
    final chip = byId(ident('reaction', _general, post.id, '👍'));
    expect(
      tester.getSemantics(chip).label,
      '3 people reacted with \u2068👍\u2069. Remove yours',
    );
    expect(find.text('Reaction pending'), findsOneWidget);
    driver.hold = true;
    await tester.tap(chip);
    await tester.pumpAndSettle();
    await tester.tap(byId(ident('actions', _general, post.id)));
    await tester.pumpAndSettle();
    expect(find.textContaining('Reply'), findsNothing);
    expect(find.text('Copy author ID'), findsOneWidget);
    await tester.tap(find.bySemanticsLabel('React ❤️'));
    await tester.pumpAndSettle();
    final changes = driver.ops('react');
    expect(
      [for (final c in changes) (c['chat'], c['msg'], c['emoji'], c['want'])],
      [(_general, event, '👍', false), (_general, event, '❤️', true)],
    );
    expect(changes.map((c) => c['opid']).toSet(), hasLength(2));
    for (final change in changes) {
      final id = change['opid'];
      if (id is! String) fail('Missing reaction operation ID');
      expect(id.trim(), isNotEmpty);
      expect(id, isNot(contains(':')));
      expect(utf8.encode(id), hasLength(lessThanOrEqualTo(256)));
    }
    expect(store.state.canShare(_general), isFalse);
    expect(driver.ops('file'), isEmpty);
  });

  testWidgets('an open palette and rapid toggles follow the signed event', (
    tester,
  ) async {
    final event = '1' * 64;
    final other = '2' * 64;
    Row post(String id, String event) => Row(
      chat: _general,
      id: id,
      author: localMember,
      text: 'Post $event',
      status: 'queued',
      eventId: event,
      reactions: {
        '👍': Reaction(members: ['3' * 64], pending: false),
      },
    );
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..reactions = true
      ..history = [post('same', event)];
    await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    driver.hold = true;
    final chip = byId(ident('reaction', _general, 'same', '👍'));
    await tester.tap(chip);
    await tester.pumpAndSettle();
    await tester.tap(byId(ident('actions', _general, 'same')));
    await tester.pumpAndSettle();
    driver
      ..history = [post('same', other), post('event:$event', event)]
      ..push();
    await tester.pumpAndSettle();
    await tester.tap(find.bySemanticsLabel('React 👍'));
    await tester.pumpAndSettle();
    await tester.tap(chip);
    expect(
      [for (final c in driver.ops('react')) (c['msg'], c['want'])],
      [(event, true), (event, false), (other, true)],
    );

    // A push can replace the target before the old chip repaints.
    driver
      ..history = [post('same', event)]
      ..push();
    await tester.tap(chip);
    expect(driver.ops('react'), hasLength(3));
  });

  testWidgets('a stale reaction never follows a reused row ID and pending '
      'toggles stay with each signed event', (tester) async {
    await checkProperty((tc) async {
      final (event, other, third) = _events(tc);
      final self = tc.draw(booleans());
      final prefix = self ? '' : '$_author:';
      final id = '$prefix${tc.draw(sampled([_bidiWord(tc), event, other]))}';
      final emoji = tc.draw(sampled(reactionChoices));
      // Distinct signed keys even though one looks like an escaped ID.
      final custom = '${_bidiWord(tc)}:$emoji';
      final keys = [emoji, custom, custom.replaceFirst(':', '%3A')];
      final body = _bidiWord(tc);
      final mine = <(String, String)>{
        for (final target in [event, other, third])
          for (final key in keys)
            if (tc.draw(booleans())) (target, key),
      };
      Row post(String id, String target) => Row(
        chat: _general,
        id: id,
        eventId: target,
        author: self ? localMember : _author,
        status: self ? 'queued' : 'received',
        text: body,
        disputed: true,
        reactions: {
          for (final key in keys)
            key: Reaction(
              members: [_relay, if (mine.contains((target, key))) localMember],
              pending: false,
            ),
        },
      );
      final original = post(id, event);
      final replacement = post(id, other);
      final moved = post('${prefix}event:$event', event);
      final neighbour = post('$prefix$third', third);
      final driver = _Driver()
        ..chats = _both
        ..defaultChat = _general
        ..reactions = true
        ..history = [original];
      final store = await pumpApp(tester, core: driver, disposeAtEnd: false);
      try {
        await tester.pumpAndSettle();
        driver.hold = true;
        final changes = <(String, String, String, bool)>[];
        void toggle(String target, String key) {
          final pair = (target, key);
          final added = mine.add(pair);
          if (!added) mine.remove(pair);
          changes.add((_general, target, key, added));
        }

        Finder chip(Row row, String key) =>
            byId(ident('reaction', _general, row.id, key));
        void checkChips(Row row) {
          for (final key in keys) {
            final own = row.reactions[key]!.members.contains(localMember);
            final who = own ? '2 people' : '1 person';
            final action = own ? 'Remove' : 'Add';
            expect(
              tester.getSemantics(chip(row, key)),
              isSemantics(
                label: '$who reacted with \u2068$key\u2069. $action yours',
                hasTapAction: true,
                isFocusable: true,
              ),
            );
          }
        }

        checkChips(original);
        await tester.tap(chip(original, custom));
        toggle(event, custom);
        expect(driver.ops('react').single['msg'], event);
        await tester.pumpAndSettle();
        final menu = tc.draw(booleans());
        if (menu) {
          await tester.tap(byId(ident('actions', _general, id)));
          await tester.pumpAndSettle();
        }
        final target = tc.draw(
          sampled<Row?>([
            moved,
            null,
            _post('foreign', event: event),
            _gap('lost', 'missing', chat: _general, event: event),
          ]),
        );
        final enabled = tc.draw(booleans());
        driver
          ..history = [replacement, ?target]
          ..reactions = enabled
          ..push();
        // Both can be tapped before the repaint. After it the menu is there
        // only if its message is.
        final choice = menu
            ? find.bySemanticsLabel('React $emoji')
            : chip(original, custom);
        var there = true;
        if (menu && tc.draw(booleans())) {
          await tester.pumpAndSettle();
          there = target == moved;
          expect(choice, there ? findsOneWidget : findsNothing);
        }
        if (there) {
          await tester.tap(choice);
          if (enabled && target == moved) toggle(event, menu ? emoji : custom);
        }
        expect(driver.ops('react'), hasLength(changes.length));

        final rows = [replacement, moved]
          ..insert(tc.draw(integers(min: 0, max: 2)), neighbour);
        driver
          ..history = rows
          ..reactions = true
          ..push();
        await tester.pumpAndSettle();
        var previous = double.negativeInfinity;
        for (final row in rows) {
          checkChips(row);
          final top = tester.getTopLeft(chip(row, custom)).dy;
          expect(top, greaterThan(previous));
          previous = top;
        }
        final extra = tc.draw(lists(sampled(rows), minSize: 1, maxSize: 8));
        for (final row in [...rows, ...extra]) {
          final key = tc.draw(sampled(keys));
          await tester.tap(chip(row, key));
          toggle(row.eventId!, key);
        }
        // Revisit the original key on both sides of the ID reuse with
        // every change above still awaiting its acknowledgement.
        for (final row in [replacement, moved]) {
          await tester.tap(chip(row, custom));
          toggle(row.eventId!, custom);
        }
        final commands = driver.ops('react');
        expect([
          for (final c in commands)
            (c['chat'], c['msg'], c['emoji'], c['want']),
        ], changes);
        expect(
          commands.map((c) => c['opid']).toSet(),
          hasLength(changes.length),
        );
      } finally {
        await tester.pumpWidget(const SizedBox());
        await store.close();
        await driver.close();
      }
    }, testCases: 48);
  });

  testWidgets('General reaction controls recheck permission on selection', (
    tester,
  ) async {
    final event = '1' * 64;
    Row withThumb(Reaction thumb) => Row.fromJson({
      ..._post('one', chat: _general, event: event).toJson(),
      'reactions': {'👍': thumb.toJson()},
    });
    final post = withThumb(Reaction(members: ['2' * 64], pending: false));
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..history = [post];
    final store = await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    final chip = byId(ident('reaction', _general, post.id, '👍'));
    final actions = byId(ident('actions', _general, post.id));
    final choice = find.bySemanticsLabel('React 👍');
    for (final flag in [null, false]) {
      driver
        ..reactions = flag
        ..push();
      await tester.pumpAndSettle();
      expect(tester.getSemantics(chip), isSemantics(hasTapAction: false));
      await tester.tap(actions);
      await tester.pumpAndSettle();
      expect(choice, findsNothing);
      await pressKey(tester, LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      store.dispatch(ToggleReaction(_general, event, '👍'));
    }
    driver
      ..reactions = true
      ..push();
    await tester.pump();
    expect(clickedWithoutFocus(tester), isEmpty);
    expect(
      tester.getSemantics(chip),
      isSemantics(hasTapAction: true, hasFocusAction: true),
    );
    await tester.pumpAndSettle();
    await tester.tap(actions);
    await tester.pumpAndSettle();
    driver
      ..receiveOnly = true
      ..readOnly = _upgrade
      ..push();
    await tester.tap(choice);
    await tester.pumpAndSettle();
    expect(
      tester.getSemantics(chip),
      isSemantics(
        label: '1 person reacted with \u2068👍\u2069.',
        hasTapAction: false,
      ),
    );
    expect(driver.ops('react'), isEmpty);
    driver
      ..history = [withThumb(const Reaction(members: [], pending: true))]
      ..push();
    await tester.pumpAndSettle();
    expect(chip, findsNothing);
    expect(find.text('Reaction pending'), findsOneWidget);
  });

  test('General needs a visible, signed, writable post to react', () async {
    final event = '1' * 64;
    final post = _post('one', chat: _general, event: event);
    final driver = _Driver()
      ..chats = _both
      ..reactions = true
      ..history = [post];
    final store = await _open(driver);
    final toggle = ToggleReaction(_general, event, '👍');
    store.dispatch(toggle); // no General pane
    store.dispatch(const SelectChat(_general));
    expect(store.state.canReact(store.state.rowsOf(_general).single), isTrue);
    for (final invalid in ['abc', 'A' * 64, 'z' * 64]) {
      final malformed = _post('one', chat: _general, event: invalid);
      expect(store.state.canReact(malformed), isFalse);
    }
    store.dispatch(ToggleReaction(_general, post.id, '👍'));
    for (final row in [
      _post('unsigned', chat: _general),
      _gap(event, 'missing', chat: _general, event: event),
      Row.fromJson({...post.toJson(), 'status': 'rejected'}),
    ]) {
      driver
        ..history = [row]
        ..push();
      expect(store.state.canReact(row), isFalse);
      store.dispatch(toggle);
    }
    driver
      ..history = [post]
      ..safeMode = 'text_only'
      ..push();
    store.dispatch(toggle);
    driver
      ..safeMode = null
      ..chats = const [safeChannel]
      ..push();
    store.dispatch(toggle);
    store.dispatch(const SelectChat(_chat));
    driver
      ..history = [_post('public', event: event)]
      ..push();
    store.dispatch(ToggleReaction(_chat, event, '👍'));
    expect(driver.ops('react'), isEmpty);
  });

  testWidgets(
    'General queues plain text on restricted links without moving drafts',
    (tester) async {
      final incoming = _post('one', chat: _general);
      final driver = _Driver()
        ..chats = _both
        ..defaultChat = _general
        ..history = [incoming];
      final store = await pumpApp(tester, core: driver);
      await tester.pumpAndSettle();
      expect(typingGoesTo(tester, _general), isTrue);
      for (final action in ['attach', 'calendar', 'watch-open', 'files']) {
        expect(byId('$action:$_general'), findsNothing);
      }
      await tester.tap(byId(ident('actions', _general, incoming.id)));
      await tester.pumpAndSettle();
      expect(find.textContaining('Reply'), findsNothing);
      await pressKey(tester, LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      store.dispatch(Reply(_general, incoming.id));
      store.dispatch(ToggleReaction(_general, incoming.id, '👍'));
      expect(store.state.conv(_general).quote, isNull);
      expect(driver.ops('react'), isEmpty);
      await tester.enterText(composer(_general), 'é' * 8193);
      await chord(tester, LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(
        find.text('Too long: 16,386 / 16,384 UTF-8 bytes'),
        findsOneWidget,
      );
      expect(driver.ops('submit'), isEmpty);
      const url = 'https://example.org/private';
      await tester.enterText(composer(_general), url);
      driver
        ..routes = {
          _relay: {'status': 'online', 'safe_mode': 'text_only'},
        }
        ..push();
      await tester.pumpAndSettle();
      expect(find.textContaining('No conversation encryption'), findsNothing);
      expect(find.textContaining('Sending is paused'), findsNothing);
      expect(typingGoesTo(tester, _general), isTrue);
      await tester.tap(byId('chat:$_chat'));
      await tester.pumpAndSettle();
      expect(store.state.conv(_chat).draft, isEmpty);
      await tester.enterText(composer(_chat), 'public');
      await tester.tap(byId('chat:$_general'));
      await tester.pumpAndSettle();
      expect(
        tester.widget<TextField>(composer(_general)).controller!.text,
        url,
      );
      await chord(tester, LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      final post = driver.ops('submit').single;
      expect(post['chat'], _general);
      expect(post['text'], url);
      expect(post['reply'], isNull);
      expect(driver.ops('preview'), isEmpty);
      expect(find.text('Queued on this device'), findsOneWidget);
      expect(store.state.conv(_general).draft, isEmpty);
      expect(store.state.conv(_chat).draft, 'public');
    },
  );

  testWidgets('General warnings allow retry; lost access keeps local typing', (
    tester,
  ) async {
    const reason = 'Membership ended';
    const warning = 'Some history could not be restored.';
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..history = [
        Row.fromJson({..._retry.toJson(), 'chat': _general}),
      ];
    final store = await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    await tester.enterText(composer(_general), 'keep this');
    driver
      ..readOnly = reason
      ..warning = warning
      ..push();
    store.dispatch(const RetrySend(_general, 'retry'));
    await chord(tester, LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(byId('read-only:$_general'), findsOneWidget);
    expect(find.text('Retry'), findsNothing);
    expect(find.textContaining(warning), findsOneWidget);
    expect(find.textContaining('No conversation encryption'), findsNothing);
    expect(driver.ops('retry'), isEmpty);
    expect(driver.ops('submit'), isEmpty);
    driver
      ..readOnly = null
      ..chats = const [safeChannel]
      ..push();
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, _general), isTrue);
    expect(find.textContaining('General is unavailable'), findsOneWidget);
    expect(store.state.canSubmit(_general), isFalse);
    expect(store.state.initialNetworkChat, isNull);
    driver
      ..chats = _both
      ..push();
    await tester.pumpAndSettle();
    expect(store.state.canSubmit(_general), isTrue);
    expect(find.textContaining(warning), findsOneWidget);
    driver.hold = true;
    await tester.tap(find.text('Retry'));
    expect(driver.ops('retry').single['chat'], _general);
    expect(store.state.conv(_general).draft, 'keep this');
    expect(driver.ops('submit'), isEmpty);
  });

  testWidgets('narrow network navigation keeps the chosen chat across pushes', (
    tester,
  ) async {
    final driver = _Driver()..chats = const [];
    final store = await pumpApp(
      tester,
      core: driver,
      size: const Size(320, 480),
    );
    driver
      ..chats = const [safeChannel, _private]
      ..push();
    store.dispatch(
      ChannelPreferencesReceived(
        store.state.channelScope,
        const ChannelPreferences(lastChat: '#dev', dimmed: {'#dev'}),
      ),
    );
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, _private.id), isTrue);
    await tester.tap(find.byTooltip('Conversations'));
    await tester.pumpAndSettle();
    await tester.tap(byId('chat:$_chat'));
    await tester.pumpAndSettle();
    await tester.enterText(composer(_chat), 'public draft');
    driver.push();
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, _chat), isTrue);
    await alt(tester, LogicalKeyboardKey.comma, shift: true);
    driver.push();
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, _private.id), isTrue);
    expect(store.state.conv(_private.id).draft, isEmpty);
    expect(store.state.conv(_chat).draft, 'public draft');
    expect(driver.ops('submit'), isEmpty);
  });

  testWidgets('a selection during startup wins over saved options', (
    tester,
  ) async {
    final driver = _Driver()..hold = true;
    final store = await pumpApp(tester, core: driver);
    driver
      ..chats = const [safeChannel, _private]
      ..deliverAll();
    store.dispatch(const SelectChat('#dev'));
    // The last pane cannot be closed or left for an empty space. Late
    // preferences therefore cannot find an empty strip and take focus.
    store.dispatch(const CloseItem('#dev'));
    store.dispatch(const SwitchSpace(1));
    expect(store.state.activeChat, _private.id);
    store.dispatch(
      ChannelPreferencesReceived(
        store.state.channelScope,
        const ChannelPreferences(lastChat: _chat),
      ),
    );
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, _private.id), isTrue);
    expect(driver.ops('displayed'), isEmpty);
  });

  testWidgets(
    'an absent last chat leaves quiet channels for the user to open',
    (tester) async {
      final driver = _Driver()
        ..chats = const [safeChannel, _private]
        ..history = [_post('unseen', event: _author)];
      final store = await pumpApp(tester, core: driver);
      store.dispatch(
        ChannelPreferencesReceived(
          store.state.channelScope,
          const ChannelPreferences(lastChat: '#gone', dimmed: {_chat}),
        ),
      );
      await tester.pumpAndSettle();
      expect(store.state.activeChat, isNull);
      expect(driver.ops('displayed'), isEmpty);
      await tester.tap(byId('chat:$_chat'));
      await tester.pumpAndSettle();
      driver
        ..chats = const [
          safeChannel,
          _private,
          Chat(id: '#gone', name: '#gone', kind: 'channel'),
        ]
        ..push();
      await tester.pumpAndSettle();
      expect(typingGoesTo(tester, _chat), isTrue);
      expect(driver.ops('displayed').single['event_id'], _author);
    },
  );

  testWidgets('a late saved chat cannot interrupt the conversation picker', (
    tester,
  ) async {
    final driver = _Driver()..chats = const [_private];
    final store = await pumpApp(
      tester,
      core: driver,
      size: const Size(320, 480),
    );
    expect(store.state.activeChat, isNull);
    await tester.tap(find.text('Find a conversation'));
    await tester.pumpAndSettle();
    store.dispatch(
      ChannelPreferencesReceived(
        store.state.channelScope,
        const ChannelPreferences(lastChat: _chat),
      ),
    );
    driver
      ..chats = const [safeChannel, _private]
      ..push();
    await tester.pumpAndSettle();
    expect(store.state.activeChat, isNull);
    await tester.tap(byId('picker:#dev'));
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, _private.id), isTrue);
    expect(driver.ops('displayed'), isEmpty);
  });

  testWidgets('a partial directory waits without replacing the saved choice', (
    tester,
  ) async {
    final dir = Directory.systemTemp.createTempSync('network-partial-');
    addTearDown(() => dir.deleteSync(recursive: true));
    final file = File('${dir.path}/network-$_network-$_local.channels');
    final saved = jsonEncode(
      const ChannelPreferences(lastChat: '#dev', dimmed: {'#dev'}).toJson(),
    );
    file.writeAsStringSync(saved);
    final driver = _Driver(stateFile: dir.path)
      ..history = [_post('unseen', event: _author)];
    final store = await tester.runAsync(() async {
      final opened = await _open(driver);
      await opened.flushChannelPreferences();
      return opened;
    });
    await tester.pumpWidget(LaliaApp(store: store!));
    await tester.pumpAndSettle();
    driver.history.add(_post('new', event: _relay));
    driver.push();
    await tester.pumpAndSettle();
    expect(store.state.activeChat, isNull);
    expect(store.state.conv(_chat).unread, 1);
    expect(driver.ops('displayed'), isEmpty);
    expect(store.channelPreferencesBusy, isFalse);
    expect(file.readAsStringSync(), saved);
    driver
      ..chats = const [safeChannel, _private]
      ..push();
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, _private.id), isTrue);
    expect(driver.ops('displayed'), isEmpty);
    expect(file.readAsStringSync(), saved);
  });

  testWidgets(
    'a new window reopens the saved chat with its unsent text',
    (tester) async {
      final dir = Directory.systemTemp.createTempSync('network-window-');
      addTearDown(() => dir.deleteSync(recursive: true));
      final driver = _Driver(stateFile: dir.path)
        ..chats = const [safeChannel, _private]
        ..history = [_post('unseen', event: _author)];
      final store = await tester.runAsync(() async {
        final first = await _open(
          _Driver(stateFile: dir.path)..chats = driver.chats,
        );
        first.dispatch(const SelectChat('#dev'));
        first.dispatch(const DraftChanged('#dev', 'unfinished', 10, 10));
        await first.close();
        final reopened = await _open(driver);
        await reopened.flushChannelPreferences();
        return reopened;
      });
      await tester.pumpWidget(LaliaApp(store: store!));
      await tester.pumpAndSettle();
      expect(store.state.activeChat, _private.id);
      expect(typingGoesTo(tester, _private.id), isTrue);
      expect(find.text('unfinished'), findsOneWidget);
      expect(driver.ops('displayed'), isEmpty);
      expect(driver.ops('submit'), isEmpty);
    },
    skip: needsDrafts != null,
  );

  testWidgets('update holds preserve General drafts and allow Safe help', (
    tester,
  ) async {
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..readOnly = _upgrade
      ..receiveOnly = true
      ..safeSend = true
      ..warning = _upgrade;
    final store = await pumpApp(tester, core: driver);
    await tester.enterText(composer(_general), 'keep here');
    await chord(tester, LogicalKeyboardKey.enter);
    expect(driver.ops('submit'), isEmpty);
    await tester.tap(find.byTooltip('Open Safe mode'));
    await tester.pumpAndSettle();
    expect(store.state.conv(_general).draft, 'keep here');
    expect(store.state.conv(_chat).draft, isEmpty);
    await tester.enterText(composer(_chat), 'how do I update?');
    await tester.pump();
    expect(find.byTooltip('Send to Safe mode'), findsOneWidget);
    expect(
      tester.getSemantics(byId('presence')).label,
      contains('Safe mode only'),
    );
    await chord(tester, LogicalKeyboardKey.enter);
    expect(driver.ops('submit').single['chat'], _chat);
    expect(driver.ops('submit').single['text'], 'how do I update?');
    driver
      ..safeSend = false
      ..push();
    await tester.pumpAndSettle();
    await tester.enterText(composer(_chat), 'later');
    await chord(tester, LogicalKeyboardKey.enter);
    expect(driver.ops('submit'), hasLength(1));
    expect(store.state.conv(_chat).draft, 'later');
  });

  testWidgets('receive-only keeps incoming chat and typing with one prompt', (
    tester,
  ) async {
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..readOnly = _upgrade
      ..receiveOnly = true
      ..warning = _upgrade;
    final store = await pumpApp(tester, core: driver);
    await tester.enterText(composer(_general), 'start');
    final incoming = _post('new', chat: _general, event: _author);
    driver
      ..history.add(incoming)
      ..push();
    await tester.pumpAndSettle();
    expect(
      byId(ident('msg', _general, incoming.id)).hitTestable(),
      findsOneWidget,
    );
    expect(find.textContaining(_upgrade), findsOneWidget);
    expect(tester.getSemantics(byId('safe-mode')).label, _upgrade);
    expect(
      tester.getSemantics(byId('presence')).label,
      contains('Receive-only'),
    );
    expect(find.text('start'), findsOneWidget);
    await tester.enterText(composer(_general), 'edited');
    await tester.pumpAndSettle();
    expect(focusActions(tester, 'send:$_general'), 0);
    await tester.tap(byId('send:$_general'));
    await chord(tester, LogicalKeyboardKey.enter);
    expect(store.state.conv(_general).draft, 'edited');
    expect(store.state.pending, isEmpty);
    expect(driver.ops('submit'), isEmpty);

    driver
      ..readOnly = 'Sending paused.'
      ..warning = 'Some history could not be restored.'
      ..push();
    await tester.pumpAndSettle();
    expect(find.text(_upgrade), findsOneWidget);
    expect(find.textContaining(driver.warning!), findsOneWidget);
    driver
      ..readOnly = null
      ..receiveOnly = false
      ..push();
    await tester.pump();
    expect(clickedWithoutFocus(tester), isEmpty);
    expect(focusActions(tester, 'send:$_general'), 1);
    await tester.pumpAndSettle();
    expect(find.textContaining(_upgrade), findsNothing);
    expect(driver.ops('submit'), isEmpty);
    await chord(tester, LogicalKeyboardKey.enter);
    expect(driver.ops('submit').single['text'], 'edited');
  });

  testWidgets(
    'read-only keeps drafts and reading but stops Send, Enter and Retry',
    (tester) async {
      const reason = 'You are no longer a member.';
      const warning = 'Some history could not be restored.';
      final driver = _Driver()..history = [_retry];
      final store = await pumpApp(tester, core: driver);
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      await tester.enterText(composer(_chat), 'keep this');
      await tester.pumpAndSettle();
      expect(store.state.canSubmit(_chat), isTrue);
      expect(find.text('Retry'), findsOneWidget);
      driver
        ..readOnly = reason
        ..warning = warning
        ..push();
      // A stale control can fire before the next frame removes it.
      store.dispatch(const RetrySend(_chat, 'retry'));
      store.dispatch(const Submit(_chat));
      await tester.pumpAndSettle();
      expect(find.text('Retry'), findsNothing);
      expect(
        tester.getSemantics(byId('presence')).label,
        contains('Read-only'),
      );
      expect(find.text('Chat offline'), findsNothing);
      expect(focusActions(tester, 'send:$_chat'), 0);
      expect(
        find.byTooltip('Send to Safe mode. Read-only: $reason'),
        findsOneWidget,
      );
      await tester.tap(byId('send:$_chat'));
      await chord(tester, LogicalKeyboardKey.enter);
      await chord(tester, LogicalKeyboardKey.numpadEnter);
      final incoming = _post('new', event: _author);
      driver.history.add(incoming);
      driver.push();
      await tester.pumpAndSettle();
      expect(
        byId(ident('msg', _chat, incoming.id)).hitTestable(),
        findsOneWidget,
      );
      expect(driver.ops('displayed').single['event_id'], _author);
      expect(driver.ops('retry'), isEmpty);
      expect(driver.ops('submit'), isEmpty);
      expect(store.state.pending, isEmpty);
      expect(
        tester.widget<TextField>(composer(_chat)).controller!.text,
        'keep this',
      );
      final notice = tester.getSemantics(byId('safe-mode')).getSemanticsData();
      expect(notice.flagsCollection.isLiveRegion, isTrue);
      expect(notice.label, contains(reason));
      expect(notice.label, contains(warning));
      expect(
        tester.getSemantics(byId('safe-audience')).label,
        contains('No conversation encryption'),
      );
      expect(find.text('Read-only: $reason').hitTestable(), findsOneWidget);
      expect(byId('read-only:$_chat').hitTestable(), findsOneWidget);
      driver
        ..readOnly = null
        ..push();
      await tester.pumpAndSettle();
      expect(find.textContaining(reason), findsNothing);
      expect(find.textContaining(warning).hitTestable(), findsOneWidget);
      expect(find.text('Retry'), findsOneWidget);
      expect(driver.ops('submit'), isEmpty);
      await chord(tester, LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(driver.ops('submit').single['text'], 'keep this');
    },
  );

  testWidgets(
    'journal damage stays visible at 320 × 480 and 3×',
    (tester) async {
      tester.platformDispatcher.textScaleFactorTestValue = 3;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      const reason =
          'Some saved history could not be verified. Showing recovered messages offline.';
      final driver = _Driver()
        ..readOnly = reason
        ..history = [_post('one')];
      final store = await pumpApp(
        tester,
        core: driver,
        size: const Size(320, 480),
      );
      final notice = find.text('Read-only: $reason');
      expect(beginningOf(notice), findsOneWidget);
      await tester.tap(find.text('Open Safe mode'));
      await tester.pumpAndSettle();
      checkFit(tester, 'read-only network');
      expect(tester.getSize(find.byType(Log)).height, greaterThan(75));
      _checkReadOnly(tester, _chat, reason);
      await tester.enterText(composer(_chat), 'draft');
      await chord(tester, LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(store.state.conv(_chat).draft, 'draft');
      checkFit(tester, 'read-only draft');
      expect(driver.ops('submit'), isEmpty);
      expect(beginningOf(notice), findsOneWidget);
      expect(tester.getSemantics(byId('safe-mode')).label, contains(reason));
      await tester.tap(byId('read-only:$_chat'));
      await _readExplanation(tester, reason);
      await tester.tap(find.byTooltip('Close'));
      await tester.pumpAndSettle();
      expect(typingGoesTo(tester, _chat), isTrue);
      driver
        ..readOnly = null
        ..push();
      driver.hold = true;
      store.dispatch(const Submit(_chat));
      store.dispatch(const DraftChanged(_chat, 'next', 4, 4));
      store.dispatch(const CoreStopped('Disconnected'));
      await tester.pumpAndSettle();
      checkFit(tester, 'draft with an ambiguous copy');
      expect(store.state.conv(_chat).otherDrafts.single.text, 'draft');
    },
    variant: TargetPlatformVariant({
      TargetPlatform.linux,
      TargetPlatform.android,
      TargetPlatform.iOS,
    }),
  );

  testWidgets(
    'a compact chat explains why sending paused at 320 × 480 and 3×',
    (tester) async {
      tester.platformDispatcher.textScaleFactorTestValue = 3;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      const reason =
          'Cannot verify this device’s last post. Sending is paused while history is recovered.';
      final driver = _Driver()..chats = const [safeChannel, _private];
      final store = await pumpApp(
        tester,
        core: driver,
        size: const Size(320, 480),
      );
      final chat = _private.id;
      store.dispatch(SelectChat(chat));
      await tester.pumpAndSettle();
      const draft = 'one\ntwo\nthree\nfour\nfive';
      await tester.enterText(composer(chat), draft);
      driver
        ..readOnly = reason
        ..push();
      await tester.pumpAndSettle();
      checkFit(tester, 'paused conversation');
      expect(typingGoesTo(tester, chat), isTrue);
      expect(tester.getSize(find.byType(Log)).height, greaterThan(75));
      _checkReadOnly(tester, chat, reason);

      await tabTo(tester, 'read-only:$chat');
      await tester.pumpAndSettle();
      final button = tester.getSemantics(byId('read-only:$chat'));
      expect(
        button.getSemanticsData().flagsCollection.isFocused,
        Tristate.isTrue,
      );
      await pressKey(tester, LogicalKeyboardKey.enter);
      await _readExplanation(tester, reason);
      await pressKey(tester, LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(typingGoesTo(tester, chat), isTrue);
      expect(store.state.conv(chat).draft, draft);
      expect(driver.ops('submit'), isEmpty);
    },
    variant: TargetPlatformVariant({
      TargetPlatform.linux,
      TargetPlatform.android,
      TargetPlatform.iOS,
    }),
  );

  testWidgets('Send and Enter stop at the UTF-8 limit and keep the draft', (
    tester,
  ) async {
    final driver = _Driver();
    final store = await pumpApp(tester, core: driver);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    final limit = 'é' * 8192;
    final over = '${limit}x';
    await tester.enterText(composer(_chat), over);
    await tester.pumpAndSettle();
    expect(find.text('Too long: 16,385 / 16,384 UTF-8 bytes'), findsOneWidget);
    expect(focusActions(tester, 'send:$_chat'), 0);
    expect(
      find.byTooltip(
        'Send to Safe mode. Shorten the message to 16,384 UTF-8 bytes.',
      ),
      findsOneWidget,
    );
    await tester.tap(byId('send:$_chat'));
    await chord(tester, LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(driver.ops('submit'), isEmpty);
    expect(store.state.pending, isEmpty);
    expect(tester.widget<TextField>(composer(_chat)).controller!.text, over);
    await tester.enterText(composer(_chat), limit);
    await tester.pumpAndSettle();
    expect(find.text('16,384 / 16,384 UTF-8 bytes'), findsOneWidget);
    await chord(tester, LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(driver.ops('submit').single['text'], limit);
    expect(store.state.conv(_chat).draft, isEmpty);
    expect(store.state.lastError, isNull);
  });

  testWidgets('chat draft review can copy pending and refused posts', (
    tester,
  ) async {
    final driver = _Driver();
    final store = await pumpApp(tester, core: driver);
    driver.hold = true;
    store.dispatch(const SelectChat(_chat));
    for (final text in ['refused', 'pending']) {
      store.dispatch(DraftChanged(_chat, text, 0, 0));
      store.dispatch(const Submit(_chat));
    }
    store.dispatch(const DraftChanged(_chat, 'unsent', 0, 0));
    store.dispatch(
      CoreSnapshot(
        Snapshot.fromJson({
          ...wire,
          'rev': store.state.core.rev + 1,
          'seq': driver.seqs('submit').first,
          'error': 'No permission to post',
        }),
      ),
    );
    store.dispatch(const ReviewDrafts());
    await tester.pumpAndSettle();
    final texts = tester.widgetList<SelectableText>(
      find.byType(SelectableText),
    );
    expect(
      texts.map((t) => t.data),
      containsAll(['refused', 'pending', 'unsent']),
    );
    expect(driver.ops('submit'), hasLength(2));
  });

  testWidgets('size and permission refusals keep separate reasons', (
    tester,
  ) async {
    final driver = _Driver();
    final store = await pumpApp(
      tester,
      core: driver,
      size: const Size(320, 480),
    );
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    driver.hold = true;
    const draft = 'short post';
    await tester.enterText(composer(_chat), draft);
    for (final error in [
      'Safe mode weekly limit reached', // An older peer's opaque refusal.
      'Message not sent. Limit: 16,384 UTF-8 bytes.',
      'No permission to post',
    ]) {
      await chord(tester, LogicalKeyboardKey.enter);
      expect(store.state.pending, hasLength(1));
      store.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ...store.state.core.toJson(),
            'rev': store.state.core.rev + 1,
            'seq': driver.seqs('submit').last,
            'error': error,
          }),
        ),
      );
      await tester.pumpAndSettle();
      expect(store.state.pending, isEmpty);
      expect(tester.widget<TextField>(composer(_chat)).controller!.text, draft);
      expect(store.state.lastError, error);
      expect(
        find.textContaining('16,384 UTF-8 bytes').evaluate().isNotEmpty,
        error == networkTextTooLong,
      );
    }
  });

  testWidgets('link hints never change the mode or the active draft', (
    tester,
  ) async {
    final driver = _Driver();
    final store = await pumpApp(tester, core: driver);
    await chord(tester, LogicalKeyboardKey.keyK, control: true);
    await tester.pumpAndSettle();
    await tester.tap(byId('picker:$_chat'));
    await tester.pumpAndSettle();
    await tester.enterText(composer(_chat), 'waiting');
    for (final status in ['online', 'offline']) {
      for (final restricted in [true, false]) {
        for (final side in ['local', 'remote', 'future', null]) {
          driver.routes = {
            _author: {'status': 'online'},
            _network: {'status': 'offline'},
            _relay: {
              'status': status,
              if (restricted) 'safe_mode': 'text_only',
              'update_needed': ?side,
              'future': 'preserved',
            },
          };
          driver.push();
          await tester.pumpAndSettle();
          final s = store.state;
          expect(s.online, isTrue);
          expect(s.core.textOnly, isFalse);
          expect(s.core.unprompted.toJson()['routes'], driver.routes);
          expect(s.activeChat, _chat);
          expect(s.conv(_chat).draft, 'waiting');
          expect(s.canSubmit(_chat), isTrue);
          if (!restricted && side == null) {
            expect(byId('safe-mode'), findsNothing);
            continue;
          }
          final notice = tester.getSemantics(byId('safe-mode')).label;
          expect(notice, isNot(contains('cccccccc')));
          expect(notice, isNot(contains('bbbbbbbb')));
          expect(notice, isNot(contains('Sending is paused')));
          expect(notice, contains('Unnamed member #3'));
          expect(notice.contains('offline'), status == 'offline');
          expect(notice.split('\n').last.contains('text only'), restricted);
          if (side == null) {
            expect(notice.toLowerCase(), isNot(contains('update')));
          } else {
            expect(
              notice,
              contains(switch (side) {
                'local' => 'Update Lalia on this device.',
                'remote' => 'This peer needs to update Lalia.',
                _ => 'One of the peers needs an update.',
              }),
            );
          }
        }
      }
    }
    expect(driver.ops('submit'), isEmpty);
  });

  test(
    'a restored display mark suppresses only the old unread badge',
    () async {
      final original = _post('original', event: _author);
      final driver = _Driver()..history = [original];
      final store = await _open(driver);
      driver
        ..history = [_gap(_author, 'missing', event: _author)]
        ..push();
      expect(store.state.conv(_chat).unread, 0);
      final restored = Row.fromJson({
        ...original.toJson(),
        'already_displayed': true,
      });
      driver
        ..history = [restored]
        ..push();
      expect(store.state.conv(_chat).unread, 0);
      driver
        ..history = [
          _post('first seen after reinstatement', event: _relay, late: true),
          restored,
          _post('new', event: _network),
        ]
        ..push();
      expect(store.state.conv(_chat).unread, 2);
    },
  );

  testWidgets('a missing General post is a gap until it is fetched', (
    tester,
  ) async {
    final driver = _Driver()
      ..chats = [_sealed, safeChannel]
      ..defaultChat = _general
      ..history = [_gap(_author, 'missing', chat: _general, event: _author)];
    final store = await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    expect(find.text('Message not yet fetched'), findsOneWidget);
    expect(store.state.conv(_general).unread, 0);
    expect(driver.ops('displayed'), isEmpty);
    driver
      ..history = [_post('recovered', chat: _general, event: _author)]
      ..push();
    await tester.pumpAndSettle();
    expect(find.text('Message not yet fetched'), findsNothing);
    expect(find.byType(MessageLine), findsOneWidget);
  });

  testWidgets('gaps are never messages; a late fill has its own author', (
    tester,
  ) async {
    final driver = _Driver()
      ..routes = {
        _relay: {'status': 'online'},
      };
    final store = await pumpApp(tester, core: driver);
    final gaps = [
      _gap('1' * 64, 'missing', event: _network),
      _gap('2' * 64, 'pending'),
      _gap('3' * 64, 'unsupported'),
      _gap('4' * 64, 'future'),
      _gap('5' * 64, 'author', event: '5' * 64),
    ];
    driver.history = gaps;
    driver.push();
    expect(store.state.conv(_chat).unread, 0);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    expect(find.byType(MessageLine), findsNothing);
    expect(driver.ops('displayed'), isEmpty);
    expect(find.text('Message unavailable'), findsOneWidget);
    expect(find.text('Position not yet verified'), findsOneWidget);
    expect(find.text('Unsupported message. Update Lalia.'), findsOneWidget);
    expect(find.text('History unavailable'), findsOneWidget);
    expect(find.text('Author unknown'), findsOneWidget);
    for (final gap in gaps) {
      expect(byId(ident('gap', _chat, gap.id)), findsOneWidget);
      expect(store.state.row(_chat, gap.id), isNull);
      store.dispatch(Reply(_chat, gap.id));
      store.dispatch(RetrySend(_chat, gap.id));
      store.dispatch(ToggleReaction(_chat, gap.id, '👍'));
    }
    expect(store.state.conv(_chat).quote, isNull);
    expect(driver.ops('retry'), isEmpty);
    expect(driver.ops('react'), isEmpty);
    store.dispatch(const WindowFocusChanged(false));
    driver.history = [...gaps, _post('second')];
    driver.push();
    await tester.pumpAndSettle();
    driver.history = [_post('first', late: true), ...driver.history.skip(1)];
    driver.push();
    await tester.pumpAndSettle();
    expect(store.state.conv(_chat).unread, 2);
    expect(find.byType(MessageLine), findsNWidgets(2));
    expect(find.text('Arrived late'), findsOneWidget);
    // The historical author has no route, but is not the unnamed relay.
    expect(find.text('<Unnamed member #1>'), findsNWidgets(2));
    expect(store.state.memberName(_relay), 'Unnamed member #2');
    expect(find.byTooltip(_author), findsNothing);
    expect(find.byTooltip(_relay), findsNothing);
    expect(store.state.memberName(''), 'Unknown');
    expect(store.state.memberName('You'), 'Unknown');
    expect(find.text('Message unavailable'), findsNothing);
    expect(
      store.state.core.toJson()['rows'],
      driver.history.map((r) => r.toJson()).toList(),
    );
  });

  testWidgets(
    'touch copies the full signing ID despite matching prefixes',
    (tester) async {
      final relay = '${_author.substring(0, 8)}${'d' * 56}';
      final post = _post('one');
      final driver = _Driver()
        ..routes = {
          relay: {'status': 'online'},
        }
        ..history = [post];
      final store = await pumpApp(
        tester,
        core: driver,
        size: const Size(320, 480),
      );
      Object? copied;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') copied = call.arguments;
          return null;
        },
      );
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      await tester.tap(byId(ident('actions', _chat, post.id)));
      await tester.pumpAndSettle();
      expect(find.text(_author), findsNothing);
      expect(find.text(relay), findsNothing);
      expect(find.textContaining('Reply'), findsNothing);
      await tester.tap(find.text('Copy author ID'));
      await tester.pumpAndSettle();
      expect(copied, {'text': _author});
      expect(driver.ops('submit'), isEmpty);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.android),
  );

  testWidgets(
    'only advance displayed, counting a sliver but not an adjacent row',
    (tester) async {
      String event(int index) => index.toRadixString(16).padLeft(64, '0');
      final driver = _Driver()
        ..chats = const [_private, safeChannel]
        ..history = [
          for (var i = 0; i < 80; i++) _post('$i', event: event(i)),
          _post('no-event'),
          _gap('f' * 64, 'missing', event: _network),
        ];
      final store = await pumpApp(tester, core: driver);
      List<Object?> displayed() => [
        for (final cmd in driver.ops('displayed')) cmd['event_id'],
      ];
      await tester.pumpAndSettle();
      expect(displayed(), isEmpty);
      store.dispatch(const WindowFocusChanged(false));
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      final target = byId(ident('msg', _chat, '$_author:70'));
      final scroll = Scrollable.of(tester.element(target)).position;
      // Away from the end, where the list is lower.
      scroll.jumpTo(scroll.pixels - 60);
      await tester.pumpAndSettle();
      final log = tester.getRect(find.byType(Log));
      final edge = scroll.pixels + tester.getTopLeft(target).dy - log.bottom;
      scroll.jumpTo(edge);
      await tester.pumpAndSettle();
      final previous = byId(ident('msg', _chat, '$_author:69'));
      expect(tester.getBottomLeft(previous).dy, log.bottom);
      expect(displayed(), isEmpty);
      store.dispatch(const WindowFocusChanged(true));
      await tester.pumpAndSettle();
      expect(driver.ops('displayed').single, {
        'op': 'displayed',
        'chat': _chat,
        'event_id': event(69),
        'seq': store.state.core.seq,
      });
      expect(store.state.core.error, isNull);
      expect(store.state.displaying, isEmpty);
      driver.push();
      await tester.pumpAndSettle();
      expect(displayed(), [event(69)]);

      scroll.jumpTo(edge + 1);
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(target).dy, log.bottom - 1);
      expect(displayed(), [event(69), event(70)]);
      scroll.jumpTo(edge);
      await tester.pumpAndSettle();
      expect(tester.getBottomLeft(previous).dy, log.bottom);
      expect(displayed(), [event(69), event(70)]);

      // The last message lacks event_id and the last gap has one.
      store.dispatch(const JumpToLatest(_chat));
      await tester.pumpAndSettle();
      expect(displayed(), [event(69), event(70), event(79)]);
      scroll.jumpTo(edge);
      await tester.pumpAndSettle();

      // An update below the viewport is neither displayed nor read.
      driver.history.add(_post('new', event: event(80)));
      driver.push();
      await tester.pumpAndSettle();
      expect(displayed(), [event(69), event(70), event(79)]);
      expect(store.state.conv(_chat).unread, 1);
      store.dispatch(const JumpToLatest(_chat));
      await tester.pumpAndSettle();
      expect(displayed(), [event(69), event(70), event(79), event(80)]);
    },
  );

  testWidgets('a failed display waits for new evidence before retrying', (
    tester,
  ) async {
    final driver = _Driver()
      ..history = [_post('one', event: _author)]
      ..displayError = 'Could not save display';
    final store = await pumpApp(tester, core: driver);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    expect(driver.ops('displayed').single['event_id'], _author);
    expect(store.state.lastError, isNull);
    expect(store.state.displaying, isEmpty);
    await tester.enterText(composer(_chat), 'unrelated');
    await tester.pumpAndSettle();
    expect(driver.ops('displayed'), hasLength(1));
    driver.displayError = null;
    driver.push();
    await tester.pumpAndSettle();
    expect(driver.ops('displayed'), hasLength(2));
    expect(driver.ops('displayed').last['event_id'], _author);
    driver.push();
    await tester.pumpAndSettle();
    expect(driver.ops('displayed'), hasLength(2));
    expect(store.state.conv(_chat).draft, 'unrelated');
  });

  testWidgets('a gap or expiry cannot move display back to an older event', (
    tester,
  ) async {
    final older = _post('older', event: _relay);
    final driver = _Driver()..history = [older, _post('newer', event: _author)];
    final store = await pumpApp(tester, core: driver);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    expect(driver.ops('displayed').single['event_id'], _author);
    for (final gap in [_gap(_author, 'author', event: _author), null]) {
      driver.history = [older, ?gap];
      driver.push();
      await tester.pumpAndSettle();
      expect(driver.ops('displayed'), hasLength(1));
    }
    driver.history.add(_post('next', event: _local));
    driver.push();
    await tester.pumpAndSettle();
    expect(driver.ops('displayed').last['event_id'], _local);
    expect(driver.ops('displayed'), hasLength(2));
  });

  for (final (size, scale) in const [
    (Size(1280, 800), 1.0),
    (Size(320, 480), 3.0),
  ]) {
    testWidgets('network warning leaves chat usable at $size and $scale×', (
      tester,
    ) async {
      tester.platformDispatcher.textScaleFactorTestValue = scale;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      const warning =
          'Could not save the list of people notified of their removal. '
          'Check free space on this device. Notices may repeat after restart.';
      final older = _post('older', event: _author);
      final driver = _Driver()..history = [older];
      final store = await pumpApp(tester, core: driver, size: size);
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      await tester.enterText(composer(_chat), 'send this');
      final sent = driver.sent.length;
      driver
        ..warning = warning
        ..push();
      await tester.pumpAndSettle();
      checkFit(tester, 'network warning');
      final notice = tester.getSemantics(byId('safe-mode')).getSemanticsData();
      expect(notice.flagsCollection.isLiveRegion, isTrue);
      expect(notice.hasAction(SemanticsAction.tap), isFalse);
      expect(notice.label, contains(warning));
      expect(
        tester.getSemantics(byId('safe-audience')).label,
        contains('about a week after first receipt'),
      );
      expect(byId('dialog'), findsNothing);
      expect(find.text(older.text), findsOneWidget);
      final text = find.textContaining(warning);
      expect(beginningOf(text), findsOneWidget);
      await Scrollable.ensureVisible(tester.element(text), alignment: 1);
      await tester.pumpAndSettle();
      expect(text.hitTestable(at: const Alignment(0, 0.99)), findsOneWidget);
      expect(composer(_chat).hitTestable(), findsOneWidget);
      expect(typingGoesTo(tester, _chat), isTrue);
      expect(driver.sent, hasLength(sent));

      driver.hold = true;
      await pressKey(tester, LogicalKeyboardKey.enter);
      expect(driver.ops('submit').single['text'], 'send this');
      await tester.enterText(composer(_chat), 'next draft');
      driver.history.add(_post('new', event: _relay));
      driver.push();
      await tester.pumpAndSettle();
      expect(driver.ops('displayed').last['event_id'], _relay);
      expect(store.state.pending.keys, driver.seqs('submit'));
      driver
        ..warning = null
        ..push()
        ..hold = false
        ..deliverAll();
      await tester.pumpAndSettle();
      expect(text, findsNothing);
      expect(store.state.pending, isEmpty);
      expect(store.state.conv(_chat).draft, 'next draft');
      expect(typingGoesTo(tester, _chat), isTrue);
      expect(driver.ops('submit'), hasLength(1));
    });
  }

  testWidgets('covered or unfocused logs wait', (tester) async {
    final driver = _Driver()
      ..chats = const [_private, safeChannel]
      ..history = [_post('future', event: _author)];
    final store = await pumpApp(tester, core: driver);
    store.dispatch(const WindowFocusChanged(false));
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    expect(driver.ops('displayed'), isEmpty);
    store.dispatch(const OpenPicker());
    store.dispatch(const WindowFocusChanged(true));
    await tester.pumpAndSettle();
    expect(driver.ops('displayed'), isEmpty);
    driver.hold = true;
    store.dispatch(const Escape());
    await tester.pumpAndSettle();
    expect(driver.ops('displayed').single['event_id'], _author);
    driver.push();
    await tester.enterText(composer(_chat), 'hello');
    await tester.pumpAndSettle();
    expect(driver.ops('displayed'), hasLength(1));
    driver.hold = false;
    driver.deliverAll();
    await tester.pumpAndSettle();
    expect(driver.ops('displayed'), hasLength(1));
    await chord(tester, LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(driver.ops('submit').single['text'], 'hello');
    expect(driver.ops('displayed'), hasLength(1));
  });

  for (final chat in [_chat, _general]) {
    testWidgets(
      'a dispute in $chat marks both signed posts and preserves their events',
      (tester) async {
        final marker = find.textContaining('Disputed');
        final earlier = _post('earlier', chat: chat);
        final first = _post('first', chat: chat, event: '1' * 64);
        final second = _post('second', chat: chat, event: '2' * 64);
        final driver = _Driver()
          ..chats = _both
          ..history = [earlier, first];
        final store = await pumpApp(tester, core: driver);
        store.dispatch(SelectChat(chat));
        await tester.pumpAndSettle();
        expect(marker, findsNothing);
        driver
          ..history = [earlier, _disputed(first), _disputed(second)]
          ..push();
        await tester.pumpAndSettle();
        expect(marker, findsNWidgets(2));
        for (final post in [first, second]) {
          final message = byId(ident('msg', chat, post.id));
          expect(
            find.descendant(of: message, matching: find.text(post.text)),
            findsOneWidget,
          );
          expect(
            find.descendant(of: message, matching: marker),
            findsOneWidget,
          );
          expect(store.state.row(chat, post.id)!.toJson(), {
            ...post.toJson(),
            'disputed': true,
          });
        }
        expect(driver.ops('displayed').map((op) => op['event_id']), [
          first.eventId,
          second.eventId,
        ]);
      },
    );
  }

  for (final (post, signer) in [
    (_post('one', event: '1' * 64), 'The sender’s device'),
    (
      Row(
        chat: _chat,
        id: 'mine',
        author: localMember,
        text: 'My own post',
        status: 'sent',
        peer: true,
        eventId: '2' * 64,
      ),
      'Your device',
    ),
  ]) {
    testWidgets('a dispute names the signer at 320 × 480 and 3×: $signer', (
      tester,
    ) async {
      tester.platformDispatcher.textScaleFactorTestValue = 3;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final driver = _Driver()..history = [_disputed(post)];
      final store = await pumpApp(
        tester,
        core: driver,
        size: const Size(320, 480),
      );
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      final warning =
          'Disputed order: $signer signed two posts for the same place in '
          'the chat. This can happen after restoring a backup.';
      for (final text in [warning, post.text]) {
        final paragraph = find.text(text);
        await tester.ensureVisible(paragraph);
        await tester.pumpAndSettle();
        checkFit(tester, text);
        expect(beginningOf(paragraph), findsOneWidget);
        expect(tester.getSemantics(paragraph).label, text);
        final box = tester.renderObject<RenderParagraph>(paragraph);
        expect(box.didExceedMaxLines, isFalse);

        // At this scale even the warning can be taller than the log.
        await Scrollable.ensureVisible(tester.element(paragraph), alignment: 1);
        await tester.pumpAndSettle();
        final log = tester.getRect(find.byType(Log));
        expect(
          tester.getBottomLeft(paragraph).dy,
          inInclusiveRange(log.top, log.bottom),
        );
      }
    });
  }

  testWidgets('paired safe text has no network acknowledgments or counter', (
    tester,
  ) async {
    final driver = _Driver()
      ..network = null
      ..history = [_disputed(_post('paired', event: _author))];
    final store = await pumpApp(tester, core: driver);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    await tester.enterText(composer(_chat), 'é' * 8192);
    await tester.pumpAndSettle();
    expect(find.textContaining('UTF-8 bytes'), findsNothing);
    expect(find.text('Check the clock'), findsNothing);
    expect(find.textContaining('Disputed'), findsNothing);
    expect(driver.ops('displayed'), isEmpty);
  });

  testWidgets(
    'a gap and its post keep the same viewport position across inserts',
    (tester) async {
      final gap = _gap(_author, 'author', event: _author);
      final post = _post('recovered', event: _author, late: true);
      final driver = _Driver()
        ..history = [
          _post('first'),
          gap,
          for (var i = 0; i < 40; i++) _post('$i'),
        ];
      final store = await pumpApp(
        tester,
        core: driver,
        size: const Size(320, 480),
      );
      store.dispatch(const SelectChat(_chat));
      await tester.pumpAndSettle();
      final list = find.byType(Log);
      final scroll = await toFirstRow(tester, list);
      final placeholder = byId(ident('gap', _chat, gap.id));
      final message = byId(ident('msg', _chat, post.id));
      final top = tester.getTopLeft(list).dy - 3;
      scroll.jumpTo(scroll.pixels + tester.getTopLeft(placeholder).dy - top);
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(placeholder).dy, top);
      driver.history[1] = post;
      driver.history.insert(0, _post('earlier', late: true));
      driver.push();
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(message).dy, top);
      driver.history[2] = gap;
      driver.history.removeAt(0);
      driver.push();
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(placeholder).dy, top);
    },
  );

  testWidgets('late insertions keep the reader on the same line', (
    tester,
  ) async {
    final driver = _Driver()
      ..history = [for (var i = 0; i < 80; i++) _post('$i')];
    final store = await pumpApp(tester, core: driver);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    final scroll = await toFirstRow(tester, find.byType(Log));
    scroll.jumpTo(scroll.pixels + 505);
    await tester.pumpAndSettle();
    expect(store.state.conv(_chat).atEnd, isFalse);
    final anchor = byId(ident('msg', _chat, _post('21').id));
    final top = tester.getTopLeft(anchor).dy;
    driver.history = [_post('earlier', late: true), ...driver.history];
    driver.push();
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(anchor).dy, top);
    expect(store.state.conv(_chat).unread, 1);
  });

  testWidgets('a row that grows leaves the line that is read in place', (
    tester,
  ) async {
    final posts = [for (var i = 0; i < 80; i++) _post('$i')];
    final driver = _Driver()
      ..chats = const [safeChannel, _private]
      ..history = posts.toList();
    final store = await pumpApp(tester, core: driver);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    final log = find.byType(Log);
    Rect of(int i) => tester.getRect(byId(ident('msg', _chat, posts[i].id)));
    Future<void> grow(int i, int lines) async {
      driver.history[i] = Row.fromJson({
        ...posts[i].toJson(),
        'text': 'line\n' * lines,
      });
      driver.push();
      // The first frame that shows it is already right.
      await tester.pump();
    }

    // At the newest the end stays in sight, not the line at the top.
    final end = of(79).bottom;
    await grow(79, 9);
    expect(of(79).bottom, end);
    await grow(76, 9);
    expect(of(79).bottom, end);
    await tester.pumpAndSettle();
    expect(store.state.conv(_chat).atEnd, isTrue);

    // Rows below the one that is read were drawn when the chat opened, so
    // they stand on the other side of it than the end of the list.
    final scroll = Scrollable.of(
      tester.element(find.bySubtype<SliverList>().first),
    );
    scroll.position.jumpTo(scroll.position.pixels - 900);
    await tester.pumpAndSettle();
    expect(store.state.conv(_chat).atEnd, isFalse);
    final view = tester.getRect(log);
    final read = [
      for (var i = 0; i < 80; i++)
        if (byId(ident('msg', _chat, posts[i].id)).evaluate().isNotEmpty) i,
    ].firstWhere((i) => of(i).top >= view.top);
    final top = of(read).top;
    for (final (i, lines) in [
      (read - 1, 6),
      (read + 2, 7),
      (read, 4),
      (read - 1, 1),
      (read + 2, 1),
      (read - 1, 12),
      // Taller than what the list keeps ready beyond the screen.
      (read + 2, 90),
      (read + 2, 1),
    ]) {
      await grow(i, lines);
      expect(of(read).top, moreOrLessEquals(top), reason: '$i has $lines');
      // The list moved, not the reader.
      expect(store.state.conv(_chat).atEnd, isFalse);
    }
    // The window gets narrower and lower, and every line breaks anew.
    tester.view.physicalSize = const Size(330, 420);
    await tester.pump();
    expect(
      of(read).top - tester.getRect(log).top,
      moreOrLessEquals(top - view.top),
    );
    // Closed and opened again, the chat stands where it was left.
    store.dispatch(const SelectChat('#dev'));
    await tester.pumpAndSettle();
    expect(byId(ident('msg', _chat, posts[read].id)), findsNothing);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    expect(store.state.conv(_chat).atEnd, isFalse);
    expect(
      of(read).top - tester.getRect(log).top,
      moreOrLessEquals(top - view.top, epsilon: 1),
    );
  });

  testWidgets('a message taller than the window keeps its own top edge', (
    tester,
  ) async {
    Row post(int i, int lines) =>
        Row.fromJson({..._post('$i').toJson(), 'text': 'line\n' * lines});
    final driver = _Driver()
      ..chats = const [safeChannel, _private]
      ..history = [for (var i = 0; i < 40; i++) post(i, i == 5 ? 200 : 1)];
    final store = await pumpApp(tester, core: driver);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    final log = find.byType(Log);
    final scroll = await toFirstRow(tester, log);
    final tall = byId(ident('msg', _chat, _post('5').id));
    Rect view() => tester.getRect(log);
    double top() => tester.getTopLeft(tall).dy - view().top;
    scroll.jumpTo(scroll.pixels + top() + 700);
    await tester.pumpAndSettle();
    void fills() {
      expect(top(), moreOrLessEquals(-700));
      expect(tester.getBottomLeft(tall).dy, greaterThan(view().bottom));
      expect(store.state.conv(_chat).atEnd, isFalse);
    }

    fills();
    // Above it, below it, and at its own end.
    for (final (i, lines) in [(4, 9), (6, 9), (4, 1), (5, 260), (5, 180)]) {
      driver.history[i] = post(i, lines);
      driver.push();
      await tester.pump();
      fills();
    }
    // A row comes in above, and the window gets lower.
    driver.history = [_post('earlier', late: true), ...driver.history];
    driver.push();
    await tester.pump();
    fills();
    tester.view.physicalSize = const Size(900, 420);
    await tester.pump();
    fills();
  });

  testWidgets('other rows far back keep the reader and the ends right', (
    tester,
  ) async {
    final posts = [for (var i = 0; i < 160; i++) _post('$i')];
    final driver = _Driver()
      ..chats = const [safeChannel, _private]
      ..history = posts.sublist(0, 80);
    final store = await pumpApp(tester, core: driver);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    final log = find.byType(Log);
    Finder row(int i) => byId(ident('msg', _chat, posts[i].id));
    ScrollPosition place() => Scrollable.of(
      tester.element(find.bySubtype<SliverList>().first),
    ).position;
    place().jumpTo(place().pixels - 900);
    await tester.pumpAndSettle();
    // Opened there, the list is not drawn down to its last row.
    store.dispatch(const SelectChat('#dev'));
    await tester.pumpAndSettle();
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    final scroll = place();
    final view = tester.getRect(log);
    List<int> shown() => [
      for (var i = 0; i < 80; i++)
        if (row(i).evaluate().isNotEmpty)
          if (tester.getRect(row(i)).overlaps(view)) i,
    ];

    // Rows that nobody sees: one long drag can reach the new end at once.
    final (first, end) = (
      tester.getRect(row(shown()[1])),
      scroll.maxScrollExtent,
    );
    final read = shown()[1];
    driver
      ..history = posts.toList()
      ..push();
    await tester.pump();
    expect(scroll.maxScrollExtent, greaterThan(end + 80 * 10));
    expect(tester.getRect(row(read)), first);

    // All rows on screen go.
    final gone = shown();
    driver
      ..history.removeWhere(gone.map((i) => posts[i]).contains)
      ..push();
    await tester.pumpAndSettle();
    expect(
      tester.getRect(row(gone.last + 1)).top,
      moreOrLessEquals(view.top, epsilon: 1),
      reason: 'the next row stands on top',
    );

    // A paragraph longer than the screen becomes one line while it is read.
    final long = gone.last + 1;
    final at = driver.history.indexOf(posts[long]);
    void lines(int count) => driver
      ..history[at] = Row.fromJson({
        ...posts[long].toJson(),
        'text': 'line\n' * count,
      })
      ..push();
    lines(90);
    await tester.pumpAndSettle();
    scroll.jumpTo(scroll.pixels + 700);
    await tester.pumpAndSettle();
    expect(tester.getRect(row(long)).top, lessThan(view.top - 600));
    expect(tester.getRect(row(long)).bottom, greaterThan(view.bottom));
    lines(1);
    await tester.pump();
    expect(
      tester.getRect(row(long)).top,
      moreOrLessEquals(view.top, epsilon: 1),
      reason: 'what was read of it stays',
    );
  });

  testWidgets('rows that come with a jump to a quote leave its target', (
    tester,
  ) async {
    final posts = [
      for (var i = 0; i < 80; i++)
        _post('$i', chat: _general, event: '$i'.padLeft(64, '0')),
    ];
    final reply = Row(
      chat: _general,
      id: '$_relay:reply',
      author: _relay,
      eventId: 'e' * 64,
      text: 'answer',
      status: 'received',
      replyEvent: posts[30].eventId,
    );
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..replies = true
      ..history = [...posts, reply];
    await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    await tester.tap(byId(ident('excerpt', _general, reply.id)));
    // Before the next frame.
    driver
      ..history.insert(5, _post('late', chat: _general, event: 'f' * 64))
      ..push();
    await tester.pumpAndSettle();
    final view = tester.getRect(find.byType(Log));
    final target = tester.getRect(byId(ident('msg', _general, posts[30].id)));
    expect(
      target.top - view.top,
      moreOrLessEquals(.3 * (view.height - target.height), epsilon: 1),
    );
  });

  testWidgets('the last loaded row is not the newest while more follow', (
    tester,
  ) async {
    final driver = _Driver()
      ..chats = [
        Chat.fromJson({...safeChannel.toJson(), 'unread': 5}),
      ]
      ..history = [
        for (var i = 0; i < 80; i++)
          Row.fromJson({
            ..._post('$i', event: '$i'.padLeft(64, '0')).toJson(),
            'place': 'p$i',
          }),
      ];
    void loaded(Object? at, {required bool newer}) => driver
      ..parts = {
        _chat: {'limit': 200, 'at': at, 'has_newer': newer, 'arrival': 1},
      }
      ..push();
    final store = await pumpApp(tester, core: driver);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    final scroll = Scrollable.of(
      tester.element(find.bySubtype<SliverList>().first),
    ).position;
    Future<void> toEnd() async {
      scroll.jumpTo(scroll.maxScrollExtent);
      await tester.pumpAndSettle();
    }

    scroll.jumpTo(scroll.pixels - 600);
    await tester.pumpAndSettle();
    final read = driver.ops('displayed').length;
    loaded(store.state.conv(_chat).at, newer: true);
    await tester.pumpAndSettle();
    await toEnd();
    expect(byId(ident('msg', _chat, driver.history.last.id)), findsOneWidget);
    final button = byId(ident('latest', _chat));
    expect(button, findsOneWidget, reason: 'newer rows are not loaded');
    expect(store.state.conv(_chat).atEnd, isFalse);
    // Unread ones can stand above, where nobody has been.
    expect(driver.ops('displayed'), hasLength(read));

    // The button asks for the newest rows at once, not for more of these.
    await tester.tap(button);
    expect(store.state.conv(_chat).at, isNull);
    loaded(null, newer: false);
    await tester.pumpAndSettle();
    expect(button, findsNothing);
    expect(store.state.conv(_chat).atEnd, isTrue);
    expect(driver.ops('displayed'), hasLength(read + 1));
  });

  testWidgets('a part too small for the screen grows with one question', (
    tester,
  ) async {
    final driver = _Driver()
      ..history = [for (var i = 0; i < 8; i++) _post('$i')]
      ..parts = {
        _chat: {'limit': 8, 'has_older': true},
      };
    final store = await pumpApp(tester, core: driver);
    store.dispatch(const SelectChat(_chat));
    for (var frame = 0; frame < 4; frame++) {
      await tester.pump();
    }
    expect(driver.ops('snapshot').map((op) => op['limit']).nonNulls, [200]);
  });

  testWidgets('a reader who goes on past the rows on their way asks again', (
    tester,
  ) async {
    final driver = _Driver()
      ..history = [
        for (var i = 0; i < 240; i++)
          Row.fromJson({..._post('$i').toJson(), 'place': 'p$i'}),
      ]
      ..parts = {
        _chat: {'limit': 200, 'has_older': true},
      };
    int asked() =>
        driver.ops('snapshot').where((op) => op['at'] != null).length;
    final store = await pumpApp(tester, core: driver);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    final scroll = Scrollable.of(
      tester.element(find.bySubtype<SliverList>().first),
    ).position;
    // The answer has a hundred rows on each side of the place.
    scroll.jumpTo(scroll.pixels - 300);
    await tester.pumpAndSettle();
    expect(asked(), 1);
    scroll.jumpTo(scroll.pixels - 300);
    await tester.pumpAndSettle();
    expect(asked(), 1);
    scroll.jumpTo(scroll.pixels - 4000);
    await tester.pumpAndSettle();
    expect(asked(), 2);
  });

  testWidgets('a chat that is being prepared says so and asks for no place', (
    tester,
  ) async {
    final history = [
      for (var i = 0; i < 80; i++)
        Row.fromJson({..._post('$i').toJson(), 'place': 'p$i'}),
    ];
    final driver = _Driver()..history = [];
    void loaded(Map<String, Object?> part) => driver
      ..parts = {
        _chat: {'limit': 200, 'has_older': true, ...part},
      }
      ..push();
    List<Object?> asked() => [
      for (final op in driver.ops('snapshot'))
        if (op['chat'] == _chat) op['at'],
    ];
    final store = await pumpApp(tester, core: driver);
    loaded({'prepared': 0.0});
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    expect(find.text('Lalia is preparing the messages (0%)…'), findsOneWidget);

    // The newest rows are there long before all others.
    driver.history = history;
    loaded({'prepared': 0.456});
    await tester.pumpAndSettle();
    expect(find.textContaining('the messages'), findsNothing);
    await toFirstRow(tester, find.byType(Log));
    final note = find.text('Lalia is preparing older messages (45%)…');
    expect(note.hitTestable(), findsOneWidget);
    expect(find.textContaining('Loading'), findsNothing);
    loaded({'prepared': 0.5, 'stopped': 'The disk is full.'});
    await tester.pumpAndSettle();
    await toFirstRow(tester, find.byType(Log));
    expect(
      find
          .text('Lalia is preparing older messages (50%)…\nThe disk is full.')
          .hitTestable(),
      findsOneWidget,
    );
    expect(asked().nonNulls, isEmpty);

    // The reader is still up there when the chat is ready.
    loaded({});
    await tester.pumpAndSettle();
    expect(find.textContaining('preparing'), findsNothing);
    expect(asked().nonNulls, hasLength(1));
  });

  testWidgets('older messages are asked for once, and again after a failure', (
    tester,
  ) async {
    final driver = _Driver()
      ..history = [
        for (var i = 0; i < 80; i++)
          Row.fromJson({..._post('$i').toJson(), 'place': 'p$i'}),
      ];
    void loaded(Map<String, Object?> part) => driver
      ..parts = {
        _chat: {'limit': 200, 'has_older': true, ...part},
      }
      ..push();
    List<Object?> asked() => [
      for (final op in driver.ops('snapshot'))
        if (op['chat'] == _chat) op['at'],
    ];
    final store = await pumpApp(tester, core: driver);
    loaded({});
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    expect(asked(), isEmpty);
    final scroll = Scrollable.of(
      tester.element(find.bySubtype<SliverList>().first),
    ).position;
    scroll.jumpTo(scroll.pixels - 300);
    await tester.pumpAndSettle();
    // The rows on screen are now held, whatever comes at the end.
    final place = asked().single;
    expect(place, startsWith('p'));
    await toFirstRow(tester, find.byType(Log));
    expect(find.text('Loading messages…').hitTestable(), findsOneWidget);
    expect(asked(), [place]);

    loaded({'at': place, 'failure': 'The disk is broken.'});
    await tester.pumpAndSettle();
    final failed = find.text('Could not load messages: The disk is broken.');
    // It is taller than the note before it. What is read stays, so its first
    // line is just above, and the button is on screen.
    expect(find.text('Try again').hitTestable(), findsOneWidget);
    await toFirstRow(tester, find.byType(Log));
    expect(failed.hitTestable(), findsOneWidget);
    expect(asked(), [place]);
    await tester.tap(find.text('Try again'));
    await tester.pumpAndSettle();
    expect(asked(), [place, place]);

    loaded({'at': place, 'has_older': false});
    await tester.pumpAndSettle();
    await toFirstRow(tester, find.byType(Log));
    expect(failed, findsNothing);
    expect(
      find.textContaining('This is the beginning of').hitTestable(),
      findsOneWidget,
    );

    // A place from another version of the app leads to the newest messages.
    loaded({'at': place, 'bad_place': true});
    await tester.pumpAndSettle();
    expect(asked(), [place, place, null]);
    expect(store.state.conv(_chat).atEnd, isTrue);
    loaded({});
    await tester.pumpAndSettle();
    expect(byId(ident('latest', _chat)), findsNothing);
    expect(
      byId(ident('msg', _chat, driver.history.last.id)).hitTestable(),
      findsOneWidget,
    );
  });

  testWidgets('a row that comes above an open menu leaves it open', (
    tester,
  ) async {
    final posts = [
      for (var i = 0; i < 40; i++)
        _post('$i', chat: _general, event: '$i'.padLeft(64, '0')),
    ];
    posts[39] = Row.fromJson({...posts[39].toJson(), 'text': 'line\n' * 20});
    final driver = _Driver()
      ..chats = _both
      ..defaultChat = _general
      ..replies = true
      ..history = posts.toList();
    final store = await pumpApp(tester, core: driver);
    await tester.pumpAndSettle();
    final scroll = Scrollable.of(
      tester.element(find.bySubtype<SliverList>().first),
    ).position;
    scroll.jumpTo(scroll.pixels - 100);
    await tester.pumpAndSettle();
    await tester.tap(byId(ident('actions', _general, posts[39].id)));
    await tester.pumpAndSettle();
    // Below the line that is read, and above the message of the menu.
    driver
      ..history.insert(
        38,
        _post('late', chat: _general, event: 'f' * 64, late: true),
      )
      ..push();
    await tester.pumpAndSettle();
    await tester.tap(find.text('Reply in General'));
    await tester.pumpAndSettle();
    expect(store.state.conv(_general).quote, posts[39].eventId);

    // The next ones stand in the other half of the list. A screen reader goes
    // through both in order.
    driver
      ..history.addAll([
        for (final id in ['a', 'b']) _post(id, chat: _general, event: id * 64),
      ])
      ..push();
    await tester.pumpAndSettle();
    scroll.jumpTo(scroll.maxScrollExtent);
    await tester.pumpAndSettle();
    final places = {
      for (final (i, row) in driver.history.indexed)
        ident('msg', _general, row.id): i,
    };
    final heard = <int>[];
    for (final node in tester.semantics.simulatedAccessibilityTraversal()) {
      for (SemanticsNode? n = node; n != null; n = n.parent) {
        if (places[n.identifier] case final i?) heard.add(i);
      }
    }
    expect(heard, containsAllInOrder([40, 41, 42]));
    expect(heard, heard.toList()..sort());
  });

  test('network identity isolates pending sends and drafts on a push', () {
    for (final (network, local) in [
      (_author, _local),
      (_network, _author),
      (null, _local),
    ]) {
      final driver = _Driver();
      final store = Store(driver, clientId: 'test');
      addTearDown(store.dispose);
      driver.hold = true;
      store.dispatch(const SelectChat(_chat));
      store.dispatch(const DraftChanged(_chat, 'first', 5, 5));
      store.dispatch(const Submit(_chat));
      store.dispatch(const DraftChanged(_chat, 'second', 6, 6));
      driver.network = network;
      driver.local = local;
      driver.push();
      store.dispatch(const Submit(_chat));
      expect(driver.ops('submit'), hasLength(1));
      expect(store.state.coreStopped, contains('identity changed'));
      expect(store.state.core.networkId, _network);
      expect(store.state.conv(_chat).draft, 'second');
      expect(store.state.conv(_chat).otherDrafts.single.text, 'first');
    }
  });

  testWidgets('a network push cannot redirect a private draft to Safe mode', (
    tester,
  ) async {
    final driver = _Driver()
      ..network = null
      ..chats = const [_private, safeChannel];
    final store = await pumpApp(tester, core: driver);
    await tester.enterText(composer(_private.id), 'private to the pair');
    driver
      ..network = _network
      ..chats = const [safeChannel]
      ..push();
    await tester.pumpAndSettle();
    expect(store.state.coreStopped, contains('identity changed'));
    expect(store.state.activeChat, _private.id);
    store.dispatch(const SelectChat(_chat));
    await tester.pumpAndSettle();
    await chord(tester, LogicalKeyboardKey.enter);
    expect(tester.widget<TextField>(composer(_chat)).controller!.text, isEmpty);
    expect(store.state.conv(_chat).otherDrafts, isEmpty);
    expect(store.state.conv(_private.id).draft, 'private to the pair');
    expect(driver.ops('submit'), isEmpty);
  });

  test(
    'restart scopes the last chat and options to profile, network and device',
    () async {
      final dir = Directory.systemTemp.createTempSync('network-ui-');
      addTearDown(() => dir.deleteSync(recursive: true));
      File('${dir.path}/$_local-$_network.json.lock').createSync();
      Future<void> open(
        String? network,
        String local, {
        Directory? profile,
        bool save = false,
        bool saved = false,
      }) async {
        final driver = _Driver(stateFile: (profile ?? dir).path)
          ..local = local
          ..network = network
          ..chats = network == null
              ? const [safeChannel]
              : const [_private, safeChannel];
        final store = Store(driver, clientId: 'test');
        try {
          expect(await store.flushDrafts(), isTrue);
          await store.flushChannelPreferences();
          expect(store.draftError, isNull);
          expect(store.channelError, isNull);
          expect(store.state.activeChat, isNull);
          expect(store.state.conv(_chat).draft, saved ? 'private draft' : '');
          expect(driver.ops('submit'), isEmpty);
          expect(store.state.dimmed(_chat), saved);
          expect(store.state.channelPrefs.lastChat, saved ? _chat : null);
          if (network != null) {
            expect(store.state.initialNetworkChat, saved ? _chat : null);
          }
          if (saved) {
            driver
              ..chats = const [_private]
              ..push();
            expect(store.state.initialNetworkChat, isNull);
          }
          if (save) {
            store.dispatch(const SelectChat(_chat));
            store.dispatch(const DraftChanged(_chat, 'private draft', 0, 0));
            store.dispatch(const SelectChat('#dev'));
            for (final option in ChannelOption.values) {
              store.dispatch(
                ToggleChannelOption(store.state.channelScope, _chat, option),
              );
            }
            await store.flushChannelPreferences();
            expect(store.channelError, isNull);
            expect(store.state.channelPrefs.lastChat, _private.id);
            // Close immediately after going back, before disk catches up.
            store.dispatch(const Navigate(Nav.back));
            expect(store.state.activeChat, _chat);
          }
        } finally {
          await store.close();
          await driver.close();
        }
      }

      await open(_network, _local, save: true);
      await open(_network, _local, profile: dir.createTempSync('other-'));
      await open(null, _local);
      await open(_network, _author);
      await open(_author, _local);
      await open(_network, _local, saved: true);
    },
    skip: needsDrafts,
  );

  group('network chat checkpoints', () {
    late Directory dir;
    setUp(() {
      dir = Directory.systemTemp.createTempSync('network-drafts-');
      addTearDown(() => dir.deleteSync(recursive: true));
    });

    File saved(Directory root) =>
        File('${root.path}/network-$_network-$_local.lock.drafts/saved');

    test('a paused General reply reopens after upgrade as a draft', () async {
      final post = _post('question', chat: _general, event: _author);
      _Driver start() => _Driver(stateFile: dir.path)
        ..chats = _both
        ..replies = true
        ..history = [post];
      final old = start();
      final first = await _open(old);
      first.dispatch(const SelectChat(_general));
      first.dispatch(Reply(_general, _author));
      old
        ..readOnly = _upgrade
        ..receiveOnly = true
        ..push();
      first.dispatch(const DraftChanged(_general, 'answer', 4, 1));
      first.dispatch(const Submit(_general));
      await first.close();
      expect(old.ops('submit'), isEmpty);

      final upgraded = start();
      final next = await _open(upgraded);
      next.dispatch(const SelectChat(_general));
      final c = next.state.conv(_general);
      expect(
        (c.draft, c.selBase, c.selExtent, c.quote),
        ('answer', 4, 1, _author),
      );
      expect(upgraded.ops('submit'), isEmpty);
      upgraded.hold = true;
      next.dispatch(const Submit(_general));
      expect(await next.flushDrafts(), isTrue);
      expect(upgraded.ops('submit').single['reply'], _author);
    });

    test('an early Enter cannot submit text being restored', () async {
      final first = await _open(_Driver(stateFile: dir.path));
      first.dispatch(const DraftChanged(_chat, 'private', 0, 0));
      await first.close();
      final driver = _Driver(stateFile: dir.path);
      final next = Store(driver, clientId: 'next');
      try {
        next.dispatch(const SelectChat(_chat));
        next.dispatch(const Submit(_chat));
        expect(await next.flushDrafts(), isTrue);
        expect(next.state.activeChat, _chat);
        expect(next.state.conv(_chat).draft, 'private');
        expect(driver.ops('submit'), isEmpty);
      } finally {
        await next.close();
        await driver.close();
      }
    });

    test(
      'a failed save allows Send and a storage retry never resends',
      () async {
        final driver = _Driver(stateFile: dir.path);
        final first = await _open(driver);
        first.dispatch(const SelectChat(_chat));
        first.dispatch(const DraftChanged(_chat, 'older', 0, 0));
        expect(await first.flushDrafts(), isTrue);
        final disk = saved(dir);
        final before = disk.readAsBytesSync();
        final blocker = Directory('${disk.parent.path}/next')..createSync();
        driver.hold = true;
        first.dispatch(const Submit(_chat));
        first.dispatch(const DraftChanged(_chat, 'newer', 5, 5));
        expect(await first.flushDrafts(), isFalse);
        expect(first.draftError, contains('chat drafts'));
        expect(driver.ops('submit').single['text'], 'older');
        driver.deliver();
        expect(first.state.pending, isEmpty);
        expect(first.state.conv(_chat).draft, 'newer');
        first.dispatch(const Submit(_chat));
        first.dispatch(const DraftChanged(_chat, 'latest', 3, 1));
        // The save is tried again first, and refused again.
        expect(await first.flushDrafts(), isFalse);
        expect(driver.ops('submit').map((post) => post['text']), [
          'older',
          'newer',
        ]);
        first.dispatch(
          CoreSnapshot(
            Snapshot.fromJson({
              ...wire,
              'rev': first.state.core.rev + 1,
              'seq': driver.seqs('submit').last,
              'error': 'No permission to post',
            }),
          ),
        );
        expect(first.state.pending, isEmpty);
        expect(first.state.conv(_chat).otherDrafts.single.text, 'newer');
        expect(first.draftError, isNotNull);
        expect(disk.readAsBytesSync(), before);
        blocker.deleteSync();
        expect(await first.flushDrafts(), isTrue);
        expect(driver.ops('submit'), hasLength(2));
        await first.close();
        final reopened = await _open(_Driver(stateFile: dir.path));
        expect(reopened.state.conv(_chat).draft, 'latest');
        expect(reopened.state.conv(_chat).otherDrafts.single.text, 'newer');
      },
    );

    test(
      'profile and chat are part of the binding even for the same keys',
      () async {
        final first = await _open(
          _Driver(stateFile: dir.path)..chats = const [safeChannel, _private],
        );
        first.dispatch(const DraftChanged(_chat, 'public 🐈', 9, 2));
        first.dispatch(const DraftChanged('#dev', 'other audience', 0, 0));
        await first.close();
        final disk = saved(dir);
        expect(disk.statSync().mode & 0x3f, 0);
        expect(disk.parent.statSync().mode & 0x3f, 0);

        final other = dir.createTempSync('other-');
        final second = await _open(_Driver(stateFile: other.path));
        expect(second.state.conv(_chat).hasDraft, isFalse);
        await second.close();
        disk.copySync(saved(other).path);
        final copy = await _open(
          _Driver(stateFile: other.path),
          healthy: false,
        );
        expect(copy.draftError, contains('another network or profile'));
        expect(copy.state.conv(_chat).hasDraft, isFalse);
        copy.dispatch(const DraftChanged(_chat, 'local only', 0, 0));
        await copy.close();
        expect(saved(other).readAsBytesSync(), disk.readAsBytesSync());

        final driver = _Driver(stateFile: dir.path)
          ..readOnly = 'Lost membership';
        final reopened = await _open(driver);
        final c = reopened.state.conv(_chat);
        expect((c.draft, c.selBase, c.selExtent), ('public 🐈', 9, 2));
        expect(reopened.state.conv('#dev').hasDraft, isFalse);
        reopened.dispatch(const SelectChat(_chat));
        reopened.dispatch(const Submit(_chat));
        expect(driver.ops('submit'), isEmpty);
        reopened.dispatch(const DraftChanged(_chat, '', 0, 0));
        await reopened.close();
        final restored = await _open(
          _Driver(stateFile: dir.path)..chats = const [_private, safeChannel],
        );
        expect(restored.state.conv(_chat).draft, isEmpty);
        expect(restored.state.conv('#dev').draft, 'other audience');
      },
    );

    test('a client ID already in the log cannot confirm a new post', () async {
      final driver = _Driver(stateFile: dir.path);
      Row previous(String id) => Row(
        chat: _chat,
        id: id,
        author: localMember,
        text: 'same text',
        status: 'queued',
      );
      driver.history.add(previous('test-1'));
      final store = await _open(driver);
      store.dispatch(const SelectChat(_chat));
      store.dispatch(const DraftChanged(_chat, 'same text', 0, 0));
      store.dispatch(const Submit(_chat));
      final reserved = store.state.pending.values.single.id;
      expect(reserved, isNot('test-1'));
      // This push precedes release: even identical text is no evidence.
      driver.history.add(previous(reserved));
      driver.push();
      expect(await store.flushDrafts(), isTrue);
      expect(driver.ops('submit'), isEmpty);
      expect(store.state.conv(_chat).draft, 'same text');
      store.dispatch(const Submit(_chat));
      expect(await store.flushDrafts(), isTrue);
      expect(driver.ops('submit').single['text'], 'same text');
      expect(store.state.pending, isEmpty);
      expect(store.state.conv(_chat).otherDrafts, isEmpty);
    });

    test(
      'pending and ambiguous posts reopen only as copies beside newer typing',
      () async {
        final driver = _Driver(stateFile: dir.path);
        final first = await _open(driver);
        driver.hold = true;
        first.dispatch(const SelectChat(_chat));
        for (final text in ['accepted', 'ambiguous', 'unanswered']) {
          first.dispatch(DraftChanged(_chat, text, 0, 0));
          first.dispatch(const Submit(_chat));
        }
        expect(driver.ops('submit'), isEmpty);
        await first.flushDrafts();
        final commands = driver.ops('submit');
        expect(commands.map((c) => c['text']), [
          'accepted',
          'ambiguous',
          'unanswered',
        ]);
        first.dispatch(const DraftChanged(_chat, 'newer', 2, 3));
        // A push can overtake both answers. The displayed body may differ;
        // an event alias with identical text is not the client ID.
        driver.push();
        for (final command in commands.take(2).toList().reversed) {
          final accepted = command['text'] == 'accepted';
          final row = {
            ..._retry.toJson(),
            'id': accepted ? command['id'] : 'event:$_relay',
            'event_id': accepted ? _author : _relay,
            'text': accepted ? 'Accepted' : command['text'],
            'status': 'queued',
          };
          first.dispatch(
            CoreSnapshot(
              Snapshot.fromJson({
                ...wire,
                'seq': command['seq'],
                'rows': [row],
              }),
            ),
          );
        }
        expect(first.state.pending.values.single.draft, 'unanswered');
        await first.close();
        final next = _Driver(stateFile: dir.path);
        final reopened = await _open(next);
        final c = reopened.state.conv(_chat);
        expect((c.draft, c.selBase, c.selExtent), ('newer', 2, 3));
        expect(c.otherDrafts.map((d) => d.text), ['ambiguous', 'unanswered']);
        reopened.dispatch(const Submit(_chat));
        reopened.dispatch(const SelectChat(_chat));
        reopened.dispatch(const DraftChanged(_chat, '', 0, 0));
        next.push();
        expect(next.ops('submit'), isEmpty);
        await reopened.close();
        final last = _Driver(stateFile: dir.path);
        final copies = await _open(last);
        copies.dispatch(const SelectChat(_chat));
        copies.dispatch(const Submit(_chat));
        await copies.flushDrafts();
        expect(last.ops('submit'), isEmpty);
        copies.dispatch(const NextDraft(_chat));
        expect(copies.state.conv(_chat).draft, 'ambiguous');
        expect(last.ops('submit'), isEmpty);
      },
    );

    test(
      'losing permission during save cancels release even after recovery',
      () async {
        final driver = _Driver(stateFile: dir.path);
        final first = await _open(driver);
        first.dispatch(const SelectChat(_chat));
        first.dispatch(const DraftChanged(_chat, 'keep', 4, 4));
        first.dispatch(const Submit(_chat));
        driver
          ..readOnly = 'Membership ended'
          ..push();
        driver
          ..readOnly = null
          ..push();
        expect(await first.flushDrafts(), isTrue);
        expect(first.state.pending, isEmpty);
        expect(driver.ops('submit'), isEmpty);
        await first.close();
        final next = _Driver(stateFile: dir.path);
        final reopened = await _open(next);
        expect(reopened.state.conv(_chat).draft, 'keep');
        reopened.dispatch(const SelectChat(_chat));
        reopened.dispatch(const Submit(_chat));
        expect(await reopened.flushDrafts(), isTrue);
        expect(next.ops('submit').single['text'], 'keep');
        expect(reopened.state.pending, isEmpty);
        await reopened.close();
        expect(saved(dir).existsSync(), isFalse);
      },
    );
  }, skip: needsDrafts);
}
