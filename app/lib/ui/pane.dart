import 'dart:async' show Timer, unawaited;
import 'dart:math';
import 'dart:ui' show PointerDeviceKind, SemanticsHitTestBehavior;
import 'dart:ui' as ui show Image, ImageByteFormat;

import 'package:flutter/foundation.dart'
    show TargetPlatform, defaultTargetPlatform, listEquals;
import 'package:flutter/gestures.dart'
    show DragStartBehavior, kDoubleTapTimeout, kPrimaryButton, kSecondaryButton;
import 'package:flutter/material.dart' hide Row;
import 'package:flutter/material.dart' as m show Row;
import 'package:flutter/rendering.dart'
    show
        MatrixUtils,
        RenderAbstractViewport,
        RenderParagraph,
        RenderSliverList,
        RenderSliverPadding,
        RenderViewport,
        RevealedOffset,
        SliverGeometry,
        SliverMultiBoxAdaptorParentData,
        ViewportOffset;
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';

import '../core/code_colours.dart';
import '../core/frb/api/extension_window.dart' show ExtensionPhaseDto;
import '../core/links.dart';
import '../core/markup.dart';
import '../core/note_desk.dart';
import '../core/outside.dart';
import '../core/protocol.dart';
import '../core/voice.dart' show JoinVoice;
import 'book_text.dart';
import 'calendar_time.dart';
import 'desktop_files.dart';
import 'extension_pane.dart';
import 'file_view.dart';
import 'files_pane.dart';
import 'film_view.dart';
import 'gif_picker.dart';
import 'hint.dart';
import 'ident.dart';
import 'inline_image.dart';
import 'key_fence.dart';
import 'keys.dart' show KeyContext;
import 'klipy.dart';
import 'link_card.dart';
import 'mention_names.dart';
import 'media_controls.dart' show textWidth;
import 'message_file.dart';
import 'message_menu.dart';
import 'message_picture.dart';
import 'message_text.dart';
import 'model.dart';
import 'path.dart' show splitPath;
import 'sidebar.dart'
    show
        AtLeast,
        Marker,
        OffButton,
        Pressable,
        channelOptions,
        silencedMark,
        two;
import 'store.dart';
import 'theme.dart';
import 'voice.dart' show VoiceCount;

part 'composer.dart';
part 'image_post.dart';
part 'mention_box.dart';
part 'message_code.dart';
part 'message_log.dart';
part 'message_prose.dart';
part 'message_row.dart';
part 'poll_view.dart';
part 'transcript.dart';

/// The reactions offered on every message, in wireframe order.
const reactionChoices = ['❤️', '👍', '😂', '🎉', '🔥', '👀', '😮', '😢'];

String _reactionLabel(String emoji, Reaction r, {required bool enabled}) {
  final count = r.members.length;
  final who = count == 1 ? '1 person' : '$count people';
  final key = emoji.replaceAll(labelControls, '\uFFFD');
  final label = '$who reacted with \u2068$key\u2069.';
  if (!enabled) return label;
  return r.mine ? '$label Remove yours' : '$label Add yours';
}

// Bound both layout work and spoken labels, even for a single long line
// or an unusually large cluster of combining characters.
String _bounded(String text, int limit) {
  if (text.length > limit) {
    var end = 0;
    for (final cluster in text.characters) {
      if (end + cluster.length > limit) break;
      end += cluster.length;
    }
    text = '${text.substring(0, end)}…';
  }
  return text;
}

String _excerpt(Store store, UiState s, Row row, {bool copying = false}) {
  final name = s.writerName(row);
  final author = copying ? copiedLabel(name) : name;
  final said = store
      .messageText(row, view: s)
      .read(hideSpoilers: true, copying: copying);
  final text = _bounded(
    said.trim().isNotEmpty
        ? said
        : row.files.isNotEmpty
        ? row.files.map((file) => file.name).join(', ')
        : row.outside?.lines.join(' ') ?? said,
    80,
  ).replaceAll(labelControls, ' ');
  if (s.core.networkId == null) return '$author: $text';
  // A fork disputes the order, not the authenticity of either post.
  final notice = row.disputed ? 'Disputed order · ' : '';
  return '$notice\u2066$author\u2069: \u2068$text\u2069';
}

/// The height of one line of the log at the usual text size: every line
/// of a message is exactly this high, with nothing between rows.  A
/// column's height in lines, less [itemChromeLines], is the lines of
/// log the model shares out among the items of a stack.
const double lineHeight = 25;

double _logSide(BuildContext context) {
  final width = MediaQuery.sizeOf(context).width;
  final narrow = width < 360 && width >= 6 * lineHeight * lineScale(context);
  return narrow ? Lalia.gap : Lalia.pad;
}

const safeAudience =
    'Safe mode: text only. Everyone on the network can read this channel. '
    'No conversation encryption. This device normally keeps messages for '
    'about a week after first receipt.';

bool safeAudienceInPane(UiState state) =>
    state.core.networkId != null &&
    state.hasSafeChannel &&
    !state.core.textOnly;

/// How many times [lineHeight] a line of the log is at the person's
/// text size: measured, since text is laid out in whole pixels at some
/// sizes.  A pane's header, divider and padding grow by the
/// same, so that they stay exactly [itemChromeLines] lines.
double lineScale(BuildContext context) =>
    _lineScales.putIfAbsent(MediaQuery.textScalerOf(context), () {
      final line = TextPainter(
        text: const TextSpan(
          text: ' ',
          style: TextStyle(fontSize: _logFontSize),
        ),
        strutStyle: logStrut,
        textScaler: MediaQuery.textScalerOf(context),
        textDirection: TextDirection.ltr,
      )..layout();
      final scale = line.height / lineHeight;
      line.dispose();
      return scale;
    });

final _lineScales = <TextScaler, double>{};

/// Icons and their buttons grow with a line of the log. Never shrink a
/// target, and leave room for a row of buttons in a narrow pane.
double iconScale(BuildContext context) => min(max(lineScale(context), 1), 1.5);

