import 'dart:math' show max;

import 'package:flutter/material.dart' hide Row, Dialog;
import 'package:flutter/material.dart' as m show Row;
import 'package:flutter/services.dart';

import '../core/core.dart' show FileRoom;
import '../core/protocol.dart' show PeerRoute, VoiceLink, Chat, FolderReshare;
import 'account_screen.dart';
import 'calendar_screen.dart';
import 'catalog_screen.dart';
import 'courier_screen.dart';
import 'desktop_files.dart' show PathChoice;
import 'devices.dart' show DeviceList;
import 'file_limit.dart';
import 'file_view.dart';
import 'folder_screen.dart';
import 'general_watch.dart' show deviceLabels;
import 'host_view.dart';
import 'ident.dart';
import 'key_fence.dart' show enterSends, isEnter;
import 'library_screen.dart';
import 'licenses.dart';
import 'members.dart';
import 'message_picture.dart' show PictureView;
import 'model.dart';
import 'notes_sync.dart' show NotesSync;
import 'pane.dart' show DragLabel, Glyph, buttonSize, lineHeight, lineScale;
import 'replacement.dart';
import 'sidebar.dart'
    show
        Dot,
        Marker,
        Pressable,
        alertLevelNames,
        alertOptions,
        markerLabel,
        two;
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
      SettingsDialog() => ('Settings', 480.0, _Settings(store: store)),
      OverviewDialog() => ('Overview', 900.0, _Overview(store: store)),
      DraftsDialog() => (
        store.state.core.networkId == null ? 'Note drafts' : 'Local drafts',
        560.0,
        _DraftReview(store: store),
      ),
      NetworkSetupDialog(:final alerts) => (
        alerts ? 'Replacement alerts' : _devices(store.state),
        560.0,
        SingleChildScrollView(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: Lalia.gap,
            children: [
              if (!alerts) const DeviceList(),
              if (alerts)
                Focus(
                  autofocus: true,
                  child: Text(
                    replacementWarning(
                          store.state.core.networkReplacement,
                          review: true,
                        ) ??
                        'No replacement alert in the latest update.',
                  ),
                )
              else if (onOpenSetup != null)
                const Text('Setup saves your drafts and closes chat.'),
              if (onOpenSetup != null && store.state.core.networkId != null)
                OutlinedButton(
                  onPressed: onOpenSetup,
                  child: Text(
                    alerts
                        ? 'Close chat and open alerts in setup'
                        : 'Open account setup',
                  ),
                )
              else if (!alerts && store.state.core.accountSetup)
                OutlinedButton.icon(
                  onPressed: () => store.dispatch(const ManageDevices()),
                  icon: const Glyph(Icons.open_in_new, size: 16),
                  label: const Text('Manage devices'),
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
              if (!alerts)
                _DeviceLinks(
                  state: store.state,
                  expanded: !dialog.fromSettings,
                ),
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
      ChannelDialog d => (
        switch (d.change) {
          ChannelChange.rename => 'Rename channel',
          ChannelChange.archive => 'Archive channel',
          ChannelChange.restore => 'Restore channel',
        },
        420.0,
        _ChannelForm(store: store, dialog: d),
      ),
      PostDialog d => (
        d.delete ? 'Delete message' : 'Edit message',
        480.0,
        _PostForm(store: store, dialog: d),
      ),
      NewNoteDialog() => (
        'New note',
        420.0,
        _CreationForm(store: store, note: true),
      ),
      PickerDialog(:final beside) => (
        beside
            ? 'Open beside ${store.state.name(store.state.activeChat!)}'
            : 'Quick switcher',
        540.0,
        _Picker(
          key: ValueKey(store.state.channelScope),
          store: store,
          dialog: dialog,
        ),
      ),
      AccountDialog() => ('Account', 480.0, AccountScreen(store: store)),
      CalendarDialog(:final chat) => (
        'Calendar · ${store.state.labelName(chat)}',
        520.0,
        CalendarScreen(key: ObjectKey(dialog), store: store, view: dialog),
      ),
      PictureDialog d => (
        'Picture',
        double.infinity,
        PictureView(store: store, dialog: d),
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
      SaveElsewhereDialog(:final use, :final path) => (
        'Save ${use.file.name} in another folder',
        480.0,
        PathAsk(
          store: store,
          kind: 'save-elsewhere',
          choice: PathChoice.folder,
          path: path,
          hint: '/path/to/folder',
          about:
              'Choose where to save this file. Other downloads still go to '
              'the usual folder.',
          shown: 'Save to',
          go: 'Save here',
          onChanged: (path) => store.dispatch(SaveElsewherePath(path)),
          onConfirm: () => store.dispatch(const ConfirmSaveElsewhere()),
        ),
      ),
      FileExportDialog(:final file, :final open) => (
        'Save a copy of ${store.state.file(file)?.filename ?? 'the file'}'
            '${open ? ' to open' : ''}',
        480.0,
        FileExport(store: store),
      ),
    };
    final calendar = dialog is CalendarDialog;
    final browser =
        dialog is FilesDialog ||
        dialog is PictureDialog ||
        dialog is FolderDialog &&
            (dialog.panel == FolderPanel.home ||
                dialog.panel == FolderPanel.browse);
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
          Align(
            alignment: calendar ? Alignment.centerRight : Alignment.center,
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
                  width: browser ? double.infinity : width,
                  height: browser || calendar ? double.infinity : null,
                  margin: EdgeInsets.all(browser || calendar ? 8 : 16),
                  padding: EdgeInsets.all(browser || calendar ? 12 : 18),
                  decoration: BoxDecoration(
                    color: calendar ? Lalia.bg : Lalia.dialog,
                    border: calendar
                        ? const Border(
                            left: BorderSide(color: Lalia.accent, width: 3),
                          )
                        : Border.all(color: Lalia.dialogLine),
                    borderRadius: calendar
                        ? Lalia.tileCorners
                        : BorderRadius.circular(13),
                  ),
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      m.Row(
                        children: [
                          if (dialog.fromSettings)
                            IconButton(
                              tooltip: 'Back to Settings',
                              onPressed: () =>
                                  store.dispatch(const OpenSettings()),
                              icon: const Glyph(Icons.arrow_back, size: 18),
                            ),
                          // On one line, smaller where it is too long
                          // for that at the person's text size.
                          if (body is FolderScreen &&
                              body.dialog.panel == FolderPanel.browse)
                            Expanded(
                              child: Align(
                                alignment: Alignment.centerLeft,
                                child: body.breadcrumbs,
                              ),
                            )
                          else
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
                          if (body is FolderScreen && body.canShare)
                            body.shareButton(context),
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
                      if (browser || calendar)
                        Expanded(child: body)
                      else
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

class _Settings extends StatelessWidget {
  const _Settings({required this.store});

  final Store store;

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    Widget page(
      String id,
      IconData icon,
      String title,
      UiEvent open, {
      String? detail,
    }) => Semantics(
      identifier: id,
      container: true,
      child: ListTile(
        contentPadding: EdgeInsets.zero,
        leading: Glyph(icon, size: 20),
        title: Text(title),
        subtitle: detail == null ? null : Text(detail),
        trailing: const Glyph(Icons.chevron_right, size: 18),
        onTap: () => store.dispatch(open),
      ),
    );
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (s.core.networkId != null)
            page(
              'network-setup',
              Icons.devices_outlined,
              _devices(s),
              const OpenNetworkSetup(),
            ),
          if (s.core.hasStorageSettings && s.coreStopped == null)
            page(
              'courier-settings',
              Icons.storage_outlined,
              'Storage & offline delivery',
              const OpenCouriers(),
            ),
          if (s.canSetDownloads)
            page(
              'downloads',
              Icons.download_outlined,
              'Downloads folder',
              const OpenDownloads(),
              detail: s.core.folders?.destination ?? '~/Downloads/Lalia',
            ),
          if (s.core.folders case final view? when s.canSetDownloads) ...[
            Semantics(
              identifier: 'folder-reshare',
              container: true,
              child: CheckboxListTile(
                contentPadding: EdgeInsets.zero,
                title: const Text('Reshare downloaded files'),
                subtitle: const Text(
                  'Let network members get shared folder files, public channel downloads and Watch Together blocks from this device.',
                ),
                value: view.reshare,
                onChanged: s.folderSeq != null || s.folderBatch != null
                    ? null
                    : (_) => store.dispatch(
                        FolderAct(
                          s.dialog!,
                          view,
                          FolderReshare(!view.reshare),
                        ),
                      ),
              ),
            ),
            if (s.folderError case final error?)
              Text(error, style: const TextStyle(color: Lalia.amber)),
          ],
          if (store.core case final FileRoom core) FileLimitSetting(core: core),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text('Monospace chat'),
            value: !s.channelPrefs.variableWidth,
            onChanged: (mono) => store.dispatch(
              SetChatFont(s.channelScope, variableWidth: !mono),
            ),
          ),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text('Load external previews & GIFs'),
            value: s.channelPrefs.externalMedia,
            onChanged: (enabled) =>
                store.dispatch(SetExternalMedia(s.channelScope, enabled)),
          ),
          if (s.core.alerts != null) ...[
            PopupMenuButton<void>(
              tooltip: '',
              position: PopupMenuPosition.under,
              itemBuilder: (_) => alertOptions(store, null),
              child: ListTile(
                contentPadding: EdgeInsets.zero,
                title: const Text('Channels without their own choice'),
                subtitle: Text(
                  'Notifications: '
                  '${alertLevelNames[s.core.channelAlert] ?? 'loading…'}',
                ),
                trailing: const Glyph(Icons.expand_more, size: 18),
              ),
            ),
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              title: const Text('Message sound'),
              value: s.channelPrefs.messageSound,
              onChanged: (on) =>
                  store.dispatch(SetMessageAlerts(s.channelScope, sound: on)),
            ),
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              title: const Text('Show message text in notifications'),
              subtitle: const Text(
                'Your desktop may keep a history of notifications.',
              ),
              value: s.channelPrefs.messageText,
              onChanged: (on) =>
                  store.dispatch(SetMessageAlerts(s.channelScope, text: on)),
            ),
          ],
          if (s.channelError case final error?)
            Text(error, style: const TextStyle(color: Lalia.amber)),
          const Divider(),
          const LicensesButton(),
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
              child: const Text('A channel already has this name.'),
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
          if (state.canStopChannel)
            TextButton(
              onPressed: () => store.dispatch(const StopChannel()),
              child: const Text('Stop'),
            ),
        ],
      ),
    );
  }
}

