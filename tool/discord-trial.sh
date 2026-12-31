#!/bin/bash
# A Discord server, live in Lalia, for its owner alone: step 2 of
# doc/design/bridge.md. It chooses no channel to send to Discord.
#
#     tool/discord-trial.sh BUNDLE PROGRAMS [saved FILE|files FOLDER|token|history|compare|lines|forget]
#
# BUNDLE is the built app, PROGRAMS the folder with lalia-bridge, from the same
# version of the core as the app: otherwise the app stays "Offline". The first
# start asks for the server's number and the bot's token, and makes a new
# network that uses only 127.0.0.1. A second start goes on where the first one
# stopped. "saved" takes the old messages from a file in which they were saved
# earlier; a new trial then asks for nothing and never asks Discord. "files"
# gives the files of old messages from the folder in which they were saved. "token"
# asks for another token first, "history" brings the old messages from Discord,
# "compare" looks once more for old edits, "lines" names some messages that
# Lalia cannot show, and "forget" deletes everything that the trial has saved.
set -eu
bundle=$1 programs=$2 what=${3:-} saved=${4:-}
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
[[ $what = "" || $what = saved || $what = files || $what = token || $what = history || $what = compare ||
    $what = lines || $what = forget ]] || stop "Unknown word: $what"
[[ $what != saved || -f $saved ]] || stop "After \"saved\" comes the file with the messages. There is none: $saved"
[[ $what != files || -d $saved ]] || stop "After \"files\" comes the folder with the saved files. There is none: $saved"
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
A Discord server in Lalia, for you alone. Only channels chosen with
mirror.py send would go to Discord, and this trial chooses none.
All of it is in $dir
The word "forget" after this command deletes that folder.

Every channel that the bot can read appears in the window, an empty or private
one too, and a voice channel as a text channel. Messages from before the bridge
first saw a channel come only if you ask for them (see below). Threads stand in
their channel, as replies, and so do private threads that the bot was invited
to.

A message shows who wrote it on Discord. One that Lalia cannot show leaves a
line in its place. If there are many, the bridge stops for a look before it
writes them, and says so.

What the bot needs on Discord, and why:
  Message Content Intent    Without it, Discord sends messages without text.
  View Channel              Only channels with this right come to Lalia.
  Read Message History      Without it, old messages are missing, and those from
                            while this was closed. If so, it is said below.
  Manage Threads            Only if you want private threads to which nobody
                            invited the bot. Leave it off otherwise.
Give it nothing else. This trial only reads, so it needs neither Send Messages
nor Manage Webhooks nor Manage Channels, and never Administrator.

To end:              close the window, or press Ctrl+C here.
To go on later:      give the same command again.
For old messages:    the same command with "history" after it, once, or with
                     "saved" and the file in which they were saved earlier.
                     Close this first. What was deleted or edited on Discord
                     after the file was made is found by a comparison at the end.
For their files:     the same command with "files" and the folder in which they
                     were saved. They stay there, and nothing is written there.
For old edits:       the same command with "compare" after it. A start looks only
                     for those of the last 14 days that were missed.
For those lines:     the same command with the word "lines" after it. It prints
                     where some of them are on Discord, and starts nothing.
For another token:   the same command with the word "token" after it.
To delete all:       the same command with the word "forget" after it. The
                     messages, the keys and the bot token are only in the folder
                     named above. The file after "saved" is never changed.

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
if [ "$what" = lines ]; then
    [ -e "$dir/ready" ] || stop "Nothing is saved yet."
    exec "$python" -E -s -B "$bridge/mirror.py" lines "$dir"
fi
# A trial that began with a saved file has no token until somebody gives one.
if [ ! -e "$dir/ready" ] && [ "$what" != saved ]; then
    read -r -p "Discord server ID: " guild
fi
if [ "$what" = token ] || { [ "$what" != saved ] && [ ! -e "$dir/saved" ] &&
    { [ ! -e "$dir/ready" ] || [ ! -e "$dir/token" ]; }; }; then
    read -r -s -p "Bot token (not shown): " token
    echo
    printf '%s\n' "$token" > "$dir/token"
    unset token
fi
if [ ! -e "$dir/ready" ]; then
    # Every step can be repeated when it was interrupted.
    echo "A new trial needs the Python package websockets. It comes from pypi.org now, once."
    "$python" -m pip --version >/dev/null 2>&1 || python3 -m venv --clear "$dir/python"
    "$python" -m pip install -q --disable-pip-version-check --require-hashes \
        --only-binary=:all: -r "$bridge/requirements.txt"
    rm -f "$dir/server"
    [ "$what" = saved ] || echo "$guild" | "$python" -E -s -B "$bridge/mirror.py" setup "$dir"
    [ "$what" != saved ] || "$python" -E -s -B "$bridge/mirror.py" saved "$dir" "$saved"
    "$programs/lalia-bridge" found "$dir" Me
    touch "$dir/ready"
elif [ "$what" = saved ]; then
    "$python" -E -s -B "$bridge/mirror.py" saved "$dir" "$saved"
fi
[ "$what" != files ] || "$python" -E -s -B "$bridge/mirror.py" files "$dir" "$saved"
[[ $what != history && $what != compare ]] || "$python" -E -s -B "$bridge/mirror.py" "$what" "$dir"
if [ -e "$dir/token" ]; then
    echo "The bridge now reads from Discord, with the token that is saved."
else
    echo "Without Discord: everything comes from the saved file."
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
