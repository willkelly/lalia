# Call forwarders

One `lalia-forward` on each of the two Ubuntu 26.04 x86-64 relay hosts.
Reserve its dynamic user name and UDP 443 on both address families.
Keep the existing TCP relay, its token file and the sign-in service in
place. These plays change neither the relay nor the firewall.

A forwarder admits only the devices that the sign-in service names as
members, as the relay does. It copies encrypted packets of a call to the
members who listen or watch, and holds no key to them. It sees the public
keys and addresses of those devices, who sends to whom, when and how much.

## Build and check

From the repository root with the locked Cargo sources available:

```sh
guix time-machine -C channels.scm -- shell -m manifest.scm binutils -- deploy/forward/build /NEW/FOLDER
deploy/forward/tests/run /NEW/FOLDER/lalia-forward
```

`build` prints the shared library requirements and SHA-256. Keep this
binary and digest together. Use that same file on both hosts.

`tests/run` builds an Ubuntu image, then boots systemd with only loopback
and a temporary HTTPS authority. It runs the plays with a local inventory,
including a bad digest, a wrong bearer, a repeat installation, a known
member on IPv4 and IPv6, an unavailable authority, revocation, a second
build and both kinds of rollback. No host key or token is needed.

## Install

Use the `relays` inventory group containing just `relay1.wilk.dev` and
`relay2.wilk.dev`. The operator runs this after notifying the owner:

```sh
ansible-playbook -i INVENTORY deploy/forward/install.yml \
  -e forward_binary=/NEW/FOLDER/lalia-forward -e forward_sha256=HEX_DIGEST
```

The play checks both inputs, then changes one host at a time. It generates
`/etc/lalia-forward/host.key` on that host once. Never copy it. The unit
verifies its executable on each start and takes read-only snapshots of the
key and `/etc/iroh-relay.env` through `LoadCredential`. Reapply the play
after a relay token rotation. A separate private state directory holds
`confirmed.json`. Keep it through restarts and rollback.

`READY=1` follows both successful binds. A probe then pins the public
identity, connects over both loopback addresses and expects explicit
denials for fresh random devices. A denial alone could mean the authority
was down. The play also requires the startup record and no admission
errors in the journal of this same invocation. If the authority was down,
restore connectivity, restart `lalia-forward.service` and rerun the play.
This check covers the local sockets and admission path. Check external UDP
reachability separately during the operator's real call trial.

Take only the two public IDs from the output. Put them one per line in
`backend/node/src/voice/forward/operators.txt`, relay1 first. A release
pack rejects the two development IDs. Keep each host's identity across
upgrades: installed clients pin it.

## Roll back

Pass the digest of the build being removed. The play checks that it is
the installed revision before stopping it. It restores and tests the
previous unit and executable, or disables and removes the unit if there
was none before. Use `--limit` for a partially completed rollout.

```sh
ansible-playbook -i INVENTORY deploy/forward/back.yml -e forward_sha256=HEX_DIGEST
```

The first installation of each digest saves its predecessor under
`/etc/lalia-forward/before-HEX_DIGEST`. Reapplying that build leaves the
saved unit alone. Retain the executables in `/usr/local/lib/lalia-forward/`
as long as a current or saved unit names them.
