import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/trust_roots_io.dart';
import 'package:lalia/core/windows_roots.dart';

void main() {
  test('Windows adds exactly the reviewed Mozilla roots', () {
    String fingerprint(String pem) {
      final lines = const LineSplitter().convert(pem);
      expect(lines.first, '-----BEGIN CERTIFICATE-----');
      expect(lines.last, '-----END CERTIFICATE-----');
      final der = base64Decode(lines.sublist(1, lines.length - 1).join());
      return sha256.convert(der).toString();
    }

    expect(windowsRoots.map(fingerprint), [
      // GTS Root R1, R3, R4
      'd947432abde7b7fa90fc2e6b59101b1280e0e1c7e4e40fa3c6887fff57a7f4cf',
      '34d8a73ee208d9bcdb0d956520934b4e40e69482596e8b6f73c8426b010a6f48',
      '349dfa4058c5e263123b398ae795573c4e1313c83fe68f93556cd5e8031b3c7d',
      // ISRG Root X1, X2
      '96bcec06264976f37460779acf28c5a7cfe8a3c0aae11a8ffcee05c0bddf08c6',
      '69729b8e15a86efc177a57afb7171dfc64add28c2fca8cf1507e34453ccb1470',
      // SSL.com TLS ECC and RSA Root CA 2022
      'c32ffd9f46f936d16c3673990959434b9ad60aafbb9e7cf33654f144cc1ba143',
      '8faf7d2e2cb4709bb8e0b33666bf75a5dd45b5de480f8ea8d4bfe6bebc17f2ed',
    ]);
    final client = windowsHttpClient();
    client?.close();
    expect(client != null, Platform.isWindows);
  });

  test('HTTPS rejects the chain without a trusted issuer', () async {
    await expectLater(
      _get(SecurityContext(), chain: _leaf + _cross),
      throwsA(isA<HandshakeException>()),
    );
  });

  test('HTTPS uses the added root even after a duplicate', () async {
    final context = SecurityContext()
      ..addRoots(windowsRoots)
      ..addRoots([windowsRoots.first, _root]);
    expect(await _get(context), 'ok');
  });

  test('HTTPS prefers the trusted root to its cross-signed copy', () async {
    final context = SecurityContext()..addRoots([_root]);
    expect(await _get(context, chain: _leaf + _cross), 'ok');
  });
}

Future<String> _get(SecurityContext context, {String chain = _leaf}) async {
  final server = await HttpServer.bindSecure(
    InternetAddress.loopbackIPv4,
    0,
    SecurityContext()
      ..useCertificateChainBytes(chain.codeUnits)
      ..usePrivateKeyBytes(_key.codeUnits),
  );
  addTearDown(() => server.close(force: true));
  server.listen((request) {
    request.response
      ..write('ok')
      ..close();
  });
  final client = HttpClient(context: context)..findProxy = (_) => 'DIRECT';
  addTearDown(() => client.close(force: true));
  final uri = Uri.parse('https://127.0.0.1:${server.port}/');
  final request = await client.getUrl(uri);
  return utf8.decoder.bind(await request.close()).join();
}

