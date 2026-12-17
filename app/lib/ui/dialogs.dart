import 'package:flutter/material.dart' hide Row, Dialog;
import 'package:flutter/material.dart' as m show Row;
import 'package:flutter/services.dart';

import '../core/protocol.dart' show PeerRoute, VoiceLink;
import 'account_screen.dart';
import 'calendar_screen.dart';
import 'catalog_screen.dart';
import 'courier_screen.dart';
import 'file_view.dart';
import 'folder_screen.dart';
import 'host_view.dart';
import 'ident.dart';
import 'library_screen.dart';
import 'licenses.dart';
import 'members.dart';
import 'model.dart';
import 'notes_sync.dart' show NotesSync;
import 'pane.dart'
    show DragLabel, Glyph, buttonSize, iconScale, lineHeight, lineScale;
import 'replacement.dart';
import 'sidebar.dart' show Dot, Marker, OffButton, Pressable, markerLabel, two;
import 'store.dart';
import 'theme.dart';

/// Draws the model's current dialog over the window.  Dialogs are state,
/// not routes: opening and closing them goes through [step] like
/// everything else, so they block sending and reading as the model says.
class DialogLayer extends StatelessWidget {
  const DialogLayer({
    super.key,
    required this.store,
    this.onOpenSetup,
    this.onReconnectVoice,
  });

  final Store store;
  final VoidCallback? onOpenSetup;
  final VoidCallback? onReconnectVoice;

