import 'dart:math';
import 'dart:ui' show SemanticsHitTestBehavior;

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart' hide Row;
import 'package:flutter/material.dart' as m show Row;
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';

import '../core/frb/api/folders.dart';
import '../core/protocol.dart';
import 'account_screen.dart';
import 'hint.dart';
import 'ident.dart';
import 'model.dart';
import 'pane.dart' show DragLabel, Glyph, iconScale, lineScale, touchTargets;
import 'person_row.dart';
import 'store.dart';
import 'theme.dart';
import 'updates.dart';
import 'voice.dart';

export 'person_row.dart' show Dot;

part 'files_sidebar.dart';

String two(int? n) => n == null ? '  ' : n.toString().padLeft(2, '0');

/// Keep the directory aligned even with proportional channel names.
TextStyle _type(double size, Color color, {FontWeight? weight}) =>
    Lalia.tabular.copyWith(fontSize: size, color: color, fontWeight: weight);

class Sidebar extends StatelessWidget {
  const Sidebar({super.key, required this.store, this.fold});

  final Store store;
  final Widget? fold;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final s = store.state;
    final width = (MediaQuery.sizeOf(context).width * 0.2).clamp(216.0, 240.0);
    // A live direct link is evidence for that peer alone. Several linked
    // devices can identify the same account, including another one of ours.
    final connected =
        <String, ({String? account, String name, Presence link})>{};
    if (s.online && s.core.networkId != null && !s.core.directMessages) {
      final local = s.core.localEndpoint;
      final members = s.core.networkMembers;
      String? owner(String? id) =>
          members == null ? s.core.networkNames[id]?.account : members[id];
      final own = owner(local);
      for (final endpoint in s.core.routes.keys) {
        final link = Presence.device(s, endpoint);
        if (!link.connected) continue;
        final account = owner(endpoint);
        if (members != null && account == null) continue;
        if (account != null && account == own) continue;
        if (account != null && s.convs.containsKey('@$account')) continue;
        final id = account ?? endpoint;
        final prior = connected[id];
        if (prior != null && prior.link.index <= link.index) continue;
        connected[id] = (
          account: account,
          name: s.memberName(endpoint),
          link: link,
        );
      }
    }
    // Only the groups the directory has; a heading is never left empty.
    final unread = s.unreadMentions;
    final count = unread == null || unread == 0
        ? null
        : unread > 99
        ? '99+'
        : '$unread';
    final channels = s.channels;
    final quiet = s.quietChannels;
    final archived = s.archivedChannels;
    final groups = [
      if (s.core.mentionRevision != null && s.coreStopped == null)
        [
          _RowBox(
            identifier: 'mentions',
            label: count == null ? 'Mentions' : 'Mentions, $count unread',
            selected: s.dialog is MentionsDialog,
            onTap: () => store.dispatch(const OpenMentions()),
            children: [
              const Glyph(Icons.alternate_email, size: 18),
              const SizedBox(width: 8),
              Expanded(child: _Line('Mentions', _type(15, look.text))),
              if (count != null) Badge(unread!, filled: true, label: count),
            ],
          ),
        ],
      if (channels.isNotEmpty || quiet.isNotEmpty || archived.isNotEmpty)
        [
          if (s.canCreateChannel)
            m.Row(
              children: [
                const Expanded(child: _Section('CHANNELS')),
                Pressable(
                  identifier: 'new-channel',
                  label: 'Create channel',
                  showHint: true,
                  radius: Lalia.radius,
                  onTap: () => store.dispatch(const OpenNewChannel()),
                  child: const SizedBox.square(
                    dimension: 40,
                    child: Glyph(Icons.add, size: 20),
                  ),
                ),
              ],
            )
          else
            const _Section('CHANNELS'),
          for (final c in channels) _Movable(store: store, chat: c),
          if (quiet.isNotEmpty)
            _GroupRow(
              store: store,
              archived: false,
              open: s.quietOpen,
              count: quiet.length,
            ),
          if (s.quietOpen)
            for (final c in quiet)
              ChatRow(key: ValueKey(c.id), store: store, chat: c),
          if (archived.isNotEmpty)
            _GroupRow(
              store: store,
              archived: true,
              open: s.archivedOpen,
              count: archived.length,
              unread: s.hiddenUnread,
            ),
          for (final c in s.shownArchived)
            ChatRow(key: ValueKey(c.id), store: store, chat: c),
        ],
      if (s.dms.isNotEmpty || s.core.messagesPeople || s.core.damagedChats > 0)
        [
          const _Section('DIRECT MESSAGES'),
          for (final c in s.dms)
            ChatRow(key: ValueKey(c.id), store: store, chat: c),
          if (s.core.damagedChats case final n when n > 0)
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
              child: Text(
                n == 1
                    ? '1 private chat is damaged on this device and comes '
                          'back from another device.'
                    : '$n private chats are damaged on this device and come '
                          'back from another device.',
                style: _type(13, look.amber),
              ),
            ),
          if (s.core.messagesPeople)
            Pressable(
              identifier: 'new-message',
              label: 'New direct message',
              radius: Lalia.radius,
              onTap: () =>
                  store.dispatch(const OpenPicker(filter: PickerFilter.people)),
              child: Padding(
                padding: const EdgeInsets.all(8),
                child: m.Row(
                  children: [
                    const Glyph(Icons.add, size: 18),
                    const SizedBox(width: 8),
                    Expanded(
                      child: _Line('New message…', _type(14, look.soft)),
                    ),
                  ],
                ),
              ),
            ),
        ],
      if (s.files.told.shared.isNotEmpty) [FilesSection(store: store)],
      if (connected.isNotEmpty)
        [
          const _Section('CONNECTED'),
          for (final MapEntry(key: id, value: (:account, :name, :link))
              in connected.entries)
            _ConnectedRow(
              key: ValueKey(ident('connected', id)),
              store: store,
              id: id,
              account: account,
              name: name,
              link: link,
            ),
        ],
      if (s.core.networkId != null && !s.core.simulated)
        [
          _RowBox(
            identifier: 'members',
            label: 'Members',
            selected: false,
            onTap: () => store.dispatch(const OpenMembers()),
            children: [
              Expanded(child: _Line('Members…', _type(15, look.text))),
            ],
          ),
        ],
    ];
    return Semantics(
      identifier: 'sidebar',
      container: true,
      explicitChildNodes: true,
      child: Container(
        width: width,
        clipBehavior: Clip.antiAlias,
        decoration: BoxDecoration(
          color: look.side,
          borderRadius: look.tileCorners,
        ),
        // Keep Find reachable even in a short window.
        child: AtLeast(
          height: 150 * lineScale(context),
          alignment: Alignment.topCenter,
          builder: (context, box) => Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (fold case final button?)
                m.Row(
                  children: [
                    Expanded(child: _Find(store: store)),
                    button,
                  ],
                )
              else
                _Find(store: store),
              Expanded(
                child: CustomScrollView(
                  slivers: [
                    _inList(const [UpdateLine()], top: Lalia.gap),
                    if (VoiceRooms.any(s))
                      SliverLayoutBuilder(
                        builder: (context, list) => PinnedHeaderSliver(
                          child: Material(
                            color: look.side,
                            child: Padding(
                              padding: const EdgeInsets.symmetric(
                                horizontal: Lalia.gap,
                              ),
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.stretch,
                                children: [
                                  VoiceRooms(
                                    store,
                                    heading: const _Section('VOICE'),
                                    height: list.viewportMainAxisExtent,
                                  ),
                                  if (groups.isNotEmpty) _between,
                                ],
                              ),
                            ),
                          ),
                        ),
                      ),
                    _inList([
                      for (final (i, group) in groups.indexed) ...[
                        if (i > 0) _between,
                        ...group,
                      ],
                    ], bottom: Lalia.gap),
                  ],
                ),
              ),
              _foot(context, s, lineScale(context)),
            ],
          ),
        ),
      ),
    );
  }

  static const _between = Divider(height: 17, indent: 8, endIndent: 8);

  /// Rows that scroll. All are built, so a jump can scroll to any of them.
  Widget _inList(List<Widget> rows, {double top = 0, double bottom = 0}) =>
      SliverPadding(
        padding: EdgeInsets.fromLTRB(Lalia.gap, top, Lalia.gap, bottom),
        sliver: SliverToBoxAdapter(
          // Paint hover and click above the sidebar's background and let the
          // ink scroll with the rows.
          child: Material(
            type: MaterialType.transparency,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: rows,
            ),
          ),
        ),
      );

  Widget _foot(BuildContext context, UiState s, double scale) {
    final look = Look.of(context);
    final status = _type(12, look.textDim);
    final readOnly = s.core.networkReadOnly != null;
    final network = s.core.networkId != null;
    var direct = 0, relay = 0, unknown = 0;
    if (network && s.online) {
      for (final route in s.core.routes.values) {
        if (route.status != 'online') continue;
        switch (route.path) {
          case 'direct':
            direct++;
          case 'relay':
            relay++;
          default:
            unknown++;
        }
      }
    }
    final connected = network ? direct + relay + unknown > 0 : s.online;
    final paths = [
      if (direct > 0) '$direct direct',
      if (relay > 0) '$relay relayed',
      if (unknown > 0) '$unknown with path unknown',
    ];
    final label = s.core.networkSafeSend && s.hasSafeChannel
        ? 'Safe mode only'
        : s.core.networkReceiveOnly
        ? 'Receive-only'
        : readOnly
        ? 'Read-only'
        : !network
        ? (connected ? 'Chat online' : 'Chat offline')
        : switch ((direct, relay, unknown)) {
            (0, 0, 0) => 'Offline',
            (0, _, 0) => 'Online via relay',
            _ => 'Online',
          };
    final presence = _Line(label, TextStyle(fontSize: 13, color: look.textDim));
    final counts = paths.isEmpty ? null : 'Peer links: ${paths.join(' · ')}';
    final indicator = m.Row(
      children: [
        Dot(connected && !readOnly ? look.accent : look.warning),
        const SizedBox(width: Lalia.gap),
        Expanded(child: presence),
      ],
    );
    return Container(
      height: 36 * scale,
      padding: const EdgeInsets.symmetric(horizontal: Lalia.gap),
      decoration: BoxDecoration(
        border: Border(top: BorderSide(color: look.divider)),
      ),
      child: m.Row(
        children: [
          // The buttons keep their size.  The name has what they leave,
          // less the dot, and ends in an ellipsis beyond that; the
          // words beside the dot have the rest, and are the first to go.
          Expanded(
            child: LayoutBuilder(
              builder: (context, box) => m.Row(
                children: [
                  Expanded(
                    child: network
                        ? Pressable(
                            identifier: 'presence',
                            label: [
                              label,
                              ?counts,
                              'Show device connections',
                            ].join('. '),
                            radius: Lalia.radius,
                            onTap: () =>
                                store.dispatch(const OpenNetworkSetup()),
                            child: Hint(
                              counts ?? 'Device connections',
                              excludeFromSemantics: true,
                              child: indicator,
                            ),
                          )
                        : Semantics(
                            identifier: 'presence',
                            container: true,
                            child: indicator,
                          ),
                  ),
                  const SizedBox(width: Lalia.gap),
                  ConstrainedBox(
                    constraints: BoxConstraints(
                      maxWidth: max(0, box.maxWidth - Dot.size - 2 * Lalia.gap),
                    ),
                    child: _Line(s.memberName(localMember), status),
                  ),
                ],
              ),
            ),
          ),
          AccountEntry(store: store),
          Pressable(
            identifier: 'settings',
            label: 'Settings',
            showHint: true,
            radius: Lalia.radius,
            onTap: () => store.dispatch(const OpenSettings()),
            child: SizedBox.square(
              dimension: 32 * scale.clamp(1, 1.5),
              child: const Glyph(Icons.settings_outlined, size: 18),
            ),
          ),
        ],
      ),
    );
  }
}

