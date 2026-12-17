import 'dart:collection';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'linux_notices_web.dart' if (dart.library.io) 'linux_notices_io.dart';
import 'theme.dart';

/// Flutter registers NOTICES.Z (NOTICES on web), including app/LICENSE
/// under the package name "lalia", when the binding starts.
/// These are local assets, not packages covered by that collector.
void registerFontLicenses() {
  LicenseRegistry.addLicense(() async* {
    // The SDK's CC BY text does not include the font's own copyright.
    const icons = ['Material Icons'];
    yield const LicenseEntryWithLineBreaks(
      icons,
      'Copyright 2019 Google LLC. All Rights Reserved.\n\n'
      'MaterialIcons-Regular.otf from Flutter 3.41.4 is licensed under '
      'CC BY 4.0. Lalia’s Linux release includes the unmodified font. '
      'Other builds may remove unused icons.',
    );
    const fonts = {
      'DejaVu': ['DejaVu Sans', 'DejaVu Sans Mono'],
      'MaterialIcons': icons,
      'NotoColorEmoji': ['Noto Color Emoji'],
      'Roboto': ['Roboto'],
    };
    for (final MapEntry(key: file, value: families) in fonts.entries) {
      final text = await rootBundle.loadString('fonts/$file-LICENSE.txt');
      yield LicenseEntryWithLineBreaks(families, text);
    }
    if (Lalia.privateFonts) {
      for (final family in const ['Concourse', 'Heliotrope', 'Triplicate']) {
        yield LicenseEntryWithLineBreaks(
          [family],
          "Copyright Matthew Butterick\n\n'$family' is a trademark of Matthew Butterick\n\n"
          'This font is licensed software. The license takes effect when you '
          'install the font. For the terms of the license, please visit '
          'http://mbtype.com/license',
        );
      }
    }
  });
}

class LicensesButton extends StatelessWidget {
  const LicensesButton({super.key});

  @override
  Widget build(BuildContext context) => Semantics(
    identifier: 'licenses',
    child: TextButton(
      onPressed: () => _open(context, const _Index()),
      child: const Text('Licenses and source'),
    ),
  );
}

// Keep long headings and the source pointer in the scrolling content, even
// while the registry loads. The stock LicensePage has a fixed-height toolbar
// and a non-scrolling loading panel.
void _open(BuildContext context, Widget body) {
  Navigator.of(context).push(
    MaterialPageRoute<void>(
      builder: (context) => CallbackShortcuts(
        bindings: {
          const SingleActivator(LogicalKeyboardKey.escape): () =>
              Navigator.of(context).maybePop(),
        },
        child: Scaffold(
          body: SafeArea(
            child: Center(
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 720),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    TextButton(
                      autofocus: true,
                      onPressed: () => Navigator.of(context).maybePop(),
                      child: const Text('Back'),
                    ),
                    Expanded(child: body),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    ),
  );
}

Widget _heading(String text) => Semantics(
  header: true,
  namesRoute: true,
  child: Text(text, style: const TextStyle(fontSize: 20)),
);

class _Index extends StatefulWidget {
  const _Index();

  @override
  State<_Index> createState() => _IndexState();
}

class _IndexState extends State<_Index> {
  final _packages = LicenseRegistry.licenses.fold(
    SplayTreeMap<String, List<LicenseEntry>>(),
    (packages, license) {
      for (final name in license.packages) {
        (packages[name] ??= []).add(license);
      }
      return packages;
    },
  );
  String _filter = '';

  @override
  Widget build(BuildContext context) => FutureBuilder(
    future: _packages,
    builder: (context, snapshot) {
      final query = _filter.trim().toLowerCase();
      final project = snapshot.data?['lalia'];
      final matches = snapshot.data?.entries.where(
        (entry) =>
            entry.key != 'lalia' && entry.key.toLowerCase().contains(query),
      );
      return ListView(
        primary: true,
        padding: const EdgeInsets.all(16),
        children: [
          _heading('Licenses and source'),
          const SizedBox(height: 12),
          const Text(
            'Lalia\nCopyright (C) 2026 Will Kelly\n'
            'GNU Affero General Public License, either version 3 or (at your option) any later version.\n'
            'This program comes with no warranty.',
          ),
          if (project != null)
            TextButton(
              onPressed: () => _open(
                context,
                _Notices('Lalia · AGPL-3.0-or-later', project),
              ),
              child: const Text('Read AGPL-3.0-or-later'),
            )
          else ...[
            const Text('AGPL-3.0-or-later'),
            Semantics(
              liveRegion: true,
              child: Text(
                snapshot.hasError
                    ? 'Could not load the bundled licenses.'
                    : snapshot.hasData
                    ? 'The bundled licenses are missing Lalia’s license text.'
                    : 'Loading licenses…',
              ),
            ),
          ],
          const SizedBox(height: 12),
          const SelectableText(
            'Look beside the release for the matching archive ending in -src.tar.gz. '
            'Unpack it for the source code and notices. Start with '
            'materials/notices/THIRD-PARTY.txt.',
          ),
          if (!kIsWeb && defaultTargetPlatform == TargetPlatform.linux) ...[
            LinuxNotices(open: _open),
            const SizedBox(height: 12),
            const Text(
              'This product includes software developed by the University of California, Berkeley.',
            ),
            const SizedBox(height: 12),
            const Text(
              'Portions of this software are copyright © 2024 The FreeType Project (www.freetype.org). All rights reserved.',
            ),
            const SizedBox(height: 12),
            const Text(
              'libmpg123\nCopyright (c) 1995-2020 by Michael Hipp and others,\n'
              'free software under the terms of the LGPL v2.1',
            ),
            const SizedBox(height: 12),
            const SelectableText(
              'Lalia includes the LAME MP3 encoder (libmp3lame), www.mp3dev.org.\n'
              'See also https://lame.sourceforge.net/.',
            ),
          ],
          const SizedBox(height: 16),
          if (matches != null) ...[
            TextFormField(
              initialValue: _filter,
              decoration: const InputDecoration(labelText: 'Filter'),
              onChanged: (value) => setState(() => _filter = value),
            ),
            if (matches.isEmpty) const Text('No matching licenses.'),
            for (final MapEntry(key: name, value: entries) in matches)
              ListTile(
                title: Text(name),
                onTap: () => _open(context, _Notices(name, entries)),
              ),
          ],
        ],
      );
    },
  );
}

class _Notices extends StatelessWidget {
  const _Notices(this.name, this.entries);
  final String name;
  final List<LicenseEntry> entries;

  @override
  Widget build(BuildContext context) => ListView.builder(
    primary: true,
    padding: const EdgeInsets.all(16),
    itemCount: entries.length + 1,
    itemBuilder: (context, index) {
      if (index == 0) return _heading(name);
      // Some packages have hundreds of licenses. Reflow only those in view.
      final paragraphs = entries[index - 1].paragraphs;
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const Divider(),
          SelectableText(paragraphs.map((p) => p.text).join('\n\n')),
        ],
      );
    },
  );
}