  @override
  Widget build(BuildContext context) {
    final dialog = store.state.dialog!;
    final (String title, double width, Widget body) = switch (dialog) {
      OverviewDialog() => ('Overview', 780.0, _Overview(store: store)),
      DraftsDialog() => (
        store.state.core.networkId == null ? 'Note drafts' : 'Local drafts',
        560.0,
        _DraftReview(store: store),
      ),
      NetworkSetupDialog(:final alerts) => (
        alerts ? 'Replacement alerts' : 'Devices & recovery',
        560.0,
        SingleChildScrollView(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: Lalia.gap,
            children: [
              if (alerts || onOpenSetup != null)
                Focus(
                  autofocus: true,
                  child: Text(
                    alerts
                        ? replacementWarning(
                                store.state.core.networkReplacement,
                                review: true,
                              ) ??
                              'No replacement alert in the latest update.'
                        : 'Open setup to pair a device, invite a member, change connection '
                              'settings or manage recovery. Chat will close after saving your drafts.',
                  ),
                ),
              if (onOpenSetup != null && store.state.core.networkId != null)
                FilledButton(
                  onPressed: onOpenSetup,
                  child: Text(
                    alerts
                        ? 'Close chat and open alerts in setup'
                        : 'Close chat and open setup',
                  ),
                ),
              if (store.state.core.networkReadOnly case final reason?
                  when !alerts)
                Text('Voice is off. $reason')
              else if (!alerts && store.state.core.textOnly)
                const Text('Voice is off in text-only mode.')
              else if (store.state.voiceLink case final link? when !alerts) ...[
                Text(switch (link) {
                  VoiceLink.connecting => 'Connecting voice…',
                  VoiceLink.connected => 'Voice connected on this device.',
                  VoiceLink.unavailable =>
                    'Voice is unavailable on this device.',
                }),
                if (link == VoiceLink.unavailable &&
                    onReconnectVoice != null) ...[
                  const Text(
                    'Reconnecting saves your drafts and reopens chat. '
                    'You’ll need to rejoin the call and unmute yourself.',
                  ),
                  OutlinedButton(
                    onPressed: onReconnectVoice,
                    child: const Text('Reconnect voice'),
                  ),
                ],
              ],
              if (!alerts) _DeviceLinks(state: store.state),
            ],
          ),
        ),
      ),
      StatusDialog(:final message, :final commandHelp) => (
        'Status',
        560.0,
        // Page Up and Page Down should scroll the message itself.
        SingleChildScrollView(
          child: Focus(
            autofocus: true,
            child: Text(message, style: commandHelp ? Lalia.code : null),
          ),
        ),
      ),
      CourierDialog() => (
        dialog.destination == null && store.state.core.sharingBytes != null
            ? 'History sharing and offline delivery'
            : 'Offline delivery',
        530.0,
        CourierScreen(store: store, dialog: dialog),
      ),
      MembersDialog() => (
        'Members',
        500.0,
        MemberList(
          state: store.state,
          directory: dialog,
          dispatch: store.dispatch,
        ),
      ),
      NewChannelDialog() => (
        'Create channel',
        420.0,
        _CreationForm(store: store, note: false),
      ),
      NewNoteDialog() => (
        'New note',
        420.0,
        _CreationForm(store: store, note: true),
      ),
      PickerDialog(:final beside) => (
        beside
            ? 'Open beside ${store.state.name(store.state.activeChat!)}'
            : 'Find a conversation',
        480.0,
        _Picker(store: store),
      ),
      AccountDialog() => ('Account', 480.0, AccountScreen(store: store)),
      CalendarDialog(:final chat) => (
        'Calendar · ${store.state.chat(chat)?.name ?? chat}',
        620.0,
        CalendarScreen(key: ObjectKey(dialog), store: store, view: dialog),
      ),
      LinkDialog(:final url) => ('Couldn’t open link', 480.0, _Link(url: url)),
      FilesDialog(:final chat) => (
        'Files shared in ${store.state.chat(chat)?.name ?? chat}',
        560.0,
        FileList(store: store, chat: chat),
      ),
      FolderDialog d => (
        folderTitle(d.panel),
        620.0,
        FolderScreen(store: store, dialog: d),
      ),
      CatalogDialog d => (
        'Catalog in ${store.state.chat(d.chat)?.name ?? d.chat}',
        560.0,
        CatalogScreen(store: store, dialog: d),
      ),
      FileDemoDialog(:final filename, :final op) => (
        switch (op) {
          'offer' => 'Nothing to attach',
          'export' => 'Nothing to save',
          'verify' => 'Nothing to check',
          _ => 'Nothing to open',
        },
        480.0,
        FileDemo(filename: filename, op: op),
      ),
      WatchHostDialog() => ('Watch together', 480.0, HostConfirm(store: store)),
      LibraryDialog() => (
        dialog.review == null ? 'Private folders' : 'Review share',
        640.0,
        LibraryScreen(store: store, dialog: dialog),
      ),
      LibraryUnavailableDialog(:final reason) => (
        'Folder closed',
        480.0,
        SingleChildScrollView(
          child: Semantics(liveRegion: true, child: Text(reason)),
        ),
      ),
      FileOfferDialog(:final chat, :final selection) => (
        'Share ${(selection?.length ?? 1) > 1 ? 'files' : 'a file'} in '
            '${store.state.chat(chat)?.name ?? chat}',
        480.0,
        FileOffer(store: store),
      ),
      FileExportDialog(:final file, :final open) => (
        'Save a copy of ${store.state.file(file)?.filename ?? 'the file'}'
            '${open ? ' to open' : ''}',
        480.0,
        FileExport(store: store),
      ),
    };
    return Positioned.fill(
      child: Stack(
        children: [
          // A modal barrier also hides what it covers from assistive
          // technology, which in a browser means from the page itself.
          Positioned.fill(
            child: ModalBarrier(
              color: Lalia.scrim,
              semanticsLabel: 'Close',
              onDismiss: () => store.dispatch(const Escape()),
            ),
          ),
          Center(
            // Its own focus scope, so that the keyboard is in the dialog
            // from the moment it opens.
            child: FocusScope(
              autofocus: true,
              child: Semantics(
                identifier: 'dialog',
                container: true,
                scopesRoute: true,
                explicitChildNodes: true,
                label: title,
                child: Container(
                  width: width,
                  margin: const EdgeInsets.all(16),
                  padding: const EdgeInsets.all(18),
                  decoration: BoxDecoration(
                    color: Lalia.dialog,
                    border: Border.all(color: Lalia.dialogLine),
                    borderRadius: BorderRadius.circular(13),
                  ),
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      m.Row(
                        children: [
                          // On one line, smaller where it is too long
                          // for that at the person's text size.
                          Expanded(
                            child: FittedBox(
                              fit: BoxFit.scaleDown,
                              alignment: Alignment.centerLeft,
                              child: Text(
                                title,
                                style: const TextStyle(
                                  fontSize: 17,
                                  fontWeight: FontWeight.w600,
                                  color: Lalia.chrome,
                                ),
                              ),
                            ),
                          ),
                          IconButton(
                            tooltip: 'Close',
                            constraints: BoxConstraints.tight(
                              Size.square(buttonSize(context, 40)),
                            ),
                            onPressed: () => store.dispatch(const Escape()),
                            icon: const Glyph(Icons.close, size: 18),
                          ),
                        ],
                      ),
                      const SizedBox(height: 8),
                      Flexible(child: body),
                    ],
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

class _CreationForm extends StatelessWidget {
  const _CreationForm({required this.store, required this.note});
  final Store store;
  final bool note;

  @override
  Widget build(BuildContext context) {
    final state = store.state;
    final creation = state.creation;
    final pending = note ? state.creatingNote : creation.sent != null;
    final allowed = note ? state.canCreateNote : state.canCreateChannel;
    final error =
        state.coreStopped ??
        state.core.networkReadOnly ??
        (!allowed
            ? (note
                  ? 'Note creation is unavailable.'
                  : 'Channel creation is unavailable.')
            : note
            ? state.noteTitleError
            : creation.error);
    void create() =>
        store.dispatch(note ? const CreateNote() : const CreateChannel());
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 14,
        children: [
          Text(
            note
                ? 'Everyone in General can read and edit this note. Change the first heading to rename it.'
                : 'Everyone in this network can read and post here. The channel stays in Lalia.',
          ),
          Semantics(
            identifier: note ? 'note-title' : 'channel-name',
            child: TextFormField(
              initialValue: note ? state.noteTitle : creation.name,
              autofocus: true,
              readOnly: pending,
              decoration: InputDecoration(
                labelText: note ? 'Note title' : 'Channel name',
                prefixText: note ? null : '#',
              ),
              onChanged: (name) => store.dispatch(
                note ? NoteTitleChanged(name) : ChannelNameChanged(name),
              ),
              onEditingComplete: create,
            ),
          ),
          if (error != null)
            Semantics(liveRegion: true, child: Text(error))
          else if (!note && !pending && state.channelNameTaken)
            Semantics(
              liveRegion: true,
              child: const Text(
                'A channel already has this name. Lalia uses short codes to tell them apart.',
              ),
            ),
          FilledButton(
            onPressed: !pending && allowed ? create : null,
            child: Text(
              pending
                  ? 'Creating…'
                  : note
                  ? 'Create in General'
                  : 'Create',
            ),
          ),
        ],
      ),
    );
  }
}

/// Device routes are neither an account roster nor a list of who's online.
/// Preserve the expanded endpoint across snapshots, never across devices.
class _DeviceLinks extends StatelessWidget {
  const _DeviceLinks({required this.state});

  final UiState state;

  @override
  Widget build(BuildContext context) {
    final core = state.core;
    final own = core.networkNames[core.localEndpoint]?.account;
    final links = core.routes.entries.where((e) => e.key != core.localEndpoint);
    final online = state.online
        ? links.where((e) => e.value.status == 'online').length
        : 0;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Lalia.gap,
      children: [
        const Divider(),
        Focus(
          autofocus: true,
          child: Semantics(
            header: true,
            child: Text(
              'Device connections · $online of ${links.length}',
              style: const TextStyle(fontWeight: FontWeight.bold),
            ),
          ),
        ),
        Text(
          links.isEmpty
              ? 'No peer devices to connect to here.'
              : 'These are links from this device. Messages can also arrive through other members.',
          style: const TextStyle(color: Lalia.textDim),
        ),
        for (final MapEntry(key: endpoint, value: route) in links)
          _link(
            endpoint,
            route,
            own != null && core.networkNames[endpoint]?.account == own,
          ),
      ],
    );
  }

  Widget _link(String endpoint, PeerRoute route, bool own) {
    final connected = state.online && route.status == 'online';
    final path = !connected
        ? 'No link'
        : switch (route.path) {
            'direct' => 'Direct',
            'relay' => 'Relayed',
            _ => 'Connected',
          };
    final title = own ? 'Your other device' : state.memberName(endpoint);
    final code = endpoint.substring(0, 8);
    final details = [
      path,
      if (title != code) code,
      if (route.safeMode != null) 'Safe mode',
    ];
    return ExpansionTile(
      key: ValueKey(endpoint),
      tilePadding: EdgeInsets.zero,
      expandedCrossAxisAlignment: CrossAxisAlignment.stretch,
      title: Text(title),
      subtitle: Text(
        details.join(' · '),
        style: TextStyle(color: connected ? Lalia.accent : Lalia.textDim),
      ),
      children: [
        const Text('Endpoint', style: TextStyle(color: Lalia.textDim)),
        SelectableText(
          endpoint,
          textDirection: TextDirection.ltr,
          style: Lalia.mono,
        ),
      ],
    );
  }
}

class _DraftReview extends StatefulWidget {
  const _DraftReview({required this.store});
  final Store store;

  @override
  State<_DraftReview> createState() => _DraftReviewState();
}

class _DraftReviewState extends State<_DraftReview> {
  NotesSync? _discarding;

  @override
  Widget build(BuildContext context) {
    final store = widget.store;
    final notes = store.unavailableDrafts;
    final network = store.state.core.networkId != null;
    final chatStyle = Lalia.chat(store.state.channelPrefs.variableWidth);
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (store.draftsUnchecked)
            const Text(
              'The core stopped before identifying this history. Reopen it to check for saved drafts.',
            ),
          if (store.state.noteProfileChanged)
            const Text(
              'The profile changed. These drafts stay with the original profile. Reopen the window to load the new notes.',
            ),
          if (store.draftError case final error?) Text(error),
          if (store.exitBlocked && store.draftError != null)
            const Text(
              'Close the window again to exit without saving new typing.',
            ),
          if (store.canRetryDrafts)
            TextButton(
              onPressed: store.retryDrafts,
              child: const Text('Retry saving drafts'),
            ),
          if (store.canSetAside) ...[
            const Text(
              'Keep the original file in a private recovery folder and start a new checkpoint. Unreadable drafts cannot be restored automatically.',
            ),
            TextButton(
              onPressed: store.setDraftsAside,
              child: const Text('Set aside file and start fresh'),
            ),
          ],
          if (store.draftBackup case final path?)
            SelectableText('Original file kept at $path'),
          if (network) ...[
            for (final post in store.state.pending.values) ...[
              const Divider(),
              Text('${post.chat} · Pending · May already be posted'),
              SelectableText(post.draft, style: chatStyle),
            ],
            for (final MapEntry(key: chat, value: c)
                in store.state.convs.entries)
              for (final copy in [c.composer, ...c.copies])
                if (copy.draft.text.isNotEmpty) ...[
                  const Divider(),
                  Text(
                    copy.postId == null
                        ? '$chat · Unsent'
                        : '$chat · Not confirmed · May already be posted',
                  ),
                  SelectableText(copy.draft.text, style: chatStyle),
                ],
          ],
          if (!network &&
              notes.isEmpty &&
              store.draftError == null &&
              !store.draftsUnchecked)
            const Text('No drafts are waiting for unavailable notes.'),
          for (final note in notes) ...[
            const Divider(),
            Text('${note.chat} · ${note.id} · Note unavailable'),
            if (note.sharingNotice case final notice?) Text(notice),
            if (note.canType)
              TextButton(
                onPressed: () => store.dispatch(OpenNote(note.chat, note.id)),
                child: const Text('Edit local draft'),
              ),
            for (final text in {
              if (note.sent != null || note.unsentDraft) note.text,
              ...note.kept,
            })
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 8),
                child: SelectableText(text, style: Lalia.document),
              ),
            if (network)
              const Text(
                'Read only. Check the shared note before reusing this text.',
              )
            else if (note.sent != null)
              const Text('The submitted edit may already be shared.'),
            if (store.draftError == null)
              if (_discarding != note)
                TextButton(
                  onPressed: () => setState(() => _discarding = note),
                  child: const Text('Discard local drafts'),
                )
              else ...[
                const Text(
                  'Discard all local copies for this note? This cannot be undone '
                  'and does not retract an edit already sent.',
                ),
                Wrap(
                  children: [
                    TextButton(
                      onPressed: () => setState(() => _discarding = null),
                      child: const Text('Keep drafts'),
                    ),
                    TextButton(
                      onPressed: () => store.discardUnavailable(note),
                      child: const Text('Confirm discard'),
                    ),
                  ],
                ),
              ],
          ],
        ],
      ),
    );
  }
}

