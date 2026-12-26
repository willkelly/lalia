import 'package:flutter/foundation.dart' show ValueListenable;

import 'core.dart';
import 'frb/api/folders.dart';
import 'protocol.dart' show FileUse;
import 'voice.dart' show PostedFilm;

/// Before the item of a file out of a shared folder. An item of a chat is
/// all hex.
const inFolder = 'folder:';

/// Whether this film lies in a shared folder, and not in a message.
bool isFolderFilm(PostedFilm film) => film.$2.startsWith(inFolder);

/// Whether this film is an own one that Lalia has not read yet. It plays only
/// here, straight from its folder. The letter after the share says it.
bool isUnreadFilm(PostedFilm film) {
  const at = inFolder.length + 96;
  final item = film.$2;
  return isFolderFilm(film) && item.length > at && item.startsWith('75', at);
}

/// Its owner has not read a file yet, and I have asked for it.
const fileAskedFor = 'Not ready yet, asked for';

/// Why a film of a folder ends or does not begin, alone and together. True
/// also if only the film is gone from the folder.
const folderFilmGone = 'This film is no longer shared.';

/// Why any other file of a folder does not come.
const folderGone = 'This folder is no longer shared.';

/// Until the core says more.
const noFolders = FoldersDto(
  known: false,
  can: FoldersCanDto(share: false, load: false, follow: false, watch: false),
  shared: [],
  newFiles: 0,
  asked: [],
  waited: [],
);

/// A core with shared folders. What comes of each call stands in [folders] and
/// [folderAnswers]; an exception carries words for the person.
abstract interface class FolderStore implements Core {
  /// Which folders there are, and what is new. Always there, for the sidebar.
  ValueListenable<FoldersDto> get folders;

  /// The newest answer to each open view, by its key. It can still be one to
  /// an older question of this view: `question` says which. A view without
  /// one has not been answered.
  ValueListenable<Map<String, FolderAnswerDto>> get folderAnswers;

  /// All views that are open now, instead of those before.
  void showFolderViews(List<FolderViewAskDto> views);

  /// How it stands with a file on this computer, as for a file of a chat. The
  /// commands for files take it in the same way.
  FileUse? useOf(FolderFileDto row);

  /// The name of a film, for playing it and for the room where people watch it
  /// together. Null while its owner has not read it, except for that owner, who
  /// can play it alone.
  PostedFilm? filmOf(FolderFileDto row);

  /// The same once its owner has read it: they are asked to do that first.
  /// While this goes on the file stands among [FoldersDto.waited]. Null if the
  /// file is not shared any more, or after [cancelRead].
  Future<PostedFilm?> filmWhenRead(FolderFileDto row);
  void cancelRead(String share, String path);

  /// Gets a file as soon as its owner has read it, or not any more. It stands
  /// among [FoldersDto.asked] until then.
  Future<void> getWhenRead(String share, String path, {required bool on});

  /// Every file that fits the question and is not here, also those that no
  /// answer has shown and those that are not ready yet.
  Future<List<FolderPickDto>> pickFiles(FolderQuestionDto question);

  /// How it stands with the chosen files, in their order.
  Future<List<FolderPickStateDto>> checkPicks(List<FolderPickDto> picks);

  /// Gets those that are still good, and says of each whether it was. Of a
  /// file that is here in another version, the new one comes beside it.
  Future<List<FolderPickStateDto>> getFiles(List<FolderPickDto> picks);

  /// [path] is a folder inside the shared one, or empty.
  Future<void> followFolder(
    String share,
    String path, {
    required bool onlyLater,
  });

  /// Ends the follow of exactly this folder.
  Future<void> stopFollow(String share, String path);

  /// These lists were on the screen. One that came since stays new.
  Future<void> markSeen(List<ListSeenDto> lists);

  /// What can be saved in the usual folder. Null if its disk does not say.
  Future<int?> folderRoom();

  /// Looks through a folder of this computer. Nobody hears of it before
  /// [shareFolder].
  Future<void> chooseFolder(String path);
  Future<void> cancelChoice();
  Future<void> shareFolder();
  Future<void> lookAgain(String share);
  Future<void> stopFolder(String share);

  /// Whether everybody could see a file that is saved in [path].
  Future<bool> isShared(String path);
}
