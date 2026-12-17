import 'protocol.dart';

// Browser fetch cannot verify the destination IP, even with CORS. The
// simulator can display supplied cards but must not publish private pages.
const Future<LinkPreview?> Function(String)? loadPreview = null;
