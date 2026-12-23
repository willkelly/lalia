import 'core.dart';
import 'reference_core.dart';

/// A browser cannot run the node, so the web build uses the
/// in-process reference core.  Nothing leaves the page.
Future<Core?> openCore({void Function()? onDraining}) async => ReferenceCore();

void onTerminate(void Function() close) {}

Future<void> closeWindow(Core core, Future<void> Function() hide) =>
    core.close();
