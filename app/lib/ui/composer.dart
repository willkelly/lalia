part of 'pane.dart';

/// One input below all chat columns. A new destination gets its own field
/// (including undo history), bound to the conversation's saved controller.
class ComposerBar extends StatelessWidget {
  const ComposerBar({
    super.key,
    required this.store,
    required this.chat,
    required this.controller,
    required this.focusNode,
    required this.passOn,
  });

  final Store store;
  final String chat;
  final TextEditingController controller;
  final FocusNode focusNode;
  final bool passOn;

  static double minimum(BuildContext context, UiState s) {
    final scale = lineScale(context);
    final compact = s.core.networkId != null && scale > 1.5;
    return max(
      buttonSize(context, 36) + 3,
      compact ? lineHeight * scale + 12 : composerHeight * scale,
    );
  }

  /// The message waits for this answer: a file is never left out unsaid.
  Widget _undecided(UiState s, int id, AddingFile file) {
    final name = splitPath(file.path).$2;
    Widget button(String label, {required bool send}) => TextButton(
      onPressed: s.coreStopped == null
          ? () => store.dispatch(DecideOriginal(id, send: send))
          : null,
      child: Text(label, semanticsLabel: '$label $name'),
    );
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16),
      child: Wrap(
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          Text(
            'Cannot remove place and camera data from $name',
            strutStyle: logStrut,
            style: const TextStyle(fontSize: 13, color: Lalia.amber),
          ),
          button('Send the original', send: true),
          button('Leave out', send: false),
        ],
      ),
    );
  }

  /// The person says what the new text is; nothing is sent by itself.
  Widget _alreadySent(UiState s, String chat, String sent) {
    final row = s.messageRow(chat, sent);
    return Semantics(
      identifier: ident('already-sent', chat),
      liveRegion: true,
      container: true,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              row == null
                  ? 'An earlier text of this message was already sent.'
                  : 'An earlier text of this message was already sent: '
                        '“${row.text}”',
              maxLines: 3,
              overflow: TextOverflow.ellipsis,
              strutStyle: logStrut,
              style: const TextStyle(fontSize: 13, color: Lalia.amber),
            ),
            Wrap(
              children: [
                if (row != null && s.canChange(row))
                  TextButton(
                    onPressed: () => store.dispatch(ChangeSent(chat)),
                    child: const Text('Change that message'),
                  ),
                TextButton(
                  onPressed: () =>
                      store.dispatch(SendAsNew(chat, nowMs: store.wallClock())),
                  child: const Text('Send as a new message'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  static double reasonHeight(UiState s, double scale) =>
      s.core.networkReceiveOnly || s.core.networkReadOnly == null
      ? 0
      : max(kMinInteractiveDimension, 16 * scale);

  static double quoteHeight(BuildContext context, UiState s, String chat) =>
      s.conv(chat).quote == null
      ? 0
      : max(buttonSize(context, 32), 19 * lineScale(context)) + 5;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final scale = lineScale(context);
    final error = s.conv(chat).commandError;
    final errorLine = error == null ? 0.0 : lineHeight * scale;
    final reason = s.core.networkReceiveOnly ? null : s.core.networkReadOnly;
    final status = reasonHeight(s, scale);
    final quote = quoteHeight(context, s, chat);
    return LayoutBuilder(
      builder: (context, box) {
        final target = max(buttonSize(context, 36), lineHeight * scale) + 3;
        final minimumHeight = minimum(context, s);
        final gap = min(
          Lalia.gap,
          max(0.0, minimumHeight - target - errorLine),
        );
        final available = box.maxHeight - status - errorLine - gap;
        // In a tight stack, borrow the field's outside margins for the
        // error before letting the strip scroll. Keep the touch targets.
        final composer = max(target, min(minimumHeight - gap, available));
        // A tight stack has no spare line above the field. Keep the
        // target and cancel action visible beside it instead.
        final inline = quote > 0 && available < composer + quote - 1e-9;
        final above = inline ? 0.0 : quote;
        final counter = s.networkTextCount(chat);
        final counterHeight = counter == null || reason != null
            ? 0.0
            : min(lineHeight * scale, max(0.0, available - composer - above));
        return Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            SizedBox(height: gap),
            Flexible(
              child: SingleChildScrollView(
                reverse: true,
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    if (s.conv(chat).otherDrafts.isNotEmpty)
                      _drafts(context, s, chat),
                    if (s.fileWork(chat) != null)
                      FileWork(store: store, chat: chat),
                    if (s.canTransferIn(chat) && s.attachNotice != null)
                      _notice('file-offer-notice', s.attachNotice!),
                    // An empty field says it itself.
                    if (s.archived(chat) &&
                        s.conv(chat).draft.isNotEmpty &&
                        !s.hasCommand(chat))
                      _notice(
                        ident('archived', chat),
                        'This channel is archived. Your text stays here.',
                      ),
                    for (final use in s.waitingFiles(chat))
                      Padding(
                        padding: const EdgeInsets.symmetric(horizontal: 16),
                        child: MessageFile(
                          store: store,
                          chat: chat,
                          named: use.file,
                          use: use,
                        ),
                      ),
                    for (final (at, name) in [
                      for (final file in s.adding.values)
                        (file.chat, splitPath(file.path).$2),
                      for (final use in s.exchanging.values)
                        (use.chat, use.file.name),
                    ])
                      if (at == chat)
                        Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 16),
                          child: Text(
                            'Preparing $name…',
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            strutStyle: logStrut,
                            style: const TextStyle(
                              fontSize: 13,
                              color: Lalia.soft,
                            ),
                          ),
                        ),
                    for (final file in s.notTaken)
                      if (file.chat == chat)
                        Semantics(
                          liveRegion: true,
                          container: true,
                          child: Padding(
                            padding: const EdgeInsets.symmetric(horizontal: 16),
                            child: Text(
                              file.text,
                              strutStyle: logStrut,
                              style: const TextStyle(
                                color: Lalia.problem,
                                fontSize: 13,
                              ),
                            ),
                          ),
                        ),
                    for (final MapEntry(:key, value: file)
                        in s.undecided.entries)
                      if (file.chat == chat) _undecided(s, key, file),
                    if (s.conv(chat).sentAs case final sent?)
                      _alreadySent(s, chat, sent),
                    if (above > 0) _quote(context, s, chat),
                    if (error != null)
                      Semantics(
                        identifier: ident('command-error', chat),
                        liveRegion: true,
                        container: true,
                        child: Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 16),
                          child: Tooltip(
                            message: error,
                            excludeFromSemantics: true,
                            child: Text(
                              error,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: const TextStyle(
                                color: Lalia.problem,
                                fontSize: 13,
                              ),
                            ),
                          ),
                        ),
                      ),
                    Composer(
                      store: store,
                      chat: chat,
                      passOn: passOn,
                      width: box.maxWidth,
                      inlineQuote: inline
                          ? _quote(context, s, chat, inline: true)
                          : null,
                      minHeight: composer,
                      maxHeight: max(
                        composer,
                        available - above - counterHeight,
                      ),
                      controller: controller,
                      focusNode: focusNode,
                    ),
                  ],
                ),
              ),
            ),
            if (reason != null)
              SizedBox(
                height: status,
                child: _readOnly(context, reason, box.maxWidth),
              )
            else if (counter != null)
              ConstrainedBox(
                constraints: BoxConstraints(maxHeight: counterHeight),
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 16),
                  child: FittedBox(
                    fit: BoxFit.scaleDown,
                    alignment: Alignment.centerRight,
                    child: Text(
                      '${counter > networkTextLimit ? 'Too long: ' : ''}'
                      '${MaterialLocalizations.of(context).formatDecimal(counter)} / $networkTextLimitLabel',
                      style: TextStyle(
                        color: counter > networkTextLimit
                            ? Lalia.problem
                            : Lalia.soft,
                        fontSize: 12,
                      ),
                    ),
                  ),
                ),
              ),
          ],
        );
      },
    );
  }

  Widget _notice(String identifier, String text) => Semantics(
    identifier: identifier,
    container: true,
    child: Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16),
      child: Text(
        text,
        strutStyle: logStrut,
        style: const TextStyle(fontSize: 13, color: Lalia.amber),
      ),
    ),
  );

  Widget _readOnly(BuildContext context, String reason, double width) {
    const full = 'Read-only', short = 'Paused';
    const style = TextStyle(color: Lalia.amber, fontSize: 12, height: 1.25);
    final em = MediaQuery.textScalerOf(context).scale(12);
    final room = width - 2 * Lalia.pad - Lalia.gap - 16 * iconScale(context);
    bool fits(String label) => room >= (label.length + 0.25) * em;
    return Pressable(
      identifier: ident('read-only', chat),
      label: 'Read-only: $reason',
      radius: Lalia.radius,
      onTap: () => store.dispatch(ShowStatus(reason)),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: Lalia.pad),
        child: m.Row(
          children: [
            if (fits(short)) ...[
              Text(fits(full) ? full : short, style: style),
              const SizedBox(width: Lalia.gap),
            ],
            const Glyph(Icons.info_outline, size: 16, color: Lalia.amber),
          ],
        ),
      ),
    );
  }

  Widget _drafts(BuildContext context, UiState s, String id) {
    final drafts = s.conv(id).otherDrafts;
    final next = drafts.first;
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16),
      child: m.Row(
        children: [
          Expanded(
            child: Semantics(
              identifier: ident('drafts', id),
              liveRegion: true,
              container: true,
              child: Text(
                '${drafts.length} other ${drafts.length == 1 ? 'draft' : 'drafts'}: ${next.text}',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(color: Lalia.problem, fontSize: 13),
              ),
            ),
          ),
          Semantics(
            identifier: ident('next-draft', id),
            container: true,
            child: s.core.networkId != null && lineScale(context) > 1.5
                ? IconButton(
                    tooltip: 'Next draft',
                    constraints: iconButtonSize(context, 40),
                    onPressed: () => store.dispatch(NextDraft(id)),
                    icon: const Glyph(Icons.swap_horiz, size: 18),
                  )
                : TextButton(
                    onPressed: () => store.dispatch(NextDraft(id)),
                    child: const Text('Next draft'),
                  ),
          ),
          Semantics(
            identifier: ident('copy-draft', id),
            container: true,
            child: IconButton(
              tooltip: 'Copy next draft',
              constraints: iconButtonSize(context, 40),
              onPressed: () =>
                  Clipboard.setData(ClipboardData(text: next.text)),
              icon: const Glyph(Icons.copy, size: 16),
            ),
          ),
        ],
      ),
    );
  }

  Widget _quote(
    BuildContext context,
    UiState s,
    String id, {
    bool inline = false,
  }) {
    final copy = s.conv(id).composer;
    final row = copy.legacyQuote ? null : s.replyTarget(id, copy.draft.quote);
    final pause = s.replyPause(id, copy);
    final network = s.core.networkId != null;
    final compact = network && lineScale(context) > 1.5;
    final excerpt = row == null ? '' : _excerpt(s, row);
    final label = pause == null
        ? 'Replying to $excerpt'
        : network
        ? 'Reply paused: ${pause.reason}${row == null ? '' : ' · $excerpt'}'
        : 'Reply paused $excerpt';
    return Container(
      margin: inline
          ? const EdgeInsets.only(right: 8)
          : compact
          ? const EdgeInsets.fromLTRB(6, 5, 6, 0)
          : const EdgeInsets.fromLTRB(18, 5, 18, 0),
      padding: EdgeInsets.only(left: compact ? 4 : 10),
      decoration: const BoxDecoration(
        color: Lalia.quote,
        border: Border(left: BorderSide(color: Lalia.aqua, width: 2)),
      ),
      child: m.Row(
        children: [
          Expanded(
            child: Semantics(
              identifier: ident('quote', id),
              container: true,
              child: Text(
                compact ? pause?.short ?? '↳ $excerpt' : label,
                semanticsLabel: label,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: compact ? 12 : 13,
                  color: network && pause != null ? Lalia.amber : Lalia.soft,
                ),
              ),
            ),
          ),
          IconButton(
            tooltip: 'Cancel reply',
            constraints: network
                ? BoxConstraints.tight(Size.square(buttonSize(context, 32)))
                : iconButtonSize(context, 32),
            onPressed: () => store.dispatch(CancelQuote(id)),
            icon: const Glyph(Icons.close, size: 16),
          ),
        ],
      ),
    );
  }
}

