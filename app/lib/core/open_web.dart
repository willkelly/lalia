import 'core.dart';
import 'network_pairing.dart';
import 'reference_core.dart';

const FriendFolders? friendFolders = null;

Future<NetworkPairing?> openPairing({
  VoiceRunner? voice,
  void Function()? onDraining,
}) async => null;
Future<NetworkPairing?> openDefaultNetwork({
  VoiceRunner? voice,
  void Function()? onDraining,
}) async => null;
Future<Core> openDemo() async => ReferenceCore();
NetworkPairing? pairingForChat(Core core, {VoiceRunner? voice}) => null;
Future<NetworkPairing> recoveryFolder(
  String original,
  String path, {
  required bool held,
  VoiceRunner? voice,
}) => throw const CoreFailure('Local profiles are unavailable in the browser.');

/// A browser cannot run the core process, so the web build uses the
/// in-process reference core.  Nothing leaves the page.
Future<Core> openCore({
  VoiceRunner? voice,
  void Function()? onDraining,
}) async => ReferenceCore();

void onTerminate(void Function() close) {}

Future<void> closeWindow(Core core, Future<void> Function() hide) =>
    core.close();
