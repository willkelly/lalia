// Problems the core reports.

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/open_io.dart' show FailedCore;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/until.dart';

void main() {
  test('half a surrogate pair is replaced, not sent', () {
    expect(wellFormed('plain 🎉 text'), 'plain 🎉 text');
    expect(wellFormed('\ud83dhi'), '�hi');
    expect(wellFormed('hi\ude00'), 'hi�');
    expect(wellFormed('a\ud83d😀b'), 'a�😀b');
    expect(wellFormed(''), '');
  });

  test('a core that cannot start is reported, and nothing is sent', () async {
    final store = Store(FailedCore('no core here'), clientId: 'c');
    await until(store, (s) => s.coreStopped != null);
    expect(store.state.coreStopped, 'no core here');
    store.dispatch(const Submit('#dev'));
    expect(store.state.pending, isEmpty);
    store.dispose();
  });
}
