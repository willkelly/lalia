import 'dart:math' show max;

import 'package:flutter/material.dart' hide Row, Dialog;
import 'package:flutter/material.dart' as m show Row;
import 'package:flutter/services.dart';

import '../core/devices.dart' show deviceLabels;
import '../core/core.dart' show FileRoom;
import '../core/frb/api/folders.dart' show FolderListDto, MissingListDto;
import '../core/note_desk.dart' show NotesCore;
import '../core/outside.dart' show isolated;
import '../core/protocol.dart' show PeerRoute, Chat, FolderReshare;
import '../core/search.dart';
import 'account_screen.dart';
import 'alert_session.dart';
import 'app_menu_setting.dart';
import 'appearance.dart';
import 'calendar_screen.dart';
import 'calendar_time.dart' show monthOf, shortDay;
import 'catalog_screen.dart';
import 'courier_screen.dart';
import 'devices.dart' show DeviceList;
import 'extension_screen.dart';
import 'file_limit.dart';
import 'files_dialogs.dart';
import 'file_view.dart';
import 'folder_screen.dart';
import 'hint.dart';
import 'shared_folders.dart';
import 'ident.dart';
import 'keys.dart' show KeyContext, chatKeyHelp;
import 'library_screen.dart';
import 'licenses.dart';
import 'members.dart';
import 'mentions.dart';
import 'message_picture.dart' show PictureView;
import 'message_text.dart';
import 'model.dart';
import 'notes_screen.dart';
import 'pane.dart' show DragLabel, Glyph, buttonSize, lineHeight, lineScale;
import 'replacement.dart';
import 'sidebar.dart'
    show
        Dot,
        Marker,
        Pressable,
        alertDefault,
        alertLevelNames,
        alertOptions,
        markerLabel,
        two;
import 'store.dart';
import 'theme.dart';
import 'updates.dart';
import 'windows_notifications.dart';

/// Draws the model's current dialog over the window.  Dialogs are state,
/// not routes: opening and closing them goes through [step] like
/// everything else, so they block sending and reading as the model says.
/// The name of the button that leaves the chats for the setup.
String setupButton({required bool alerts}) =>
    alerts ? 'Close chat and open alerts in setup' : 'Open account setup';

class DialogLayer extends StatelessWidget {
  const DialogLayer({
    super.key,
    required this.store,
    this.onOpenSetup,
    this.notifications,
    this.alerts,
  });

