import 'dart:async';

import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';

import 'calendar.dart';
import 'catalog.dart';

enum SharedSize { ordinary, empty, large }

typedef _Json = Map<String, Object?>;

/// Paired views alongside the reference machine's ordinary chat traffic.
/// Use the same answers in the widgets and in Sim, where receipts, pushes
/// and old snapshots can all be interleaved with later input.
class SharedPeer implements Core {
  SharedPeer({
    this.acceptWrites = false,
    this.size = SharedSize.ordinary,
    this.calendarRefusal = 'storage',
    this.catalogRefusal = 'conflicting_listing',
    this.libraryRefusal = 'file_busy',
  });

  final bool acceptWrites;
  final SharedSize size;
  final String calendarRefusal, catalogRefusal, libraryRefusal;
  final _chat = ReferenceMachine();
  late final _out = StreamController<Snapshot>();
  static final local = 'ab' * 32;
  static final remote = 'cd' * 32;
  static const filename = 'Alpine Light.mkv';
  static const folder = '/home/me/Media';
  static final longName = '${'ش' * 123} 🏔.mkv';
  static final longTitle = '🎶' * 128;
  late final _events = <_Json>[
    if (size != SharedSize.empty) ...[
      {...event, 'organizer': local},
      {...invitation, 'organizer': remote, 'id': 'dinner'},
    ],
    if (size == SharedSize.large)
      for (var i = 0; i < 16; i++)
        {
          ...invitation,
          'organizer': remote,
          'id': 'meet-$i',
          'title': i == 0 ? longTitle : 'Rehearsal $i',
          if (i == 0) 'description': 'x' * 8192,
        },
  ];
  String _catalog = '#dev';
  int _edition = 0;
  final _catalogs = <String, List<_Json>>{};
  List<_Json> get _rows => _catalogs.putIfAbsent(
    _catalog,
    () => [
      if (size != SharedSize.empty) ...[
        listing(chat: _catalog, owner: local),
        listing(chat: _catalog, owner: remote, mine: false, controls: [])
          ..['title'] = 'Mountain walks',
        if (size == SharedSize.large)
          for (var i = 0; i < 22; i++)
            listing(
              chat: _catalog,
              owner: remote,
              mine: false,
              controls: [],
              id: 'album-$i',
            )..['title'] = i == 0 ? longTitle : 'Album $i',
      ],
    ],
  );

  int _revision = 0;
  bool _open = false;
  bool _child = false;
  int _offset = 0;
  late int _limit = size == SharedSize.large ? 201 : 50;
  ({String chat, String name, String id})? _review;
  _Json? _pending;

  late final _entries = <_Json>[
    if (size != SharedSize.empty) ...[
      _entry(filename, 'video', 17),
      _entry('Films', 'folder', 0),
      _entry('Long.flac', 'audio', 3000),
    ],
    if (size == SharedSize.large) ...[
      for (var i = 0; i < 197; i++)
        _entry('Track ${i.toString().padLeft(3, '0')}.flac', 'audio', 17),
      _entry(longName, 'video', 17),
    ],
  ];

  _Json _entry(String name, String kind, int bytes) => {
    'name': name,
    'kind': kind,
    'size': bytes,
    'modified': 1800000000,
  };

  _Json? get _page {
    if (!_open) return null;
    final entries = _child ? [_entry('Summit.mkv', 'video', 17)] : _entries;
    return {
      'revision': _revision,
      'offset': _offset,
      'limit': _limit,
      'sort': 'name',
      'total': entries.length,
      'stale': false,
      'skipped': 1,
      'breadcrumbs': [if (_child) 'Films'],
      'entries': entries.skip(_offset).take(_limit).toList(),
    };
  }

  @override
  Stream<Snapshot> get snapshots => _out.stream;
  @override
  Future<void> close() => _out.close();
  // Let a widget test inspect the controls between a write and its answer.
  final _held = <Snapshot>[];
  bool hold = false;
  void release() {
    hold = false;
    _held.forEach(_out.add);
    _held.clear();
  }

  @override
  void send(Command command, int seq) =>
      answers(command, seq).forEach(hold ? _held.add : _out.add);

  void announce(Map<String, Object?> fields) => _out.add(push(fields));

  /// An explicit completion ends a copy for all subsequent views. Neither
  /// the browser's automatic close nor an unrelated push finishes it.
  Snapshot push([Map<String, Object?> fields = const {}]) {
    if (fields case {'file_pending': null}) _pending = null;
    return _view(_chat.handle({'op': 'snapshot'}), fields: fields);
  }

