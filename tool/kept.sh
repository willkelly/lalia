#!/bin/bash
# Runs SCRIPT, which builds libraries into PREFIX, or takes what it built before:
#
#     tool/kept.sh SCRIPT PREFIX [ARGUMENT...]
#
# Only with LALIA_KEPT, a folder that outlives the build. Without it, as on GitHub
# and for a release, this is SCRIPT and nothing else.
#
# What is kept has the hash of everything it is made of in its name: SCRIPT with its
# versions and checksums, the files in its line "Made of", PREFIX, the arguments, the
# image and every installed package. SCRIPT runs with only these files and only the
# programs of the packages, so what is missing in that line fails instead of being
# overlooked.
set -euo pipefail
script=$1 prefix=$(realpath -m "$2")
shift 2
[ -n "${LALIA_KEPT:-}" ] || exec "$script" "$prefix" "$@"
parts=($(sed -n 's/^# Made of: //p' "$script"))
[ ${#parts[@]} -gt 0 ] || { echo "FAILED: $script does not say what it is made of" >&2; exit 1; }
[ -d "$LALIA_KEPT" ] || { echo "FAILED: there is no folder $LALIA_KEPT" >&2; exit 1; }
[ ! -e "$prefix" ] || { echo "FAILED: $prefix is there already" >&2; exit 1; }
packages=$(dpkg-query -W)
key=$({ printf '%s\n' "$script" "$prefix" "$@" "image ${LALIA_IMAGE:-}" "$packages"
    sha256sum "$0" "$script" "${parts[@]}"; } | sha256sum | cut -c1-64)
kept=$LALIA_KEPT/lalia-kept-$(basename "$script" .sh)-$key
mkdir -p "$prefix"
if [ -e "$kept" ] && ! (cd "$kept" && sha256sum --check --quiet sum); then
    echo "DAMAGED, so it is built again: $kept"
    rm -rf "$kept"
fi
if [ -e "$kept" ]; then
    tar xf "$kept/built.tar" -C "$prefix"
    touch "$kept"
    echo "KEPT: $script, ${key::12}, taken in $SECONDS s"
    exit
fi
new=$(mktemp -d "$LALIA_KEPT/lalia-kept-new-XXXXXX") from=$(mktemp -d)
trap 'rm -rf "$new" "$from"' EXIT
cp --parents "$script" "${parts[@]}" "$from"
(cd "$from" && env -i HOME="$HOME" PATH=/usr/sbin:/usr/bin:/sbin:/bin "$script" "$prefix" "$@")
tar cf "$new/built.tar" -C "$prefix" .
(cd "$new" && sha256sum built.tar > sum)
# The folder belongs to somebody outside of the container.
chmod 755 "$new"
chown -R --reference="$LALIA_KEPT" "$new"
# Another build may have been faster. Then its result stays.
mv -T "$new" "$kept" 2>/dev/null || [ -e "$kept/built.tar" ]
# Only our own, whatever else is in there.
find "$LALIA_KEPT" -mindepth 1 -maxdepth 1 -type d -name 'lalia-kept-*' -mtime +14 -exec rm -rf {} +
echo "BUILT AND KEPT: $script, ${key::12}, in $SECONDS s"
