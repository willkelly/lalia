part of 'model.dart';

class AppearanceDialog extends Dialog {
  AppearanceDialog(this.scope, {this.post, this.notice});
  final ChannelScope scope;
  final FileUse? post;
  final String? notice;

  @override
  bool get fromSettings => post == null;
  @override
  Map<String, Object?> toJson() => {'dialog': 'appearance', 'notice': ?notice};
}

sealed class AppearanceEvent extends UiEvent {
  const AppearanceEvent();
}

class OpenAppearance extends AppearanceEvent {
  const OpenAppearance({this.post});
  final FileUse? post;
}

class AppearanceNotice extends AppearanceEvent {
  const AppearanceNotice(this.from, this.message);
  final AppearanceDialog from;
  final String message;
}

class UseTheme extends AppearanceEvent {
  const UseTheme(this.theme, {this.path, this.tryFirst = true});
  final SharedTheme theme;
  final String? path;
  final bool tryFirst;
}

sealed class AppearanceTrial {
  AppearanceFile get file;
  UiEvent finish(bool keep);
}

class ThemeTrial extends AppearanceTrial {
  ThemeTrial._(this.theme, this.path);
  final SharedTheme theme;
  final String? path;
  @override
  AppearanceFile get file => theme.file;
  @override
  UiEvent finish(bool keep) => EndThemeTrial(this, keep: keep);
}

class EndThemeTrial extends AppearanceEvent {
  const EndThemeTrial(this.trial, {required this.keep});
  final ThemeTrial trial;
  final bool keep;
}

class UseLaliaLook extends AppearanceEvent {
  const UseLaliaLook();
}

class UndoTheme extends AppearanceEvent {
  const UndoTheme();
}

/// The first read can finish after Keep but before its write.
class OpeningTheme extends ChannelInput {
  const OpeningTheme(super.scope, this.saved, {required this.forUndo});
  final ChannelPreferences saved;
  final bool forUndo;
}

typedef _PreviousTheme = ({SharedTheme? theme, String? unknown, String? path});

extension WindowTheme on UiState {
  AppearanceTrial? get appearanceTrial => themeTrial ?? trial;
  SharedTheme? get visibleTheme => themeTrial?.theme ?? channelPrefs.theme;
  String? get themePath => themeTrial == null ? _themePath : themeTrial!.path;
  bool get canUndoTheme => themeTrial == null && _previousTheme != null;
}

// A try never changes the device choice, even when a settings read
// finishes while the person is looking at the second or third file.
void _keepTheme(UiState s, SharedTheme? theme, String? path) {
  s._previousTheme = (
    theme: s.channelPrefs.theme,
    unknown: s.channelPrefs.unknownTheme,
    path: s._themePath,
  );
  s.channelPrefs = s.channelPrefs.copyWith(theme: (theme, null));
  s._themePath = path;
}

const appearanceUnavailable = 'That file is no longer available.';

extension AppearancePost on UiState {
  bool offersAppearance(FileUse use) {
    if (coreStopped != null ||
        !layoutChat(use.chat) ||
        use.item.isEmpty ||
        use.part < 0 ||
        !use.state.isHere ||
        use.state == FileUseState.unreadable ||
        AppearanceKind.of(use.file.name) == null) {
      return false;
    }
    bool matches(NamedFile file) =>
        file.hash == use.file.hash &&
        file.size == use.file.size &&
        file.name == use.file.name;
    final row = core.rows
        .where(
          (r) => r.chat == use.chat && r.eventId == use.item && r.gap == null,
        )
        .firstOrNull;
    if (row == null ||
        use.part >= row.files.length ||
        !matches(row.files[use.part])) {
      return false;
    }
    final now = fileUse(row, use.part);
    return now != null &&
        now.state.isHere &&
        now.state != FileUseState.unreadable &&
        matches(now.file);
  }
}

void _appearance(UiState s, AppearanceEvent event) {
  if (!s.baseline) return;
  if (s.coreStopped != null && event is! UseLaliaLook) return;
  switch (event) {
    case UseLaliaLook():
      if (s.themeTrial != null) {
        s.themeTrial = null;
      } else if (s.channelPrefs.theme != null ||
          s.channelPrefs.unreadableTheme) {
        _keepTheme(s, null, null);
      }
    case UseTheme(:final theme, :final path, :final tryFirst):
      if (s.dialog != null && s.dialog is! AppearanceDialog) return;
      s.dialog = null;
      if (s.trial case final trial?) _endTrial(s, trial, keep: false);
      s.themeTrial = tryFirst ? ThemeTrial._(theme, path) : null;
      if (!tryFirst) _keepTheme(s, theme, path);
    case EndThemeTrial(:final trial, :final keep):
      if (s.themeTrial != trial || s.dialog != null || s.drawerOpen) return;
      s.themeTrial = null;
      if (keep) _keepTheme(s, trial.theme, trial.path);
    case UndoTheme():
      final previous = s._previousTheme;
      if (previous == null || !s.canUndoTheme) return;
      s.channelPrefs = s.channelPrefs.copyWith(
        theme: (previous.theme, previous.unknown),
      );
      s._themePath = previous.path;
      s._previousTheme = null;
    case OpenAppearance(:final post):
      if (post == null ? s.dialog is! SettingsDialog : s.dialog != null) return;
      if (post != null && !s.offersAppearance(post)) {
        s.dialog = const StatusDialog(appearanceUnavailable);
        return;
      }
      s.dialog = AppearanceDialog(s.channelScope, post: post);
    case AppearanceNotice(:final from, :final message):
      if (s.dialog != from) return;
      s.dialog = from.post == null
          ? AppearanceDialog(s.channelScope, notice: message)
          : StatusDialog(message);
  }
}

void _settleAppearance(UiState before, UiState s) {
  final d = s.dialog;
  if (d is! AppearanceDialog) return;
  if (s.coreStopped != null || s.channelScope != d.scope) {
    s.dialog = null;
  } else if (d.post != null &&
      (before.activeChat != s.activeChat || before.space != s.space)) {
    s.dialog = null;
  } else if (d.post case final post? when !s.offersAppearance(post)) {
    s.dialog = const StatusDialog(appearanceUnavailable);
  }
}
