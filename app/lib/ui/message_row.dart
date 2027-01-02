part of 'pane.dart';

// Compare the signing identity, never the rendered name or account. Imported
// posts carry their own attribution. Keep notices and replies self-contained.
bool _continues(Row previous, Row row) {
  bool ordinary(Row r) =>
      r.gap == null &&
      r.discord == null &&
      r.file == null &&
      r.reply == null &&
      r.replyEvent == null &&
      !r.namesMe &&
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
      previous.outside?.writerId != row.outside?.writerId ||
      // A webhook has another name in each message.
      previous.outside?.writer != row.outside?.writer ||
      !ordinary(previous) ||
      !ordinary(row) ||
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

TextStyle _stampStyle(Color colour) => Lalia.mono.copyWith(
  fontSize: 14,
  color: colour,
  fontFeatures: Lalia.clockFeatures,
);

class _ExtensionMark extends StatefulWidget {
  const _ExtensionMark(this.name);
  final String name;

  @override
  State<_ExtensionMark> createState() => _ExtensionMarkState();
}

class _ExtensionMarkState extends State<_ExtensionMark> {
  final tooltip = GlobalKey<RawTooltipState>();

  @override
  Widget build(BuildContext context) {
    final label = 'Marked by ${widget.name}';
    // The inset is outside the message's explicit semantics container.
    // Give each mark its own label instead of merging it with the log.
    return Semantics(
      container: true,
      label: label,
      child: Focus(
        onFocusChange: (focused) {
          if (focused) tooltip.currentState?.ensureTooltipVisible();
        },
        child: Hint(
          label,
          tooltipKey: tooltip,
          excludeFromSemantics: true,
          child: FittedBox(
            fit: BoxFit.scaleDown,
            child: Glyph(
              Icons.star_rounded,
              size: 18,
              color: Look.of(context).amber,
            ),
          ),
        ),
      ),
    );
  }
}

// Flutter can give the empty last line the height of the preceding widget.
// Only layout stops here. The reader and clipboard keep every typed place.
int _drawnEnd(String text) {
  var end = text.length;
  while (end > 0 && _lineBreak.matchAsPrefix(text, end - 1) != null) {
    end--;
  }
  return end;
}

// No member lookup, menu, link parser or file card. Both brackets stay
// outside the name's ellipsis and bidi context, even in a narrow pane.
Widget _discordLine(
  BuildContext context,
  MessageLine line,
  DiscordImport discord,
  TextStyle chat,
  String time,
) {
  final row = line.row;
  final entry = line._entry;
  final look = Look.of(context);
  final detail = look.detail;
  final name = outsideLabel(discord.authorName, 'Unknown');
  final source = '\u2068${_bounded(name, 80)}\u2069 on Discord, via bridge';
  final nick = Lalia.mono.copyWith(
    fontSize: _logFontSize,
    fontWeight: FontWeight.w700,
    color: discord.authorId == null ? look.soft : look.nickColor(row.author),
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
              Text(
                time,
                strutStyle: logStrut,
                style: _stampStyle(look.stamp(called: false)),
              ),
            if (!discord.damaged)
              Semantics(
                label: source,
                excludeSemantics: true,
                child: Hint(
                  source,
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
              Text('Edited on Discord', strutStyle: logStrut, style: detail),
            if (row.disputed)
              Text(
                'Disputed Discord import',
                strutStyle: logStrut,
                style: TextStyle(fontSize: 13, color: look.amber),
              ),
            if (line._body.isNotEmpty)
              ClipRect(
                child: Text(
                  line._body,
                  key: entry.body,
                  strutStyle: logStrut,
                  style:
                      discord.deleted || discord.unavailable || discord.damaged
                      ? detail
                      : chat.copyWith(fontSize: _logFontSize, color: look.text),
                ),
              ),
          ],
        ),
        for (final file in discord.attachments)
          Text(
            'Attachment: \u2068${_bounded(outsideLabel(file.filename, 'unnamed'), 80)}\u2069'
            '${file.bytes == null ? '' : ' · ${file.bytes} B'}',
            strutStyle: logStrut,
            style: detail,
          ),
      ],
    ),
  );
}

