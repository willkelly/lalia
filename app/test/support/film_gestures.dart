import 'dart:io';
import 'dart:math' show max;

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart' show booleans;
import 'package:lalia/core/frb/api.dart' show FeatureDto, FileKeyDto;
import 'package:lalia/core/frb/api/files.dart' show doWantFile;
import 'package:lalia/core/player_device.dart' show SoundTrack, SubtitleTrack;
import 'package:lalia/core/protocol.dart' show FileUseState, PlaceData, Row;
import 'package:lalia/core/voice.dart';
import 'package:lalia/ui/film.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/message_file.dart' show FileName, MessageFile;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart' show ComposerBar;

import 'app.dart';
import 'chat_gestures.dart' show writable;
import 'film_player.dart' show PictureKeeps, filmMs, hideFilm, pictureKeys;
import 'profiles.dart' show storeSql;
import 'screen_devices.dart';
import 'screen_world.dart';
import 'voice_calls.dart';
import 'voice_gestures.dart';
import 'voice_model.dart' show chatOf, filmPlace, isFilm;
import 'voice_on.dart' show plain, pressJoin, textsIn;

/// All that people do with films that they watch together. A film comes with
/// an ordinary message, so all that is done to messages is done to it too.
/// The people in its room are in voice, which [voice] looks at.
class FilmGestures extends ScreenFeature {
  FilmGestures(this.voice);
  final VoiceGestures voice;
  final _together = PictureKeeps(), _ownFilm = PictureKeeps();

  Map<String, Posted> _films(World w) => voice.calls(w).films;

  /// The films in the chat that is open, as far as this device has them.
  List<String> _here(World w, Device d) => [
    for (final MapEntry(key: place, value: film) in _films(w).entries)
      if (film.line.chat == d.chat &&
          voice.calls(w).knows(voice.caller(d), place))
        place,
  ];

  static PostedFilm _id(String place) {
    final [_, chat, item] = place.split('\n');
    return (chat, item, 0);
  }

  /// The other device of the same person was there before, and its place came
  /// along.
  static const broughtPlaying = 'bring a film that plays';
  @override
  List<String> get ends => const [broughtPlaying];

  final _tracks = <String, List<SoundTrack>>{};

  List<SoundTrack> _drawTracks(World w) {
    final wantsSound = [
      w.window,
      w.other,
    ].any((d) => w.wants(d, _sound.name) || w.wants(d, _decoder.name));
    final languages = [('en', 'English'), ('ja', 'Japanese'), ('de', 'German')];
    final (first, one) = w.pick(languages);
    final (second, two) = w.pick(
      languages.where((l) => l.$1 != first).toList(),
    );
    final count = w.pick([
      if (!wantsSound) ...[0, 1],
      2,
      3,
      4,
    ]);
    return [
      if (count > 0) SoundTrack(1, language: first, name: one, isDefault: true),
      if (count > 1)
        SoundTrack(
          2,
          language: second,
          name: two,
          title: w.pick([null, '', 'A\n\u202E${"b" * 100}']),
        ),
      if (count > 2)
        SoundTrack(3, title: 'Commentary', language: second, commentary: true),
      if (count > 3) const SoundTrack(4, playable: false, format: 'ALAC'),
    ];
  }

  /// What the draws alone can miss for a whole run, because it needs so many
  /// deeds in this order. A history that wants it can begin with them. That
  /// only makes sure the row is reached, by the one shortest way; the other
  /// ways in are for the draws.
  @override
  Future<void> opened(World w) async {
    _language.clear();
    _choice.clear();
    _subtitles.clear();
    _tracks.clear();
    for (final d in [w.window, w.other]) {
      d.player.subtitles = const [
        SubtitleTrack(1, language: 'en', name: 'English'),
      ];
    }
    for (final d in [w.window, w.other]) {
      final plays = [_post, _watch, _pauseAll];
      for (final (row, by, before, last) in [
        if (!w.two)
          // Joining from the message can have brought the playing film
          // already, without anyone using Join in the side list.
          (
            w.wants(d, _bring.name) ? _bring.name : broughtPlaying,
            w.across(d),
            plays,
            _bring,
          ),
        (_away.name, d, [_post, _watch], _away),
        if (d is Windowed && !d.held.narrow)
          (_input.name, d, [_post, _watch, _hide], _show),
        (_show.name, d, [_post, _watch, _hide], _show),
        for (final one in [_sound, _decoder, _captions])
          if (w.wants(d, one.name))
            (
              one.name,
              d,
              [...plays, if (w.tc.draw(booleans())) _pauseMine],
              one,
            ),
        for (final one in [_alone, _mineForAll])
          (one.name, d, [...plays, _pauseMine], one),
      ]) {
        if (!w.wants(d, row) || !w.tc.draw(booleans())) continue;
        for (final deed in before) {
          await w.act(deed, by);
        }
        return w.act(last, d);
      }
    }
  }

  bool _watches(World w, Device d) => isFilm(voice.caller(d).place);
  static RoomFilm _room(Device d) => d.store.film! as RoomFilm;

  @override
  List<String>? words(Device d, Row row) => null;

  static String _step(
    int count,
    String by,
    int join,
    bool playing,
    int speed,
  ) => count == 0
      ? 'nobody pressed'
      : 'press $count by $by in $join: ${playing ? 'plays' : 'stands'} at $speed';