class _Replay<T extends Intent> extends Action<T> {
  _Replay(this.controller);
  final DraftController controller;

  @override
  Object? invoke(T intent) {
    controller.replaying = true;
    try {
      return callingAction?.invoke(intent);
    } finally {
      controller.replaying = false;
    }
  }
}

class Composer extends StatelessWidget {
  const Composer({
    super.key,
    required this.store,
    required this.chat,
    this.passOn = false,
    required this.width,
    this.inlineQuote,
    required this.minHeight,
    this.maxHeight = double.infinity,
    required this.controller,
    required this.focusNode,
  });

  final Store store;
  final bool passOn;
  final String chat;

  /// How wide the strip is.
  final double width;
  final Widget? inlineQuote;
  final double minHeight;
  final double maxHeight;
  final TextEditingController controller;
  final FocusNode focusNode;

  void _paste(SelectionChangedCause cause) {
    final paste = pasteInComposer(store, chat, focusNode, cause: cause);
    if (usesGtk) pasting(paste);
  }

  Widget _menu(BuildContext context, EditableTextState editor) {
    if (SystemContextMenu.isSupportedByField(editor)) {
      return SystemContextMenu.editableText(editableTextState: editor);
    }
    final paste = ContextMenuButtonItem(
      type: ContextMenuButtonType.paste,
      onPressed: () => _paste(SelectionChangedCause.toolbar),
    );
    final items = editor.contextMenuButtonItems;
    final at = items.indexWhere((i) => i.type == paste.type);
    return AdaptiveTextSelectionToolbar.buttonItems(
      anchors: editor.contextMenuAnchors,
      // The field offers it for text only. A picture can be pasted too.
      buttonItems: at < 0
          ? [...items, if (onDesktop && store.state.canCompose(chat)) paste]
          : ([...items]..[at] = paste),
    );
  }

