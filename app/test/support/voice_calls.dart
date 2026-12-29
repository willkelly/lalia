/// What voice must be on two real devices after what people did there. It
/// knows the deeds and the link, and nothing of the app.
library;

import 'dart:math' show max;

import 'screen_model.dart' show Deed, Held;
import 'voice_model.dart';

/// Where the film of a room is for all: from [positionMs] at [atMs].
typedef FilmStep = ({
  int count,
  String by,
  int join,
  bool playing,
  int positionMs,
  int atMs,
  int speed,
});

const filmStart = (
  count: 0,
  by: '',
  join: 0,
  playing: false,
  positionMs: 0,
  atMs: 0,
  speed: 1000,
);

/// A film that was posted with a message.
class Posted {
  Posted(this.line, this.name, this.lengthMs);
  final Deed line;
  final String name;
  final int lengthMs;

  int placeAt(FilmStep s, int now) {
    final on = s.playing && now > s.atMs ? (now - s.atMs) * s.speed ~/ 1000 : 0;
    final at = s.positionMs + on;
    return at < lengthMs ? at : lengthMs;
  }
}

/// Voice on one device.
class Caller {
  Caller(this.name, this.member, this.device, this.held, Chats chats)
    : screen = VoiceScreen(chats, archived: held.archived);
  final String name, member, device;

  /// The messages that I have.
  final Held held;

  /// The film of my room, and where I stand if I paused for myself.
  FilmStep step = filmStart;
  int? pausedAt;

  /// I am where my other device was, and it tells its clock also after it has
  /// left. Only if we met in there, it can leave before I know of its film:
  /// then mine is as it was here.
  ({FilmStep taken, FilmStep? lost})? brought;

  /// My player failed, and I have not tried again.
  var broken = false;

  /// What is on the screen there, and the switches.
  VoiceScreen screen;

  /// Where I hear others, by member. Kept over a restart.
  final own = <String, int>{};

  /// The chat whose voice I am in, and since when.
  String? place;
  var since = 0;
  var way = Way.speak;

  /// My own mute, which the next join keeps, and the one that counts now.
  var muted = false, _mutedNow = false;
  var pressed = false;

  /// Which opening of the microphone this is, and in which join it came.
  var _openings = 0;
  int? _openIn;
  var _joins = 0, _notices = 0;
  (int, String?)? _notice;

  /// Why my microphone is closed, until I try again or leave.
  Unheard? unheard;

  /// The microphone that the worker named last in this join.
  String? microphone;

  /// The one rule: whether the microphone is open.
  bool get open =>
      place != null &&
      unheard == null &&
      (way == Way.hold ? pressed : !_mutedNow);

  /// A key opens it in spite of a mute.
  bool get mutedHere => unheard != null || way != Way.hold && _mutedNow;

  void leave() {
    place = null;
    step = filmStart;
    pausedAt = null;
    brought = null;
    broken = false;
    pressed = false;
    _mutedNow = muted;
    unheard = null;
    microphone = null;
  }

  /// The app was ended. The switches, the places, the way and my own mute
  /// stay.
  void restarted() {
    leave();
    _notice = null;
    _notices = 0;
    final before = screen;
    screen = VoiceScreen(screen.chats, archived: held.archived)
      ..on.clear()
      ..on.addAll(before.on)
      ..chooseNoise(before.noise);
  }
}

class Calls {
  Calls(this.callers);
  final List<Caller> callers;

  /// The films of all messages, by place.
  final films = <String, Posted>{};

  /// Whether the message with this film is on the device, and whole.
  bool knows(Caller c, String place) {
    final line = films[place]!.line;
    if (c.held.damaged.contains(line)) return false;
    // While linked, what one device holds is on its way to the other.
    // An erase travels too, even though it leaves no line on the screen.
    final there = [
      for (final d in linked ? callers : [c])
        if (d.held.knows(line)) d.held,
    ];
    return there.isNotEmpty && there.every((held) => held.text(line) != null);
  }

  /// Somebody presses for all in the room of [c], in this [join] of theirs.
  void press(Caller c, int join, FilmStep Function(FilmStep now) next) {
    final step = next(c.step);
    c.brought = null;
    c.step = (
      // Starting a film goes before bringing one that stands.
      count: max(c.step.count, step.playing ? 1 : 0) + 1,
      by: c.device,
      join: join,
      playing: step.playing,
      positionMs: step.positionMs,
      atMs: step.atMs,
      speed: step.speed,
    );
    settle();
  }

  bool get linked => _linked;
  var _linked = true;

  /// Those who are in a call now joined while they could not reach each other.
  var _met = false;
  set linked(bool now) {
    _met = now && !_linked;
    _linked = now;
  }

  Caller _other(Caller c) => callers.firstWhere((o) => o != c);