/// Every space as a row of its columns, a stack as one column with its
/// items in order (N02, N03).
class _Overview extends StatelessWidget {
  const _Overview({required this.store});

  final Store store;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          for (var i = 0; i < s.spaces.length; i++)
            // A column dragged by its header lands in the row it is
            // dropped on.
            DragTarget<String>(
              onWillAcceptWithDetails: (d) => s.moveTargets(d.data).contains(i),
              onAcceptWithDetails: (d) => store.dispatch(DragColumn(d.data, i)),
              builder: (context, candidates, _) =>
                  _space(context, s, i, candidates.isNotEmpty),
            ),
          const LicensesButton(),
        ],
      ),
    );
  }

  Widget _space(BuildContext context, UiState s, int i, bool target) {
    final scale = lineScale(context);
    final sp = s.spaces[i];
    final activity = i != s.space && s.unreadIn(i) > 0;
    return Semantics(
      identifier: ident('space', '${i + 1}'),
      container: true,
      explicitChildNodes: true,
      label: [
        s.spaceLabel(i),
        if (i == s.space) 'on screen',
        if (activity) 'activity',
      ].join(', '),
      child: Container(
        margin: const EdgeInsets.only(bottom: 8),
        padding: const EdgeInsets.fromLTRB(8, 2, 8, 6),
        decoration: BoxDecoration(
          color: target ? Lalia.selected : null,
          border: Border.all(
            color: i == s.space ? Lalia.aqua : Lalia.dialogLine,
          ),
          borderRadius: BorderRadius.circular(9),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            SizedBox(
              height: 34 * scale,
              child: m.Row(
                children: [
                  if (activity) ...[
                    const Dot(Lalia.amber),
                    const SizedBox(width: 8),
                  ],
                  Expanded(
                    // The space that waits for a column has no name yet.
                    child: sp.columns.isEmpty
                        ? const Text(
                            'New space',
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(fontSize: 13, color: Lalia.dim),
                          )
                        : _SpaceName(store: store, space: i),
                  ),
                ],
              ),
            ),
            if (sp.columns.isNotEmpty)
              SingleChildScrollView(
                scrollDirection: Axis.horizontal,
                child: m.Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    for (final c in sp.columns) _column(context, s, c),
                  ],
                ),
              ),
          ],
        ),
      ),
    );
  }

  Widget _column(BuildContext context, UiState s, Col column) {
    final scale = lineScale(context);
    final top = column.items.first.chat;
    final names = [for (final item in column.items) s.name(item.chat)];
    final targets = s.moveTargets(top);
    final grip = Padding(
      padding: const EdgeInsets.symmetric(horizontal: 4),
      child: m.Row(
        children: [
          const Glyph(Icons.drag_indicator, size: 16, color: Lalia.dim),
          const SizedBox(width: 4),
          Expanded(
            child: Text(
              column.items.length == 1
                  ? 'Column'
                  : 'Stack of ${column.items.length}',
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(fontSize: 12, color: Lalia.dim),
            ),
          ),
        ],
      ),
    );
    return Container(
      width: 184 * scale,
      margin: const EdgeInsets.only(right: 8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          m.Row(
            children: [
              Expanded(
                child: Semantics(
                  identifier: ident('overview-column', top),
                  container: true,
                  label: 'Column ${names.join(', ')}',
                  excludeSemantics: true,
                  child: Tooltip(
                    message: 'Drag to another space',
                    child: Draggable<String>(
                      data: top,
                      feedback: DragLabel(names.join(', ')),
                      child: MouseRegion(
                        cursor: SystemMouseCursors.grab,
                        child: SizedBox(height: 30 * scale, child: grip),
                      ),
                    ),
                  ),
                ),
              ),
              // The same move for the keyboard and assistive technology.
              Semantics(
                identifier: ident('move', top),
                container: true,
                child: OffButton(
                  off: targets.isEmpty,
                  label: 'Move to space',
                  child: PopupMenuButton<int>(
                    tooltip: 'Move to space',
                    enabled: targets.isNotEmpty,
                    padding: EdgeInsets.zero,
                    style: IconButton.styleFrom(
                      minimumSize: Size.square(40 * iconScale(context)),
                    ),
                    constraints: const BoxConstraints(minWidth: 120),
                    icon: const Glyph(
                      Icons.swap_vert,
                      size: 16,
                      color: Lalia.soft,
                    ),
                    onSelected: (to) => store.dispatch(DragColumn(top, to)),
                    itemBuilder: (context) => [
                      for (final to in targets)
                        PopupMenuItem<int>(
                          value: to,
                          child: Text(s.spaceLabel(to)),
                        ),
                    ],
                  ),
                ),
              ),
            ],
          ),
          for (final item in column.items)
            Padding(
              padding: const EdgeInsets.only(bottom: 6),
              child: _card(s, item.chat),
            ),
        ],
      ),
    );
  }

  Widget _card(UiState s, String id) {
    final chat = s.chat(id);
    final name = s.name(id) ?? id;
    final active = id == s.activeChat;
    // Whether a draft exists is shown; what it says is not.  A note
    // says how its text stands.
    final draft =
        s.notes[id]?.label ??
        (s.conv(id).draft.isEmpty ? 'No draft' : 'Unsent draft');
    final kind = chat == null
        ? 'Shared note'
        : chat.isDm
        ? 'Private message'
        : 'Channel';
    return Pressable(
      identifier: ident('overview', id),
      selected: active,
      label: '${s.labelName(id, name)}, $draft${markerLabel(s, id)}',
      onTap: () => store.dispatch(OverviewChoose(id)),
      radius: 9,
      child: Container(
        padding: const EdgeInsets.all(10),
        decoration: BoxDecoration(
          border: Border.all(color: active ? Lalia.aqua : Lalia.dialogLine),
          borderRadius: BorderRadius.circular(9),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            m.Row(
              children: [
                Text(
                  '${two(s.numbers[id])}  ',
                  style: Lalia.tabular.copyWith(color: Lalia.dim),
                ),
                Expanded(
                  child: Text(
                    name,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(fontSize: 16, color: Lalia.chrome),
                  ),
                ),
                Marker(state: s, chat: id),
              ],
            ),
            const SizedBox(height: 4),
            Text(kind, style: const TextStyle(fontSize: 13, color: Lalia.soft)),
            const SizedBox(height: 8),
            Text(
              draft,
              style: const TextStyle(fontSize: 13, color: Lalia.soft),
            ),
          ],
        ),
      ),
    );
  }
}

