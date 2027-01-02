/// What the screens must say about voice, in words. It knows what the core
/// told and what the person did, and nothing of the app.
library;

/// Everything that voice calls a place is a chat, or the film of a message.
String filmPlace(String chat, String item) => 'film\n$chat\n$item';
bool isFilm(String? place) => place?.startsWith('film\n') ?? false;
String chatOf(String place) => isFilm(place) ? place.split('\n')[1] : place;

class Person {
  const Person(
    this.name, {
    this.member,
    this.mic = false,
    this.muted = false,
    this.relayed = false,
    this.shares,
    this.appVolume,
    this.sign,
  });
  final String name;

  /// What they say of their player, in the room of a film.
  final String? sign;

  /// Null for a device that belongs to nobody.
  final String? member;
  final bool mic, muted, relayed;

  /// Null: no screen.
  final Shares? shares;

  /// Of the app that comes with it. Null: it has no sound.
  final int? appVolume;

  Person but({bool? mic, bool? muted, bool? relayed}) => Person(
    name,
    member: member,
    mic: mic ?? this.mic,
    muted: muted ?? this.muted,
    relayed: relayed ?? this.relayed,
    shares: shares,
    appVolume: appVolume,
    sign: sign,
  );

  Person sharing(Shares? shares, [int? appVolume]) => Person(
    name,
    member: member,
    mic: mic,
    muted: muted,
    relayed: relayed,
    shares: shares,
    appVolume: shares == null ? null : appVolume ?? this.appVolume,
    sign: sign,
  );

  /// With the names of the icons beside it.
  List<String> words({required bool speaks}) => [
    [name, ?sign].join(' · '),
    if (relayed) 'Over a relay',
    if (muted) 'Muted' else if (speaks) 'Talking',
    if (shares != null) 'Shares a screen',
  ];

  /// What the place of their screen says. [shown]: this version can.
  List<String> tile({required bool shown}) => switch (shares) {
    null => const [],
    _ when !shown => [
      '$name is sharing',
      "This version of Lalia can't show what others share.",
    ],
    Shares.offered => ['$name is sharing', 'Watch'],
    final state => [
      "$name's stream",
      ?state.words,
      if (appVolume case final volume?) '$volume %',
      'Stop watching',
      if (appVolume != null) headphones,
    ],
  };
}

const headphones = 'Use headphones, or others may hear the app twice.';

/// Somebody's screen, as I have it.
enum Shares {
  offered(null),
  starting('Starting…'),
  playing(null),
  stalled('No new picture for N s'),
  undecodable('Cannot show: this computer cannot read the pictures'),
  full('Full: 3 others watch. It starts when one leaves'),
  noPath(
    'Not over this connection. It starts by itself as soon as there is a better one.',
  );

  const Shares(this.words);
  final String? words;
}

enum Mic {
  off('You are muted'),
  opening('Mic starting, not sending'),
  on('Listening, not sending');

  const Mic(this.words);
  final String words;
}

enum Sound {
  starting('Starting sound…'),
  running(null),
  listenOnly('Listen only');

  const Sound(this.words);
  final String? words;
}

enum Way {
  speak('When I speak'),
  hold('Push to talk'),
  always('Always on');

  const Way(this.words);
  final String words;
}

const _notHeard = 'You hear the others, but they cannot hear you.';

/// Why nobody hears me.
enum Unheard {
  noMicrophone('No microphone found. $_notHeard'),
  refused('Your system does not let Lalia use the microphone. $_notHeard'),
  failed('Your microphone does not work right now. $_notHeard');

  const Unheard(this.words);
  final String words;
}

typedef Mine = ({
  int join,
  String place,
  Mic mic,

  /// Which opening of the microphone, while it is open or opens.
  int? opening,
  Unheard? unheard,

  /// Until I open the microphone, and not while I only hold no key.
  bool muted,
  Sound sound,

  /// Null: no share. Empty: the dialog of the desktop is open. Else what
  /// the screen says of it.
  String? share,

  /// The app that is heard with it, and whether it plays now.
  (String, bool)? shareSound,
});

/// One frame of the core.
typedef Told = ({
  Mine? mine,
  Map<String, List<Person>> people,
  Map<String, int> volumes,

  /// In degrees, and whether I chose it.
  Map<String, (int, bool)> places,
  (int, String?)? notice,
  Way way,
  bool muted,
});