// Synthetic loopback fixtures. The CA has a self-signed certificate and a
// second one signed by an unknown issuer. Only the server key is kept.
const _root = '''
-----BEGIN CERTIFICATE-----
MIIBhzCCAS2gAwIBAgIUFy63D3pbI7fcwAW6z+vIEZK0fzwwCgYIKoZIzj0EAwIw
GDEWMBQGA1UEAwwNTGFsaWEgdGVzdCBDQTAgFw0yMDAxMDEwMDAwMDBaGA8yMTIw
MDEwMTAwMDAwMFowGDEWMBQGA1UEAwwNTGFsaWEgdGVzdCBDQTBZMBMGByqGSM49
AgEGCCqGSM49AwEHA0IABMfszbPvFztUqRLwUK+jxmssRjSihAuJDHprIzfzyI/5
ZN5U7iwOQthiK2XD2JCuX3o1DAKgqg5OfoibUjsJHdKjUzBRMA8GA1UdEwEB/wQF
MAMBAf8wHQYDVR0OBBYEFHDul0YJZ2BqhXtT9L16Od6yDE0kMB8GA1UdIwQYMBaA
FHDul0YJZ2BqhXtT9L16Od6yDE0kMAoGCCqGSM49BAMCA0gAMEUCIHDs51WbngF7
m61yUO3mXRgr03KzGYhnfcZak4s+dbJsAiEAriuQ0SU5wJ/VoaZkwWEIPSYEw4ZQ
8aeQ4+0CNwaYl7A=
-----END CERTIFICATE-----
''';
const _cross = '''
-----BEGIN CERTIFICATE-----
MIIBjTCCATKgAwIBAgIUKxUCKVPcIdUtQ7b1k9x+AS/pitowCgYIKoZIzj0EAwIw
HTEbMBkGA1UEAwwSTGFsaWEgdGVzdCB1bmtub3duMCAXDTIwMDEwMTAwMDAwMFoY
DzIxMjAwMTAxMDAwMDAwWjAYMRYwFAYDVQQDDA1MYWxpYSB0ZXN0IENBMFkwEwYH
KoZIzj0CAQYIKoZIzj0DAQcDQgAEx+zNs+8XO1SpEvBQr6PGayxGNKKEC4kMemsj
N/PIj/lk3lTuLA5C2GIrZcPYkK5fejUMAqCqDk5+iJtSOwkd0qNTMFEwDwYDVR0T
AQH/BAUwAwEB/zAdBgNVHQ4EFgQUcO6XRglnYGqFe1P0vXo53rIMTSQwHwYDVR0j
BBgwFoAUlGQvZC6eCyry2wq/j1y4wB9ZWNEwCgYIKoZIzj0EAwIDSQAwRgIhAL/m
d1HCMFH4B7UdtkzlQFKfegf1n4wSW0Osv59UeVNsAiEA1IP73hceIxxmziUzIEhg
HC0kanfBMKhE3d7yrdqVezg=
-----END CERTIFICATE-----
''';
const _leaf = '''
-----BEGIN CERTIFICATE-----
MIIBrjCCAVSgAwIBAgIUQjzgrY2tmWfQacqlArU1nzjKcKowCgYIKoZIzj0EAwIw
GDEWMBQGA1UEAwwNTGFsaWEgdGVzdCBDQTAgFw0yMDAxMDEwMDAwMDBaGA8yMTIw
MDEwMTAwMDAwMFowHDEaMBgGA1UEAwwRTGFsaWEgdGVzdCBzZXJ2ZXIwWTATBgcq
hkjOPQIBBggqhkjOPQMBBwNCAATIYNpVtjTAmBB2Lw/O6AAajiRgK3vE46IjImx4
hLonv4xZtaSXhKDtbpFGTyxyXbq6DeNxTCjgAaxg1yqnyGW9o3YwdDAMBgNVHRMB
Af8EAjAAMB0GA1UdDgQWBBRjnWPrz0AOQzqkal9se1zWEA+fKzAfBgNVHSMEGDAW
gBRw7pdGCWdgaoV7U/S9ejnesgxNJDAPBgNVHREECDAGhwR/AAABMBMGA1UdJQQM
MAoGCCsGAQUFBwMBMAoGCCqGSM49BAMCA0gAMEUCIQCbTbrxHzXqdJ0UOgK26/Gs
IKV80lChpIHdyogqQdElBQIgb1+mQAfsxMQ9S//FEkGliXUe2pFzQ+55WLJ1+EZz
v1o=
-----END CERTIFICATE-----
''';
const _key = '''
-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg/CuV+4AUYe1bL/r5
fUHWwXsYWcp6OoQtde5EeK1vJ+mhRANCAATIYNpVtjTAmBB2Lw/O6AAajiRgK3vE
46IjImx4hLonv4xZtaSXhKDtbpFGTyxyXbq6DeNxTCjgAaxg1yqnyGW9
-----END PRIVATE KEY-----
''';
