import 'dart:async' show Timer, unawaited;
import 'dart:math';
import 'dart:ui' show PointerDeviceKind, SemanticsHitTestBehavior;

import 'package:flutter/gestures.dart'
    show DragStartBehavior, kDoubleTapTimeout, kPrimaryButton;
import 'package:flutter/material.dart' hide Row;
import 'package:flutter/material.dart' as m show Row;
import 'package:flutter/rendering.dart'
    show RenderAbstractViewport, RenderParagraph, RenderSliverList;
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';

import '../core/links.dart';
import '../core/protocol.dart';
import 'calendar_time.dart';
import 'desktop_files.dart';
import 'file_view.dart';
import 'ident.dart';
import 'key_fence.dart';
import 'link_card.dart';
import 'model.dart';
import 'note_pane.dart';
import 'notes_sync.dart' show Typed;
import 'room.dart';
import 'sidebar.dart'
    show AtLeast, Marker, OffButton, Pressable, mutedMark, two;
import 'store.dart';
import 'theme.dart';
import 'watch.dart' show PanelOpened;

part 'composer.dart';
part 'message_log.dart';
part 'message_row.dart';
part 'transcript.dart';

/// The reactions offered on every message, in wireframe order.
const reactionChoices = ['❤️', '👍', '😂', '🎉', '🔥', '👀', '😮', '😢'];

// Peer text can be arbitrary. Keep it inside the label's isolate
// even if it contains a paragraph break or a pop directional isolate.
final _labelControls = RegExp(
  r'[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]',
);

String _reactionLabel(String emoji, Reaction r, {required bool enabled}) {
  final count = r.members.length;
  final who = count == 1 ? '1 person' : '$count people';
  final key = emoji.replaceAll(_labelControls, '\uFFFD');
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

String _excerpt(UiState s, Row row) {
  final author = s.memberName(row.author);
  final text = _bounded(row.text, 80).replaceAll(_labelControls, ' ');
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
    color: Lalia.selected,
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
  return '${two(t.hour)}:${two(t.minute)}';
}

Widget _dateDivider(String label) => Padding(
  padding: const EdgeInsets.symmetric(vertical: 6),
  child: m.Row(
    mainAxisAlignment: MainAxisAlignment.center,
    children: [
      const Expanded(child: Divider(height: 1, color: Lalia.divider)),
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
                color: Lalia.soft,
              ),
              label,
            ),
          ),
        ),
      ),
      const Expanded(child: Divider(height: 1, color: Lalia.divider)),
    ],
  ),
);

class PaneView extends StatelessWidget {
  const PaneView({
    super.key,
    required this.store,
    required this.chat,
    this.passOn = false,
    this.canOpenSetup = false,
    this.passNoteTyping,
    required this.focusNode,
    required this.showMenu,
    required this.arrange,
    required this.folded,
  });

  final Store store;

  /// Whether typing that arrives here on its way to the active item
  /// is let through to be passed on.
  final bool passOn;
  final bool canOpenSetup;
  final bool Function(TextEditingValue)? passNoteTyping;
  final String chat;
  final FocusNode focusNode;

  /// Whether to offer a button that opens the sidebar drawer.
  final bool showMenu;

  /// Whether to offer the buttons that stack and unstack columns: only
  /// where columns show side by side.
  final bool arrange;

  /// Whether this item stands alone for a stack the window cannot show.
  final bool folded;