/// The chats by ID, in the order of the sidebar, with their names.
typedef Chats = Map<String, String>;

enum Panel { closed, switches, places }

/// The switches, with the words beside each.
enum Effect {
  echo(0, 'Echo removal (experimental)'),
  level(2, 'Automatic volume'),
  positional(3, 'Positional audio');

  const Effect(this.bit, this.words);
  final int bit;
  final String words;
}

enum Noise {
  none('None'),
  simple('Simple'),
  strong('Strong');

  const Noise(this.words);
  final String words;
}

enum NoiseFailure {
  tooSlow('Using Simple. Your computer is too busy for Strong.'),
  broken('Using Simple. Strong is not working.');

  const NoiseFailure(this.words);
  final String words;
}

String degreesInWords(int d) => d == 0
    ? 'In the middle'
    : d < 0
    ? '${-d}° left'
    : '$d° right';

class VoiceScreen {
  VoiceScreen(this.chats, {this.showsScreens = true, this.archived});
  final bool showsScreens;

  /// Whether a channel is archived, as far as this device knows.
  final bool Function(String chat)? archived;
  final Chats chats;

  /// Voice failed, and nobody has asked for it again.
  var failed = false;

  /// The newest frame that reached the app. Null while there is no voice.
  Told? told = (
    mine: null,
    people: const {},
    volumes: const {},
    places: const {},
    notice: null,
    way: Way.speak,
    muted: false,
  );
  String? notice;

  /// The worker reports capture and encoding. These histories never give
  /// the node any packet to offer a listener.
  (int, bool)? sent;
  var _opened = 0;

  /// The devices whose sound arrives, by name.
  var speaking = <String>{};

  bool get captures => switch (sent) {
    (final opening, _) =>
      opening > _opened ||
          opening == _opened && (told?.mine?.mic ?? Mic.off) != Mic.off,
    _ => false,
  };
  String get _mic => captures
      ? Mic.on.words
      : closed ??
            (_holds && told!.mine!.mic == Mic.off
                ? 'Hold F9 to talk'
                : told!.mine!.mic.words);

  /// My own line in the list, with the name of the icon.
  String get _me => [
    ['You', ?closed].join(' · '),
    if (!captures &&
        told!.mine!.mic != Mic.on &&
        told!.mine!.muted &&
        closed == null)
      'Muted',
    if (told!.mine!.share?.isNotEmpty ?? false) 'Shares a screen',
  ].join(' | ');

  /// Why nobody hears me, while I did not choose it.
  Unheard? get _unheard {
    final why = told?.mine?.unheard;
    if (told?.mine == null || captures || told!.mine!.mic != Mic.off) {
      return null;
    }
    if (worker?.missing != null) return Unheard.noMicrophone;
    if (why == Unheard.refused) return why;
    final there = worker?.microphones;
    if (there == false) return Unheard.noMicrophone;
    return there == true && why == Unheard.noMicrophone ? null : why;
  }

  /// The word for that, on the state and on its button.
  String? get closed => switch (_unheard) {
    Unheard.noMicrophone => 'No microphone',
    Unheard.refused => 'Microphone not allowed',
    Unheard.failed => 'Microphone not working',
    null => null,
  };
  bool get _noSpeaker =>
      told?.mine?.sound == Sound.starting && worker?.channels == 0;
  bool get _came =>
      _unheard == null &&
      told?.mine?.unheard == Unheard.noMicrophone &&
      told!.mine!.mic == Mic.off &&
      !captures &&
      !told!.muted;
  bool get _holds => told?.way == Way.hold;

  /// Only a live device list says whether there is a microphone.
  String get joining => switch ((worker?.microphones, told!.way)) {
    (false, _) => 'No microphone found: you can listen.',
    (null, Way.hold) => 'If you have a microphone, hold F9 to talk.',
    (true, Way.hold) => 'Your microphone is on only while you hold F9.',
    _ when told!.muted => 'You join muted.',
    (null, Way.speak) =>
      'If you have a microphone, it turns on. It sends when you speak.',
    (null, Way.always) =>
      'If you have a microphone, it turns on. It sends all the time.',
    (true, Way.speak) =>
      'You join with your microphone on. It sends when you speak.',
    (true, Way.always) =>
      'You join with your microphone on. It sends all the time.',
  };