/// One line of text that ends in an ellipsis when it does not fit.
class _Line extends StatelessWidget {
  const _Line(this.text, this.style);
  final String text;
  final TextStyle style;
  @override
  Widget build(BuildContext context) =>
      Text(text, maxLines: 1, overflow: TextOverflow.ellipsis, style: style);
}

/// What looks like a search field and opens the picker, which has the
/// real one.
class _Find extends StatelessWidget {
  const _Find({required this.store});

  final Store store;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    void open() => store.dispatch(const OpenPicker());
    return Padding(
      padding: const EdgeInsets.fromLTRB(14, 0, 14, 4),
      child: Pressable(
        identifier: 'find',
        label: 'Quick switcher',
        showHint: true,
        onTap: open,
        radius: Lalia.radius,
        child: Container(
          height: 34 * lineScale(context),
          padding: const EdgeInsets.symmetric(horizontal: 8),
          alignment: Alignment.centerLeft,
          decoration: BoxDecoration(
            color: look.panelRaised,
            border: Border.all(color: look.track),
            borderRadius: BorderRadius.circular(Lalia.radius),
          ),
          child: m.Row(
            children: [
              Glyph(Icons.search, size: 16, color: look.dim),
              const SizedBox(width: 8),
              Expanded(
                child: _Line(
                  'Search',
                  TextStyle(fontSize: 15, color: look.textDim),
                ),
              ),
              if (lineScale(context) < 1.4)
                Text(
                  Theme.of(context).platform == TargetPlatform.macOS
                      ? '⌘ K'
                      : 'Ctrl K',
                  style: TextStyle(fontSize: 12, color: look.dim),
                ),
            ],
          ),
        ),
      ),
    );
  }
}