  @override
  Widget build(BuildContext context) {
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
    final note = s.notes[id];
    final blocked = s.isDirect(id) && s.core.blockedAfterReset(id.substring(1));
    final pairedInvite =
        s.core.networkId == null &&
        store.watch.room?.chat == id &&
        !store.watch.open &&
        store.inviteFile == null;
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
          color: active ? Lalia.bg : Lalia.inactivePane,
          child: AtLeast(
            height: header,
            alignment: Alignment.topCenter,
            builder: (context, box) => Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                _header(context, s, id, active, box.maxWidth, header, touch),
                if (note != null && s.core.notesPaused)
                  Expanded(child: Center(child: Text(s.notesPauseLabel)))
                else if (note != null)
                  Expanded(
                    child: NoteView(
                      state: note,
                      budget: s.core.noteBudget,
                      current: s.currentNote(note.facts),
                      onContinue: switch (s.continuation) {
                        final prefix?
                            when !note.unavailable &&
                                note.facts?.successor == null &&
                                note.facts?.recoveryOnly == false =>
                          () => store.dispatch(
                            ContinueNotes(s.channelScope, prefix),
                          ),
                        _ => null,
                      },
                      onHide: s.core.networkId == null || note.unavailable
                          ? null
                          : () => store.dispatch(
                              ToggleChannelOption(
                                s.channelScope,
                                note.id,
                                NoteOption.hide,
                                target: !s.channelPrefs.hiddenNotes.contains(
                                  note.id,
                                ),
                              ),
                            ),
                      hidden: s.channelPrefs.hiddenNotes.contains(note.id),
                      draftError: store.draftError,
                      canType: () => store.state.canTypeIn(id, passOn: passOn),
                      passTyping: passNoteTyping,
                      onEvent: (event) => store.dispatch(NoteInput(id, event)),
                      audience: s.chat(note.chat)?.name,
                      onLeave: active && note.unavailable && s.jump == null
                          ? () => store.dispatch(const Escape())
                          : null,
                      memberName: s.memberName,
                      onLink: (uri) => store.dispatch(OpenLink('$uri')),
                      onNote: (id) => store.dispatch(OpenNote(note.chat, id)),
                      focusNode: focusNode,
                    ),
                  )
                else ...[
                  // Only paired offers without a post and simulator samples
                  // need a separate invitation outside the transcript.
                  if (blocked || pairedInvite)
                    ConstrainedBox(
                      constraints: BoxConstraints(
                        maxHeight: min(
                          (minItemLines * lineHeight + logPadding) * scale,
                          box.maxHeight - header,
                        ),
                      ),
                      child: SingleChildScrollView(
                        child: blocked
                            ? TextButton(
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
                              )
                            : RoomInvite(store: store, chat: id),
                      ),
                    ),
                  Expanded(
                    child: Stack(
                      children: [
                        Log(
                          key: ValueKey(ident('log', id)),
                          store: store,
                          chat: id,
                          canOpenSetup: canOpenSetup,
                        ),
                        if (!s.conv(id).atEnd) _pill(s, id),
                      ],
                    ),
                  ),
                ],
              ],
            ),
          ),
        ),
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
    final shareFolder = folderNotice == null && s.myFolder == null;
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
        if (s.isDirect(id))
          if (s.control(VoiceOp.dial, dial: id) case final call?)
            _HeaderAction(
              'Call $labelName',
              Icons.call_outlined,
              () => store.dispatch(VoiceEvent(call)),
              identifier: ident('call', id),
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
        if (!folded)
          action('Find a conversation', Icons.search, const OpenPicker()),
        action('Overview', Icons.grid_view, const OpenOverview()),
        if (folded)
          action('Find a conversation', Icons.search, const OpenPicker()),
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
        // A paired catalog can be browsed before any file is shared.
        if (s.hasSharedFiles(id))
          _HeaderAction(
            'Shared files',
            Icons.attach_file,
            () => store.dispatch(ShowFiles(id)),
            identifier: ident('files', id),
          ),
        if (folderNotice == null && s.hasFolders(id))
          _HeaderAction(
            shareFolder ? 'Share a folder…' : 'Shared folders',
            Icons.folder_shared_outlined,
            () => store.dispatch(ShowFolders.header(id, choose: shareFolder)),
            identifier: ident('folders', id),
          ),
        if (store.watch.watches && store.watch.hostsIn(id))
          _HeaderAction(
            'Watch together',
            Icons.live_tv_outlined,
            () => store.watching(PanelOpened(id)),
            identifier: ident('watch-open', id),
            badge:
                !store.watch.open &&
                store.watch.room?.chat == id &&
                store.watch.room?.status == 'preview',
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
      if (s.items.length > 1)
        action('Close $labelName', Icons.close, CloseItem(id)),
    ];
    final discord = s.isDiscord(id);
    final safe = id == safeChannel.id && safeAudienceInPane(s);
    final longKind = discord || chat?.encrypted == true;
    final kind = chat == null
        ? 'Shared note · ${s.chat(noteAt(id)?.chat ?? '')?.name ?? ''}'
        : chat.isDm
        ? 'Direct message · Private'
        : discord
        ? 'Discord · Incoming only'
        : s.core.networkId != null &&
              (id == generalChannel.id || s.isNative(id)) &&
              chat.encrypted == true
        ? 'Encrypted channel'
        : 'Channel';
    const detail = TextStyle(fontSize: 13, color: Lalia.dim);
    // Count Lalia members in public chats, never Discord participants.
    final members =
        (id == generalChannel.id ||
                id == safeChannel.id ||
                discord ||
                s.isNative(id)) &&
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
        ? TextStyle(fontSize: titleSize, color: Lalia.online)
        : const TextStyle(fontSize: 15, color: Lalia.chrome);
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
              if (!showKind) kind,
              if (!showHint && hint != null) hintLabel,
            ].join(', '),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: titleSize,
              // A network header can be only one scaled log line high.
              height: 1.25,
              fontWeight: FontWeight.w700,
              color: Lalia.chrome,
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
                if (active && s.muted(id)) mutedMark,
                if (folded)
                  Padding(
                    padding: const EdgeInsets.only(left: 8),
                    child: Text(
                      '${at.item + 1}/${stack.length}',
                      semanticsLabel:
                          '${at.item + 1} of ${stack.length} in stack',
                      maxLines: 1,
                      style: detail.copyWith(color: Lalia.chrome),
                    ),
                  ),
              ],
            ),
          ),
        ),
        if (showKind)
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
    // Echo the destination chip at the log, where the reader's eye is.
    final rule = active && s.visibleItems.length > 1
        ? Color.lerp(
            Lalia.line,
            _destinationColor(discord, chat?.isDm == true),
            .6,
          )!
        : Lalia.line;
    return Container(
      height: height,
      padding: EdgeInsets.symmetric(horizontal: compact ? 6 : 16),
      decoration: BoxDecoration(
        border: Border(bottom: BorderSide(color: rule)),
      ),
      child: m.Row(
        children: [
          if (showMenu)
            action(
              'Conversations',
              Icons.menu,
              const DrawerChanged(true),
            ).button(target),
          if (!compact && s.numbers[id] != null) ...[
            Text(
              two(s.numbers[id]),
              style: Lalia.tabular.copyWith(
                fontSize: 17,
                fontWeight: FontWeight.w700,
                color: Lalia.chrome,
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
                final slots = max(
                  1,
                  ((box.maxWidth - reserve) / target).floor(),
                );
                final overflow = actions.length > slots;
                final count = overflow ? slots - 1 : actions.length;
                final room = box.maxWidth - target * min(slots, actions.length);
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
                final label = title(
                  remaining,
                  !safe &&
                      !compact &&
                      remaining >= reserve &&
                      !(peerOnline && showHint),
                  showHint,
                );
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
                        onTap: () => store.dispatch(const OpenMembers()),
                        child: Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 10),
                          child: Center(
                            widthFactor: 1,
                            child: Text(hint, style: hintStyle),
                          ),
                        ),
                      ),
                    for (final a in actions.take(count)) a.button(target),
                    if (overflow)
                      Semantics(
                        identifier: ident('pane-actions', id),
                        container: true,
                        child: PopupMenuButton<void>(
                          tooltip: 'More actions for $labelName',
                          itemBuilder: (_) => [
                            for (final a in actions.skip(count)) a.menuItem(),
                          ],
                          child: SizedBox(
                            width: target,
                            height: double.infinity,
                            child: Center(
                              child: Badge(
                                isLabelVisible: actions
                                    .skip(count)
                                    .any((a) => a.badge),
                                backgroundColor: Lalia.amber,
                                child: const Glyph(
                                  Icons.more_vert,
                                  size: 18,
                                  color: Lalia.soft,
                                ),
                              ),
                            ),
                          ),
                        ),
                      ),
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
    return Tooltip(
      message: 'Drag onto the lower edge of a column to stack',
      excludeFromSemantics: true,
      child: Draggable<String>(
        data: id,
        feedback: DragLabel(names.join(', ')),
        child: MouseRegion(cursor: SystemMouseCursors.grab, child: title),
      ),
    );
  }

  Widget _pill(UiState s, String id) {
    final unread = s.badgeCount(id);
    final label = unread == 0
        ? 'Jump to latest'
        : unread == 1
        ? '1 new message'
        : '$unread new messages';
    return Positioned(
      bottom: 9,
      left: 0,
      right: 0,
      child: Center(
        child: Semantics(
          identifier: ident('latest', id),
          container: true,
          child: ActionChip(
            label: Text(label, style: const TextStyle(color: Lalia.pillText)),
            backgroundColor: Lalia.pill,
            side: const BorderSide(color: Lalia.pillLine),
            shape: const StadiumBorder(),
            onPressed: () => store.dispatch(JumpToLatest(id)),
          ),
        ),
      ),
    );
  }
}

Color _destinationColor(bool incoming, bool dm) => incoming
    ? Lalia.soft
    : dm
    ? Lalia.dmNumber
    : Lalia.accent;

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
      child: Tooltip(
        message: safeAudience,
        triggerMode: TooltipTriggerMode.tap,
        child: SizedBox(
          width: width,
          child: FittedBox(
            fit: BoxFit.scaleDown,
            alignment: Alignment.centerLeft,
            child: Text(
              label,
              style: const TextStyle(fontSize: 13, color: Lalia.amber),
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
  });

  final String label;
  final IconData icon;
  final VoidCallback? press;
  final String? identifier;
  final bool badge;

  Widget _identified(Widget child) => identifier == null
      ? child
      : Semantics(identifier: identifier, container: true, child: child);

  Widget button(double size) => _identified(
    IconButton(
      key: ValueKey('action:$label'),
      tooltip: label,
      padding: EdgeInsets.zero,
      constraints: BoxConstraints.tight(Size.square(size)),
      color: Lalia.soft,
      onPressed: press,
      // GTK exposes the tooltip as a description, not the button's name.
      icon: Semantics(
        label: label,
        child: badge
            ? Badge(backgroundColor: Lalia.amber, child: Glyph(icon, size: 18))
            : Glyph(icon, size: 18),
      ),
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
      child: Tooltip(
        message: label,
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
              child: Container(height: 2, width: 32, color: Lalia.divider),
            ),
          ),
        ),
      ),
    );
  }
}
