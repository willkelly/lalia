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

const layoutUnavailable = 'That file is no longer available.';

extension AppearancePost on UiState {
  bool offersLayout(FileUse use) {
    if (coreStopped != null ||
        !layoutChat(use.chat) ||
        use.item.isEmpty ||
        use.part < 0 ||
        !use.state.isHere ||
        use.state == FileUseState.unreadable ||
        AppearanceKind.of(use.file.name) != AppearanceKind.layout) {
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
  if (s.coreStopped != null || !s.baseline) return;
  switch (event) {
    case OpenAppearance(:final post):
      if (post == null ? s.dialog is! SettingsDialog : s.dialog != null) return;
      if (post != null && !s.offersLayout(post)) {
        s.dialog = const StatusDialog(layoutUnavailable);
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
  } else if (d.post case final post? when !s.offersLayout(post)) {
    s.dialog = const StatusDialog(layoutUnavailable);
  }
}