  /// A late word about an earlier opening changes nothing.
  void hearSent(int opening, {required bool on}) {
    if (opening == 0) {
      sent = null;
    } else if (opening >= (sent?.$1 ?? 0)) {
      sent = (opening, on);
    }
  }

  List<String> _person(Person p) => p.words(speaks: speaking.contains(p.name));
  var _noticed = 0;

  /// The press that holds the microphone: a key, a pointer.
  String? held;
  var focused = true;

  var panel = Panel.closed;

  /// The switches as I left them.
  final on = {...Effect.values}..remove(Effect.echo);

  /// How sure it must be that I speak. Null: automatic.
  int? mark;

  /// What the sound worker of this join says, null before it says anything.
  /// [microphones]: whether it sees one, or null when it cannot tell.
  /// [missing]: the one that I chose, which is not connected.
  ({Set<Effect> on, int channels, bool? microphones, String? missing})? worker;

  /// Noise shows the wish even while the worker uses something else.
  var noise = Noise.strong;
  NoiseFailure? failure;

  List<bool> get effects => [
    on.contains(Effect.echo),
    noise != Noise.none,
    on.contains(Effect.level),
    on.contains(Effect.positional),
    noise != Noise.simple,
  ];

  void chooseNoise(Noise choice) {
    noise = choice;
    if (choice != Noise.strong) failure = null;
  }

  void hearNoise(int state) {
    if (noise != Noise.strong) return;
    failure = switch (state) {
      2 => NoiseFailure.tooSlow,
      3 => NoiseFailure.broken,
      _ => null,
    };
  }

  /// What I tuned by hand, until the core has told it. A null place is the
  /// automatic one.
  final _volumes = <String, int>{};
  final _places = <String, int?>{};

  void tuneVolume(String member, int percent) {
    ask('volume $member $percent');
    _volumes[member] = percent;
    _tuned();
  }

  void tunePlace(String member, int? degrees) {
    ask('place $member $degrees');
    _places[member] = degrees;
    _tuned();
  }

  void resetPlaces() {
    ask('places reset');
    _places
      ..clear()
      ..addAll({
        for (final p in told!.people.values.expand((there) => there))
          ?p.member: null,
      });
    _tuned();
  }

  void _tuned() {
    bool here(String member) => told!.people.values.any(
      (there) => there.any((p) => p.member == member),
    );
    _volumes.removeWhere(
      (m, percent) => here(m) && (told!.volumes[m] ?? 100) == percent,
    );
    _places.removeWhere((m, degrees) {
      final (at, own) = told!.places[m] ?? (0, false);
      return here(m) && (own ? at : null) == degrees;
    });
  }

  int volumeOf(String member) =>
      _volumes[member] ?? told!.volumes[member] ?? 100;

  /// Whom I drag.
  String? hand;

  /// The chats told no more: I can leave voice and not join it.
  var stopped = false;

  /// What the core must have been asked for, in this order.
  final asked = <String>[];

  void tell(Told now) {
    if (now.mine?.join != told?.mine?.join) {
      letGo();
      worker = null;
      failure = null;
      speaking = {};
      close();
    }
    told = now;
    _tuned();
    _opened = now.mine?.opening ?? _opened;
    if (!_holds) letGo();
    if (_here.every((p) => p.member != hand)) hand = null;
    if (failed) notice = null;
    failed = false;
    if (now.notice case (final number, final words) when number > _noticed) {
      _noticed = number;
      notice = words;
    }
  }

  void close() {
    panel = Panel.closed;
    hand = null;
  }

  void end({required bool broken}) {
    letGo();
    worker = null;
    failure = null;
    speaking = {};
    close();
    told = null;
    _volumes.clear();
    _places.clear();
    if (!broken) return;
    failed = true;
    notice = 'Voice has stopped working. You are not in voice.';
  }

  void talk() => ask('talk ${told!.mine!.join}');

  /// The button beside the state. There is none while a key opens the
  /// microphone.
  void switchMic() {
    final mine = told!.mine!;
    final on = mine.mic == Mic.off && !captures;
    ask('${on ? 'unmute' : 'mute'} ${mine.join}');
  }

  void choose(Way way) {
    letGo();
    ask('way ${way.name}');
  }

  void ask(String deed) {
    asked.add(deed);
    final tuning = const ['volume', 'place', 'way'].any(deed.startsWith);
    if (!tuning) notice = null;
  }

