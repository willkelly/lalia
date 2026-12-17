// Offline browser test entry point. Exercise the ordinary network UI and wire
// decoder, with a scripted directory rather than a profile or transport.
import 'dart:async';

import 'package:flutter/semantics.dart';
import 'package:flutter/widgets.dart' hide Row;
import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/store.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  SemanticsBinding.instance.ensureSemantics();
  runApp(LaliaApp(store: Store(_Network(), clientId: 'browser')));
}

const _discord = '#discord-11-22';
final _native = '#native-${'9' * 64}';
final _local = 'a' * 64;
final _phone = 'b' * 64;
final _laptop = 'c' * 64;
final _sibling = 'd' * 64;
final _own = '1' * 64;
final _other = '2' * 64;
final _direct = '@$_other';
final _film = 'e' * 64;
final _encore = '5' * 64;
final _photo = '4' * 64;
const _png =
    '89504e470d0a1a0a0000000d4948445200000001000000010100000000376ef924'
    '0000000a49444154789c636000000002000148afa4710000000049454e44ae426082';
final _blob = '7' * 64;
final _score = 'note-${'6' * 32}';

const _import = {
  'chat': _discord,
  'author': 'discord:42',
  'id': 'discord:11:22:33',
  'text': 'From the garden',
  'ts': 1700000000000,
  'status': 'received',
  'attempt': 0,
  'peer': false,
  'device': false,
  'history': false,
  'reactions': <String, Object?>{},
  'origin': {
    'source': 'discord',
    'guild': '11',
    'channel': '22',
    'author_id': '42',
    'author_name': 'Eli',
  },
  'message_id': '33',
  'edited': false,
  'deleted': false,
  'disputed': false,
  'attachments': <Object?>[],
};

class _Network implements Core {
  final _out = StreamController<Snapshot>();
  int _rev = 0;
  bool _loaded = false;
  String? _name;
  final _rows = <Row>[];
  int _exchanges = 0;
  bool _blocked = false;
  String _phase = 'idle';
  int _generation = 0;
  bool _checking = true;
  bool _waiting = true;
  bool _fenced = false;
  String get _review =>
      (_checking
          ? '1'
          : _fenced
          ? '2'
          : _blocked
          ? '3'
          : '4') *
      64;
  bool _sentDirect = false;
  bool _dismissed = false;
  String get _session => '$_phone:${(_name == null ? '8' : '9') * 32}';
  bool _fetching = false;
  bool _cancelled = false;
  String? _scoreToken;
  bool _editingOriginal = false;
  final _commands = <String>[];
  static const _time = 1700000000000;

  @override
  Stream<Snapshot> get snapshots => _out.stream;

  @override
  Future<void> close() => _out.close();