  /// Until the core has told what everybody pressed, and my player is open.
  @override
  String? awaits(Device d) {
    final me = voice.caller(d), told = d.core.newestVoice;
    if (d.world.linked && d.core.opening.isNotEmpty) {
      return 'the answer to open ${d.core.opening}';
    }
    // The name comes from the message, after the room.
    for (final film in {...?told?.films.keys, ?told?.film}) {
      if (voice.calls(d.world).knows(me, filmPlace(film.$1, film.$2)) &&
          !told!.filmNames.containsKey(film)) {
        return 'the name of a film';
      }
    }
    // While the answers are held back only the core can see a file that
    // just came. After release, quiet waits for the screen to see it too.
    for (final place in _films(d.world).keys) {
      final key = (d, place);
      final wanted = _wanted(d, place);
      final opening = d.core.opening.contains(_id(place));
      if (!wanted && !opening && _watching.contains(key)) {
        // The end of the watch and the last bytes can race. Look at the
        // durable bytes independently of what the window says, also when
        // the person has gone to another chat.
        final (chat, item, part) = _id(place);
        final row = storeSql(
          d.dir,
          'SELECT 1 + EXISTS(SELECT 1 FROM file_bytes b WHERE '
          'b.hash=f.hash AND b.chat=f.chat AND b.whole AND b.reached=f.size) '
          "FROM files f WHERE chat=X'${d.world.idOf(chat)}' AND feature=0 "
          "AND item=X'$item' AND part=$part",
        );
        if (row == 1) return 'no unfinished watch-only file for $place';
        // We miss a file that became whole only as we left and was lost
        // before this first look.
        if (row == 2) _came.add(key);
        _watching.remove(key);
      }
      // Of a chat that is not open the core tells no files.
      if (_id(place).$1 != d.store.state.activeChat ||
          !voice.calls(d.world).knows(me, place)) {
        continue;
      }
      final snapshot = d.core.holds
          ? d.core.inner.adapterState.lastSnapshot
          : d.store.state.core;
      final state = snapshot.fileUses
          ?.where((use) => (use.chat, use.item, use.part) == _id(place))
          .firstOrNull
          ?.state;
      final has = _has(d, place);
      if (!has && !wanted) {
        // Until the last open answers, its request may still be there.
        if (opening && state == FileUseState.nobodyOnline) continue;
        if (snapshot.fileUses == null || state != null) {
          return 'no file use for the film $place, got $state';
        }
        continue;
      }
      if (!(d.world.linked || has
          ? state?.isHere ?? false
          : state == FileUseState.nobodyOnline)) {
        final here = snapshot.fileUses?.map(
          (use) => '${use.chat} ${use.item} ${use.state.name}',
        );
        return 'the file of the film $place, not ${here?.toList()}';
      }
    }
    if (!isFilm(me.place)) return null;
    final here = told?.mine, mine = here?.film;
    if (here == null || mine == null) return 'the room of the film';
    final have = mine.step;
    final now = _step(
      have.count.toInt(),
      have.byHex,
      have.join.toInt(),
      have.playing,
      have.speedMilli,
    );
    String said(FilmStep s) => _step(s.count, s.by, s.join, s.playing, s.speed);
    if (me.brought case final b? when mine.waits == null) {
      if (now == said(b.taken)) {
        me
          ..step = b.taken
          ..brought = null;
        if (b.taken.playing) d.world.ended(d, broughtPlaying);
      } else if (b.lost case final lost? when now == said(lost)) {
        me.step = lost;
      }
    }
    final want = said(me.step);
    if (mine.waits != null || now != want) {
      final voice = d.core.newestVoice!;
      return '$want, it is $now, waits for ${mine.waits?.name}, together with '
          '${[for (final p in voice.films.values.expand((all) => all)) p.name]}';
    }
    _placed(d, here.join, mine.withinUs);
    final film = d.store.film;
    final open = me.broken || film?.surface != null;
    return open || !d.world.linked && !_has(d, me.place!) ? null : 'the film';
  }

  /// The files that came to a device from the other one.
  final _came = <(Device, String)>{};
  bool _has(Device d, String place) =>
      _poster[place] == d || _came.contains((d, place));

  /// The model of voice settles departures, including a later join on
  /// another device. Only Get keeps a wish after leaving the room.
  bool _wanted(Device d, String place) =>
      voice.caller(d).place == place || _get.contains((d, place));

  final _watching = <(Device, String)>{}, _get = <(Device, String)>{};

  /// Ask for the file itself, without saving outside the test profile.
  Future<void> getFilm(Device d) async {
    final place = _here(d.world, d).single;
    final (chat, item, part) = _id(place);
    d.world.note('${d.name}: Get the film');
    final found = await d.world.tester.runAsync(
      () => doWantFile(
        sessionId: d.core.inner.opened.sessionId,
        key: FileKeyDto(
          chatIdHex: d.world.idOf(chat),
          feature: FeatureDto.chat,
          item: item,
          part_: part,
        ),
      ),
    );
    expect(found, isTrue);
    _get.add((d, place));
    await d.world.quiet();
  }

  /// One person can have two devices.
  final _poster = <String, Device>{};

  @override
  void restarted(Device d) {
    d.player.die();
  }

  /// A press is for a moment that comes, and a player needs time to be there.
  @override
  Future<void> rest(World w) async {
    for (final d in [w.window, w.other]) {
      if (w.linked) {
        for (final place in _films(w).keys) {
          if (_wanted(d, place)) {
            _came.add((d, place));
            _watching.remove((d, place));
          }
        }
      }
      if (_watches(w, d)) continue;
      d.held
        ..panes.remove(filmPane)
        ..filmAway = false;
    }
    if (![w.window, w.other].any((d) => _watches(w, d))) return;
    await w.tester.pump(const Duration(seconds: 1));
    await w.quiet();
    await w.tester.pump(const Duration(seconds: 1));
    await w.quiet();
  }