  static void _submit(Store store, String chat) =>
      store.dispatch(Submit(chat, nowMs: store.wallClock()));

  void _insert(String text, {bool separate = false}) {
    if (store.state.activeChat != chat || !store.state.canCompose(chat)) return;
    final value = controller.value;
    final range = value.selection.isValid
        ? value.selection
        : TextSelection.collapsed(offset: value.text.length);
    if (separate) {
      if (range.start > 0 && value.text[range.start - 1].trim().isNotEmpty) {
        text = ' $text';
      }
      if (range.end < value.text.length &&
          value.text[range.end].trim().isNotEmpty) {
        text = '$text ';
      }
    }
    controller.value = TextEditingValue(
      text: value.text.replaceRange(range.start, range.end, text),
      selection: TextSelection.collapsed(offset: range.start + text.length),
    );
    focusNode.requestFocus();
  }

  Widget _gifButton(String name, double size) => Builder(
    builder: (context) => Pressable(
      identifier: ident('gif', chat),
      label: 'Insert GIF in $name',
      tooltip: true,
      radius: Lalia.radius,
      onTap: !store.state.canComposeIfVisible(chat)
          ? null
          : () async {
              final epoch = store.state.previewEpoch;
              final gif = await pickGif(context, store);
              if (context.mounted &&
                  gif != null &&
                  store.externalMedia &&
                  store.state.previewEpoch == epoch) {
                _insert(gif.url, separate: true);
              }
            },
      child: SizedBox.square(
        dimension: size,
        child: const Center(child: Glyph(Icons.gif_box_outlined, size: 23)),
      ),
    ),
  );

