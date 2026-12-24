#!/usr/bin/env bash
# Runs tool/two-copies.py with a Windows build under Wine:
#     tool/wine-copies.sh APP_FOLDER PROFILE_TOOL OUT
# Needs wine, Xvfb, xdotool, xclip, wmctrl, ImageMagick, openbox and PulseAudio. Everything it starts
# ends with it, and its Wine prefix is removed.
set -euo pipefail
app=$(realpath "$1/lalia.exe") tool=$(realpath "$2") out=$(realpath -m "$3")
here=$(dirname "$(realpath "$0")")
work=$(mktemp -d)
end() {
  wineserver -k || true
  wineserver -w || true
  for pid in "${started[@]}"; do kill "$pid" 2>/dev/null || true; done
  wait
  rm -rf "$work"
}
started=()
trap end EXIT
trap 'exit 130' INT TERM HUP
unset WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS XAUTHORITY
mkdir -m 700 "$work/run"
export WINEPREFIX=$work/prefix WINEDEBUG=-all WINEDLLOVERRIDES="mscoree,mshtml,winemenubuilder.exe=d"
export XDG_RUNTIME_DIR=$work/run PULSE_SERVER=unix:$work/run/sound
# Xvfb picks a free display and writes its number once it is ready.
mkfifo "$work/display"
Xvfb -displayfd 3 -screen 0 1280x800x24 -nolisten tcp 3>"$work/display" 2>"$work/xvfb.txt" &
started+=($!)
read -r number <"$work/display"
export DISPLAY=:$number
pulseaudio -n --daemonize=no --use-pid-file=no --exit-idle-time=-1 --disable-shm=yes \
  -L "module-null-sink sink_name=out" \
  -L "module-native-protocol-unix socket=$work/run/sound auth-anonymous=1" 2>"$work/sound.txt" &
started+=($!)
wineboot --init
wine reg add 'HKCU\Software\Wine\Drivers' /v Audio /d pulse /f
wineserver -w
python3 "$here/two-copies.py" "$app" "$tool" "$out"