  @override
  void send(Command command, int seq) {
    final args = command.args;
    switch (command.op) {
      case 'snapshot':
        if (args['discord_channels'] case List<String> visible) {
          _loaded = visible.contains(_discord);
        }
      case 'create_channel':
        if (_name != null || args['name'] != 'studio') {
          throw StateError('Unexpected creation');
        }
        _name = '#${args['name']}';
        _dismissed = false;
      case 'edit':
        if (_editingOriginal ||
            args['chat'] != generalChannel.id ||
            args['id'] != 'notes' ||
            args['edit_token'] is! String) {
          throw StateError('Unexpected draft or duplicate submission');
        }
        // Withhold the receipt. Subsequent snapshots have no draft text.
        _editingOriginal = true;
        return;
      case 'create_note':
        if (!_editingOriginal ||
            _scoreToken != null ||
            args['chat'] != generalChannel.id ||
            args['title'] != 'Score' ||
            args['edit_token'] is! String) {
          throw StateError('Duplicate note or wrong audience');
        }
        _scoreToken = args['edit_token'] as String;
        _emit(seq, createdNote: true);
        return;
      case 'stop_block_wait':
        if (!_waiting ||
            args['endpoint'] != _sibling ||
            args['wait'] != '6' * 64) {
          throw StateError('Wrong block check');
        }
        _waiting = false;
      case 'continue_dm_recovery':
        if (_waiting || !_checking || args['review'] != _review) {
          throw StateError('Stale recovery review');
        }
        _checking = false;
        _fenced = true;
      case 'apply_dm_baseline':
        if (!_fenced || args['view'] != '5' * 64 || args['review'] != _review) {
          throw StateError('Wrong returning device');
        }
        _fenced = false;
      case 'set_dm_block':
        if (_checking ||
            _fenced ||
            args['review'] != _review ||
            args['account'] != _other ||
            args['blocked'] != !_blocked) {
          throw StateError('Wrong member or duplicate block action');
        }
        _blocked = !_blocked;
      case 'voice':
        if (_checking ||
            _blocked ||
            _fenced ||
            args['generation'] != _generation) {
          throw StateError('Voice without a current grant');
        }
        switch ((_phase, args['action'])) {
          case ('idle', 'dial')
              when args['target'] == _direct && _generation == 0:
            _generation++;
            _phase = 'listening';
          case ('listening', 'unmute') when args['interval'] == 7:
            _phase = 'talking';
          case ('talking', 'mute'):
            _phase = 'listening';
          case ('listening', 'leave'):
            _generation++;
            _phase = 'idle';
          default:
            throw StateError('Wrong voice target or action');
        }
      case 'remember_command':
        final expected = _commands.isEmpty
            ? '/query Sam'
            : '/msg Sam Private rehearsal';
        if (args['target'] != _direct ||
            args['text'] != expected ||
            _commands.length >= 2) {
          throw StateError('Wrong command or recipient in history');
        }
        _commands.add(expected);
      case 'watch':
        final action = args['action'];
        if (!_sentDirect ||
            _dismissed ||
            args['session'] != _session ||
            args['revision'] != 1 ||
            action is! Map ||
            action['op'] != 'dismiss') {
          throw StateError('Unexpected Watch action');
        }
        _dismissed = true;
      case 'file':
        final action = args['action'];
        if (_cancelled &&
            action is Map &&
            action['op'] == 'preview' &&
            action['chat'] == generalChannel.id &&
            action['sender'] == _phone &&
            action['id'] == _photo) {
          _emit(seq, preview: true);
          return;
        }
        if (!_dismissed ||
            action is! Map ||
            action['chat'] != generalChannel.id ||
            action['sender'] != _phone ||
            action['id'] != _film ||
            action['op'] != (_fetching ? 'cancel' : 'download')) {
          throw StateError('Unexpected transfer or wrong file');
        }
        _fetching = !_fetching;
        if (!_fetching) _cancelled = true;
      case 'submit':
        if (args case {
          'chat': final String chat,
          'id': final String id,
          'text': final String text,
        }) {
          if (chat == _direct) {
            if (_blocked || _sentDirect || text != 'Private rehearsal') {
              throw StateError('Unexpected private delivery');
            }
            _sentDirect = true;
            _rows.add(
              Row(
                chat: chat,
                id: id,
                author: localMember,
                text: text,
                status: 'queued',
                ts: _time,
                eventId: _eventId(),
              ),
            );
            _emit(seq);
            return;
          }
          final expected = _exchanges == 0
              ? 'Ready for rehearsal'
              : 'Ping ${_exchanges}x';
          // Exploration types a fresh marker naming the focused channel.
          // These posts must not consume a scripted Ping/Pong exchange.
          final walk = RegExp(
            r'^Walk ([GN])[0-9]+ [a-z]{1,8}x$',
          ).firstMatch(text);
          final destination = walk == null
              ? (_exchanges.isEven ? _native : generalChannel.id)
              : (walk[1] == 'G' ? generalChannel.id : _native);
          if (_name == null ||
              chat != destination ||
              (walk == null ? text != expected : _exchanges == 0) ||
              _rows.any((row) => row.id == id || row.text == text)) {
            throw StateError('Duplicate or misdirected submission');
          }
          _rows.add(
            Row(
              chat: chat,
              author: localMember,
              id: id,
              eventId: _eventId(),
              text: text,
              status: 'sent',
              ts: _time,
            ),
          );
          _emit(seq);
          if (walk != null) return;
          // A second snapshot, not the answer to a local command. The
          // browser must see this member's new line as well as its own.
          if (_exchanges > 0) {
            for (final body in ['Pong', 'Follow-up']) {
              _rows.add(
                Row(
                  chat: chat,
                  author: _phone,
                  id: '$_phone:$_exchanges:${_rows.length}',
                  eventId: _eventId(),
                  text: '$body ${_exchanges}x',
                  status: 'received',
                  ts: _time,
                ),
              );
            }
            _emit(null);
          }
          _exchanges++;
          return;
        } else {
          throw StateError('Missing submission id or text');
        }
      case 'displayed':
        break;
      default:
        throw StateError('Unexpected command: ${command.op}');
    }
    _emit(seq, created: command.op == 'create_channel');
  }

