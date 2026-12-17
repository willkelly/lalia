part of 'model.dart';

sealed class BlockEvent extends UiEvent {
  const BlockEvent();
}

sealed class BlockAction extends BlockEvent {
  const BlockAction(this.scope);
  final MemberScope scope;
}

class SetDmBlock extends BlockAction {
  const SetDmBlock(super.scope, this.account, {required this.blocked});
  final String account;
  final bool blocked;
}

class ReviewRecovery extends BlockAction {
  const ReviewRecovery(super.scope, {this.view});
  final String? view;
}

class ConfirmBlocks extends BlockEvent {
  const ConfirmBlocks(this.review);
  final BlockReview review;
}

class StopBlockWait extends BlockEvent {
  const StopBlockWait(this.scope, this.endpoint, this.wait);
  final MemberScope scope;
  final String endpoint;
  final String wait;
}

// Keep the exact reviewed intent across pushes. Never substitute the
// current snapshot's token when a click arrives from an older frame.
class BlockReview {
  BlockReview(this.action, this.token, {required this.fromChat});
  final BlockAction action;
  final String? token;
  final bool fromChat;

  MemberScope get scope => action.scope;

  bool holds(String id) => switch (action) {
    SetDmBlock(:final account) => account == id,
    _ => true,
  };

  bool current(UiState s) {
    final core = s.core;
    if (s.memberScope != scope ||
        scope.localAccount == null ||
        core.blockReview != token ||
        s.coreStopped != null ||
        core.networkReadOnly != null ||
        core.simulated) {
      return false;
    }
    return switch (action) {
      SetDmBlock(:final account, :final blocked) =>
        s.otherMember(account) &&
            !core.pendingBlock(account) &&
            (core.directMessages || blocked && core.checkingBlocks) &&
            core.dmBlocked(account) != blocked,
      ReviewRecovery(:final view) =>
        token != null &&
            (view == null
                ? core.canContinueBlocks
                : core.blockReturn?.view == view),
    };
  }

  Command get command => switch (action) {
    SetDmBlock(:final account, :final blocked) => Command.setDmBlock(
      account,
      blocked: blocked,
      review: token,
    ),
    ReviewRecovery(view: final view?) => Command.applyDmBaseline(token!, view),
    ReviewRecovery() => Command.continueDmRecovery(token!),
  };

  bool confirmed(Snapshot snap) =>
      snap.identity == scope.profile &&
      snap.networkMembers?[snap.localEndpoint] == scope.localAccount &&
      switch (action) {
        SetDmBlock(:final account, :final blocked) =>
          snap.dmBlocked(account) == blocked && !snap.pendingBlock(account),
        ReviewRecovery(view: null) => snap.partialRecovery,
        ReviewRecovery() => snap.baselineBlocks && !snap.partialRecovery,
      };
}

const _staleBlocks = 'Block settings changed. Review them again.';

void _checkBlockReview(UiState s) {
  if (s._blockRequest case final pending?
      when pending.review.scope != s.memberScope) {
    s._blockRequest = null;
  }
  if (s.dialog case MembersDialog d) {
    if (d.scope != s.memberScope) {
      // Keep the live directory (including an empty read-only roster)
      // without carrying any old account's review or selection into it.
      s.dialog = MembersDialog(
        s.memberScope,
        friends: d.friends,
        query: d.query,
      );
    } else if (d.review case final review?
        when !s.savingBlocks && !review.current(s)) {
      s.dialog = d.update(error: _staleBlocks);
    }
  }
}

void _blockEvent(UiState s, BlockEvent event, List<Effect> effects) {
  if (s.savingBlocks) return;
  final dialog = s.dialog;
  if (event is StopBlockWait) {
    if (dialog is MembersDialog &&
        dialog.review == null &&
        dialog.scope == event.scope &&
        s.memberScope == event.scope &&
        !s.core.simulated &&
        s.core.networkReadOnly == null &&
        s.core.blockWait(event.endpoint) == event.wait) {
      _send(s, effects, Command.stopBlockWait(event.endpoint, event.wait));
    }
    return;
  }
  if (event is ConfirmBlocks) {
    final review = event.review;
    if (dialog is! MembersDialog || dialog.review != review) return;
    if (!review.current(s)) {
      s.dialog = dialog.update(error: _staleBlocks);
      return;
    }
    s._blockRequest = (seq: s.nextSeq, review: review);
    _send(s, effects, review.command);
    return;
  }
  if (event is! BlockAction) return;
  final review = BlockReview(
    event,
    s.core.blockReview,
    fromChat: dialog == null,
  );
  if (!review.current(s)) return;
  if (dialog is MembersDialog &&
      dialog.scope == s.memberScope &&
      dialog.review == null) {
    s.dialog = dialog.update(review: review);
  } else if (dialog == null &&
      event is SetDmBlock &&
      !event.blocked &&
      s.place('@${event.account}') != null) {
    s.dialog = MembersDialog(s.memberScope, friends: false, review: review);
  }
}

void _blockReply(UiState s, BlockReview review, Snapshot reply) {
  if (review.scope != s.memberScope) return;
  final error =
      reply.error ??
      (review.confirmed(reply) && review.confirmed(s.core)
          ? null
          : _staleBlocks);
  if (s.dialog case MembersDialog d when d.review == review) {
    s.dialog = d.update(error: error, saved: error == null);
  } else if (error != null) {
    s.lastError = error;
  }
}
