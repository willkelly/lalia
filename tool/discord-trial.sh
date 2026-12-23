#!/bin/bash
# A Discord server, live in Lalia, for its owner alone: step 2 of
# doc/design/bridge.md. Nothing is sent to Discord.
#
#     tool/discord-trial.sh BUNDLE PROGRAMS [token|forget]
#
# BUNDLE is the built app, PROGRAMS the folder with lalia-bridge, from the same
# version of the core as the app: otherwise the app stays "Offline". The first
# start asks for the server's number and the bot's token, and makes a new
# network that uses only 127.0.0.1. A second start goes on where the first one
# stopped. "token" asks for another token first, and "forget" deletes
# everything that the trial has saved.
set -eu
bundle=$1 programs=$2 what=${3:-}
# The name does not begin with "lalia", like the folder of the real profile.
dir=${XDG_DATA_HOME:-$HOME/.local/share}/discord-trial-lalia
unknown="This script did not make it; an earlier copy of it may have. If you only
used it for this trial, delete it by hand, and then start again: $dir"
mark="This folder was made by discord-trial.sh, which may delete it."
bridge=$(cd "$(dirname "$0")/../bridge" && pwd)
python=$dir/python/bin/python
stop() {
    echo "$*" >&2
    exit 1
}
ours() { [ -d "$dir" ] && [ ! -L "$dir" ] && [ -O "$dir" ] && [ -f "$dir/mark" ] &&
    [ ! -L "$dir/mark" ] && [ "$(cat "$dir/mark")" = "$mark" ]; }

[[ $dir = /* ]] || stop "XDG_DATA_HOME must be a full path."
[[ $what = "" || $what = token || $what = forget ]] || stop "Unknown word: $what"
command -v ss >/dev/null || stop "The program ss (package iproute) is needed to find free ports."
for port in 41011 41012; do
    held=$(ss -Hlunp "sport = :$port")
    [ -n "$held" ] || continue
    by="another program"
    [[ ! $held =~ \(\"([^\"]+)\",pid=([0-9]+) ]] ||
        by="${BASH_REMATCH[1]}, process ${BASH_REMATCH[2]}"
    stop "Port $port of this computer is taken ($by). Close that first."
done
if [ "$what" = forget ]; then
    [ -e "$dir" ] || [ -L "$dir" ] || stop "Nothing is saved: there is no $dir."
    ours || stop "Nothing was deleted. $unknown"
    echo "This deletes the folder $dir"
    echo "with the trial's messages, keys and bot token. Discord keeps everything."
    read -r -p 'Type "forget" to delete it: ' answer
    [ "$answer" = forget ] || stop "Nothing was deleted."
    rm -rf --one-file-system -- "$dir"
    echo "Deleted."
    exit
fi
cat <<END
A Discord server in Lalia, for you alone. Nothing is sent to Discord.

Every channel that the bot can read appears in the window with its first new
message, a private one too, and a voice channel as a text channel. Messages
from before the bridge first saw a channel are not there. Threads stand in
their channel, as replies. Private threads are left out.

Every message is by "<Unnamed member>": the bridge wrote it, and the bridge is
a device that belongs to no member. Who wrote it on Discord stands at the start
of the text. Until the next version, every reply says "Original message
unavailable", also when the original stands above it.

The bot needs Message Content Intent, and in each channel the rights "View
Channel" and "Read Message History". Without the last one, old messages are
missing; if so, it is said below.

To end:              close the window, or press Ctrl+C here.
To go on later:      give the same command again.
For another token:   the same command with the word "token" after it.
To delete all:       the same command with the word "forget" after it. The
                     messages, the keys and the bot token are only in
                     $dir

END
umask 077
if [ ! -e "$dir" ] && [ ! -L "$dir" ]; then
    mkdir -p "$(dirname "$dir")"
    mkdir "$dir"
    echo "$mark" > "$dir/mark"
fi
ours || stop "The folder for the trial is not used. $unknown"
[ ! -e "$dir/ready" ] || [ -e "$dir/server" ] ||
    stop "The saved trial has only one channel, from an earlier version, and cannot
go on with this one. Give the same command with the word \"forget\" after it, and
then start again."
if [ ! -e "$dir/ready" ]; then
    read -r -p "Discord server ID: " guild
fi
if [ ! -e "$dir/ready" ] || [ ! -e "$dir/token" ] || [ "$what" = token ]; then
    read -r -s -p "Bot token (not shown): " token
    echo
    printf '%s\n' "$token" > "$dir/token"
    unset token
fi
if [ ! -e "$dir/ready" ]; then
    # Every step can be repeated when it was interrupted.
    "$python" -m pip --version >/dev/null 2>&1 || python3 -m venv --clear "$dir/python"
    "$python" -m pip install -q --disable-pip-version-check --require-hashes \
        --only-binary=:all: -r "$bridge/requirements.txt"
    rm -f "$dir/server"
    echo "$guild" | "$python" -E -s -B "$bridge/mirror.py" setup "$dir"
    "$programs/lalia-bridge" found "$dir" Me
    touch "$dir/ready"
fi
export LALIA_V2_LOCAL_ONLY=1
# Each gets a group of its own, so that one Ctrl+C asks it only once.
set -m
LALIA_V2_PROFILE=$dir/person LALIA_V2_PORT=41011 LALIA_V2_PEER_PORTS=41012 "$bundle/lalia" &
app=$!
LALIA_V2_PORT=41012 LALIA_V2_PEER_PORTS=41011 \
    "$python" -E -s -B "$bridge/mirror.py" run "$programs/lalia-bridge" "$dir" 2> "$dir/reason" &
mirror=$!
set +m
trap 'kill -TERM "$app" 2>/dev/null || true' INT TERM HUP
# A signal to this script ends a wait too, with the app still closing.
while kill -0 "$app" 2>/dev/null && kill -0 "$mirror" 2>/dev/null; do
    wait -n "$app" "$mirror" || true
done
if kill -0 "$app" 2>/dev/null; then
    # A window that gets no more messages must not look as if it did.
    kill -TERM "$app" 2>/dev/null || true
    while kill -0 "$app" 2>/dev/null; do wait "$app" || true; done
    printf '\nThe bridge has stopped, so the window was closed: %s\n' "$(cat "$dir/reason")" >&2
    exit 1
fi
# Its driver saves what it has and ends when nobody writes to it any more.
kill -TERM "$mirror" 2>/dev/null || true
wait "$mirror" || true
