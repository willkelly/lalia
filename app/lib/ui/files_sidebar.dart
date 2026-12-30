part of 'sidebar.dart';

/// From so many folders on the friends' ones stand together by person.
const _manyFolders = 10;

/// The shared folders: nothing at all while there is none.
class FilesSection extends StatelessWidget {
  const FilesSection({super.key, required this.store});

  final Store store;

  UiState get _s => store.state;

  static int _fresh(Iterable<SharedFolderDto> folders) =>
      folders.fold(0, (sum, folder) => sum + folder.newFiles);

  Widget _row(
    BuildContext context,
    String id,
    String name, {
    required Widget mark,
    String? said,
    String? key,
    bool followed = false,
    int fresh = 0,
    VoidCallback? onTap,
  }) {
    final look = Look.of(context);
    final selected = key != null && key == _s.activeChat;
    return _RowBox(
      identifier: id,
      label: [
        name,
        ?said,
        if (followed) 'you follow it',
        if (fresh > 0) '${UiState.unreadLabel(fresh)} new',
      ].join(', '),
      selected: selected,
      onTap:
          onTap ??
          () => store.dispatch(
            OpenFiles(key!, beside: HardwareKeyboard.instance.isShiftPressed),
          ),
      onMenu: key == null || _s.isOpen(key)
          ? null
          : ([point]) => _rowMenu(
              context,
              store,
              key,
              OpenFiles(key, beside: true),
              point,
            ),
      children: [
        SizedBox(
          width: 20 * iconScale(context),
          child: Center(child: mark),
        ),
        const SizedBox(width: 10),
        Expanded(
          child: _Line(
            name,
            _type(
              15,
              look.text,
              weight: fresh > 0 || selected ? FontWeight.w600 : null,
            ),
          ),
        ),
        if (followed)
          Padding(
            padding: EdgeInsets.only(left: 6),
            child: Hint(
              'You follow this folder',
              excludeFromSemantics: true,
              child: Glyph(Icons.sync, size: 15, color: look.aqua),
            ),
          ),
        if (fresh > 0)
          Padding(padding: const EdgeInsets.only(left: 6), child: Badge(fresh)),
      ],
    );
  }

  Widget _view(
    BuildContext context,
    String key,
    String name,
    IconData icon, {
    int fresh = 0,
  }) => _row(
    context,
    key,
    name,
    key: key,
    mark: Glyph(icon, size: 17, color: Look.of(context).soft),
    fresh: fresh,
  );

  Widget _folder(BuildContext context, SharedFolderDto folder) {
    final key = folderPane(folder.share), owner = _s.folderOwner(folder);
    return _row(
      context,
      key,
      folder.name,
      said: folder.mine ? 'shared by you' : 'from $owner',
      key: key,
      mark: PersonMark(owner, local: folder.mine),
      followed: folder.follows.isNotEmpty,
      fresh: folder.newFiles,
    );
  }

  Widget _label(BuildContext context, String text) => Padding(
    padding: const EdgeInsets.fromLTRB(10, 8, 10, 2),
    child: Semantics(
      header: true,
      child: _Line(text, _type(13, Look.of(context).dim)),
    ),
  );

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final files = _s.files, folders = files.told.shared;
    final fresh = files.told.newFiles, folded = files.isFolded;
    final friends = folders.where((folder) => !folder.mine);
    final open = {for (final item in _s.items) folderAt(item.chat)?.share};
    // From many on, an open one can still be seen, and what somebody
    // follows. A line for one folder alone would say less than its name.
    final people = <String, List<SharedFolderDto>>{};
    for (final folder in friends) {
      if (folders.length < _manyFolders ||
          folder.follows.isNotEmpty ||
          open.contains(folder.share)) {
        continue;
      }
      (people[folder.memberIdHex] ??= []).add(folder);
    }
    people.removeWhere((_, theirs) => theirs.length == 1);
    final gathered = {for (final theirs in people.values) ...theirs};
    final own = folders.where((folder) => folder.mine);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Pressable(
          identifier: 'files-section',
          label: [
            'Files',
            folded ? 'closed' : 'open',
            if (fresh > 0) '${UiState.unreadLabel(fresh)} new',
          ].join(', '),
          radius: Lalia.radius,
          onTap: () => store.dispatch(const FoldFiles()),
          child: m.Row(
            children: [
              const Expanded(child: _Section('FILES')),
              if (folded && fresh > 0) Badge(fresh),
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 10),
                child: Glyph(
                  folded ? Icons.chevron_right : Icons.expand_more,
                  size: 16,
                  color: look.textDim,
                ),
              ),
            ],
          ),
        ),
        if (!folded) ...[
          _view(context, newFilesPane, "What's new", Icons.flare, fresh: fresh),
          _view(context, allFilesPane, 'All files', Icons.menu),
          _view(
            context,
            filesHerePane,
            'On this computer',
            Icons.desktop_windows_outlined,
          ),
          if (friends.isNotEmpty) _label(context, 'Shared by friends'),
          for (final folder in friends)
            if (!gathered.contains(folder)) _folder(context, folder),
          for (final MapEntry(key: person, value: theirs) in people.entries)
            _row(
              context,
              ident('files-of', person),
              '${_s.folderOwner(theirs.first)} · ${theirs.length} folders',
              mark: PersonMark(_s.folderOwner(theirs.first)),
              fresh: _fresh(theirs),
              onTap: () => store.dispatch(
                OpenFiles(
                  allFilesPane,
                  words: _plainName(_s.folderOwner(theirs.first)),
                ),
              ),
            ),
          if (own.isNotEmpty) _label(context, 'Shared by you'),
          for (final folder in own) _folder(context, folder),
          if (files.can.share)
            Pressable(
              identifier: 'share-folder',
              label: 'Share a folder',
              radius: Lalia.radius,
              onTap: () => store.dispatch(const OpenShareFolder()),
              child: Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: 6,
                ),
                child: m.Row(
                  children: [
                    SizedBox(
                      width: 20 * iconScale(context),
                      child: const Center(child: Glyph(Icons.add, size: 18)),
                    ),
                    const SizedBox(width: 10),
                    Expanded(
                      child: _Line('Share a folder…', _type(14, look.soft)),
                    ),
                  ],
                ),
              ),
            ),
        ],
      ],
    );
  }
}

/// Without the marks that keep its direction apart.
String _plainName(String name) => name.replaceAll(RegExp('[\u2068\u2069]'), '');

/// The first letter of a person, in their colour.
class PersonMark extends StatelessWidget {
  const PersonMark(this.name, {super.key, this.local = false});

  final String name;
  final bool local;

  @override
  Widget build(BuildContext context) {
    final look = Look.of(context);
    final size = 20 * iconScale(context);
    return Container(
      width: size,
      height: size,
      alignment: Alignment.center,
      decoration: BoxDecoration(
        color: look.nick(name, local: local),
        shape: BoxShape.circle,
      ),
      child: ExcludeSemantics(
        child: Text(
          _plainName(name).characters.firstOrNull?.toUpperCase() ?? '?',
          textScaler: TextScaler.noScaling,
          style: TextStyle(
            fontSize: 11.5 * iconScale(context),
            height: 1,
            fontWeight: FontWeight.w700,
            color: look.background,
          ),
        ),
      ),
    );
  }
}
