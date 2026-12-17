import 'dart:io';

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
