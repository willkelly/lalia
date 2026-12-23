#!/bin/bash
# Two copies of the app on this computer that write to each other. They use
# only 127.0.0.1, never a relay.
#
#     tool/two-windows.sh BUNDLE LALIA_PROFILE_BINARY DIR
#
# DIR keeps the two synthetic profiles, so a second start is a restart; remove
# it to begin anew. Ctrl+C closes both windows. Closing one leaves the other.
set -eu
bundle=$1 profile=$2 dir=$3
umask 077
if [ ! -e "$dir/joined" ]; then
    # Every step can be repeated when it was interrupted.
    mkdir -p "$dir"
    "$profile" create "$dir/a" Alice > "$dir/network"
    "$profile" prepare "$dir/b" Bob "@$dir/network" > "$dir/request"
    "$profile" admit "$dir/a" "@$dir/request" > "$dir/join"
    "$profile" join "$dir/b" "@$dir/join"
    touch "$dir/joined"
fi
copy() {
    LALIA_V2_PROFILE=$dir/$1 LALIA_V2_LOCAL_ONLY=1 \
        LALIA_V2_PORT=$2 LALIA_V2_PEER_PORTS=$3 \
        exec "$bundle/lalia"
}
# Each copy gets a group of its own, so that one Ctrl+C asks it only once.
set -m
copy a 41001 41002 & pids=($!)
copy b 41002 41001 & pids+=($!)
set +m
end() { [ "${#pids[@]}" -eq 0 ] || kill -TERM "${pids[@]}" 2>/dev/null || true; }
trap end INT TERM HUP
status=0
while [ "${#pids[@]}" -gt 0 ]; do
    code=0
    wait -n || code=$?
    # A signal to this script ends the wait too, with both still running.
    left=()
    for pid in "${pids[@]}"; do
        if kill -0 "$pid" 2>/dev/null; then left+=("$pid"); fi
    done
    [ "${#left[@]}" -lt "${#pids[@]}" ] || continue
    pids=("${left[@]}")
    # A copy that failed takes the other with it.
    if [ "$code" -ne 0 ]; then status=$code; end; fi
done
exit "$status"
