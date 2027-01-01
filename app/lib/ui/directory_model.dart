part of 'model.dart';

/// A link from this installation. It says nothing about attention,
/// call readiness or the ability to send. A saved roster has no presence.
enum Presence {
  direct('Online'),
  relay('Online via relay'),
  online('Online'),
  unknown('Link status unavailable'),
  inactive('Not connected'),
  unlinked('Not connected'),
  here('This device');

  const Presence(this.label);
  final String label;
  bool get connected => this == direct || this == relay || this == online;

  String get detail => switch (this) {
    direct => 'Online · Direct',
    inactive => 'Link inactive',
    unlinked => 'No link listed',
    _ => label,
  };

  static Presence device(UiState s, String endpoint) {
    if (endpoint == s.core.localEndpoint) return here;
    if (s.coreStopped != null) return unknown;
    return switch (s.core.routes[endpoint]) {
      PeerRoute(status: 'online', :final path) when s.online => switch (path) {
        'direct' => direct,
        'relay' => relay,
        _ => online,
      },
      PeerRoute(status: 'offline') => inactive,
      null => unlinked,
      _ => unknown,
    };
  }

  /// Prefer a live path, then uncertainty over claiming there is no link.
  /// Count other devices on our account, never the local endpoint itself.
  static Presence of(UiState s, Iterable<String> devices) {
    var best = here;
    for (final endpoint in devices) {
      final link = device(s, endpoint);
      if (link.index < best.index) best = link;
    }
    return best;
  }
}

typedef MemberScope = ({HistoryIdentity profile, String? localAccount});

class MembersDialog extends Dialog {
  const MembersDialog(
    this.scope, {
    required this.friends,
    this.query = '',
    this.expanded = const {},
    this.error,
    this.review,
    this.saved = false,
  });
  final MemberScope scope;
  final bool friends;
  final String query;
  final Set<String> expanded;
  final String? error;
  final BlockReview? review;
  final bool saved;

  MembersDialog update({
    String? query,
    Set<String>? expanded,
    String? error,
    BlockReview? review,
    bool saved = false,
  }) => MembersDialog(
    scope,
    friends: friends,
    query: query ?? this.query,
    expanded: expanded ?? this.expanded,
    error: error,
    review: review,
    saved: saved,
  );

  @override
  Map<String, Object?> toJson() => {'dialog': friends ? 'friends' : 'members'};
}

sealed class DirectoryEvent extends UiEvent {
  const DirectoryEvent();
}

class OpenMembers extends DirectoryEvent {
  const OpenMembers({
    this.friends = false,
    this.query = '',
    this.error,
    this.expand,
  });
  final String? expand;
  final bool friends;
  final String query;
  final String? error;
}

class FilterMembers extends DirectoryEvent {
  const FilterMembers(this.query);
  final String query;
}

class ExpandMember extends DirectoryEvent {
  const ExpandMember(this.id);
  final String id;
}

/// From Members, which closes, or from the column of people.
class MessageMember extends DirectoryEvent {
  const MessageMember(this.scope, this.account, {this.beside = false});
  final MemberScope scope;
  final String account;
  final bool beside;
}

/// Opens the private chat with [account], and makes it first where there is
/// none yet.
void _openPerson(
  UiState s,
  List<Effect> effects,
  String account, {
  required bool beside,
}) {
  if (!s.core.startsPrivateChats) {
    _select(s, '@$account', beside: beside);
  } else if (s.privateChat(account) case final chat?) {
    _select(s, chat.id, beside: beside);
  } else if (s.canMessage(account) && s._startingChat?.account != account) {
    s._startingChat = (
      seq: s.nextSeq,
      account: account,
      beside: beside,
      from: s.activeChat,
    );
    _send(s, effects, Command.startPrivateChat(account));
  }
}

void _directoryEvent(UiState s, DirectoryEvent event, List<Effect> effects) {
  switch (event) {
    case OpenMembers(:final friends, :final query, :final error):
      if (s.dialog == null &&
          s.core.networkId != null &&
          !s.core.simulated &&
          (!friends || s.hasFriends)) {
        s.drawerOpen = false;
        s.dialog = MembersDialog(
          s.memberScope,
          friends: friends,
          query: query,
          expanded: {?event.expand},
          error: error,
        );
      }
    case FilterMembers(:final query):
      if (s.dialog case MembersDialog d when d.review == null) {
        s.dialog = d.update(query: query);
      }
    case ExpandMember(:final id):
      if (s.dialog case MembersDialog d when d.review == null) {
        final expanded = {...d.expanded};
        if (!expanded.remove(id)) expanded.add(id);
        s.dialog = d.update(expanded: Set.unmodifiable(expanded));
      }
    case MessageMember(:final scope, :final account, :final beside):
      if (s.dialog == null && s.memberScope == scope && s.canMessage(account)) {
        s.drawerOpen = false;
        _openPerson(s, effects, account, beside: beside);
        return;
      }
      if (s.dialog case MembersDialog d
          when d.scope == scope && d.review == null) {
        if (s.memberScope != scope || !s.canMessage(account)) {
          s.dialog = d.update(
            error: 'This member is no longer available to message.',
          );
          return;
        }
        s.dialog = null;
        _openPerson(s, effects, account, beside: beside);
      }
  }
}
