part of 'pane.dart';

// An external label must not look like a <member> or a URL. Ignore names
// made entirely of spacing, formatting and combining characters.
final _discordMarkup = RegExp(r'[<>:\\]|//|www\.', caseSensitive: false);
final _visibleLabel = RegExp(
  r'[^\p{C}\p{M}\p{Z}\p{Default_Ignorable_Code_Point}\u2800]',
  unicode: true,
);

String _discordLabel(String? value, String fallback) {
  if (value == null ||
      _discordMarkup.hasMatch(value) ||
      !_visibleLabel.hasMatch(value)) {
    return fallback;
  }
  return value.replaceAll(_labelControls, '\uFFFD').trim();
}

// Compare the signing identity, never the rendered name or account. Imported
// posts carry their own attribution. Keep notices and replies self-contained.
bool _continues(Row previous, Row row) {
  bool ordinary(Row r) =>
      r.gap == null &&
      r.discord == null &&
      r.file == null &&
      r.reply == null &&
      r.replyEvent == null &&
      !r.replyUnavailable &&
      !r.late &&
      !r.disputed &&
      r.status != 'rejected' &&
      r.status != 'unconfirmed';
  final start = previous.ts;
  final end = row.ts;
  if (row.author.isEmpty ||
      row.directGap != null ||
      previous.author != row.author ||
      !ordinary(previous) ||
      !ordinary(row) ||
      (row.index != null && previous.index != row.index! - 1) ||
      start == null ||
      end == null ||
      start < -calendarLimitMs ||
      end > calendarLimitMs ||
      end < start ||
      end - start > const Duration(minutes: 5).inMilliseconds) {
    return false;
  }
  return true;
}

final _stampStyle = Lalia.mono.copyWith(
  fontSize: 14,
  color: Lalia.text.withValues(alpha: 0.50),
  fontFeatures: Lalia.clockFeatures,
);

// No member lookup, menu, link parser or file card. Both brackets stay
// outside the name's ellipsis and bidi context, even in a narrow pane.
Widget _discordLine(
  Row row,
  DiscordImport discord,
  TextStyle chat,
  _LogEntry entry,
  String time,
) {
  const detail = TextStyle(fontSize: 13, color: Lalia.soft);
  final name = _discordLabel(discord.authorName, 'Unknown');
  final source = '\u2068${_bounded(name, 80)}\u2069 on Discord, via bridge';
  final nick = Lalia.mono.copyWith(
    fontSize: _logFontSize,
    fontWeight: FontWeight.w700,
    color: discord.authorId == null ? Lalia.soft : nickColor(row.author),
  );
  return Semantics(
    identifier: ident('msg', row.chat, row.id),
    container: true,
    explicitChildNodes: true,
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Wrap(
          spacing: Lalia.gap,
          children: [
            if (time.isNotEmpty)
              Text(time, strutStyle: logStrut, style: _stampStyle),
            if (!discord.damaged)
              Semantics(
                label: source,
                excludeSemantics: true,
                child: Tooltip(
                  message: source,
                  triggerMode: TooltipTriggerMode.tap,
                  child: m.Row(
                    mainAxisSize: MainAxisSize.min,
                    textDirection: TextDirection.ltr,
                    children: [
                      Text('[', strutStyle: logStrut, style: nick),
                      Flexible(
                        child: ClipRect(
                          child: Text(
                            _bounded(name, 24),
                            key: entry.nick,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            strutStyle: logStrut,
                            style: nick,
                          ),
                        ),
                      ),
                      Text(']', strutStyle: logStrut, style: nick),
                    ],
                  ),
                ),
              ),
            if (discord.edited)
              const Text(
                'Edited on Discord',
                strutStyle: logStrut,
                style: detail,
              ),
            if (row.disputed)
              const Text(
                'Disputed Discord import',
                strutStyle: logStrut,
                style: TextStyle(fontSize: 13, color: Lalia.amber),
              ),
            if (row.text.isNotEmpty)
              ClipRect(
                child: Text(
                  row.text,
                  key: entry.body,
                  strutStyle: logStrut,
                  style:
                      discord.deleted || discord.unavailable || discord.damaged
                      ? detail
                      : chat.copyWith(
                          fontSize: _logFontSize,
                          color: Lalia.text,
                        ),
                ),
              ),
          ],
        ),
        for (final file in discord.attachments)
          Text(
            'Attachment: \u2068${_bounded(_discordLabel(file.filename, 'unnamed'), 80)}\u2069'
            '${file.bytes == null ? '' : ' · ${file.bytes} B'}',
            strutStyle: logStrut,
            style: detail,
          ),
      ],
    ),
  );
}