  /// The step that a device has, in which join, and how far from the true
  /// place its film can be, in milliseconds of the film. A link compares two
  /// clocks no better than by half the way of its answer, and says so. Whoever
  /// tells the step on, or presses from where they are, adds that to mine.
  /// The join is null until the core has told it.
  final _off = <Device, ({FilmStep step, BigInt? join, int ms})>{};

  /// The same for where a device has paused for itself.
  final _pausedOff = <Device, int>{};

  int _offMs(Device d) => _off[d]?.ms ?? 0;

  /// Half the longest way that placed a film in this run of the tests. With a
  /// large one the histories say little about where a film is.
  static var mostUs = 0;

  void _placed(Device d, BigInt join, int withinUs) {
    final step = voice.caller(d).step, had = _off[d];
    if (had?.step == step && had?.join == join) return;
    // Pressed as I came.
    if (had != null && had.step == step && had.join == null) {
      _off[d] = (step: step, join: join, ms: had.ms);
      return;
    }
    // The core takes no answer that was longer than a second on its way.
    expect(withinUs, inInclusiveRange(0, 500000));
    mostUs = max(mostUs, withinUs);
    // Nobody has pressed anything: it stands at the start.
    var ms = 0;
    if (step.count > 0) {
      final from = _off[d.world.across(d)];
      if (from?.step != step) fail('Nobody told ${d.name} the step $step.');
      // The app counts from a whole millisecond.
      ms = from!.ms;
      if (step.playing) {
        ms += ((withinUs / 1000 + 1) * step.speed / 1000).ceil();
      }
    }
    _off[d] = (step: step, join: join, ms: ms);
  }

  /// A player that is no further from the others is left alone.
  static const _nearMs = 500;
  final _language = <Device, String>{};
  final _choice = <MyFilm, int>{};
  final _subtitles = <MyFilm, int>{};

  @override
  Map<String, Object?> shown(Device d) {
    expect(d.player.wrong.all, isEmpty);
    final me = voice.caller(d), film = d.store.film;
    // A pane laid out behind a dialog has no node in the semantics tree.
    // Measure its widgets there; elsewhere require the screen reader's IDs.
    Finder inPane(String id) => d.store.state.dialog == null
        ? byId(id)
        : find.byWidgetPredicate(
            (w) => w is Semantics && w.properties.identifier == id,
            description: id,
          );

    expect(
      d.store.state.channelPrefs.filmSound,
      _language[d],
      reason: 'local language',
    );
    if (film != null && film.surface != null) {
      final deck = d.player.decks.values.single;
      final tracks = d.player.tracks.where(
        (t) => t.playable && !deck.skip.contains(t.number),
      );
      final preferred = tracks.where(
        (t) => !t.commentary && t.language == _language[d],
      );
      final number =
          _choice[film] ??
          (preferred.firstOrNull ?? tracks.firstOrNull)?.number;
      expect(film.surface!.sound, number, reason: 'track playing on ${d.name}');
      if (_subtitles[film] case final chosen?) {
        expect(
          film.subtitles.number,
          chosen,
          reason: 'my choice survives a new player',
        );
      }
    }
    if (d is Windowed && d.held.showsFilm) {
      if (film?.surface case final surface?) {
        // The people of a room stand above the picture.
        (film is RoomFilm ? _together : _ownFilm).check(
          d.tester,
          surface.width / surface.height,
          d.world.history.lastOrNull ?? 'the start',
          findId: inPane,
        );
      }
    }
    return {
      'the film': switch (film) {
        null => null,
        RoomFilm() => (
          name: film.name,
          phase: film.phase.name,
          runs: film.runs,
          speed: film.speed,
          pausedForMe: film.pausedForMe,
          all: _near(film.roomMs, _place(d), _offMs(d)),
          mine: _near(
            film.positionMs,
            me.pausedAt ?? _place(d),
            (me.pausedAt == null ? _offMs(d) : _pausedOff[d]!) +
                _nearMs * film.speed / 1000,
          ),
        ),
        _ => 'alone in ${film.name}',
      },
      'the place of the film': [
        if (d.store.state.visible(filmPane)) 'its pane',
        if (d.store.state.filmHidden) 'the small bar',
      ],
      if (d is Windowed)
        'the picture and the small bar': [
          inPane('film-picture').evaluate().length,
          byId('film-show').evaluate().length,
        ],
      if (d is Windowed && !d.covered)
        for (final place in _here(d.world, d))
          'the row of ${_films(d.world)[place]!.name}': [
            // Its middle can be missing where the row is narrow.
            d.tester
                .widget<FileName>(
                  find.descendant(
                    of: _row(d, place),
                    matching: find.byType(FileName),
                  ),
                )
                .name,
            for (final words in textsIn(_row(d, place)).skip(1)) plain(words),
          ],
    };
  }

  int _place(Device d) {
    final me = voice.caller(d);
    final film = _films(d.world)[me.place];
    return film == null ? 0 : film.placeAt(me.step, d.world.screenNow);
  }

  static Object _near(int have, int want, num ms) =>
      (have - want).abs() <= ms ? 'in place' : (have, want, 'at most $ms');

