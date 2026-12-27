import 'package:flutter/foundation.dart';

/// What this build supplies. A device can still refuse or be missing.
enum DesktopMedia {
  none,
  linux(sound: true, films: true, screens: true, appSound: AppCapture.app),
  windows(sound: true, screens: true, appSound: AppCapture.tree),
  winFilms(sound: true, films: true, screens: true, appSound: AppCapture.tree),
  macVoice(sound: true),
  macFilms(
    sound: true,
    films: true,
    screens: true,
    appSound: AppCapture.picked,
  );

  const DesktopMedia({
    this.sound = false,
    this.films = false,
    this.screens = false,
    this.appSound = AppCapture.none,
  });

  final bool sound, films, screens;
  final AppCapture appSound;

  bool get filmRooms => sound && films;
  bool get shareScreen => screens;

  static const _windowsVoice = bool.fromEnvironment('LALIA_WINDOWS_VOICE');
  static DesktopMedia get current => switch (defaultTargetPlatform) {
    TargetPlatform.linux => linux,
    TargetPlatform.windows when _windowsVoice =>
      const bool.fromEnvironment('LALIA_WINDOWS_FILMS') ? winFilms : windows,
    TargetPlatform.macOS when const bool.fromEnvironment('LALIA_MAC_VOICE') =>
      const bool.fromEnvironment('LALIA_MAC_FILMS') ? macFilms : macVoice,
    _ => none,
  };
}

/// A process tree includes programs started by the app. Ask explicitly.
/// The Mac picker offers only the app of the selected window.
enum AppCapture { none, app, tree, picked }