class _Section extends StatelessWidget {
  const _Section(this.title);
  final String title;
  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(10, 6, 10, 4),
    child: Semantics(
      header: true,
      child: _Line(
        title,
        _type(
          Lalia.privateFonts ? 16 : 13,
          Look.of(context).textDim,
        ).copyWith(letterSpacing: .7, fontFeatures: Lalia.sectionFeatures),
      ),
    ),
  );
}

/// An unread count.  At the right edge of a row that starts with a
/// number and a name (the sidebar, the picker, an Overview card) it is
/// the plain figure of the visual reference.  Beside other text, where
/// a bare figure would read as part of it (a pane's header, the title
/// bar), it is [filled]: a pill in the accent.
class Badge extends StatelessWidget {
  const Badge(
    this.count, {
    super.key,
    this.label,
    this.filled = false,
    this.direct = false,
    this.quiet = false,
  });
  final int count;
  final String? label;
  final bool filled;

  /// Grey, as nothing is announced there.
  final bool quiet;
  final bool direct;
  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final filled = this.filled && !quiet;
    final style = _type(
      filled ? 13 : 15,
      quiet
          ? look.textDim
          : filled
          ? look.accentOn
          : direct
          ? look.warning
          : look.text,
      weight: filled || direct && !quiet ? FontWeight.w700 : FontWeight.w500,
    ).copyWith(height: 1);
    final label = this.label ?? UiState.unreadLabel(count);
    final figure = Text(direct ? '@$label' : label, style: style);
    if (direct || !filled) return figure;
    return Container(
      constraints: BoxConstraints(minWidth: 19 * lineScale(context)),
      height: 19 * lineScale(context),
      padding: const EdgeInsets.symmetric(horizontal: 5),
      alignment: Alignment.center,
      decoration: BoxDecoration(
        color: look.accent,
        borderRadius: BorderRadius.circular(Lalia.radius),
      ),
      child: figure,
    );
  }
}