  void hold(String by) {
    if (held != null || !focused || told?.mine == null || !_holds) return;
    held = by;
    talk();
  }

  /// [by] is null for whatever holds it.
  void letGo([String? by]) {
    if (held == null || by != null && by != held) return;
    held = null;
    asked.add('hush');
  }

  /// How many people a room has, with me.
  int inRoom(String place) =>
      (told!.people[place]?.length ?? 0) + (told!.mine?.place == place ? 1 : 0);

  /// The same for all rooms together.
  int get inVoice =>
      told == null ? 0 : _tiles.fold(0, (sum, place) => sum + inRoom(place));

  static const _notHere = 'A video that has not arrived yet';

  /// The rooms of films stand below the chats, and mine first of its kind.
  List<String> get _tiles {
    final all = {?told!.mine?.place, ...told!.people.keys};
    return [...all.where((p) => !isFilm(p)), ...all.where(isFilm)];
  }

  /// Nobody joins in an archived channel. Who is there may stay.
  bool canJoin(String place) =>
      !stopped &&
      told != null &&
      told!.mine?.place != place &&
      !(archived?.call(chatOf(place)) ?? false);

  /// The others here who share.
  List<Person> get screens => [
    for (final p in _here)
      if (p.shares != null) p,
  ];

  List<Person> get _here => told?.people[told!.mine?.place] ?? const [];

  /// What a click into the room of a film costs me.
  String get joiningFilm => [
    if (told!.mine case final mine?)
      if (!isFilm(mine.place))
        'You leave the voice of ${chats[mine.place]}.'
      else if (_here.isEmpty)
        'You leave the film.'
      else
        'You leave the film with ${_here.map((p) => p.name).join(' and ')}.',
    joining,
  ].join(' ');

  /// Who watches a film, and the way to them. [load]: what is not here yet.
  List<String> filmRow(String place, {String? load}) {
    final there = told!.people[place] ?? const [];
    final who = there.map((p) => p.name).join(' and ');
    return [
      if (told!.mine?.place == place)
        there.isEmpty ? 'You watch this' : 'You watch this with $who'
      else if (there.isNotEmpty)
        '$who watches this',
      if (canJoin(place)) ...[
        there.isEmpty ? 'Watch together' : 'Join',
        [?load, joiningFilm].join(' '),
      ],
    ];
  }

  /// The words on the screen, from top to bottom. [wide]: with the sidebar.
  /// [header]: nothing else stands at the top of the chat. [filmNamed]: the
  /// row above the line of my place names the film already.
  List<String> words(
    String open, {
    required bool wide,
    bool header = true,
    bool filmNamed = false,
    bool stalled = false,
  }) {
    final mine = told?.mine;
    return [
      if (wide &&
          mine == null &&
          told != null &&
          told!.people.keys.any((place) => !isFilm(place) && canJoin(place)))
        joining,
      // Where the list is out of sight, its button says how many there are.
      if (!wide && inVoice > 0) '$inVoice',
      if (wide && told != null)
        for (final chat in _tiles)
          [
            chats[chat] ?? _notHere,
            '${inRoom(chat)}',
            if (mine?.place == chat) _me,
            for (final p in told!.people[chat] ?? const <Person>[])
              ..._person(p),
            if (canJoin(chat) &&
                (!isFilm(chat) || chats.containsKey(chat))) ...[
              'Join',
              if (isFilm(chat)) joiningFilm,
            ],
          ].join(' | '),
      // A narrow header keeps it in its menu.
      if (wide && header && canJoin(open))
        switch (told!.people[open]) {
          null => 'Join voice. $joining',
          final there => 'Join voice, ${there.length} there. $joining',
        },
      if (mine != null) ...[
        if (mine.share case final share?)
          share.isEmpty
              ? 'Choose what to share in the dialog of your desktop'
              : 'You are sharing · $share',
        if (mine.share?.isNotEmpty ?? false)
          ...switch (mine.shareSound) {
            null => ['Add sound'],
            ('', true) => [
              'Change sound',
              'Viewers hear everything this computer plays, except Lalia',
            ],
            ('', false) => ['Change sound', 'No other app plays now'],
            (final app, true) => [
              'Change sound',
              'Viewers hear all that $app plays',
            ],
            (final app, false) => ['Change sound', '$app plays nothing now'],
          },
        for (final p in _here) ...p.tile(shown: showsScreens),
      ],
      ?notice,
      if (notice != null) failed ? 'Try again' : 'Dismiss',
      if (mine != null) ...[
        if (_noSpeaker) 'No speaker right now. You can choose one under Audio.',
        // A notice takes its place, and the state still says it in short.
        if (notice != null)
          ...const []
        else if (worker?.missing case final name? when _unheard != null)
          'The microphone $name is not connected. $_notHeard You can choose '
              'another one under Audio.'
        else
          ?_unheard?.words,
        if (_came)
          'There is a microphone now.${_holds ? '' : ' Unmute to be heard.'}',
        [
          if (!filmNamed) chats[mine.place] ?? _notHere,
          if (stalled)
            _here.isEmpty
                ? 'Mic open · Nobody else here'
                : 'Mic open · Sound stopped'
          else
            _mic,
          if (!_noSpeaker &&
              (mine.sound != Sound.listenOnly || _unheard == null))
            ?mine.sound.words,
          if (_here.isEmpty && !stalled) 'Waiting for others',
          if (worker case (on: _, channels: _, microphones: null, missing: _))
            "Can't read audio devices",
        ].join(' · '),
        '${_here.length + 1}',
        if (_holds)
          held == null || mine.mic == Mic.off
              ? 'Hold to talk (F9)'
              : 'Release to mute'
        else
          mine.mic == Mic.off && !captures ? closed ?? 'Unmute' : 'Mute',
        if (mine.share != null)
          'Stop sharing'
        // A film is what this room looks at.
        else if (!isFilm(mine.place))
          'Share a screen or window',
        'Leave',
      ],
    ];
  }

