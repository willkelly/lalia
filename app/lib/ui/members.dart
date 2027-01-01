import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../core/core.dart'
    show DiskFull, DiskIoFailure, EarlierTrial, ProfileBusy;
import '../core/network_pairing.dart' show FriendProfile, sameFolder;
import 'desktop_files.dart' show PathChoice, choosePath;
import 'devices.dart' show PersonActs, RemovedPeople;
import 'friend_networks.dart';
import 'hint.dart';
import 'ident.dart';
import 'model.dart'
    show
        UiState,
        UiEvent,
        Presence,
        MembersDialog,
        OpenMembers,
        FilterMembers,
        ExpandMember,
        MessageMember,
        SetDmBlock,
        BlockReview,
        ConfirmBlocks,
        ReviewRecovery,
        StopBlockWait,
        Escape,
        foldName;
import 'pane.dart' show Glyph, lineScale;
import 'person_row.dart';
import 'theme.dart';

class _Entry {
  _Entry(this.account, this.devices, UiState state, this.keepsFiles) {
    final hints = state.core.networkNames;
    final representative = state.memberEndpoint(devices);
    name = state.memberName(representative);
    key = hints[representative]?.collisionKey ?? '';
    own = devices.contains(state.core.localEndpoint);
    link = Presence.of(state, devices);
  }

  final String? account;
  final List<String> devices;
  final bool keepsFiles;
  String get identity => account ?? devices.single;
  late final String key;
  late final String name;
  late final bool own;
  late final Presence link;
  String get id => switch (account) {
    final id? => ident('member', id),
    null => ident('member-device', devices.single),
  };

  bool matches(String query, String folded) =>
      query.isEmpty ||
      (own && 'you'.contains(query)) ||
      name.toLowerCase().contains(query) ||
      (folded.isNotEmpty && key.contains(folded)) ||
      (account?.contains(query) ?? false) ||
      devices.any((id) => id.contains(query));
}

List<_Entry> _directory(UiState state) {
  final core = state.core;
  // Only older cores need the fallback. Even an empty roster supersedes
  // historical names, routes and our own endpoint. Never use chat authors.
  final members = core.networkMembers;
  final keeping = {
    for (final d in core.devices)
      if (d.active && d.keepsFiles && members?[d.id] == d.member) d.id,
  };
  final endpoints =
      members?.keys ??
      {?core.localEndpoint, ...core.networkNames.keys, ...core.routes.keys};
  final groups = <(String?, String?), List<String>>{};
  for (final id in endpoints) {
    final account = members?[id] ?? core.networkNames[id]?.account;
    final key = (account, account == null ? id : null);
    (groups[key] ??= []).add(id);
  }
  final entries = [
    for (final group in groups.entries)
      _Entry(
        group.key.$1,
        group.value,
        state,
        group.value.any(keeping.contains),
      ),
  ];
  return entries..sort((a, b) {
    if (a.own != b.own) return a.own ? -1 : 1;
    final order = a.name.toLowerCase().compareTo(b.name.toLowerCase());
    return order != 0 ? order : a.id.compareTo(b.id);
  });
}

/// The same roster and names as Members. A click opens the person's direct
/// messages; the right button or the menu key opens Members at that person.
class PeopleColumn extends StatelessWidget {
  const PeopleColumn({
    super.key,
    required this.state,
    required this.dispatch,
    required this.fold,
  });

