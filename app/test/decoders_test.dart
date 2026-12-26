import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/decoders.dart';

void main() {
  test('every system gets its own command, and no other one a guess', () {
    String? command(String text) =>
        decoderHelp(text).first.command?.split(' ')[1];
    expect(command('NAME="Ubuntu"\nID=ubuntu\nID_LIKE=debian\n'), 'apt');
    expect(command('ID=linuxmint\nID_LIKE="ubuntu debian"\n'), 'apt');
    expect(command('ID=arch\n'), 'pacman');
    expect(command('VERSION_ID=45\nID=fedora\n'), 'dnf');
    expect(
      command('ID="opensuse-tumbleweed"\nID_LIKE="opensuse suse"\n'),
      'zypper',
    );
    expect(command('ID=nixos\nHOME_URL="https://debian.org"\n'), null);
    expect(command(''), null);
  });
}