  final Store store;
  final VoidCallback? onOpenSetup;
  final WindowsNotifications? notifications;
  final AlertSession? alerts;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final dialog = store.state.dialog!;
    void close() => store.dispatch(
      dialog is ExtensionDialog
          ? ExtensionDecision(dialog.request, ExtensionAction.close)
          : const Escape(),
    );
    final (String title, double width, Widget body) = switch (dialog) {
      AppearanceDialog d => ('Appearance', 480.0, Appearance(store, d)),
      SettingsDialog() => (
        'Settings',
        480.0,
        _Settings(store: store, notifications: notifications, alerts: alerts),
      ),
      ExtensionDialog d => (
        extensionTitle(d.page, store),
        620.0,
        ExtensionScreen(key: ObjectKey(d.screen), store: store, dialog: d),
      ),
      OverviewDialog() => ('Overview', 900.0, _Overview(store: store)),
      DraftsDialog() => ('Local drafts', 560.0, _DraftReview(store: store)),
      MentionsDialog() => (
        'Mentions',
        560.0,
        Mentions(store: store, dialog: dialog),
      ),
      WriterDialog d => (
        d.saved
            ? 'Mentions now include ${d.name}.'
            : 'Were you ${d.name} on Discord?',
        440.0,
        _writerChoice(context, store, d, close),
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
                  child: Text(setupButton(alerts: alerts)),
                )
              else if (!alerts && store.state.core.accountSetup)
                OutlinedButton.icon(
                  onPressed: () => store.dispatch(const ManageDevices()),
                  icon: const Glyph(Icons.open_in_new, size: 16),
                  label: const Text('Manage devices'),
                ),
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
            child: Text(
              dialog.showChatKeys
                  ? '$message\n\n${chatKeyHelp(Theme.of(context).platform, layout: store.state.activeSpace.layout)}'
                  : message,
              style: commandHelp ? Lalia.code : null,
            ),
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
        _CreationForm(store: store),
      ),
      PollDialog d => (
        'Poll in ${store.state.labelName(d.chat)}',
        480.0,
        _PollForm(store: store, dialog: d),
      ),
      ChannelDialog d => (
        d.archive ? 'Archive channel' : 'Restore channel',
        420.0,
        _ChannelForm(store: store, dialog: d),
      ),
      PostDialog d => (
        d.forGood ? 'Delete this message for good?' : 'Delete message',
        480.0,
        _DeleteForm(store: store, dialog: d),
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
      NotesDialog(:final chat) => (
        'Notes · ${store.state.labelName(chat)}',
        620.0,
        NotesScreen(
          core: store.core as NotesCore,
          chat: chat,
          archived: store.state.archived(chat),
        ),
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
      FollowDialog d => (
        store.state.files.followOf(d.at) == null
            ? 'Follow ${store.state.filesName(d.at)}'
            : 'You follow ${store.state.filesName(d.at)}',
        470.0,
        FollowAsk(store: store, dialog: d),
      ),
      ShareFolderDialog d => (
        'Share a folder',
        480.0,
        ShareFolderAsk(store: store, dialog: d),
      ),
      StopFolderDialog d => (
        'Stop sharing ${store.state.filesName((share: d.share, path: ''))}?',
        440.0,
        StopFolderAsk(store: store, dialog: d),
      ),
      SaveElsewhereDialog(:final use, :final path) => (
        'Save ${isolated(use.file.name)} in another folder',
        480.0,
        SaveElsewhereAsk(store: store, path: path),
      ),
      FileExportDialog(:final file, :final open) => (
        'Save a copy of ${store.state.file(file)?.filename ?? 'the file'}'
            '${open ? ' to open' : ''}',
        480.0,
        FileExport(store: store),
      ),
    };
    final calendar = dialog is CalendarDialog || dialog is NotesDialog;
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
              color: look.scrim,
              semanticsLabel: 'Close',
              onDismiss: close,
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
                    color: calendar ? look.bg : look.dialog,
                    border: calendar
                        ? Border(left: BorderSide(color: look.accent, width: 3))
                        : Border.all(color: look.dialogLine),
                    borderRadius: calendar
                        ? look.tileCorners
                        : BorderRadius.circular(13),
                  ),
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      m.Row(
                        children: [
                          if (dialog.fromSettings)
                            Hint.button(
                              'Back to Settings',
                              const Glyph(Icons.arrow_back, size: 18),
                              () => store.dispatch(const OpenSettings()),
                            ),
                          // On one line, smaller where it is too long
                          // for that at the person's text size.
                          if (body is FolderScreen &&
                              body.dialog.panel == FolderPanel.browse)
                            Expanded(
                              child: Align(
                                alignment: Alignment.centerLeft,
                                child: body.breadcrumbs(context),
                              ),
                            )
                          else
                            Expanded(
                              child: FittedBox(
                                fit: BoxFit.scaleDown,
                                alignment: Alignment.centerLeft,
                                child: Text(
                                  title,
                                  style: TextStyle(
                                    fontSize: 17,
                                    fontWeight: FontWeight.w600,
                                    color: look.chrome,
                                  ),
                                ),
                              ),
                            ),
                          if (body is FolderScreen && body.canShare)
                            body.shareButton(context),
                          Hint.button(
                            'Close',
                            const Glyph(Icons.close, size: 18),
                            close,
                            constraints: BoxConstraints.tight(
                              Size.square(buttonSize(context, 40)),
                            ),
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

Widget _writerChoice(
  BuildContext context,
  Store store,
  WriterDialog d,
  VoidCallback close,
) {
  final look = Look.of(context);
  final s = store.state;
  final old = s.core.discordMe;
  return SingleChildScrollView(
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 12,
      children: [
        if (!d.saved) ...[
          Text(
            'Old mentions and replies to ${d.name} will show up in Mentions. Only you see this.',
          ),
          if (s.namesake(d.id, d.name))
            Text(
              'Discord ID: ${d.id}',
              style: Lalia.time.copyWith(color: look.dim),
            ),
          if (old != null && old != d.id)
            Text('This replaces ${s.discordName(old)}.'),
        ],
        if (s.writerError case final error?)
          Semantics(
            liveRegion: true,
            child: Text(error, style: TextStyle(color: look.amber)),
          ),
        Wrap(
          alignment: WrapAlignment.end,
          spacing: 8,
          children: [
            if (d.saved)
              TextButton(
                onPressed: s.savingWriter
                    ? null
                    : () => store.dispatch(RemoveWriter(d.id)),
                child: const Text('Undo'),
              )
            else
              TextButton(onPressed: close, child: const Text('Cancel')),
            FilledButton(
              onPressed: s.savingWriter
                  ? null
                  : d.saved
                  ? close
                  : () => store.dispatch(SaveWriter(d)),
              child: Text(
                s.savingWriter
                    ? 'Saving…'
                    : d.saved
                    ? 'Done'
                    : 'Yes, that was me',
              ),
            ),
          ],
        ),
      ],
    ),
  );
}

class _Settings extends StatelessWidget {
  const _Settings({
    required this.store,
    required this.notifications,
    required this.alerts,
  });

  final Store store;
  final WindowsNotifications? notifications;
  final AlertSession? alerts;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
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
          if (store.extensionsAvailable)
            page(
              'extensions-settings',
              Icons.extension_outlined,
              'Extensions',
              const OpenExtensionSettings(),
            ),
          const AppMenuSetting(),
          if (s.core.networkId != null)
            page(
              'network-setup',
              Icons.devices_outlined,
              _devices(s),
              const OpenNetworkSetup(),
            ),
          if (s.core.discordMe case final id?) ...[
            ListTile(
              contentPadding: EdgeInsets.zero,
              leading: const Glyph(Icons.alternate_email, size: 20),
              title: Text('You on Discord: ${s.discordName(id)}'),
              subtitle: s.namesake(id, s.discordName(id))
                  ? Text('Discord ID: $id')
                  : null,
              trailing: TextButton(
                onPressed: s.savingWriter || s.coreStopped != null
                    ? null
                    : () => store.dispatch(RemoveWriter(id)),
                child: const Text('Remove'),
              ),
            ),
            if (s.writerError case final error?)
              Semantics(
                liveRegion: true,
                child: Text(error, style: TextStyle(color: look.amber)),
              ),
          ],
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
              Text(error, style: TextStyle(color: look.amber)),
          ],
          if (store.core case final FileRoom core) FileLimitSetting(core: core),
          page(
            'appearance',
            Icons.view_column_outlined,
            'Appearance',
            const OpenAppearance(),
          ),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text('Monospace chat'),
            value: !s.channelPrefs.variableWidth,
            onChanged: (mono) => store.dispatch(
              SetChatFont(s.channelScope, variableWidth: !mono),
            ),
          ),
          PopupMenuButton<int>(
            tooltip: '',
            position: PopupMenuPosition.under,
            onSelected: (days) =>
                store.dispatch(SetQuietDays(s.channelScope, days)),
            itemBuilder: (_) => [
              for (final MapEntry(key: days, value: name)
                  in quietChoices.entries)
                CheckedPopupMenuItem(
                  value: days,
                  checked: days == s.channelPrefs.quietDays,
                  child: Text(name),
                ),
            ],
            child: ListTile(
              contentPadding: EdgeInsets.zero,
              title: const Text('Fold channels without new messages after'),
              subtitle: Text(quietLabel(s.channelPrefs.quietDays)),
              trailing: const Glyph(Icons.expand_more, size: 18),
            ),
          ),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text('Load GIFs'),
            subtitle: const Text(
              'GIFs are loaded from KLIPY when a message with one is shown.',
            ),
            value: s.channelPrefs.externalMedia,
            onChanged: (enabled) =>
                store.dispatch(SetExternalMedia(s.channelScope, enabled)),
          ),
          if (s.core.alerts != null) ...[
            if (notifications case final windows?) _NotificationSetup(windows),
            if (alerts case final session?)
              ListenableBuilder(
                listenable: session,
                builder: (_, _) => _notificationAccess(session),
              ),
            PopupMenuButton<void>(
              tooltip: '',
              position: PopupMenuPosition.under,
              itemBuilder: (_) => alertOptions(store, null),
              child: ListTile(
                contentPadding: EdgeInsets.zero,
                title: const Text(alertDefault),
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
              subtitle: s.silent && s.channelPrefs.messageSound
                  ? Text(
                      'No sound: Lalia found no sound output on this computer.',
                      style: TextStyle(color: look.amber),
                    )
                  : null,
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
            Text(error, style: TextStyle(color: look.amber)),
          const Divider(),
          const Center(child: AppVersion()),
          const LicensesButton(),
          UpdateSettings(time: store.calendarTime),
        ],
      ),
    );
  }

  Widget _notificationAccess(AlertSession session) {
    final status = session.status;
    final message = session.checking
        ? 'Checking notifications…'
        : switch (status.permission) {
            AlertPermission.undecided =>
              'macOS will ask for permission to show notifications and play sounds.',
            AlertPermission.off =>
              'Notifications are off. Check System Settings → Notifications → Lalia.',
            AlertPermission.unavailable => 'Notifications unavailable.',
            AlertPermission.ready => [
              if (!status.banners)
                'Notifications appear only in Notification Center.',
              if (!status.history) 'Notification Center history is off.',
              if (!status.sound) 'Notification sounds are off in macOS.',
            ].join(' '),
          };
    if (message.isEmpty) return const SizedBox.shrink();
    final enable = status.permission == AlertPermission.undecided;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Semantics(liveRegion: true, child: Text(message)),
        if (!session.checking)
          OutlinedButton(
            onPressed: enable ? session.enable : session.check,
            child: Text(enable ? 'Enable notifications' : 'Check again'),
          ),
      ],
    );
  }
}

