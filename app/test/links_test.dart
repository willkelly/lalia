import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart' hide text;
import 'package:lalia/core/links.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/commands.dart';
import 'support/hegel.dart';

void main() {
  const url = 'http://example.org/read?one=2&two=3#part';
  test('visible links match the shared whole-token examples', () {
    final file = File('../doc/vectors/links.json');
    final Object? vectors = jsonDecode(file.readAsStringSync());
    if (vectors is! List<Object?> || vectors.isEmpty) {
      fail('expected link examples in ${file.path}');
    }
    for (final example in vectors) {
      if (example case {
        'text': final String text,
        'tokens': final List<Object?> tokens,
      }) {
        expect(
          messageLinks(text).map((link) => link.text),
          tokens,
          reason: text,
        );
      } else {
        fail('not a link example: $example');
      }
    }
  });

  test('local addresses are clickable', () {
    for (final ip in [
      '127.0.0.1',
      '192.168.2.1',
      '10.1.2.3',
      '172.16.3.4',
      '169.254.1.1',
      '::1',
      '::ffff:127.0.0.1',
      'fd00::1',
      'fe80::1',
    ]) {
      final address = InternetAddress(ip);
      expect(
        webAddress(
          Uri.http(
            address.type == InternetAddressType.IPv6 ? '[$ip]' : ip,
          ).toString(),
        ),
        isNotNull,
      );
    }
  });

  property('only a valid visible web link requests a launch', (tc) {
    final scheme = tc.draw(
      sampled(['http', 'HTTPS', 'file', 'javascript', 'ftp', 'data']),
    );
    final s = UiState(clientId: 'x')
      ..drawerOpen = tc.draw(booleans())
      ..dialog = tc.draw(booleans()) ? const OverviewDialog() : null;
    final target = '$scheme://example.org/t_(a)?a=1&b=2#c';
    final result = step(s, OpenLink(target));
    final allowed =
        ['http', 'HTTPS'].contains(scheme) && s.dialog == null && !s.drawerOpen;
    expect(result.effects.whereType<LaunchLink>().map((e) => e.uri), [
      if (allowed) Uri.parse(target),
    ]);
    expect(result.state.toJson(), s.toJson());
  });

  testWidgets('chat links and previews expose enabled actions', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    say(store, '#general', 'received', url);
    store.dispatch(
      Inject(
        previewOf(
          '#general',
          'received',
          const LinkPreview(url, 'Page title', ''),
        ),
      ),
    );
    await tester.pumpAndSettle();
    for (final label in [url, 'Page title']) {
      expect(
        tester.getSemantics(find.text(label)),
        isSemantics(isLink: true, isEnabled: true, hasTapAction: true),
        reason: label,
      );
    }
    handle.dispose();
  });

  testWidgets('preview URLs must match a whole link, not just a prefix', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    say(store, '#general', 'other', 'http://example.org.evil.example/');
    store.dispatch(
      Inject(
        previewOf(
          '#general',
          'other',
          const LinkPreview('http://example.org', 'Misleading', ''),
        ),
      ),
    );
    await tester.pump();
    expect(find.text('Misleading'), findsNothing);
    expect(find.text('http://example.org.evil.example/'), findsOneWidget);
  });
}