/// What [Marker] shows for [chat], in words, for a label that replaces
/// the row's own semantics.  Empty when there is nothing to mark.
String markerLabel(UiState state, String chat) {
  final count = state.badgeCount(chat);
  return [
    if (state.flagged(chat)) ', send needs attention',
    if (state.waiting(chat)) ', unsent text',
    if (state.dimmed(chat)) ', dimmed in sidebar',
    if (state.silenced(chat)) ', notifications off',
    if (count > 0) ', ${UiState.unreadLabel(count)} unread',
  ].join();
}

Widget silencedMark(BuildContext context) => Padding(
  padding: const EdgeInsets.only(left: 6),
  child: Glyph(
    Icons.notifications_off_outlined,
    size: 15,
    color: Look.of(context).textDim,
    semanticLabel: 'notifications off',
  ),
);

/// What a conversation needs attention for: a failed send, waiting words,
/// unread messages.
class Marker extends StatelessWidget {
  const Marker({
    super.key,
    required this.state,
    required this.chat,
    this.filled = false,
    this.direct = false,
  });

  final UiState state;
  final String chat;

  /// Whether the count is drawn as a pill; see [Badge].
  final bool filled;
  final bool direct;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final count = state.badgeCount(chat);
    return m.Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        if (state.flagged(chat))
          Hint(
            'Unsent or unconfirmed message',
            excludeFromSemantics: true,
            child: Padding(
              padding: const EdgeInsets.only(left: 6),
              child: Text(
                '!',
                semanticsLabel: 'send needs attention',
                style: _type(13, look.danger, weight: FontWeight.w700),
              ),
            ),
          ),
        if (state.waiting(chat))
          Hint(
            'You have unsent text here',
            excludeFromSemantics: true,
            child: Padding(
              padding: EdgeInsets.only(left: 6),
              child: Glyph(
                Icons.edit,
                size: 13,
                color: look.textDim,
                semanticLabel: 'unsent text',
              ),
            ),
          ),
        if (state.silenced(chat)) silencedMark(context),
        if (count > 0)
          Padding(
            padding: const EdgeInsets.only(left: 6),
            child: Badge(
              count,
              filled: filled,
              direct: direct,
              quiet: state.quiet(chat),
            ),
          ),
      ],
    );
  }
}

