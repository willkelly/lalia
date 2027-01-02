part of 'model.dart';

/// The chats whose panes [event] touches, as it made [after] out of [before].
/// Null: any pane.
///
/// Only what happens all the time is looked at so closely. After everything
/// else every pane is built again. What [_everyPane] leaves out is never seen
/// in the pane of a chat.
Set<String>? touchedPanes(UiEvent event, UiState before, UiState after) {
  switch (event) {
    case CoreSnapshot() ||
        Scrolled() ||
        Displayed() ||
        LoadAround() ||
        Jumped() ||
        DraftChanged() ||
        DraftPreedit() ||
        MentionEvent() ||
        VoiceHears() ||
        LayoutEvent() ||
        // What others do, in the simulator.
        Inject():
      break;
    default:
      return null;
  }
  if (!alike(before._everyPane, after._everyPane)) return null;
  final core = after.core;
  final touched = core.changedChats(before.core);
  if (touched == null) return null;
  if (before.activeChat != after.activeChat) {
    touched.addAll([?before.activeChat, ?after.activeChat]);
  }
  for (final chat in {...before.convs.keys, ...after.convs.keys}) {
    final conv = after.convs[chat];
    if (!alike(before.convs[chat]?._onPane, conv?._onPane) ||
        // The log of the chat tells it again.
        conv?.displayFailedAt != null && conv?.displayFailedAt != core.rev) {
      touched.add(chat);
    }
  }
  if (before.commandEpoch != after.commandEpoch) {
    // The buttons of an extension count only as they were drawn.
    touched.addAll([?after.activeChat]);
  }
  // The next event of its calendar goes by the clock.
  if (after.activeChat case final active?
      when core.calendar?.any((row) => row.chat == active) ?? false) {
    touched.add(active);
  }
  return touched;
}

extension on Conv {
  List<Object?> get _onPane => [
    composer,
    message,
    _commandTarget,
    commandError,
    _recall,
    _earlier,
    sentAs,
    editing,
    copies,
    atEnd,
    at,
    limit,
    jump,
    jumped,
    restoreAnchor,
    catchUp,
    unread,
  ];
}

extension on UiState {
  /// What the pane of any chat may show or go by, without what the core and
  /// the chat itself say.
  List<Object?> get _everyPane => [
    clientId,
    edits,
    _looking,
    mentionReturn,
    writerError,
    _editing,
    channelPrefs,
    channelError,
    previewEpoch,
    baseline,
    _refusal,
    coreStopped,
    space,
    // Where the panes stand, without how large they are and which one is in
    // use.
    for (final sp in spaces) ...[
      sp.name,
      sp.layout,
      for (final col in sp.columns) ...[
        col.width,
        for (final item in col.items) ...[
          item.number,
          item.visits,
          item.cursor,
          item.slot,
        ],
      ],
    ],
    [for (final item in visibleItems) item.number],
    _previousLayout,
    trial,
    themeTrial,
    film,
    files,
    _restoring,
    dialog,
    _courierRequest,
    _blockRequest,
    voice,
    _talking,
    creation,
    _startingChat,
    _renaming,
    agenda,
    catalogWaiting,
    catalogUnconfirmed,
    folderSeq,
    folderBatch,
    folderError,
    jump,
    windowFocused,
    windowHidden,
    privateCard,
    _recipients,
    commandChoice,
    fit,
    lines,
    drawerOpen,
    choosing,
    discordRequest,
    reveal,
    revealToken,
    finding,
    title,
    filing,
    _images,
    _hiddenImages,
    _openSpoilers,
    _copies,
    _folderCopies,
    completedDownload,
    downloads,
    downloadError,
    revealDiscord,
    calendarRequests,
    calendarDrafts,
    dismissedEvents,
    catalogDrafts,
    aside,
    offering,
    browsing,
    stopping,
    numbers,
    pending,
    reacting,
    adding,
    undecided,
    notTaken,
    exchanging,
    removing,
    leaving,
    leftOut,
    _shown,
    _showing,
    _putAway,
    notPictures,
    voting,
  ];
}
