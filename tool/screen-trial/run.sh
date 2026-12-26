#!/bin/bash
# Runs a command in a private session with a PipeWire of its own, in which
# desktop.py plays the desktop. Nothing here reaches the session of
# the person at the computer:
#
#     tool/screen-trial/run.sh cargo test -p lalia-screen --features capture,drawn \
#         --test nodes -- --ignored
#
# Needs pipewire with its headers, a session manager for it,
# xdg-desktop-portal, dbus, a C compiler and Python with GLib (gi).
set -euo pipefail
if [ -z "${LALIA_PRIVATE_DESKTOP:-}" ]; then
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    mkdir -m 700 "$work/run" "$work/portals" "$work/home"
    printf '[portal]\nDBusName=%s\nInterfaces=%s\nUseIn=lalia\n' \
        org.freedesktop.impl.portal.desktop.lalia org.freedesktop.impl.portal.ScreenCast \
        > "$work/portals/lalia.portal"
    printf '[preferred]\ndefault=lalia\n' > "$work/portals/portals.conf"
    # This bus starts no program by itself. Else a share that comes when desktop.py
    # has just ended would start a portal that nobody ends, and that one would answer
    # for the next desktop.
    cat > "$work/bus.conf" << EOF
<busconfig>
  <type>session</type>
  <listen>unix:dir=$work/run</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
EOF
    env -u DISPLAY -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS \
        LALIA_PRIVATE_DESKTOP=1 XDG_RUNTIME_DIR="$work/run" XDG_CURRENT_DESKTOP=lalia \
        XDG_DESKTOP_PORTAL_DIR="$work/portals" XDG_CONFIG_HOME="$work/home" \
        NIRI_SOCKET="$work/run/niri" \
        XDG_STATE_HOME="$work/home" XDG_CACHE_HOME="$work/home" \
        dbus-run-session --config-file="$work/bus.conf" -- "$0" "$@"
    exit
fi
jobs=()
trap 'kill "${jobs[@]}" 2>/dev/null || true' EXIT
start() {
    "$@" &
    jobs+=($!)
}
start pipewire
until [ -S "$XDG_RUNTIME_DIR/pipewire-0" ]; do sleep 0.1; done
if command -v wireplumber > /dev/null; then start wireplumber; else start pipewire-media-session; fi
"$@"
