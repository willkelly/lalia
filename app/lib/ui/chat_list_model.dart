part of 'model.dart';

/// After how many days without a message a channel is folded away, and 0 for
/// never. The tables are in doc/design/chat-list.md.
const quietChoices = {
  7: '1 week',
  14: '2 weeks',
  30: '1 month',
  90: '3 months',
  0: 'Never',
};
const firstQuietDays = 14;

/// Another version may offer other times.
bool isQuietDays(Object? days) => days is int && days >= 0 && days <= 36500;
String quietLabel(int days) => quietChoices[days] ?? '$days days';

/// The channels of the sidebar in their groups.
extension ChatList on UiState {
  List<Chat> _sorted(Iterable<Chat> chats, List<String> ids) {
    final places = {for (final (i, id) in ids.indexed) id: i};
    final placed = [
      for (final c in chats)
        if (places.containsKey(c.id)) c,
    ]..sort((a, b) => places[a.id]!.compareTo(places[b.id]!));
    return [
      ...placed,
      for (final c in chats)
        if (!places.containsKey(c.id)) c,
    ];
  }

  List<Chat> get _ordered => _sorted(_channels, channelPrefs.order);
  bool pinned(String id) => channelPrefs.pinned.contains(id);

  bool _isQuiet(Chat c) => _quiet[c.id] == true && !pinned(c.id);

  /// The channels always shown: the pinned ones, then the others.
  List<Chat> get channels => [
    ..._sorted(
      _channels.where((c) => !c.archived && pinned(c.id)),
      channelPrefs.pinned,
    ),
    ..._ordered.where((c) => !c.archived && !pinned(c.id) && !_isQuiet(c)),
  ];

  List<Chat> get quietChannels => [
    for (final c in _ordered)
      if (!c.archived && _isQuiet(c)) c,
  ];

  List<Chat> get archivedChannels => [
    for (final c in _ordered)
      if (c.archived) c,
  ];

  /// Those with a row, also while the group is folded.
  List<Chat> get shownArchived => [
    for (final c in archivedChannels)
      if (archivedOpen || _needed(c.id)) c,
  ];

  List<Chat> get dms => [
    for (final c in chats)
      if (c.isDm) c,
  ];

  /// Every conversation, whether it has a row or not.
  List<Chat> get sidebarOrder => [
    ...channels,
    ...quietChannels,
    ...archivedChannels,
    ...dms,
  ];

  /// Every row of the sidebar.
  List<Chat> get shownOrder => [
    ...channels,
    if (quietOpen) ...quietChannels,
    ...shownArchived,
    ...dms,
  ];

  /// Unread messages in archived channels without a row. A quiet channel
  /// has none that count.
  int get hiddenUnread {
    final shown = {for (final c in shownArchived) c.id};
    return archivedChannels.fold(
      0,
      (sum, c) => shown.contains(c.id) ? sum : sum + loudCount(c.id),
    );
  }

  bool _needed(String id) =>
      isOpen(id) ||
      conv(id).keeps ||
      conv(id).box.text.isNotEmpty ||
      waitingFiles(id).isNotEmpty ||
      readingFiles(id).isNotEmpty ||
      flagged(id);

  /// Finds the quiet channels. Between two sorts a channel gets quiet only if
  /// its newest message becomes known, and never again once it was not. So
  /// nothing moves because it was read, restored or erased.
  void _findQuiet() {
    final now = _sortedAt?.nowMs;
    if (now == null) return;
    final days = channelPrefs.quietDays;
    final since = now - days * Duration.millisecondsPerDay;
    final found = {..._quiet};
    for (final c in _channels) {
      if (found[c.id] == false) continue;
      if (c.archived || loudCount(c.id) > 0 || _needed(c.id)) {
        found[c.id] = false;
      } else if (c.newestMessage case final last?) {
        found[c.id] = days > 0 && last < since;
      }
    }
    _quiet = found;
  }