class _ChannelForm extends StatelessWidget {
  const _ChannelForm({required this.store, required this.dialog});
  final Store store;
  final ChannelDialog dialog;

  @override
  Widget build(BuildContext context) {
    final d = dialog;
    final pending = d.sent != null;
    final rename = d.change == ChannelChange.rename;
    void save() => store.dispatch(const SaveChannel());
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 14,
        children: [
          if (rename)
            Semantics(
              identifier: 'rename-channel',
              child: TextFormField(
                initialValue: d.text,
                autofocus: true,
                readOnly: pending,
                decoration: InputDecoration(
                  labelText: 'New name for “${d.name}”',
                ),
                onChanged: (name) => store.dispatch(ChannelRenamed(name)),
                onEditingComplete: save,
              ),
            )
          else
            Text(
              d.change == ChannelChange.archive
                  ? '${d.name} moves to the end of the list for everyone. '
                        'Its messages stay. You can restore it.'
                  : 'Everyone can write in ${d.name} again.',
            ),
          if (d.error case final error?)
            Semantics(liveRegion: true, child: Text(error)),
          FilledButton(
            autofocus: !rename,
            onPressed: pending || !store.state.mayDo(d.change, d.chat)
                ? null
                : save,
            child: Text(
              pending
                  ? 'Saving…'
                  : switch (d.change) {
                      ChannelChange.rename => 'Rename',
                      ChannelChange.archive => 'Archive',
                      ChannelChange.restore => 'Restore',
                    },
            ),
          ),
          if (store.state.canStopChannel)
            TextButton(
              onPressed: () => store.dispatch(const StopChannel()),
              child: const Text('Stop'),
            ),
        ],
      ),
    );
  }
}