  Snapshot _view(
    Snapshot chat, {
    String? busy,
    String? error,
    _Json fields = const {},
  }) => Snapshot.fromJson({
    ...chat.toJson(),
    'simulated': false,
    'reactions': true,
    'local_endpoint': local,
    'remote_endpoint': remote,
    'file_peer': remote,
    'file_offer_chats': [for (final c in chat.chats) c.id],
    'file_pending': ?_pending,
    if (error != null) ...{'error': error, 'error_kind': error},
    'calendar': [..._events],
    'catalog': page(
      chat: _catalog,
      revision: 'edition-$_edition',
      total: _rows.length,
      rows: _rows.take(25).toList(),
    ),
    'library': {
      'max_bytes': 2048,
      'busy': busy,
      'controls': [
        'close',
        if (busy != null || _review != null) 'cancel',
        if (busy == null && _review != null) 'confirm',
        if (busy == null && _review == null)
          if (!_open)
            'choose'
          else ...[
            'refresh',
            'page',
            if (_child) 'up' else 'enter',
            'review',
          ],
      ],
      'page': _page,
      'review': _review == null
          ? null
          : {
              'id': _review!.id,
              'chat': _review!.chat,
              'recipient': remote,
              'filename': _review!.name,
              'blob': {'id': 'c3' * 32, 'size': 17},
              'retention': 'separate_approval',
            },
    },
    ...fields,
  });

  void _saveEvent(_Json action, String op, String chat, String id) {
    final mine = op != 'rsvp';
    final i = _events.indexWhere(
      (r) => r['chat'] == chat && r['id'] == id && r['mine'] == mine,
    );
    if (op == 'create') {
      if (i >= 0) throw StateError('Reused event id');
      _events.add({...event, 'chat': chat, 'organizer': local, 'id': id});
    }
    final index = op == 'create' ? _events.length - 1 : i;
    final old = _events[index];
    final revision = old['revision'];
    if (revision is! int || op != 'create' && action['revision'] != revision) {
      throw StateError('Stale calendar command');
    }
    final next = _events[index] = {
      ...old,
      'revision': op == 'edit' || op == 'cancel' ? revision + 1 : revision,
      'rsvp': action['response'],
      if (op == 'cancel') ...{'cancelled': true, 'controls': []},
    };
    if (op == 'edit' || op == 'create') {
      // Commands use start_ms/end_ms for both forms; rows must never
      // mix instant and civil-date keys, even when editing across forms.
      final allDay = action['all_day'] == true;
      next['all_day'] = allDay;
      next['title'] = action['title'];
      next['description'] = action['description'];
      for (final key in ['start', 'end']) {
        next.remove(allDay ? '${key}_ms' : '${key}_date_ms');
        next[allDay ? '${key}_date_ms' : '${key}_ms'] = action['${key}_ms'];
      }
    }
  }

  Iterable<Snapshot> answers(Command command, int seq) sync* {
    final args = command.args['action'];
    final action = args is _Json ? args : const <String, Object?>{};
    final paired = const {
      'library',
      'catalog',
      'calendar',
    }.contains(command.op);
    final request = paired ? const Command.snapshot() : command;
    final base = _chat.handleLine(request.encode(seq));
    switch ((command.op, action)) {
      case ('catalog', {'op': 'browse', 'chat': final String chat}):
        _catalog = chat;
      case (
        'catalog',
        {
          'op': 'publish' || 'unlist',
          'id': final String id,
          'chat': final String chat,
        },
      ):
        if (!acceptWrites) {
          yield _view(base, error: catalogRefusal);
          return;
        }
        _catalog = chat;
        _edition++;
        final index = _rows.indexWhere(
          (r) => r['owner'] == local && r['id'] == id,
        );
        if (index >= 0) _rows.removeAt(index);
        if (action['op'] == 'publish') {
          _rows.insert(index < 0 ? 0 : index, {
            ...listing(chat: chat, owner: local, id: id),
            for (final key in [
              'title',
              'edition',
              'episode',
              'category',
              'offer_id',
            ])
              key: action[key],
          });
        }
      case (
        'calendar',
        {
          'op': final String op,
          'chat': final String chat,
          'id': final String id,
        },
      ):
        if (!acceptWrites) {
          yield _view(base, error: calendarRefusal);
          return;
        }
        _saveEvent(action, op, chat, id);
      case (
        'library',
        {'op': 'choose', 'path': folder} ||
            {'op': 'refresh' || 'enter' || 'up' || 'page'},
      ):
        yield _view(base, busy: 'scanning');
        _open = true;
        if (action case {'op': 'page', 'offset': final int offset}) {
          _offset = offset;
          if (action case {'limit': final int limit}) _limit = limit;
        } else {
          _offset = 0;
          _revision++;
          if (action['op'] != 'refresh') _child = action['op'] == 'enter';
        }
        yield push();
        return;
      case (
        'library',
        {'op': 'review', 'chat': final String chat, 'name': final String name},
      ):
        yield _view(base, busy: 'measuring');
        _review = (chat: chat, name: name, id: 'review-$seq');
        yield push();
        return;
      case ('library', {'op': 'cancel'}):
        _review = null;
      case ('library', {'op': 'close'}):
        _open = false;
        _review = null;
      case ('library', {'op': 'confirm', 'id': final String id}):
        final review = _review;
        if (review == null || review.id != id) {
          throw StateError('No such review');
        }
        if (!acceptWrites) {
          if (libraryRefusal != 'file_busy') _review = null;
          yield _view(
            base,
            error: libraryRefusal,
            fields: {'file_error': libraryRefusal},
          );
          return;
        }
        _review = null;
        _pending = {
          'op': 'offer',
          'chat': review.chat,
          'id': 'offer-$seq',
          'seq': seq,
          'filename': review.name,
        };
      default:
        if (paired) throw StateError('Unexpected ${command.toJson(seq)}');
    }
    yield _view(base);
  }
}