  String _eventId() => (_rows.length + 1).toRadixString(16).padLeft(64, '0');

  void _emit(
    int? seq, {
    bool created = false,
    bool createdNote = false,
    bool preview = false,
  }) {
    // The query gets the second message first. Backfill while a different
    // chat submits /msg; the old event and unfinished DM draft must survive.
    Row incoming(int n) => Row(
      chat: _direct,
      author: _phone,
      id: '$_phone:reply$n',
      eventId: 'f${n.toString().padLeft(63, '0')}',
      text: n == 2
          ? 'Rehearsal reply 2: Can we meet at the station after the show and walk home together?'
          : 'Rehearsal reply $n',
      status: 'received',
      ts: _time - 3 + n,
      directGap: _sentDirect ? null : DirectGap.fromJson({'missing': 1}),
      late: n == 1,
    );
    // A second signed post of the same bytes must get its own invitation.
    final films = {
      if (_sentDirect) generalChannel.id: _film,
      if (_name != null) _native: _encore,
    };
    final chat = _name == null ? generalChannel.id : _native;
    _out.add(
      Snapshot.fromJson({
        'rev': ++_rev,
        'seq': ?seq,
        'network_id': '0' * 64,
        'local_endpoint': _local,
        'online': true,
        'default_chat': '#general',
        'network_member_count': 2,
        'direct_messages': !_checking,
        if (!_checking) ...{
          'voice_runner': 'connected',
          'voice_call': {
            'generation': _generation,
            'phase': _phase,
            'root': _phase == 'idle' ? null : '8' * 64,
            'output': _phase != 'idle',
            if (_phase != 'idle') ...{'route': 'mono_aec', 'interval': 7},
            'dialing': false,
          },
          'voice_rooms': [
            if (_phase != 'idle')
              {
                'root': '8' * 64,
                'target': _direct,
                'general': false,
                'limit': 2,
                'members': [
                  {'account': _own, 'endpoint': _local, 'ready': false},
                  {'account': _other, 'endpoint': _phone, 'ready': true},
                ],
              },
          ],
        },
        'direct_files': !_checking,
        'block_review': _review,
        'block_coverage': _checking || _fenced ? 'partial' : 'baseline',
        if (_checking) ...{
          'direct_state': 'checking_blocks',
          'block_sources': {_sibling: _waiting ? 'checking' : 'unavailable'},
          if (_waiting) 'block_waits': {_sibling: '6' * 64},
        },
        if (_fenced) ...{
          'block_recovery': 'partial',
          'blocked_after_reset': [_other],
          'block_return': {
            'view': '5' * 64,
            'unblock': [_other],
            'keep': <String>[],
          },
        },
        if (_rev == 1) 'command_history': <Object?>[],
        if (_blocked || _fenced) 'blocked_accounts': [_other],
        'network_members': {
          _local: _own,
          _sibling: _own,
          _phone: _other,
          _laptop: _other,
        },
        'network_names': {
          _local: {'account': _own, 'self_name': 'Em'},
          _phone: {'account': _other, 'self_name': 'Sam'},
        },
        'routes': <String, Object?>{},
        'native_channels': true,
        'can_create_note': true,
        if (createdNote) 'created_note': _score,
        'docs': [
          for (final id in ['notes', if (_scoreToken != null) _score])
            {
              'chat': generalChannel.id,
              'id': id,
              'title': id == _score ? 'Score' : 'Notes',
              'text': id == _score ? '# Score\n\n' : '',
              'revision': 1,
              'saved': true,
              'pending': id == _score,
              'shared': 0,
              'retained': 0,
              'editable': true,
              'editors': ['You', 'Sam'],
              'edit_tokens': true,
              if (id == _score) 'last_edit': _scoreToken,
              'from': 1,
              'splices': [],
            },
        ],
        if (created) 'created_channel': _native,
        'discord_channels': {
          _discord: {
            'loaded': _loaded,
            'count': 1,
            'older': null,
            'newer': null,
          },
        },
        'chats': [
          {...generalChannel.toJson(), 'encrypted': true},
          safeChannel.toJson(),
          if (_commands.isNotEmpty)
            Chat(
              id: _direct,
              name: '@Sam',
              kind: 'dm',
              encrypted: true,
            ).toJson(),
          Chat(
            id: _discord,
            name: _name == null ? '#garden' : '#orchard',
            kind: 'channel',
            encrypted: true,
          ).toJson(),
          if (_name case final name?)
            Chat(
              id: _native,
              name: name,
              kind: 'channel',
              encrypted: true,
            ).toJson(),
        ],
        'rows': [
          if (_loaded) _import,
          for (final entry in films.entries)
            Row(
              chat: entry.key,
              author: _phone,
              id: entry.value,
              eventId: entry.value,
              text: 'Rehearsal.mkv',
              status: 'received',
              ts: _time - 1,
              file: FileRef(sender: _phone, id: entry.value),
            ).toJson(),
          if (_cancelled)
            Row(
              chat: generalChannel.id,
              author: _phone,
              id: 'photo',
              eventId: _photo,
              text: 'Rehearsal.png',
              status: 'received',
              ts: _time,
              file: FileRef(sender: _phone, id: _photo),
            ).toJson(),
          if (_sentDirect) incoming(1).toJson(),
          if (_commands.isNotEmpty) incoming(2).toJson(),
          for (final row in _rows) row.toJson(),
        ],
        'file_offer_chats': [generalChannel.id, if (_name != null) _native],
        'folders': {
          'public_channels': true,
          'busy': false,
          'connected': 1,
          'shares': [],
          'reshare': true,
        },
        if (preview) 'file_preview': _png,
        'files': [
          for (final entry in films.entries)
            for (final photo in [
              false,
              if (_cancelled && entry.value == _film) true,
            ])
              {
                'chat': entry.key,
                'recipient': entry.key,
                'sender': _phone,
                'post_id': photo ? 'photo' : entry.value,
                'id': photo ? _photo : entry.value,
                'filename': photo ? 'Rehearsal.png' : 'Rehearsal.mkv',
                'blob': photo
                    ? {'id': '3' * 64, 'size': _png.length ~/ 2}
                    : {'id': _blob, 'size': 1024},
                'access': 'open',
                'download': photo
                    ? 'cached'
                    : _fetching
                    ? 'fetching'
                    : 'offered',
                'bytes': photo
                    ? _png.length ~/ 2
                    : _fetching
                    ? 512
                    : 0,
                'controls': photo
                    ? ['preview', 'open', 'export']
                    : [_fetching ? 'cancel' : 'download'],
                'sender_online': true,
                'source_status': 'online',
                'outgoing': false,
                'retention': 'kept',
                'recorder': 'none',
                'can_approve': false,
                'recorder_online': false,
                'retryable': false,
              },
        ],
        'watch_chats': [generalChannel.id, if (_name != null) _native],
        'watch_stream': 'ready',
        'watch_available': true,
        'watch_streaming': true,
        if (_sentDirect && _dismissed)
          'watch': {
            'session': _session,
            'chat': chat,
            'media_id': 'general:${films[chat]}:$_blob',
            'status': 'dismissed',
            'title': 'Rehearsal.mkv',
            'host': _phone,
            'online': true,
            'pending': false,
            'controls': ['reopen', 'escape'],
          }
        else if (_sentDirect)
          'watch': {
            'chat': chat,
            'status': 'preview',
            'session': _session,
            'revision': 1,
            'media_id': 'general:${films[chat]}:$_blob',
            'title': 'Rehearsal.mkv',
            'duration_ms': 60000,
            'me': _local,
            'host': _phone,
            'controller': _phone,
            'members': [
              {'id': _phone, 'label': 'Sam', 'host': true},
            ],
            'controls': ['join', 'dismiss'],
            'online': true,
            'pending': false,
            'playing': false,
            'rate_milli': 1000,
            'position_ms': 0,
            'group_position_ms': 0,
            'as_of_ms': 0,
          },
      }),
    );
  }
}
