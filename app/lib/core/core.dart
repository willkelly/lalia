import 'dart:typed_data' show Uint8List;

import 'player_device.dart' show Film;
import 'protocol.dart';

/// A running Lalia core: commands in, snapshots out.
/// Why a core can no longer be used, in words for the person.
class CoreFailure implements Exception {
  const CoreFailure(this.reason);
  final String reason;

  @override
  String toString() => reason;
}

/// Said while a start or a sign-in waits for the other Lalia.
const waitsForOther =
    'This profile is open in another Lalia window.\n'
    'It opens here as soon as that one has closed.';

class ProfileBusy extends CoreFailure {
  static const message = 'This profile is already open in another window.';
  const ProfileBusy() : super(message);
}

class EarlierTrial extends CoreFailure {
  static const message = 'Earlier trial profile. Register in a new folder.';
  const EarlierTrial() : super(message);
}

class DiskFull extends CoreFailure {
  static const message =
      "Your disk is full. Lalia can't save new messages until space is freed.";
  const DiskFull() : super(message);
}

class DiskIoFailure extends CoreFailure {
  static const message =
      "Lalia couldn't read or write part of your history on the disk. The disk may be failing. Copy this profile to another disk before trying again.";
  const DiskIoFailure() : super(message);
}

// Display-only panes can precede a startup refusal. A lost reply after
// a write must never be interpreted as safe to repeat.
void checkProfileExit(int status) {
  switch (status) {
    case 4:
      throw const ProfileBusy();
    case 5:
      throw const EarlierTrial();
    case 6:
      throw const DiskFull();
    case 7:
      throw const DiskIoFailure();
  }
}

abstract interface class Core {
  /// Every snapshot the core emits, in order.
  Stream<Snapshot> get snapshots;

  /// Sends [command], tagged with [seq] so its answer can be recognised.
  void send(Command command, int seq);

  Future<void> close();
}

/// The names needed for mentions in mirrored text. The answers come in
/// snapshots, also when only a name changed.
abstract interface class WriterNames implements Core {
  void askWriterNames(Set<String> writers);
}

/// A native driver with an optional local history and draft checkpoint.
abstract interface class LocalCore implements Core {
  String? get stateFile;
}

/// A text that was not sent, or whose send has no answer yet. [item] is the
/// message that it answers, or edits when there is a [base].
typedef SavedDraft = ({
  String chat,
  String? item,
  String action,
  String text,
  String? base,
});

/// A core that keeps the drafts of this device.
abstract interface class DraftStore implements Core {
  Future<List<SavedDraft>> loadDrafts();

  /// Waits until every action has its answer, and then for [last], if none was
  /// refused. False if one was refused since this was called, also during
  /// [last]; the snapshots say which.
  Future<bool> settled([Future<void> Function()? last]);

  /// The app's own choices on this device, as it wrote them. With [keepOld]
  /// the ones before stay in a place of their own.
  Future<List<int>?> loadSettings();
  Future<void> saveSettings(List<int> settings, {required bool keepOld});

  /// [drafts] replace the ones of [chat].
  Future<void> saveDrafts(String chat, List<SavedDraft> drafts);
}

/// Finished pixels: red, green, blue and alpha, one byte each, row by row.
typedef PictureFrame = ({
  int width,
  int height,
  Uint8List rgba,
  Duration delay,
});

/// The motion belongs to this opening alone. Drop it with the view.
typedef PictureMotion = ({
  Future<PictureFrame?> Function() next,
  void Function() dispose,
});

typedef Picture = ({PictureFrame frame, PictureMotion? motion});

/// A core that decodes pictures. The app never decodes bytes from others.
abstract interface class PictureStore implements Core {
  /// The picture in the shape in which it is shown, at most [side] wide and
  /// high, never enlarged. Null if these bytes are no picture that we show:
  /// then the file is a plain row, for good. Ends with an error if they cannot
  /// be read now; ask again when the state of the file changes.
  Future<Picture?> picture(NamedFile file, {required int side});
}

/// A small attachment from a visible message, without fetching or saving it.
abstract interface class PostedFiles implements Core {
  Future<Uint8List?> postedBytes(FileUse post);
}

/// A core that gives the player films that were posted.
abstract interface class FilmStore implements Core {
  /// The file [part] of [item], once its first bytes are here. [closed] ends
  /// only this opening. Null if it or the session closed while waiting.
  Future<Film?> film(String chat, String item, int part, Future<void> closed);
}

/// A core whose files of others take only so much room on this device.
abstract interface class FileRoom implements Core {
  /// In bytes. Without a limit it is null. What this device sent takes [own]
  /// beside it, and always stays.
  Future<({int? limit, int own})> fileRoom();
  Future<void> setFileLimit(int? bytes);
}
