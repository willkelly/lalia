import 'dart:io';

import 'windows_roots.dart';

// Windows can fetch roots on demand. Dart enumerates the local stores
// instead, so a new machine may lack the root for a Cloudflare chain.
// Supplement those stores only on Windows, keeping normal TLS verification.
// Share the context but give each caller its own client to close.
final _windowsContext = SecurityContext(withTrustedRoots: true)
  ..addRoots(windowsRoots);

HttpClient? windowsHttpClient() =>
    Platform.isWindows ? HttpClient(context: _windowsContext) : null;

extension AdditionalRoots on SecurityContext {
  void addRoots(Iterable<String> roots) {
    // A duplicate can stop Dart's PEM reader before the next certificate.
    for (final pem in roots) {
      try {
        setTrustedCertificatesBytes(pem.codeUnits);
      } on TlsException catch (error) {
        if (!error.toString().contains('CERT_ALREADY_IN_HASH_TABLE')) rethrow;
      }
    }
  }
}

// Dart's Linux trust store doesn't follow the host's OpenSSL settings.
// An explicit file takes precedence over directories. Neither should be
// supplemented with Dart's default roots.
Future<SecurityContext?> linuxTrustRoots() async {
  if (!Platform.isLinux) return null;
  final path = Platform.environment['SSL_CERT_FILE'];
  if (path != null) {
    final roots = await File(path).readAsBytes();
    return SecurityContext()..setTrustedCertificatesBytes(roots);
  }
  final dirs = Platform.environment['SSL_CERT_DIR'];
  if (dirs == null) return null;
  final context = SecurityContext();
  var loaded = false;
  for (final path in dirs.split(':')) {
    if (path.isEmpty || !await Directory(path).exists()) continue;
    await for (final entry in Directory(path).list()) {
      if (entry is! File) continue;
      final bytes = await entry.readAsBytes();
      try {
        context.setTrustedCertificatesBytes(bytes);
        loaded = true;
      } on TlsException {
        // CA directories can also contain READMEs and other formats.
        continue;
      }
    }
  }
  if (!loaded) throw const TlsException('No usable CA certificates');
  return context;
}