class MessageLine extends StatefulWidget {
  const MessageLine._({
    super.key,
    required this.store,
    required this.row,
    required this.onReveal,
    this.previous,
    required _LogEntry entry,
  }) : _entry = entry;

  /// Brings the given post into view even if its display ID has changed.
  final void Function(Row row) onReveal;

  final Store store;
  final Row row;
  final Row? previous;
  final _LogEntry _entry;

  @override
  State<MessageLine> createState() => _MessageLineState();
}

class _MessageLineState extends State<MessageLine> {
  Store get store => widget.store;
  Row get row => widget.row;
  TextStyle _styleFor(String text) =>
      Lalia.caseFor(Lalia.chat(store.state.channelPrefs.variableWidth), text);
  TextStyle get _chat => _styleFor(row.text);
  // Crossing the log should only rebuild the menu glyph, not the message.
  final _hovered = ValueNotifier(false);

  @override
  void dispose() {
    _hovered.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final time = clock(row.ts, store.calendarOffset);
    widget._entry.fadingNick = false;
    if (row.discord case final discord?) {
      return _discordLine(row, discord, _chat, widget._entry, time);
    }
    final s = store.state;
    final scale = lineScale(context);
    final menuWidth = 28 * iconScale(context);
    final network = s.core.networkId != null;
    final (quoted, excerpt) = _replyLine(s, row);
    // Keep pending and failed sends visible. Confirmations are available
    // from the message menu without adding another line to a short post.
    final label = row.confirmed ? null : deliveryLabel(row);
    final unsent = row.status == 'unconfirmed' || row.status == 'rejected';
    // The post of a file is drawn as the file's card, which has the
    // name to go by; until the card comes, as the message it is.
    final file = s.core.fileOf(row);
    // Something else stands in for the text.
    final bare =
        file != null || row.text.isEmpty && (row.newer || row.files.isNotEmpty);
    final gif =
        store.externalMedia &&
            row.chat != safeChannel.id &&
            row.text.contains('.klipy.com/')
        ? previewLinks(
            row.text,
          ).map((link) => link.text).where(isKlipyGif).firstOrNull
        : null;
    // Media and Watch controls belong to the original file card. Other
    // blocks follow the selectable text and its inline reactions.
    final Widget? block = switch ((file, row.file, row.preview)) {
      (final file?, _, _)
          when s.canPreviewImage(file) && !s.imageHidden(file) =>
        _ImagePost(
          key: ValueKey((keyOf(file), file.blob.id)),
          store: store,
          file: file,
          row: row,
        ),
      (final file?, _, _) => FileCard(store: store, file: file),
      (_, final _?, _) => const FileMissing(),
      _ when gif != null => SizedBox(
        width: 320,
        height: 200,
        child: KlipyImage(key: ValueKey(gif), source: store.klipy, url: gif),
      ),
      (_, _, final preview?) => LinkCard(
        store: store,
        row: row,
        preview: preview,
      ),
      _ => null,
    };
    final (authorId, name, code, display) = _attribution(s, row);
    final account = s.core.networkNames[authorId]?.account;
    final nickText = '<$display>';
    final nickStyle = Lalia.mono.copyWith(
      fontSize: _logFontSize,
      fontWeight: FontWeight.w700,
      color: Lalia.nick(
        account ?? row.author,
        local:
            row.outgoing ||
            (account != null &&
                account == s.core.networkNames[s.core.localEndpoint]?.account),
      ),
    );
    final nick = Semantics(
      label: display,
      excludeSemantics: true,
      child: Text(
        nickText,
        key: widget._entry.nick,
        maxLines: network ? 2 : 1,
        strutStyle: logStrut,
        overflow: TextOverflow.ellipsis,
        style: nickStyle,
      ),
    );
    final author = Tooltip(
      message: s.memberName(authorId ?? row.author),
      triggerMode: network ? TooltipTriggerMode.tap : null,
      child: name != null && code != null
          ? Wrap(
              spacing: Lalia.gap,
              children: [
                // Keep the identifier beside the copy menu, outside
                // the name's ellipsis.
                FittedBox(
                  fit: BoxFit.scaleDown,
                  child: Text(
                    code,
                    strutStyle: logStrut,
                    style: Lalia.mono.copyWith(fontSize: 12, color: Lalia.dim),
                  ),
                ),
                nick,
              ],
            )
          : nick,
    );
    return Semantics(
      identifier: ident('msg', row.chat, row.id),
      container: true,
      explicitChildNodes: true,
      child: LayoutBuilder(
        builder: (context, box) {
          final scaler = MediaQuery.textScalerOf(context);
          final em = scaler.scale(_logFontSize);
          final showTime =
              time.isNotEmpty && box.maxWidth - menuWidth >= 16 * em;
          final timeMenu = showTime && !touchTargets(context);
          final room = box.maxWidth - (timeMenu ? 0 : menuWidth);
          // Let short messages wrap beside the nick instead of leaving
          // it on a line by itself. Give paragraphs the whole width.
          bool crowded(Row post) {
            if (post.file != null || post.preview != null) {
              return room < FileCard.maxWidth * scale + (showTime ? 8 : 4) * em;
            }
            if (room >= 28 * em) return false;
            return code != null ||
                excerpt != null ||
                post.text.length > 2 * room / em ||
                (room < 15 * em &&
                    post.text.length + nickText.length > room / em) ||
                _lineBreak.hasMatch(post.text);
          }

          final above = crowded(row);
          // Hide only matching inline prefixes. A stacked post has no
          // name gutter for the next short greeting to hang from.
          final previous = widget.previous;
          final attribution = !above && previous != null && !crowded(previous)
              ? widget._entry.attribution
              : null;
          widget._entry.fadingNick = attribution != null;
          Widget metadata(Widget child, {bool reveal = false}) =>
              attribution == null
              ? child
              : SelectionContainer.disabled(
                  child: FadeTransition(
                    opacity: reveal ? kAlwaysCompleteAnimation : attribution,
                    alwaysIncludeSemantics: true,
                    child: child,
                  ),
                );
          // Match the half-line inset above an inline card's filename.
          Widget prefix(Widget child) => file == null || above
              ? child
              : Padding(
                  padding: EdgeInsets.only(top: lineHeight * scale / 2),
                  child: child,
                );
          final stamp = Text(time, strutStyle: logStrut, style: _stampStyle);
          final menu = _menu(
            s,
            authorId,
            time: time,
            child: timeMenu
                ? _timeButton(stamp, metadata)
                : SizedBox(
                    width: menuWidth,
                    height: lineHeight * scale,
                    child: const Glyph(
                      Icons.more_horiz,
                      size: 16,
                      color: Lalia.soft,
                    ),
                  ),
          );
          final line = m.Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              if (timeMenu)
                prefix(menu)
              else if (showTime) ...[
                prefix(metadata(stamp)),
                const SizedBox(width: Lalia.gap),
              ],
              if (!above) ...[
                ConstrainedBox(
                  constraints: BoxConstraints(maxWidth: room * 0.4),
                  child: prefix(metadata(author)),
                ),
                const SizedBox(width: Lalia.gap),
              ],
              Expanded(
                key: const ValueKey('message-body'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    if (above) author,
                    if (network && row.disputed)
                      Text(
                        'Disputed order: '
                        '${row.outgoing ? 'Your device' : 'The sender’s device'} '
                        'signed two posts for the same place in the chat. '
                        'This can happen after restoring a backup.',
                        strutStyle: logStrut,
                        style: const TextStyle(
                          fontSize: 12,
                          color: Lalia.amber,
                        ),
                      ),
                    if (excerpt != null)
                      Semantics(
                        identifier: ident('excerpt', row.chat, row.id),
                        container: true,
                        button: quoted != null,
                        child: InkWell(
                          onTap: quoted == null
                              ? null
                              : () => widget.onReveal(quoted),
                          child: Text(
                            excerpt,
                            maxLines: quoted == null ? null : 1,
                            strutStyle: logStrut,
                            overflow: quoted == null
                                ? null
                                : TextOverflow.ellipsis,
                            style: const TextStyle(
                              fontSize: 13,
                              color: Lalia.soft,
                            ),
                          ),
                        ),
                      ),
                    if (!bare) _text(label, unsent, scale),
                    ?block,
                    for (final (part, named) in row.files.indexed)
                      if (showsPicture(store, named))
                        MessagePicture(
                          store: store,
                          row: row,
                          part: part,
                          named: named,
                        )
                      else
                        MessageFile(
                          store: store,
                          chat: row.chat,
                          named: named,
                          use: s.fileUse(row, part),
                          // The core knows a message only by its signed id.
                          onSave: row.eventId == null
                              ? null
                              : () => store.dispatch(SaveFile(row, part)),
                        ),
                    if (row.newer)
                      const Text(
                        'Unsupported message. Update Lalia.',
                        strutStyle: logStrut,
                        style: TextStyle(fontSize: 13, color: Lalia.soft),
                      ),
                    if (bare &&
                        (label != null || row.late || row.reactions.isNotEmpty))
                      _text(label, unsent, scale, body: false),
                  ],
                ),
              ),
              if (!timeMenu) menu,
            ],
          );
          return MouseRegion(
            onEnter: (_) => _hovered.value = true,
            onExit: (_) => _hovered.value = false,
            child: line,
          );
        },
      ),
    );
  }

  // On desktop the clock is itself the menu button. Reveal the dots in
  // the gap after it without moving the text or covering the time.
  Widget _timeButton(
    Widget stamp,
    Widget Function(Widget, {bool reveal}) metadata,
  ) => ValueListenableBuilder(
    valueListenable: _hovered,
    builder: (context, hovered, _) {
      final active = Focus.of(context).hasFocus || hovered;
      return m.Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          metadata(stamp, reveal: active),
          SizedBox(
            width: 12 * iconScale(context),
            child: active
                ? const Glyph(Icons.more_vert, size: 12, color: Lalia.soft)
                : null,
          ),
        ],
      );
    },
  );

  /// The message, and at the end of its line where it fits, and on the
  /// next where it does not, how its delivery stands.
  ///
  /// Without [body] only the delivery is said: a file's card stands in
  /// for the text.
  Widget _text(String? label, bool unsent, double scale, {bool body = true}) {
    final spans = <InlineSpan>[];
    var at = 0;
    for (final link
        in body ? _links(store.state, row) : const <MessageLink>[]) {
      spans.add(TextSpan(text: row.text.substring(at, link.start)));
      final url = link.text;
      var mouse = false;
      spans.add(
        WidgetSpan(
          alignment: PlaceholderAlignment.baseline,
          baseline: TextBaseline.alphabetic,
          child: Semantics(
            container: true,
            link: true,
            enabled: true,
            child: Tooltip(
              message: url,
              child: InkWell(
                onTapUp: (details) =>
                    mouse = details.kind == PointerDeviceKind.mouse,
                onTap: () {
                  final log = context.findAncestorStateOfType<_LogState>();
                  final defer = mouse && log != null;
                  mouse = false;
                  if (defer) {
                    log._mouseLink(row, url);
                  } else {
                    store.dispatch(OpenLink(url));
                  }
                },
                onSecondaryTapUp: (details) {
                  final log = context.findAncestorStateOfType<_LogState>();
                  if (log?._copyMenu(details.globalPosition) != true) {
                    Clipboard.setData(ClipboardData(text: url));
                  }
                },
                // What is set within a line is scaled with the line,
                // and is no higher than it: an address longer than the
                // line is cut short, and is whole in its tooltip.
                child: MediaQuery.withNoTextScaling(
                  child: Text(
                    url,
                    key: widget._entry.links.putIfAbsent(
                      link.start,
                      GlobalKey.new,
                    ),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: _chat.copyWith(
                      fontSize: _logFontSize,
                      color: Lalia.aqua,
                      decoration: TextDecoration.underline,
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      );
      at = link.start + url.length;
    }
    if (body) spans.add(TextSpan(text: row.text.substring(at)));
    // WidgetSpan scales its child with the surrounding text.
    if (row.edited) {
      spans.add(
        WidgetSpan(
          child: MediaQuery.withNoTextScaling(
            child: const Text(
              ' (edited)',
              style: TextStyle(fontSize: 12, color: Lalia.dim),
            ),
          ),
        ),
      );
    }
    // Give each reaction its own break opportunity, including after a
    // wrapped body.
    final enabled = row.reactions.isNotEmpty && store.state.canReact(row);
    for (final e in row.reactions.entries) {
      if (e.value.members.isEmpty) continue;
      spans.add(
        WidgetSpan(
          alignment: PlaceholderAlignment.middle,
          child: MediaQuery.withNoTextScaling(
            child: _chip(e.key, e.value, enabled: enabled),
          ),
        ),
      );
    }
    final pending = row.reactions.values.any((r) => r.pending);
    final text = Text.rich(
      TextSpan(children: spans),
      key: body ? widget._entry.body : null,
      strutStyle: logStrut,
      style: _chat.copyWith(fontSize: _logFontSize, color: Lalia.text),
    );
    if (label == null && !row.late && !pending) return text;
    return Wrap(
      spacing: Lalia.gap,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        if (spans.isNotEmpty) text,
        if (pending)
          const Text(
            'Reaction pending',
            strutStyle: logStrut,
            style: TextStyle(fontSize: 12, color: Lalia.amber),
          ),
        if (row.late)
          const Tooltip(
            message:
                'This message arrived after newer messages were already on screen.',
            child: Text(
              'Arrived late',
              strutStyle: logStrut,
              style: TextStyle(fontSize: 12, color: Lalia.amber),
            ),
          ),
        if (label != null)
          Semantics(
            identifier: ident('delivery', row.chat, row.id),
            container: true,
            child: Text(
              label,
              strutStyle: logStrut,
              style: TextStyle(
                fontSize: 12,
                color: unsent ? Lalia.problem : Lalia.dim,
              ),
            ),
          ),
        if (store.state.canRetry(row))
          SizedBox(
            height: lineHeight * scale,
            child: TextButton(
              style: TextButton.styleFrom(
                padding: const EdgeInsets.symmetric(horizontal: 8),
                minimumSize: Size.zero,
                tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                textStyle: Theme.of(context).textTheme.labelSmall,
              ),
              onPressed: () => store.dispatch(
                RetrySend(row.chat, row.id, eventId: row.eventId),
              ),
              child: const Text('Retry'),
            ),
          ),
      ],
    );
  }

  void _react(String emoji) {
    final msg = store.state.messageId(row);
    if (msg != null) store.dispatch(ToggleReaction(row.chat, msg, emoji));
  }

  Widget _chip(String emoji, Reaction r, {required bool enabled}) => Pressable(
    identifier: ident('reaction', row.chat, row.id, emoji),
    enabled: enabled,
    label: _reactionLabel(emoji, r, enabled: enabled),
    onTap: enabled ? () => _react(emoji) : null,
    radius: 9,
    child: Container(
      height: lineHeight,
      padding: const EdgeInsets.symmetric(horizontal: 7),
      decoration: r.mine
          ? BoxDecoration(
              color: Lalia.chipOn,
              border: Border.all(color: Lalia.aqua),
              borderRadius: BorderRadius.circular(9),
            )
          : null,
      child: m.Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          // The core only promises that a reaction is not blank.
          Flexible(
            child: Text(
              emoji,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(fontSize: _logFontSize, height: 1),
            ),
          ),
          const SizedBox(width: 5),
          Text(
            '${r.members.length}',
            style: Lalia.tabular.copyWith(
              fontSize: 14,
              fontWeight: FontWeight.w600,
              color: r.mine ? Lalia.chipOnText : Lalia.soft,
            ),
          ),
        ],
      ),
    ),
  );

  Widget _menu(
    UiState s,
    String? authorId, {
    required String time,
    required Widget child,
  }) {
    final MessageLine(:store, :row) = widget;
    final react = s.canReact(row);
    final reply = s.canReply(row);
    final msg = s.messageId(row);
    final label = authorId != null
        ? [
            if (reply) 'Reply',
            if (react) 'React',
            'Copy author ID or copy text',
          ].join(', ')
        : !reply
        ? 'Copy text'
        : react
        ? 'React or reply'
        : 'Reply';
    final spoken = [
      label,
      if (time.isNotEmpty) time,
      if (authorId != null && reply) _excerpt(s, row),
    ].join(', ');
    return Semantics(
      key: const ValueKey('message-menu'),
      identifier: ident('actions', row.chat, row.id),
      container: true,
      button: authorId == null ? null : true,
      label: authorId == null ? null : spoken,
      child: _MessageMenu(
        tooltip: label,
        padding: EdgeInsets.zero,
        child: authorId == null ? child : ExcludeSemantics(child: child),
        // A choice belongs to the open menu. This line can be gone by then,
        // and `onSelected` with it.
        itemBuilder: (context) => [
          if (react && msg != null) _Palette(store, row.chat, msg),
          if (reply && msg != null)
            PopupMenuItem<String>(
              onTap: () => store.dispatch(Reply(row.chat, msg)),
              child: Text('Reply in ${s.labelName(row.chat)}'),
            ),
          if (s.canChange(row) && msg != null)
            for (final delete in [false, true])
              PopupMenuItem<String>(
                onTap: () =>
                    store.dispatch(OpenPost(row.chat, msg, delete: delete)),
                child: Text(delete ? 'Delete message' : 'Edit message'),
              ),
          PopupMenuItem<String>(
            onTap: () => Clipboard.setData(ClipboardData(text: row.text)),
            child: const Text('Copy text'),
          ),
          if (authorId != null)
            PopupMenuItem<String>(
              onTap: () => Clipboard.setData(ClipboardData(text: authorId)),
              child: const Text('Copy author ID'),
            ),
          if (row.courier
              case CourierCopy(state: 'deposited', untilMs: final until?)
              when row.outgoing &&
                  !row.confirmed &&
                  !row.undeliverable &&
                  row.status == 'queued')
            PopupMenuItem<String>(
              enabled: false,
              child: Text(
                'Courier expiry: ${eventTime(until)}\nWaiting for direct confirmation.',
                style: Lalia.privateFonts
                    ? Lalia.time.copyWith(color: Lalia.dim)
                    : const TextStyle(color: Lalia.dim),
              ),
            ),
          if (row.confirmed)
            if (deliveryLabel(row) case final confirmation?)
              PopupMenuItem<String>(
                enabled: false,
                child: Text(
                  confirmation,
                  style: const TextStyle(color: Lalia.dim),
                ),
              ),
        ],
      ),
    );
  }
}

/// Opens beside its message, never over it. Once something is chosen it is gone
/// at once, so that what was chosen can be seen.
class _MessageMenu extends PopupMenuButton<String> {
  const _MessageMenu({
    required super.itemBuilder,
    required super.tooltip,
    required super.child,
    super.padding,
  });

  @override
  PopupMenuButtonState<String> createState() => _MessageMenuState();
}

class _MessageMenuState extends PopupMenuButtonState<String> {
  /// Below the message if the menu fits there, or else above it. If it fits
  /// in neither place it is made shorter and scrolls. Only a message that
  /// leaves no room at all is covered, and then not by more than half.
  static (double top, double height) _place(
    double want,
    Rect message,
    Rect button,
    (double, double) screen,
  ) {
    final (top, bottom) = screen;
    final below = bottom - message.bottom, above = message.top - top;
    if (want <= below) return (message.bottom, want);
    if (want <= above) return (message.top - want, want);
    // The reactions and two choices.
    if (max(below, above) >= 150) {
      return below >= above ? (message.bottom, below) : (top, above);
    }
    final height = min(want, (bottom - top) / 2);
    return (button.bottom.clamp(top, bottom - height), height);
  }

  @override
  void showButtonMenu() {
    final items = widget.itemBuilder(context);
    final line = context.findAncestorStateOfType<_MessageLineState>()!;
    final navigator = Navigator.of(context);
    final overlay = navigator.overlay!.context.findRenderObject()! as RenderBox;
    final safe = MediaQuery.paddingOf(context);
    final want = items.fold(16.0, (sum, item) => sum + item.height);
    Rect of(BuildContext context) {
      final box = context.findRenderObject()! as RenderBox;
      return box.localToGlobal(Offset.zero, ancestor: overlay) & box.size;
    }

    final button = of(context);
    final (top, height) = _place(want, of(line.context), button, (
      safe.top + 8,
      overlay.size.height - safe.bottom - 8,
    ));
    showMenu(
      context: context,
      items: items,
      position: RelativeRect.fromRect(
        Rect.fromLTWH(button.left, top, button.width, 0),
        Offset.zero & overlay.size,
      ),
      constraints: BoxConstraints(
        minWidth: 112,
        maxWidth: 280,
        maxHeight: height,
      ),
      // This menu has the same duration for opening and for closing.
      popUpAnimationStyle: AnimationStyle.noAnimation,
    );
  }
}

/// The row of reaction choices at the top of a message's menu.  Each is
/// a button of its own; a menu item would merge them into one.
class _Palette extends PopupMenuEntry<String> {
  const _Palette(this.store, this.chat, this.msg);
  final Store store;
  final String chat;
  final String msg;

  @override
  double get height => 36;

  @override
  bool represents(String? value) => false;

  @override
  State<_Palette> createState() => _PaletteState();
}

class _PaletteState extends State<_Palette> {
  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(horizontal: 8),
    child: m.Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        for (final emoji in reactionChoices)
          Pressable(
            label: 'React $emoji',
            onTap: () {
              Navigator.pop(context);
              widget.store.dispatch(
                ToggleReaction(widget.chat, widget.msg, emoji),
              );
            },
            radius: 6,
            child: SizedBox(
              width: 30,
              height: 36,
              child: Center(
                child: Text(
                  emoji,
                  style: const TextStyle(
                    fontSize: 17,
                    height: 1,
                    color: Lalia.chrome,
                  ),
                ),
              ),
            ),
          ),
      ],
    ),
  );
}
