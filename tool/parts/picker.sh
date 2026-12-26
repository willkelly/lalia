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
status=0
# As lalia-share would be: a plain program that this one starts, seen in no Dock.
for kind in accessory prohibited; do
    target/picker/picker "$kind" || status=1
done
exit $status
