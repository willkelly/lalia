#!/bin/bash
# Whether a program without a window can put up Apple's picker for screens and
# windows. It chooses nothing: that takes a person. Only for a Mac of GitHub,
# since the picker comes up on the screen. See .github/workflows/part.yml.
set -euo pipefail
[[ $(uname -s) == Darwin ]] || { echo "Only macOS has this picker. Nothing ran."; exit 0; }
sw_vers
mkdir -p target/picker
clang -fobjc-arc -Wall -Werror -mmacosx-version-min=14.0 tool/parts/picker/picker.m \
    -framework AppKit -framework CoreGraphics -framework ScreenCaptureKit -o target/picker/picker
cd target/picker
picture() { # PICTURE: into the log, since this job keeps no files
    [ -s "$1" ] || { echo "  no picture"; return 0; }
    sips -Z 900 "$1" >/dev/null
    echo "== picture $1"
    base64 -b 160 -i "$1"
    echo "== end of picture"
}
status=0
# As lalia-share would be: plain programs that this one starts. The one of
# which less is expected is first, so that nothing is left over from another.
echo "== prohibited"
./picker prohibited prohibited.jpg || echo "  so it needs more than that"
echo "== accessory"
./picker accessory accessory.jpg || status=1
echo "== ends with the picker open"
./picker accessory killed.jpg killed || status=1
echo "== the next one, which finds what is left over"
./picker accessory after.jpg || status=1
# An app of its own, that nobody has given the permission.
mkdir -p Trial.app/Contents/MacOS
cp picker Trial.app/Contents/MacOS/trial
cat > Trial.app/Contents/Info.plist <<'P'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>example.picker.trial</string>
<key>CFBundleExecutable</key><string>trial</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSUIElement</key><true/>
</dict></plist>
P
codesign --force --sign - Trial.app
echo "== an app without the permission"
: > trial.log
open -n -W --stdout "$PWD/trial.log" --stderr "$PWD/trial.log" Trial.app --args accessory "$PWD/trial.jpg" || status=1
cat trial.log
grep -q "IT CAME UP" trial.log || status=1
for one in accessory after trial; do picture $one.jpg; done
exit $status