class _RowBox extends StatelessWidget {
  const _RowBox({
    required this.identifier,
    required this.label,
    required this.selected,
    required this.onTap,
    this.onMenu,
    required this.children,
  });

  final String identifier;
  final String label;
  final bool selected;
  final VoidCallback onTap;
  final void Function([Offset?])? onMenu;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) => Pressable(
    identifier: identifier,
    label: label,
    selected: selected,
    onTap: onTap,
    onMenu: onMenu,
    radius: Lalia.radius,
    child: Container(
      height: (touchTargets(context) ? 32 : 30) * lineScale(context),
      padding: const EdgeInsets.symmetric(horizontal: 10),
      decoration: BoxDecoration(
        color: selected ? Look.of(context).accentTint : null,
        borderRadius: BorderRadius.circular(Lalia.radius),
      ),
      child: m.Row(children: children),
    ),
  );
}

/// What [builder] makes in the box it is given, or in one [height] high
/// when the box is shorter: then only the part at [alignment] shows,
/// and nothing is squeezed into less room than it can be laid out in.
class AtLeast extends StatelessWidget {
  const AtLeast({
    super.key,
    required this.height,
    required this.alignment,
    required this.builder,
  });

  final double height;
  final Alignment alignment;
  final Widget Function(BuildContext, BoxConstraints) builder;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, box) {
      final inner = box.copyWith(
        minHeight: max(box.minHeight, height),
        maxHeight: max(box.maxHeight, height),
      );
      return ClipRect(
        child: OverflowBox(
          alignment: alignment,
          minHeight: inner.minHeight,
          maxHeight: inner.maxHeight,
          child: builder(context, inner),
        ),
      );
    },
  );
}

/// A button that assistive technology hears as [label], not as what it
/// draws.  Only what is drawn is hidden: the button itself can take
/// focus in the semantics tree as it can on screen.  In a browser, a
/// click on a button that cannot takes the keyboard from the composer
/// without Flutter hearing of it, and what is typed next is lost.
class Pressable extends StatelessWidget {
  const Pressable({
    super.key,
    this.identifier,
    this.focusNode,
    required this.label,
    this.selected,
    this.enabled,
    this.showHint = false,
    required this.onTap,
    this.onMenu,
    required this.radius,
    required this.child,
  });

  final String? identifier;
  final FocusNode? focusNode;
  final String label;
  final bool? selected;
  final bool? enabled;

  /// Whether [label] is also shown when the pointer rests on the button.
  final bool showHint;
  final VoidCallback? onTap;
  final void Function([Offset?])? onMenu;
  final double radius;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final ink = inkTarget(
      // As in OffButton, start with a fresh Focus when enabled.
      key: ValueKey(onTap != null),
      focusNode: focusNode,
      onTap: onTap,
      onLongPress: onMenu,
      onSecondaryTapUp: onMenu == null
          ? null
          : (e) => onMenu!(e.globalPosition),
      borderRadius: BorderRadius.circular(radius),
      child: ExcludeSemantics(child: child),
    );
    final button = Semantics(
      identifier: identifier,
      container: true,
      button: true,
      selected: selected,
      enabled: enabled,
      label: label,
      // One that cannot be pressed lets a click through, as [OffButton].
      hitTestBehavior: onTap == null
          ? SemanticsHitTestBehavior.transparent
          : null,
      child: showHint
          ? Hint(label, excludeFromSemantics: true, child: ink)
          : ink,
    );
    final menu = onMenu;
    if (menu == null) return button;
    return CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.contextMenu): menu,
        const SingleActivator(LogicalKeyboardKey.f10, shift: true): menu,
      },
      child: button,
    );
  }
}

