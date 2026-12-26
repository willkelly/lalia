import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart';
import 'package:lalia/core/frb/api.dart' show FileStateDto;
import 'package:lalia/core/frb/api/folders.dart';

import 'support/hegel.dart';
import 'support/player.dart' show Staged;
import 'support/profiles.dart' show tryFolderView;
import 'support/staged_folders.dart';

class _Folders extends Staged with StagedFolders {}

const _names = [
  'Boats 2.mkv',
  'boats 10.MKV',
  'boats 010.mkv',
  'Élan.mp3',
  'élan.mp3',
  'Elan.mp3',
  '日本語.pdf',
  'STRASSE.txt',
  'note',
  'a.b.jpg',
];
const _places = ['', 'Boats', 'Boats/10', 'Boats/9', 'boats', 'Ä 1/日本'];
const _words = [
  'boats',
  'OAT',
  '10',
  'élan',
  'É',
  'e',
  '本語',
  'mkv',
  'films',
  'ada',
  'boats/10',
  'zz',
];

/// One file in a list: its size, content and date go together.
typedef _Listed = ({int size, String? content, int? date, bool newer});

/// The stand-in must answer as the core does, or the screens are tried against
/// something that does not exist. Both hear of the same folders here: the
/// core gets two lists, and the stand-in what differs between them.
void main() {
  property('the core and its stand-in answer alike', testCases: 1500, (
    tc,
  ) async {
    bool chance(int n) => tc.draw(integers(min: 1, max: n)) == 1;
    T of<T>(List<T> all) => tc.draw(sampled(all));
    final lines = <String>[];
    final core = _Folders();
    String bit(bool value) => value ? '1' : '0';

    Map<String, _Listed> list() => {
      for (var n = tc.draw(integers(min: 0, max: 7)); n > 0; n--)
        [of(_places), of(_names)].where((part) => part.isNotEmpty).join('/'): (
          size: of([0, 9, 1000]),
          content: chance(4) ? null : of(['one', 'two']),
          date: chance(4) ? null : of([-5, 1000, 2000]),
          newer: chance(8),
        ),
    };
    void tell(String what, Map<String, _Listed> files) {
      for (final MapEntry(key: path, value: file) in files.entries) {
        lines.add(
          [
            what,
            path,
            file.size,
            file.content ?? '-',
            file.date ?? '-',
            bit(file.newer),
          ].join('\t'),
        );
      }
    }

    for (var n = tc.draw(integers(min: 0, max: 3)); n > 0; n--) {
      final share = 'share$n';
      final own = chance(4);
      final state = of(FolderListDto.values);
      final has = state == FolderListDto.here || state == FolderListDto.older;
      final first = has && !own && chance(3);
      final person = of(['Ada', 'Bo']), name = of(['Films', 'Élan 2']);
      lines.add(
        [
          'share',
          share,
          person,
          name,
          bit(own),
          state.name,
          bit(first || !has),
        ].join('\t'),
      );
      final now = has ? list() : <String, _Listed>{};
      // Mostly the same files, so that something can be equal.
      final seen = !has || first || own
          ? now
          : {
              for (final MapEntry(:key, :value) in now.entries)
                if (!chance(4))
                  key: chance(3)
                      ? (
                          size: value.size,
                          content: of([null, 'one', 'two']),
                          date: value.date,
                          newer: value.newer,
                        )
                      : value,
              for (final MapEntry(:key, :value) in list().entries)
                if (!now.containsKey(key)) key: value,
            };
      // Of a file that is gone the core shows what is here, and not what the
      // list said, so both are the same if there is a copy.
      const copy = (size: 5, content: 'one', date: null, newer: false);
      final copies = {
        for (final path in seen.keys)
          if (!now.containsKey(path) && chance(2)) path,
        // Files that no list names any more.
        if (has && !own && !first)
          for (final path in list().keys)
            if (!now.containsKey(path) && !seen.containsKey(path)) path,
      };
      seen.updateAll((path, file) => copies.contains(path) ? copy : file);
      tell('seen', seen);
      tell('now', now);
      final files = [
        for (final path in {
          ...seen.keys,
          ...now.keys,
          ...copies,
        }.toList()..sort())
          if ((now[path] ?? seen[path] ?? copy, seen[path]) case (
            final file,
            final before,
          ))
            StagedFile(
              path,
              size: file.size,
              unlisted: !now.containsKey(path) && before == null,
              ready: file.content != null,
              date: file.date == null
                  ? null
                  : DateTime.fromMillisecondsSinceEpoch(file.date!),
              newer: file.newer,
              change: switch ((before, now[path])) {
                (_, null) => FileChangeDto.gone,
                (null, _) => FileChangeDto.added,
                (_Listed(content: final a?), _Listed(content: final b?))
                    when a != b =>
                  FileChangeDto.changed,
                _ => null,
              },
            ),
      ];
      for (final file in own ? const <StagedFile>[] : files) {
        final listed = now[file.path];
        if (listed == null ? !copies.contains(file.path) : !chance(3)) continue;
        final content = listed == null ? 'one' : of(['one', 'two']);
        final saved = tc.draw(booleans());
        lines.add(
          ['use', share, file.path, file.size, content, bit(saved)].join('\t'),
        );
        if (saved && listed?.content != null && listed!.content != content) {
          file.olderHere = true;
        } else {
          file.use = saved ? FileStateDto.here : FileStateDto.waiting;
        }
      }
      core.shares.add(
        StagedFolder(
          share,
          name: name,
          person: person,
          list: state,
          first: first,
          files: files,
          own: own
              ? OwnFolderDto(
                  place: '/',
                  lookedMs: 0,
                  look: LookDto.quiet,
                  found: BigInt.zero,
                  unread: BigInt.zero,
                  written: const [],
                  silent: false,
                )
              : null,
        ),
      );
    }

    final place = of(FolderPlaceDto.values);
    final share = chance(2)
        ? of([...core.shares.map((folder) => folder.share), 'nowhere'])
        : null;
    final question = FolderQuestionDto(
      place: place,
      share: share,
      // The app names a folder inside only where it shows one share.
      path: share != null && place != FolderPlaceDto.whatsNew && chance(2)
          ? of(_places)
          : '',
      words: [
        if (chance(2)) of(_words),
        if (chance(4)) of(_words).toUpperCase(),
      ].join(' '),
      kind: chance(3) ? of(FileKindDto.values) : null,
      notHere: chance(3),
      order: of(FolderOrderDto.values),
      descending: tc.draw(booleans()),
    );
    final limit = of([0, 2, 500]);
    lines.add(
      [
        'ask',
        question.place.name,
        question.share ?? '-',
        question.path,
        question.kind?.name ?? '-',
        bit(question.notHere),
        question.order.name,
        bit(question.descending),
        limit,
        question.words,
      ].join('\t'),
    );
    expect(
      _said(core.answerTo(question, limit), await core.pickFiles(question)),
      tryFolderView(lines.join('\n')).split('\n'),
      reason: lines.join('\n'),
    );
  });
}

/// As `view_trial.rs` writes it.
List<String> _said(FolderAnswerDto answer, List<FolderPickDto> picks) => [
  'answer gone:${answer.gone} files:${answer.files} bytes:${answer.bytes} '
      'canGet:${answer.canGet}',
  for (final KindCountDto(:kind, :files) in answer.kinds)
    'kind ${kind.name} $files',
  for (final f in answer.folders)
    'folder ${f.share}/${f.path} files:${f.files} bytes:${f.bytes} '
        'date:${f.dateMs ?? '-'} here:${f.here} new:${f.newFiles} '
        'canGet:${f.canGet} first:${f.first}',
  for (final row in answer.rows)
    'row ${row.share}/${row.path} size:${row.size} ready:${row.hashHex != null} '
        'date:${row.dateMs ?? '-'} newer:${row.newer} '
        'change:${row.change?.name ?? '-'} own:${row.own} '
        'olderHere:${row.olderHere} use:${row.file?.state.name ?? '-'}',
  for (final MissingListDto(:share, :list) in answer.missing)
    'missing $share ${list.name}',
  for (final ListSeenDto(:share) in answer.lists) 'list $share',
  for (final FolderPickDto(:share, :path) in picks) 'pick $share/$path',
];
