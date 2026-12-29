part of 'model.dart';

class AppearanceDialog extends Dialog {
  AppearanceDialog(this.scope, {this.post, this.preview, this.notice});
  final ChannelScope scope;
  final FileUse? post;
  final LayoutPreview? preview;
  final String? notice;

  @override
  bool get fromSettings => post == null;
  @override
  Map<String, Object?> toJson() => {
    'dialog': 'appearance',
    'preview': preview != null,
    'notice': ?notice,
  };
}

sealed class AppearanceEvent extends UiEvent {
  const AppearanceEvent();
}

class OpenAppearance extends AppearanceEvent {
  const OpenAppearance({this.post});
  final FileUse? post;
}

class PreviewLayout extends AppearanceEvent {
  const PreviewLayout(this.from, this.layout, {this.choices = const {}});
  final AppearanceDialog from;
  final SharedLayout layout;
  final Map<int, String?> choices;
}

class AppearanceNotice extends AppearanceEvent {
  const AppearanceNotice(this.from, this.message);
  final AppearanceDialog from;
  final String message;
}

extension AppearancePost on UiState {
  // Once read, the preview depends only on access to the original post.
  // Moving or removing the local copy cannot change an open preview.
  bool offersLayout(FileUse use) => _layoutPost(use, opening: true);

  bool _layoutPost(FileUse use, {required bool opening}) {
    if (coreStopped != null ||
        !layoutChat(use.chat) ||
        use.item.isEmpty ||
        use.part < 0 ||
        use.savedPath == null ||
        use.state != FileUseState.saved ||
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
    if (!opening) return true;
    final now = fileUse(row, use.part);
    return now != null &&
        now.state == FileUseState.saved &&
        now.savedPath == use.savedPath &&
        matches(now.file);
  }
}

void _appearance(UiState s, AppearanceEvent event) {
  if (s.coreStopped != null || !s.baseline) return;
  switch (event) {
    case OpenAppearance(:final post):
      if (post == null
          ? s.dialog is! SettingsDialog
          : s.dialog != null || !s.offersLayout(post)) {
        return;
      }
      s.dialog = AppearanceDialog(s.channelScope, post: post);
    case PreviewLayout(:final from, :final layout, :final choices):
      if (s.dialog != from) return;
      try {
        s.dialog = AppearanceDialog(
          s.channelScope,
          post: from.post,
          preview: LayoutPreview(s, layout, choices: choices),
        );
      } on FormatException catch (e) {
        s.dialog = AppearanceDialog(s.channelScope, notice: e.message);
      }
    case AppearanceNotice(:final from, :final message):
      if (s.dialog != from) return;
      s.dialog = AppearanceDialog(
        s.channelScope,
        preview: from.preview,
        post: from.preview == null ? null : from.post,
        notice: message,
      );
  }
}

void _settleAppearance(UiState s) {
  final d = s.dialog;
  if (d is! AppearanceDialog) return;
  if (s.coreStopped != null || s.channelScope != d.scope) {
    s.dialog = null;
  } else if (d.post case final post?
      when !s._layoutPost(post, opening: d.preview == null)) {
    s.dialog = const StatusDialog('That file is no longer available.');
  } else if (d.preview case final preview? when !preview.current(s)) {
    try {
      s.dialog = AppearanceDialog(
        d.scope,
        post: d.post,
        preview: LayoutPreview(s, preview.layout, choices: preview.chats),
        notice: 'The window changed. Check the preview and choose Use again.',
      );
    } on FormatException catch (error) {
      s.dialog = AppearanceDialog(d.scope, notice: error.message);
    }
  }
}
