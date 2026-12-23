import 'package:flutter/material.dart';
import 'package:flutter/gestures.dart' show kPrimaryButton;
import 'package:flutter/services.dart';

import '../core/protocol.dart'
    show VoicePhase, VoiceRoom, VoiceRoute, generalChannel;
import 'key_fence.dart' show usesGtk;
import 'model.dart';
import 'pane.dart' show Glyph;
import 'person_row.dart';
import 'store.dart';
import 'theme.dart';
import 'voice_audio.dart';

String _name(UiState s, String? target) => target == null
    ? 'Voice call'
    : target == generalChannel.id
    ? 'General'
    : s.networkAccountName(target.substring(1));

class RoomTile extends StatelessWidget {
  const RoomTile({super.key, required this.store, required this.room});
  final Store store;
  final VoiceRoom room;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final call = s.voice!;
    final move = s.control(VoiceOp.moveHere, room: room);
    final join = s.control(VoiceOp.join, room: room);
    final action = move ?? join;
    return Container(
      margin: const EdgeInsets.only(bottom: Lalia.gap),
      padding: const EdgeInsets.all(Lalia.gap),
      decoration: const BoxDecoration(
        color: Lalia.background,
        borderRadius: Lalia.tileCorners,
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(
            room.general
                ? 'General · ${room.members.length}/${room.limit}'
                : _name(s, room.target),
            style: const TextStyle(fontWeight: FontWeight.w600),
          ),
          if (room.general)
            Text(
              room.full ? 'Network · Room full' : 'Everyone in this network',
              style: const TextStyle(color: Lalia.textDim, fontSize: 13),
            ),
          for (final member in room.members)
            PersonRow(
              [
                member.endpoint == s.core.localEndpoint
                    ? 'You'
                    : s.memberName(member.endpoint),
                if (member.account == s.memberScope.localAccount &&
                    member.endpoint != s.core.localEndpoint)
                  'Other device'
                else if (s.core.dmBlocked(member.account))
                  'Blocked',
              ].join(' · '),
              maxLines: null,
              style: const TextStyle(fontSize: 14, color: Lalia.textDim),
            ),
          if (action != null)
            Semantics(
              identifier: 'voice:${action.op.name}:${room.root}',
              container: true,
              key: ValueKey(action),
              child: TextButton(
                onPressed: () => store.dispatch(VoiceEvent(action)),
                child: Text(
                  move != null
                      ? 'Move here muted'
                      : call.rejoin == room.root
                      ? 'Rejoin muted'
                      : 'Join muted',
                ),
              ),
            ),
        ],
      ),
    );
  }
}

/// A hold is separate from persistent Unmute. Release the same press on
/// pointer cancellation, key up or keyboard focus loss, even during setup.
class _PushToTalk extends StatelessWidget {
  const _PushToTalk(this.store, {super.key});
  final Store store;