  /// Sorts once a day, when something arrives from the core.
  void _sortList(CalendarMoment now) {
    DateTime day(CalendarMoment at) {
      final wall = calendarWall(at.nowMs, at.offset);
      return DateTime.utc(wall.year, wall.month, wall.day);
    }

    final before = _sortedAt;
    if (before != null && day(before) == day(now)) return;
    _sortedAt = now;
    _quiet = const {};
  }

  /// The row above or below [id] in its part of the group, or null.
  String? neighbour(String id, {required bool above}) {
    final part = [
      for (final c in channels)
        if (pinned(c.id) == pinned(id)) c.id,
    ];
    final at = part.indexOf(id);
    if (at < 0 || above && at == 0) return null;
    return part.elementAtOrNull(above ? at - 1 : at + 1);
  }

  List<String> get channelIds => [for (final c in _ordered) c.id];

  void _chooseList(ListChoice choice) {
    // It does not vanish from under the pointer.
    if (choice case PinChannel(:final chat, on: false) when pinned(chat)) {
      _quiet = {..._quiet, chat: false};
    }
    _install(choice.over(channelPrefs, channelIds));
  }

  void _install(ChannelPreferences choices) {
    if (channelPrefs.quietDays != choices.quietDays) _quiet = const {};
    channelPrefs = choices;
    _findQuiet();
  }

  /// The saved list is read after the first numbers were given.
  void _installSaved(ChannelPreferences choices) {
    final before = channelPrefs;
    _install(choices);
    if (before.quietDays != choices.quietDays ||
        !listEquals(before.order, choices.order) ||
        !listEquals(before.pinned, choices.pinned)) {
      numbers.clear();
      numberChats();
    }
  }
}

/// Folds or opens one of the two groups.
class ToggleGroup extends UiEvent {
  const ToggleGroup({required this.archived});
  final bool archived;
}

/// A change to the order, the pins or the time. It is made once more over the
/// saved choices if these are read only after it.
sealed class ListChoice extends ChannelInput {
  const ListChoice(super.scope);

  /// [channels] are all that the directory has, in the order of the list.
  ChannelPreferences over(ChannelPreferences saved, List<String> channels);
}

/// Puts a channel next to [target], which is in the same part of the group.
class MoveChannel extends ListChoice {
  const MoveChannel(super.scope, this.chat, this.target, {required this.after});
  final String chat;
  final String target;
  final bool after;

  @override
  ChannelPreferences over(ChannelPreferences saved, List<String> channels) {
    final pinned = saved.pinned.contains(chat);
    if (chat == target || pinned != saved.pinned.contains(target)) return saved;
    // Also those that are away keep their place.
    final ids = pinned
        ? [...saved.pinned]
        : {...saved.order, ...channels}.toList();
    if (!ids.contains(target) || !ids.remove(chat)) return saved;
    ids.insert(ids.indexOf(target) + (after ? 1 : 0), chat);
    final moved = List<String>.unmodifiable(ids);
    return pinned
        ? saved.copyWith(pinned: moved)
        : saved.copyWith(order: moved);
  }
}

class PinChannel extends ListChoice {
  const PinChannel(super.scope, this.chat, {required this.on});
  final String chat;
  final bool on;

  @override
  ChannelPreferences over(ChannelPreferences saved, List<String> channels) =>
      on == saved.pinned.contains(chat)
      ? saved
      : saved.copyWith(
          pinned: List.unmodifiable(
            on
                ? [...saved.pinned, chat]
                : saved.pinned.where((id) => id != chat),
          ),
        );
}

class SetQuietDays extends ListChoice {
  const SetQuietDays(super.scope, this.days);
  final int days;

  @override
  ChannelPreferences over(ChannelPreferences saved, List<String> channels) =>
      quietChoices.containsKey(days) ? saved.copyWith(quietDays: days) : saved;
}