class _NotificationSetup extends StatelessWidget {
  const _NotificationSetup(this.windows);
  final WindowsNotifications windows;

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: windows,
    builder: (context, _) {
      final status = windows.setup;
      final message = windows.checking
          ? 'Checking notifications…'
          : switch (status) {
              NotificationSetup.ready => 'Windows notifications are on.',
              NotificationSetup.absent =>
                'To show notifications, Lalia needs to add a shortcut to '
                    'your Windows Start menu.',
              NotificationSetup.damaged =>
                'Remove the Start menu entry “Lalia” and try again.',
              NotificationSetup.disabled =>
                'Notifications are off. Turn them on in Windows Settings → '
                    'System → Notifications (Windows 10: Notifications & actions).',
              NotificationSetup.policy =>
                'Your administrator has turned off notifications.',
              NotificationSetup.unavailable => 'Notifications unavailable.',
            };
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Semantics(liveRegion: true, child: Text(message)),
          if (!windows.checking && windows.moved)
            const Text('The Start menu opens another copy of Lalia.'),
          if (!windows.checking)
            Wrap(
              spacing: Lalia.gap,
              children: [
                if (status == NotificationSetup.absent)
                  OutlinedButton(
                    onPressed: windows.enable,
                    child: const Text('Enable notifications'),
                  ),
                if (windows.moved)
                  OutlinedButton(
                    onPressed: windows.repair,
                    child: const Text('Use this copy'),
                  ),
                TextButton(
                  onPressed: () {
                    if (!windows.checking) windows.check();
                  },
                  child: const Text('Check again'),
                ),
                if (windows.installed)
                  TextButton(
                    onPressed: windows.remove,
                    child: const Text('Remove notification setup'),
                  ),
              ],
            ),
        ],
      );
    },
  );
}

