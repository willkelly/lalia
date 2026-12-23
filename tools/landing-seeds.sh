#!/usr/bin/env bash
# landing-seeds.sh SEED...: sync_peers and sync_reducers on each seed.
# Every test of sync_peers runs in its own process, because the tests of one
# process wait for one lock (worker::run). The output of all of them follows
# at the end, so that landing_tests.py can count.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT; export work
cargo test --offline --locked --release -p lalia-node --features test-support \
  --test sync_peers --test sync_reducers --no-run 2>&1 | tee "$work/build"
sed -n 's/.*(\(.*\/deps\/\(sync_[a-z]*\)-[0-9a-f]*\))/\2 \1/p' "$work/build" |
  while read -r name program; do cp "$program" "$work/$name"; done
export HEGEL_PHASES=generate HEGEL_DATABASE=disabled
one() {
  log=$work/$3-$1-${2//:/_}.log; mkdir "$log.tmp"; only=(--exact "$2"); [ "$2" != all ] || only=()
  HEGEL_SEED=$3 TMPDIR=$log.tmp "$work/$1" "${only[@]}" --test-threads=3 --nocapture > "$log" 2>&1 && r=0 || r=$?
  rm -rf "$log.tmp"; echo "RESULT $1 $2 $3 $r"; [ $r = 0 ]
}; export -f one
tests=$("$work/sync_peers" --list | sed -n 's/: test$//p')
code=0
# The long histories first.
for seed in "$@"; do echo "sync_reducers all $seed"; for t in $tests; do echo "sync_peers $t $seed"; done; done |
  awk '/commands_loss/{print;next}{rest=rest $0 "\n"}END{printf "%s",rest}' |
  (cd backend/node; xargs -P "${LANDING_PROCESSES:-14}" -I{} bash -c 'one {}') || code=1
for log in "$work"/*.log; do echo "FILE $(basename "$log")"; cat "$log"; done
exit $code
