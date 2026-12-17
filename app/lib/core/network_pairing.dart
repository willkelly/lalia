import 'dart:convert';

import 'core.dart';
import 'protocol.dart' show NetworkName, ReplacementAlert, Snapshot;
import 'setup.dart';

enum PairProfile { empty, signingIn, pending, enrolling, requested, installed }

typedef FriendProfile = ({
  String path,
  String network,
  String endpoint,
  String account,
});

bool sameInstallation(FriendProfile a, FriendProfile b) =>
    a.network == b.network && a.endpoint == b.endpoint;

bool sameFolder(FriendProfile a, FriendProfile b) =>
    a.path == b.path || sameInstallation(a, b);

typedef FriendFolderList = ({Set<FriendProfile> folders, bool reset});

abstract interface class FriendFolders {
  Future<FriendFolderList> read();
  Future<FriendFolderList> save(FriendProfile profile, {required bool remove});
}

abstract interface class FriendProfiles {
  String get profile;
  Future<Snapshot> friends(String path);
  Future<Core> openProfile(FriendProfile expected);
}

abstract interface class SignInCapable {
  bool get canSignIn;
  Future<void> signIn(
    Future<bool> Function(Uri) launch,
    void Function() installing,
  );
  void cancelSignIn();
}

class MultipleNetworks extends CoreFailure {
  const MultipleNetworks()
    : super(
        'Sign-in currently needs a single linked network. Use a pairing offer for the network you want.',
      );
}

class SignInCancelled extends CoreFailure {
  const SignInCancelled() : super('Sign-in cancelled.');
}

// Older peers only supply the full IDs in the recovery review. Never show
// arbitrary peer output in the space reserved for the paper fingerprint.
String? _fingerprint(Fields fields) {
  if (!fields.containsKey('account_fingerprint')) return null;
  final value = fields['account_fingerprint'];
  if (value is String && RegExp(r'^L(-[0-9a-f]{4}){6}$').hasMatch(value)) {
    return value;
  }
  throw const FormatException();
}

/// A stopped profile's active devices. The tip binds the endpoints, their
/// signing identities and the set of survivors of a proposed revocation.
class DeviceReview {
  DeviceReview._(
    this.tip,
    this.local,
    this.fingerprint,
    this.canRevoke,
    this.devices,
    this.revocable,
    this.signup,
  );

  final String tip, local;
  final String? fingerprint;
  final bool canRevoke;
  final Map<String, String> devices;
  final Set<String> revocable, signup;

  factory DeviceReview.fromJson(Object? fields) {
    if (fields is! Fields) throw const FormatException();
    if (fields case {
      'tip': String tip,
      'local': String local,
      'can_revoke': bool canRevoke,
      'devices': List<Object?> rows,
    } when isEndpoint(tip) && isEndpoint(local)) {
      final devices = <String, String>{};
      final ids = <String>{}, revocable = <String>{}, signup = <String>{};
      for (final row in rows) {
        if (row
            case {
              'endpoint': String endpoint,
              'device': String device,
              'revocable': bool eligible,
            }
            when isEndpoint(endpoint) &&
                isEndpoint(device) &&
                !devices.containsKey(endpoint) &&
                ids.add(device) &&
                !(eligible && endpoint == local)) {
          devices[endpoint] = device;
          if (eligible) revocable.add(endpoint);
          if (row.containsKey('signup') && row['signup'] is! bool) {
            throw const FormatException();
          }
          if (row['signup'] == true) signup.add(endpoint);
        } else {
          throw const FormatException();
        }
      }
      if (devices.containsKey(local)) {
        return DeviceReview._(
          tip,
          local,
          _fingerprint(fields),
          canRevoke,
          Map.unmodifiable(devices),
          Set.unmodifiable(revocable),
          Set.unmodifiable(signup),
        );
      }
    }
    throw const FormatException();
  }
}

/// The peer refused to sign because the reviewed directory changed.
class StaleDeviceReview implements Exception {
  const StaleDeviceReview();
}

abstract interface class NetworkDevices {
  Future<DeviceReview> devices();
  Future<void> revokeDevice(DeviceReview review, String endpoint);
}

/// The peer chooses the next attempt and whether it already has a paper code.
class ReplacementPlan {
  const ReplacementPlan._(this.attempt, this.days, this.prepared);

  final int attempt, days;
  final bool prepared;

  factory ReplacementPlan.fromJson(Object? row) {
    if (row
        case {
          'attempt': int attempt,
          'days': int days,
          'prepared': bool prepared,
        }
        when attempt > 0 &&
            attempt <= 9007199254740991 &&
            (days == 7 || days == 14)) {
      return ReplacementPlan._(attempt, days, prepared);
    }
    throw const FormatException();
  }
}

/// Keep the original JSON intact, including fields this app doesn't know.
/// Only the peer verifies the proofs and the binding of the code to them.
class PairMessage {
  PairMessage._(this.json);
  final String json;

