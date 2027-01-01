import 'package:flutter/material.dart';

import '../core/open_io.dart';
import '../core/version_notice.dart';

/// The row of the settings for a newer version that did not start here.
class VersionSetting extends StatefulWidget {
  const VersionSetting({
    super.key,
    this.find = versionPutAside,
    this.failed,
    this.answer = '',
  });

  final VersionNotice? Function() find;
  final BigInt? failed;
  final String answer;

  @override
  State<VersionSetting> createState() => _VersionSettingState();
}

class _VersionSettingState extends State<VersionSetting> {
  late VersionNotice? _notice = widget.find();

  @override
  Widget build(BuildContext context) {
    final notice = _notice;
    final same =
        widget.failed != null && widget.failed?.toInt() == notice?.number;
    final style = Theme.of(context).textTheme.bodySmall;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (widget.answer.isNotEmpty && !same)
          Text(widget.answer, style: style),
        if (notice != null) ...[
          Text(
            same && notice.choose != null ? widget.answer : notice.text,
            style: style,
          ),
          if (notice.choose case final choose?)
            TextButton(
              onPressed: () => setState(
                () => _notice = VersionNotice(choose(), number: notice.number),
              ),
              child: Text(notice.choice!),
            ),
        ],
      ],
    );
  }
}