class _CreationForm extends StatelessWidget {
  const _CreationForm({required this.store});
  final Store store;

  @override
  Widget build(BuildContext context) {
    final state = store.state;
    final creation = state.creation;
    final pending = creation.sent != null;
    final allowed = state.canCreateChannel;
    final error =
        state.coreStopped ??
        state.core.networkReadOnly ??
        (!allowed ? 'Channel creation is unavailable.' : creation.error);
    void create() => store.dispatch(const CreateChannel());
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 14,
        children: [
          const Text(
            'Everyone in this network can read and post here. The channel stays in Lalia.',
          ),
          Semantics(
            identifier: 'channel-name',
            child: TextFormField(
              initialValue: creation.name,
              autofocus: true,
              readOnly: pending,
              decoration: const InputDecoration(
                labelText: 'Channel name',
                prefixText: '#',
              ),
              onChanged: (name) => store.dispatch(ChannelNameChanged(name)),
              // Enter goes on working after a click on "Stop".
              onTapOutside: (_) {},
              onEditingComplete: create,
            ),
          ),
          if (error != null)
            Semantics(liveRegion: true, child: Text(error))
          else if (!pending && state.channelNameTaken(creation.name))
            Semantics(liveRegion: true, child: const Text(nameTaken)),
          FilledButton(
            onPressed: !pending && allowed ? create : null,
            child: Text(pending ? 'Creating…' : 'Create'),
          ),
          if (!pending && state.files.can.share)
            TextButton(
              onPressed: () => store.dispatch(const OpenShareFolder()),
              child: const Text('Share a folder instead…'),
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
    void save() => store.dispatch(const SaveChannel());
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 14,
        children: [
          Text(
            d.archive
                ? '${d.name} moves to the end of the list for everyone. '
                      'Its messages stay. You can restore it.'
                : 'Everyone can write in ${d.name} again.',
          ),
          if (d.error case final error?)
            Semantics(liveRegion: true, child: Text(error)),
          FilledButton(
            autofocus: true,
            onPressed: pending || !store.state.canChangeChannel(d.chat)
                ? null
                : save,
            child: Text(
              pending
                  ? 'Saving…'
                  : d.archive
                  ? 'Archive'
                  : 'Restore',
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

class _DeleteForm extends StatelessWidget {
  const _DeleteForm({required this.store, required this.dialog});
  final Store store;
  final PostDialog dialog;

  @override
  Widget build(BuildContext context) {
    final d = dialog;
    final pending = d.sent != null;
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 14,
        children: [
          Semantics(
            identifier: 'delete-post',
            child: Text(d.text, maxLines: 6, overflow: TextOverflow.ellipsis),
          ),
          Text(
            d.forGood
                ? 'Each computer removes it once the deletion arrives there. '
                      'Older versions of Lalia only hide it. Copies people saved stay.'
                : 'It disappears for everyone in this chat.',
          ),
          if (d.error case final error?)
            Semantics(liveRegion: true, child: Text(error)),
          FilledButton(
            autofocus: true,
            onPressed: pending || store.state.coreStopped != null
                ? null
                : () => store.dispatch(ConfirmDelete(d)),
            child: Text(
              pending
                  ? 'Deleting…'
                  : d.forGood
                  ? 'Delete for good'
                  : 'Delete',
            ),
          ),
        ],
      ),
    );
  }
}

class _PollForm extends StatelessWidget {
  const _PollForm({required this.store, required this.dialog});
  final Store store;
  final PollDialog dialog;

  @override
  Widget build(BuildContext context) {
    final d = dialog;
    final pending = d.sent != null;
    final stopped = store.state.coreStopped != null;
    Widget field(
      String id,
      String label,
      String text,
      UiEvent Function(String) on, {
      String? error,
      int lines = 1,
    }) => Semantics(
      key: ValueKey(id),
      identifier: id,
      child: TextFormField(
        initialValue: text,
        autofocus: id == 'poll-question',
        readOnly: pending,
        // The question is the text of a message and may have several lines.
        // A choice is one line: a break in a pasted text becomes a space.
        minLines: 1,
        maxLines: lines,
        inputFormatters: [
          if (lines == 1)
            FilteringTextInputFormatter.deny('\n', replacementString: ' '),
        ],
        decoration: InputDecoration(labelText: label, errorText: error),
        onChanged: (text) => store.dispatch(on(text)),
      ),
    );
    return SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 14,
        children: [
          field(
            'poll-question',
            'Question',
            d.question,
            QuestionChanged.new,
            error: d.questionError,
            lines: 6,
          ),
          for (final (n, choice) in d.choices.indexed)
            field(
              'poll-choice-$n',
              'Choice ${n + 1}',
              choice,
              (text) => ChoiceChanged(n, text),
              error: d.choiceError(n),
            ),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text('Several answers'),
            value: d.several,
            onChanged: pending
                ? null
                : (on) => store.dispatch(SeveralChanged(on)),
          ),
          if (d.error case final error?)
            Semantics(liveRegion: true, child: Text(error)),
          FilledButton(
            onPressed: pending || stopped || !d.ready
                ? null
                : () => store.dispatch(const SavePoll()),
            child: Text(pending ? 'Saving…' : 'Create poll'),
          ),
          if (d.changed && !pending)
            TextButton(
              onPressed: () => store.dispatch(const DiscardPoll()),
              child: const Text('Discard poll'),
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
          style: TextStyle(color: Look.of(context).textDim),
        ),
        for (final MapEntry(key: endpoint, value: route) in links)
          _link(context, endpoint, route, labels[endpoint]!),
      ],
    );
  }

  Widget _link(
    BuildContext context,
    String endpoint,
    PeerRoute route,
    String title,
  ) {
    final look = Look.of(context);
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
        style: TextStyle(color: connected ? look.accent : look.textDim),
      ),
      children: [
        Text('Endpoint', style: TextStyle(color: look.textDim)),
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
  String? _discardRecovery;

  @override
  Widget build(BuildContext context) {
    final store = widget.store;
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
          if (store.draftError case final error?) Text(error),
          if (store.unsavedDrafts case final warning?) Text(warning),
          if (store.exitWarning case final warning?) Text(warning),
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
            for (final (:title, :text) in store.state.unsent) ...[
              const Divider(),
              Text(title),
              SelectableText(text, style: chatStyle),
            ],
          ],
          if (!network && store.draftError == null && !store.draftsUnchecked)
            const Text('No drafts are waiting.'),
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
    final look = Look.of(context);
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
          color: target ? look.selected : null,
          border: s.spaces.length == 2
              ? null
              : Border.all(color: i == s.space ? look.aqua : look.dialogLine),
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
                      Dot(look.amber),
                      const SizedBox(width: 8),
                    ],
                    Expanded(
                      // The space that waits for a column has no name yet.
                      child: sp.columns.isEmpty
                          ? Text(
                              'New space',
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(fontSize: 13, color: look.dim),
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
    final look = Look.of(context);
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
          Glyph(Icons.drag_indicator, size: 16, color: look.dim),
          const SizedBox(width: 4),
          if (column.items.length > 1)
            Expanded(
              child: Text(
                'Stack of ${column.items.length}',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(fontSize: 12, color: look.dim),
              ),
            ),
        ],
      ),
    );
    return Container(
      decoration: BoxDecoration(
        color: target ? look.selected : null,
        borderRadius: look.tileCorners,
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
                  child: Hint.menu(
                    'Move column',
                    grip,
                    (icon) => PopupMenuButton<int>(
                      tooltip: '',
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
                          child: icon,
                        ),
                      ),
                    ),
                    customChild: true,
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
                  if (s.closes(item.chat))
                    Positioned(
                      top: 0,
                      right: 0,
                      child: Hint.button(
                        'Close ${s.labelName(item.chat)}',
                        Glyph(Icons.close, size: 16, color: look.soft),
                        () => store.dispatch(CloseItem(item.chat)),
                        style: IconButton.styleFrom(
                          minimumSize: Size.square(buttonSize(context, 36)),
                        ),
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
    final look = Look.of(context);
    final chat = s.chat(id);
    final name = s.name(id) ?? id;
    final active = id == s.activeChat;
    // Whether a draft exists is shown; what it says is not.
    final draft = s.conv(id).draft.isEmpty ? null : 'Unsent draft';
    final kind =
        s.page(id)?.kind ??
        (chat?.isDm == true ? 'Private message' : 'Channel');
    return Pressable(
      identifier: ident('overview', id),
      selected: active,
      label: '${s.labelName(id, name)}, ${draft ?? kind}${markerLabel(s, id)}',
      onTap: () => store.dispatch(OverviewChoose(id)),
      radius: 9,
      child: Container(
        padding: const EdgeInsets.all(10),
        decoration: BoxDecoration(
          border: Border.all(color: active ? look.aqua : look.dialogLine),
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
                    style: Lalia.tabular.copyWith(color: look.dim),
                  ),
                Expanded(
                  child: Text(
                    name,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(fontSize: 16, color: look.chrome),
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
              style: TextStyle(fontSize: 13, color: look.soft),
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
    final look = Look.of(context);
    final title = widget.store.state.spaceLabel(widget.space);
    return Semantics(
      identifier: ident('space-name', '${widget.space + 1}'),
      container: true,
      label: 'Space name',
      child: TextField(
        controller: _text,
        style: TextStyle(fontSize: 14, color: look.chrome),
        decoration: InputDecoration(
          isDense: true,
          border: InputBorder.none,
          hintText: '$title · Name it',
          hintStyle: TextStyle(color: look.dim),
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

/// Where a hit comes from. They stand in this order.
enum _From { here, folders, messages }

typedef _Hit = ({
  _From from,
  String id,
  String title,
  String detail,
  IconData icon,
  UiEvent event,
  // The title of a message or a file of one, with the words marked.
  List<SnippetPiece>? pieces,
});

class _PickerState extends State<_Picker> {
  Store get store => widget.store;
  final _focus = FocusNode();
  late final _input = TextEditingController(text: widget.dialog.query);
  final _scroll = ScrollController();
  String? _choice;
  PickerDialog? _lastQuery;

  /// How many hits stand before the first message.
  int _above = 0;

  @override
  void initState() {
    super.initState();
    _scroll.addListener(_further);
  }

  double _rowHeight = 1;

  void _further() {
    final view = _scroll.position;
    final last = (view.pixels + view.viewportDimension) ~/ _rowHeight;
    if (store.state.search != null) {
      store.dispatch(SearchFurther(last - _above));
    }
  }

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
        from: _From.here,
        id: ident('picker', c.id),
        title: c.name,
        detail: '',
        icon: c.isDm ? Icons.person_outline : Icons.forum_outlined,
        event: PickerChoose(chat: c.id),
        pieces: null,
      );
    }
    final query = d.query.trim().toLowerCase(), words = wordsOf(query);
    final all = d.filter == PickerFilter.all;
    if (all && query.isEmpty) return;
    final names = {for (final c in s.chats) c.id: s.labelName(c.id, c.name)};
    if (s.files.isOn && (all || d.filter == PickerFilter.files)) {
      for (final (key, name, detail) in s.filesPlaces) {
        if (!hasWords('$name $detail', words)) continue;
        yield (
          from: _From.here,
          id: ident('picker-files', key),
          title: name,
          detail: detail,
          icon: Icons.folder_outlined,
          event: OpenFiles(key, beside: d.beside),
          pieces: null,
        );
      }
      if (!d.beside && s.files.can.share && 'share a folder…'.contains(query)) {
        yield (
          from: _From.here,
          id: 'picker-share-folder',
          title: 'Share a folder…',
          detail: 'Files',
          icon: Icons.add,
          event: const OpenShareFolder(),
          pieces: null,
        );
      }
    }
    if (s.foundFiles case (:final answer, :final rows)?) {
      for (final row in rows) {
        yield (
          from: _From.folders,
          id: ident('picker-found', row.share, row.path),
          title: row.path.split('/').last,
          detail: [
            s.whereIsFile(row),
            if (row.dateMs case final ms?) _day(ms),
          ].join(' · '),
          icon: Icons.insert_drive_file_outlined,
          event: OpenFiles.at((share: row.share, path: row.path)),
          pieces: null,
        );
      }
      if (answer != null && answer.files > rows.length) {
        yield (
          from: _From.folders,
          id: 'picker-found-all',
          title: 'All ${fileCount(answer.files, 'file')} in shared folders',
          detail: '',
          icon: Icons.folder_outlined,
          event: OpenFiles(allFilesPane, words: d.query.trim()),
          pieces: null,
        );
      }
    }
    for (final hit in s.search?.hits ?? const <FoundMessage>[]) {
      final (:row, :marks, :files) = hit;
      final name = names[row.chat];
      if (name == null || d.beside && row.chat == s.activeChat) continue;
      final pieces = [
        if (!hit.isByFile)
          ...store.excerpt(row, marks: marks)
        else
          for (final (n, (:name, :marks)) in files.indexed) ...[
            if (n > 0) (text: ', ', marked: false, named: false, mine: false),
            ...markedName(name, marks),
          ],
      ];
      yield (
        from: _From.messages,
        id: ident('picker-message', row.chat, row.eventId ?? row.id),
        title: [for (final p in pieces) p.text].join(),
        detail: [
          name,
          s.writerName(row),
          if (row.ts case final ms?) _day(ms),
        ].join(' · '),
        icon: hit.isByFile ? Icons.attach_file : Icons.chat_bubble_outline,
        event: OpenFound(row),
        pieces: pieces,
      );
    }
  }

  String _day(int ms) =>
      shortDay(ms, store.calendarOffset, now: store.wallClock());

  void _choose(_Hit hit) {
    final event = hit.event;
    final beside =
        HardwareKeyboard.instance.isShiftPressed || widget.dialog.beside;
    store.dispatch(switch (event) {
      PickerChoose(:final chat) => PickerChoose(chat: chat, beside: beside),
      OpenFound(:final row) => OpenFound(row, beside: beside),
      OpenFiles(:final key, :final words, :final path) => OpenFiles(
        key,
        beside: beside,
        words: words,
        path: path,
      ),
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
          ? hits.where((hit) => hit.from == _From.here).firstOrNull?.id
          : null;
    }
    _above = hits.where((hit) => hit.from != _From.messages).length;
    // Once everything above it is answered nothing comes before the first hit.
    if (hits.firstOrNull case final first? when _choice == null) {
      final folders = s.foundFiles;
      final isFirst = switch (first.from) {
        _From.here => false,
        _From.folders => folders?.answer != null,
        _From.messages =>
          (folders == null || folders.answer != null) &&
              s.search?.answer != null,
      };
      if (isFirst) _choice = first.id;
    }
    final target = s.pickerTarget(matches);
    final automatic = target == null ? null : ident('picker', target);
    final selected = _choice ?? automatic;
    final index = hits.indexWhere((hit) => hit.id == selected);
    void move(int delta) {
      if (hits.isEmpty) return;
      final next = index < 0
          ? (delta > 0 ? 0 : hits.length - 1)
          : (index + delta) % hits.length;
      setState(() => _choice = hits[next].id);
      if (s.search != null) store.dispatch(SearchFurther(next - _above));
      if (_scroll.hasClients) {
        final view = _scroll.position;
        final top = next * _rowHeight;
        final bottom = top + _rowHeight - view.viewportDimension;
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
              if (KeyContext.current().editor case final result?) return result;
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
                if (KeyContext.current().editor == null && index >= 0) {
                  _choose(hits[index]);
                }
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
                if ((!d.beside || filter != PickerFilter.files) &&
                    (filter != PickerFilter.messages || s.core.findsMessages))
                  _filter(filter),
              if (d.chat case final chat?) _onlyIn(s, chat),
            ],
          ),
        ),
        const SizedBox(height: 8),
        if (hits.isNotEmpty)
          Flexible(
            child: LayoutBuilder(
              builder: (context, box) {
                final scale = lineScale(context);
                // Where hardly a word fits, one line may leave out just the
                // word that was looked for.
                final twoLines =
                    box.maxWidth < 200 * scale &&
                    hits.any((hit) => hit.pieces != null);
                _rowHeight = (twoLines ? 74 : 52) * scale;
                return ConstrainedBox(
                  constraints: BoxConstraints(maxHeight: 6 * _rowHeight),
                  child: ListView.builder(
                    controller: _scroll,
                    shrinkWrap: true,
                    itemExtent: _rowHeight,
                    itemCount: hits.length,
                    itemBuilder: (_, i) => _match(
                      s,
                      hits[i],
                      i == index,
                      lines: twoLines && hits[i].pieces != null ? 2 : 1,
                    ),
                  ),
                );
              },
            ),
          ),
        if (_progress(s, d, none: hits.isEmpty) case final words?)
          Padding(
            padding: const EdgeInsets.all(12),
            child: Text(
              words,
              key: const ValueKey('progress'),
              style: TextStyle(fontSize: 13, color: Look.of(context).soft),
            ),
          ),
      ],
    );
  }

  /// The folders whose newest list was not searched.
  List<String> _unsearched(UiState s, List<MissingListDto> missing) {
    String? said(String words, bool Function(MissingListDto) which) {
      final all = [
        for (final list in missing.where(which))
          if (s.files.folder(list.share) case final folder?)
            '${folder.name} from ${s.folderOwner(folder)}',
      ];
      if (all.isEmpty) return null;
      final more = all.length > 3 ? ' and ${all.length - 3} more' : '';
      return '$words: ${all.take(3).join(', ')}$more.';
    }

    bool isOlder(MissingListDto list) => list.list == FolderListDto.older;
    return [
      ?said('Not searched yet', (list) => !isOlder(list)),
      ?said('Searched in an older list', isOlder),
    ];
  }

  /// How far the search has come, by the table in `doc/design/search.md`.
  String? _progress(UiState s, PickerDialog d, {required bool none}) {
    final search = s.search, folders = s.foundFiles;
    final lists = folders?.answer?.missing ?? const <MissingListDto>[];
    final unsearched = _unsearched(s, lists);
    if (search == null && folders == null) {
      if (!none) return null;
      return d.filter == PickerFilter.messages
          ? 'Type a word to search all messages.'
          : 'No matches';
    }
    final answer = search?.answer;
    if (answer?.failure case final why?) {
      final said = 'Could not search all messages: $why';
      return [
        search!.hits.isEmpty ? '$said\nType again to retry.' : said,
        ...unsearched,
      ].join(' ');
    }
    String many(int n, String one, String more) =>
        n == 1 ? '1 $one' : '$n $more';
    final left = [
      if (answer?.preparing case final n? when n > 0)
        '${many(n, 'chat is', 'chats are')} still being prepared.',
      if (answer?.unreadable case final n? when n > 0)
        '${many(n, 'message', 'messages')} could not be read.',
      ...unsearched,
    ];
    final on = search?.asking ?? false ? '…' : '.';
    final words = [
      if (search != null && answer == null ||
          folders != null && folders.answer == null)
        'Searching…'
      else if (answer != null && answer.more)
        if (answer.reachedMs case final ms?)
          'Searched back to ${monthOf(ms, store.calendarOffset)}$on'
        else
          'Searching…'
      else if (none)
        left.isEmpty ? 'Nothing found.' : 'Nothing found so far.',
      ...left,
    ];
    return words.isEmpty ? null : words.join(' ');
  }

  /// Only one chat is searched. A press ends that.
  Widget _onlyIn(UiState s, String chat) {
    final look = Look.of(context);
    final name = s.labelName(chat);
    return Pressable(
      label: 'Only in $name. Search all chats instead',
      identifier: 'only-in',
      radius: Lalia.radius,
      onTap: () => _query(widget.dialog.query, PickerFilter.messages),
      child: Padding(
        padding: const EdgeInsets.all(8),
        child: m.Row(
          children: [
            Text(
              'Only in $name',
              style: TextStyle(fontSize: 13, color: look.text),
            ),
            const SizedBox(width: 4),
            Glyph(Icons.close, size: 14, color: look.soft),
          ],
        ),
      ),
    );
  }

  Widget _filter(PickerFilter filter) {
    final look = Look.of(context);
    final d = widget.dialog;
    final active = d.filter == filter;
    final label = switch (filter) {
      PickerFilter.all => 'All',
      PickerFilter.people => 'People',
      PickerFilter.channels => 'Channels',
      PickerFilter.messages => 'Messages',
      PickerFilter.files => 'Files',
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
          color: active ? look.accentTint : null,
          borderRadius: look.tileCorners,
        ),
        child: Text(
          label,
          style: TextStyle(
            fontSize: 13,
            color: active ? look.accent : look.soft,
          ),
        ),
      ),
    );
  }

  TextStyle get _marked =>
      TextStyle(color: Look.of(context).accent, fontWeight: FontWeight.w600);

  Widget _match(UiState s, _Hit hit, bool selected, {required int lines}) {
    final look = Look.of(context);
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
        color: selected ? look.accentTint : null,
        borderRadius: look.tileCorners,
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
                      presence.connected ? look.online : look.textFaint,
                    ),
                  ),
                )
              else
                Glyph(
                  hit.icon,
                  size: 17,
                  color: selected ? look.accent : look.dim,
                ),
              const SizedBox(width: 10),
              if (chat != null) ...[
                Text(
                  two(s.numbers[chat]),
                  style: Lalia.tabular.copyWith(color: look.dim),
                ),
                const SizedBox(width: 10),
              ],
              Expanded(
                child: Column(
                  mainAxisAlignment: MainAxisAlignment.center,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text.rich(
                      TextSpan(
                        children: [
                          if (hit.pieces case final pieces?)
                            for (final piece in pieces)
                              TextSpan(
                                text: piece.text,
                                style: piece.marked
                                    ? _marked
                                    : piece.named
                                    ? TextStyle(color: look.accent)
                                    : null,
                              )
                          else
                            TextSpan(text: name),
                        ],
                      ),
                      maxLines: lines,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: chat != null && s.dimmed(chat)
                            ? look.textFaint
                            : look.text,
                      ),
                    ),
                    if (hit.detail.isNotEmpty)
                      Text(
                        hit.detail,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(fontSize: 12, color: look.dim),
                      ),
                  ],
                ),
              ),
              if (chat != null) Marker(state: s, chat: chat),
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
      Text(
        'Check your default browser or copy this address.',
        style: TextStyle(fontSize: 13, color: Look.of(context).soft),
      ),
      const SizedBox(height: 10),
      SelectableText(
        url,
        style: Lalia.mono.copyWith(color: Look.of(context).aqua),
      ),
    ],
  );
}