  void join(Caller c, String chat, int now) {
    c.screen.ask('join $chat');
    if (c.place == chat) return;
    // A move takes along who is muted, and a microphone that failed.
    final mutedNow = c.place == null ? c.muted : c._mutedNow;
    final unheard = c.unheard;
    c
      ..leave()
      .._mutedNow = mutedNow
      ..unheard = unheard
      ..place = chat
      ..since = now
      .._joins += 1;
    settle();
  }

  void leave(Caller c) {
    c.screen.ask('leave');
    c.leave();
    settle();
  }

  /// A press begins.
  void talk(Caller c) {
    c.screen.hold('key');
    if (c.way != Way.hold) return;
    c
      ..unheard = null
      ..pressed = true;
    settle();
  }

  /// The press ends, by the hand or because nobody is at the window.
  void hush(Caller c) {
    c.screen.letGo();
    c.pressed = false;
    settle();
  }

  /// In the two ways without a press.
  void mute(Caller c, {required bool on}) {
    c.screen.ask('${on ? 'mute' : 'unmute'} ${c._joins}');
    c
      ..muted = on
      .._mutedNow = on;
    if (!on) c.unheard = null;
    settle();
  }

  /// The worker of an open microphone says whether it encodes.
  void speak(Caller c, {required bool on}) =>
      c.screen.hearSent(c._openings, on: on);

  /// The open microphone is gone, or was taken away.
  void fail(Caller c, Unheard why) {
    c
      ..pressed = false
      ..unheard = why
      .._notice = (++c._notices, null);
    settle();
  }

  /// The system took [name] for the microphone. The first one is no news.
  void use(Caller c, String name) {
    if (c.microphone != null && c.microphone != name) {
      c.screen.notice = 'Now using $name.';
    }
    c.microphone = name;
  }

  void choose(Caller c, Way way) {
    c.screen.choose(way);
    // Another way opens the microphone anew, and what the worker said about the
    // old opening counts no more.
    if (c.way != way) c._openIn = null;
    c
      ..way = way
      ..pressed = false;
    settle();
  }

  /// Somebody who starts again and joins can press as often as before. Then
  /// the press in the later join is the later one.
  static bool _later(FilmStep a, FilmStep b) {
    final order = [
      a.count.compareTo(b.count),
      a.by.compareTo(b.by),
      a.join.compareTo(b.join),
    ];
    return order.firstWhere((n) => n != 0, orElse: () => 0) > 0;
  }

  /// Everybody hears of it. One person is in one place: while linked, the
  /// device that joined last.
  void settle() {
    final [a, b] = callers;
    final before = {for (final c in callers) c: c.step};
    if (linked && a.place == b.place) {
      // The later step counts for both. A person takes it along to their
      // other device.
      a.step = b.step = _later(a.step, b.step) ? a.step : b.step;
    }
    if (linked && a.member == b.member && a.place != null && b.place != null) {
      final moved = a.since > b.since ? b : a;
      final to = _other(moved);
      if (moved.place == to.place && to.step != before[to]) {
        to.brought = (taken: to.step, lost: _met ? before[to] : null);
      }
      moved
        ..leave()
        .._notice = (++moved._notices, 'Voice moved to your other device.');
    }
    for (final c in callers) {
      if (!isFilm(c.place) || knows(c, c.place!)) continue;
      c
        ..leave()
        .._notice = (++c._notices, 'The video was deleted.');
    }
    _met = false;
    for (final c in callers) {
      final openIn = c.open ? c._joins : null;
      if (openIn != null && openIn != c._openIn) c._openings++;
      c._openIn = openIn;
      c.screen.tell(told(c));
    }
  }

  /// What the core of [c] must say once all has arrived.
  Told told(Caller c) {
    final other = _other(c);
    // The core places only the people in my own call.
    final near = c.place != null && c.place == other.place;
    return (
      mine: switch (c.place) {
        null => null,
        final place => (
          join: c._joins,
          place: place,
          mic: c.open ? Mic.on : Mic.off,
          // Counted here. The node has numbers of its own.
          opening: c.open ? c._openings : null,
          unheard: c.unheard,
          muted: c.mutedHere,
          sound: Sound.running,
          share: null,
          shareSound: null,
        ),
      },
      people: {
        ?(linked ? other.place : null): [
          Person(
            other.name,
            member: other.member,
            mic: other.open,
            muted: other.mutedHere,
            sign: other.broken
                ? 'Cannot play it'
                : other.pausedAt == null
                ? null
                : 'Paused for themselves',
          ),
        ],
      },
      volumes: const {},
      // The first one to come is in the middle.
      places: {
        other.member: (
          near ? c.own[other.member] ?? 0 : 0,
          near && c.own.containsKey(other.member),
        ),
      },
      notice: c._notice,
      way: c.way,
      muted: c.muted,
    );
  }
}
