part of 'model.dart';

class WriterDialog extends Dialog {
  const WriterDialog(this.row, {this.saved = false});
  final Row row;
  final bool saved;
  String get id => row.outside!.writerId!;
  String get name => isolated(row.outside!.writer);

  @override
  Map<String, Object?> toJson() => {'dialog': 'discord', 'saved': saved};
}

sealed class WriterEvent extends UiEvent {
  const WriterEvent();
}

class ChooseWriter extends WriterEvent {
  const ChooseWriter(this.row);
  final Row row;
}

class SaveWriter extends WriterEvent {
  const SaveWriter(this.review);
  final WriterDialog review;
}

class RemoveWriter extends WriterEvent {
  const RemoveWriter(this.id);
  final String id;
}

extension DiscordWriter on UiState {
  bool get savingWriter => _writerSave != null;

  bool canChooseWriter(Row row) =>
      core.canChooseWriter &&
      coreStopped == null &&
      !savingWriter &&
      row.gap == null &&
      visible(row.chat) &&
      !core.denied(row.chat) &&
      row.outside?.program == false &&
      validSnowflake(row.outside?.writerId ?? '') &&
      row.outside!.writerId != core.discordMe;

  String discordName(String id) {
    final name =
        core.writerNames[id] ??
        core.rows
            .where((r) => r.outside?.writerId == id)
            .firstOrNull
            ?.outside
            ?.name;
    return isolated(outsideName(name, fallback: 'Unknown writer'));
  }

  bool namesake(String id, String name) =>
      core.writerNames.entries.any(
        (e) =>
            e.key != id &&
            e.value != null &&
            isolated(outsideName(e.value)) == name,
      ) ||
      core.rows.any(
        (r) =>
            r.outside != null &&
            r.outside!.writerId != null &&
            r.outside!.writerId != id &&
            !r.outside!.program &&
            isolated(r.outside!.writer) == name,
      );

  bool _here(Row row) => rowsOf(row.chat).any(
    (r) =>
        r.id == row.id &&
        r.gap == null &&
        r.outside?.program == false &&
        r.outside?.writerId == row.outside?.writerId &&
        r.outside?.writer == row.outside?.writer,
  );

  void _writerEvent(WriterEvent event, List<Effect> effects) {
    if (!core.canChooseWriter || coreStopped != null || savingWriter) return;
    String? writer;
    switch (event) {
      case ChooseWriter(:final row):
        if (dialog != null || !canChooseWriter(row) || !_here(row)) return;
        writerError = null;
        dialog = WriterDialog(row);
        return;
      case SaveWriter(:final review):
        if (dialog != review ||
            review.saved ||
            !canChooseWriter(review.row) ||
            !_here(review.row)) {
          return;
        }
        writer = review.id;
      case RemoveWriter(:final id):
        if (id != core.discordMe ||
            dialog is! SettingsDialog && dialog is! WriterDialog) {
          return;
        }
        if (dialog case WriterDialog d when !d.saved || d.id != id) return;
    }
    writerError = null;
    _writerSave = (seq: nextSeq, writer: writer);
    _send(this, effects, Command.setDiscordMe(writer));
  }

  void _writerSaved(String? writer, String? error) {
    _writerSave = null;
    writerError =
        error ??
        (core.discordMe == writer
            ? null
            : 'Your Discord choice changed on another device.');
    if (dialog is! WriterDialog && dialog is! SettingsDialog) {
      if (writerError != null) lastError = writerError;
    } else if (dialog case WriterDialog d when writerError == null) {
      dialog = writer == null ? null : WriterDialog(d.row, saved: true);
    }
  }

  void _settleWriter(UiState before) {
    if (dialog != before.dialog && !savingWriter) writerError = null;
    if (dialog case WriterDialog d) {
      if (before.channelScope != channelScope ||
          coreStopped != null ||
          !core.canChooseWriter ||
          !listed(d.row.chat) ||
          core.denied(d.row.chat) ||
          !savingWriter &&
              (d.saved
                  ? core.discordMe != d.id
                  : !_here(d.row) || before.core.discordMe != core.discordMe)) {
        if (before.savingWriter && writerError != null) lastError = writerError;
        dialog = null;
      }
    }
  }
}
