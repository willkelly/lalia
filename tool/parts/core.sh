#!/bin/bash
# Whether the core of the app builds on this system, and its tests for the ways
# in which systems differ. See .github/workflows/part.yml.
set -euo pipefail
features=(--no-default-features --features bundled-sqlite)
case ${2:-all} in
    compile-upgrade)
        exec cargo test --release --locked -p lalia-api "${features[@]}" --test upgrade --no-run ;;
    upgrade) ;;
    all|except-upgrade) cargo build --release --locked -p lalia-api --lib "${features[@]}" ;;
    *) exit 64 ;;
esac
# The usual place for temporary files is hidden on a Mac, and Lalia shares nothing hidden.
if [ "$(uname -s)" = Darwin ]; then
    export TMPDIR=$PWD/target/temporary
    mkdir -p "$TMPDIR"
fi
groups=(folders::walk files::in_place files::give)
if [[ ${RUNNER_OS:-} != Windows && ${OS:-} != Windows_NT ]]; then
    cargo test --release --locked -p lalia-node --lib "${features[@]}" -- --nocapture --test-threads=1 \
        "${groups[@]}"
    exit
fi

# A missing filter is a successful Cargo run, even if every test was
# filtered out. Run each group separately and require an actual pass.
unset LALIA_V2_PORT LALIA_V2_PEER_PORTS
log=$(mktemp)
trap 'rm -f "$log"' EXIT
failed=0
check() {
    local package=$1 group=$2
    shift 2
    echo "Checking $package: $group"
    if ! cargo test --release --locked -p "$package" "${features[@]}" "$@" \
            -- --nocapture --test-threads=1 > "$log"; then
        failed=1
    elif ! grep -Eq '^test result: ok\. [1-9][0-9]* passed;' "$log"; then
        echo "FAILED: no passing tests for $package: $group" >&2
        failed=1
    fi
    cat "$log"
}
# The upgrade target signs two people in with an in-memory roster and
# checks their chats offline before reconnecting them on loopback.
if [[ ${2:-all} == upgrade ]]; then
    check lalia-api upgrade --test upgrade
    exit "$failed"
fi
for group in "${groups[@]}" only_local_drives_can_rely_on_notices \
        files::save::windows files::save::tests files::save::publish link_timer::sleep; do
    check lalia-node "$group" --lib "$group"
done
for group in writer_and_backup_inherit_local_access_rules ports_are_only_for_copies_without_relays \
        a_saved_draft_lives_until_its_own_message_is_saved a_note_through_the_app a_search_comes_in_answers; do
    check lalia-api "$group" --lib "$group"
done
if [[ ${2:-all} == all ]]; then
    check lalia-api upgrade --test upgrade
fi
check lalia-api file_pictures --test file_pictures
join=a_join_that_is_cut_off_still_tells_of_the_loss_that_it_found
check lalia-api "$join" --test profile_history "$join"
exit "$failed"
