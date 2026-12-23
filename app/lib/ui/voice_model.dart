part of 'model.dart';

enum VoiceOp {
  dial,
  join,
  moveHere,
  accept,
  decline,
  unmute,
  mute,
  deafen,
  undeafen,
  leave,
}

/// This is the address on the control when it was painted. In particular,
/// neither a delayed press nor a receipt can select the current chat.
typedef VoiceAction = ({
  MemberScope scope,
  int generation,
  int? interval,
  VoiceOp op,
  String? root,
  String? target,
  String? tenure,
  bool rejoin,
});

class CancelVoiceStart extends UiEvent {
  const CancelVoiceStart(this.seq);
  final int seq;
}

/// A release belongs to the press that opened the mic, even across a
/// pending permission request or replacement call.
class HoldMic extends UiEvent {
  HoldMic(this.action, {this.pointer});
  final VoiceAction action;
  final int? pointer;

  bool current(UiState s) =>
      action.generation == s.voice?.generation &&
      action.root == s.voice?.root &&
      action.scope == s.memberScope;
}

class ReleaseMic extends UiEvent {
  const ReleaseMic(this.hold);
  final HoldMic hold;
}

void _releaseMic(UiState s, HoldMic hold, List<Effect> effects) {
  if (s.micHold != hold) return;
  s.micHold = null;
  if (!hold.current(s)) return;
  if (s.control(VoiceOp.mute) case final mute?) {
    _voiceEvent(s, VoiceEvent(mute), effects);
  }
}

class VoiceEvent extends UiEvent {
  const VoiceEvent(this.action) : review = null;
  VoiceEvent.confirm(VoiceEvent question)
    : review = question,
      action = question.action;
  const VoiceEvent.dismiss() : this(null);
  final VoiceAction? action;
  final VoiceEvent? review;
}

extension VoiceControls on UiState {
  VoiceOp? get voicePending => _voiceRequest?.action.op;
  int? get cancellableStart =>
      voice?.phase == VoicePhase.idle && _voiceRequest?.cancel == false
      ? _voiceRequest?.seq
      : null;

  // The peer opens its capture gate only in Talking, for that mic request.
  bool get micOn =>
      voice?.phase == VoicePhase.talking &&
      voice?.output == true &&
      voicePending == null;

  VoiceAction? control(VoiceOp op, {String? dial, VoiceRoom? room}) {
    final call = voice;
    if (call == null) return null;
    room ??= call.room;
    final action = (
      scope: memberScope,
      generation: call.generation,
      interval: op == VoiceOp.unmute ? call.interval : null,
      op: op,
      root: room?.root ?? call.root,
      target: dial ?? room?.target,
      tenure: op == VoiceOp.moveHere ? room?.movable : null,
      rejoin: op == VoiceOp.join && room != null && room.root == call.rejoin,
    );
    return canPerformVoice(action) ? action : null;
  }

  bool canPerformVoice(VoiceAction a) {
    final call = voice;
    if (call == null ||
        a.generation != call.generation ||
        a.scope != memberScope ||
        coreStopped != null) {
      return false;
    }
    final phase = call.phase;
    final pending = voicePending;
    if (pending == a.op ||
        pending == VoiceOp.leave ||
        pending == VoiceOp.decline) {
      return false;
    }
    if (phase != VoicePhase.idle) {
      if (a.root != call.root) return false;
      // A malformed audience can never prevent closing a gate.
      if (a.op == VoiceOp.leave) return true;
      if (a.op == VoiceOp.decline) {
        return phase == VoicePhase.ringing && pending == null;
      }
      if (a.op == VoiceOp.mute) {
        return pending != VoiceOp.deafen &&
            (pending == VoiceOp.unmute ||
                phase == VoicePhase.talking ||
                phase == VoicePhase.preparing);
      }
      if (a.op == VoiceOp.deafen) {
        return phase == VoicePhase.listening ||
            phase == VoicePhase.preparing ||
            phase == VoicePhase.talking;
      }
    }
    if (pending != null ||
        voiceLink != VoiceLink.connected ||
        core.checkingBlocks ||
        memberScope.localAccount == null) {
      return false;
    }
    final target = a.target;
    if (target == null) return false;
    if (target == generalChannel.id) {
      if (!listed(target)) return false;
    } else if (!isDirectChat(target) || !canMessage(target.substring(1))) {
      return false;
    }
    if (a.op == VoiceOp.dial) return phase == VoicePhase.idle && a.root == null;
    final room = call.rooms[a.root];
    if (room == null || room.target != target) return false;
    if (phase == VoicePhase.idle) {
      if (a.op == VoiceOp.moveHere) {
        return a.tenure != null && a.tenure == room.movable;
      }
      return a.op == VoiceOp.join &&
          (a.rejoin ? a.root == call.rejoin : room.general) &&
          !room.full &&
          !room.members.any((m) => m.account == a.scope.localAccount);
    }
    if (a.op == VoiceOp.accept) {
      return phase == VoicePhase.ringing &&
          !room.general &&
          !room.full &&
          room.members.any((m) => '@${m.account}' == target);
    }
    if (!room.members.any((m) => m.endpoint == core.localEndpoint)) {
      return false;
    }
    return switch (a.op) {
      VoiceOp.unmute =>
        phase == VoicePhase.listening &&
            call.output &&
            !call.dialing &&
            (call.route == VoiceRoute.mono ||
                call.route == VoiceRoute.headphones) &&
            a.interval != null &&
            a.interval == call.interval,
      VoiceOp.undeafen => phase == VoicePhase.deafened,
      _ => false,
    };
  }
}