  @override
  Map<String, Object?> expected(Device d) {
    final me = voice.caller(d), film = _films(d.world)[me.place];
    final atEnd = film != null && _place(d) >= film.lengthMs;
    final runs = me.step.playing && !atEnd;
    return {
      'the film': film == null
          ? null
          : (
              name: film.name,
              phase:
                  (me.broken
                          ? FilmPhase.cannotPlay
                          : !_has(d, me.place!)
                          ? FilmPhase.noFile
                          : me.pausedAt != null
                          ? FilmPhase.standing
                          : atEnd
                          ? FilmPhase.end
                          : runs
                          ? FilmPhase.playing
                          : FilmPhase.standing)
                      .name,
              runs: runs,
              speed: me.step.speed,
              pausedForMe: me.pausedAt != null,
              all: 'in place',
              mine: 'in place',
            ),
      'the place of the film': [
        if (film != null) d.held.showsFilm ? 'its pane' : 'the small bar',
      ],
      if (d is Windowed)
        'the picture and the small bar': [
          film != null && d.held.showsFilm ? 1 : 0,
          film == null || d.held.showsFilm ? 0 : 1,
        ],
      if (d is Windowed && !d.covered)
        for (final place in _here(d.world, d))
          'the row of ${_films(d.world)[place]!.name}': [
            _films(d.world)[place]!.name,
            [_size, if (_waits(d, place)) _nobody].join(' · '),
            ...me.screen.filmRow(place, load: _loads(d, place)),
          ],
    };
  }

  static const _size = '20 B';

  static const _nobody = 'Nobody else is online. It continues by itself.';
  bool _waits(Device d, String place) {
    if (_has(d, place)) return false;
    if (_wanted(d, place)) return true;
    // Both outcomes are possible while opening. The words must agree
    // with the presence of the request in the frame.
    return d.core.opening.contains(_id(place)) &&
        d.store.state.core.fileUses!.any(
          (use) => (use.chat, use.item, use.part) == _id(place),
        );
  }

  /// What a click costs, until the file is here.
  String? _loads(Device d, String place) =>
      _has(d, place) ? null : '$_size to load.';

  /// It stands in its message, whose number only this device knows.
  static Finder _row(Windowed d, String place) {
    final (chat, item, _) = _id(place);
    final row = d.store.state.rowsOf(chat).firstWhere((r) => r.eventId == item);
    return find.descendant(
      of: byId(ident('msg', chat, row.id)),
      matching: find.byType(MessageFile),
    );
  }

  @override
  List<Gesture<Object?>> get gestures => [
    _post,
    _watch,
    _joinThem,
    _bring,
    _close,
    _hide,
    _show,
    _input,
    _away,
    _pauseMine,
    _pauseAll,
    _jump,
    _speed,
    _sound,
    _decoder,
    _captions,
    _alone,
    _mineForAll,
    _on,
    _breaks,
    _again,
  ];

  static const _inRoom = {
    'close the film',
    'pause for me',
    'pause or play for everyone',
    'jump for everyone',
    'change the speed',
    'change my sound',
    'toggle my subtitles',
    'the sound decoder breaks',
    'time goes by in the film',
    'join the film where the other is',
    'take the film along that plays',
    'the player breaks',
  };

  late final _post = Gesture<String>(
    'post a film',
    leadsTo: const {'watch together'},
    when: (w, d) => writable(w, d) && _here(w, d).length < 2,
    window: (d, path) async =>
        d.store.dispatch(AttachFile(d.chat, paths: [path])),
    headless: (d, path) => d.store.dispatch(AttachFile(d.chat, paths: [path])),
    deed: (w, d, press) async {
      final number = _films(w).length + 1;
      final carrier = number.isOdd;
      final name = 'film $number.${carrier ? 'mp4' : 'webm'}';
      final file = File('${w.root.path}/$name');
      // The runner alone reads it, and here nobody does. A device that has the
      // same bytes from elsewhere needs no other.
      await w.tester.runAsync(
        () => carrier
            ? file.writeAsBytes([
                0,
                0,
                0,
                20,
                ...'ftypisom'.codeUnits,
                0,
                0,
                0,
                number,
                ...'isom'.codeUnits,
              ])
            : file.writeAsString('fil$number'.padRight(20)),
      );
      final text = w.newText();
      w.note('${d.name}: post $name with "$text" in ${d.chat}');
      // Delay the answers to the screen, even if the real disk is fast.
      final early = !d.core.holds && w.pick([true, false]);
      if (early) d.core.hold();
      await press(file.path);
      if (!early) {
        await w.until(
          () => d.store.state.waitingFiles(d.chat).isEmpty ? 'the file' : null,
        );
        expect(
          d.store.state.waitingFiles(d.chat).single.placeData,
          carrier ? PlaceData.unknown : null,
        );
      }
      await d.type(text);
      expect(d.store.state.canPostDraft(d.chat), isTrue);
      await d.send();
      if (early) {
        w.note('${d.name}: type again before the film is answered');
        expect(d.store.state.held(d.chat).single.reading?.name, name);
        expect(d.store.state.conv(d.chat).draft, isEmpty);
        await d.type('another message');
        expect(d.store.state.canPostDraft(d.chat), isTrue);
        expect(d.store.state.readingFiles(d.chat), isEmpty);
        expect(d.store.state.waitingFiles(d.chat), isEmpty);
        await d.type('');
        d.core.release();
        if (carrier) {
          await w.quiet();
          expect(d.box(), text);
          final draft = d.store.state.waitingFiles(d.chat).single;
          expect(draft.file.name, name);
          expect(draft.placeData, PlaceData.unknown);
          expect(d.store.state.undecided, isEmpty);
          w.note('${d.name}: Send again with the warning on $name');
          await d.send();
        }
      }
      d.held.sent(d.chat);
      final line = w.did(d, (text: text, to: null));
      await w.quiet();
      expect(d.row(line).files.single.name, name);
      final place = filmPlace(d.chat, d.row(line).eventId!);
      w.fileNames[line] = name;
      _films(w)[place] = Posted(line, name, filmMs);
      _tracks[place] = _drawTracks(w);
      _poster[place] = d;
      await w.quiet();
    },
  );