/// A button of the framework's, [child], that while it is [off] lets a
/// click through in the semantics tree.  A browser gives every button
/// an element of its own that takes the pointer, on or off; one that is
/// off cannot take focus, so a click on it takes the page's focus from
/// the composer without Flutter hearing of it, the composer stops
/// listening, and what is typed next is lost.  Off, the button is said
/// by its [label] alone and the pointer goes through to the window.
class OffButton extends StatelessWidget {
  const OffButton({
    super.key,
    required this.off,
    required this.label,
    this.selected,
    required this.child,
  });

  final bool off;
  final String label;
  final bool? selected;
  final Widget child;

  // Mount the enabled button with its own Focus. Reusing a disabled
  // button exposes tap immediately but Focus reports that it can take
  // focus only on the following frame.
  @override
  Widget build(BuildContext context) {
    if (!off) return child;
    return Semantics(
      container: true,
      button: true,
      enabled: false,
      selected: selected,
      label: label,
      hitTestBehavior: SemanticsHitTestBehavior.transparent,
      excludeSemantics: true,
      child: child,
    );
  }
}

const alertLevelNames = {
  AlertLevel.nothing: 'Nothing',
  AlertLevel.mentions: 'Mentions and replies',
  AlertLevel.everything: 'Everything',
};

/// The level that every channel begins with, and the way back to it.
const alertDefault = 'Default for channels';
const alertUseDefault = 'Use default';

/// The levels for [chat], or for all channels without a choice of their own.
/// The one in force is marked.
List<PopupMenuItem<void>> alertOptions(Store store, String? chat) {
  final s = store.state;
  final of = chat == null ? null : s.chat(chat);
  final current = chat == null ? s.core.channelAlert : of?.alert;
  final own = of?.ownAlert != null;
  final channel = of?.kind == 'channel';
  PopupMenuItem<void> item(AlertLevel? level) => PopupMenuItem<void>(
    onTap: () => store.dispatch(SetAlertLevel(s.channelScope, chat, level)),
    child: Semantics(
      checked: level == current,
      child: m.Row(
        children: [
          Opacity(
            opacity: level == current ? 1 : 0,
            child: const Glyph(Icons.check, size: 16),
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(alertLevelNames[level] ?? alertUseDefault),
                if (level == AlertLevel.everything)
                  Builder(
                    builder: (context) => Text(
                      'Rings for every message',
                      style: Look.of(context).detail,
                    ),
                  ),
              ],
            ),
          ),
        ],
      ),
    ),
  );
  return [
    PopupMenuItem<void>(
      enabled: false,
      child: Text(
        current == null ? 'Notifications: loading…' : 'Notifications',
      ),
    ),
    if (current != null) ...[
      for (final level in AlertLevel.values) item(level),
      if (channel && own) item(null),
    ],
  ];
}

/// A menu may outlive a preferences load. Keep the option it offered,
/// including the profile and the desired value, until the tap.
List<PopupMenuItem<void>> channelOptions(Store store, String chat) {
  final s = store.state;
  final dimmed = s.dimmed(chat);
  return [
    if (s.core.keepsFlags) ...alertOptions(store, chat),
    if (s.canCustomizeChannel(chat))
      PopupMenuItem<void>(
        onTap: () => store.dispatch(
          s.core.keepsFlags
              ? SetChatDim(s.channelScope, chat, on: !dimmed)
              : ToggleChannelOption(
                  s.channelScope,
                  chat,
                  ChannelOption.dim,
                  target: !dimmed,
                ),
        ),
        child: Text(
          dimmed ? 'Restore brightness in sidebar' : 'Dim in sidebar',
        ),
      ),
    if (s.canRenameChannel(chat))
      PopupMenuItem<void>(
        onTap: () => store.dispatch(EditTitle(chat)),
        child: const Text('Rename channel'),
      ),
    if (s.canChangeChannel(chat))
      PopupMenuItem<void>(
        onTap: () =>
            store.dispatch(OpenChannel(chat, archive: !s.archived(chat))),
        child: Text(s.archived(chat) ? 'Restore channel' : 'Archive channel'),
      ),
  ];
}

/// The place of a channel in this list. The order is saved on this device.
List<PopupMenuEntry<void>> _placeOptions(Store store, String id) {
  final s = store.state;
  PopupMenuItem<void>? move(String label, {required bool above}) =>
      switch (s.neighbour(id, above: above)) {
        final target? => PopupMenuItem<void>(
          onTap: () => store.dispatch(
            MoveChannel(s.channelScope, id, target, after: !above),
          ),
          child: Text(label),
        ),
        null => null,
      };
  final pinned = s.pinned(id);
  return [
    if (!s.archived(id))
      PopupMenuItem<void>(
        onTap: () =>
            store.dispatch(PinChannel(s.channelScope, id, on: !pinned)),
        child: Text(pinned ? 'Unpin' : 'Pin to the top'),
      ),
    ?move('Move up', above: true),
    ?move('Move down', above: false),
  ];
}

