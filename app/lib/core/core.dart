import 'protocol.dart';

/// A running Lalia core: commands in, snapshots out.
/// Why a core can no longer be used, in words for the person.
class CoreFailure implements Exception {
  const CoreFailure(this.reason);
  final String reason;

  @override
  String toString() => reason;
}

class ProfileBusy extends CoreFailure {
  static const message = 'This profile is already open in another window.';
  const ProfileBusy() : super(message);
}

class EarlierTrial extends CoreFailure {
  static const message = 'Earlier trial profile. Register in a new folder.';
  const EarlierTrial() : super(message);
}

abstract interface class Core {
  /// Every snapshot the core emits, in order.
  Stream<Snapshot> get snapshots;

  /// Sends [command], tagged with [seq] so its answer can be recognised.
  void send(Command command, int seq);

  Future<void> close();
}

/// A native driver with an optional local history and draft checkpoint.
abstract interface class LocalCore implements Core {
  String? get stateFile;
}

/// Optional desktop rendezvous. Only launch identity crosses the UI.
abstract interface class VoiceRunner {
  Future<String?> prepare();
  Future<bool> identify(String name, int pid);
  Future<void> cancel(String name);
}