  Widget _attachButton(BuildContext context, String name, Size size) {
    final state = store.state;
    final folders = state.hasFolders(chat);
    final picker = onDesktop && !state.core.simulated;
    final enabled = state.coreStopped == null;
    final id = ident('attach', chat);
    final icon = SizedBox.fromSize(
      size: size,
      child: Glyph(
        Icons.attach_file,
        size: size.width < size.height ? 18 : 22,
        color: Lalia.soft,
      ),
    );
    void file() {
      if (picker) {
        chooseFiles(context, store, chat);
      } else {
        store.dispatch(AttachFile(chat));
      }
    }

    if (!folders) {
      return Pressable(
        identifier: id,
        label: 'Attach a file to $name',
        tooltip: true,
        enabled: enabled,
        radius: Lalia.radius,
        onTap: enabled ? file : null,
        child: icon,
      );
    }
    // A popup may outlive the conversation that opened it.
    bool current() =>
        context.mounted &&
        store.state.core.identity == state.core.identity &&
        store.state.activeChat == chat &&
        store.state.canCompose(chat);
    final share = state.myFolder == null && state.folderNotice(chat) == null;
    return MenuAnchor(
      // MenuAnchor reflects the gap when it flips above the button.
      alignmentOffset: const Offset(0, 18),
      style: const MenuStyle(
        backgroundColor: WidgetStatePropertyAll(Lalia.dialog),
        side: WidgetStatePropertyAll(BorderSide(color: Lalia.dialogLine)),
      ),
      builder: (_, controller, child) => Pressable(
        identifier: id,
        label: 'Attach to $name',
        tooltip: true,
        radius: Lalia.radius,
        enabled: enabled,
        onTap: !enabled
            ? null
            : controller.isOpen
            ? controller.close
            : controller.open,
        child: icon,
      ),
      menuChildren: [
        MenuItemButton(
          leadingIcon: const Glyph(Icons.insert_drive_file_outlined, size: 19),
          onPressed: () {
            if (current()) file();
          },
          child: const Text('Share file…'),
        ),
        MenuItemButton(
          leadingIcon: const Glyph(Icons.folder_outlined, size: 19),
          onPressed: () {
            if (!current()) return;
            if (share && picker && usesGtk) {
              chooseSharedFolder(context, store, chat);
            } else {
              store.dispatch(ShowFolders.header(chat, choose: share));
            }
          },
          child: Text(share ? 'Share folder…' : 'Shared folders…'),
        ),
      ],
    );
  }