  Future<void> _enter(World w, Device d, String place) async {
    voice.calls(w).join(voice.caller(d), place, w.now);
    if (!_has(d, place)) _watching.add((d, place));
    await w.quiet();
    await _appears(w, d);
  }

  /// The requested film has the keyboard. Go back to the chat.
  Future<void> _appears(World w, Device d) async {
    final held = d.held, previous = held.chat;
    final there = held.filmAway || held.panes.contains(filmPane);
    if (!there) held.open(filmPane, beside: true);
    expect(d.store.state.activeChat, filmPane);
    expect(d.store.state.filmHidden, isFalse);
    if (d is Windowed) expect(byId('film-picture'), findsOneWidget);
    if (!held.filmAway) {
      held.chat = filmPane;
      expect(held.showsFilm, isTrue);
    }
    if (d is! Windowed || held.narrow || held.filmAway) {
      return _back(w, d, previous);
    }
    // The input line stays for the chat beside it, so nothing moves when the
    // person goes there, by the header or into the line itself.
    // Returning to an existing film can scroll the previous chat away.
    final beside = held.onScreen.where((pane) => pane != filmPane);
    final chat = beside.contains(previous) ? previous : beside.single;
    List<Rect> rects() => [
      d.tester.getRect(find.byType(ComposerBar)),
      for (final id in [filmPane, ...beside])
        d.tester.getRect(byId(ident('pane', id))),
    ];
    final pane = d.tester.getRect(byId(ident('pane', chat)));
    expect(pane.isEmpty, isFalse);
    expect(pane.intersect(Offset.zero & d.size), pane);
    expect(find.byType(TextField), findsOneWidget);
    expect(composer(chat), findsOneWidget);
    if (!held.editing.containsKey(chat) && !held.archived(chat)) {
      final name = w.isPrivate(chat)
          ? plain(d.label(chat).split(', ').first)
          : held.name(chat);
      expect(
        find.descendant(
          of: composer(chat),
          matching: find.byWidgetPredicate(
            (it) => it is Text && plain(it.data ?? '') == 'Message $name',
          ),
        ),
        findsOneWidget,
      );
    }
    final before = rects();
    if (w.wants(d, _input.name) || w.tc.draw(booleans())) {
      w.note('${d.name}: into the input line');
      await _input.press(d, chat);
      held.chat = chat;
      await w.quiet();
      expect(d.store.state.activeChat, chat);
      // A tap can move the caret. Leave it where the edit began.
      if (held.edit case final edit?) {
        w.note('${d.name}: move to the end of the edit with Ctrl+End');
        await chord(d.tester, LogicalKeyboardKey.end, control: true);
        await w.quiet();
        final field = d.tester.widget<TextField>(composer(chat));
        final selection = field.controller!.selection;
        expect(selection.isCollapsed, isTrue);
        expect(selection.extentOffset, edit.text.length);
      }
    } else {
      await _back(w, d, chat);
    }
    expect(rects(), before, reason: 'only the active pane has changed');
  }

  final _input = Gesture<String>(
    'into the input line beside a film',
    window: (d, chat) => d.tap(composer(chat)),
  );

  Future<void> _back(World w, Device d, String chat) async {
    d.held.chat = chat;
    await d.select(chat, beside: false);
    await w.quiet();
  }

  bool _seen(Device d) => d is! Windowed || d.held.showsFilm;

  late final _hide = Gesture<void>(
    'close the pane of the film',
    leadsTo: const {'show the film again'},
    when: (w, d) => _watches(w, d) && d.held.showsFilm,
    window: (d, _) => hideFilm(d.tester, d.store.film!.name),
    headless: (d, _) => d.store.dispatch(const CloseItem(filmPane)),
    deed: (w, d, press) async {
      w.note('${d.name}: close the pane of the film');
      await press(null);
      d.held.panes.remove(filmPane);
      await w.quiet();
    },
  );

  late final _show = Gesture<void>(
    'show the film again',
    leadsTo: const {
      'into the input line beside a film',
      'continue on my own',
      'try the film again',
      'jump for everyone',
      'close the pane of the film',
      'the film in a space of its own',
    },
    when: (w, d) => _watches(w, d) && !d.held.showsFilm,
    window: (d, _) => d.tap(byId('film-show')),
    headless: (d, _) => d.store.dispatch(const ShowPage(filmPane)),
    deed: (w, d, press) async {
      final under = w.tc.draw(booleans());
      w.note(
        '${d.name}: show the film again${under ? ', from the settings' : ''}, '
        'and go back to the chat',
      );
      if (under) d.store.dispatch(const OpenSettings());
      await w.quiet();
      await press(null);
      expect(d.store.state.dialog, isNull);
      await _appears(w, d);
    },
  );

  /// Its column goes to the space below and takes the window along. From there
  /// the person goes back to the chat.
  late final _away = Gesture<void>(
    'the film in a space of its own',
    leadsTo: const {'show the film again'},
    when: (w, d) => _watches(w, d) && d.held.showsFilm,
    window: (d, _) async {
      d.store.dispatch(const FocusItem(filmPane));
      await d.tester.pumpAndSettle();
      await alt(d.tester, LogicalKeyboardKey.pageDown, shift: true);
      await d.tester.pumpAndSettle();
    },
    headless: (d, _) => d.store
      ..dispatch(const FocusItem(filmPane))
      ..dispatch(const MoveColumn(1)),
    deed: (w, d, press) async {
      final chat = d.held.chat;
      w.note('${d.name}: the film into a space of its own');
      await press(null);
      d.held
        ..panes.remove(filmPane)
        ..filmAway = true;
      expect(d.store.state.activeChat, filmPane);
      expect(d.store.state.items.length, greaterThan(1));
      await _back(w, d, chat);
    },
  );