void _rowMenu(
  BuildContext context,
  Store store,
  String id,
  UiEvent beside,
  Offset? point,
) {
  final overlay = Overlay.of(context).context.findRenderObject();
  final row = context.findRenderObject();
  if (overlay is! RenderBox || row is! RenderBox) return;
  final anchor = point ?? row.localToGlobal(row.size.center(Offset.zero));
  final state = store.state;
  showMenu<void>(
    context: context,
    position: RelativeRect.fromSize(
      overlay.globalToLocal(anchor) & Size.zero,
      overlay.size,
    ),
    items: [
      if (state.canCustomizeChannel(id)) ..._placeOptions(store, id),
      if (state.hasOptions(id)) ...channelOptions(store, id),
      if (!state.isOpen(id))
        PopupMenuItem<void>(
          onTap: () => store.dispatch(beside),
          child: const Text('Open beside'),
        ),
    ],
  );
}

/// A connected person. Clicks do the same as in People.
class _ConnectedRow extends StatelessWidget {
  const _ConnectedRow({
    super.key,
    required this.store,
    required this.id,
    required this.account,
    required this.name,
    required this.link,
  });

  final Store store;
  final String id;
  final String? account;
  final String name;
  final Presence link;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final person = account;
    void details([Offset? _]) => store.dispatch(
      OpenMembers(
        expand: ident(person == null ? 'member-device' : 'member', id),
      ),
    );
    void open() => person != null && s.canMessage(person)
        ? store.dispatch(
            MessageMember(
              s.memberScope,
              person,
              beside: HardwareKeyboard.instance.isShiftPressed,
            ),
          )
        : details();
    return CallbackShortcuts(
      bindings: {
        for (final enter in const [
          LogicalKeyboardKey.enter,
          LogicalKeyboardKey.numpadEnter,
        ])
          SingleActivator(enter, shift: true): open,
      },
      child: _RowBox(
        identifier: ident('connected', id),
        label: '$name, ${link.label.toLowerCase()}',
        selected: false,
        onTap: open,
        onMenu: details,
        children: [
          Expanded(
            child: PersonRow(
              name,
              presence: link,
              style: _type(15, Look.of(context).text),
            ),
          ),
        ],
      ),
    );
  }
}

class ChatRow extends StatefulWidget {
  const ChatRow({super.key, required this.store, required this.chat});

  final Store store;
  final Chat chat;

  @override
  State<ChatRow> createState() => _ChatRowState();
}

class _ChatRowState extends State<ChatRow> {
  bool _wasSelected = false;

  Store get store => widget.store;

  void _menu([Offset? point]) => _rowMenu(
    context,
    store,
    widget.chat.id,
    SelectChat(widget.chat.id, beside: true),
    point,
  );

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final chat = widget.chat;
    final s = store.state;
    final selected = s.activeChat == chat.id;
    final presence = chat.isDm ? s.directPresence(chat.id) : null;
    final style = _type(
      15,
      s.dimmed(chat.id) || chat.archived ? look.textFaint : look.text,
      weight: selected ? FontWeight.w600 : null,
    );
    if (selected && !_wasSelected) {
      // Bring a newly selected row into view, wherever it was.
      SchedulerBinding.instance.addPostFrameCallback((_) {
        if (mounted) Scrollable.ensureVisible(context, alignment: 0.5);
      });
    }
    _wasSelected = selected;
    final menu = !s.isOpen(chat.id) || s.hasOptions(chat.id);
    return _RowBox(
      identifier: ident('chat', chat.id),
      onMenu: menu ? _menu : null,
      label:
          '${s.labelName(chat.id, chat.name)}'
          '${presence == null ? '' : ', ${presence.label.toLowerCase()}'}'
          '${s.isDiscord(chat.id) ? ', Discord, incoming only' : ''}'
          '${chat.archived ? ', archived' : ''}'
          '${markerLabel(s, chat.id)}',
      selected: selected,
      onTap: () => store.dispatch(
        SelectChat(chat.id, beside: HardwareKeyboard.instance.isShiftPressed),
      ),
      children: [
        Text(
          two(s.numbers[chat.id]),
          style: _type(
            15,
            chat.isDm
                ? look.dmNumber
                : selected
                ? look.text
                : look.textDim,
          ),
        ),
        if (chat.isDm)
          Expanded(
            child: PersonRow(
              chat.name.startsWith('@') ? chat.name.substring(1) : chat.name,
              style: style,
              presence: presence,
              numbered: true,
            ),
          )
        else ...[
          SizedBox(
            width: Dot.size + 12,
            child: s.isDiscord(chat.id)
                ? Hint(
                    'Imported from Discord · Incoming only',
                    child: Glyph(Icons.south_west, size: 12, color: look.soft),
                  )
                : null,
          ),
          Expanded(child: _Line(chat.name, style)),
        ],
        ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 86),
          child: FittedBox(
            fit: BoxFit.scaleDown,
            child: Marker(state: s, chat: chat.id, direct: chat.isDm),
          ),
        ),
      ],
    );
  }
}