class MessageLine extends StatefulWidget {
  MessageLine._({
    super.key,
    required this.store,
    required this.row,
    required this.onReveal,
    this.previous,
    required _LogEntry entry,
    required List<_Inset> parts,
  }) : _body = row.text.substring(0, _drawnEnd(row.text)),
       _entry = entry,
       _parts = parts;

  /// Brings the given post into view even if its display ID has changed.
  final void Function(Row row) onReveal;

  final Store store;
  final Row row;
  final Row? previous;
  final String _body;
  final _LogEntry _entry;
  final List<_Inset> _parts;

  @override
  State<MessageLine> createState() => _MessageLineState();
}

class _MessageLineState extends State<MessageLine> {
  Store get store => widget.store;
  Row get row => widget.row;
  TextStyle _styleFor(String text) =>
      Lalia.caseFor(Lalia.chat(store.state.channelPrefs.variableWidth), text);
  TextStyle get _chat => _styleFor(widget._body);
  // Crossing the log should only rebuild the menu glyph, not the message.
  final _hovered = ValueNotifier(false);

  @override
  void dispose() {
    _hovered.dispose();
    super.dispose();
  }

  // A signed mention has no offsets. Never decorate the contents of a
  // closed spoiler, or part of a name replaced by a link or a sign.
  Iterable<MentionRange> _visibleNames() sync* {
    final parts = widget._parts;
    var i = 0;
    for (final name in store.mentionNames.signed(row)) {
      final range = name.range;
      while (i < parts.length && parts[i].end <= range.start) {
        i++;
      }
      if (i == parts.length || parts[i].start >= range.end) yield name;
    }
  }

  bool _mySign(_Inset part) =>
      row.namesMe &&
      part.writer != null &&
      part.writer == store.state.core.discordMe;