double listRowHeight(BuildContext context) =>
    max(34 * iconScale(context), 38 * lineScale(context)) + 14;

bool touchTargets(BuildContext context) =>
    Theme.of(context).materialTapTargetSize == MaterialTapTargetSize.padded;

double buttonSize(BuildContext context, double size) => max(
  size * iconScale(context),
  touchTargets(context) ? kMinInteractiveDimension : 0,
);

BoxConstraints iconButtonSize(BuildContext context, double size) =>
    BoxConstraints.tight(Size.square(size * iconScale(context)));

/// An icon, [size] across at the usual text size and [iconScale] times
/// that at the person's.  Every icon of the app is one of these.
class Glyph extends StatelessWidget {
  const Glyph(
    this.icon, {
    super.key,
    required this.size,
    this.color,
    this.semanticLabel,
  });

  final IconData icon;
  final double size;
  final Color? color;
  final String? semanticLabel;

  @override
  Widget build(BuildContext context) => Icon(
    icon,
    size: size * iconScale(context),
    color: color,
    semanticLabel: semanticLabel,
  );
}

const double _logFontSize = 15;

/// The height of a pane's header, and of the least a composer takes.
const double headerHeight = 42;
const double composerHeight = 64;

double extraChrome(BuildContext context, double scale) => touchTargets(context)
    ? max(0, kMinInteractiveDimension + 1 - headerHeight * scale)
    : 0;

/// The space above and below the rows of a log, together.  With the
/// header and the divider above an item it comes to
/// exactly [itemChromeLines] lines, so an item's share of lines is the
/// one-line messages it shows.
const double logPadding =
    itemChromeLines * lineHeight - headerHeight - StackDivider.height;

/// What makes every line of the log [lineHeight] high, whatever is
/// written in it.
const logStrut = StrutStyle(
  fontSize: _logFontSize,
  height: lineHeight / _logFontSize,
  forceStrutHeight: true,
);

/// How close to the bottom still counts as following the latest line.
const double endSlack = 6;

/// What a drag carries under the pointer, and what a place it can be
/// dropped on says while it is held there.
class DragLabel extends StatelessWidget {
  const DragLabel(this.text, {super.key});

  final String text;

  @override
  Widget build(BuildContext context) => Material(
    color: Look.of(context).selected,
    borderRadius: BorderRadius.circular(6),
    child: Center(
      widthFactor: 1,
      heightFactor: 1,
      child: Padding(padding: const EdgeInsets.all(8), child: Text(text)),
    ),
  );
}

/// A timestamp as local HH:MM.  Timestamps come from other peers, so one
/// outside what a date can hold shows as nothing rather than failing.
String clock(int? ts, [CalendarOffset offset = deviceOffset]) {
  final t = transcriptTime(ts, offset);
  if (t == null) return '';
  return shortClock(t);
}

Widget _dateDivider(BuildContext context, String label) => Padding(
  padding: const EdgeInsets.symmetric(vertical: 6),
  child: m.Row(
    mainAxisAlignment: MainAxisAlignment.center,
    children: [
      Expanded(child: Divider(height: 1, color: Look.of(context).divider)),
      Flexible(
        flex: 6,
        fit: FlexFit.loose,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: Lalia.gap),
          child: Text(
            label,
            textAlign: TextAlign.center,
            style: Lalia.caseFor(
              (Lalia.privateFonts ? Lalia.tabular : Lalia.sans).copyWith(
                fontSize: 12,
                color: Look.of(context).soft,
              ),
              label,
            ),
          ),
        ),
      ),
      Expanded(child: Divider(height: 1, color: Look.of(context).divider)),
    ],
  ),
);

class PaneView extends StatefulWidget {
  const PaneView({
    super.key,
    required this.store,
    required this.chat,
    this.passOn = false,
    this.canOpenSetup = false,
    required this.focusNode,
    required this.paneDrafts,
    required this.headerFocus,
    required this.showMenu,
    required this.arrange,
    required this.folded,
  });

  final Store store;

  /// Whether typing that arrives here on its way to the active item
  /// is let through to be passed on.
  final bool passOn;
  final bool canOpenSetup;
  final String chat;
  final FocusNode focusNode;
  final PaneDrafts paneDrafts;
  final FocusNode headerFocus;

  /// Whether to offer a button that opens the sidebar drawer.
  final bool showMenu;

  /// Whether to offer the buttons that stack and unstack columns: only
  /// where columns show side by side.
  final bool arrange;

  /// Whether this item stands alone for a stack the window cannot show.
  final bool folded;

  @override
  State<PaneView> createState() => _PaneViewState();
}

/// Builds the pane again when the store changes what it shows, and only then.
/// A page can show anything.
class _PaneViewState extends State<PaneView> {
  Store get store => widget.store;
  String get chat => widget.chat;
  bool get canOpenSetup => widget.canOpenSetup;
  FocusNode get focusNode => widget.focusNode;
  PaneDrafts get paneDrafts => widget.paneDrafts;
  FocusNode get headerFocus => widget.headerFocus;
  bool get showMenu => widget.showMenu;
  bool get arrange => widget.arrange;
  bool get folded => widget.folded;

  @override
  void initState() {
    super.initState();
    _listen();
  }

  // The last frame of a window can come after its store was closed.
  void _listen() {
    if (!store.closed) store.addListener(_onStore);
  }

  @override
  void didUpdateWidget(PaneView old) {
    super.didUpdateWidget(old);
    if (old.store != widget.store) {
      old.store.removeListener(_onStore);
      _listen();
    }
  }

  @override
  void dispose() {
    widget.store.removeListener(_onStore);
    super.dispose();
  }

