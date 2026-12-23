import '../core/core.dart'
    show DiskFull, DiskIoFailure, EarlierTrial, ProfileBusy;
import '../core/setup.dart';

enum Stage { opening, unpaired, accepted, paired, stopped }

class SetupUi {
  const SetupUi({
    this.stage = Stage.opening,
    this.endpoint,
    this.review,
    this.pending,
    this.seq = 0,
    this.problem,
    this.simulated = false,
  });
  final Stage stage;
  final String? endpoint, pending, problem;
  final Proposal? review;
  final int seq;
  final bool simulated;
  bool get busy => pending != null || stage == Stage.stopped;
}

sealed class SetupEvent {
  const SetupEvent();
}

class Start extends SetupEvent {
  const Start();
}

class Inspect extends SetupEvent {
  const Inspect(this.link);
  final String link;
}

class Create extends SetupEvent {
  const Create({this.address = '', this.relay = '', this.origin = ''});
  final String address, relay, origin;
}

class Accept extends SetupEvent {
  const Accept(this.hash, this.sender, this.origin, this.bind);
  final String hash, sender, bind;
  final String? origin;
}

class Reply extends SetupEvent {
  const Reply(this.fields);
  final Fields fields;
}

class Stopped extends SetupEvent {
  const Stopped([this.error]);
  final Object? error;
}

sealed class SetupEffect {}

class Send extends SetupEffect {
  Send(this.fields);
  final Fields fields;
}

/// Routed to the initiating screen only; never part of a snapshot cache.
class ShowLink extends SetupEffect {
  ShowLink(this.link, this.expires);
  final String link;
  final int expires;
}

typedef SetupStep = (SetupUi, SetupEffect?);

SetupStep setupStep(SetupUi s, SetupEvent event) {
  SetupStep stay() => (s, null);
  SetupStep stop([String problem = 'stopped']) =>
      (SetupUi(stage: Stage.stopped, problem: problem, seq: s.seq), null);
  SetupStep fail(String problem) => (
    SetupUi(
      stage: s.stage,
      endpoint: s.endpoint,
      seq: s.seq,
      simulated: s.simulated,
      review: s.review,
      problem: problem,
    ),
    null,
  );
  SetupStep send(String op, Fields args, {Stage? stage}) => (
    SetupUi(
      stage: stage ?? s.stage,
      endpoint: s.endpoint,
      simulated: s.simulated,
      pending: op,
      seq: s.seq + 1,
      review: op == 'invite_inspect' || stage == Stage.accepted
          ? null
          : s.review,
    ),
    Send({'op': op, 'seq': s.seq + 1, ...args}),
  );

  if (s.stage == Stage.stopped) return stay();
  if (event is Stopped) {
    return switch (event.error) {
      ProfileBusy() => stop('profile_busy'),
      EarlierTrial() => stop('earlier_trial'),
      DiskFull() => stop('disk_full'),
      DiskIoFailure() => stop('disk_io'),
      _ => stop(),
    };
  }
  if (event is Reply) {
    final j = event.fields;
    if (j['seq'] == null && j['setup'] != null) return stop();
    if (s.pending == null || j['seq'] is! int || j['seq'] != s.seq) {
      return stay();
    }
    final setup = j['setup'];
    final simulated = j['simulated'] == true;
    final String endpoint;
    final Stage stage;
    String? reviewed;
    if (setup case {
      'state': String state,
      'endpoint': String id,
      'reviewed': String? hash,
    }) {
      endpoint = id;
      reviewed = hash;
      if (state == 'accepted' &&
          s.pending == 'invite_accept' &&
          j['error'] == null &&
          j['error_kind'] == null &&
          j['storage_error'] == null) {
        if (id != s.endpoint || simulated != s.simulated) return stop();
        return send('snapshot', {}, stage: Stage.accepted);
      }
      if (state != 'unpaired' ||
          s.stage == Stage.accepted ||
          s.stage == Stage.paired) {
        return stop();
      }
      stage = Stage.unpaired;
    } else if (setup == null &&
        s.stage != Stage.unpaired &&
        j['chats'] is List) {
      final id = j['local_endpoint'] ?? (simulated ? s.endpoint : null);
      if (id is! String) return stop();
      endpoint = id;
      stage = Stage.paired;
    } else {
      return stop();
    }
    if (!isEndpoint(endpoint) ||
        (s.endpoint != null &&
            (endpoint != s.endpoint || simulated != s.simulated))) {
      return stop();
    }
    var review = s.review?.hash == reviewed ? s.review : null;
    SetupEffect? effect;
    String? problem;
    if (j['storage_error'] != null && stage != Stage.paired) {
      return stop('storage');
    }
    if (stage == Stage.paired &&
        j['storage_error'] != null &&
        s.pending == 'snapshot') {
      problem = 'chat_storage';
    } else if (j['error'] != null || j['error_kind'] != null) {
      final code = j['error_kind'];
      if (code is! String || s.pending == 'snapshot') {
        return stop();
      }
      if (const {'no_identity', 'storage', 'already_paired'}.contains(code)) {
        return stop(code);
      }
      problem =
          recoveries.containsKey(code) &&
              !const {'stopped', 'earlier_trial', 'profile_busy'}.contains(code)
          ? code
          : 'refused';
      if (code == 'link_changed' || code == 'expired') review = null;
    } else if (s.pending == 'invite_inspect') {
      if (setup is! Fields) return stop();
      review = Proposal.parse(setup['invite']);
      if (review == null || review.hash != reviewed) {
        review = null;
        problem = 'invalid_policy';
      } else if (review.expired) {
        problem = 'expired';
      }
    } else if (s.pending == 'invite_create') {
      if (j['invite_created'] case {
        'link': String link,
        'expires': int expires,
      } when link.startsWith('lalia:invite/') && validExpiry(expires)) {
        effect = ShowLink(link, expires);
      } else {
        return stop();
      }
    } else if (s.pending == 'invite_accept') {
      return stop();
    }
    return (
      SetupUi(
        stage: stage,
        simulated: simulated,
        endpoint: endpoint,
        review: review,
        problem: problem,
        seq: s.seq,
      ),
      effect,
    );
  }
  if (s.busy) return stay();
  switch (event) {
    case Start() when s.stage == Stage.opening:
      return send('snapshot', {});
    case Inspect(:final link) when s.stage == Stage.unpaired:
      return send('invite_inspect', {'link': link});
    case Create(:final address, :final relay, :final origin):
      if (s.stage == Stage.paired) {
        return send('invite_create', {'policy': null});
      }
      if (s.stage != Stage.unpaired) return stay();
      if (address.isEmpty && relay.isEmpty) return fail('policy_required');
      return send('invite_create', {
        'policy': {
          'addresses': [if (address.isNotEmpty) address],
          if (relay.isNotEmpty) 'relay': relay,
          if (origin.isNotEmpty) 'registration_origin': origin,
        },
      });
    case Accept(:final hash, :final sender, :final origin, :final bind):
      final p = s.review;
      if (s.stage != Stage.unpaired || p == null || hash != p.hash) {
        return fail('link_changed');
      }
      if (p.expired) return fail('expired');
      if (sender != p.sender || sender == s.endpoint) {
        return fail('wrong_sender');
      }
      if (origin == '') return fail('origin_required');
      if (origin != p.origin) return fail('origin_mismatch');
      if (p.addresses.isNotEmpty && bind.isEmpty) return fail('bind_required');
      if (p.addresses.isEmpty && bind.isNotEmpty) {
        return fail('bind_not_allowed');
      }
      return send('invite_accept', {
        'link_hash': hash,
        'expected_sender': sender,
        'trusted_origin': origin,
        'bind': bind.isEmpty ? null : bind,
      });
    default:
      return stay();
  }
}