String _devices(UiState s) =>
    s.core.accountSetup ? 'Devices & recovery' : 'Device connections';

class _PostForm extends StatefulWidget {
  const _PostForm({required this.store, required this.dialog});
  final Store store;
  final PostDialog dialog;

  @override
  State<_PostForm> createState() => _PostFormState();
}

class _PostFormState extends State<_PostForm> {
  late final _text = TextEditingController(text: widget.dialog.text);

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final store = widget.store, d = widget.dialog;
    final pending = d.sent != null;
    final stopped = store.state.coreStopped != null;
    void save() => store.dispatch(const SavePost());
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 14,
        children: [
          if (d.delete) ...[
            Semantics(
              identifier: 'delete-post',
              child: Text(d.text, maxLines: 6, overflow: TextOverflow.ellipsis),
            ),
            const Text('It disappears for everyone in this chat.'),
          ] else
            Semantics(
              identifier: 'edit-post',
              child: Focus(
                canRequestFocus: false,
                skipTraversal: true,
                onKeyEvent: (_, event) => isEnter(_text, event)
                    ? enterSends(event, stopped ? () {} : save)
                    : KeyEventResult.ignored,
                child: TextField(
                  controller: _text,
                  autofocus: true,
                  readOnly: pending,
                  minLines: 1,
                  maxLines: 12,
                  onChanged: (text) => store.dispatch(PostTextChanged(text)),
                ),
              ),
            ),
          if (d.error case final error?)
            Semantics(liveRegion: true, child: Text(error)),
          FilledButton(
            autofocus: d.delete,
            onPressed: pending || stopped ? null : save,
            child: Text(
              pending
                  ? 'Saving…'
                  : d.delete
                  ? 'Delete'
                  : 'Save',
            ),
          ),
          if (d.changed && !pending)
            TextButton(
              onPressed: () => store.dispatch(const DiscardPost()),
              child: const Text('Discard changes'),
            ),
        ],
      ),
    );
  }
}

