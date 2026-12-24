#!/bin/sh
# tool/echo-factory.sh SOURCE VOICE: adds VOICE/echo_factory.* to the source of
# webrtc-audio-processing, before it is configured. Every build with voice
# uses it. It changes no line of the library, and refuses a source it does
# not know.
set -eu
to=$1/webrtc/modules/audio_processing
grep -qx "  version : '2.1'," "$1/meson.build"
[ "$(grep -cx "  'aec3/echo_canceller3.cc'," "$to/meson.build")" = 1 ]
cp "$2/echo_factory.cc" "$2/echo_factory.h" "$to/aec3/"
# Not with sed -i, which macOS has in another form.
sed "s|^  'aec3/echo_canceller3.cc',$|  'aec3/echo_factory.cc',\\
&|" "$to/meson.build" > "$to/meson.new"
mv "$to/meson.new" "$to/meson.build"
grep -qx "  'aec3/echo_factory.cc'," "$to/meson.build"
