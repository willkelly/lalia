import 'dart:collection';
import 'dart:io';
import 'dart:isolate';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

typedef OpenNotices = void Function(BuildContext, Widget);

/// The distribution adds links to its reviewed notices next to bin/.
/// A development build doesn't have a runtime inventory.
class LinuxNotices extends StatefulWidget {
  const LinuxNotices({super.key, required this.open, this.load});

  final OpenNotices open;
  final Future<LinuxCatalog> Function(String? root)? load;

  @override
  State<LinuxNotices> createState() => _LinuxNoticesState();
}

class _LinuxNoticesState extends State<LinuxNotices>
    with AutomaticKeepAliveClientMixin {
  @override
  bool get wantKeepAlive => true;

  late Future<LinuxCatalog> _catalog = _load(null);

  Future<LinuxCatalog> _load(String? root) =>
      widget.load?.call(root) ??
      LinuxCatalog.load(File(Platform.resolvedExecutable).parent, root: root);

  // Guix can skip relocation on a builder with the original store output.
  // In that case use the matching notices/ directory from the download.
  Future<void> _choose() async {
    try {
      final root = await const MethodChannel(
        'lalia/path',
      ).invokeMethod<String>('folder');
      if (mounted && root != null) setState(() => _catalog = _load(root));
    } on PlatformException {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          const SnackBar(content: Text('Could not open the selected folder.')),
        );
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    if (widget.load == null &&
        !Platform.environment.containsKey('LALIA_PACKED')) {
      return const SizedBox.shrink();
    }
    return FutureBuilder(
      future: _catalog,
      builder: (context, snapshot) => Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const SizedBox(height: 12),
          const Text(
            'Lalia uses several Linux libraries covered by the GNU Lesser '
            'General Public License (LGPL).',
          ),
          if (snapshot.hasError) ...[
            const Text('Could not load the matching Linux library notices.'),
            TextButton(
              onPressed: _choose,
              child: const Text('Choose the release’s notices folder…'),
            ),
          ] else if (snapshot.data case final catalog?)
            Wrap(
              children: [
                for (final entry in catalog.terms.entries)
                  TextButton(
                    onPressed: () =>
                        widget.open(context, _Texts(entry.key, entry.value)),
                    child: Text('Read ${entry.key}'),
                  ),
                TextButton(
                  onPressed: () =>
                      widget.open(context, _Libraries(catalog, widget.open)),
                  child: const Text('Linux library notices'),
                ),
              ],
            )
          else
            const Text('Loading Linux library notices…'),
        ],
      ),
    );
  }
}

class LinuxCatalog {
  final libraries = SplayTreeMap<String, List<String>>();
  final terms = <String, List<String>>{};

  // Read the small files together off the UI thread, once per visit.
  static Future<LinuxCatalog> load(Directory bin, {String? root}) =>
      Isolate.run(() => _read(bin, root ?? '${bin.parent.path}/share/notices'));

  static LinuxCatalog _read(Directory bin, String root) {
    final stamp = File('${bin.path}/data/lalia-build.txt').readAsStringSync();
    if (File('$root/lalia-build.txt').readAsStringSync() != stamp) {
      throw const FormatException('Different Linux build');
    }
    final catalog = LinuxCatalog();
    final prefix = RegExp(r'^[a-z0-9]{32}-');
    final licenses = <String, String>{};
    for (final folder in ['guix', 'supplements/guix']) {
      final dir = Directory('$root/$folder');
      if (folder != 'guix' && !dir.existsSync()) continue;
      final files =
          dir
              .listSync(recursive: true, followLinks: false)
              .whereType<File>()
              .toList()
            ..sort((a, b) => a.path.compareTo(b.path));
      for (final file in files) {
        final path = file.path.substring(dir.path.length + 1);
        final output = path.split('/').first;
        final name = output.replaceFirst(prefix, '');
        // Several store outputs can have the same name and version.
        final group = catalog.libraries[name] ??= [];
        final text = file.readAsStringSync();
        group.add('$folder/$path');
        group.addAll(_sections(text));
        if (folder == 'guix' &&
            name.startsWith('ffmpeg-') &&
            path.startsWith('$output/$name/COPYING.')) {
          licenses[path.split('/').last] = text;
        }
      }
    }
    String license(String file) =>
        licenses[file] ?? (throw FormatException('Missing $file'));
    catalog.terms['LGPL-2.1'] = [license('COPYING.LGPLv2.1')];
    catalog.terms['LGPL-3.0'] = [
      license('COPYING.LGPLv3'),
      'GPL-3.0 (incorporated by LGPL-3.0)',
      license('COPYING.GPLv3'),
    ];
    return catalog;
  }

  // Reflow large Rust inventories a section at a time without cutting lines.
  static Iterable<String> _sections(String text) sync* {
    var start = 0;
    while (text.length - start > 60000) {
      final end = text.indexOf('\n', start + 60000);
      if (end < 0) break;
      yield text.substring(start, end + 1);
      start = end + 1;
    }
    yield text.substring(start);
  }
}

class _Libraries extends StatefulWidget {
  const _Libraries(this.catalog, this.open);
  final LinuxCatalog catalog;
  final OpenNotices open;

  @override
  State<_Libraries> createState() => _LibrariesState();
}

class _LibrariesState extends State<_Libraries> {
  String _filter = '';

  @override
  Widget build(BuildContext context) {
    final matches = widget.catalog.libraries.entries.where(
      (entry) => entry.key.toLowerCase().contains(_filter),
    );
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        const Text('Linux library notices', style: TextStyle(fontSize: 20)),
        TextFormField(
          initialValue: _filter,
          decoration: const InputDecoration(labelText: 'Filter libraries'),
          onChanged: (value) =>
              setState(() => _filter = value.trim().toLowerCase()),
        ),
        if (matches.isEmpty) const Text('No matching libraries.'),
        for (final entry in matches)
          ListTile(
            title: Text(entry.key),
            onTap: () => widget.open(context, _Texts(entry.key, entry.value)),
          ),
      ],
    );
  }
}

class _Texts extends StatelessWidget {
  const _Texts(this.title, this.sections);
  final String title;
  final List<String> sections;

  @override
  Widget build(BuildContext context) => ListView.builder(
    padding: const EdgeInsets.all(16),
    itemCount: sections.length + 1,
    itemBuilder: (context, index) => index == 0
        ? Text(title, style: const TextStyle(fontSize: 20))
        : Padding(
            padding: const EdgeInsets.only(top: 12),
            child: SelectableText(sections[index - 1]),
          ),
  );
}