  void _onStore() {
    if (store.touched?.contains(chat) != false ||
        store.state.page(chat) != null) {
      setState(() {});
    }
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final s = store.state;
    final id = chat;
    final active = s.activeChat == id;
    final scale = lineScale(context);
    final touch = touchTargets(context);
    // With large text the disclosure and two full-height bars could
    // otherwise leave no log at all. Trim padding, not the text.
    final compact = s.core.networkId != null && scale > 1.5;
    final header = max(
      compact ? lineHeight * scale + 1 : headerHeight * scale,
      touch ? kMinInteractiveDimension + 1 : 0.0,
    );
    final blocked = s.isDirect(id) && s.core.blockedAfterReset(id.substring(1));
    return Semantics(
      identifier: ident('pane', id),
      container: true,
      explicitChildNodes: true,
      child: GestureDetector(
        behavior: HitTestBehavior.translucent,
        // A click anywhere in a pane, not a button for the whole of it:
        // the semantics tree offers to press only what can take focus.
        excludeFromSemantics: true,
        onTap: () => store.dispatch(FocusItem(id)),
        child: Container(
          color: active ? look.bg : look.inactivePane,
          // Keep the wrapper mounted when focus moves. A new parent would
          // disconnect the text box from an input method.
          foregroundDecoration: BoxDecoration(
            border: active && s.items.length > 1
                ? Border(left: BorderSide(color: look.accent, width: 3))
                : null,
          ),
          child: AtLeast(
            height: header,
            alignment: Alignment.topCenter,
            builder: (context, box) => Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (s.finding case final search? when search.chat == id)
                  SizedBox(
                    height: header,
                    child: _FindBar(
                      store,
                      id,
                      search.query,
                      box.maxWidth,
                      headerFocus,
                    ),
                  )
                else if (s.title case final title? when title.chat == id) ...[
                  SizedBox(
                    height: header,
                    child: _TitleField(store, title, headerFocus),
                  ),
                  if (title.error ??
                          (title.sent == null &&
                                  // Without an answer the old name may be
                                  // another one already.
                                  (title.tried.isNotEmpty ||
                                      title.text.trim() != title.name) &&
                                  s.channelNameTaken(title.text, except: id)
                              ? nameTaken
                              : null)
                      case final words?)
                    ColoredBox(
                      color: look.panelRaised,
                      child: Padding(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 16,
                          vertical: 6,
                        ),
                        child: Semantics(
                          identifier: 'title-words',
                          liveRegion: true,
                          child: Text(words),
                        ),
                      ),
                    ),
                ] else
                  _header(context, s, id, active, box.maxWidth, header, touch),
                if (s.mentionReturn?.chat == id)
                  if (s.missingMention case final reason?)
                    Padding(
                      padding: EdgeInsets.symmetric(
                        horizontal: _logSide(context),
                        vertical: 6,
                      ),
                      child: Semantics(liveRegion: true, child: Text(reason)),
                    ),
                if (s.page(id) != null)
                  Expanded(child: _page(id))
                else ...[
                  if (blocked)
                    ConstrainedBox(
                      constraints: BoxConstraints(
                        maxHeight: min(
                          (minItemLines * lineHeight + logPadding) * scale,
                          box.maxHeight - header,
                        ),
                      ),
                      child: SingleChildScrollView(
                        child: TextButton(
                          onPressed:
                              s.directMember(id.substring(1)) &&
                                  !s.core.pendingBlock(id.substring(1)) &&
                                  !s.savingBlocks &&
                                  s.coreStopped == null &&
                                  s.core.networkReadOnly == null
                              ? () => store.dispatch(
                                  SetDmBlock(
                                    s.memberScope,
                                    id.substring(1),
                                    blocked: false,
                                  ),
                                )
                              : null,
                          child: Text(s.blockLabel(id.substring(1))),
                        ),
                      ),
                    ),
                  if (!blocked &&
                      s.dialog == null &&
                      !s.typesInHeader &&
                      s.hasCalendar(id) &&
                      s.core.calendarUsable &&
                      s.core.calendar!.isNotEmpty &&
                      box.maxHeight - header >= 10 * lineHeight * scale)
                    _nextEvent(context, id),
                  Expanded(
                    child: Log(
                      key: ValueKey(ident('log', id)),
                      store: store,
                      chat: id,
                      canOpenSetup: canOpenSetup,
                    ),
                  ),
                  if (!s.conv(id).atEnd)
                    SizedBox(
                      height: min(36 * scale, (box.maxHeight - header) / 3),
                      child: _toLatest(context, s, id),
                    ),
                ],
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _vacancy(String key) {
    final names = store.state.slotChoices();
    return ListView(
      primary: false,
      children: [
        if (names.isEmpty)
          const ListTile(title: Text('No other chats are available.')),
        for (final MapEntry(key: id, value: label) in names.entries)
          ListTile(
            key: ValueKey(('fill', key, id)),
            title: Text(label),
            onTap: () => store.dispatch(FillSlot(key, id)),
          ),
      ],
    );
  }

  /// What [UiState.page] names. [focusNode] is for what has the keyboard while
  /// this pane is the active one.
  Widget _page(String key) => switch (key.split(':').first) {
    'choose' => _vacancy(key),
    'extension' => ExtensionPane(store, key, focusNode, paneDrafts),
    filmPane => switch (store.film) {
      final film? => FilmView(store, film, keyboard: focusNode),
      null => const SizedBox(),
    },
    _ when isFilesPane(key) => FilesPane(
      key: ValueKey(key),
      store: store,
      id: key,
      focusNode: focusNode,
    ),
    _ => const SizedBox(),
  };

  // The peer publishes schedules separately from posts. Show the same
  // next event the agenda opens on, without inventing a transcript row.
  Widget _nextEvent(BuildContext context, String chat) {
    final look = Look.of(context);
    final agenda = CalendarAgenda(chat, store.calendarTime);
    final rows = agenda.events(store.state.core);
    final first = agenda.firstLive(rows);
    if (first < 0) return const SizedBox.shrink();
    final row = rows[first];
    final event = row.details!;
    final now = event.allDay
        ? agenda.today.millisecondsSinceEpoch
        : agenda.time.nowMs;
    if (event.startMs - now > 2 * Duration.millisecondsPerDay ||
        store.state.dismissedEvents.contains(row.bannerKey)) {
      return const SizedBox.shrink();
    }
    final time = eventRange(
      event,
      today: agenda.today,
      offset: agenda.time.offset,
      use24Hour: MediaQuery.alwaysUse24HourFormatOf(context),
    );
    return ColoredBox(
      color: look.panelRaised,
      child: m.Row(
        children: [
          Expanded(
            child: Pressable(
              identifier: ident('next-event', chat),
              radius: 0,
              label: 'Open calendar · ${event.title} · $time',
              onTap: () =>
                  store.dispatch(ShowCalendar(chat, time: store.calendarTime)),
              child: Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: 14,
                  vertical: 8,
                ),
                child: m.Row(
                  children: [
                    Glyph(Icons.event_outlined, size: 18, color: look.accent),
                    const SizedBox(width: 10),
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            event.title,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(fontWeight: FontWeight.w600),
                          ),
                          Text(
                            time,
                            maxLines: 2,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(fontSize: 13, color: look.soft),
                          ),
                        ],
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
          Hint.button(
            'Dismiss event reminder',
            Glyph(Icons.close, size: 16, color: look.soft),
            () => store.dispatch(DismissEvent(row)),
          ),
        ],
      ),
    );
  }

  Widget _header(
    BuildContext context,
    UiState s,
    String id,
    bool active,
    double width,
    double height,
    bool touch,
  ) {
    final look = Look.of(context);
    final chat = s.chat(id);
    final name = chat?.name ?? s.name(id) ?? id;
    final labelName = s.labelName(id, name);
    final at = s.place(id)!;
    final columns = s.spaces[at.space].columns;
    final stack = columns[at.column].items;
    final left = at.column > 0 ? columns[at.column - 1] : null;
    final compact = width < 480;
    final titleSize = compact ? 16.0 : 19.0;
    final target = touch
        ? kMinInteractiveDimension
        : (compact ? 28 : 32) * iconScale(context);
    final scaler = MediaQuery.textScalerOf(context);
    // Four em and a quarter-em gap before allocating buttons.
    final nameWidth = 4.25 * scaler.scale(titleSize);
    final markerWidth = folded ? 8 + 3 * scaler.scale(13) : 0.0;
    _HeaderAction action(String name, IconData icon, UiEvent event) =>
        _HeaderAction(name, icon, () => store.dispatch(event));
    final history = active ? s.discordHistory : null;
    _HeaderAction page(
      DiscordDirection direction,
      String label,
      IconData icon,
    ) => _HeaderAction(
      label,
      icon,
      history != null && s.discordRequest == null
          ? () => store.dispatch(BrowseDiscord(history, direction, chat: id))
          : null,
      identifier: ident('discord-${direction.name}', id),
    );
    final folderNotice = s.folderNotice(id);
    final network = s.core.networkId != null;
    final close = action('Close $labelName', Icons.close, CloseItem(id));
    final actions = [
      if (active) ...[
        if (folderNotice != null)
          _HeaderAction(
            folderNotice,
            Icons.folder_shared_outlined,
            () => store.dispatch(ShowFolders.header(id)),
            identifier: ident('folder-notice', id),
            badge: true,
          ),
        if (s.canJoinVoice(id))
          _HeaderAction(
            switch (s.voice!.places[id]?.length) {
              null => 'Join voice. ${joinWords(s)}',
              final n => 'Join voice, $n there. ${joinWords(s)}',
            },
            joinOpens(s) ? Icons.headset_mic_outlined : Icons.headset_outlined,
            () => store.dispatch(DoVoice(JoinVoice(id))),
            identifier: ident('voice-join', id),
            badge: s.voice!.places.containsKey(id),
          ),
        if (history?.older != null)
          page(DiscordDirection.older, 'Older Discord messages', Icons.history),
        if (history?.newer != null) ...[
          page(
            DiscordDirection.newer,
            'Newer Discord messages',
            Icons.arrow_downward,
          ),
          page(
            DiscordDirection.latest,
            'Latest Discord messages',
            Icons.vertical_align_bottom,
          ),
        ],
        if (chat != null)
          action('Search in conversation', Icons.search, FindInChat(id)),
        action(
          'Open beside',
          Icons.vertical_split_outlined,
          const OpenPicker(beside: true),
        ),
        if (s.hasCalendar(id))
          _HeaderAction(
            'Calendar',
            Icons.calendar_month,
            () => store.dispatch(ShowCalendar(id, time: store.calendarTime)),
            identifier: ident('calendar', id),
          ),
        if (store.core is NotesCore && s.listed(id))
          _HeaderAction(
            'Notes',
            Icons.description_outlined,
            () => store.dispatch(ShowNotes(id)),
            identifier: ident('notes', id),
          ),
        // A paired catalog can be browsed before any file is shared.
        if (s.hasSharedFiles(id))
          _HeaderAction(
            'Shared files',
            Icons.snippet_folder_outlined,
            () => store.dispatch(ShowFiles(id)),
            identifier: ident('files', id),
          ),
        if (arrange && left != null && left.items.length < maxStack)
          action(
            'Stack under ${s.labelName(left.items.last.chat)}',
            Icons.subdirectory_arrow_left,
            StackColumn(id, under: left.item.chat),
          ),
        if (arrange && stack.length > 1)
          action(
            'Move to its own column',
            Icons.subdirectory_arrow_right,
            const Expel(),
          ),
      ],
      if (s.closes(id) && (!network || !active)) close,
    ];
    final discord = s.isDiscord(id);
    final safe = id == safeChannel.id && safeAudienceInPane(s);
    final encryptedChannel =
        network && id != safeChannel.id && chat?.encrypted == true;
    final longKind = discord || chat?.encrypted == true;
    final shown = s.page(id);
    final kind = shown != null
        ? shown.kind
        : chat == null
        ? 'Unavailable'
        : chat.isDm
        ? 'Direct message · Private'
        : discord
        ? 'Discord · Incoming only'
        : encryptedChannel
        ? 'Encrypted channel'
        : 'Channel';
    final detail = TextStyle(fontSize: 13, color: look.dim);
    // Count Lalia members in public chats, never Discord participants.
    final members =
        (id == generalChannel.id ||
                id == safeChannel.id ||
                discord ||
                isNativeChannel(id)) &&
            s.listed(id) &&
            chat?.kind == 'channel'
        ? s.core.networkMemberCount
        : null;
    final presence = chat?.isDm == true ? s.directPresence(id) : null;
    final peerOnline = presence?.connected == true;
    final hint = members != null
        ? '${discord ? 'Lalia members' : 'Members'} · $members'
        : peerOnline
        ? '· ${presence!.label.toLowerCase()}'
        : null;
    final member = discord ? 'Lalia member' : 'member';
    final hintLabel = members == null
        ? presence?.label.toLowerCase() ?? ''
        : '$members $member${members == 1 ? '' : 's'}';
    final hintStyle = peerOnline
        ? TextStyle(fontSize: titleSize, color: look.online)
        : TextStyle(fontSize: 15, color: look.chrome);
    // Keep the whole count or status together. When space runs out the
    // name also speaks the details that no longer fit beside it.
    Widget title(double room, bool showKind, bool showHint) => m.Row(
      children: [
        Flexible(
          flex: longKind ? 1 : 3,
          child: Text(
            name,
            semanticsLabel: [
              labelName,
              if (!showKind || kind == 'Channel') kind,
              if (!showHint && hint != null) hintLabel,
            ].join(', '),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: titleSize,
              // A network header can be only one scaled log line high.
              height: 1.25,
              fontWeight: FontWeight.w700,
              color: Look.of(context).chrome,
            ),
          ),
        ),
        if (showHint && peerOnline && hint != null)
          Padding(
            padding: const EdgeInsets.only(left: 8),
            child: Text(hint, semanticsLabel: hintLabel, style: hintStyle),
          ),
        // What marks it is never cut: in a header too narrow for it at
        // the person's text size it is drawn smaller.
        ConstrainedBox(
          constraints: BoxConstraints(
            maxWidth: max(room / 4, room - nameWidth),
          ),
          child: FittedBox(
            fit: BoxFit.scaleDown,
            child: m.Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                if (!active) Marker(state: s, chat: id, filled: true),
                if (active && s.silenced(id)) silencedMark(context),
                if (stack.length > 1 && !folded)
                  Semantics(
                    label: '${at.item + 1} of ${stack.length} in stack',
                    child: Padding(
                      padding: const EdgeInsets.only(left: 8),
                      child: m.Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          for (var i = 0; i < stack.length; i++)
                            Container(
                              margin: const EdgeInsets.only(right: 2),
                              width: 9,
                              height: 3,
                              decoration: BoxDecoration(
                                color: i == at.item
                                    ? (active
                                          ? Look.of(context).accent
                                          : Look.of(context).soft)
                                    : Look.of(context).dialogLine,
                                borderRadius: BorderRadius.circular(2),
                              ),
                            ),
                        ],
                      ),
                    ),
                  ),
                if (folded)
                  Padding(
                    padding: const EdgeInsets.only(left: 8),
                    child: Text(
                      '${at.item + 1}/${stack.length}',
                      semanticsLabel:
                          '${at.item + 1} of ${stack.length} in stack',
                      maxLines: 1,
                      style: detail.copyWith(color: Look.of(context).chrome),
                    ),
                  ),
              ],
            ),
          ),
        ),
        if (showKind && kind != 'Channel')
          Expanded(
            flex: longKind ? 1 : 2,
            child: Padding(
              padding: const EdgeInsets.only(left: 10),
              child: Text(
                kind,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: detail,
              ),
            ),
          ),
      ],
    );
    final rule = active && s.visibleItems.length > 1 ? look.accent : look.line;
    return Container(
      height: height,
      padding: EdgeInsets.symmetric(horizontal: compact ? 6 : 16),
      decoration: BoxDecoration(
        border: Border(bottom: BorderSide(color: rule)),
      ),
      child: m.Row(
        children: [
          if (showMenu)
            _HeaderAction(
              'Conversations',
              Icons.menu,
              () => store.dispatch(const DrawerChanged(true)),
              more: s.inVoice == 0
                  ? null
                  : (sign: VoiceCount(s), words: s.inVoiceWords),
            ).button(context, target),
          if (s.mentionReturn?.chat == id)
            action(
              'Back to Mentions',
              Icons.arrow_back,
              const OpenMentions(),
            ).button(context, target),
          if (!compact && s.numbers[id] != null) ...[
            Text(
              two(s.numbers[id]),
              style: Lalia.tabular.copyWith(
                fontSize: 17,
                fontWeight: FontWeight.w700,
                color: look.chrome,
              ),
            ),
            const ExcludeSemantics(
              child: Padding(
                padding: EdgeInsets.symmetric(horizontal: 8),
                child: Text('·'),
              ),
            ),
          ],
          Expanded(
            child: LayoutBuilder(
              builder: (context, box) {
                // Use this pane's actual remainder after the drawer and
                // number. Reserve enough space for incoming-only and
                // encryption labels. Spend the last slot on More if needed.
                final share = longKind ? 2 : 5 / 3;
                // Leave room for the audience before spending space on
                // buttons or counts. The full disclosure is available by
                // hover, tap and screen reader even at large text sizes.
                final audienceWidth = safe ? scaler.scale(13) * 7 : 0.0;
                final reserve =
                    nameWidth * (compact || safe ? 1 : share) +
                    markerWidth +
                    audienceWidth;
                final trailingClose =
                    network &&
                    active &&
                    s.closes(id) &&
                    box.maxWidth >= reserve + 2 * target;
                final available = max(
                  1,
                  ((box.maxWidth - reserve) / target).floor() -
                      (trailingClose ? 1 : 0),
                );
                final slots = network
                    ? min(compact || trailingClose ? 2 : 3, available)
                    : available;
                final options = active && s.hasOptions(id);
                final resize = active && arrange;
                final menuClose =
                    network && active && s.closes(id) && !trailingClose;
                final overflow =
                    actions.length > slots || menuClose || options || resize;
                final count = overflow
                    ? min(slots - 1, actions.length)
                    : actions.length;
                final room =
                    box.maxWidth -
                    target *
                        (count + (overflow ? 1 : 0) + (trailingClose ? 1 : 0));
                final hintWidth = hint == null
                    ? 0.0
                    : 20 +
                          TextPainter.computeWidth(
                            text: TextSpan(
                              text: hint,
                              style: DefaultTextStyle.of(
                                context,
                              ).style.merge(hintStyle),
                            ),
                            textDirection: Directionality.of(context),
                            textScaler: scaler,
                          );
                final showHint =
                    hint != null &&
                    room >= nameWidth + markerWidth + audienceWidth + hintWidth;
                final remaining = showHint ? room - hintWidth : room;
                final plain = title(
                  remaining,
                  !safe &&
                      !encryptedChannel &&
                      !compact &&
                      remaining >= reserve &&
                      !(peerOnline && showHint),
                  showHint,
                );
                // Only in the active pane: a first click there must not wait
                // for a second one.
                final publisher = extensionPublisher(id);
                final label = publisher != null
                    ? Hint(
                        'Extension by ${publisher.substring(0, 8)}…',
                        child: plain,
                      )
                    : active && s.canRenameChannel(id)
                    ? GestureDetector(
                        behavior: HitTestBehavior.opaque,
                        excludeFromSemantics: true,
                        onDoubleTap: () => store.dispatch(EditTitle(id)),
                        child: plain,
                      )
                    : plain;
                return m.Row(
                  children: [
                    Expanded(child: arrange ? _draggable(s, id, label) : label),
                    if (safe)
                      _SafeAudience(
                        width: max(
                          remaining * .42,
                          remaining -
                              nameWidth -
                              markerWidth -
                              scaler.scale(titleSize) * 2,
                        ),
                      ),
                    if (showHint && members != null)
                      Pressable(
                        identifier: ident('members', id),
                        label: discord
                            ? '$hintLabel. Show member list'
                            : '$hintLabel. Show Lalia members',
                        radius: Lalia.radius,
                        onTap: () => store.dispatch(
                          s.core.directMessages
                              ? const OpenPicker(filter: PickerFilter.people)
                              : const OpenMembers(),
                        ),
                        child: Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 10),
                          child: Center(
                            widthFactor: 1,
                            child: Text(hint, style: hintStyle),
                          ),
                        ),
                      ),
                    for (final a in actions.take(count))
                      a.button(context, target),
                    if (overflow)
                      Semantics(
                        identifier: ident('pane-actions', id),
                        container: true,
                        child: Hint.menu(
                          'More actions for $labelName',
                          Glyph(Icons.more_vert, size: 18, color: look.soft),
                          (icon) => PopupMenuButton<void>(
                            tooltip: '',
                            itemBuilder: (_) => [
                              for (final a in actions.skip(count)) a.menuItem(),
                              if (resize)
                                action(
                                  'Cycle column width',
                                  Icons.width_wide_outlined,
                                  CycleWidth(id),
                                ).menuItem(),
                              if (options) ...channelOptions(store, id),
                              if (menuClose) close.menuItem(),
                            ],
                            child: SizedBox(
                              width: target,
                              height: double.infinity,
                              child: Center(
                                child: Badge(
                                  isLabelVisible: actions
                                      .skip(count)
                                      .any((a) => a.badge),
                                  backgroundColor: look.amber,
                                  child: icon,
                                ),
                              ),
                            ),
                          ),
                          customChild: true,
                        ),
                      ),
                    if (trailingClose) close.button(context, target),
                  ],
                );
              },
            ),
          ),
        ],
      ),
    );
  }

  /// N02: a header drags its whole column, to be dropped on the lower
  /// edge of another.  The button beside it does the same without a
  /// pointer.
  Widget _draggable(UiState s, String id, Widget title) {
    final at = s.place(id)!;
    final names = [
      for (final item in s.spaces[at.space].columns[at.column].items)
        s.labelName(item.chat),
    ];
    return Hint(
      'Drag onto the lower edge of a column to stack',
      excludeFromSemantics: true,
      child: Draggable<String>(
        data: id,
        feedback: DragLabel(names.join(', ')),
        child: MouseRegion(cursor: SystemMouseCursors.grab, child: title),
      ),
    );
  }

  /// The way to the newest line, in a strip of its own: over the list it would
  /// take presses meant for the lines. The strip comes and goes in one frame.
  Widget _toLatest(BuildContext context, UiState s, String id) {
    final look = Look.of(context);
    final unread = s.badgeCount(id);
    final label = unread == 0
        ? 'Jump to latest'
        : unread == 1
        ? '1 new message'
        : '${UiState.unreadLabel(unread)} new messages';
    return FittedBox(
      fit: BoxFit.scaleDown,
      child: Semantics(
        identifier: ident('latest', id),
        container: true,
        child: ActionChip(
          materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
          label: Text(label, style: TextStyle(color: look.pillText)),
          backgroundColor: look.pill,
          side: BorderSide(color: look.pillLine),
          shape: const StadiumBorder(),
          onPressed: () => store.dispatch(JumpToLatest(id)),
        ),
      ),
    );
  }
}

