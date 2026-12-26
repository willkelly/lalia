import 'package:flutter/material.dart';

import '../core/open_io.dart';
import '../core/version_notice.dart';

/// The row of the settings for a newer version that did not start here.
class VersionSetting extends StatefulWidget {
  const VersionSetting({super.key, this.find = versionPutAside});

  final VersionNotice? Function() find;

  @override
  State<VersionSetting> createState() => _VersionSettingState();
}

class _VersionSettingState extends State<VersionSetting> {
  late VersionNotice? _notice = widget.find();

  @override
  Widget build(BuildContext context) => switch (_notice) {
    null => const SizedBox(),
    final notice => ListTile(
      contentPadding: EdgeInsets.zero,
      title: Text(notice.text),
      trailing: switch (notice.choose) {
        null => null,
        final choose => FilledButton(
          onPressed: () => setState(() => _notice = VersionNotice(choose())),
          child: Text(notice.choice!),
        ),
      },
    ),
  };
}