void _voiceEvent(UiState s, VoiceEvent event, List<Effect> effects) {
  final action = event.action;
  if (action == null) {
    s.voiceReview = null;
    s.voiceError = null;
    return;
  }
  if (!s.canPerformVoice(action)) return;
  if (action.op == VoiceOp.dial) {
    if (event.review == null) {
      s.voiceReview = event;
      s.voiceError = null;
      s.drawerOpen = false;
      return;
    }
    if (!identical(s.voiceReview, event.review)) return;
  }
  s.voiceError = null;
  s.voiceReview = null;
  if (action.op != VoiceOp.leave) s.drawerOpen = false;
  if (s._voiceRequest case final old?) s._supersededVoice.add(old.seq);
  s._voiceRequest = (seq: s.nextSeq, action: action, cancel: false);
  _send(
    s,
    effects,
    Command('voice', {
      'action': action.op == VoiceOp.moveHere ? 'move_here' : action.op.name,
      'generation': action.generation,
      'interval': ?action.interval,
      if (action.op == VoiceOp.dial) 'target': action.target,
      if (action.op == VoiceOp.moveHere) 'target': action.tenure,
      if (action.op == VoiceOp.join || action.op == VoiceOp.moveHere)
        'root': action.root,
    }),
  );
}

bool _voiceSnapshot(
  UiState s,
  Snapshot snap,
  List<Effect> effects, {
  required bool late,
}) {
  final seq = snap.seq;
  final superseded = s._supersededVoice.remove(seq);
  final pending = s._voiceRequest;
  final receipt = pending != null && pending.seq == seq;
  final previous = s.voice;
  if (!late) {
    final next = VoiceCall.read(snap);
    if (next == null ||
        !superseded &&
            (previous == null || next.generation >= previous.generation)) {
      s.voice = next;
      if (next == null && previous != null) {
        s.voiceError = previous.phase == VoicePhase.idle
            ? null
            : 'Call ended: audio stopped.';
      } else if (next != null && next.generation != previous?.generation) {
        s.voiceError = switch (next.ended) {
          'RunnerClosed' => 'Call ended: audio stopped.',
          'Replaced' when next.movedTo == null => 'Call ended on this device.',
          'Full' => 'That voice room is full.',
          'Refused' => 'Could not join the call.',
          'Expired' => 'The call timed out.',
          'AuthorityLost' => 'Voice access changed. Call ended.',
          'Disconnected' => 'Call disconnected.',
          _ => null,
        };
      }
    }
  }
  if (pending != null) {
    final current = s.voice;
    final action = pending.action;
    final obsolete =
        current == null ||
        s.memberScope != action.scope ||
        current.generation != action.generation;
    if (receipt || obsolete) {
      s._voiceRequest = null;
      if (!receipt) {
        s._supersededVoice.add(pending.seq);
      } else if (!obsolete && !late) {
        s.voiceError = snap.error;
      }
      // Only Join (including dial/move) and Invite can advance idle by
      // one. Never guess the new generation or decline a crossing invite.
      if (pending.cancel &&
          current != null &&
          current.generation == action.generation + 1 &&
          current.phase != VoicePhase.ringing &&
          current.phase != VoicePhase.idle &&
          s.memberScope == action.scope &&
          (action.root == null || action.root == current.root) &&
          (current.room == null || current.room!.target == action.target)) {
        _voiceEvent(s, VoiceEvent(s.control(VoiceOp.leave)), effects);
      }
    }
  }
  return receipt || superseded;
}
