import 'package:flutter/widgets.dart';

// The browser has no installed Linux runtime.
class LinuxNotices extends SizedBox {
  const LinuxNotices({
    super.key,
    required void Function(BuildContext, Widget) open,
  }) : super.shrink();
}
