import 'dart:async';

import '../core/core.dart';
import '../core/line_core.dart' show RecoveryStatus;
import '../core/network_pairing.dart';
import 'model.dart';
import 'store.dart';

FriendProfile? friendProfile(String path, UiState state) {
  final scope = state.memberScope;
  final network = scope.profile.networkId;
  final endpoint = scope.profile.localEndpoint;
  final account = scope.localAccount;
  if (network == null ||
      endpoint == null ||
      account == null ||
      state.coreStopped != null ||
      scope.profile.simulated) {
    return null;
  }
  return (path: path, network: network, endpoint: endpoint, account: account);
}

/// Only paths and their bindings survive a visit to Friends. Each visit
/// checks them again; no profile has a background chat or a second player.
class FriendNetworks {
  FriendNetworks(
    this.profiles,
    this.remembered,
    this.makeStore,
    this.show, {
    this.folders,
  });

  final FriendProfiles profiles;
  final FriendFolders? folders;
  // Return paths are window-local. Only Add network writes a preference.
  final Set<FriendProfile> remembered;
  Set<FriendProfile> saved = {};
  FriendProfile? current;
  bool _active(FriendProfile p) {
    final here = current;
    return here != null &&
        sameInstallation(p, here) &&
        p.account == here.account;
  }

  FriendProfile? get currentShortcut => saved.where(_active).firstOrNull;
  Set<FriendProfile> get listed =>
      {...saved, ...remembered}..removeWhere(_active);
  final Store Function(Core) makeStore;
  final void Function(Store) show;

  Future<UiState> read(String path) async {
    final state = UiState(clientId: '')..core = await profiles.friends(path);
    if (friendProfile(path, state) == null) throw const FormatException();
    return state;
  }

  // Wait for draft restoration and the live roster. An open ProcessCore
  // is not proof that the peer could acquire this profile.
  Future<Store> _open(FriendProfile profile, {String? recipient}) async {
    final core = await profiles.openProfile(profile);
    final store = makeStore(core);
    final ready = Completer<void>();
    bool locked() => switch (store.historyRecovery?.status) {
      null || RecoveryStatus.restored => false,
      _ => true,
    };
    void check() {
      if (!ready.isCompleted &&
          (locked() ||
              store.state.baseline ||
              store.state.coreStopped != null)) {
        ready.complete();
      }
    }

    store.addListener(check);
    check();
    await ready.future;
    store.removeListener(check);
    // The peer checked the requested profile before asking. Show the
    // choice now: the first snapshot cannot arrive until it is answered.
    // Do not carry a Message action across a history replacement.
    if (locked()) return store;
    final state = store.state;
    if (friendProfile(profile.path, state) == profile) {
      // An interrupted replacement can also finish automatically on open.
      if (recipient == null || store.historyRecovery != null) return store;
      if (state.core.networkReadOnly == null &&
          !state.core.textOnly &&
          !state.core.checkingBlocks &&
          state.canMessage(recipient)) {
        store.dispatch(const OpenMembers(friends: true));
        store.dispatch(MessageMember(state.memberScope, recipient));
        if (store.state.activeChat == '@$recipient' &&
            store.state.dialog == null) {
          return store;
        }
      }
    }
    await store.close();
    await core.close();
    throw const CoreFailure('Could not verify this conversation.');
  }

  Future<void> switchTo(
    FriendProfile source,
    FriendProfile target,
    String recipient,
    String query,
  ) async {
    final Store next;
    try {
      next = await _open(target, recipient: recipient);
    } on Exception {
      final original = await _open(source);
      if (!original.state.baseline) {
        show(original);
        return;
      }
      original.dispatch(
        OpenMembers(
          friends: true,
          query: query,
          error:
              'Could not open that conversation. Check membership and blocks in the other network.',
        ),
      );
      show(original);
      return;
    }
    remembered.remove(target);
    if (!saved.any((p) => sameFolder(p, source))) remembered.add(source);
    show(next);
  }
}