  final UiState state;
  final ValueChanged<UiEvent> dispatch;
  final Widget fold;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final available =
        state.core.networkId != null &&
        !state.core.simulated &&
        state.coreStopped == null;
    final people = available ? _directory(state) : const <_Entry>[];
    return Semantics(
      identifier: 'layout-people',
      container: true,
      explicitChildNodes: true,
      child: Material(
        color: look.side,
        borderRadius: look.tileCorners,
        clipBehavior: Clip.antiAlias,
        child: Column(
          children: [
            Row(
              children: [
                Expanded(
                  child: TextButton.icon(
                    onPressed: available
                        ? () => dispatch(const OpenMembers())
                        : null,
                    icon: const Glyph(Icons.people_outline, size: 18),
                    label: const Text('People'),
                  ),
                ),
                fold,
              ],
            ),
            Expanded(
              child: ListView.builder(
                primary: false,
                padding: const EdgeInsets.all(Lalia.gap),
                itemCount: people.length + 1,
                itemBuilder: (context, index) {
                  if (index == 0) {
                    if (!available) {
                      return const Text(
                        'This network’s directory is unavailable.',
                      );
                    }
                    if (people.isEmpty) {
                      return const Text('No people to show yet.');
                    }
                    return const SizedBox.shrink();
                  }
                  final entry = people[index - 1];
                  final link = entry.link == Presence.here ? null : entry.link;
                  final person = entry.account;
                  void details() => dispatch(OpenMembers(expand: entry.id));
                  void open({bool beside = false}) =>
                      person != null && state.canMessage(person)
                      ? dispatch(
                          MessageMember(
                            state.memberScope,
                            person,
                            beside: beside,
                          ),
                        )
                      : details();
                  return Semantics(
                    key: ValueKey(entry.id),
                    container: true,
                    identifier: ident('people', entry.identity),
                    child: _PersonTile(
                      open,
                      details,
                      child: (onTap) => ListTile(
                        dense: true,
                        contentPadding: const EdgeInsets.symmetric(
                          horizontal: Lalia.gap,
                        ),
                        onTap: onTap,
                        title: PersonRow(
                          entry.name,
                          presence: link,
                          maxLines: 2,
                          style: Lalia.tabular.copyWith(
                            color: look.nick(entry.identity, local: entry.own),
                            fontSize: 15,
                          ),
                        ),
                        subtitle: Text(
                          [if (entry.own) 'You', ?link?.label].join(' · '),
                        ),
                      ),
                    ),
                  );
                },
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// The row of a person: [open] with a click or Enter, beside the other chats
/// with Shift, and the details with the right button or the menu key.
class _PersonTile extends StatelessWidget {
  const _PersonTile(this.open, this.show, {required this.child});
  final void Function({bool beside}) open;
  final VoidCallback show;
  final Widget Function(VoidCallback onTap) child;

  @override
  Widget build(BuildContext context) => CallbackShortcuts(
    bindings: {
      for (final enter in const [
        LogicalKeyboardKey.enter,
        LogicalKeyboardKey.numpadEnter,
      ])
        SingleActivator(enter, shift: true): () => open(beside: true),
      const SingleActivator(LogicalKeyboardKey.contextMenu): show,
      const SingleActivator(LogicalKeyboardKey.f10, shift: true): show,
    },
    child: GestureDetector(
      onSecondaryTap: show,
      onLongPress: show,
      child: child(
        () => open(beside: HardwareKeyboard.instance.isShiftPressed),
      ),
    ),
  );
}

class MemberList extends StatefulWidget {
  const MemberList({
    super.key,
    required this.state,
    required this.directory,
    required this.dispatch,
    this.networks,
    this.switchNetwork,
  });
  final UiState state;
  final MembersDialog directory;
  final ValueChanged<UiEvent> dispatch;
  final FriendNetworks? networks;
  final void Function(FriendProfile, String)? switchNetwork;

  @override
  State<MemberList> createState() => _MemberListState();
}

class _MemberListState extends State<MemberList> {
  late final _search = TextEditingController(text: widget.directory.query);
  final _focus = FocusNode();
  final _scroll = ScrollController();
  // Keep the input mounted if the keyboard changes which sliver hosts it.
  final _headerKey = GlobalKey();
  late List<_Entry> _entries = _directory(widget.state);
  final _saved = <FriendProfile, ({UiState state, List<_Entry> entries})>{};
  final _unavailable = <FriendProfile>{};
  bool _loading = false;
  String? _problem;

  @override
  void initState() {
    super.initState();
    if (widget.networks case final networks?
        when networks.folders != null || networks.remembered.isNotEmpty) {
      _loading = true;
      unawaited(_reload(networks));
    }
  }

  Future<void> _reload(FriendNetworks networks) async {
    try {
      await _loadFolders(networks);
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  void _resetFolders(FriendNetworks networks) {
    _problem = 'Saved network folders could not be read and were reset';
    _saved.removeWhere((p, _) => networks.saved.contains(p));
    _unavailable.removeAll(networks.saved);
    networks.saved.clear();
  }

  Future<void> _loadFolders(FriendNetworks networks) async {
    networks.current = friendProfile(networks.profiles.profile, widget.state);
    if (networks.folders case final folders?) {
      try {
        final result = await folders.read();
        if (!mounted) return;
        if (result.reset) _resetFolders(networks);
        networks.saved = result.folders;
        networks.remembered.removeWhere(
          (p) => result.folders.any((s) => sameFolder(p, s)),
        );
      } on Exception {
        if (!mounted) return;
        networks.saved = {};
        _problem = 'Could not read saved network folders.';
      }
    }
    // Only one extra history in memory at a time.
    for (final profile in networks.listed) {
      if (!mounted) return;
      try {
        final state = await networks.read(profile.path);
        if (!mounted) return;
        if (friendProfile(profile.path, state) != profile) {
          throw const FormatException();
        }
        setState(
          () => _saved[profile] = (state: state, entries: _directory(state)),
        );
      } on Exception {
        if (mounted) setState(() => _unavailable.add(profile));
      }
    }
  }

  Future<void> _add() async {
    if (_loading) return;
    final networks = widget.networks!;
    setState(() {
      _loading = true;
      _problem = null;
    });
    try {
      final path = await choosePath(
        context,
        widget.state,
        widget.dispatch,
        PathChoice.folder,
      );
      if (!mounted || path == null) return;
      final state = await networks.read(path);
      if (!mounted) return;
      final profile = friendProfile(path, state)!;
      if (state.memberScope == widget.state.memberScope ||
          networks.listed.any((p) => sameFolder(p, profile))) {
        _problem = 'This profile is already listed.';
        return;
      }
      if (networks.folders case final folders?) {
        try {
          final result = await folders.save(profile, remove: false);
          if (!mounted) return;
          if (result.reset) _resetFolders(networks);
        } on Exception {
          _problem = 'Could not save this network folder.';
          return;
        }
        networks.saved.add(profile);
      } else {
        networks.remembered.add(profile);
      }
      _saved[profile] = (state: state, entries: _directory(state));
    } on ProfileBusy {
      _problem = 'This profile is already open.';
    } on EarlierTrial {
      _problem = EarlierTrial.message;
    } on DiskFull {
      _problem = DiskFull.message;
    } on DiskIoFailure {
      _problem = DiskIoFailure.message;
    } on Exception {
      _problem =
          'Could not verify this folder. Choose an installed Lalia network profile.';
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  Future<void> _remove(FriendProfile profile) async {
    if (_loading) return;
    final networks = widget.networks!;
    setState(() => _loading = true);
    try {
      _problem = null;
      if (networks.saved.contains(profile)) {
        final result = await networks.folders!.save(profile, remove: true);
        if (!mounted) return;
        if (result.reset) _resetFolders(networks);
      }
      networks.remembered.remove(profile);
      networks.saved.remove(profile);
      _saved.remove(profile);
      _unavailable.remove(profile);
    } on Exception {
      _problem = 'Could not remove this network folder from Friends.';
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  @override
  void didUpdateWidget(MemberList oldWidget) {
    super.didUpdateWidget(oldWidget);
    final old = oldWidget.state;
    final state = widget.state;
    if (old.core != state.core || old.coreStopped != state.coreStopped) {
      _entries = _directory(state);
    }
  }

  @override
  void dispose() {
    _scroll.dispose();
    _focus.dispose();
    _search.dispose();
    super.dispose();
  }

  void _filter() {
    if (_scroll.hasClients) _scroll.jumpTo(0);
    widget.dispatch(FilterMembers(_search.text));
  }

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final state = widget.state;
    final legacy = state.core.networkMembers == null;
    final directory = widget.directory;
    final friends = directory.friends;
    final query = directory.query.trim().toLowerCase();
    final folded = foldName(query);
    List<_Entry> matches(List<_Entry> entries) => query.isEmpty
        ? entries
        : entries.where((e) => e.matches(query, folded)).toList();
    final entries = matches(_entries);
    final others = {
      for (final e in _saved.entries) e.key: matches(e.value.entries),
    };
    final count =
        entries.length +
        others.values.fold<int>(0, (n, rows) => n + rows.length);
    final summary = query.isNotEmpty
        ? switch (count) {
            0 => 'No matches. Try a name or ID.',
            1 => '1 match',
            final n => '$n matches',
          }
        : friends
        ? (count == 1 ? '1 person' : '$count people')
        : switch (legacy ? state.core.networkMemberCount : _entries.length) {
            _ when state.coreStopped != null => 'Last known accounts',
            null => 'Active member count unavailable',
            1 => '1 active member',
            final n => '$n active members',
          };
    final review = directory.review;
    return Semantics(
      identifier: friends ? 'friends-directory' : 'members-dialog',
      container: true,
      explicitChildNodes: true,
      child: ConstrainedBox(
        constraints: friends
            ? const BoxConstraints.expand()
            : BoxConstraints(maxHeight: 450 * lineScale(context)),
        child: Material(
          color: look.dialog,
          child: LayoutBuilder(
            builder: (context, box) => CustomScrollView(
              key: ObjectKey(review),
              controller: _scroll,
              shrinkWrap: !friends,
              slivers: review != null
                  ? _review(review)
                  : [
                      // Even the controls scroll if the keyboard leaves little room.
                      if (box.maxHeight > 80 + 55 * lineScale(context))
                        PinnedHeaderSliver(child: _header())
                      else
                        SliverToBoxAdapter(child: _header()),
                      SliverToBoxAdapter(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Semantics(
                              liveRegion: true,
                              child: Text(
                                summary,
                                style: const TextStyle(
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                            ),
                            if (directory.error case final error?)
                              Semantics(
                                liveRegion: true,
                                child: Text(
                                  error,
                                  style: look.detail.copyWith(
                                    color: look.problem,
                                  ),
                                ),
                              ),
                            ..._blockStatus(),
                            if (widget.networks != null) ...[
                              TextButton.icon(
                                onPressed: _loading ? null : _add,
                                icon: const Glyph(Icons.add, size: 18),
                                label: Text(
                                  _loading
                                      ? 'Loading networks…'
                                      : 'Add network…',
                                ),
                              ),
                              Text(
                                'Choose a Lalia profile folder. Added networks are remembered on this computer.',
                                style: look.detail,
                              ),
                              if (_problem case final message?)
                                Text(
                                  message,
                                  style: look.detail.copyWith(
                                    color: look.problem,
                                  ),
                                ),
                              if (_saved.isNotEmpty &&
                                  widget.switchNetwork == null)
                                Text(
                                  'End the call or playback before switching networks.',
                                  style: look.detail,
                                ),
                              if (widget.networks!.currentShortcut
                                  case final profile?)
                                TextButton(
                                  onPressed: _loading
                                      ? null
                                      : () => _remove(profile),
                                  child: const Text(
                                    'Remove current network shortcut',
                                  ),
                                ),
                              if (_saved.isNotEmpty)
                                Text(
                                  'Current network · '
                                  '${_entries.first.name}',
                                  style: look.detail,
                                ),
                            ],
                            if (query.isEmpty && legacy)
                              Text(
                                'This device may also list former members.',
                                style: look.detail,
                              ),
                            const Divider(),
                          ],
                        ),
                      ),
                      SliverList.builder(
                        itemCount: entries.length,
                        itemBuilder: (context, i) => _row(entries[i]),
                      ),
                      if (!friends && query.isEmpty)
                        const SliverToBoxAdapter(child: RemovedPeople()),
                      for (final profile
                          in widget.networks?.listed ??
                              const <FriendProfile>{}) ...[
                        if (_unavailable.contains(profile) ||
                            others.containsKey(profile))
                          SliverToBoxAdapter(child: _section(profile)),
                        if (others[profile] case final rows?)
                          SliverList.builder(
                            itemCount: rows.length,
                            itemBuilder: (context, i) => _row(rows[i], profile),
                          ),
                      ],
                    ],
            ),
          ),
        ),
      ),
    );
  }

  Iterable<Widget> _sources() sync* {
    final look = Look.of(context);
    final sources = widget.state.core.blockSources;
    for (final (i, source) in sources.entries.indexed) {
      final label = switch (source.value) {
        'checking' => 'Checking block settings…',
        'unavailable' => 'Unavailable',
        'unsupported' => 'Update needed to sync blocks',
        'incomplete' => 'Block list incomplete',
        _ => 'Block sync status unknown',
      };
      yield Text(
        '${sources.length == 1 ? 'Other device' : 'Device ${i + 1}'} · $label',
        style: look.detail,
      );
      if (widget.state.core.blockWait(source.key) case final wait?
          when widget.directory.review == null &&
              widget.state.coreStopped == null &&
              widget.state.core.networkReadOnly == null) {
        final stop = StopBlockWait(widget.directory.scope, source.key, wait);
        yield Semantics(
          identifier: ident('stop-block-wait', source.key),
          container: true,
          child: TextButton(
            onPressed: () => widget.dispatch(stop),
            child: const Text('Stop waiting for this device'),
          ),
        );
        yield Text(
          'Checking will resume when this device reconnects.',
          style: look.detail,
        );
      }
    }
  }

  List<Widget> _blockStatus() {
    final look = Look.of(context);
    final state = widget.state;
    final core = state.core;
    final directory = widget.directory;
    final returned = core.blockReturn;
    final checking = core.checkingBlocks;
    final writable =
        !state.savingBlocks &&
        state.coreStopped == null &&
        core.networkReadOnly == null &&
        core.blockReview != null;
    return [
      if (checking || core.partialRecovery) ...[
        Text(
          checking
              ? 'Checking blocks on your other devices…'
              : 'Accounts marked “Blocked after reset” need your review.',
          style: look.detail,
        ),
        if (checking) ..._sources(),
        if (core.canContinueBlocks || returned != null)
          Semantics(
            identifier: 'review-recovery',
            container: true,
            child: TextButton(
              onPressed: writable
                  ? () => widget.dispatch(
                      ReviewRecovery(directory.scope, view: returned?.view),
                    )
                  : null,
              child: Text(
                checking
                    ? 'Continue without my other devices'
                    : 'Your other device is back. Review its block list',
              ),
            ),
          ),
      ],
      if (directory.saved || core.blockSync == 'partial')
        Semantics(
          liveRegion: true,
          child: Text(switch (core.blockSync) {
            'pending' => 'Saved here. Waiting for your other devices to sync.',
            'partial' => 'Block sync incomplete. Check the network warning.',
            'mirrored' => 'Block settings saved and synced.',
            _ => 'Block settings saved on this device.',
          }, style: look.detail),
        ),
    ];
  }

  List<Widget> _review(BlockReview review) {
    final state = widget.state;
    final core = state.core;
    final action = review.action;
    final saving = state.savingBlocks;
    final offer = core.blockReturn;
    final checking = action is ReviewRecovery && action.view == null;
    final title = switch (action) {
      SetDmBlock(:final account, :final blocked) =>
        '${blocked ? 'Block' : 'Unblock'} ${state.networkAccountName(account)}?',
      ReviewRecovery(view: null) => 'Keep the blocks we verified?',
      ReviewRecovery() => 'Your other device is back. Apply its block list?',
    };
    final confirm = switch (action) {
      SetDmBlock(:final blocked) => blocked ? 'Block' : 'Unblock',
      ReviewRecovery(view: null) => 'Continue without my other devices',
      ReviewRecovery() => 'Apply block list',
    };
    final groups = <(String, List<String>)>[];
    if (checking) {
      groups.add(('Verified blocks', core.verifiedBlocks.toList()));
    } else if (action is ReviewRecovery && offer != null) {
      groups.add(('Will be unblocked', offer.unblock));
      groups.add(('Will stay blocked', offer.keep));
    }
    return [
      SliverToBoxAdapter(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Semantics(
              identifier: 'block-review-title',
              container: true,
              header: true,
              liveRegion: true,
              child: Text(
                title,
                style: const TextStyle(fontWeight: FontWeight.w600),
              ),
            ),
            if (action is SetDmBlock) ...[
              _identifier('Account ID', action.account),
              Text(
                review.token == null
                    ? 'This changes direct messages and voice on this device only.'
                    : 'This changes direct messages and voice on your account’s devices as they sync. Your history and drafts stay here.',
              ),
            ] else if (checking) ...[
              const Text(
                'Anyone whose settings we couldn’t check will stay blocked for direct messages and voice until you unblock them individually. We’ll check again when your other devices reconnect.',
              ),
              ..._sources(),
            ] else if (offer != null) ...[
              Text(
                '${offer.unblock.length} ${offer.unblock.length == 1 ? 'person' : 'people'} will be unblocked; ${offer.keep.length} ${offer.keep.length == 1 ? 'stays' : 'stay'} blocked.',
              ),
              const Text(
                'Inactive accounts stay blocked until you unblock them individually. New members will follow your synced settings for direct messages and voice.',
              ),
            ],
          ],
        ),
      ),
      for (final (label, accounts) in groups) ...[
        SliverToBoxAdapter(
          child: Text(
            '$label (${accounts.length})',
            style: Look.of(context).detail,
          ),
        ),
        SliverList.builder(
          itemCount: accounts.length,
          itemBuilder: (_, i) {
            final id = accounts[i];
            return Text(state.networkAccountName(id));
          },
        ),
      ],
      SliverToBoxAdapter(
        child: saving
            ? Semantics(
                liveRegion: true,
                child: const Text('Saving block settings…'),
              )
            : Wrap(
                children: [
                  TextButton(
                    autofocus: true,
                    onPressed: () => widget.dispatch(const Escape()),
                    child: const Text('Cancel'),
                  ),
                  Semantics(
                    identifier: 'confirm-block-settings',
                    container: true,
                    child: TextButton(
                      onPressed: () => widget.dispatch(ConfirmBlocks(review)),
                      child: Text(confirm),
                    ),
                  ),
                ],
              ),
      ),
    ];
  }

  Widget _header() => Material(
    key: _headerKey,
    color: Look.of(context).dialog,
    child: Column(
      children: [
        Semantics(
          identifier: 'members-query',
          container: true,
          label: 'Search members by name or ID',
          child: TextField(
            autofocus: true,
            controller: _search,
            focusNode: _focus,
            autocorrect: false,
            enableSuggestions: false,
            enableIMEPersonalizedLearning: false,
            textInputAction: TextInputAction.search,
            onChanged: (_) => _filter(),
            decoration: InputDecoration(
              isDense: true,
              filled: true,
              fillColor: Look.of(context).panel,
              border: const OutlineInputBorder(),
              prefixIcon: const Glyph(Icons.search, size: 18),
              hintText: widget.directory.friends
                  ? 'Search friends by name or ID'
                  : 'Name or ID',
              suffixIcon: _search.text.isEmpty
                  ? null
                  : Hint.button(
                      'Clear search',
                      const Glyph(Icons.clear, size: 18),
                      () {
                        _search.clear();
                        _filter();
                        _focus.requestFocus();
                      },
                    ),
            ),
          ),
        ),
        const SizedBox(height: Lalia.gap),
      ],
    ),
  );

  Widget _section(FriendProfile profile) {
    final saved = _saved[profile];
    final number = widget.networks!.listed.toList().indexOf(profile) + 1;
    return Row(
      children: [
        Expanded(
          child: Text(
            [
              'Network $number',
              if (saved == null)
                'Unavailable'
              else ...[
                'Saved roster',
                saved.entries.first.name,
                if (!saved.state.core.directMessages) 'Messages unavailable',
              ],
            ].join(' · '),
            style: Look.of(context).detail,
          ),
        ),
        TextButton(
          key: ValueKey(profile),
          onPressed: _loading ? null : () => _remove(profile),
          child: const Text('Remove'),
        ),
      ],
    );
  }

  Widget _row(_Entry entry, [FriendProfile? profile]) {
    final look = Look.of(context);
    final directory = widget.directory;
    final state = profile == null ? widget.state : _saved[profile]!.state;
    String scoped(String id) => profile == null
        ? id
        : ident('saved', profile.network, profile.endpoint, id);
    final id = scoped(entry.id);
    final open = directory.expanded.contains(id);
    final details = ident('details', id);
    final showIds = !directory.friends || directory.expanded.contains(details);
    final blocked =
        entry.account != null && state.core.dmBlocked(entry.account!);
    final presence = profile == null && entry.link != Presence.here
        ? entry.link
        : null;
    final n = entry.devices.length;
    final summary = [
      if (entry.own) 'You',
      if (entry.account case final id? when profile == null) ?state.roleOf(id),
      if (blocked)
        profile == null
            ? state.blockLabel(entry.account!)
            : 'Messages unavailable',
      ?presence?.label,
      if (entry.account == null) 'Account unknown',
      if (n > 1)
        widget.state.core.networkMembers == null
            ? '$n known devices'
            : '$n devices',
    ].join(' · ');
    void expand() => widget.dispatch(ExpandMember(id));
    final person = entry.account;
    final messages =
        profile == null && person != null && state.canMessage(person);
    void message({bool beside = false}) => messages
        ? widget.dispatch(
            MessageMember(directory.scope, person, beside: beside),
          )
        : expand();
    return Column(
      key: ValueKey(id),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            Expanded(
              child: Semantics(
                identifier: id,
                container: true,
                button: true,
                expanded: messages ? null : open,
                child: _PersonTile(
                  message,
                  expand,
                  child: (onTap) => ListTile(
                    dense: true,
                    contentPadding: const EdgeInsets.symmetric(
                      horizontal: Lalia.gap,
                    ),
                    shape: RoundedRectangleBorder(
                      borderRadius: BorderRadius.circular(Lalia.radius),
                    ),
                    onTap: onTap,
                    title: PersonRow(
                      entry.name,
                      presence: presence,
                      maxLines: open ? null : 2,
                      style: Lalia.tabular.copyWith(
                        fontSize: 15,
                        fontWeight: FontWeight.w600,
                        color: look.nick(entry.identity, local: entry.own),
                      ),
                    ),
                    subtitle: Text(
                      summary,
                      style: presence?.connected == true
                          ? look.detail.copyWith(color: look.online)
                          : look.detail,
                    ),
                    trailing: messages
                        ? null
                        : Glyph(
                            open ? Icons.expand_less : Icons.expand_more,
                            size: 18,
                          ),
                  ),
                ),
              ),
            ),
            if (messages)
              Semantics(
                container: true,
                identifier: ident('member-details', person),
                expanded: open,
                child: Hint.button(
                  '${open ? 'Hide' : 'Show'} details of ${entry.name}',
                  Glyph(open ? Icons.expand_less : Icons.expand_more, size: 20),
                  expand,
                ),
              )
            else if (entry.account case final account?
                when state.canMessage(account))
              Semantics(
                key: ValueKey((profile, account)),
                container: true,
                identifier: scoped(ident('message-member', account)),
                child: Hint.button(
                  'Switch network to message ${entry.name}',
                  const Glyph(Icons.chat_bubble_outline, size: 20),
                  widget.switchNetwork == null || _loading
                      ? null
                      : () {
                          if (mounted && _saved[profile]?.state == state) {
                            widget.switchNetwork?.call(profile!, account);
                          }
                        },
                ),
              ),
          ],
        ),
        if (entry.keepsFiles)
          Padding(
            padding: EdgeInsets.symmetric(horizontal: Lalia.gap),
            child: Text(
              'Keeps files people send, even after the message is deleted.',
              style: look.detail,
            ),
          ),
        if (open) ...[
          if (entry.account case final id? when !directory.friends)
            _identifier('Account ID', id),
          if (entry.account case final account?
              when profile == null &&
                  widget.state.otherMember(account) &&
                  !widget.state.core.pendingBlock(account) &&
                  (widget.state.core.directMessages ||
                      widget.state.core.checkingBlocks && !blocked))
            Semantics(
              key: ValueKey(blocked),
              container: true,
              identifier: ident(
                blocked ? 'unblock-member' : 'block-member',
                account,
              ),
              child: TextButton(
                style: blocked
                    ? null
                    : TextButton.styleFrom(foregroundColor: look.textDim),
                onPressed:
                    widget.state.coreStopped == null &&
                        widget.state.core.networkReadOnly == null &&
                        !widget.state.savingBlocks
                    ? () => widget.dispatch(
                        SetDmBlock(directory.scope, account, blocked: !blocked),
                      )
                    : null,
                child: Text(
                  blocked
                      ? 'Unblock direct messages and voice'
                      : 'Block direct messages and voice',
                ),
              ),
            ),
          if (directory.friends)
            Semantics(
              identifier: details,
              expanded: showIds,
              child: TextButton.icon(
                onPressed: () => widget.dispatch(ExpandMember(details)),
                icon: Glyph(
                  showIds ? Icons.expand_less : Icons.expand_more,
                  size: 18,
                ),
                label: Text('Account and device IDs', style: look.detail),
              ),
            ),
          if (showIds) ...[
            if (entry.account case final id? when directory.friends)
              _identifier('Account ID', id),
            for (final endpoint in entry.devices) ...[
              _identifier(
                profile == null
                    ? 'Device ID · ${Presence.device(state, endpoint).detail}'
                    : 'Device ID',
                endpoint,
              ),
              if (entry.account case final id? when profile == null)
                PersonActs(id, device: endpoint),
            ],
          ],
          if (entry.account case final id? when profile == null) PersonActs(id),
          const Divider(),
        ],
      ],
    );
  }

  Widget _identifier(String label, String id) => Padding(
    padding: const EdgeInsets.all(Lalia.gap),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(label, style: Look.of(context).detail),
        SelectableText(
          id,
          textDirection: TextDirection.ltr,
          style: Lalia.mono.copyWith(fontSize: 13),
        ),
      ],
    ),
  );
}