  late final _watch = Gesture<String>(
    'watch together',
    leadsTo: _inRoom,
    when: (w, d) =>
        !d.held.archived(d.chat) &&
        _here(w, d).any((place) => place != voice.caller(d).place),
    window: (d, place) => d.tap(
      find.descendant(
        of: _row(d, place),
        matching: find.byWidgetPredicate(
          (it) =>
              it is Text && const {'Watch together', 'Join'}.contains(it.data),
        ),
      ),
    ),
    headless: (d, place) => d.store.watchPosted(_id(place)),
    deed: (w, d, press) async {
      final place = w.pick([
        for (final place in _here(w, d))
          if (place != voice.caller(d).place) place,
      ]);
      w.note('${d.name}: watch ${_films(w)[place]!.name} together');
      d.player.tracks = _tracks[place]!;
      await press(place);
      await _enter(w, d, place);
    },
  );

  late final _joinThem = _joins(
    'join the film where the other is',
    leadsTo: _inRoom,
    when: (_, _) => true,
  );

  /// It plays on my other device, and here it goes on.
  late final _bring = _joins(
    'take the film along that plays',
    leadsTo: const {broughtPlaying},
    samePerson: true,
    when: (w, d) => voice.caller(w.across(d)).step.playing,
  );

  /// From the list at the side.
  Gesture<String> _joins(
    String name, {
    required Set<String> leadsTo,
    required bool Function(World w, Device d) when,
    bool samePerson = false,
  }) => Gesture<String>(
    name,
    leadsTo: leadsTo,
    samePerson: samePerson,
    when: (w, d) {
      final there = voice.caller(w.across(d)).place;
      return when(w, d) &&
          w.linked &&
          isFilm(there) &&
          !d.held.archived(chatOf(there!)) &&
          there != voice.caller(d).place &&
          voice.calls(w).knows(voice.caller(d), there);
    },
    window: (d, place) {
      final (chat, item, part) = _id(place);
      return pressJoin(d.tester, ident('film-place', chat, item, '$part'));
    },
    headless: (d, place) => d.store.watchPosted(_id(place)),
    deed: (w, d, press) async {
      final there = voice.caller(w.across(d)).place!;
      w.note('${d.name}: $name');
      d.player.tracks = _tracks[there]!;
      await press(there);
      await _enter(w, d, there);
    },
  );

  late final _close = Gesture<void>(
    'close the film',
    when: _watches,
    window: (d, _) => d.tap(byId('voice:leave')),
    headless: (d, _) => d.store.closeFilm(),
    deed: (w, d, press) async {
      w.note('${d.name}: close the film');
      await press(null);
      voice.calls(w).leave(voice.caller(d));
      await w.quiet();
    },
  );

  late final _pauseMine = Gesture<void>(
    'pause for me',
    leadsTo: const {'continue on my own', 'watch my own film together'},
    when: (w, d) =>
        _watches(w, d) &&
        d.store.film!.surface != null &&
        (_room(d).canPause || voice.caller(d).pausedAt != null),
    window: (d, _) => d.tap(byId('film-mine')),
    headless: (d, _) => _room(d).pauseOrReturn(),
    deed: (w, d, press) async {
      final me = voice.caller(d);
      w.note(
        '${d.name}: ${me.pausedAt == null ? 'pause for me' : 'back to them'}',
      );
      final at = _place(d);
      await press(null);
      me.pausedAt = me.pausedAt == null ? at : null;
      _pausedOff[d] = _offMs(d);
      voice.calls(w).settle();
      await w.quiet();
    },
  );

  bool _open(World w, Device d) =>
      _watches(w, d) && d.store.film!.surface != null;
  bool _canMove(World w, Device d) =>
      _open(w, d) && voice.caller(d).pausedAt == null;

  bool _hasSound(World w, Device d) =>
      _open(w, d) && _seen(d) && _room(d).surface!.sound != null;

  late final _captions = Gesture<void>(
    'toggle my subtitles',
    when: (w, d) =>
        _open(w, d) && _seen(d) && _room(d).subtitles.tracks.isNotEmpty,
    window: (d, _) async {
      pictureKeys(d.tester).requestFocus();
      await d.tester.pump();
      await d.tester.sendKeyEvent(LogicalKeyboardKey.keyC);
      await d.tester.pumpAndSettle();
      await d.select(d.chat, beside: false);
    },
    headless: (d, _) => _room(d).subtitles.toggle(),
    deed: (w, d, press) async {
      final film = _room(d);
      final next = film.subtitles.number == 0 ? 1 : 0;
      final other = w.across(d).store.film?.subtitles;
      final theirs = other?.number;
      final deck = d.player.decks.values.single;
      final target = deck.target;
      w.note('${d.name}: subtitles $next for me alone');
      await press(null);
      await w.quiet();
      expect(film.subtitles.number, next);
      expect(d.player.drawing?.track, next);
      expect(deck.target, target);
      expect(other?.number, theirs);
      _subtitles[film] = next;
    },
  );