  factory PairMessage(String text) {
    final fields = jsonDecode(text);
    // Reject the old protocol rather than forwarding a code on the clipboard.
    if (fields is! Map<String, Object?> ||
        fields.isEmpty ||
        fields.containsKey('code')) {
      throw const FormatException();
    }
    return PairMessage._(text.trim());
  }

  factory PairMessage.replacementView(String text) {
    final fields = jsonDecode(text);
    if (fields case {
      'pin': Fields _,
      'directory': Fields _,
    } when fields.length == 2) {
      return PairMessage._(text.trim());
    }
    throw const FormatException();
  }
}

/// A directory lookup shares only these two IDs, never a membership proof.
class ReplacementScope extends PairMessage {
  ReplacementScope._(this.network, this.account)
    : super._(jsonEncode({'network': network, 'account': account}));

  final String network, account;

  factory ReplacementScope.fromJson(Object? fields) {
    if (fields case {
      'network': String network,
      'account': String account,
    } when fields.length == 2 && isEndpoint(network) && isEndpoint(account)) {
      return ReplacementScope._(network, account);
    }
    throw const FormatException();
  }
}

/// Compare these public IDs with the browser's local review before sharing
/// the directory. The proof and signatures stay opaque and unmodified.
class ReplacementPackage extends PairMessage {
  ReplacementPackage._(super.json, this.network, this.account, this.device)
    : super._();

  final String network, account, device;

  factory ReplacementPackage(
    String output,
    int attempt, {
    required bool approval,
  }) {
    final fields = jsonDecode(output);
    if (fields
        case {
          'network': String network,
          'account': String account,
          'membership': String membership,
          'proof': Fields _,
          'operation': {
            'kind': String kind,
            'request': {
              'network': String target,
              'account': String owner,
              'device': String device,
              'attempt': int number,
            },
          },
        }
        when fields.length == 5 &&
            target == network &&
            owner == account &&
            number == attempt &&
            kind == (approval ? 'finalize' : 'begin') &&
            [network, account, membership, device].every(isEndpoint)) {
      return ReplacementPackage._(output.trim(), network, account, device);
    }
    throw const FormatException();
  }
}

final pairCodePattern = RegExp(r'^[0-9a-f]{12}$');

/// Normalize transcription for comparison. The peer checks the checksum
/// and the binding to the account. Keep the secret out of toString().
class RecoveryCode {
  RecoveryCode._(this.printed);
  final String printed;

  static const _group = r'[0-9A-HJKMNP-TV-Z]{4}';
  static final _input = RegExp(
    '^$_group(?:[ -]?$_group){13}\$',
    caseSensitive: false,
  );

  static RecoveryCode? parse(String text) {
    if (!_input.hasMatch(text)) return null;
    final groups = RegExp(_group).allMatches(text.toUpperCase());
    return RecoveryCode._(groups.map((m) => m[0]).join('-'));
  }
}

/// A verified signup revision, with a private display hint for the helper.
/// Only the revision ID goes back to the peer for an offer.
class RecoveryAccount {
  RecoveryAccount._(this.account, this.fingerprint, this.name);

  final String account, fingerprint;
  final NetworkName name;
  String get target => 'revision:$account';

  static List<RecoveryAccount> parse(Object? rows) {
    if (rows is! List<Object?>) throw const FormatException();
    final ids = <String>{}, fingerprints = <String>{};
    final members = <RecoveryAccount>[];
    for (final row in rows) {
      if (row is! Fields) throw const FormatException();
      final account = row['account'], fingerprint = _fingerprint(row);
      if (account is! String ||
          !isEndpoint(account) ||
          !ids.add(account) ||
          fingerprint == null ||
          !fingerprints.add(fingerprint)) {
        throw const FormatException();
      }
      final name = row['name'];
      members.add(
        RecoveryAccount._(
          account,
          fingerprint,
          NetworkName.fromJson(name is Fields ? name : const {}),
        ),
      );
    }
    return members;
  }
}

final _comparison = RegExp(r'^[0-9a-f]{4}( [0-9a-f]{4}){5}$');

/// Keep the verified reply with its comparison. A later clipboard change
/// must not change the device the helper accepts.
class RecoveryReply {
  RecoveryReply._(
    this.message,
    this.account,
    this.fingerprint,
    this.helper,
    this.endpoint,
    this.address,
    this.comparison,
  );

  final PairMessage message;
  final String account, fingerprint, helper, endpoint, address, comparison;

  bool matches(RecoveryReview offer) =>
      account == offer.account &&
      helper == offer.helper &&
      (offer.fingerprint == null || fingerprint == offer.fingerprint);

  factory RecoveryReply.parse(PairMessage message, Object? review) {
    if (review is Fields) {
      final fingerprint = _fingerprint(review);
      if (review
          case {
            'account': String account,
            'helper': String helper,
            'endpoint': String endpoint,
            'address': String address,
            'comparison': String comparison,
          }
          when fingerprint != null &&
              [account, helper, endpoint].every(isEndpoint) &&
              helper != endpoint &&
              routeScope(address) != null &&
              _comparison.hasMatch(comparison)) {
        return RecoveryReply._(
          message,
          account,
          fingerprint,
          helper,
          endpoint,
          address,
          comparison,
        );
      }
    }
    throw const FormatException();
  }
}

