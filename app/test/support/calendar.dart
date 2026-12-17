import 'package:lalia/core/protocol.dart';

const event = <String, Object?>{
  'chat': '#dev',
  'organizer': 'a',
  'mine': true,
  'controls': ['edit', 'cancel'],
  'id': 'meet:α',
  'title': 'Planning',
  'description': 'Bring notes',
  'start_ms': 1800000000001,
  'end_ms': 1800001800002,
  'revision': 1,
  'cancelled': false,
  'rsvp': 'going',
};

final invitation = <String, Object?>{
  ...event,
  'organizer': 'b',
  'mine': false,
  'controls': ['rsvp'],
  'title': 'Dinner',
  'rsvp': null,
};

Snapshot calendar(
  int rev,
  List<Map<String, Object?>>? rows, {
  int? seq,
  String? error,
  String? storage,
  String remote = 'b',
}) => Snapshot.fromJson({
  'chats': [
    for (final chat in ['#dev', '#work'])
      {'id': chat, 'name': chat, 'kind': 'channel'},
  ],
  'rows': [],
  'local_endpoint': 'a',
  'remote_endpoint': remote,
  'rev': rev,
  'seq': seq,
  'error': error,
  'error_kind': ?error,
  'online': false,
  'simulated': false,
  if (rows != null || storage != null) 'calendar': rows,
  'calendar_error': ?storage,
});