/// A space's label in Overview, which is also where it is named (N03).
/// Each change goes to the model as it is typed; the field keeps the
/// text as typed, which the model trims.
class _SpaceName extends StatefulWidget {
  const _SpaceName({required this.store, required this.space});

  final Store store;
  final int space;

  @override
  State<_SpaceName> createState() => _SpaceNameState();
}

class _SpaceNameState extends State<_SpaceName> {
  late final TextEditingController _text = TextEditingController(text: _name);

  String get _name => widget.store.state.spaces[widget.space].name ?? '';

  @override
  void didUpdateWidget(_SpaceName old) {
    super.didUpdateWidget(old);
    // The row may now stand for another space.
    if (_text.text.trim() != _name) _text.text = _name;
  }

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final title = widget.store.state.spaceLabel(widget.space);
    return Semantics(
      identifier: ident('space-name', '${widget.space + 1}'),
      container: true,
      label: 'Space name',
      child: TextField(
        controller: _text,
        style: const TextStyle(fontSize: 14, color: Lalia.chrome),
        decoration: InputDecoration(
          isDense: true,
          border: InputBorder.none,
          hintText: '$title · Name it',
          hintStyle: const TextStyle(color: Lalia.dim),
        ),
        onChanged: (name) =>
            widget.store.dispatch(RenameSpace(widget.space, name)),
      ),
    );
  }
}