  late final _sound = Gesture<int>(
    'change my sound',
    when: (w, d) =>
        _hasSound(w, d) &&
        _room(d).surface!.tracks.any(
          (t) => t.number != _room(d).surface!.sound && _room(d).canChoose(t),
        ),
    window: (d, number) async {
      if (byId('film-sound').evaluate().isEmpty) {
        await d.tap(byId('film-speed'));
      }
      await d.tap(byId('film-sound'));
      await d.tap(byId('film-sound-$number'));
      await d.select(d.chat, beside: false);
    },
    headless: (d, number) => _room(d).chooseSound(number),
    deed: (w, d, press) async {
      final film = _room(d), before = film.surface!;
      final choice = w.pick([
        for (final t in d.player.tracks)
          if (t.number != before.sound && film.canChoose(t)) t,
      ]);
      final kept = d.store.state.channelPrefs.filmSound;
      w.note('${d.name}: sound ${choice.number}');
      await press(choice.number);
      await _changed(w, d, before.texture);
      _choice[film] = choice.number;
      if (!choice.commentary) _language[d] = choice.language!;
      expect(d.player.decks.values.single.sound, choice.number);
      expect(film.surface!.sound, choice.number);
      expect(
        d.store.state.channelPrefs.filmSound,
        choice.commentary ? kept : choice.language,
      );
    },
  );

  late final _decoder = Gesture<void>(
    'the sound decoder breaks',
    when: _hasSound,
    window: (d, _) async => _breakSound(d),
    headless: (d, _) => _breakSound(d),
    deed: (w, d, press) async {
      final film = _room(d), before = film.surface!;
      final kept = d.store.state.channelPrefs.filmSound;
      final skip = {...d.player.decks.values.single.skip, before.sound!};
      w.note('${d.name}: sound ${before.sound} failed');
      await press(null);
      await _changed(w, d, before.texture);
      _choice.remove(film);
      expect(d.player.decks.values.single.skip, skip);
      expect(film.surface!.sound, isNot(before.sound));
      expect(d.store.state.channelPrefs.filmSound, kept);
    },
  );

  static void _breakSound(Device d) =>
      d.player.breaks(d.player.decks.values.single, 'sound');

  Future<void> _changed(World w, Device d, int before) async {
    await w.until(
      () =>
          d.player.decks.values.any(
            (deck) => deck.id != before && deck.target != null,
          )
          ? null
          : 'the second player',
    );
    await w.tester.pump(const Duration(seconds: 1));
    await w.quiet();
    expect(_room(d).surface!.texture, isNot(before));
    expect(d.player.decks, hasLength(1));
  }

  /// A step that others play begins so much later.
  static const _soonMs = 300;

  Future<void> _press(
    World w,
    Device d,
    Future<void> Function() go,
    FilmStep Function(Posted film, FilmStep now, int ms) next,
  ) async {
    final film = _films(w)[voice.caller(d).place]!, now = w.screenNow;
    await go();
    final me = voice.caller(d), atEnd = _place(d) == film.lengthMs;
    final join = d.core.newestVoice!.mine!.join;
    voice.calls(w).press(me, join.toInt(), (step) => next(film, step, now));
    // It counts from where the film was here. After the end that is the start.
    final off = atEnd && me.step.positionMs == 0 ? 0 : _offMs(d);
    _off[d] = (step: me.step, join: join, ms: off);
    await w.quiet();
  }

  static FilmStep _go(
    FilmStep s, {
    required bool playing,
    required int positionMs,
    required int atMs,
    int? speed,
  }) => (
    count: s.count,
    by: s.by,
    join: s.join,
    playing: playing,
    positionMs: positionMs,
    atMs: atMs,
    speed: speed ?? s.speed,
  );

  late final _pauseAll = Gesture<void>(
    'pause or play for everyone',
    // Only a film that plays can be paused for me, or taken along.
    leadsTo: const {'pause for me', 'take the film along that plays'},
    when: _open,
    window: (d, _) => d.tap(byId('film-all')),
    headless: (d, _) => _room(d).pauseOrPlayForAll(),
    deed: (w, d, press) async {
      w.note('${d.name}: pause or play for everyone');
      await _press(w, d, () => press(null), (film, s, now) {
        final at = film.placeAt(s, now), atEnd = at == film.lengthMs;
        return s.playing && !atEnd
            ? _go(s, playing: false, positionMs: at, atMs: now)
            : _go(
                s,
                playing: true,
                positionMs: atEnd ? 0 : at,
                atMs: now + _soonMs,
              );
      });
    },
  );

  late final _jump = Gesture<int>(
    'jump for everyone',
    when: (w, d) => _canMove(w, d) && _seen(d),
    window: (d, by) async {
      // The picture has the keys.
      Focus.of(
        d.tester.element(
          find.descendant(
            of: byId('film-picture'),
            matching: find.byType(GestureDetector),
          ),
        ),
      ).requestFocus();
      await d.tester.pump();
      await chord(
        d.tester,
        by < 0 ? LogicalKeyboardKey.arrowLeft : LogicalKeyboardKey.arrowRight,
        shift: true,
      );
      await d.tester.pumpAndSettle();
      // The pane is the one in use now.
      await d.select(d.chat, beside: false);
    },
    headless: (d, by) => _room(d).jumpBy(by),
    deed: (w, d, press) async {
      final by = w.tc.draw(booleans()) ? 5000 : -5000;
      w.note('${d.name}: jump by $by for everyone');
      await _press(
        w,
        d,
        () => press(by),
        (film, s, now) => _go(
          s,
          playing: s.playing,
          positionMs: (film.placeAt(s, now) + by).clamp(0, film.lengthMs),
          atMs: now + (s.playing ? _soonMs : 0),
        ),
      );
    },
  );