/// Preserve the expanded endpoint across snapshots, never across devices.
class _DeviceLinks extends StatelessWidget {
  const _DeviceLinks({required this.state, required this.expanded});

  final UiState state;
  final bool expanded;

  @override
  Widget build(BuildContext context) {
    final core = state.core;
    final own = core.networkNames[core.localEndpoint]?.account;
    final links = core.routes.entries.where((e) => e.key != core.localEndpoint);
    final labels = deviceLabels(
      links.map((e) => e.key),
      (id) => own != null && core.networkNames[id]?.account == own
          ? 'Other device'
          : state.memberName(id),
    );
    final online = state.online
        ? links.where((e) => e.value.status == 'online').length
        : 0;
    return ExpansionTile(
      initiallyExpanded: expanded,
      title: Text('Device connections · $online of ${links.length}'),
      tilePadding: EdgeInsets.zero,
      expandedCrossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(
          links.isEmpty
              ? 'No peer devices to connect to here.'
              : 'These are links from this device. Messages can also arrive through other members.',
          style: const TextStyle(color: Lalia.textDim),
        ),
        for (final MapEntry(key: endpoint, value: route) in links)
          _link(endpoint, route, labels[endpoint]!),
      ],
    );
  }

  Widget _link(String endpoint, PeerRoute route, String title) {
    final connected = state.online && route.status == 'online';
    final path = !connected
        ? 'No link'
        : switch (route.path) {
            'direct' => 'Direct',
            'relay' => 'Relayed',
            _ => 'Connected',
          };
    final details = [path, if (route.safeMode != null) 'Safe mode'];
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
  String? _discardRecovery;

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
          if (store.unsavedDrafts case final warning?) Text(warning),
          if (store.exitBlocked &&
              (store.draftError != null || store.unsavedDrafts != null))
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
            if (store.state.core.recoveryMissed)
              const Text(
                'Check the original folder for work that didn’t transfer. Lalia left it untouched.',
              ),
            if (store.state.core.recoveredWork.isNotEmpty)
              const Text(
                'Recovered from your old device. Your messages may already have been sent.',
              ),
            for (final row in store.state.core.recoveredWork) ...[
              const Divider(),
              if (row.note case final title?)
                Text('Note · $title')
              else
                Text('${store.state.labelName(row.chat)} · You'),
              SelectableText(row.text, style: chatStyle),
              if (row.note == null &&
                  (store.state.listed(row.chat) ||
                      store.state.isDirect(row.chat) &&
                          store.state.canMessage(row.chat.substring(1))))
                TextButton(
                  onPressed: () => store.dispatch(CopyRecovered(row)),
                  child: const Text('Copy to draft'),
                ),
            ],
            if (store.state.core.recoveryReview case final review?)
              if (store.state.core.recoveredWork.isEmpty &&
                  store.state.core.recoveryMissed)
                TextButton(
                  onPressed: () => store.dispatch(DiscardRecovered(review)),
                  child: const Text('Dismiss transfer notice'),
                )
              else if (_discardRecovery != review)
                TextButton(
                  onPressed: () => setState(() => _discardRecovery = review),
                  child: const Text('Discard recovered copies…'),
                )
              else ...[
                const Text(
                  'Discard all recovered copies listed above? This cannot be undone. Your drafts, chats and original folder will stay intact.',
                ),
                Wrap(
                  children: [
                    TextButton(
                      onPressed: () => setState(() => _discardRecovery = null),
                      child: const Text('Keep copies'),
                    ),
                    TextButton(
                      onPressed: () => store.dispatch(DiscardRecovered(review)),
                      child: const Text('Confirm discard'),
                    ),
                  ],
                ),
              ],
            for (final post in store.state.pending.values) ...[
              const Divider(),
              Text(
                '${store.state.labelName(post.chat)} · Pending · May already be posted',
              ),
              SelectableText(post.draft, style: chatStyle),
            ],
            for (final MapEntry(key: chat, value: c)
                in store.state.convs.entries)
              for (final copy in [c.composer, ...c.copies])
                if (copy.draft.text.isNotEmpty) ...[
                  const Divider(),
                  Text(
                    copy.postId == null
                        ? '${store.state.labelName(chat)} · Unsent'
                        : '${store.state.labelName(chat)} · Not confirmed · May already be posted',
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
            Text(
              [
                store.state.labelName(note.chat),
                if (note.title.isNotEmpty) note.title,
                'Note unavailable',
              ].join(' · '),
            ),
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
          for (var i = 0; i < (s.spaces.length == 2 ? 1 : s.spaces.length); i++)
            // A column dragged by its header lands in the row it is
            // dropped on.
            DragTarget<String>(
              onWillAcceptWithDetails: (d) => s.moveTargets(d.data).contains(i),
              onAcceptWithDetails: (d) => store.dispatch(DragColumn(d.data, i)),
              builder: (context, candidates, _) =>
                  _space(context, s, i, candidates.isNotEmpty),
            ),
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
          border: s.spaces.length == 2
              ? null
              : Border.all(color: i == s.space ? Lalia.aqua : Lalia.dialogLine),
          borderRadius: BorderRadius.circular(9),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (s.spaces.length > 2 || sp.name != null)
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
              LayoutBuilder(
                builder: (context, box) {
                  final room = box.maxWidth + Lalia.gap;
                  final count = (room / (196 * scale + Lalia.gap))
                      .floor()
                      .clamp(1, sp.columns.length);
                  final width = room / count - Lalia.gap;
                  return Wrap(
                    spacing: Lalia.gap,
                    runSpacing: Lalia.gap,
                    children: [
                      for (final c in sp.columns)
                        DragTarget<String>(
                          onWillAcceptWithDetails: (d) =>
                              s.place(d.data)?.space == i &&
                              !c.items.any((item) => item.chat == d.data),
                          onAcceptWithDetails: (d) => store.dispatch(
                            ReorderColumn(d.data, c.item.chat),
                          ),
                          builder: (context, candidates, _) => SizedBox(
                            width: width,
                            child: _column(
                              context,
                              s,
                              c,
                              candidates.isNotEmpty,
                              compact: width < 196 * scale,
                            ),
                          ),
                        ),
                    ],
                  );
                },
              ),
          ],
        ),
      ),
    );
  }

  Widget _column(
    BuildContext context,
    UiState s,
    Col column,
    bool target, {
    required bool compact,
  }) {
    final top = column.items.first.chat;
    final names = [for (final item in column.items) s.name(item.chat)];
    final targets = s.moveTargets(top);
    final place = s.place(top)!;
    final columns = s.spaces[place.space].columns;
    PopupMenuItem<int> move(String label, int delta) {
      final neighbour = columns[place.column + delta].item.chat;
      return PopupMenuItem<int>(
        onTap: () => store.dispatch(ReorderColumn(top, neighbour)),
        child: Text(label),
      );
    }

    final grip = Padding(
      padding: const EdgeInsets.symmetric(horizontal: 4),
      child: m.Row(
        children: [
          const Glyph(Icons.drag_indicator, size: 16, color: Lalia.dim),
          const SizedBox(width: 4),
          if (column.items.length > 1)
            Expanded(
              child: Text(
                'Stack of ${column.items.length}',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(fontSize: 12, color: Lalia.dim),
              ),
            ),
        ],
      ),
    );
    return Container(
      decoration: BoxDecoration(
        color: target ? Lalia.selected : null,
        borderRadius: Lalia.tileCorners,
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (targets.isNotEmpty)
            Semantics(
              identifier: ident('overview-column', top),
              container: true,
              label: 'Column ${names.join(', ')}',
              child: Draggable<String>(
                data: top,
                feedback: DragLabel(names.join(', ')),
                child: Semantics(
                  identifier: ident('move', top),
                  container: true,
                  child: PopupMenuButton<int>(
                    tooltip: 'Move column',
                    padding: EdgeInsets.zero,
                    constraints: const BoxConstraints(minWidth: 120),
                    onSelected: (to) => store.dispatch(DragColumn(top, to)),
                    itemBuilder: (context) => [
                      if (place.column > 0) move('Move left', -1),
                      if (place.column + 1 < columns.length)
                        move('Move right', 1),
                      for (final to in targets)
                        PopupMenuItem<int>(
                          value: to,
                          child: Text(s.spaceLabel(to)),
                        ),
                    ],
                    child: MouseRegion(
                      cursor: SystemMouseCursors.grab,
                      child: ConstrainedBox(
                        constraints: BoxConstraints(
                          minHeight: max(
                            buttonSize(context, 32),
                            lineHeight * lineScale(context),
                          ),
                        ),
                        child: grip,
                      ),
                    ),
                  ),
                ),
              ),
            ),
          for (final item in column.items)
            Padding(
              padding: const EdgeInsets.only(bottom: 6),
              child: Stack(
                children: [
                  _card(context, s, item.chat, compact: compact),
                  if (s.items.length > 1)
                    Positioned(
                      top: 0,
                      right: 0,
                      child: IconButton(
                        tooltip: 'Close ${s.labelName(item.chat)}',
                        style: IconButton.styleFrom(
                          minimumSize: Size.square(buttonSize(context, 36)),
                        ),
                        icon: const Glyph(
                          Icons.close,
                          size: 16,
                          color: Lalia.soft,
                        ),
                        onPressed: () => store.dispatch(CloseItem(item.chat)),
                      ),
                    ),
                ],
              ),
            ),
        ],
      ),
    );
  }

  Widget _card(
    BuildContext context,
    UiState s,
    String id, {
    required bool compact,
  }) {
    final chat = s.chat(id);
    final name = s.name(id) ?? id;
    final active = id == s.activeChat;
    // Whether a draft exists is shown; what it says is not.  A note
    // says how its text stands.
    final draft =
        s.notes[id]?.label ??
        (s.conv(id).draft.isEmpty ? null : 'Unsent draft');
    final kind = chat == null
        ? 'Shared note'
        : chat.isDm
        ? 'Private message'
        : 'Channel';
    return Pressable(
      identifier: ident('overview', id),
      selected: active,
      label: '${s.labelName(id, name)}, ${draft ?? kind}${markerLabel(s, id)}',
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
                if (!compact)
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
                if (!compact) Marker(state: s, chat: id),
                if (s.items.length > 1)
                  SizedBox(width: buttonSize(context, 36) - 4),
              ],
            ),
            const SizedBox(height: 4),
            Text(
              draft ?? kind,
              style: const TextStyle(fontSize: 13, color: Lalia.soft),
            ),
            if (compact)
              FittedBox(
                fit: BoxFit.scaleDown,
                child: Marker(state: s, chat: id),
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

class _Picker extends StatefulWidget {
  const _Picker({
    required super.key,
    required this.store,
    required this.dialog,
  });

  final Store store;
  final PickerDialog dialog;

  @override
  State<_Picker> createState() => _PickerState();
}

typedef _Hit = ({
  String id,
  String title,
  String detail,
  IconData icon,
  UiEvent event,
});

class _PickerState extends State<_Picker> {
  Store get store => widget.store;
  final _focus = FocusNode();
  late final _input = TextEditingController(text: widget.dialog.query);
  final _scroll = ScrollController();
  String? _choice;
  PickerDialog? _lastQuery;

  @override
  void dispose() {
    _focus.dispose();
    _input.dispose();
    _scroll.dispose();
    super.dispose();
  }

  Iterable<_Hit> _hits(UiState s, PickerDialog d, List<Chat> chats) sync* {
    for (final c in chats) {
      yield (
        id: ident('picker', c.id),
        title: c.name,
        detail: '',
        icon: c.isDm ? Icons.person_outline : Icons.forum_outlined,
        event: PickerChoose(chat: c.id),
      );
    }
    final query = d.query.trim().toLowerCase();
    final all = d.filter == PickerFilter.all;
    if (all && query.isEmpty) return;
    final names = {for (final c in s.chats) c.id: s.labelName(c.id, c.name)};
    if (all || d.filter == PickerFilter.notes) {
      for (final doc in s.documents) {
        if (doc.successor != null ||
            !doc.title.toLowerCase().contains(query) &&
                !doc.text.toLowerCase().contains(query)) {
          continue;
        }
        yield (
          id: ident('picker-note', doc.chat, doc.id),
          title: s.documentLabel(doc),
          detail: names[doc.chat] ?? 'Note',
          icon: Icons.description_outlined,
          event: OpenNote(doc.chat, doc.id, beside: d.beside),
        );
      }
    }
    if (!d.beside && (all || d.filter == PickerFilter.files)) {
      for (final f in s.searchableFiles) {
        final name = names[f.chat];
        if (name == null || !f.filename.toLowerCase().contains(query)) continue;
        yield (
          id: ident('picker-file', f.chat, f.sender, f.id),
          title: f.filename,
          detail: name,
          icon: Icons.attach_file,
          event: ShowFiles(f.chat, first: keyOf(f)),
        );
      }
    }
    if (all || d.filter == PickerFilter.messages) {
      for (final r in s.messageMatches(query)) {
        final name = names[r.chat];
        if (name == null || d.beside && r.chat == s.activeChat) continue;
        final position = s.positionOf(r);
        yield (
          id: ident(
            'picker-message',
            r.chat,
            position.event ? 'event' : 'post',
            position.id,
          ),
          title: r.text,
          detail: '$name · ${s.memberName(r.author)}',
          icon: Icons.chat_bubble_outline,
          event: FindInChat(r.chat, query: d.query, target: position),
        );
      }
    }
  }

  void _choose(_Hit hit) {
    final event = hit.event;
    final beside =
        HardwareKeyboard.instance.isShiftPressed || widget.dialog.beside;
    store.dispatch(switch (event) {
      PickerChoose(:final chat) => PickerChoose(chat: chat, beside: beside),
      FindInChat(:final chat, :final query, :final target) => FindInChat(
        chat,
        query: query,
        target: target,
        beside: beside,
      ),
      OpenNote(:final chat, :final id) => OpenNote(chat, id, beside: beside),
      _ => event,
    });
  }

  void _query(String text, [PickerFilter? filter]) {
    _choice = null;
    if (_scroll.hasClients) _scroll.jumpTo(0);
    store.dispatch(PickerQuery(text, filter: filter));
    _focus.requestFocus();
  }

  @override
  Widget build(BuildContext context) {
    final s = store.state;
    final d = widget.dialog;
    final matches = s.pickerMatches;
    final hits = _hits(s, d, matches).toList();
    // Pin the first result to this query. A later snapshot must never
    // silently pick something else when the user presses Enter.
    if (d != _lastQuery) {
      _lastQuery = d;
      _choice = matches.isEmpty || d.query.isEmpty
          ? hits.firstOrNull?.id
          : null;
    }
    final target = s.pickerTarget(matches);
    final automatic = target == null ? null : ident('picker', target);
    final selected = _choice ?? automatic;
    final index = hits.indexWhere((hit) => hit.id == selected);
    final height = 52 * lineScale(context);
    void move(int delta) {
      if (hits.isEmpty) return;
      final next = index < 0
          ? (delta > 0 ? 0 : hits.length - 1)
          : (index + delta) % hits.length;
      setState(() => _choice = hits[next].id);
      if (_scroll.hasClients) {
        final view = _scroll.position;
        final top = next * height;
        final bottom = top + height - view.viewportDimension;
        if (top < view.pixels) {
          _scroll.jumpTo(top);
        } else if (bottom > view.pixels) {
          _scroll.jumpTo(bottom);
        }
      }
    }

    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Semantics(
          identifier: 'picker-query',
          container: true,
          child: Focus(
            canRequestFocus: false,
            onKeyEvent: (_, event) {
              final key = event.logicalKey;
              if (event is KeyUpEvent || _input.value.composing.isValid) {
                return KeyEventResult.ignored;
              }
              if (key == LogicalKeyboardKey.enter ||
                  key == LogicalKeyboardKey.numpadEnter) {
                if (event is KeyDownEvent && index >= 0) _choose(hits[index]);
                return KeyEventResult.handled;
              }
              if (key != LogicalKeyboardKey.arrowDown &&
                  key != LogicalKeyboardKey.arrowUp) {
                return KeyEventResult.ignored;
              }
              move(key == LogicalKeyboardKey.arrowDown ? 1 : -1);
              return KeyEventResult.handled;
            },
            child: TextField(
              autofocus: true,
              focusNode: _focus,
              controller: _input,
              decoration: const InputDecoration(
                prefixIcon: Glyph(Icons.search, size: 18),
                hintText: 'Search',
                isDense: true,
              ),
              onChanged: _query,
              onEditingComplete: () {
                if (index >= 0) _choose(hits[index]);
              },
            ),
          ),
        ),
        const SizedBox(height: 8),
        SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: m.Row(
            children: [
              for (final filter in PickerFilter.values)
                if (!d.beside || filter != PickerFilter.files) _filter(filter),
            ],
          ),
        ),
        const SizedBox(height: 8),
        if (hits.isEmpty)
          const Padding(
            padding: EdgeInsets.all(12),
            child: Text('No matches', style: TextStyle(color: Lalia.soft)),
          )
        else
          Flexible(
            child: ConstrainedBox(
              constraints: BoxConstraints(maxHeight: 6 * height),
              child: ListView.builder(
                controller: _scroll,
                shrinkWrap: true,
                itemExtent: height,
                itemCount: hits.length,
                itemBuilder: (_, i) => _match(s, hits[i], i == index),
              ),
            ),
          ),
      ],
    );
  }

  Widget _filter(PickerFilter filter) {
    final d = widget.dialog;
    final active = d.filter == filter;
    final label = switch (filter) {
      PickerFilter.all => 'All',
      PickerFilter.people => 'People',
      PickerFilter.channels => 'Channels',
      PickerFilter.messages => 'Messages',
      PickerFilter.files => 'Files',
      PickerFilter.notes => 'Notes',
    };
    return Pressable(
      label: label,
      selected: active,
      identifier: ident('filter', filter.name),
      radius: Lalia.radius,
      onTap: () => _query(d.query, filter),
      child: Container(
        padding: EdgeInsets.symmetric(
          horizontal: MediaQuery.sizeOf(context).width < 460 ? 4 : 10,
          vertical: 8,
        ),
        decoration: BoxDecoration(
          color: active ? Lalia.accentTint : null,
          borderRadius: Lalia.tileCorners,
        ),
        child: Text(
          label,
          style: TextStyle(
            fontSize: 13,
            color: active ? Lalia.accent : Lalia.soft,
          ),
        ),
      ),
    );
  }

  Widget _match(UiState s, _Hit hit, bool selected) {
    final chat = switch (hit.event) {
      PickerChoose(:final chat) => chat,
      _ => null,
    };
    final name = hit.title;
    final presence = chat != null && s.isDirect(chat)
        ? s.directPresence(chat)
        : null;
    return DecoratedBox(
      key: ValueKey(hit.id),
      decoration: BoxDecoration(
        color: selected ? Lalia.accentTint : null,
        borderRadius: Lalia.tileCorners,
      ),
      child: Pressable(
        identifier: hit.id,
        selected: selected,
        label: chat == null
            ? '$name, ${hit.detail}'
            : '${s.labelName(chat, name)}${presence == null ? '' : ', ${presence.label.toLowerCase()}'}${markerLabel(s, chat)}',
        radius: Lalia.radius,
        onTap: () => _choose(hit),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 8),
          child: m.Row(
            children: [
              if (presence != null)
                SizedBox(
                  width: 17,
                  child: Center(
                    child: Dot(
                      presence.connected ? Lalia.online : Lalia.textFaint,
                    ),
                  ),
                )
              else
                Glyph(
                  hit.icon,
                  size: 17,
                  color: selected ? Lalia.accent : Lalia.dim,
                ),
              const SizedBox(width: 10),
              Expanded(
                child: Column(
                  mainAxisAlignment: MainAxisAlignment.center,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      name,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: chat != null && s.dimmed(chat)
                            ? Lalia.textFaint
                            : Lalia.text,
                      ),
                    ),
                    if (hit.detail.isNotEmpty)
                      Text(
                        hit.detail,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(fontSize: 12, color: Lalia.dim),
                      ),
                  ],
                ),
              ),
              if (chat != null) ...[
                Marker(state: s, chat: chat),
                Text(
                  two(s.numbers[chat]),
                  style: Lalia.tabular.copyWith(color: Lalia.dim),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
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