Color _destinationColor(BuildContext context, bool incoming, bool dm) =>
    incoming
    ? Look.of(context).soft
    : dm
    ? Look.of(context).dmNumber
    : Look.of(context).accent;

/// A new name for the channel, at the place of its title.
class _TitleField extends StatefulWidget {
  const _TitleField(this.store, this.title, this.focus);
  final Store store;
  final TitleEdit title;
  final FocusNode focus;

  @override
  State<_TitleField> createState() => _TitleFieldState();
}

class _TitleFieldState extends State<_TitleField> {
  late final _text = TextEditingController();

  /// The present name is selected, so that typing replaces it.
  void _show() => _text.value = TextEditingValue(
    text: widget.title.text,
    selection: TextSelection(
      baseOffset: 0,
      extentOffset: widget.title.text.length,
    ),
  );

  @override
  void initState() {
    super.initState();
    _show();
    widget.focus.requestFocus();
  }

  @override
  void didUpdateWidget(_TitleField old) {
    super.didUpdateWidget(old);
    if (_text.text != widget.title.text) _show();
  }

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final store = widget.store, title = widget.title;
    final pending = title.sent != null;
    void save() => store.dispatch(const SaveTitle());
    Widget button(IconData icon, String label, VoidCallback? tap) =>
        Hint.button(
          label,
          Glyph(icon, size: 18),
          tap,
          constraints: BoxConstraints.tightFor(width: buttonSize(context, 32)),
          padding: EdgeInsets.zero,
        );
    return ColoredBox(
      color: look.panelRaised,
      child: m.Row(
        children: [
          const SizedBox(width: 16),
          Expanded(
            child: Semantics(
              identifier: 'rename-channel',
              child: TextField(
                focusNode: widget.focus,
                controller: _text,
                readOnly: pending,
                style: TextStyle(
                  fontSize: 19,
                  height: 1.25,
                  fontWeight: FontWeight.w700,
                  color: look.chrome,
                ),
                decoration: const InputDecoration.collapsed(
                  hintText: 'Name of the channel',
                ),
                onTapOutside: (_) {},
                onChanged: (name) => store.dispatch(ChannelRenamed(name)),
                onEditingComplete: save,
              ),
            ),
          ),
          if (pending) const Text('Saving…'),
          if (pending && store.state.canStopChannel)
            TextButton(
              onPressed: () => store.dispatch(const StopChannel()),
              child: const Text('Stop'),
            ),
          button(Icons.check, 'Save name', pending ? null : save),
          button(
            Icons.close,
            'Keep the old name',
            () => store.dispatch(const Escape()),
          ),
        ],
      ),
    );
  }
}