  late final _speed = Gesture<int>(
    'change the speed',
    when: _canMove,
    window: (d, speed) async => d.store.film!.setSpeed(speed),
    headless: (d, speed) => d.store.film!.setSpeed(speed),
    deed: (w, d, press) async {
      final speed = w.pick([
        for (final s in filmSpeeds)
          if (s != voice.caller(d).step.speed) s,
      ]);
      w.note('${d.name}: change the speed to $speed');
      await _press(w, d, () => press(speed), (film, s, now) {
        final at = now + (s.playing ? _soonMs : 0);
        return _go(
          s,
          playing: s.playing,
          positionMs: film.placeAt(s, at),
          atMs: at,
          speed: speed,
        );
      });
    },
  );

  /// Then the film is mine alone, until I close it.
  late final _alone = Gesture<void>(
    'continue on my own',
    when: _canGoAlone,
    window: _tapAlone,
    headless: (d, _) => d.store.continueAlone(),
    deed: (w, d, press) async {
      await _goesAlone(w, d, () => press(null));
      await _appears(w, d);
      d.store.closeFilm();
      await w.quiet();
    },
  );

  bool _canGoAlone(World w, Device d) =>
      _open(w, d) && d.held.showsFilm && voice.caller(d).pausedAt != null;

  static Future<void> _tapAlone(Windowed d, void _) =>
      d.tap(find.text('Continue on my own'));

  Future<void> _goesAlone(
    World w,
    Device d,
    Future<void> Function() press,
  ) async {
    final me = voice.caller(d), at = me.pausedAt!, speed = me.step.speed;
    w.note('${d.name}: continue on my own');
    await press();
    voice.calls(w).leave(me);
    await w.quiet();
    final film = d.store.film!;
    expect(film, isNot(isA<RoomFilm>()));
    expect(film.speed, speed);
    expect(
      _near(film.positionMs, at, _pausedOff[d]! + _nearMs * speed / 1000),
      'in place',
    );
  }

  /// From the pane of my own film into its room again. If nobody is there, it
  /// stands at my place for all.
  late final _mineForAll = Gesture<void>(
    'watch my own film together',
    leadsTo: _inRoom,
    // Else nobody can say whether somebody is there.
    when: (w, d) =>
        w.linked &&
        _canGoAlone(w, d) &&
        !d.held.archived(chatOf(voice.caller(d).place!)),
    window: (d, _) async {
      final button = byId('film-together');
      if (button.evaluate().isNotEmpty) return d.tap(button);
      await d.tap(byHint('Speed, volume and more'));
      await d.tap(
        find.descendant(
          of: find.byType(PopupMenuItem<void>),
          matching: find.byWidgetPredicate(
            (it) =>
                it is Text &&
                const {'Watch together', 'Join'}.contains(it.data),
          ),
        ),
      );
    },
    headless: (d, _) => d.store.watchPosted(d.store.ownFilmRoom!),
    deed: (w, d, press) async {
      final me = voice.caller(d), place = me.place!;
      await _goesAlone(w, d, () async {
        d is Windowed ? await _tapAlone(d, null) : d.store.continueAlone();
      });
      final film = d.store.film!;
      // The button is there only then.
      await w.until(() => film.surface == null ? 'my own film' : null);
      film.pause();
      await w.quiet();
      final mine = film.positionMs;
      // Where it stands depends on how long the answers took, so the history,
      // which one seed gives twice, does not say it.
      w.note('${d.name}: and together again');
      await press(null);
      voice.calls(w).join(me, place, w.now);
      if (voice.caller(w.across(d)).place == place) {
        await w.quiet();
        return _appears(w, d);
      }
      final now = w.screenNow;
      // The room is new, and with it the join that the press is of.
      await w.until(
        () => d.core.newestVoice?.mine?.film == null
            ? 'the room of the film'
            : null,
      );
      voice
          .calls(w)
          .press(
            me,
            d.core.newestVoice!.mine!.join.toInt(),
            (s) => _go(s, playing: false, positionMs: mine, atMs: now),
          );
      _off[d] = (step: me.step, join: null, ms: 0);
      await w.quiet();
      await _appears(w, d);
    },
  );

  late final _breaks = Gesture<void>(
    'the player breaks',
    leadsTo: const {'try the film again'},
    when: _open,
    window: (d, _) async => _break(d),
    headless: (d, _) => _break(d),
    deed: (w, d, press) async {
      w.note('${d.name}: the player breaks');
      _choice.remove(_room(d));
      await press(null);
      voice.caller(d).broken = true;
      voice.calls(w).settle();
      await w.quiet();
    },
  );

  static void _break(Device d) =>
      d.player.breaks(d.player.decks.values.single, 'playback');

  late final _again = Gesture<void>(
    'try the film again',
    when: (w, d) => _watches(w, d) && _seen(d) && voice.caller(d).broken,
    window: (d, _) => d.tap(byId('film-again')),
    headless: (d, _) => _room(d).tryAgain(),
    deed: (w, d, press) async {
      w.note('${d.name}: try the film again');
      await press(null);
      voice.caller(d).broken = false;
      voice.calls(w).settle();
      await w.quiet();
    },
  );

  late final _on = Gesture<void>(
    'time goes by in the film',
    when: _open,
    window: (_, _) async {},
    headless: (_, _) {},
    deed: (w, d, press) async {
      w.note('20 seconds go by');
      await press(null);
      for (var n = 0; n < 20; n++) {
        await w.tester.pump(const Duration(seconds: 1));
      }
      await w.quiet();
    },
  );
}
