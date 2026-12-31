#!/bin/bash
# The bridge from the Discord server into the real network: bridge/IMPORT.md
# says it step by step. Only channels chosen with mirror.py send go to Discord.
#
#     tool/discord-bridge.sh PROGRAMS [history|saved FILE|files FOLDER|compare|lines|token]
#     tool/discord-bridge.sh PROGRAMS pack|unpack FILE|take-back|forget|run
#
# PROGRAMS is the folder with lalia-bridge. The first start asks for the server's
# number and the bot's token, keeps the bridge's key in pass, and lets the bridge
# into the network. Each later
# start goes on where the last one stopped. "history" brings the old messages from
# Discord and "saved" from a file in which they were saved earlier: both only with
# a copy of the bridge's key that can be read. "files", "compare", "lines" and
# "token" are as in discord-trial.sh.
set -eu
# Resolve both the script and its programs from where the caller stands.
unset CDPATH
programs=${1:?PROGRAMS is the folder with lalia-bridge} what=${2:-} saved=${3:-}
dir=${XDG_DATA_HOME:-$HOME/.local/share}/discord-bridge-lalia
mark="This folder was made by discord-bridge.sh. It has the key of the bridge: keep it."
here=$(cd "$(dirname "$0")/.." && pwd)
bridge=$here/bridge
python=$dir/python/bin/python
stop() {
    echo "$*" >&2
    exit 1
}
kept() { (cd "$here/cloudflare" && node keys.mjs --bridge "$dir" "$programs/lalia-bridge"); }
run() { "$python" -E -s -B "$bridge/mirror.py" "$@"; }

[[ $dir = /* ]] || stop "XDG_DATA_HOME must be a full path."
[[ $what =~ ^(|history|saved|files|compare|lines|token|pack|unpack|take-back|forget|run)$ ]] || stop "Unknown word: $what"
[[ $what != saved || -f $saved ]] || stop "After \"saved\" comes the file with the messages. There is none: $saved"
[[ $what != files || -d $saved ]] || stop "After \"files\" comes the folder with the saved files. There is none: $saved"
[ -x "$programs/lalia-bridge" ] || stop "There is no program lalia-bridge in $programs"
# It is also started from the folder cloudflare.
[[ $programs = /* ]] || programs=$PWD/$programs
umask 077
case $what in
    pack|unpack|take-back|forget)
        if [[ $what == unpack && $# == 3 && -f $saved && ! -e $dir && ! -L $dir ]]; then
            mkdir -p "$dir"
        fi
        exec python3 -EsB "$bridge/move.py" "$programs/lalia-bridge" "$dir" "${@:2}" ;;
esac
if [ ! -e "$dir" ] && [ ! -L "$dir" ]; then
    [ "$what" = "" ] || stop "Start the bridge once without a word. Then come back with \"$what\"."
    mkdir -p "$(dirname "$dir")"
    mkdir "$dir"
    echo "$mark" > "$dir/managed"
fi
unused="This folder was not made by this script, so it is not used: $dir"
[ -d "$dir" ] && [ ! -L "$dir" ] && [ -O "$dir" ] || stop "$unused"
exec 9<"$dir"
flock -n 9 || stop "Another bridge command is running. Stop it first."
note=$dir/managed
if [ ! -e "$note" ]; then note=$dir/mark; fi
[ -f "$note" ] && [ ! -L "$note" ] && [ "$(cat "$note")" = "$mark" ] || stop "$unused"
[ ! -e "$dir/service" ] && [ ! -e "$dir/person" ] ||
    stop "This folder has a throw-away network, so it is not used: $dir"
[ ! -e "$dir/bridge/identity.parked" ] || stop "This bridge has moved. Start it at the new place."
check_start() { python3 -EsB "$bridge/move.py" "$programs/lalia-bridge" "$dir" check-start "$@"; }
if [ -e "$dir/joined" ]; then
    [ -f "$dir/bridge/identity.cbor" ] || stop "The bridge identity is missing. Stay stopped."
    case $what in files) check_start "$saved" ;; saved) ;; *) check_start ;; esac
elif [ "$what" = run ]; then
    stop "The bridge is not in the network yet."
fi

if [ "$what" = lines ]; then
    [ -e "$dir/joined" ] || stop "The bridge is not in the network yet."
    run lines "$dir"
    exit
fi
echo "The bridge is in $dir"
echo "It writes to Discord only in channels chosen with the word send."
echo "Ctrl+C stops the bridge at any time, and the same command goes on later."
if [ ! -e "$dir/server" ]; then
    read -r -p "Discord server ID: " guild
fi
if [ "$what" = token ] || [ ! -e "$dir/token" ]; then
    read -r -s -p "Bot token (not shown): " token
    echo
    printf '%s\n' "$token" > "$dir/token"
    unset token
fi
if [ ! -e "$dir/joined" ] || [ ! -x "$python" ]; then
    if ! "$python" -c "import websockets" 2>/dev/null; then
        echo "The bridge needs the Python package websockets. It comes from pypi.org now, once."
        "$python" -m pip --version >/dev/null 2>&1 || python3 -m venv --clear "$dir/python"
        "$python" -m pip install -q --disable-pip-version-check --require-hashes \
            --only-binary=:all: -r "$bridge/requirements.txt"
    fi
fi
if [ ! -e "$dir/joined" ]; then
    # Every step can be repeated when it was interrupted.
    [ -e "$dir/server" ] || echo "$guild" | run setup "$dir"
    (cd "$here/cloudflare" && node keys.mjs --bridge-back "$dir" "$programs/lalia-bridge") ||
        stop "If the PIN or the touch came too late, start again. A new key would mean a second bridge, and there can be only one."
    line=$("$programs/lalia-bridge" prepare "$dir")
    # Before anybody can let it in: a bridge whose key is lost can't be replaced.
    echo "The key of the bridge goes into pass now, and is read back. Touch your key if it blinks."
    kept || stop "The bridge can't be let in without that copy. Start again when pass works."
    cat <<END

Now let the bridge into the network. In another terminal, in the folder
$here/cloudflare
give this command. It asks for your key:

    node founder.mjs --bridge $line

END
    read -r -p "Its answer (the line that begins with network-): " answer
    "$programs/lalia-bridge" join "$dir" "$answer"
    touch "$dir/joined"
    check_start
    echo "Old messages do not come yet. The word \"history\" or \"saved\" brings them later."
fi
if [ "$what" = history ] || [ "$what" = saved ]; then
    echo
    echo "Only this bridge can ever add something to a message that it wrote. So the old"
    echo "messages come only when pass has a copy of its key. That is looked at now."
    kept ||
        stop "The old messages do not come without that copy. Nothing was started."
    devices=$("$programs/lalia-bridge" devices "$dir") || stop "Nothing was started."
    echo
    echo "A device with an older Lalia shows \"Unsupported message\" for old messages until"
    echo "it is updated. These devices are in the network. Lalia does not tell its version"
    echo "to others yet, so it is unknown here:"
    while read -r code name; do
        echo "    $name  $code  version unknown"
    done <<< "$devices"
    read -r -p 'Type "yes" if the old messages may come now: ' answer
    [ "$answer" = yes ] || stop "Nothing was started."
fi
case $what in
saved | files) run "$what" "$dir" "$saved"; check_start ;;
history | compare) run "$what" "$dir" ;;
esac
exec "$python" -E -s -B "$bridge/mirror.py" run "$programs/lalia-bridge" "$dir"
