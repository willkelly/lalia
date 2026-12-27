#!/bin/bash
# In app, with the release core and the same GLib as the player.
set -euo pipefail
test -s "${LALIA_API_LIB:?}"
test -s "${LALIA_PLAYER_GLIB:?}"
name='the player and room agree on when Play began'
log=$(mktemp)
trap 'rm -f "$log"' EXIT
status=0
flutter test --no-pub --reporter expanded test/film_room_test.dart \
    --plain-name "$name" >"$log" 2>&1 || status=$?
cat "$log"
if ((status)); then exit "$status"; fi
# A skipped test or a filter matching nothing must fail the build too.
awk -v name="$name" '
    { sub(/\r$/, "") }
    $0 ~ ("^[0-9:]+ \\+0: " name "$") { ran++ }
    /^[0-9:]+ \+1: All tests passed!$/ { passed++ }
    END { exit !(ran == 1 && passed == 1) }
' "$log"