class _FindBar extends StatefulWidget {
  const _FindBar(this.store, this.chat, this.query, this.width, this.focus);
  final FocusNode focus;
  final Store store;
  final String chat;
  final String query;
  final double width;

  @override
  State<_FindBar> createState() => _FindBarState();
}

class _FindBarState extends State<_FindBar> {
  static const _searchWhole = 'Search the whole chat';
  late final _text = TextEditingController(text: widget.query);

  @override
  void initState() {
    super.initState();
    widget.focus.requestFocus();
  }

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final store = widget.store;
    final s = store.state;
    final chat = widget.chat;
    final query = widget.query;
    // It looks through the rows that are here, not through the whole chat.
    final part = s.core.loadedPart(chat);
    final whole = part == null || !part.hasOlder && !part.hasNewer;
    final hits = query.trim().isEmpty && s.finding?.target == null
        ? const <LogPosition>[]
        : s.messageMatches(query, chat).map(s.positionOf).toList();
    final index = hits.indexWhere((p) => p == s.finding?.target);
    final showLabel =
        query.trim().isNotEmpty &&
        (hits.isEmpty || index == hits.length - 1) &&
        widget.width >= MediaQuery.textScalerOf(context).scale(540);
    // The palette opens with the same words.
    final further = s.core.findsMessages
        ? () => store.dispatch(
            OpenPicker(filter: PickerFilter.messages, chat: chat),
          )
        : null;
    void move(int delta) {
      if (hits.isEmpty) return;
      final next = index < 0 ? 0 : (index + delta) % hits.length;
      store.dispatch(FindInChat(chat, query: query, target: hits[next]));
      widget.focus.requestFocus();
    }

