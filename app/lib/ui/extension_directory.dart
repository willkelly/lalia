part of 'extension_pane.dart';

// A native caption and destination, both taken from the accepted frame.
// Keep collision suffixes, colours and private chat decisions in Lalia.
typedef _Place = ({
  String id,
  String name,
  Presence? link,
  bool archived,
  int? unread,
  bool message,
  bool local,
  bool dimmed,
});

_Place? _destination(
  Store store,
  ExtensionWindow host,
  ExtensionRunDto run,
  ExtensionDestinationDto entry,
) {
  final rights = run.choices.sources;
  final state = store.state;
  if (rights == null || state.coreStopped != null) return null;
  if (entry.person) {
    if (!rights.people) return null;
    final devices = [
      for (final e
          in (state.core.networkMembers ?? const <String, String>{}).entries)
        if (e.value == entry.id) e.key,
    ];
    if (devices.isEmpty) return null;
    final link = rights.presence ? Presence.of(state, devices) : null;
    return (
      id: entry.id,
      name: state.memberName(state.memberEndpoint(devices)),
      link: link == Presence.here ? null : link,
      archived: false,
      unread: null,
      message: state.canMessage(entry.id),
      local: state.memberScope.localAccount == entry.id,
      dimmed: false,
    );
  }
  if (!rights.channels) return null;
  final id = host.directoryChannel(entry.id);
  if (id == null || state.core.denied(id)) return null;
  final chat = state.chat(id);
  if (chat == null || chat.kind != 'channel') return null;
  return (
    id: id,
    name: state.labelName(id, chat.name),
    link: null,
    archived: chat.archived,
    unread: rights.unread ? chat.unread : null,
    message: false,
    local: false,
    dimmed: state.dimmed(id),
  );
}

mixin _Directory on _PaneState {
  _Place? _place(ExtensionDestinationDto entry) =>
      _destination(widget.pane.store, widget.host, widget.run, entry);

  Future<void> _select(
    ExtensionDrawingDto drawing,
    ExtensionDirectoryActionDto action, {
    int index = 0,
    _Place? place,
    bool message = false,
  }) async {
    final pane = widget.pane;
    final instance = widget.run.instance;
    bool current() {
      if (!mounted ||
          _withdrawn ||
          !pane.visible ||
          !pane.focused ||
          !widget.view.focused ||
          _exposure != drawing.exposure ||
          ModalRoute.of(context)?.isCurrent == false) {
        return false;
      }
      final run = pane.store.paneHost?.pane(pane.id);
      return run?.instance == instance && run?.phase == ExtensionPhaseDto.on_;
    }

    if (!current() || _sent == drawing.revision || _held != drawing) return;
    final expected = place == null ? null : drawing.directory!.entries[index];
    setState(() {
      _sent = drawing.revision;
      _error = null;
    });
    try {
      final destination = await widget.host.select(
        pane.id,
        instance,
        ExtensionDirectoryPressDto(
          exposure: drawing.exposure,
          revision: drawing.revision,
          action: action,
          index: index,
        ),
      );
      if (!current() || place == null) return;
      if (destination == null ||
          destination != expected ||
          _place(destination) != place) {
        throw ExtensionFailureDto.changed;
      }
      final store = pane.store;
      if (!destination.person) {
        store.dispatch(SelectChat(place.id));
      } else if (message) {
        if (store.state.canMessage(place.id)) {
          store.dispatch(SelectChat('@${place.id}'));
        }
      } else {
        store.dispatch(OpenMembers(query: place.id));
        store.dispatch(ExpandMember(ident('member', place.id)));
      }
    } on ExtensionFailureDto {
      if (current()) {
        setState(() {
          _sent = null;
          _error = 'This changed just now. Look again.';
        });
      }
    }
  }

  Iterable<Widget> _directory(
    ExtensionDrawingDto drawing,
    ExtensionDirectoryDto directory,
  ) sync* {
    final look = Look.of(context);
    for (final (i, entry) in directory.entries.indexed) {
      final place = _place(entry);
      if (place == null) continue;
      final hints = [
        ?place.link?.label,
        if (place.archived) 'Archived',
        if (!entry.person && widget.run.choices.sources?.unread == true)
          place.unread == null
              ? 'Unread count unavailable'
              : '${place.unread} unread',
      ];
      void open({bool message = false}) {
        unawaited(
          _select(
            drawing,
            ExtensionDirectoryActionDto.open,
            index: i,
            place: place,
            message: message,
          ),
        );
      }

      yield ListTile(
        key: ValueKey((entry.person, place)),
        dense: true,
        contentPadding: EdgeInsets.zero,
        onTap: open,
        title: entry.person
            ? PersonRow(
                place.name,
                presence: place.link,
                maxLines: 2,
                style: Lalia.tabular.copyWith(
                  fontSize: 15,
                  fontWeight: FontWeight.w600,
                  color: look.nick(place.id, local: place.local),
                ),
              )
            : Text(
                place.name,
                style: Lalia.tabular.copyWith(
                  fontSize: 15,
                  color: place.archived || place.dimmed
                      ? look.textFaint
                      : look.text,
                ),
              ),
        subtitle: hints.isEmpty ? null : Text(hints.join(' · ')),
        trailing: place.message
            ? Hint.button(
                'Message ${place.name}',
                const Icon(Icons.chat_bubble_outline),
                () => open(message: true),
              )
            : null,
      );
    }
    if (directory.back || directory.more) {
      yield Wrap(
        children: [
          if (directory.back)
            TextButton(
              onPressed: () =>
                  _select(drawing, ExtensionDirectoryActionDto.first),
              child: const Text('First page'),
            ),
          if (directory.more)
            TextButton(
              onPressed: () =>
                  _select(drawing, ExtensionDirectoryActionDto.more),
              child: const Text('More'),
            ),
        ],
      );
    }
  }
}
