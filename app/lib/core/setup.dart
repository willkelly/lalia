/// A private, single-reader prefix of the peer's JSON Lines stream.
/// No invitation goes through Command.toString or the chat broadcast.
library;

import 'dart:convert';

typedef Fields = Map<String, Object?>;

abstract interface class SetupConnection {
  Stream<Fields> get replies;
  void send(Fields request);
  void enterChat();

  /// Close the private stream and release the profile before reopening it.
  Future<void> stop();
}

abstract interface class SetupCapable {
  SetupConnection? get setup;
}

bool isEndpoint(String text) => RegExp(r'^[0-9a-f]{64}$').hasMatch(text);

/// Classify numeric routes without DNS, including IPv4-mapped IPv6 addresses.
String? routeScope(String route) {
  final match = RegExp(
    r'^(?:([0-9.]+)|\[([0-9a-fA-F:.]+)(?:%[0-9]+)?\]):([0-9]{1,5})$',
  ).firstMatch(route);
  if (match == null) return null;
  final port = int.parse(match[3]!);
  if (port == 0 || port > 65535) return null;
  List<int> ip;
  try {
    ip = match[1] != null
        ? Uri.parseIPv4Address(match[1]!)
        : Uri.parseIPv6Address(match[2]!);
  } on FormatException {
    return null;
  }
  if (ip.length == 16) {
    if (ip.take(15).every((v) => v == 0)) {
      if (ip.last == 0) return null;
      if (ip.last == 1) return 'Loopback · this computer only';
    }
    if (ip[0] == 0xff) return null;
    if (ip[0] & 0xfe == 0xfc) return 'Private network';
    if (ip[0] == 0xfe && ip[1] & 0xc0 == 0x80) return 'Link-local · same LAN';
    if (!(ip.take(10).every((v) => v == 0) && ip[10] == 255 && ip[11] == 255)) {
      return 'Direct IPv6';
    }
    ip = ip.sublist(12);
  }
  final a = ip[0], b = ip[1];
  if (a == 0 || a >= 224) return null;
  if (a == 127) return 'Loopback · this computer only';
  if (a == 169 && b == 254) return 'Link-local · same LAN';
  if (a == 10 || a == 172 && b >= 16 && b <= 31 || a == 192 && b == 168) {
    return 'Private network · LAN';
  }
  if (a == 100 && b >= 64 && b <= 127) return 'Shared carrier network';
  return 'Direct IPv4';
}

bool isHttpsOrigin(String value) => _https(value, origin: true);

bool isRelayUrl(String value) =>
    _https(value) &&
    (value.length < 32768 || value.endsWith('/')) &&
    !value.substring('https://'.length).startsWith('/') &&
    !value.contains('@');

bool _https(String value, {bool origin = false}) {
  if (value.length > 32768 ||
      !RegExp(r'^https://[!-~]+$').hasMatch(value) ||
      value.contains(r'\')) {
    return false;
  }
  final uri = Uri.tryParse(value);
  return uri != null &&
      uri.host.isNotEmpty &&
      uri.userInfo.isEmpty &&
      !uri.authority.contains('@') &&
      uri.port > 0 &&
      uri.port <= 65535 &&
      !uri.hasQuery &&
      !uri.hasFragment &&
      (!origin || uri.origin == value);
}

final deviceManagementPage = Uri.parse('https://auth.wilk.dev/account#devices');

final _hidden = RegExp(
  r'[\p{C}\p{Default_Ignorable_Code_Point}\u2800]|(?! )\p{Z}|(?:^| )\p{M}',
  unicode: true,
);
// Older Unicode data includes non-emoji symbols like ★ in this class.
const _pictograph = r'(?=\p{Emoji})\p{Extended_Pictographic}';

// Exempt only VS16 after a pictograph and ZWJ between pictographs,
// including modified ones. Check the bases and count the original bytes.
final _emojiFormatting = RegExp(
  '(?<=$_pictograph)\ufe0f|'
  '(?<=$_pictograph\ufe0f?|'
  r'\p{Emoji_Modifier_Base}\uFE0F?\p{Emoji_Modifier})'
  '\u200d(?=$_pictograph)',
  unicode: true,
);

// Mirror Rust's visible_label for review. The peer's policy validation
// is authoritative, including when the two Unicode versions differ.
bool _label(String s, {bool displayName = false}) =>
    s.isNotEmpty &&
    s.length <= 128 &&
    s.trim() == s &&
    !_hidden.hasMatch(displayName ? s.replaceAll(_emojiFormatting, '') : s) &&
    utf8.encode(s).length <= 128;

/// Account names and private labels allow only single spaces between words.
bool validAccountName(String name) => _label(name) && !name.contains('  ');

/// Only the signed, public fields needed for review. An absent nullable
/// field must not be mistaken for a proposal to disable registration.
class Proposal {
  const Proposal._(
    this.hash,
    this.sender,
    this.expires,
    this.expired,
    this.addresses,
    this.relay,
    this.origin,
    this.chats,
  );

  final String hash, sender;
  final int expires;
  final bool expired;
  final List<({String address, String scope})> addresses;
  final List<({String id, String name, String kind})> chats;
  final String? relay, origin;

  static Proposal? parse(Object? value) {
    if (value case {
      'link_hash': String hash,
      'sender': String sender,
      'expires': int expires,
      'expired': bool expired,
      'addresses': List<Object?> addresses,
      'relay': String? relay,
      'registration_origin': String? origin,
      'chats': final rooms,
    }) {
      if (!isEndpoint(hash) || !isEndpoint(sender) || !validExpiry(expires)) {
        return null;
      }
      if (addresses.length > 8 ||
          (addresses.isEmpty && relay == null) ||
          (relay != null && !_https(relay)) ||
          (origin != null && !isHttpsOrigin(origin))) {
        return null;
      }
      final routes = <({String address, String scope})>[];
      for (final address in addresses) {
        if (address is! String) return null;
        final scope = routeScope(address);
        if (scope == null) return null;
        routes.add((address: address, scope: scope));
      }
      final chats = <({String id, String name, String kind})>[];
      if (rooms == null) {
        chats.add((id: '#dev', name: '#dev', kind: 'channel'));
      } else if (rooms is List<Object?> &&
          rooms.isNotEmpty &&
          rooms.length <= 64) {
        for (final room in rooms) {
          if (room case {
            'id': String id,
            'name': String name,
            'kind': String kind,
          }) {
            if (!_label(id) ||
                !_label(name, displayName: true) ||
                (kind != 'channel' && kind != 'dm')) {
              return null;
            }
            chats.add((id: id, name: name, kind: kind));
          } else {
            return null;
          }
        }
      } else {
        return null;
      }
      return Proposal._(
        hash,
        sender,
        expires,
        expired,
        routes,
        relay,
        origin,
        chats,
      );
    }
    return null;
  }
}

bool validExpiry(int seconds) => seconds > 0 && seconds <= 8640000000000;