    Widget button(IconData icon, String label, VoidCallback? tap) =>
        Hint.button(
          label,
          Glyph(icon, size: 18),
          tap,
          constraints: BoxConstraints.tightFor(width: buttonSize(context, 32)),
          padding: EdgeInsets.zero,
        );
    return ColoredBox(
      color: look.panelRaised,
      child: m.Row(
        children: [
          if (!showLabel && further != null)
            button(Icons.manage_search, _searchWhole, further)
          else
            const SizedBox(width: 12),
          Expanded(
            // What is beside the field changes with what is typed. A field
            // made anew has the focus, but gets no more letters.
            key: const ValueKey('query'),
            child: Focus(
              canRequestFocus: false,
              onKeyEvent: (_, event) {
                if (KeyContext.current().editor case final result?) {
                  return result;
                }
                if (event is KeyUpEvent ||
                    _text.value.composing.isValid ||
                    event.logicalKey != LogicalKeyboardKey.enter &&
                        event.logicalKey != LogicalKeyboardKey.numpadEnter) {
                  return KeyEventResult.ignored;
                }
                if (event is KeyDownEvent) {
                  move(HardwareKeyboard.instance.isShiftPressed ? 1 : -1);
                }
                return KeyEventResult.handled;
              },
              child: TextField(
                focusNode: widget.focus,
                controller: _text,
                decoration: InputDecoration.collapsed(
                  hintText: whole
                      ? 'Search ${s.labelName(chat)}'
                      : 'Search the messages loaded here',
                ),
                onTapOutside: (_) {},
                onChanged: (value) =>
                    store.dispatch(FindInChat(chat, query: value)),
                onEditingComplete: () {
                  if (KeyContext.current().editor == null) move(-1);
                },
              ),
            ),
          ),
          if (query.trim().isNotEmpty || hits.isNotEmpty)
            ConstrainedBox(
              constraints: BoxConstraints(
                maxWidth: (whole ? 82 : 128) * iconScale(context),
              ),
              child: Text(
                hits.isEmpty
                    ? whole
                          ? 'No matches'
                          : 'None in loaded part'
                    : index < 0
                    ? '${hits.length} matches'
                    : '${index + 1} of ${hits.length}',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(fontSize: 12, color: look.soft),
              ),
            ),
          if (showLabel && further != null)
            TextButton(onPressed: further, child: const Text(_searchWhole)),
          if (hits.isNotEmpty) ...[
            button(Icons.keyboard_arrow_up, 'Previous match', () => move(1)),
            button(Icons.keyboard_arrow_down, 'Next match', () => move(-1)),
          ],
          button(
            Icons.close,
            'Close search',
            () => store.dispatch(const Escape()),
          ),
        ],
      ),
    );
  }
}

