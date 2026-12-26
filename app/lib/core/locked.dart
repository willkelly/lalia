import 'core.dart';
import 'protocol.dart';

/// What of a profile is damaged. Only from the first a way leads back.
enum Damage {
  database,

  /// The database of a profile that made its network itself with the developer
  /// command.
  founder,

  /// The keys of this device.
  keys,
}

/// A profile that cannot be trusted. Nothing changes until the
/// person decides. A core that was open ends with this as its error.
class LockedCore implements Core {
  const LockedCore(
    this.profile, {
    this.damage = Damage.database,
    this.wasOpen = false,
  });

  /// Its folder.
  final String profile;

  final Damage damage;

  /// Whether signing in again can bring this profile back.
  bool get wayBack => damage == Damage.database;

  /// Whether the chats were on the screen until now.
  final bool wasOpen;

  String get title => switch (damage) {
    Damage.database || Damage.founder => 'Lalia cannot read its database',
    Damage.keys => 'Lalia cannot read the keys of this device',
  };

  static const kept =
      'Nothing was changed. Close this window and open Lalia again to choose '
      'once more.';

  static const _newProfile =
      'you can sign in with Discord to a new profile. This one then stays in '
      'its folder as it is, and Lalia opens the new one from then on.';

  String get reason => [
    if (damage == Damage.keys)
      'The file identity.cbor in $profile is damaged or gone. It has the keys '
          'of this device, and nobody else has them. Without them, nothing '
          'that is saved here can be opened. Nothing was changed.'
    else
      [
        'The messages or keys that are saved on this computer are damaged.',
        if (wasOpen)
          'Lalia has stopped so that nothing gets worse. Starting it again can '
              'help if the disk was the cause.',
      ].join(' '),
    ...switch (damage) {
      Damage.database => [
        'If you continue, Lalia moves the database to a new folder whose name '
            'begins with "backup-", in $profile, and deletes nothing. Then you '
            'sign in again.',
        'Your chats come back by themselves when somebody who has them is '
            'online. Notes to yourself, what you muted and what you have read '
            'come back only from another device of yours. Messages that nobody '
            'has received yet and drafts stay in the backup, and Lalia cannot '
            'show them again.',
      ],
      Damage.founder => [
        'This profile made its own network with the developer command, and the '
            'key of that network is only here. So no sign-in and no other device '
            'can bring its database back. Only a copy of lalia.sqlite3 helps, '
            'put back into $profile. Nothing was changed.',
        'If you have none, $_newProfile',
      ],
      Damage.keys => [
        'If you have a copy of identity.cbor, put it back into that folder and '
            'open Lalia again.',
        'If you have none, $_newProfile',
        'This computer is then a new device. The channels come back by '
            'themselves when somebody who has them is online. Private chats '
            'from before, notes to yourself, what you muted and what you have '
            'read come back only if you also use Lalia on another device and '
            'confirm this one there.',
        'Messages that nobody has received yet and drafts stay in the old '
            'folder, and Lalia cannot show them again.',
      ],
    },
  ].join('\n\n');

  @override
  String toString() => title;

  @override
  Stream<Snapshot> get snapshots => Stream.error(this);

  @override
  void send(Command command, int seq) {}

  @override
  Future<void> close() async {}
}