  Widget _via(String name, String publisher) {
    final claim =
        'The author says the extension $name wrote this. Publisher: $publisher';
    return SelectionContainer.disabled(
      child: Hint(
        claim,
        excludeFromSemantics: true,
        child: Text(
          'via $name',
          semanticsLabel: claim,
          textDirection: TextDirection.ltr,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(fontSize: 12, color: Look.of(context).dim),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final time = clock(row.ts, store.calendarOffset);
    widget._entry.fadingNick = false;
    if (row.discord case final discord?) {
      return _discordLine(context, widget, discord, _chat, time);
    }
    final s = store.state;
    final scale = lineScale(context);
    final menuWidth = 28 * iconScale(context);
    final network = s.core.networkId != null;
    final msg = row.eventId;
    final edited = msg != null && s.conv(row.chat).editing?.msg == msg;
    final (quoted, excerpt) = _replyLine(store, s, row);
    // Keep pending and failed sends visible. Confirmations are available
    // from the message menu without adding another line to a short post.
    final label = row.confirmed ? null : deliveryLabel(row);
    final unsent = row.status == 'unconfirmed' || row.status == 'rejected';
    // The post of a file is drawn as the file's card, which has the
    // name to go by; until the card comes, as the message it is.
    final file = s.core.fileOf(row);
    final notes = row.outside?.lines ?? const [];
    // A quote belongs to another message, so it does not count here.
    final said = row.text.trim();
    final blank =
        said.isEmpty &&
        file == null &&
        row.file == null &&
        row.preview == null &&
        row.poll == null;
    final empty = blank && row.files.isEmpty && notes.isEmpty;
    // Something else stands in for the text.
    final bare = file != null || blank;
    final prefs = s.channelPrefs;
    final theme = look.paragraph;
    final flow = !bare && prefs.variableWidth && widget._body.length <= 4096
        ? (
            straight: prefs.lines[LineChoice.straightEdge] ?? theme.straight,
            hyphens: prefs.lines[LineChoice.hyphens] ?? theme.hyphens,
            lines: theme.lines,
            width: theme.width,
          )
        : null;
    // Flutter rounds each line to whole logical pixels. Give the text and
    // its inline children that same pitch before they compute baselines.
    final em = MediaQuery.textScalerOf(context).scale(_logFontSize);
    final strut = flow == null || flow.lines == logStrut.height || em == 0
        ? logStrut
        : StrutStyle(
            fontSize: _logFontSize,
            height: (em * flow.lines).round() / em,
            forceStrutHeight: true,
          );
    final names = !bare && row.text.contains('@')
        ? _visibleNames().toList()
        : const <MentionRange>[];
    final called = row.namesMe || row.answersMe;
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
    final nickText = _nickText(row, display);
    final nickStyle = Lalia.mono.copyWith(
      fontSize: _logFontSize,
      fontWeight: FontWeight.w700,
      color: look.nick(
        account ?? row.outside?.key ?? row.author,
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
        strutStyle: strut,
        overflow: TextOverflow.ellipsis,
        style: nickStyle,
      ),
    );
    final author = Hint(
      row.outside == null
          ? s.memberName(authorId ?? row.author)
          : '\u2068$display\u2069 on Discord, via bridge',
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
                    strutStyle: strut,
                    style: Lalia.mono.copyWith(fontSize: 12, color: look.dim),
                  ),
                ),
                nick,
              ],
            )
          : nick,
    );
    return Semantics(
      identifier: ident('msg', row.chat, row.id),
      label: row.namesMe
          ? 'Mentioned you'
          : row.answersMe
          ? 'Replied to you'
          : null,
      container: true,
      explicitChildNodes: true,
      child: LayoutBuilder(
        builder: (context, box) {
          final showTime =
              time.isNotEmpty && box.maxWidth - menuWidth >= 16 * em;
          final timeMenu = showTime && !touchTargets(context);
          final room = box.maxWidth - (timeMenu ? 0 : menuWidth);
          // What a file gets beside the time, the nick and the menu.
          late final fileWidth =
              room -
              (showTime
                  ? textWidth(context, time, _stampStyle(look.soft)) +
                        (timeMenu ? 12 * iconScale(context) : Lalia.gap)
                  : 0) -
              min(textWidth(context, nickText, nickStyle), room * .4) -
              Lalia.gap;
          // Let short messages wrap beside the nick instead of leaving
          // it on a line by itself. Give paragraphs the whole width.
          bool crowded(Row post) {
            if (post.files.indexed.any(
              (file) =>
                  !showsPicture(store, file.$2) &&
                  !MessageFile.fits(
                    context,
                    store,
                    s.fileUse(post, file.$1),
                    fileWidth,
                    film: store.canPlayPosted(post, file.$2),
                  ),
            )) {
              return true;
            }
            if (post.file != null || post.preview != null) {
              return room < FileCard.maxWidth * scale + (showTime ? 8 : 4) * em;
            }
            if (room >= 28 * em) return false;
            final text = identical(post, row)
                ? widget._body
                : post.text.substring(0, _drawnEnd(post.text));
            return code != null ||
                excerpt != null ||
                text.length > 2 * room / em ||
                (room < 15 * em && text.length + nickText.length > room / em) ||
                _lineBreak.hasMatch(text);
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
          final stamp = Text(
            time,
            strutStyle: strut,
            style: _stampStyle(look.stamp(called: called, edited: edited)),
          );
          final menu = _menu(
            s,
            authorId,
            time: time,
            child: timeMenu
                ? _timeButton(stamp, metadata)
                : SizedBox(
                    width: menuWidth,
                    height: lineHeight * scale,
                    child: Glyph(Icons.more_horiz, size: 16, color: look.soft),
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
                    if (row.commandPackage case final package?)
                      _via(package.name, package.publisher),
                    if (row.namesMe &&
                        !names.any((n) => n.mine) &&
                        (bare || !widget._parts.any(_mySign)))
                      ExcludeSemantics(
                        child: Text(
                          'Mentioned you',
                          style: TextStyle(fontSize: 13, color: look.accent),
                        ),
                      ),
                    if (network && row.disputed)
                      Text(
                        'Disputed order: '
                        '${row.outgoing ? 'Your device' : 'The sender’s device'} '
                        'signed two posts for the same place in the chat. '
                        'This can happen after restoring a backup.',
                        strutStyle: logStrut,
                        style: TextStyle(fontSize: 12, color: look.amber),
                      ),
                    if (excerpt != null)
                      Semantics(
                        identifier: ident('excerpt', row.chat, row.id),
                        container: true,
                        button: quoted != null,
                        child: inkTarget(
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
                            style: TextStyle(fontSize: 13, color: look.soft),
                          ),
                        ),
                      ),
                    if (!bare)
                      _text(
                        label,
                        unsent,
                        scale,
                        names: names,
                        flow: flow,
                        strut: strut,
                      ),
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
                          own: row.outgoing,
                          // The core knows a message only by its signed id.
                          onSave: row.eventId == null
                              ? null
                              : () => store.dispatch(SaveFile(row, part)),
                          onPlay: store.canPlayPosted(row, named)
                              ? () => store.playPosted(row, part)
                              : null,
                          film: store.filmRoomOf(row, part, named),
                        ),
                    for (final note in notes)
                      Text(
                        note,
                        strutStyle: logStrut,
                        style: TextStyle(fontSize: 13, color: look.soft),
                      ),
                    if (row.poll case final poll?)
                      _PollChoices(store: store, row: row, poll: poll),
                    if (row.newer || empty)
                      Text(
                        !row.newer
                            ? 'Empty message.'
                            : empty
                            ? 'Unsupported message. Update Lalia.'
                            : 'Part of this message needs a newer Lalia.',
                        strutStyle: logStrut,
                        style: TextStyle(fontSize: 13, color: look.soft),
                      ),
                    if (bare &&
                        (label != null ||
                            row.late ||
                            row.edited ||
                            row.reactions.isNotEmpty))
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
            child: ColoredBox(
              color: called
                  ? look.accentTint
                  : edited
                  ? look.quote
                  : Colors.transparent,
              child: line,
            ),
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
                ? Glyph(Icons.more_vert, size: 12, color: Look.of(context).soft)
                : null,
          ),
        ],
      );
    },
  );

  TextStyle get _openSpoiler =>
      TextStyle(backgroundColor: Look.of(context).panelRaised);

  /// The button of the spoiler that begins at [start]. It is there in both
  /// states, so that the keyboard stays on it.
  WidgetSpan _spoiler(int start, StrutStyle strut) {
    final look = Look.of(context);
    final open = store.state.spoilerOpen(row, start);
    return WidgetSpan(
      alignment: PlaceholderAlignment.baseline,
      baseline: TextBaseline.alphabetic,
      child: MergeSemantics(
        child: Semantics(
          identifier: ident('spoiler', row.chat, row.id, '$start'),
          button: true,
          label: open ? 'Hide spoiler' : 'Spoiler, hidden',
          child: inkTarget(
            onTap: () => store.dispatch(ToggleSpoiler(row, start)),
            child: ExcludeSemantics(
              child: MediaQuery.withNoTextScaling(
                child: Text(
                  open ? ' Hide ' : ' Spoiler ',
                  strutStyle: strut,
                  key: widget._entry.insets.putIfAbsent(start, GlobalKey.new),
                  maxLines: 1,
                  style: _chat.copyWith(
                    fontSize: _logFontSize,
                    color: look.soft,
                    backgroundColor: look.panelRaised,
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }

  /// The message, and at the end of its line where it fits, and on the
  /// next where it does not, how its delivery stands.
  ///
  /// Without [body] only the delivery is said: a file's card stands in
  /// for the text.
  Widget _text(
    String? label,
    bool unsent,
    double scale, {
    bool body = true,
    ParagraphStyle? flow,
    StrutStyle strut = logStrut,
    List<MentionRange> names = const [],
  }) {
    final look = Look.of(context);
    final chatStyle = _chat.copyWith(fontSize: _logFontSize, color: look.text);
    final spans = <InlineSpan>[];
    final insets = body ? widget._parts : const <_Inset>[];
    final styles = <MessageStyle>[];
    TextStyle? styled(TextStyle? base) {
      if (styles.isEmpty) return base;
      final both = styles.contains(MessageStyle.both);
      final decoration = [
        ?base?.decoration,
        if (styles.contains(MessageStyle.strike)) TextDecoration.lineThrough,
        if (styles.contains(MessageStyle.underline)) TextDecoration.underline,
      ];
      return (base ?? const TextStyle()).copyWith(
        fontWeight: both || styles.contains(MessageStyle.bold)
            ? FontWeight.bold
            : null,
        fontStyle: both || styles.contains(MessageStyle.italic)
            ? FontStyle.italic
            : null,
        decoration: decoration.isEmpty
            ? null
            : TextDecoration.combine(decoration),
      );
    }

    final open = [
      for (final spoiler in spoilers(row.text))
        if (store.state.spoilerOpen(row, spoiler.start)) spoiler,
    ];
    // Text up to [end]. That of an open spoiler has a ground of its own.
    var at = 0;
    var name = 0;
    void write(int end, TextStyle? style) {
      style = styled(style);
      while (name < names.length && names[name].range.end <= end) {
        final (range: match, :mine) = names[name++];
        if (at < match.start) {
          spans.add(
            TextSpan(text: row.text.substring(at, match.start), style: style),
          );
        }
        spans.add(
          BookAtom(
            text: match.textInside(row.text),
            style: TextStyle(
              color: Look.of(context).accent,
              fontWeight: mine ? FontWeight.bold : null,
            ).merge(style),
          ),
        );
        at = match.end;
      }
      if (at < end) {
        spans.add(TextSpan(text: row.text.substring(at, end), style: style));
        at = end;
      }
    }

    void plain(int end) {
      for (final (start: from, end: to) in open) {
        for (final (edge, inside) in [(from, false), (to, true)]) {
          final cut = min(edge, end);
          if (cut <= at) continue;
          write(cut, inside ? _openSpoiler : null);
        }
      }
      write(end, null);
    }

    for (final inset in insets) {
      final _Inset(:start, :end, :link, :label, :closing) = inset;
      plain(start);
      at = end;
      if (inset.mark case final mark?) {
        if (mark.style case final style?) {
          if (mark.close) {
            styles.removeLast();
          } else {
            styles.add(style);
          }
        } else if (mark.line != null) {
          spans.add(_Margin(mark, label!));
        }
        continue;
      }
      if (inset.code case final code?) {
        if (code.block) {
          widget._entry.code ??= _CodePlaces(row.text);
          spans.add(
            WidgetSpan(
              child: MediaQuery.withNoTextScaling(
                child: _CodeBlock(widget._entry, start, code),
              ),
            ),
          );
        } else {
          spans.add(
            BookAtom(
              text: code.drawn,
              semanticsLabel: code.original,
              style: Lalia.code.copyWith(backgroundColor: look.panelRaised),
            ),
          );
        }
        continue;
      }
      if (closing) {
        spans.add(const WidgetSpan(child: SizedBox.shrink()));
        continue;
      }
      if (label == null) {
        spans.add(_spoiler(start, strut));
        continue;
      }
      if (link == null) {
        spans.add(
          WidgetSpan(
            alignment: PlaceholderAlignment.baseline,
            baseline: TextBaseline.alphabetic,
            child: MediaQuery.withNoTextScaling(
              child: Text(
                label,
                strutStyle: strut,
                key: widget._entry.insets.putIfAbsent(start, GlobalKey.new),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: styled(
                  _styleFor(label).copyWith(
                    fontSize: _logFontSize,
                    fontWeight: _mySign(inset) ? FontWeight.bold : null,
                    color:
                        inset.writer != null &&
                            store.state.core.writerNames[inset.writer] != null
                        ? look.accent
                        : look.text,
                    backgroundColor:
                        open.any((s) => start >= s.start && start < s.end)
                        ? look.panelRaised
                        : null,
                  ),
                ),
              ),
            ),
          ),
        );
        continue;
      }
      final chat = channelAt(link);
      final opens = chat == null || store.state.listed(chat);
      final destination = chat == null ? link.text : label;
      var mouse = false;
      final target = Hint(
        destination,
        // A press must not follow a replacement link if the row is edited.
        key: ValueKey((row.text, start, link.end, chat)),
        excludeFromSemantics: link.named,
        child: inkTarget(
          onTapUp: (details) => mouse = details.kind == PointerDeviceKind.mouse,
          onTap: !opens
              ? null
              : () {
                  final log = context.findAncestorStateOfType<_LogState>();
                  final defer = mouse && log != null;
                  mouse = false;
                  if (defer) {
                    log._mouseLink(row, link);
                  } else {
                    store.dispatch(_opened(link));
                  }
                },
          onSecondaryTapUp: (details) {
            final log = context.findAncestorStateOfType<_LogState>();
            if (log?._copyMenu(details.globalPosition) != true) {
              Clipboard.setData(
                ClipboardData(
                  text: chat == null
                      ? link.text.replaceAll(_isolates, '')
                      : copiedLabel(label),
                ),
              );
            }
          },
          child: MediaQuery.withNoTextScaling(
            child: ExcludeSemantics(
              excluding: link.named,
              child: Text(
                label,
                strutStyle: strut,
                key: widget._entry.insets.putIfAbsent(start, GlobalKey.new),
                maxLines: link.named ? null : 1,
                overflow: link.named
                    ? TextOverflow.clip
                    : TextOverflow.ellipsis,
                style: styled(
                  chatStyle.copyWith(
                    color: opens ? look.aqua : look.dim,
                    fontWeight: opens ? FontWeight.w600 : null,
                  ),
                ),
              ),
            ),
          ),
        ),
      );
      spans.add(
        WidgetSpan(
          alignment: PlaceholderAlignment.baseline,
          baseline: TextBaseline.alphabetic,
          child: inset.first
              ? Semantics(
                  container: true,
                  link: true,
                  enabled: opens,
                  label: link.named ? '${link.label}, ${link.text}' : null,
                  child: target,
                )
              : ExcludeSemantics(child: ExcludeFocus(child: target)),
        ),
      );
    }
    if (body) plain(widget._body.length);
    // WidgetSpan scales its child with the surrounding text.
    if (row.edited) {
      spans.add(
        WidgetSpan(
          child: MediaQuery.withNoTextScaling(
            // A blank instead would break it into two lines, one of them over
            // the text above.
            child: Padding(
              padding: EdgeInsets.only(left: 4),
              child: Text(
                '(edited)',
                maxLines: 1,
                style: TextStyle(fontSize: 12, color: look.dim),
              ),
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
            child: Padding(
              // The frame of an own reaction keeps off what is before it.
              padding: const EdgeInsets.only(left: 4),
              child: _chip(e.key, e.value, enabled: enabled),
            ),
          ),
        ),
      );
    }
    final pending = row.reactions.values.any((r) => r.pending);
    final block = insets.any((i) => i.code?.block == true);
    Widget text = _prose(
      spans,
      body ? widget._entry : null,
      chatStyle,
      look,
      flow: flow,
      // A code block or a long link word can be taller than a line.
      strut: block || insets.any((i) => i.link?.named == true)
          ? StrutStyle(fontSize: _logFontSize, height: strut.height)
          : strut,
      margins: insets.any((i) => i.mark?.line != null),
    );
    if (flow?.width case final letters? when !block) {
      // A typical lower-case letter is about half an em.
      final em = MediaQuery.textScalerOf(context).scale(_logFontSize);
      text = ConstrainedBox(
        constraints: BoxConstraints(maxWidth: letters * em / 2),
        child: text,
      );
    }
    if (label == null && !row.late && !pending) return text;
    return Wrap(
      spacing: Lalia.gap,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        if (spans.isNotEmpty) text,
        if (pending)
          Text(
            'Reaction pending',
            strutStyle: strut,
            style: TextStyle(fontSize: 12, color: look.amber),
          ),
        if (row.late)
          Hint(
            'This message arrived after newer messages were already on screen.',
            child: Text(
              'Arrived late',
              strutStyle: strut,
              style: TextStyle(fontSize: 12, color: look.amber),
            ),
          ),
        if (label != null)
          Semantics(
            identifier: ident('delivery', row.chat, row.id),
            container: true,
            child: Text(
              label,
              strutStyle: strut,
              style: TextStyle(
                fontSize: 12,
                color: unsent ? look.problem : look.dim,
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
              color: Look.of(context).chipOn,
              border: Border.all(color: Look.of(context).aqua),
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
              color: r.mine
                  ? Look.of(context).chipOnText
                  : Look.of(context).soft,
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
    final look = Look.of(context);
    final MessageLine(:store, :row) = widget;
    final react = s.canReact(row);
    final reply = s.canReply(row);
    final choose = s.canChooseWriter(row);
    final msg = s.messageId(row);
    final label = authorId != null
        ? [
            if (reply) 'Reply',
            if (react) 'React',
            if (choose) 'This was me on Discord',
            'Copy author ID or copy text',
          ].join(', ')
        : choose
        ? 'Message actions, This was me on Discord'
        : !reply
        ? 'Copy text'
        : react
        ? 'React or reply'
        : 'Reply';
    final spoken = [
      label,
      if (time.isNotEmpty) time,
      if (authorId != null && reply) _excerpt(store, s, row),
    ].join(', ');
    return Semantics(
      key: const ValueKey('message-menu'),
      identifier: ident('actions', row.chat, row.id),
      container: true,
      button: authorId == null ? null : true,
      label: authorId == null ? null : spoken,
      child: Hint(
        label,
        excludeFromSemantics: authorId != null,
        child: _MessageMenu(
          tooltip: '',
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
            if (choose)
              PopupMenuItem<String>(
                onTap: () => store.dispatch(ChooseWriter(row)),
                child: const Text('This was me on Discord'),
              ),
            for (final (part, file) in row.files.indexed) ...[
              if (store.canPlayPosted(row, file))
                PopupMenuItem<String>(
                  onTap: () => store.playPosted(row, part),
                  child: const Text('Watch beside'),
                ),
              if (store.filmRoomOf(row, part, file) case final film?
                  when s.canJoinFilm(film))
                PopupMenuItem<String>(
                  onTap: () => store.watchPosted(film),
                  child: Text('${s.joinFilmLabel(film)} beside'),
                ),
            ],
            if (s.canClose(row) && msg != null)
              PopupMenuItem<String>(
                onTap: () => store.dispatch(
                  SetPollClosed(row.chat, msg, closed: !row.poll!.closed),
                ),
                child: Text(row.poll!.closed ? 'Reopen poll' : 'Close poll'),
              ),
            if (s.canChange(row) && msg != null)
              for (final (event, name) in [
                if (s.canEdit(row)) (EditPost(row.chat, msg), 'Edit message'),
                (
                  DeletePost(row.chat, msg, forGood: row.canErase),
                  row.canErase ? 'Delete for good' : 'Delete message',
                ),
              ])
                PopupMenuItem<String>(
                  onTap: () => store.dispatch(event),
                  child: Text(name),
                ),
            PopupMenuItem<String>(
              onTap: () => Clipboard.setData(ClipboardData(text: _whole(row))),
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
                      ? Lalia.time.copyWith(color: look.dim)
                      : TextStyle(color: look.dim),
                ),
              ),
            if (row.confirmed)
              if (deliveryLabel(row) case final confirmation?)
                PopupMenuItem<String>(
                  enabled: false,
                  child: Text(confirmation, style: TextStyle(color: look.dim)),
                ),
          ],
        ),
      ),
    );
  }
}

/// Opens beside its message: see [showMessageMenu].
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
  @override
  void showButtonMenu() {
    final line = context.findAncestorStateOfType<_MessageLineState>()!;
    final id = line.row.id, msg = line.store.state.messageId(line.row);
    showMessageMenu(
      line: line.context,
      button: context,
      // A row can be used again for another message.
      there: () => msg == null
          ? line.row.id == id
          : line.store.state.messageId(line.row) == msg,
      items: widget.itemBuilder(context),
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
    // Large signs need wider cells, and then a second row.
    child: Wrap(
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
              width: 30 * max(1, lineScale(context)),
              height: 36 * max(1, lineScale(context)),
              child: Center(
                child: Text(
                  emoji,
                  style: TextStyle(
                    fontSize: 17,
                    height: 1,
                    color: Look.of(context).chrome,
                  ),
                ),
              ),
            ),
          ),
      ],
    ),
  );
}