class _SafeAudience extends StatelessWidget {
  const _SafeAudience({required this.width});

  final double width;

  @override
  Widget build(BuildContext context) {
    final em = MediaQuery.textScalerOf(context).scale(13);
    final label = width >= 23 * em
        ? 'Whole network · No conversation encryption · ~1 week'
        : width >= 15 * em
        ? 'Whole network · About a week'
        : width >= 8 * em
        ? 'Whole network'
        : 'Everyone';
    return Semantics(
      identifier: 'safe-audience',
      container: true,
      liveRegion: true,
      label: safeAudience,
      excludeSemantics: true,
      child: Hint(
        safeAudience,
        triggerMode: TooltipTriggerMode.tap,
        child: SizedBox(
          width: width,
          child: FittedBox(
            fit: BoxFit.scaleDown,
            alignment: Alignment.centerLeft,
            child: Text(
              label,
              style: TextStyle(fontSize: 13, color: Look.of(context).amber),
            ),
          ),
        ),
      ),
    );
  }
}

/// The same command, whether it fits beside the name or opens from More.
class _HeaderAction {
  const _HeaderAction(
    this.label,
    this.icon,
    this.press, {
    this.identifier,
    this.badge = false,
    this.more,
  });

  final String label;
  final IconData icon;
  final VoidCallback? press;
  final String? identifier;
  final bool badge;

