import 'setup.dart';

/// Offer a loopback address without discovering or publishing LAN addresses.
abstract interface class LocalAddressPicker {
  Future<String> localAddress();
}

enum ConnectionMode {
  lalia('lalia'),
  direct('direct'),
  automatic('automatic'),
  relayOnly('relay-only');

  const ConnectionMode(this.wire);
  final String wire;

  bool get needsUrl => this == automatic || this == relayOnly;
}

/// The local startup policy. A live link's actual path may change.
class ConnectionSettings {
  const ConnectionSettings._(
    this.mode,
    this.url,
    this.bind,
    this.revision,
    this.managed,
    this.customCa,
    this.members,
    this.memberLinksFull,
  );

  final ConnectionMode mode;
  final String? url;
  final String bind, revision;
  final bool managed, customCa, members, memberLinksFull;

  factory ConnectionSettings.fromJson(Object? value) {
    if (value case {
      'connection': {'mode': String mode} && Fields policy,
      'bind': String bind,
      'revision': String revision,
      'managed': bool managed,
      'custom_ca': bool customCa,
    } when isEndpoint(revision) && routeScope(bind) != null) {
      final kind = ConnectionMode.values.firstWhere(
        (item) => item.wire == mode,
        orElse: () => throw const FormatException(),
      );
      final (url, members) = switch (policy) {
        {'members': bool enabled}
            when kind == ConnectionMode.lalia && policy.length == 2 =>
          (null, enabled),
        _ when kind == ConnectionMode.direct && policy.length == 1 => (
          null,
          false,
        ),
        {'url': String address}
            when kind.needsUrl &&
                isRelayUrl(address) &&
                (policy.length == 2 ||
                    policy.length == 3 && policy['members'] is bool) =>
          (address, policy['members'] != false),
        _ => throw const FormatException(),
      };
      return ConnectionSettings._(
        kind,
        url,
        bind,
        revision,
        managed,
        customCa,
        members,
        value['member_links_full'] == true,
      );
    }
    throw const FormatException();
  }
}

abstract interface class NetworkConnections {
  Future<ConnectionSettings> connection();
  Future<ConnectionSettings> setConnection(
    ConnectionSettings current,
    ConnectionMode mode,
    String? url, {
    required bool members,
  });
}