const recoveries = {
  'refused': 'Request declined. Check the invitation and try again.',
  'chat_storage':
      'Chat storage needs attention. Open chat to check its status.',
  'origin_required':
      'Enter the verified registrar or explicitly choose no registration.',
  'invalid_command': 'Check the pairing fields and try again.',
  'policy_required': 'Enter a reachable UDP address or an HTTPS relay.',
  'invalid_policy':
      'Check the routes, registrar and conversation names. Ask for a new invitation if a name has hidden characters.',
  'invalid_link': 'Ask for the complete invitation and paste it again.',
  'invalid_signature':
      'Signature invalid. Ask the verified sender for a new link.',
  'missing_expiry': 'Ask for a new invitation with an expiry date.',
  'clock': 'Check the clock on this device.',
  'expired': 'This invitation expired. Ask for a new one.',
  'expiry_too_far':
      'Check the clock and request a link valid for at most 30 days.',
  'link_changed': 'The review changed. Inspect the invitation again.',
  'wrong_sender':
      'Sender mismatch. Verify the other device’s ID independently.',
  'origin_mismatch':
      'Registrar mismatch. Verify the trusted address independently.',
  'bind_required': 'Enter the local IP address and UDP port for this device.',
  'bind_invalid': 'Enter IPv4:port or [IPv6]:port with a nonzero port.',
  'bind_unavailable': 'Free the UDP port or choose another local address.',
  'bind_not_allowed':
      'Leave the local address empty for a relay-only invitation.',
  'already_paired': 'Reopen the existing pairing or use a new profile.',
  'no_identity': 'Check the profile key, restart and verify the local ID.',
  'storage':
      'Check profile permissions and free space. Reopen to check whether pairing was saved.',
  'profile_busy': ProfileBusy.message,
  'earlier_trial': EarlierTrial.message,
  'disk_full': DiskFull.message,
  'disk_io': DiskIoFailure.message,
  'stopped':
      'The peer stopped or returned an unexpected reply. Reopen the profile to check its pairing.',
};