class _Picker extends StatelessWidget {
  const _Picker({required this.store});

  final Store store;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final matches = s.pickerMatches;
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Semantics(
          identifier: 'picker-query',
          container: true,
          child: TextField(
            autofocus: true,
            decoration: const InputDecoration(
              hintText: 'Channel or contact',
              isDense: true,
            ),
            onChanged: (q) => store.dispatch(PickerQuery(q)),
            // Enter chooses; with nothing to choose the field keeps the
            // keyboard, which the default handling would take away.
            onEditingComplete: () => store.dispatch(const PickerChoose()),
          ),
        ),
        const SizedBox(height: 8),
        if (s.dialog case PickerDialog(query: final q)
            when q.isNotEmpty &&
                matches.isNotEmpty &&
                s.pickerTarget(matches) == null)
          const Text('Choose a conversation or enter its number or ID.'),
        if (matches.isEmpty)
          const Padding(
            padding: EdgeInsets.all(12),
            child: Text(
              'No matching conversations.',
              style: TextStyle(color: Lalia.soft),
            ),
          )
        else
          Flexible(
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxHeight: 320),
              child: ListView(
                shrinkWrap: true,
                children: [
                  if (store.channelError case final error?)
                    Semantics(
                      liveRegion: true,
                      child: Text(
                        error,
                        style: const TextStyle(color: Lalia.warning),
                      ),
                    ),
                  for (final c in matches) _match(s, c.id, c.name),
                ],
              ),
            ),
          ),
      ],
    );
  }

  Widget _match(UiState s, String id, String name) => m.Row(
    key: ValueKey((s.channelScope, id)),
    children: [
      Expanded(
        child: Pressable(
          identifier: ident('picker', id),
          label: '${s.labelName(id, name)}${markerLabel(s, id)}',
          radius: Lalia.radius,
          onTap: () => store.dispatch(
            PickerChoose(
              chat: id,
              beside: HardwareKeyboard.instance.isShiftPressed,
            ),
          ),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 14),
            child: m.Row(
              children: [
                Text(
                  two(s.numbers[id]),
                  style: Lalia.tabular.copyWith(color: Lalia.dim),
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: Wrap(
                    alignment: WrapAlignment.spaceBetween,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      Text(
                        name,
                        style: TextStyle(
                          color: s.dimmed(id) ? Lalia.textFaint : Lalia.text,
                        ),
                      ),
                      Marker(state: s, chat: id),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
      if (s.canCustomizeChannel(id)) _options(s, id, name),
    ],
  );

  // A separate focus target: changing a channel never opens or reads it.
  Widget _options(UiState s, String id, String name) => Semantics(
    identifier: ident('channel-options', id),
    container: true,
    child: PopupMenuButton<ToggleChannelOption>(
      tooltip: 'Channel options for ${s.labelName(id, name)}',
      onSelected: store.dispatch,
      itemBuilder: (_) => [
        PopupMenuItem(
          value: ToggleChannelOption(
            s.channelScope,
            id,
            ChannelOption.mute,
            target: !s.muted(id),
          ),
          child: Text(
            s.muted(id) ? 'Unmute notifications' : 'Mute notifications',
          ),
        ),
        PopupMenuItem(
          value: ToggleChannelOption(
            s.channelScope,
            id,
            ChannelOption.dim,
            target: !s.dimmed(id),
          ),
          child: Text(
            s.dimmed(id) ? 'Restore brightness in sidebar' : 'Dim in sidebar',
          ),
        ),
      ],
      child: Builder(
        builder: (context) => ConstrainedBox(
          constraints: BoxConstraints(
            minHeight: lineHeight * lineScale(context),
          ),
          child: const SizedBox.square(
            dimension: 48,
            child: Glyph(Icons.more_vert, size: 18, color: Lalia.soft),
          ),
        ),
      ),
    ),
  );
}

class _Link extends StatelessWidget {
  const _Link({required this.url});

  final String url;

  @override
  Widget build(BuildContext context) => Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      const Text(
        'Check your default browser or copy this address.',
        style: TextStyle(fontSize: 13, color: Lalia.soft),
      ),
      const SizedBox(height: 10),
      SelectableText(url, style: Lalia.mono.copyWith(color: Lalia.aqua)),
    ],
  );
}
