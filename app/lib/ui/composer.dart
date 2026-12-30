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

  /// What is done in the input line is done in its chat, so that one becomes
  /// the active one first. By the keyboard and by a screen reader too.
  static void activate(Store store, String chat) {
    final s = store.state;
    if (s.activeChat != chat && s.composeChat == chat) {
      store.dispatch(FocusItem(chat));
    }
  }

  static double minimum(BuildContext context, UiState s) {
    final scale = lineScale(context);
    final compact = s.core.networkId != null && scale > 1.5;
    return max(
      buttonSize(context, 36) + 3,
      compact ? lineHeight * scale + 12 : composerHeight * scale,
    );
  }

  /// The disk with it may not answer for as long as it likes. [id]: it can be
  /// left out here.
  Widget _preparing(BuildContext context, UiState s, String? name, int? id) {
    final reading = s.core.chosenFiles[id];
    final text = Text(
      name == null
          ? 'Reading dropped file…'
          : id == null
          ? 'Preparing ${isolated(name)}…'
          : _reading(name, reading?.percent),
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      strutStyle: logStrut,
      style: TextStyle(fontSize: 13, color: Look.of(context).soft),
    );
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16),
      child: id == null
          ? text
          : m.Row(
              key: reading == null
                  ? null
                  : ValueKey(('reading', reading.number)),
              children: [
                Flexible(child: _withWarning(text, reading?.mayHavePlace)),
                Hint.button(
                  'Leave out $name',
                  const Icon(Icons.close),
                  s.coreStopped == null
                      ? () => store.dispatch(LeaveOut(id))
                      : null,
                  constraints: BoxConstraints.tight(
                    Size.square(buttonSize(context, 32)),
                  ),
                  padding: EdgeInsets.zero,
                  iconSize: 16,
                ),
              ],
            ),
    );
  }

  /// The message waits for this answer: a file is never left out unsaid.
  Widget _undecided(BuildContext context, UiState s, int id, AddingFile file) {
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
            style: TextStyle(fontSize: 13, color: Look.of(context).amber),
          ),
          button('Send the original', send: true),
          button('Leave out', send: false),
        ],
      ),
    );
  }

  /// The person says what the new text is; nothing is sent by itself.
  Widget _alreadySent(
    BuildContext context,
    UiState s,
    String chat,
    String sent,
  ) {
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
                        '“${store.messageText(row).read()}”',
              maxLines: 3,
              overflow: TextOverflow.ellipsis,
              strutStyle: logStrut,
              style: TextStyle(fontSize: 13, color: Look.of(context).amber),
            ),
            Wrap(
              children: [
                if (row != null && s.canEdit(row))
                  TextButton(
                    onPressed: () => store.dispatch(ChangeSent(chat)),
                    child: const Text('Change that message'),
                  ),
                TextButton(
                  onPressed: () => store.dispatch(
                    SendAsNew(
                      chat,
                      nowMs: store.wallClock(),
                      warned: s.placeWarnings(chat),
                    ),
                  ),
                  child: const Text('Send as a new message'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Iterable<Widget> _commands(UiState s) sync* {
    final epoch = s.commandEpoch;
    final candidates = s.candidates(chat);
    if (candidates.isNotEmpty) {
      yield Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (s.commandChoice == null) const Text('Choose an extension:'),
            for (final c in candidates)
              if (s.commandChoice == c)
                Text(
                  '/${c.copy.command} · ${c.copy.name} · ${c.post ? 'Posts as you' : 'Private result'}\n${c.copy.publisher}',
                )
              else
                TextButton(
                  key: ValueKey((c, epoch)),
                  onPressed: () {
                    store.dispatch(
                      ChooseCommand((
                        recipient: c,
                        text: s.conv(chat).draft,
                        epoch: epoch,
                      )),
                    );
                    focusNode.requestFocus();
                  },
                  child: Text(
                    '${c.copy.name} · ${c.post ? 'Posts as you' : 'Private result'}\n${c.copy.publisher}',
                  ),
                ),
          ],
        ),
      );
    }
    final card = s.privateCard;
    if (card == null || card.question.recipient.chat != chat) return;
    final copy = card.question.recipient.copy;
    final post = card.posting;
    final phase = store.runFor(copy)?.phase;
    final waiting = phase == ExtensionPhaseDto.waitingOpen
        ? null
        : phase?.waitingReason;
    yield Card(
      key: ValueKey((card.question, epoch)),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              '${post ? (card.answer == null ? 'Posting as you' : 'Not sent') : 'Private result'} · ${copy.name}\n${copy.publisher}',
            ),
            if (card.answer case final result?) ...[
              Text(
                isolated(result.title),
                style: const TextStyle(fontWeight: FontWeight.bold),
              ),
              SelectableText(result.lines.map(isolated).join('\n')),
            ] else
              Text(waiting == null ? 'Working…' : 'On · Waiting · $waiting'),
            Wrap(
              children: [
                if (card.answer != null)
                  TextButton(
                    onPressed: !s.canUseCard(card)
                        ? null
                        : () {
                            store.dispatch(
                              CloseCommand(card, epoch, use: true),
                            );
                            focusNode.requestFocus();
                          },
                    child: Text(post ? 'Send this answer' : 'Use as draft'),
                  ),
                TextButton(
                  onPressed: () => store.dispatch(CloseCommand(card, epoch)),
                  child: const Text('Dismiss'),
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
      s.conv(chat).quote == null && s.conv(chat).editing == null
      ? 0
      : max(buttonSize(context, 32), 19 * lineScale(context)) + 5;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final s = store.state;
    final scale = lineScale(context);
    final edit = s.conv(chat).editing;
    final error = edit == null ? s.conv(chat).commandError : null;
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
                    if (edit == null && s.conv(chat).otherDrafts.isNotEmpty)
                      _drafts(context, s, chat),
                    if (s.fileWork(chat) != null)
                      FileWork(store: store, chat: chat),
                    if (s.canTransferIn(chat) && s.attachNotice != null)
                      _notice(context, 'file-offer-notice', s.attachNotice!),
                    if (s.chat(chat)?.needsNewer ?? false)
                      _notice(
                        context,
                        ident('needs-newer', chat),
                        'This ${s.isDirect(chat) ? 'conversation' : 'channel'} '
                        'has items that need a newer Lalia.',
                      ),
                    // An empty field says it itself.
                    if (s.archived(chat) &&
                        s.conv(chat).box.text.isNotEmpty &&
                        !s.hasCommand(chat))
                      _notice(
                        context,
                        ident('archived', chat),
                        'This channel is archived. Your text stays here.',
                      ),
                    // They go with the next message, not with this edit.
                    if (edit == null)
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
                    for (final held in s.held(chat))
                      _Held(
                        key: ValueKey(('held', held.id)),
                        store: store,
                        held: held,
                      ),
                    for (final _ in PendingDrops.inChat(context, store, chat))
                      _preparing(context, s, null, null),
                    for (final MapEntry(:key, value: file) in s.readingFiles(
                      chat,
                    ))
                      _preparing(context, s, splitPath(file.path).$2, key),
                    // The row of the file itself removes it.
                    for (final use in s.exchanges(chat))
                      _preparing(context, s, use.file.name, null),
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
                              style: TextStyle(
                                color: look.problem,
                                fontSize: 13,
                              ),
                            ),
                          ),
                        ),
                    for (final MapEntry(:key, value: file)
                        in s.undecided.entries)
                      if (file.chat == chat) _undecided(context, s, key, file),
                    if (s.conv(chat).sentAs case final sent? when edit == null)
                      _alreadySent(context, s, chat, sent),
                    if (edit?.error case final reason?)
                      // It can hold a message of any length.
                      ConstrainedBox(
                        key: ValueKey(reason),
                        constraints: BoxConstraints(
                          maxHeight: 5 * lineHeight * scale,
                        ),
                        child: SingleChildScrollView(
                          primary: false,
                          child: _notice(
                            context,
                            ident('edit-error', chat),
                            reason,
                          ),
                        ),
                      ),
                    if (above > 0) _above(context, s, chat),
                    if (edit == null) ..._commands(s),
                    if (error != null)
                      Semantics(
                        identifier: ident('command-error', chat),
                        liveRegion: true,
                        container: true,
                        child: Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 16),
                          child: Hint(
                            error,
                            excludeFromSemantics: true,
                            child: Text(
                              error,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                color: look.problem,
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
                          ? _above(context, s, chat, inline: true)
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
                            ? look.problem
                            : look.soft,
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

  Widget _notice(BuildContext context, String identifier, String text) =>
      Semantics(
        identifier: identifier,
        liveRegion: true,
        container: true,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16),
          child: Text(
            text,
            strutStyle: logStrut,
            style: TextStyle(fontSize: 13, color: Look.of(context).amber),
          ),
        ),
      );

  Widget _readOnly(BuildContext context, String reason, double width) {
    final look = Look.of(context);
    const full = 'Read-only', short = 'Paused';
    final style = TextStyle(color: look.amber, fontSize: 12, height: 1.25);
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
            Glyph(Icons.info_outline, size: 16, color: look.amber),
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
                style: TextStyle(color: Look.of(context).problem, fontSize: 13),
              ),
            ),
          ),
          Semantics(
            identifier: ident('next-draft', id),
            container: true,
            child: s.core.networkId != null && lineScale(context) > 1.5
                ? Hint.button(
                    'Next draft',
                    const Glyph(Icons.swap_horiz, size: 18),
                    () => store.dispatch(NextDraft(id)),
                    constraints: iconButtonSize(context, 40),
                  )
                : TextButton(
                    onPressed: () => store.dispatch(NextDraft(id)),
                    child: const Text('Next draft'),
                  ),
          ),
          Semantics(
            identifier: ident('copy-draft', id),
            container: true,
            child: Hint.button(
              'Copy next draft',
              const Glyph(Icons.copy, size: 16),
              () => Clipboard.setData(ClipboardData(text: next.text)),
              constraints: iconButtonSize(context, 40),
            ),
          ),
        ],
      ),
    );
  }

  /// What the text in the box is, unless it is a plain message.
  Widget _above(
    BuildContext context,
    UiState s,
    String id, {
    bool inline = false,
  }) {
    final look = Look.of(context);
    final editing = s.conv(id).editing;
    final copy = s.conv(id).composer;
    final row = copy.legacyQuote ? null : s.replyTarget(id, copy.draft.quote);
    final pause = s.replyPause(id, copy);
    final network = s.core.networkId != null;
    final compact = network && lineScale(context) > 1.5;
    final excerpt = row == null ? '' : _excerpt(store, s, row);
    final label = editing != null
        ? 'Editing a message'
        : pause == null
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
      decoration: BoxDecoration(
        color: look.quote,
        border: Border(left: BorderSide(color: look.aqua, width: 2)),
      ),
      child: m.Row(
        children: [
          Expanded(
            child: Semantics(
              identifier: ident(editing == null ? 'quote' : 'editing', id),
              container: true,
              child: Text(
                !compact
                    ? label
                    : editing != null
                    ? 'Editing'
                    : pause?.short ?? '↳ $excerpt',
                semanticsLabel: label,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: compact ? 12 : 13,
                  color: network && pause != null && editing == null
                      ? look.amber
                      : look.soft,
                ),
              ),
            ),
          ),
          Hint.button(
            editing == null ? 'Cancel reply' : 'Cancel editing',
            const Glyph(Icons.close, size: 16),
            editing?.sent != null
                ? null
                : () => store.dispatch(
                    editing == null ? CancelQuote(id) : CancelEdit(id),
                  ),
            constraints: network
                ? BoxConstraints.tight(Size.square(buttonSize(context, 32)))
                : iconButtonSize(context, 32),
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

  // A different builder makes Flutter restore the selection handles after
  // the frame. Moving focus to a new pane can dispose them in that frame.
  static Widget _menu(BuildContext context, EditableTextState editor) {
    if (SystemContextMenu.isSupportedByField(editor)) {
      return SystemContextMenu.editableText(editableTextState: editor);
    }
    final input = editor.context.findAncestorWidgetOfExactType<Composer>()!;
    final paste = ContextMenuButtonItem(
      type: ContextMenuButtonType.paste,
      onPressed: () => input._paste(SelectionChangedCause.toolbar),
    );
    final items = editor.contextMenuButtonItems;
    final at = items.indexWhere((i) => i.type == paste.type);
    return AdaptiveTextSelectionToolbar.buttonItems(
      anchors: editor.contextMenuAnchors,
      // The field offers it for text only. A picture can be pasted too.
      buttonItems: at < 0
          ? [
              ...items,
              if (onDesktop && input.store.state.canCompose(input.chat)) paste,
            ]
          : ([...items]..[at] = paste),
    );
  }

  // An answer can reach the store between the frame and Enter. Count only
  // the lines of this frame, and none for a newly active chat.
  void _submit(UiState shown, String active) => store.dispatch(
    Submit(
      active,
      offer: shown.offerFor(active),
      nowMs: store.wallClock(),
      warned: active == chat ? shown.placeWarnings(chat) : const {},
    ),
  );

  void _insert(String text, {bool separate = false}) {
    if (store.state.activeChat != chat ||
        !store.state.canTypeIn(chat, passOn: false)) {
      return;
    }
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
      showHint: true,
      radius: Lalia.radius,
      onTap: !store.state.canComposeIfVisible(chat)
          ? null
          : () async {
              ComposerBar.activate(store, chat);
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
    final look = Look.of(context);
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
        color: look.soft,
      ),
    );
    void file() {
      ComposerBar.activate(store, chat);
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
        showHint: true,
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
      style: MenuStyle(
        backgroundColor: WidgetStatePropertyAll(look.dialog),
        side: WidgetStatePropertyAll(BorderSide(color: look.dialogLine)),
      ),
      builder: (_, controller, child) => Pressable(
        identifier: id,
        label: 'Attach to $name',
        showHint: true,
        radius: Lalia.radius,
        enabled: enabled,
        onTap: !enabled
            ? null
            : controller.isOpen
            ? controller.close
            : () {
                ComposerBar.activate(store, chat);
                controller.open();
              },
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

  Widget _pollButton(String name, double size) => Pressable(
    identifier: ident('poll', chat),
    label: 'Ask a poll in $name',
    showHint: true,
    radius: Lalia.radius,
    onTap: () {
      ComposerBar.activate(store, chat);
      store.dispatch(OpenPoll(chat));
    },
    child: SizedBox.square(
      dimension: size,
      child: const Center(child: Glyph(Icons.poll_outlined, size: 22)),
    ),
  );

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
          child: Hint.menu(
            label,
            const Glyph(Icons.sentiment_satisfied_alt, size: 22),
            (icon) => PopupMenuButton<String>(
              tooltip: '',
              enabled: enabled,
              padding: EdgeInsets.zero,
              icon: icon,
              constraints: const BoxConstraints(minWidth: 56),
              onOpened: () => ComposerBar.activate(store, chat),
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

  KeyEventResult _onKey(UiState shown, KeyEvent event) {
    if (editsPreedit(controller, event)) {
      return KeyEventResult.skipRemainingHandlers;
    }
    if (!isEnter(controller, event)) return KeyEventResult.ignored;
    final active = store.state.activeChat;
    if (active == null) return KeyEventResult.ignored;
    // The keyboard is with the active item as the model has it now: in
    // a composer that still holds the focus of the frame before, after
    // Alt+Down say, Enter sends the active item's draft, where what was
    // typed since has gone, and nothing of this one's.
    final draft = store.state.conv(active).box;
    if (insideFence(draft.text, draft.extent)) return KeyEventResult.ignored;
    return enterSends(event, () => _submit(shown, active));
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final s = store.state;
    final info = s.chat(chat)!;
    final name = s.labelName(chat, info.name);
    final send = buttonSize(context, 36);
    final canSend = s.canSubmitIfVisible(chat);
    final edit = s.conv(chat).editing;
    final pause = edit == null
        ? s.replyPause(chat, s.conv(chat).composer)
        : null;
    final sendLabel = switch (chat == safeChannel.id && s.core.networkSafeSend
        ? null
        : s.core.networkReadOnly) {
      _ when edit?.sent != null => 'Saving…',
      _ when edit != null && canSend => 'Save',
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
      null when edit == null && s.filesPause(chat) != null =>
        'Send to $name. ${s.filesPause(chat)}',
      null when !canSend && s.overTextLimit(chat) =>
        '${edit == null ? 'Send to $name' : 'Save'}. Shorten the message to $networkTextLimitLabel.',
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
        width >= (single ? 300 : 400) * iconScale(context);
    final showGif =
        !incoming &&
        store.klipy.configured &&
        chat != safeChannel.id &&
        !s.core.textOnly &&
        width >= (single ? 320 : 360) * iconScale(context);
    final showPoll =
        !incoming &&
        s.canAsk(chat) &&
        width >= (single ? 300 : 400) * iconScale(context);
    final number = s.numbers[chat];
    // Compact headers omit shortcut numbers. Keep the name here too unless
    // enlarged text or a reply leaves room for only the shortcut.
    final abbreviated =
        small &&
        (width < 320 || lineScale(context) > 1.5 || inlineQuote != null);
    final destination = abbreviated && number != null ? '$number' : info.name;
    final destinationColor = _destinationColor(context, incoming, info.isDm);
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
        color: incoming ? look.panel : look.activeComposer,
        border: Border.all(color: look.track),
        borderRadius: look.tileCorners,
      ),
      child: m.Row(
        children: [
          if (!single) ...[
            Pressable(
              identifier: ident('destination', chat),
              label: 'Typing in $name. Change conversation',
              showHint: true,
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
                  color: incoming ? look.panelRaised : look.selected,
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
          if (showPoll) _pollButton(name, send),
          if (showEmoji) _emojiButton(name, send),
          if (showEmoji || showGif || showPoll) ...[
            Padding(
              padding: const EdgeInsets.only(left: 4, right: 12),
              child: SizedBox(
                height: send,
                child: const VerticalDivider(width: 1),
              ),
            ),
          ],
          if (info.isDm)
            Padding(
              padding: EdgeInsets.only(right: 5),
              child: Glyph(Icons.lock_outline, size: 14, color: look.soft),
            ),
          Expanded(
            child: _MentionBox(
              key: ValueKey((s.core.identity, chat)),
              composer: this,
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
                return _onKey(s, event);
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
                      cursorColor: incoming ? look.dim : null,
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
                        color: look.text,
                      ),
                      decoration: InputDecoration(
                        isCollapsed: true,
                        border: InputBorder.none,
                        // Clear of the caret, which otherwise strikes through
                        // the placeholder's first letter.
                        hint: Padding(
                          padding: const EdgeInsets.only(left: 5),
                          child: Text(
                            edit != null
                                ? s.needsText(chat, edit.msg)
                                      ? 'Write something, or delete the message'
                                      : 'Its files stay without words'
                                : stopped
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
                                  color: look.soft,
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
            key: s.candidates(chat).isEmpty
                ? null
                : ValueKey((s.commandEpoch, s.commandChoice?.grant)),
            identifier: ident('send', chat),
            container: true,
            child: OffButton(
              off: !canSend,
              label: sendLabel,
              child: Hint.button(
                sendLabel,
                Glyph(
                  edit != null
                      ? Icons.check
                      : incoming || s.hasCommand(chat)
                      ? Icons.terminal
                      : Icons.send_outlined,
                  size: 19,
                ),
                canSend
                    ? () {
                        ComposerBar.activate(store, chat);
                        if (store.state.activeChat == chat) {
                          _submit(s, chat);
                        }
                      }
                    : null,
                filled: true,
                padding: EdgeInsets.zero,
                constraints: BoxConstraints.tight(Size.square(send)),
                style: IconButton.styleFrom(
                  backgroundColor: look.aqua,
                  foregroundColor: look.badgeText,
                  shape: RoundedRectangleBorder(
                    borderRadius: BorderRadius.circular(Lalia.radius),
                  ),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

String _reading(String name, int? percent) =>
    'Reading ${isolated(name)}${percent == null ? '' : ', $percent %'}';

// The name can fill its whole line. The warning must wrap, never disappear
// into the ellipsis.
Widget _withWarning(Text progress, bool? warn) => warn != true
    ? progress
    : Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          progress,
          Text(placeWarning, strutStyle: logStrut, style: progress.style),
        ],
      );

/// A message that has not gone, because its files are not ready. Most are at
/// once, so this comes on the screen gently.
class _Held extends StatelessWidget {
  const _Held({super.key, required this.store, required this.held});
  final Store store;
  final NotGone held;

  @override
  Widget build(BuildContext context) {
    final files = held.files.join(', ');
    final waits = switch (held.reading) {
      final file? => _reading(file.name, file.percent),
      null => 'Waiting for the disk with $files',
    };
    final words = held.words.trim().split('\n').first;
    final still = MediaQuery.disableAnimationsOf(context);
    return TweenAnimationBuilder<double>(
      tween: Tween(begin: 0, end: 1),
      duration: Duration(milliseconds: still ? 0 : 400),
      curve: const Interval(0.5, 1),
      builder: (context, shown, child) => IgnorePointer(
        ignoring: shown < 1,
        child: ClipRect(
          child: Align(
            alignment: Alignment.topLeft,
            heightFactor: shown,
            child: child,
          ),
        ),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16),
        child: m.Row(
          children: [
            Flexible(
              child: _withWarning(
                Text(
                  words.isEmpty ? waits : '$waits: $words',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  strutStyle: logStrut,
                  style: TextStyle(fontSize: 13, color: Look.of(context).soft),
                ),
                held.reading?.mayHavePlace,
              ),
            ),
            TextButton(
              onPressed: store.state.coreStopped == null
                  ? () => store.dispatch(TakeBack(held.id))
                  : null,
              child: Text(
                'Take back',
                semanticsLabel: 'Take back ${words.isEmpty ? files : words}',
              ),
            ),
          ],
        ),
      ),
    );
  }
}