  /// What the button shows beside its icon, and how that is spoken.
  final ({Widget sign, String words})? more;

  Widget _identified(Widget child) => identifier == null
      ? child
      : Semantics(identifier: identifier, container: true, child: child);

  Widget button(BuildContext context, double size) => _identified(
    Hint.button(
      label,
      badge
          ? Badge(
              backgroundColor: Look.of(context).amber,
              child: Glyph(icon, size: 18),
            )
          : more == null
          ? Glyph(icon, size: 18)
          : ExcludeSemantics(
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: Lalia.gap),
                child: m.Row(
                  mainAxisSize: MainAxisSize.min,
                  spacing: 6,
                  children: [Glyph(icon, size: 18), more!.sign],
                ),
              ),
            ),
      press,
      key: ValueKey('action:$label'),
      semanticLabel: more == null ? null : '$label, ${more!.words}',
      padding: EdgeInsets.zero,
      constraints: BoxConstraints(
        minWidth: size,
        minHeight: size,
        maxHeight: size,
        maxWidth: more == null ? size : double.infinity,
      ),
      color: Look.of(context).soft,
    ),
  );

  PopupMenuItem<void> menuItem() => PopupMenuItem<void>(
    enabled: press != null,
    onTap: press,
    child: _identified(Text(label)),
  );
}

/// The line between two items of a stack.  Dragging it gives lines of
/// one item to the other (N02); the model says how far it may go.
class StackDivider extends StatefulWidget {
  const StackDivider({
    super.key,
    required this.store,
    required this.above,
    required this.below,
    required this.lines,
    required this.linesBelow,
    required this.unit,
  });

  final Store store;

  /// The conversations of the items above and below.
  final String above;
  final String below;

  /// The lines of log the item above has, and the item below.
  final int lines;
  final int linesBelow;

  /// The height of a line in pixels.
  final double unit;

  /// How high the divider is drawn.
  static const double height = 7;

  @override
  State<StackDivider> createState() => _StackDividerState();
}

class _StackDividerState extends State<StackDivider> {
  /// How far the pointer has gone beyond the lines already moved.
  double _dragged = 0;

  void _move(int lines) =>
      widget.store.dispatch(MoveDivider(lines, above: widget.above));

  @override
  Widget build(BuildContext context) {
    final s = widget.store.state;
    final label =
        'Resize ${s.labelName(widget.above)} and '
        '${s.labelName(widget.below)}';
    final shrink = widget.lines > minItemLines;
    final grow = widget.linesBelow > minItemLines;
    return Semantics(
      identifier: ident('divider', widget.above),
      container: true,
      label: label,
      value: '${widget.lines} lines',
      // Neither item goes below its least.
      increasedValue: grow ? '${widget.lines + 1} lines' : null,
      decreasedValue: shrink ? '${widget.lines - 1} lines' : null,
      onIncrease: grow ? () => _move(1) : null,
      onDecrease: shrink ? () => _move(-1) : null,
      excludeSemantics: true,
      // A browser draws this as a slider that a pointer cannot focus,
      // and a click on that takes the page's focus from the composer
      // without Flutter hearing of it.  The pointer goes through to the
      // drag itself; assistive technology still has the slider.
      hitTestBehavior: SemanticsHitTestBehavior.transparent,
      child: Hint(
        label,
        child: MouseRegion(
          cursor: SystemMouseCursors.resizeRow,
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            dragStartBehavior: DragStartBehavior.down,
            onVerticalDragStart: (_) => _dragged = 0,
            onVerticalDragUpdate: (d) {
              _dragged += d.delta.dy;
              final lines = (_dragged / widget.unit).truncate();
              if (lines == 0) return;
              _dragged -= lines * widget.unit;
              _move(lines);
            },
            child: Container(
              height: StackDivider.height * lineScale(context),
              alignment: Alignment.center,
              child: Container(
                height: 2,
                width: 32,
                color: Look.of(context).divider,
              ),
            ),
          ),
        ),
      ),
    );
  }
}
