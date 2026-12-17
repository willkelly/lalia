import 'dart:math';
import 'dart:ui' show SemanticsHitTestBehavior;

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/material.dart' as m show Row;
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';

import '../core/links.dart';
import '../core/protocol.dart';
import 'account_screen.dart';
import 'room.dart';
import 'ident.dart';
import 'model.dart';
import 'pane.dart' show Glyph, lineScale, touchTargets;
import 'person_row.dart';
import 'store.dart';
import 'theme.dart';
import 'voice.dart';

export 'person_row.dart' show Dot;

String two(int? n) => n == null ? '  ' : n.toString().padLeft(2, '0');

/// Keep the directory aligned even with proportional channel names.
TextStyle _type(double size, Color color, {FontWeight? weight}) =>
    Lalia.tabular.copyWith(fontSize: size, color: color, fontWeight: weight);

class Sidebar extends StatelessWidget {
  const Sidebar({super.key, required this.store, this.canOpenSetup = false});

  final Store store;
  final bool canOpenSetup;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final width = (MediaQuery.sizeOf(context).width * 0.2).clamp(216.0, 240.0);
    final docs = [
      ...s.documents,
      if (s.core.networkId == null)
        for (final note in s.notes.values)
          if (note.unavailable) ?note.facts,
    ];
    final hidden = s.core.networkId == null
        ? const <String>{}
        : s.channelPrefs.hiddenNotes;
    final hiddenDocs = docs.where((d) => hidden.contains(d.id));
    // A live direct link is evidence for that peer alone. Several linked
    // devices can identify the same account, including another one of ours.
    final connected = <String, ({String name, Presence link})>{};
    if (s.online && s.core.networkId != null) {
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
        connected[id] = (name: s.memberName(endpoint), link: link);
      }
    }
    // Only the groups the directory has; a heading is never left empty.
    final groups = [
      if (s.primary.isNotEmpty)
        [
          if (s.canCreateChannel)
            m.Row(
              children: [
                const Expanded(child: _Section('CHANNELS')),
                Pressable(
                  identifier: 'new-channel',
                  label: 'Create channel',
                  tooltip: true,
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
          for (final c in s.primary)
            ChatRow(key: ValueKey(c.id), store: store, chat: c),
          if (s.more.isNotEmpty) _MoreRow(store: store),
          if (s.moreExpanded)
            for (final c in s.more)
              ChatRow(key: ValueKey(c.id), store: store, chat: c),
        ],
      if (s.dms.isNotEmpty ||
          s.core.directMessages ||
          s.core.sharingBytes != null)
        [
          if (s.core.hasStorageSettings)
            m.Row(
              children: [
                const Expanded(child: _Section('DIRECT MESSAGES')),
                Pressable(
                  identifier: 'courier-settings',
                  label: s.core.sharingBytes == null
                      ? 'Offline delivery settings'
                      : 'History sharing and offline delivery settings',
                  tooltip: true,
                  radius: Lalia.radius,
                  onTap: () => store.dispatch(const OpenCouriers()),
                  child: const SizedBox.square(
                    dimension: 40,
                    child: Glyph(Icons.tune, size: 18),
                  ),
                ),
              ],
            )
          else
            const _Section('DIRECT MESSAGES'),
          for (final c in s.dms)
            ChatRow(key: ValueKey(c.id), store: store, chat: c),
          if (s.core.directMessages)
            Pressable(
              identifier: 'new-message',
              label: 'New direct message',
              radius: Lalia.radius,
              onTap: () => store.dispatch(const OpenMembers()),
              child: Padding(
                padding: const EdgeInsets.all(8),
                child: m.Row(
                  children: [
                    const Glyph(Icons.add, size: 18),
                    const SizedBox(width: 8),
                    Expanded(
                      child: _Line('New message…', _type(14, Lalia.soft)),
                    ),
                  ],
                ),
              ),
            ),
        ],
      if (s.voice case final call?
          when call.rooms.isNotEmpty || s.listed(generalChannel.id))
        [
          const _Section('VOICE'),
          for (final room in call.rooms.values)
            RoomTile(key: ValueKey(room.root), store: store, room: room),
          if (s.control(VoiceOp.dial, dial: generalChannel.id)
              case final start?)
            TextButton.icon(
              onPressed: () => store.dispatch(VoiceEvent(start)),
              icon: const Glyph(Icons.headset, size: 18),
              label: const Text('Start General voice…'),
            ),
        ],
      if (s.core.notesPaused)
        [
          const _Section('DOCUMENTS'),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
            child: Text(s.notesPauseLabel, style: _type(13, Lalia.dim)),
          ),
        ],
      if (docs.isNotEmpty)
        [
          m.Row(
            children: [
              const Expanded(child: _Section('DOCUMENTS')),
              if (hiddenDocs.isNotEmpty)
                PopupMenuButton<String>(
                  tooltip: 'Show hidden notes',
                  icon: const Glyph(Icons.visibility_off_outlined, size: 16),
                  itemBuilder: (_) => [
                    for (final d in hiddenDocs)
                      PopupMenuItem(
                        value: d.id,
                        child: Text('Show ${s.documentLabel(d)}'),
                      ),
                  ],
                  onSelected: (id) => store.dispatch(
                    ToggleChannelOption(
                      s.channelScope,
                      id,
                      NoteOption.hide,
                      target: false,
                    ),
                  ),
                ),
              if (s.canCreateNote)
                Pressable(
                  identifier: 'new-note',
                  label: 'New note in General',
                  tooltip: true,
                  radius: Lalia.radius,
                  onTap: () => store.dispatch(const OpenNewNote()),
                  child: const SizedBox.square(
                    dimension: 40,
                    child: Glyph(Icons.add, size: 20),
                  ),
                ),
            ],
          ),
          if (s.core.noteBudget?.omitted == true)
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
              child: Text(
                'Note limit reached. Some notes are not shown.',
                style: _type(13, Lalia.amber),
              ),
            ),
          for (final d in docs)
            if (!hidden.contains(d.id)) _DocRow(store: store, doc: d),
        ],
      if (connected.isNotEmpty)
        [
          const _Section('CONNECTED'),
          for (final (:name, :link) in connected.values)
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
              child: Semantics(
                label: '$name, ${link.label.toLowerCase()}',
                excludeSemantics: true,
                child: PersonRow(
                  name,
                  presence: link,
                  style: _type(15, Lalia.text),
                ),
              ),
            ),
        ],
      [
        _RowBox(
          identifier: 'all-channels',
          label: 'All channels',
          selected: false,
          onTap: () => store.dispatch(const OpenPicker()),
          children: [
            Expanded(child: _Line('All channels…', _type(15, Lalia.text))),
          ],
        ),
        if (s.core.networkId != null && !s.core.simulated)
          _RowBox(
            identifier: 'members',
            label: 'Members',
            selected: false,
            onTap: () => store.dispatch(const OpenMembers()),
            children: [
              Expanded(child: _Line('Members…', _type(15, Lalia.text))),
            ],
          ),
        if (canOpenSetup && s.core.networkId != null)
          _RowBox(
            identifier: 'network-setup',
            label: 'Devices and recovery',
            selected: false,
            onTap: () => store.dispatch(const OpenNetworkSetup()),
            children: [
              Expanded(
                child: _Line('Devices & recovery…', _type(15, Lalia.text)),
              ),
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
        decoration: const BoxDecoration(
          color: Lalia.side,
          borderRadius: Lalia.tileCorners,
        ),
        // Too short for its title, the find button and the status, it
        // keeps the top of them.
        child: AtLeast(
          height: 150 * lineScale(context),
          alignment: Alignment.topCenter,
          builder: (context, box) => Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(Lalia.pad, 4, 4, 0),
                child: m.Row(
                  children: [
                    Expanded(
                      child: Semantics(
                        header: true,
                        child: const _Line(
                          'Channels',
                          TextStyle(fontSize: 19, fontWeight: FontWeight.w700),
                        ),
                      ),
                    ),
                    _chatFont(s),
                  ],
                ),
              ),
              _Find(store: store),
              Expanded(
                // Every row is built, so a jump can scroll to any of them.
                child: SingleChildScrollView(
                  padding: const EdgeInsets.all(Lalia.gap),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      for (final (i, group) in groups.indexed) ...[
                        if (i > 0)
                          const Divider(height: 17, indent: 8, endIndent: 8),
                        ...group,
                      ],
                    ],
                  ),
                ),
              ),
              _foot(s, lineScale(context)),
            ],
          ),
        ),
      ),
    );
  }

  Widget _chatFont(UiState s) => Semantics(
    identifier: 'chat-font',
    container: true,
    child: PopupMenuButton<SetChatFont>(
      tooltip: 'Chat font on this device',
      icon: const Glyph(Icons.text_fields, size: 19, color: Lalia.textDim),
      onSelected: store.dispatch,
      itemBuilder: (_) => [
        for (final variable in [false, true])
          CheckedPopupMenuItem(
            value: SetChatFont(s.channelScope, variableWidth: variable),
            checked: s.channelPrefs.variableWidth == variable,
            child: Text(
              variable ? 'Variable-width chat' : 'Monospace chat',
              style: Lalia.chat(variable),
            ),
          ),
        if (s.channelError case final error?)
          PopupMenuItem(enabled: false, child: Text(error)),
      ],
    ),
  );

  Widget _foot(UiState s, double scale) {
    final status = _type(12, Lalia.textDim);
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
    final presence = _Line(
      label,
      const TextStyle(fontSize: 13, color: Lalia.textDim),
    );
    final counts = paths.isEmpty ? null : 'Peer links: ${paths.join(' · ')}';
    final indicator = m.Row(
      children: [
        Dot(connected && !readOnly ? Lalia.accent : Lalia.warning),
        const SizedBox(width: Lalia.gap),
        Expanded(child: presence),
      ],
    );
    return Container(
      height: 36 * scale,
      padding: const EdgeInsets.symmetric(horizontal: Lalia.gap),
      decoration: const BoxDecoration(
        border: Border(top: BorderSide(color: Lalia.divider)),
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
                            child: Tooltip(
                              message: counts ?? 'Device connections',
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
          WatchFoot(store: store),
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
    void open() => store.dispatch(const OpenPicker());
    return Padding(
      padding: const EdgeInsets.fromLTRB(14, 0, 14, 4),
      child: Pressable(
        identifier: 'find',
        label: 'Find channel or person',
        onTap: open,
        radius: Lalia.radius,
        child: Container(
          height: 34 * lineScale(context),
          padding: const EdgeInsets.symmetric(horizontal: 8),
          alignment: Alignment.centerLeft,
          decoration: BoxDecoration(
            color: Lalia.panelRaised,
            border: Border.all(color: Lalia.divider),
            borderRadius: BorderRadius.circular(Lalia.radius),
          ),
          child: const _Line(
            'Find channel or person…',
            TextStyle(fontSize: 15, color: Lalia.textDim),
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
          Lalia.textDim,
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
    this.filled = false,
    this.direct = false,
  });
  final int count;
  final bool filled;
  final bool direct;
  @override
  Widget build(BuildContext context) {
    final style = _type(
      filled ? 13 : 15,
      filled
          ? Lalia.accentOn
          : direct
          ? Lalia.warning
          : Lalia.text,
      weight: filled || direct ? FontWeight.w700 : FontWeight.w500,
    ).copyWith(height: 1);
    final figure = Text('$count', style: style);
    if (direct) {
      return m.Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Text('@', style: style),
          figure,
        ],
      );
    }
    if (!filled) return figure;
    return Container(
      constraints: BoxConstraints(minWidth: 19 * lineScale(context)),
      height: 19 * lineScale(context),
      padding: const EdgeInsets.symmetric(horizontal: 5),
      alignment: Alignment.center,
      decoration: BoxDecoration(
        color: Lalia.accent,
        borderRadius: BorderRadius.circular(Lalia.radius),
      ),
      child: figure,
    );
  }
}

/// What [Marker] shows for [chat], in words, for a label that replaces
/// the row's own semantics.  Empty when there is nothing to mark.
String markerLabel(UiState state, String chat) {
  final conv = state.conv(chat);
  final count = state.badgeCount(chat);
  return [
    if (state.flagged(chat)) ', send needs attention',
    if (conv.draft.isNotEmpty && state.activeChat != chat) ', draft',
    if (state.dimmed(chat)) ', dimmed in sidebar',
    if (state.muted(chat)) ', notifications muted',
    if (count > 0) ', $count unread',
  ].join();
}

const mutedMark = Padding(
  padding: EdgeInsets.only(left: 6),
  child: Glyph(
    Icons.notifications_off_outlined,
    size: 15,
    color: Lalia.textDim,
    semanticLabel: 'notifications muted',
  ),
);

/// What a conversation needs attention for: a failed send, a waiting
/// draft, unread messages.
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
    final conv = state.conv(chat);
    final count = state.badgeCount(chat);
    return m.Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        if (state.flagged(chat))
          Tooltip(
            message: 'Unsent or unconfirmed message',
            excludeFromSemantics: true,
            child: Padding(
              padding: const EdgeInsets.only(left: 6),
              child: Text(
                '!',
                semanticsLabel: 'send needs attention',
                style: _type(13, Lalia.danger, weight: FontWeight.w700),
              ),
            ),
          ),
        if (conv.draft.isNotEmpty && state.activeChat != chat)
          const Padding(
            padding: EdgeInsets.only(left: 6),
            child: Glyph(
              Icons.edit,
              size: 13,
              color: Lalia.textDim,
              semanticLabel: 'draft',
            ),
          ),
        if (state.muted(chat)) mutedMark,
        if (count > 0)
          Padding(
            padding: const EdgeInsets.only(left: 6),
            child: Badge(count, filled: filled, direct: direct),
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
    required this.children,
  });

  final String identifier;
  final String label;
  final bool selected;
  final VoidCallback onTap;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) => Pressable(
    identifier: identifier,
    label: label,
    selected: selected,
    onTap: onTap,
    radius: Lalia.radius,
    child: Container(
      height: (touchTargets(context) ? 32 : 30) * lineScale(context),
      padding: const EdgeInsets.symmetric(horizontal: 10),
      decoration: BoxDecoration(
        color: selected ? Lalia.accentTint : null,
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
    required this.label,
    this.selected,
    this.enabled,
    this.tooltip = false,
    required this.onTap,
    required this.radius,
    required this.child,
  });

  final String? identifier;
  final String label;
  final bool? selected;
  final bool? enabled;

  /// Whether [label] is also shown when the pointer rests on the button.
  final bool tooltip;
  final VoidCallback? onTap;
  final double radius;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final ink = InkWell(
      // As in OffButton, start with a fresh Focus when enabled.
      key: ValueKey(onTap != null),
      onTap: onTap,
      borderRadius: BorderRadius.circular(radius),
      child: ExcludeSemantics(child: child),
    );
    return Semantics(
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
      child: tooltip
          ? Tooltip(message: label, excludeFromSemantics: true, child: ink)
          : ink,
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
    required this.child,
  });

  final bool off;
  final String label;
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
      label: label,
      hitTestBehavior: SemanticsHitTestBehavior.transparent,
      excludeSemantics: true,
      child: child,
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

  @override
  Widget build(BuildContext context) {
    final chat = widget.chat;
    final s = store.state;
    final selected = s.activeChat == chat.id;
    final presence = chat.isDm ? s.directPresence(chat.id) : null;
    final style = _type(
      15,
      s.dimmed(chat.id) ? Lalia.textFaint : Lalia.text,
      weight: selected ? FontWeight.w600 : null,
    );
    if (selected && !_wasSelected) {
      // Bring a newly selected row into view, wherever it was.
      SchedulerBinding.instance.addPostFrameCallback((_) {
        if (mounted) Scrollable.ensureVisible(context, alignment: 0.5);
      });
    }
    _wasSelected = selected;
    return _RowBox(
      identifier: ident('chat', chat.id),
      label:
          '${s.labelName(chat.id, chat.name)}'
          '${presence == null ? '' : ', ${presence.label.toLowerCase()}'}'
          '${s.isDiscord(chat.id) ? ', Discord, incoming only' : ''}'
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
                ? Lalia.dmNumber
                : selected
                ? Lalia.text
                : Lalia.textDim,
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
                ? const Tooltip(
                    message: 'Imported from Discord · Incoming only',
                    child: Glyph(Icons.south_west, size: 12, color: Lalia.soft),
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

/// A shared note, under the chat it is shared with.
class _DocRow extends StatelessWidget {
  const _DocRow({required this.store, required this.doc});

  final Store store;
  final Doc doc;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final key = noteLink(doc.chat, doc.id);
    final title = s.documentLabel(doc);
    final selected = s.activeChat == key;
    final shared = s.chat(doc.chat)?.name ?? doc.chat;
    // Text that waits to be shared is marked as a draft is.
    final note = s.notes[key];
    final status = switch (doc) {
      _ when note?.unavailable == true => 'Unavailable',
      Doc(recoveryOnly: true) => 'Local copy',
      Doc(successor: != null) => 'Previous',
      Doc(disputed: true) => 'Disputed',
      Doc(incomplete: true) => 'May be incomplete',
      Doc(recoveryText: != null) => 'Local recovery text',
      _ => null,
    };
    final unsent = note != null && (note.conflict || note.unsentDraft);
    return _RowBox(
      identifier: ident('doc', doc.chat, doc.id),
      label: [
        doc.recoveryOnly ? title : '$title, shared note in $shared',
        if (status != null) status.toLowerCase(),
        if (unsent) 'not shared',
      ].join(', '),
      selected: selected,
      onTap: () => store.dispatch(
        OpenNote(
          doc.chat,
          doc.id,
          beside: HardwareKeyboard.instance.isShiftPressed,
        ),
      ),
      children: [
        const Glyph(
          Icons.description_outlined,
          size: 14,
          color: Lalia.textFaint,
        ),
        const SizedBox(width: 8),
        // Notes of several chats may have one title.
        Expanded(
          child: Tooltip(
            message: '$title · $shared',
            child: _Line(
              '${status == null ? '' : '$status · '}$title'
              '${s.core.networkId == null ? ' · $shared' : ''}',
              TextStyle(
                fontSize: 15,
                color: Lalia.text,
                fontWeight: selected ? FontWeight.w600 : null,
              ),
            ),
          ),
        ),
        if (unsent)
          const Padding(
            padding: EdgeInsets.only(left: 6),
            child: Glyph(
              Icons.edit,
              size: 13,
              color: Lalia.textDim,
              semanticLabel: 'not shared',
            ),
          ),
      ],
    );
  }
}

class _MoreRow extends StatelessWidget {
  const _MoreRow({required this.store});

  final Store store;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final hidden = s.hiddenUnread;
    final attention =
        !s.moreExpanded && s.more.any((chat) => s.flagged(chat.id));
    return _RowBox(
      identifier: 'more',
      label:
          'More channels, ${s.more.length}'
          '${attention ? ', send needs attention' : ''}'
          '${hidden > 0 ? ', $hidden unread' : ''}',
      selected: false,
      onTap: () => store.dispatch(const ToggleMore()),
      children: [
        Glyph(
          s.moreExpanded ? Icons.expand_more : Icons.chevron_right,
          size: 16,
          color: Lalia.textDim,
        ),
        const SizedBox(width: 6),
        Expanded(
          child: _Line(
            'More channels ${s.more.length}',
            _type(14, Lalia.textDim),
          ),
        ),
        if (attention)
          const Padding(
            padding: EdgeInsets.symmetric(horizontal: 5),
            child: Text(
              '!',
              style: TextStyle(
                color: Lalia.problem,
                fontWeight: FontWeight.bold,
              ),
            ),
          ),
        if (hidden > 0) Badge(hidden),
      ],
    );
  }
}