  @override
  Widget build(BuildContext context) {
    final action = store.state.control(VoiceOp.unmute);
    final held = store.state.micHold != null;
    void start(int? pointer) {
      if (action != null) store.dispatch(HoldMic(action, pointer: pointer));
    }

    void stop(int? pointer) {
      if (store.state.micHold case final hold? when hold.pointer == pointer) {
        store.dispatch(ReleaseMic(hold));
      }
    }

    return Semantics(
      identifier: 'voice:ptt',
      container: true,
      button: true,
      toggled: held,
      child: Focus(
        onFocusChange: (focused) {
          if (!focused) stop(null);
        },
        onKeyEvent: (_, event) {
          if (event.logicalKey != LogicalKeyboardKey.space) {
            return KeyEventResult.ignored;
          }
          if (event is KeyDownEvent && !event.synthesized) start(null);
          if (event is KeyUpEvent) stop(null);
          return KeyEventResult.handled;
        },
        child: Builder(
          builder: (context) => MouseRegion(
            cursor: SystemMouseCursors.click,
            child: Listener(
              behavior: HitTestBehavior.opaque,
              onPointerDown: (e) {
                if (e.buttons == kPrimaryButton) start(e.pointer);
              },
              onPointerCancel: (e) => stop(e.pointer),
              onPointerUp: (e) => stop(e.pointer),
              child: Container(
                padding: const EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: 8,
                ),
                decoration: BoxDecoration(
                  borderRadius: BorderRadius.circular(Lalia.radius),
                  color: held ? Lalia.accent : Lalia.panel,
                  border: Border.all(
                    color: Focus.of(context).hasFocus
                        ? Lalia.accent
                        : Lalia.line,
                  ),
                ),
                child: Text(
                  held ? 'Release to mute' : 'Hold to talk',
                  style: TextStyle(
                    color: held ? Lalia.background : Lalia.text,
                    fontSize: 13,
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

Widget _roster(BuildContext context, Store store, VoiceRoom room) {
  final s = store.state;
  final generation = s.voice?.generation;
  final scope = s.memberScope;
  return MenuAnchor(
    key: ValueKey((scope, generation, room.root)),
    alignmentOffset: Offset(
      0,
      MediaQuery.sizeOf(context).width < 720 ? 36 : 12,
    ),
    builder: (_, controller, _) => Semantics(
      identifier: 'voice:participants',
      label: 'Participants',
      container: true,
      expanded: controller.isOpen,
      child: TextButton.icon(
        onPressed: controller.isOpen ? controller.close : controller.open,
        icon: const Glyph(Icons.people_outline, size: 18),
        label: Text('${room.members.length}'),
      ),
    ),
    menuChildren: [
      for (final member in room.members)
        MenuItemButton(
          key: ValueKey(member),
          onPressed:
              s.canMessage(member.account) && (s.dialog == null || s.inFriends)
              ? () {
                  final current = store.state;
                  if (current.memberScope != scope ||
                      current.voice?.generation != generation ||
                      current.voice?.root != room.root ||
                      current.voice?.room?.members.contains(member) != true ||
                      !current.canMessage(member.account)) {
                    return;
                  }
                  if (current.inFriends) {
                    store.dispatch(MessageMember(scope, member.account));
                  } else if (current.dialog == null) {
                    store.dispatch(SelectChat('@${member.account}'));
                  }
                }
              : null,
          trailingIcon:
              s.canMessage(member.account) && (s.dialog == null || s.inFriends)
              ? const Glyph(
                  Icons.chat_bubble_outline,
                  size: 16,
                  semanticLabel: 'Message',
                )
              : null,
          child: Text(
            [
              member.endpoint == s.core.localEndpoint
                  ? 'You'
                  : s.memberName(member.endpoint),
              if (s.core.dmBlocked(member.account))
                'Blocked'
              else if (member.endpoint != s.core.localEndpoint && !member.ready)
                'Not connected to voice',
            ].join(' · '),
          ),
        ),
    ],
  );
}

/// Outside both Chat and Friends. Incoming calls never take keyboard focus.
class VoiceBar extends StatelessWidget {
  const VoiceBar({super.key, required this.store});
  final Store store;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final call = s.voice;
    final room = call?.room;
    final review = s.voiceReview?.action;
    final pending = s.voicePending;
    final name = _name(s, room?.target);
    final idle = call == null || call.phase == VoicePhase.idle;
    final buttons = <Widget>[];
    void button(String label, VoiceAction action, {bool danger = false}) {
      final event = action.op == VoiceOp.dial
          ? VoiceEvent.confirm(s.voiceReview!)
          : VoiceEvent(action);
      final icon = switch (action.op) {
        VoiceOp.mute => Icons.mic,
        VoiceOp.unmute => Icons.mic_off_outlined,
        VoiceOp.deafen => Icons.headphones,
        VoiceOp.undeafen => Icons.headset_off,
        VoiceOp.leave => Icons.call_end,
        _ => null,
      };
      final color = danger ? Lalia.danger : Lalia.accent;
      void press() => store.dispatch(event);
      buttons.add(
        Semantics(
          identifier: 'voice:${action.op.name}',
          container: true,
          key: ValueKey(event.review ?? action),
          child: icon == null
              ? TextButton(
                  style: TextButton.styleFrom(foregroundColor: color),
                  onPressed: press,
                  child: Text(label),
                )
              : IconButton(
                  tooltip: label,
                  onPressed: press,
                  color: danger || (s.micOn && action.op == VoiceOp.mute)
                      ? color
                      : Lalia.text,
                  icon: Glyph(icon, size: 20),
                ),
        ),
      );
    }

    void offer(VoiceOp op, String label, {bool danger = false}) {
      if (s.control(op) case final action?) {
        button(label, action, danger: danger);
      }
    }

    String status;
    if (call == null) {
      if (s.voiceError == null) return const SizedBox.shrink();
      status = s.voiceError!;
    } else if (review != null) {
      final general = review.target == generalChannel.id;
      status = general
          ? 'General · Anyone in this network can join. You start muted.'
          : 'Call ${_name(s, review.target)}? Only your two accounts can join. You start muted.';
      button(general ? 'Start room' : 'Call', review);
    } else if (idle) {
      if (s.voiceError != null) {
        status = s.voiceError!;
      } else if (pending != null) {
        if (s.cancellableStart case final seq?) {
          status = 'Connecting · Muted';
          buttons.add(
            Semantics(
              identifier: 'voice:cancel',
              container: true,
              key: ValueKey(seq),
              child: TextButton(
                onPressed: () => store.dispatch(CancelVoiceStart(seq)),
                child: const Text('Cancel'),
              ),
            ),
          );
        } else {
          status = 'Cancelling call…';
        }
      } else if (call.movedTo != null) {
        status = 'Call moved to your other device';
        if (call.rooms[call.rejoin] case final back?) {
          status += ' · ${_name(s, back.target)}';
          if (s.control(VoiceOp.join, room: back) case final join?) {
            button('Rejoin muted', join);
          }
        }
      } else {
        return const SizedBox.shrink();
      }
    } else if (call.phase == VoicePhase.ringing && pending == null) {
      status = 'Incoming call · $name';
      offer(VoiceOp.accept, 'Answer muted');
      offer(VoiceOp.decline, 'Decline', danger: true);
    } else {
      final route = call.output && call.phase != VoicePhase.suspended
          ? call.route
          : null;
      final phase = switch (call.phase) {
        _ when pending == VoiceOp.leave || pending == VoiceOp.decline =>
          'Ending call…',
        _ when pending == VoiceOp.mute => 'Muting…',
        _ when pending == VoiceOp.deafen => 'Deafening…',
        _ when pending == VoiceOp.unmute => 'Starting microphone…',
        _ when call.dialing && call.phase == VoicePhase.listening =>
          'Calling · Muted',
        VoicePhase.listening when route == VoiceRoute.listenOnly =>
          'Listen only · Muted',
        VoicePhase.listening =>
          call.output ? 'Muted' : 'Starting audio · Muted',
        VoicePhase.preparing => 'Starting microphone…',
        VoicePhase.talking => s.micOn ? 'Mic on' : 'Checking microphone…',
        VoicePhase.suspended => 'Audio interrupted · Muted',
        VoicePhase.deafened => 'Deafened',
        _ => 'Connecting · Muted',
      };
      status = [
        name,
        phase,
        if (route == VoiceRoute.unknown) 'Audio route unknown',
        if (room?.general == true && room!.full) 'Room full',
        ?s.voiceError,
      ].join(' · ');
      if (room != null) buttons.add(_roster(context, store, room));
      if (s.micHold != null || s.control(VoiceOp.unmute) != null) {
        buttons.add(
          _PushToTalk(
            store,
            key: ValueKey((s.memberScope, call.root, call.generation)),
          ),
        );
      }
      offer(VoiceOp.mute, 'Mute');
      offer(VoiceOp.unmute, 'Unmute');
      offer(VoiceOp.deafen, 'Deafen');
      offer(VoiceOp.undeafen, 'Undeafen');
      offer(VoiceOp.leave, 'Leave', danger: true);
    }
    if (review != null || idle && s.voiceError != null) {
      buttons.add(
        Semantics(
          identifier: review == null ? 'voice:dismiss' : 'voice:cancel',
          container: true,
          key: ValueKey(s.voiceReview ?? s.voiceError),
          child: TextButton(
            onPressed: () => store.dispatch(const VoiceEvent.dismiss()),
            child: Text(review == null ? 'Dismiss' : 'Cancel'),
          ),
        ),
      );
    }
    Widget controls(Widget? audio, String? notice) => SingleChildScrollView(
      // Start at Mute and Leave even if a long route notice fills the bar.
      reverse: true,
      child: Wrap(
        alignment: WrapAlignment.spaceBetween,
        spacing: Lalia.gap,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          Semantics(
            identifier: 'voice-status',
            container: true,
            liveRegion: true,
            child: Text(
              notice == null ? status : '$status · $notice',
              style: TextStyle(
                color: s.micOn ? Lalia.accent : Lalia.text,
                fontSize: 14,
                fontWeight: FontWeight.w500,
              ),
            ),
          ),
          Wrap(
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [...buttons, ?audio],
          ),
        ],
      ),
    );
    final selectable =
        call != null &&
        call.output &&
        room != null &&
        !idle &&
        call.phase != VoicePhase.ringing &&
        call.phase != VoicePhase.suspended &&
        pending != VoiceOp.leave &&
        (call.route == VoiceRoute.mono || call.route == VoiceRoute.headphones);
    // Closing the call increments the peer generation. A device-list
    // failure belongs only to the generation that actually opened audio.
    final failed =
        idle && call?.ended == 'RunnerClosed' && s.voiceError != null;
    return Material(
      color: Lalia.panelRaised,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: Lalia.gap, vertical: 2),
        child:
            usesGtk &&
                call != null &&
                review == null &&
                (failed || !idle && call.phase != VoicePhase.ringing)
            ? VoiceAudio(
                key: ValueKey((
                  s.memberScope,
                  call.generation,
                  call.root,
                  selectable,
                )),
                generation: call.generation - (failed ? 1 : 0),
                route: call.route,
                selectable: selectable,
                controls: controls,
              )
            : controls(null, null),
      ),
    );
  }
}
