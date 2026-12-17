import 'dart:io';

import 'package:http/io_client.dart';

import 'trust_roots_io.dart';

/// A preview is shared with another person. Never publish a title from a
/// loopback, private, link-local or other non-public destination. Check the
/// actual address we connect to, including on every redirect.
bool publicAddress(InternetAddress address) {
  final bytes = address.rawAddress;
  final a = bytes[0];
  final b = bytes[1];
  if (bytes.length == 16) {
    // Global unicast, excluding transition and documentation ranges.
    return a >= 0x20 &&
        a <= 0x3f &&
        !(a == 0x20 &&
            (b == 2 ||
                (b == 1 &&
                    (bytes[2] < 2 || (bytes[2] == 0x0d && bytes[3] == 0xb8)))));
  }
  return a != 0 &&
      a != 10 &&
      a != 127 &&
      a < 224 &&
      !(a == 100 && b >= 64 && b <= 127) &&
      !(a == 169 && b == 254) &&
      !(a == 172 && b >= 16 && b <= 31) &&
      !(a == 192 && (b == 0 || b == 168 || b == 88)) &&
      !(a == 198 && (b == 18 || b == 19 || b == 51)) &&
      !(a == 203 && b == 0 && bytes[2] == 113);
}

IOClient previewClient() {
  final client = HttpClient();
  SecurityContext? context;
  client.findProxy = (uri) {
    if (HttpClient.findProxyFromEnvironment(uri) != 'DIRECT') {
      throw const SocketException('Cannot verify a proxied destination');
    }
    return 'DIRECT';
  };
  client.connectionFactory = (uri, _, _) async {
    final addresses = await InternetAddress.lookup(uri.host);
    final address = addresses.where(publicAddress).firstOrNull;
    if (address == null) {
      throw const SocketException('Not a public address');
    }
    if (uri.isScheme('http')) return Socket.startConnect(address, uri.port);
    // A custom connection factory owns TLS too. Use the original hostname
    // for SNI and certificate verification, not the pinned IP address.
    context ??= await linuxTrustRoots();
    final task = await Socket.startConnect(address, uri.port);
    return ConnectionTask.fromSocket(
      task.socket.then(
        (socket) =>
            SecureSocket.secure(socket, host: uri.host, context: context),
      ),
      task.cancel,
    );
  };
  return IOClient(client);
}