  /// The others in my place, each once, from the back to the front.
  List<Person> get movable =>
      _here.where((p) => p.member != null).toList()
        ..sort((a, b) => a.name.compareTo(b.name));

  (int, bool) placeOf(Person p) {
    final (at, own) = told!.places[p.member] ?? (0, false);
    if (!_places.containsKey(p.member)) return (at, own);
    final to = _places[p.member];
    return (to ?? at, to != null);
  }

  Set<Effect> get _inForce => worker?.on ?? on;
  bool get placesOffered => _inForce.contains(Effect.positional);

  List<String> panelWords() => switch (panel) {
    Panel.closed => const [],
    Panel.switches => [
      _mic,
      'Your microphone sends',
      for (final way in Way.values)
        '${way.words}${told!.way == way ? ' chosen' : ''}',
      if (_holds) ...[
        'Works only while Lalia is in front.',
        if (!stopped) 'Change key',
      ],
      if (told!.way == Way.speak) ...[
        'It sends while the bar is past the mark.',
        [
          mark == null ? 'Mark: automatic' : 'Mark: your own',
          if (!captures && told!.mine!.mic != Mic.on) 'The microphone is off.',
        ].join(' · '),
        if (mark != null) 'Reset to automatic',
      ],
      for (final e in Effect.values) ...[
        '${e.words} ${_inForce.contains(e) ? 'on' : 'off'}',
        if (e == Effect.echo) ...[
          'Turn this on if others hear themselves. With headphones you '
              "don't need it. While it is on, others sound softer when you "
              'talk.',
          'Noise suppression',
          for (final choice in Noise.values)
            '${choice.words}${choice == noise ? ' chosen' : ''}'
                '${choice == Noise.strong && failure != null ? ' disabled' : ''}',
          if (failure case final why?) ...[why.words, 'Try again'],
        ],
        if (e == Effect.positional && worker?.channels == 1)
          'This output has one channel.',
      ],
      if (placesOffered) 'Places',
    ],
    Panel.places => [
      _mic,
      'Places',
      if (!_inForce.contains(Effect.positional)) 'Positional audio is off.',
      if (movable.isEmpty) 'Nobody else is here.',
      for (final p in movable)
        if (placeOf(p) case (final degrees, final own)) ...[
          '${p.name} · ${degreesInWords(degrees)}${own ? ' · Own place' : ''}',
          if (own) 'Reset to automatic',
        ],
      if (movable.any((p) => placeOf(p).$2)) 'Reset all to automatic',
    ],
  };

  /// The menu of people, with volumes.
  List<String> menu() => [
    if (_here.isEmpty) 'Nobody else is here.',
    for (final p in _here) ...[
      ..._person(p),
      if (p.member case final member?) '${volumeOf(member)} %',
    ],
  ];
}
