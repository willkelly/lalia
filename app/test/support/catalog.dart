import 'package:lalia/core/protocol.dart';

const CatalogMetadata book = (
  title: 'AC/DC',
  edition: 'Live',
  episode: null,
  category: 'Music',
  offerId: null,
);

Map<String, Object?> listing({
  String chat = '#dev',
  String owner = 'a',
  String id = 'title',
  bool mine = true,
  String? offer,
  List<String> controls = const ['publish', 'unlist'],
}) => {
  'chat': chat,
  'id': id,
  'owner': owner,
  'mine': mine,
  'controls': controls,
  'listed_only': true,
  ...book.toJson(),
  'offer_id': offer,
  'future': 'never send',
};

Map<String, Object?> page({
  String chat = '#dev',
  String revision = 'first',
  int offset = 0,
  int limit = 25,
  int? total,
  List<Map<String, Object?>> rows = const [],
  int? handoffTotal,
  List<String> failures = const [],
}) => {
  'chat': chat,
  'revision': revision,
  'offset': offset,
  'limit': limit,
  'total': total ?? rows.length,
  'rows': rows,
  if (handoffTotal != null) ...{
    'handoff_total': handoffTotal,
    'handoff_errors': [
      for (final id in failures)
        {
          'id': id,
          'failure': {'reason': 'deferred', 'generation': 4},
        },
    ],
  },
};

Snapshot snapshot(
  int rev,
  Map<String, Object?>? catalog, {
  int? seq,
  String? error,
  String remote = 'b',
  List<FileRow> files = const [],
}) => Snapshot.fromJson({
  'rev': rev,
  'seq': seq,
  'error': error,
  'online': false,
  'local_endpoint': 'a',
  'remote_endpoint': remote,
  'chats': [
    for (final id in ['#dev', '#other'])
      {'id': id, 'name': id, 'kind': 'channel'},
  ],
  'rows': [],
  'files': [for (final f in files) f.toJson()],
  'catalog': ?catalog,
});

FileRow offer({
  String sender = 'a',
  String chat = '#dev',
  String id = 'offer',
  String access = 'open',
}) => FileRow(
  chat: chat,
  sender: sender,
  recipient: sender == 'a' ? 'b' : 'a',
  id: id,
  filename: '$sender.zip',
  outgoing: sender == 'a',
  blob: const Blob(id: 'blob', size: 42),
  access: access,
  download: 'offered',
  bytes: 0,
  retryable: false,
  senderOnline: true,
  sourceStatus: 'allowed',
  retention: 'unrequested',
  recorder: 'b',
  canApprove: false,
  controls: sender == 'b' && access == 'open' ? const ['download'] : const [],
  recorderOnline: true,
);