  Widget _emojiButton(String name, double size) {
    final label = 'Insert emoji in $name';
    final enabled = store.state.canComposeIfVisible(chat);
    return Semantics(
      identifier: ident('emoji', chat),
      container: true,
      child: OffButton(
        off: !enabled,
        label: label,
        child: SizedBox.square(
          dimension: size,
          child: PopupMenuButton<String>(
            enabled: enabled,
            tooltip: label,
            padding: EdgeInsets.zero,
            icon: const Glyph(Icons.sentiment_satisfied_alt, size: 22),
            constraints: const BoxConstraints(minWidth: 56),
            onSelected: _insert,
            itemBuilder: (context) => [
              for (final emoji in reactionChoices)
                PopupMenuItem(
                  value: emoji,
                  height: size,
                  child: Center(
                    child: Text(
                      emoji,
                      semanticsLabel: 'Insert $emoji',
                      style: const TextStyle(fontSize: 18),
                    ),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }

  KeyEventResult _history(bool older) {
    final value = controller.value;
    final input = controller;
    if (value.composing.isValid ||
        input is DraftController && input.beforePreedit != null) {
      return KeyEventResult.skipRemainingHandlers;
    }
    if (!store.state.canRecall(chat, older: older) ||
        !value.selection.isValid ||
        value.text.contains('\n') ||
        value.text.contains('\r')) {
      return KeyEventResult.ignored;
    }
    // Even a single command can wrap. Give the field every movement
    // within its visual lines before stepping through history. A second
    // key can arrive before the previous recall has been laid out.
    final editor = focusNode.context
        ?.findAncestorStateOfType<EditableTextState>();
    final render = editor?.renderEditable;
    if (render != null &&
        render.plainText == value.text &&
        value.text.isNotEmpty) {
      final run = render.startVerticalCaretMovement(value.selection.extent);
      if (older ? run.movePrevious() : run.moveNext()) {
        return KeyEventResult.ignored;
      }
    }
    store.dispatch(RecallCommand(chat, older: older));
    return KeyEventResult.handled;
  }

  static KeyEventResult onKey(
    Store store,
    TextEditingController controller,
    KeyEvent event, {
    required bool passOn,
  }) {
    if (editsPreedit(controller, event)) {
      return KeyEventResult.skipRemainingHandlers;
    }
    if (!isEnter(controller, event)) return KeyEventResult.ignored;
    // Enter belongs to the note as soon as it becomes active.
    final active = store.state.activeChat;
    if (active == null) return KeyEventResult.ignored;
    final note = store.state.notes[active];
    if (note != null) {
      // Browsers pass the platform's edit on. A native runner without
      // the key fence would instead insert the newline in the chat.
      if (passOn) return KeyEventResult.skipRemainingHandlers;
      if (event is KeyDownEvent && store.state.canCompose(active)) {
        final start = min(note.selBase, note.selExtent);
        final end = max(note.selBase, note.selExtent);
        final text = note.text.replaceRange(start, end, '\n');
        store.dispatch(NoteInput(active, Typed(text, start + 1, start + 1)));
      }
      return KeyEventResult.handled;
    }
    // The keyboard is with the active item as the model has it now: in
    // a composer that still holds the focus of the frame before, after
    // Alt+Down say, Enter sends the active item's draft, where what was
    // typed since has gone, and nothing of this one's.
    return enterSends(event, () => _submit(store, active));
  }

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final info = s.chat(chat)!;
    final name = s.labelName(chat, info.name);
    final send = buttonSize(context, 36);
    final canSend = s.canSubmitIfVisible(chat);
    final pause = s.replyPause(chat, s.conv(chat).composer);
    final sendLabel = switch (chat == safeChannel.id && s.core.networkSafeSend
        ? null
        : s.core.networkReadOnly) {
      _ when canSend && s.hasCommand(chat) => 'Run command',
      _ when s.isDiscord(chat) => 'Discord · Incoming only',
      _ when s.isNative(chat) && !s.listed(chat) =>
        'Conversation unavailable. Draft only.',
      _ when s.archived(chat) => 'This channel is archived. Draft only.',
      _ when s.isDirect(chat) && s.core.dmBlocked(chat.substring(1)) =>
        s.blockedHint(chat),
      _ when s.isDirect(chat) && !s.canMessage(chat.substring(1)) =>
        'Direct messages unavailable. Draft only.',
      String() when s.core.networkReceiveOnly =>
        'Send to $name. Sending paused.',
      final reason? => 'Send to $name. Read-only: $reason',
      null when s.isNative(chat) && !s.core.nativeChannels =>
        'Send to $name. Sending paused.',
      null when pause != null && s.core.networkId != null =>
        'Send to $name. Reply paused: ${pause.reason}.',
      null when s.filesPause(chat) != null =>
        'Send to $name. ${s.filesPause(chat)}',
      null when !canSend && s.overTextLimit(chat) =>
        'Send to $name. Shorten the message to $networkTextLimitLabel.',
      null => 'Send to $name',
    };
    final stopped = s.coreStopped != null;
    // Touch targets take precedence over the padding around the field.
    final content = max(send, lineHeight * lineScale(context));
    final padding = min(Lalia.gap, max(0.0, (minHeight - content - 3) / 2));
    final touch = touchTargets(context);
    final compact = width < 400 && touch;
    // Keep the typing space in narrow panes and at large text sizes.
    final incoming = s.isDiscord(chat);
    final typingStyle = s.hasCommand(chat)
        ? Lalia.code
        : Lalia.chat(s.channelPrefs.variableWidth);
    final small = width < 440 * iconScale(context);
    final single =
        small && s.items.length == 1 && s.core.networkId != null && !incoming;
    final showEmoji =
        !incoming &&
        !touch &&
        width >= (single ? 320 : 400) * iconScale(context);
    final showGif =
        !incoming &&
        store.klipy.configured &&
        chat != safeChannel.id &&
        !s.core.textOnly &&
        width >= (single ? 320 : 360) * iconScale(context);
    final number = s.numbers[chat];
    // Compact headers omit shortcut numbers. Keep the name here too unless
    // enlarged text or a reply leaves room for only the shortcut.
    final abbreviated =
        small &&
        (width < 320 || lineScale(context) > 1.5 || inlineQuote != null);
    final destination = abbreviated && number != null ? '$number' : info.name;
    final destinationColor = _destinationColor(incoming, info.isDm);
    return Container(
      padding: EdgeInsets.fromLTRB(
        showEmoji
            ? 3
            : compact
            ? 2
            : s.canAttachIn(chat)
            ? 8
            : 15,
        padding,
        compact ? 4 : 6,
        padding,
      ),
      constraints: BoxConstraints(minHeight: minHeight, maxHeight: maxHeight),
      decoration: BoxDecoration(
        color: incoming ? Lalia.panel : Lalia.activeComposer,
        border: Border.all(color: Lalia.divider),
        borderRadius: Lalia.tileCorners,
      ),
      child: m.Row(
        children: [
          if (!single) ...[
            Pressable(
              identifier: ident('destination', chat),
              label: 'Typing in $name. Change conversation',
              tooltip: true,
              radius: Lalia.radius,
              onTap: () => store.dispatch(const OpenPicker()),
              child: Container(
                height: content,
                constraints: BoxConstraints(
                  minWidth: send,
                  maxWidth: max(
                    send,
                    min(width * (abbreviated ? .22 : .28), 240),
                  ),
                ),
                padding: EdgeInsets.symmetric(horizontal: small ? 2 : 9),
                decoration: BoxDecoration(
                  color: incoming ? Lalia.panelRaised : Lalia.selected,
                  borderRadius: BorderRadius.circular(Lalia.radius),
                ),
                child: m.Row(
                  mainAxisSize: MainAxisSize.min,
                  mainAxisAlignment: MainAxisAlignment.center,
                  children: [
                    Flexible(
                      child: Text(
                        destination,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: Lalia.tabular.copyWith(
                          color: destinationColor,
                          fontSize: 13,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                    Glyph(Icons.expand_more, size: 16, color: destinationColor),
                  ],
                ),
              ),
            ),
            SizedBox(width: small ? 4 : 8),
          ],
          if (inlineQuote != null)
            SizedBox(width: width * .25, child: inlineQuote),
          if (s.canAttachIn(chat))
            Padding(
              padding: const EdgeInsets.only(right: 4),
              child: _attachButton(
                context,
                name,
                Size(showEmoji ? send : buttonSize(context, 24), send),
              ),
            ),
          if (showGif) _gifButton(name, send),
          if (showEmoji) _emojiButton(name, send),
          if (showEmoji || showGif) ...[
            Padding(
              padding: const EdgeInsets.only(left: 4, right: 12),
              child: SizedBox(
                height: send,
                child: const VerticalDivider(width: 1),
              ),
            ),
          ],
          if (info.isDm)
            const Padding(
              padding: EdgeInsets.only(right: 5),
              child: Glyph(Icons.lock_outline, size: 14, color: Lalia.soft),
            ),
          Expanded(
            child: Focus(
              canRequestFocus: false,
              skipTraversal: true,
              onKeyEvent: (_, event) {
                final keyboard = HardwareKeyboard.instance;
                if (const SingleActivator(
                  LogicalKeyboardKey.arrowUp,
                ).accepts(event, keyboard)) {
                  return _history(true);
                }
                if (const SingleActivator(
                  LogicalKeyboardKey.arrowDown,
                ).accepts(event, keyboard)) {
                  return _history(false);
                }
                if (usesGtk &&
                    const SingleActivator(
                      LogicalKeyboardKey.keyV,
                      control: true,
                    ).accepts(event, HardwareKeyboard.instance)) {
                  if (event is KeyDownEvent && store.state.canCompose(chat)) {
                    _paste(SelectionChangedCause.keyboard);
                  }
                  return KeyEventResult.handled;
                }
                // Tab can arrive after Enter clears the draft but before
                // the frame disables Send. Traversing to a disappearing
                // button loses a step and sends Shift+Tab into the log.
                if (!passOn &&
                    usesGtk &&
                    const SingleActivator(
                      LogicalKeyboardKey.tab,
                    ).accepts(event, HardwareKeyboard.instance) &&
                    canSend != store.state.canSubmit(chat)) {
                  movingKeyboard();
                  SchedulerBinding.instance.addPostFrameCallback((_) {
                    if (focusNode.hasPrimaryFocus) focusNode.nextFocus();
                  });
                  return KeyEventResult.handled;
                }
                return onKey(store, controller, event, passOn: passOn);
              },
              child: Semantics(
                identifier: ident('compose', chat),
                container: true,
                label: name,
                child: Actions(
                  actions: {
                    if (controller case final DraftController input) ...{
                      UndoTextIntent: _Replay<UndoTextIntent>(input),
                      RedoTextIntent: _Replay<RedoTextIntent>(input),
                    },
                    PasteTextIntent: CallbackAction<PasteTextIntent>(
                      onInvoke: (intent) => _paste(intent.cause),
                    ),
                  },
                  child: _ComposerPointer(
                    key: ValueKey((s.core.identity, chat)),
                    composer: this,
                    child: TextField(
                      cursorColor: incoming ? Lalia.dim : null,
                      contextMenuBuilder: _menu,
                      controller: controller,
                      focusNode: focusNode,
                      // Clicking into an input makes its pane the active one.
                      onTap: () => store.dispatch(FocusItem(chat)),
                      // A click elsewhere does not take the keyboard away:
                      // on a desktop a text field otherwise gives it up to
                      // nothing, and typing stops until it is clicked again.
                      onTapOutside: (_) {},
                      // Jump digits must never land in a draft, nor typing
                      // in a composer that is covered.  Refusing the edit,
                      // not making the field read-only: Flutter's web engine
                      // throws when a field's read-only state changes.
                      inputFormatters: [
                        TextInputFormatter.withFunction(
                          (before, after) =>
                              store.state.canTypeIn(chat, passOn: passOn)
                              ? after
                              : before,
                        ),
                      ],
                      minLines: 1,
                      maxLines: 4,
                      textInputAction: TextInputAction.newline,
                      style: typingStyle.copyWith(
                        fontSize: _logFontSize,
                        color: Lalia.text,
                      ),
                      decoration: InputDecoration(
                        isCollapsed: true,
                        border: InputBorder.none,
                        // Clear of the caret, which otherwise strikes through
                        // the placeholder's first letter.
                        hint: Padding(
                          padding: const EdgeInsets.only(left: 5),
                          child: Text(
                            stopped
                                ? 'Lalia has stopped; your draft is kept'
                                : incoming
                                ? 'Incoming only · /help for commands'
                                : s.archived(chat)
                                ? 'This channel is archived'
                                : !s.canSendText(chat)
                                ? 'Draft only'
                                : 'Message $name',
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: Lalia.chat(s.channelPrefs.variableWidth)
                                .copyWith(
                                  fontSize: _logFontSize,
                                  color: Lalia.soft,
                                ),
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
          Semantics(
            identifier: ident('send', chat),
            container: true,
            child: OffButton(
              off: !canSend,
              label: sendLabel,
              child: IconButton.filled(
                tooltip: sendLabel,
                padding: EdgeInsets.zero,
                constraints: BoxConstraints.tight(Size.square(send)),
                style: IconButton.styleFrom(
                  backgroundColor: Lalia.aqua,
                  foregroundColor: Lalia.badgeText,
                  shape: RoundedRectangleBorder(
                    borderRadius: BorderRadius.circular(Lalia.radius),
                  ),
                ),
                onPressed: canSend
                    ? () {
                        if (store.state.activeChat == chat) {
                          _submit(store, chat);
                        }
                      }
                    : null,
                icon: Glyph(
                  incoming || s.hasCommand(chat)
                      ? Icons.terminal
                      : Icons.send_outlined,
                  size: 19,
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}
