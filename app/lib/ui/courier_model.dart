part of 'model.dart';

class OpenCouriers extends UiEvent {
  const OpenCouriers();
}

class CourierDialog extends Dialog {
  CourierDialog(
    this.scope, {
    this.post,
    this.retry,
    this.offer,
    this.fromSettings = false,
  });
  @override
  final bool fromSettings;
  final MemberScope scope;
  final FileOfferDialog? offer;
  final RetrySend? retry;
  final ({
    String source,
    DraftCopy draft,
    String destination,
    int? nowMs,
    Set<int> warned,
  })?
  post;
  String? get destination => post?.destination ?? retry?.chat ?? offer?.chat;

  @override
  Map<String, Object?> toJson() => {
    'dialog': 'couriers',
    'first': destination != null,
  };
}

sealed class CourierChange extends UiEvent {
  const CourierChange(this.dialog);
  final CourierDialog dialog;
}

class UseCouriers extends CourierChange {
  const UseCouriers(super.dialog, this.enabled);
  final bool enabled;
}

class CourierStorage extends CourierChange {
  const CourierStorage(super.dialog, this.bytes);
  final int bytes;
}

class DiscardDamagedCouriers extends CourierChange {
  const DiscardDamagedCouriers(super.dialog);
}

class HistorySharing extends CourierChange {
  const HistorySharing(super.dialog, this.bytes);
  final int bytes;
}

class FreeHistoryCopies extends CourierChange {
  const FreeHistoryCopies(super.dialog, this.review);
  final String review;
}

void _changeCouriers(UiState s, List<Effect> effects, CourierChange change) {
  final dialog = change.dialog;
  if (s.dialog != dialog ||
      s.memberScope != dialog.scope ||
      !s.core.hasCouriers &&
          change is! HistorySharing &&
          change is! FreeHistoryCopies ||
      s.coreStopped != null ||
      s.savingCouriers ||
      dialog.destination != null && change is! UseCouriers) {
    return;
  }
  final Command command;
  switch (change) {
    case UseCouriers(:final enabled):
      command = Command.useCouriers(enabled);
    case CourierStorage(:final bytes):
      if (bytes < 0 || bytes > 256 << 20 || s.core.courierBytes == null) return;
      if (bytes > 0 &&
          (s.core.networkReadOnly != null ||
              s.core.courierUsed == null ||
              bytes < s.core.courierUsed!)) {
        return;
      }
      command = Command.courierStorage(bytes);
    case DiscardDamagedCouriers():
      if (!s.core.courierWarning || (s.core.courierBytes ?? 0) <= 0) return;
      command = Command.discardDamagedCouriers();
    case HistorySharing(:final bytes):
      final limit = s.core.sharingBytes;
      if (limit == null ||
          bytes < 0 ||
          bytes > 1000000000000 ||
          bytes > limit &&
              (s.core.networkReadOnly != null || s.core.sharingUsed == null)) {
        return;
      }
      command = Command.historySharing(bytes);
    case FreeHistoryCopies(:final review):
      if (s.core.sharingReview != review) return;
      command = Command.freeHistoryCopies(review);
  }
  s.courierError = null;
  s._courierRequest = (seq: s.nextSeq, change: change);
  _send(s, effects, command);
}

void _courierReply(
  UiState s,
  List<Effect> effects,
  CourierChange change,
  Snapshot reply,
) {
  final dialog = change.dialog;
  bool confirmed(Snapshot view) => switch (change) {
    UseCouriers(:final enabled) =>
      view.hasCouriers && view.couriersDisclosed && view.useCouriers == enabled,
    CourierStorage(:final bytes) =>
      view.hasCouriers && view.courierBytes == bytes,
    DiscardDamagedCouriers() => view.hasCouriers && view.courierUsed != null,
    HistorySharing(:final bytes) => view.sharingBytes == bytes,
    FreeHistoryCopies() => view.sharingUsed == 0,
  };
  final problem =
      reply.error ??
      (s.memberScope != dialog.scope ||
              reply.networkMembers?[reply.localEndpoint] !=
                  dialog.scope.localAccount ||
              !confirmed(reply) ||
              !confirmed(s.core)
          ? 'Could not confirm the settings. Check this profile.'
          : null);
  if (s.dialog != dialog) {
    if (problem != null) s.lastError = problem;
    return;
  }
  s.courierError = problem;
  if (problem != null) return;
  if (dialog.offer case final offer?) {
    s.dialog = offer;
    _apply(s, ConfirmOffer(offer), effects);
  } else if (dialog.retry case final retry?) {
    s.dialog = null;
    _retrySend(s, effects, retry);
  } else if (dialog.post case final post?) {
    s.dialog = null;
    final source = s.convs[post.source];
    if (source == null ||
        source.composer != post.draft ||
        (source._commandTarget ?? post.source) != post.destination ||
        !s.canSubmit(post.source) ||
        !s.canSendText(post.destination)) {
      s.lastError = 'Message not sent. Check the draft and recipient.';
      return;
    }
    // Resolve the original name again, including /msg collision checks.
    _submitChat(s, effects, post.source, post.nowMs, post.warned);
  }
}
