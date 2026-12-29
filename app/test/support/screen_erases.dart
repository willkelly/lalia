import 'package:flutter_test/flutter_test.dart';

import 'profiles.dart' show storeSql;
import 'screen_devices.dart';
import 'screen_model.dart';

/// Only an edit made while apart, on a line erased on the other device,
/// can need a further withdrawal. If both erased it, each already named its
/// own edits. Learn the names while the editing device still has the line.
class Erases {
  final _apart = <(Device, Deed, String), int>{};
  final _late = <String, List<_Late>>{};

  void edited(Device d, Deed line) {
    final key = (d, line, d.row(line).eventId!);
    _apart[key] = (_apart[key] ?? 0) + 1;
  }

  void beforeLink() {
    for (final MapEntry(key: (d, line, post), value: count) in _apart.entries) {
      if (d.held.text(line) == null ||
          d.world.across(d).held.text(line) != null) {
        continue;
      }
      final chat = d.world.idOf(line.chat);
      final device = d.core.inner.opened.deviceIdHex;
      // These are the last N edits this device sent for that very post.
      final edits = <String>{
        for (var i = 0; i < count; i++)
          _hex(d, 32, '''
            SELECT hex(s.event) AS h FROM sent s
            JOIN entries e ON e.nr=s.nr AND e.event=s.event
            JOIN item_bytes k ON k.key_no=e.item
            WHERE s.operation='edit' AND s.device=X'$device' AND s.chat=X'$chat'
              AND e.chat=(SELECT short FROM names WHERE id=s.chat)
              AND e.mark=0 AND k.key=X'$post'
            ORDER BY s.nr DESC LIMIT 1 OFFSET $i'''),
      };
      expect(edits, hasLength(count));
      (_late[line.chat] ??= []).add(_Late(post, device, edits));
    }
    _apart.clear();
  }

  int leftovers(Device d, String chat) {
    var count = 0;
    for (final line in _late[chat] ?? const <_Late>[]) {
      count += line.check(d, d.world.idOf(chat));
    }
    return count;
  }
}

class _Late {
  _Late(this.post, this.device, this.edits);
  final String post, device;
  final Set<String> edits;
  Set<String>? _records;

  int check(Device d, String chat) {
    final rows =
        '''
      FROM entries e JOIN item_bytes k ON k.key_no=e.item
      JOIN sync_records r ON r.record_no=e.record
      JOIN names n ON n.short=r.signer
      WHERE e.chat=(SELECT short FROM names WHERE id=X'$chat')
        AND e.mark=0 AND k.key=X'$post' AND r.has_erase=1
        AND instr(r.raw,X'${post.substring(64)}')=0''';
    final count = storeSql(d.dir, 'SELECT count(*) $rows');
    final named = <(Device, String)>{}, records = <String>{};
    final signers = [d, d.world.across(d)];
    for (var i = 0; i < count; i++) {
      final id = _hex(
        d,
        64,
        'SELECT hex(r.id) AS h $rows ORDER BY r.id LIMIT 1 OFFSET $i',
      );
      bool has(String condition) =>
          storeSql(
            d.dir,
            "SELECT count(*) $rows AND r.id=X'$id' AND $condition",
          ) ==
          1;
      final signer = signers.singleWhere(
        (s) => has("n.id=X'${s.core.inner.opened.deviceIdHex}'"),
      );
      final batch = [
        for (final edit in edits)
          if (has("instr(r.raw,X'$edit')>0")) edit,
      ]..sort();
      expect(batch, isNotEmpty, reason: 'a needless withdrawal of $post');
      // Key 12: one device and its sorted 16-byte event IDs. Check the
      // whole map, so a batch cannot slip in an unrelated or older name.
      final bytes = 16 * batch.length;
      final size = bytes == 16
          ? '50'
          : bytes <= 255
          ? '58${bytes.toRadixString(16)}'
          : '59${bytes.toRadixString(16).padLeft(4, '0')}';
      expect(
        has("instr(r.raw,X'0ca15820$device$size${batch.join()}')>0"),
        isTrue,
      );
      for (final edit in batch) {
        expect(
          named.add((signer, edit)),
          isTrue,
          reason: 'twice by one signer',
        );
      }
      records.add(id);
    }
    expect(
      {for (final (_, edit) in named) edit},
      edits,
      reason: 'missing withdrawal of an offline edit of $post',
    );
    expect(
      records,
      _records ??= records,
      reason: 'both devices keep the same withdrawals',
    );
    return count;
  }
}

/// storeSql returns one integer. Read eight hex digits at a time; reserve
/// zero for a missing row.
String _hex(Device d, int digits, String query) {
  final result = StringBuffer();
  for (var i = 1; i <= digits; i += 8) {
    final parts = [
      for (var j = 0; j < 8; j++)
        "((instr('0123456789ABCDEF',substr(h,${i + j},1))-1)<<${4 * (7 - j)})",
    ];
    final n = storeSql(
      d.dir,
      "SELECT 1+${parts.join('+')} FROM ($query) WHERE length(h)=$digits",
    );
    expect(n, isPositive, reason: query);
    result.write((n - 1).toRadixString(16).padLeft(8, '0'));
  }
  return result.toString();
}
