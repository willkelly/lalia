import 'dart:io';

/// What a person must do so that this computer can play common films, step by
/// step, and the command for each if there is one.
typedef DecoderHelp = List<({String say, String? command})>;

/// For the system that [osRelease], the text of `/etc/os-release`, names.
DecoderHelp decoderHelp(String osRelease) {
  final names = {
    for (final line in osRelease.split('\n'))
      if (line.startsWith('ID=') || line.startsWith('ID_LIKE='))
        ...line
            .substring(line.indexOf('=') + 1)
            .replaceAll(RegExp('["\']'), '')
            .trim()
            .split(' '),
  };
  const install = 'Install it with this command, then start Lalia again:';
  if (names.contains('ubuntu') || names.contains('debian')) {
    return [
      (
        say: install,
        command:
            'sudo apt install gstreamer1.0-plugins-good gstreamer1.0-libav',
      ),
    ];
  }
  if (names.contains('arch')) {
    return [
      (
        say: install,
        command:
            'sudo pacman -S --needed gst-plugins-base gst-plugins-good gst-libav',
      ),
    ];
  }
  if (names.contains('fedora')) {
    return [
      (
        say: install,
        command:
            'sudo dnf install gstreamer1-plugins-good '
            'gstreamer1-plugins-bad-free gstreamer1-plugin-openh264 '
            'gstreamer1-plugin-libav',
      ),
      (
        // For the kinds of H.264 that OpenH264 cannot play.
        say:
            'If that is not enough, switch on the RPM Fusion packages, and '
            'use this command:',
        command: 'sudo dnf install --allowerasing ffmpeg-libs',
      ),
    ];
  }
  if (names.any((name) => name.contains('suse'))) {
    return [
      (
        say: 'Switch on the Packman packages. $install',
        command:
            'sudo zypper install --allow-vendor-change --from packman '
            'gstreamer-plugins-libav',
      ),
    ];
  }
  return [
    (
      say:
          'Install GStreamer’s good plug-ins and its libav plug-in, '
          'then start Lalia again.',
      command: null,
    ),
  ];
}

DecoderHelp decoderHelpHere() {
  try {
    return decoderHelp(File('/etc/os-release').readAsStringSync());
  } on FileSystemException {
    return decoderHelp('');
  }
}