/// The line above the quiet or the archived channels, which folds them.
class _GroupRow extends StatelessWidget {
  const _GroupRow({
    required this.store,
    required this.archived,
    required this.open,
    required this.count,
    this.unread = 0,
  });

  final Store store;
  final bool archived;
  final bool open;
  final int count;

  /// In channels that have no row now.
  final int unread;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final name = archived ? 'Archived' : 'Quiet';
    return _RowBox(
      identifier: name.toLowerCase(),
      label:
          '${open ? 'Fold' : 'Show'} $count ${name.toLowerCase()} '
          '${count == 1 ? 'channel' : 'channels'}'
          '${unread > 0 ? ', ${UiState.unreadLabel(unread)} unread' : ''}',
      selected: false,
      onTap: () => store.dispatch(ToggleGroup(archived: archived)),
      children: [
        Glyph(
          open ? Icons.expand_more : Icons.chevron_right,
          size: 16,
          color: look.textDim,
        ),
        const SizedBox(width: 6),
        Expanded(child: _Line('$name $count', _type(14, look.textDim))),
        if (unread > 0) Badge(unread),
      ],
    );
  }
}

/// Only its type keeps a channel out of the places for columns.
class _Dragged {
  const _Dragged(this.chat);
  final String chat;
}

/// Starts with the mouse alone. A finger scrolls the list.
class _MouseDraggable extends Draggable<_Dragged> {
  const _MouseDraggable({
    required super.data,
    required super.feedback,
    required super.child,
  });

  @override
  MultiDragGestureRecognizer createRecognizer(
    GestureMultiDragStartCallback onStart,
  ) => ImmediateMultiDragGestureRecognizer(
    supportedDevices: const {PointerDeviceKind.mouse},
    allowedButtonsFilter: (buttons) => buttons == kPrimaryButton,
  )..onStart = onStart;
}

/// A channel that can be dragged to the place of another one.
class _Movable extends StatelessWidget {
  _Movable({required this.store, required this.chat})
    : super(key: ValueKey(chat.id));
  final Store store;
  final Chat chat;

  @override
  Widget build(BuildContext context) => DragTarget<_Dragged>(
    onWillAcceptWithDetails: (d) =>
        d.data.chat != chat.id &&
        store.state.pinned(d.data.chat) == store.state.pinned(chat.id),
    onAcceptWithDetails: (d) => store.dispatch(
      MoveChannel(
        store.state.channelScope,
        d.data.chat,
        chat.id,
        after: _down(d.data.chat),
      ),
    ),
    builder: (context, over, _) {
      final line = BorderSide(color: Look.of(context).accent, width: 2);
      final down = over.isNotEmpty && _down(over.first!.chat);
      return DecoratedBox(
        position: DecorationPosition.foreground,
        decoration: BoxDecoration(
          border: over.isEmpty
              ? null
              : down
              ? Border(bottom: line)
              : Border(top: line),
        ),
        child: _MouseDraggable(
          data: _Dragged(chat.id),
          feedback: DragLabel(chat.name),
          child: ChatRow(store: store, chat: chat),
        ),
      );
    },
  );

  /// It comes from above, so it goes below this one.
  bool _down(String dragged) {
    final ids = [for (final c in store.state.channels) c.id];
    return ids.indexOf(dragged) < ids.indexOf(chat.id);
  }
}
