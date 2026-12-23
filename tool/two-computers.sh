#!/bin/bash
# A trial on two Linux computers without the login. Makes one archive for each,
# with the app and a synthetic profile that already knows the other one:
#
#     tool/two-computers.sh APP.tar.gz LALIA_PROFILE_BINARY OUT
#
# Unpack each archive on its computer, then enter there, for Anna's:
#
#     lalia-anna/start            prints the line for the other computer
#     lalia-anna/start 192.0.2.7  starts, with the address the other one printed
#
# So two computers on the same network find each other and ask no relay. Each
# needs the address of the other one. Instead, `lalia-anna/start relays` goes
# through the relays on the Internet, without any address.
# Each profile holds the key of one device, so unpack each archive on one
# computer only and never start it twice.
set -eu
app=$(realpath "$1") profile=$(realpath "$2")
umask 077
mkdir "$3"
cd "$3"
mkdir lalia-anna lalia-ben
"$profile" create lalia-anna/profile Anna > network
"$profile" prepare lalia-ben/profile Ben @network > request
"$profile" admit lalia-anna/profile @request > join
"$profile" join lalia-ben/profile @join
for one in lalia-anna lalia-ben; do
    tar xzf "$app" -C $one
    [ $one = lalia-anna ] && other=lalia-ben || other=lalia-anna
    printf '#!/bin/sh\nother=%s\n' $other > $one/start
    cat >> $one/start <<'START'
here=$(cd "$(dirname "$0")" && pwd)
case $1 in
    relays) ;;
    "") # The address on the way out. This sends nothing.
        mine=$(ip -4 route get 192.0.2.1 | sed -n 's/.* src \([^ ]*\).*/\1/p')
        if [ -z "$mine" ]; then
            echo "This computer has no address on a network." >&2
            exit 1
        fi
        echo "Enter on the other computer:  $other/start $mine"
        exit ;;
    *) export LALIA_V2_LOCAL_ONLY=1 LALIA_V2_PORT=41001 LALIA_V2_PEER_PORTS="$1:41001" ;;
esac
LALIA_V2_PROFILE=$here/profile exec "$here/lalia/lalia"
START
    chmod 700 $one/start
    tar czf $one.tar.gz $one
    # The archive is now the only place with this key.
    rm -r $one
done
rm network request join
sha256sum lalia-*.tar.gz