/// Only parse the peer's verified review. Keep the exact signed offer and
/// reviewed roster tip together, even if the clipboard changes afterwards.
class RecoveryReview {
  RecoveryReview._({
    required this.offer,
    required this.network,
    required this.genesis,
    required this.safeConversation,
    required this.initialKey,
    required this.account,
    required this.fingerprint,
    required this.helper,
    required this.address,
    required this.tip,
    required this.comparison,
    required this.eligible,
    required this.ineligible,
  });

  final PairMessage offer;
  final String network, genesis, safeConversation, initialKey;
  final String account, helper, address, tip;
  final String? fingerprint;
  final Set<String> eligible, ineligible;

  /// First 96 bits of the structured digest verified by the peer.
  final String comparison;

  bool canKeep(Set<String> survivors) =>
      eligible.containsAll(survivors) &&
      (!eligible.contains(helper) || survivors.contains(helper));

  factory RecoveryReview.parse(PairMessage offer, String output) {
    final fields = jsonDecode(output);
    if (fields is! Fields) throw const FormatException();
    if (fields case {
      'pin': {
        'network': String network,
        'genesis': String genesis,
        'safe_conversation': String safe,
        'initial_key': String key,
      },
      'account': String account,
      'helper': {'endpoint': String helper, 'address': String address},
      'tip': String tip,
      'comparison': String comparison,
      'retire_by_default': true,
      'devices': List<Object?> devices,
    }) {
      final ids = [network, genesis, safe, key, account, helper, tip];
      if (!ids.every(isEndpoint) ||
          !_comparison.hasMatch(comparison) ||
          routeScope(address) == null ||
          devices.isEmpty) {
        throw const FormatException();
      }
      final eligible = <String>{}, ineligible = <String>{};
      for (final device in devices) {
        if (device case {'endpoint': String endpoint, 'eligible': bool keep}
            when isEndpoint(endpoint) &&
                !eligible.contains(endpoint) &&
                !ineligible.contains(endpoint)) {
          (keep ? eligible : ineligible).add(endpoint);
        } else {
          throw const FormatException();
        }
      }
      return RecoveryReview._(
        offer: offer,
        network: network,
        genesis: genesis,
        safeConversation: safe,
        initialKey: key,
        account: account,
        fingerprint: _fingerprint(fields),
        helper: helper,
        address: address,
        tip: tip,
        comparison: comparison,
        eligible: Set.unmodifiable(eligible),
        ineligible: Set.unmodifiable(ineligible),
      );
    }
    throw const FormatException();
  }
}

/// Short-lived, private exchanges. No setup stream or chat store is open.
abstract interface class NetworkPairing {
  String get profile;
  PairProfile get initial;
  Future<PairMessage> offer();
  Future<PairMessage> request(String address, PairMessage offer);
  Future<PairMessage> pending();
  Future<PairMessage> reveal(PairMessage request);
  Future<String> code(PairMessage reveal);
  Future<PairMessage> approve(PairMessage request, String typedCode);
  Future<void> cancel();
  Future<void> join(PairMessage approval);
  Future<RecoveryCode> recoveryCode();
  Future<void> checkRecovery(RecoveryCode code);
  Future<void> unlockHistory(RecoveryCode code);
  Future<ReplacementAlert?> replacementAlert();
  Future<PairMessage> savedReplacementStatus(ReplacementAlert alert);
  Future<ReplacementAlert> recordReplacementNotice(PairMessage status);
  Uri? get recoveryPage;
  Future<ReplacementScope> replacementScope();
  Future<void> mergeReplacementView(PairMessage view);
  Future<ReplacementPlan> replacementPlan();
  Future<ReplacementPackage> replacementPackage(int attempt, RecoveryCode code);
  Future<ReplacementPackage> approvalPackage(
    int attempt,
    PairMessage status,
    RecoveryCode code,
  );
  Future<void> installReplacement(PairMessage status, RecoveryCode code);
  Future<PairMessage> stopReplacement(
    ReplacementAlert alert, {
    RecoveryCode? code,
  });
  bool get canSendStop;
  Future<ReplacementAlert> sendStopReplacement(
    ReplacementAlert alert,
    RecoveryCode code,
  );
  Future<List<RecoveryAccount>> recoveryAccounts();
  Future<PairMessage> recoveryOffer(String target);
  Future<RecoveryReview> reviewRecovery(PairMessage offer);
  Future<PairMessage> recover({
    required RecoveryReview review,
    required String address,
    required Set<String> survivors,
    required RecoveryCode previous,
    required RecoveryCode fresh,
  });
  Future<RecoveryReply> savedRecoveryReply();
  Future<RecoveryReply> reviewRecoveryReply(PairMessage message);
  Future<void> acceptRecovery(RecoveryReply reply);
  Future<Core> openChat();
}
