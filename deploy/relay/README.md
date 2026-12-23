# Two Iroh relays (deployment draft)

Use two dedicated Ubuntu 26.04 VPSes with systemd, Python 3, current apt
indexes, working clocks and dual-stack sockets (`net.ipv6.bindv6only=0`).
Reserve the `iroh-relay` service name for systemd's dynamic user.

* Point **DNS-only** A/AAAA records for `relay1.wilk.dev` and
  `relay2.wilk.dev` directly at their respective VPSes. Publish only
  working address families. No proxy or upstream TLS termination.
* Check that TCP 443 reaches each relay for HTTPS/WSS. Keep TCP 80 free
  and publicly reachable for Certbot standalone HTTP-01 at issuance and
  renewal. Allow outbound DNS, apt and HTTPS. Public QUIC address discovery
  (QAD) on UDP 7842 is enabled by default; set `relay_qad: false` to disable
  it. QAD carries no relay traffic. Iroh's captive portal uses an ephemeral
  loopback port.
* The play sets no bandwidth caps and changes no DNS, firewall or sysctl
  settings. Queue management is opt-in for rebuilds only.

## Private inputs

Use ansible-core 2.20+ (`guix shell ansible-core`).
Supply the patched `iroh-relay` **1.7.0-lalia** executable, runnable
on the controller and both hosts. The CLI suffix distinguishes the
local HTTP access policy from stock; the server reports `1.7.0` on
`/healthz`. Build from a clean directory outside the checkout using
the published crate, its Cargo.lock and the files here. Set `RELAY`
to this directory and `CRATE` to the absolute path of the
`iroh-relay-1.7.0.crate` archive. With its dependencies cached:

```sh
set -eu
printf '%s  %s\n' 36c6094088fb626a7019c419a4fff6ee53d99aeab06146d3df173ec2c5e962aa "$CRATE" > SHA256SUMS
sha256sum --check SHA256SUMS
tar -xf "$CRATE"
cd iroh-relay-1.7.0
patch --fuzz=0 -p1 < "$RELAY/iroh-relay-1.7.0.patch"
cp "$RELAY/access.rs" src/
cargo test --frozen --features server --bin iroh-relay -- access::tests
cargo build --frozen --release --features server --bin iroh-relay
target/release/iroh-relay --version
```

Pin the resulting executable's independently verified
binary SHA-256, not the crate checksum. Keep a mode-0600 YAML inventory
outside the checkout; use existing SSH configuration and sudo access.
Replace every placeholder:

```yaml
relays:
  hosts:
    relay1.wilk.dev: {}
    relay2.wilk.dev: {}
  vars:
    relay_binary: "/absolute/path/to/iroh-relay"
    relay_sha256: "<64 lowercase hex digits>"
    relay_qad: true
    relay_http_token: "<64 random lowercase hex digits>"
```

Generate one independent 32-byte random bearer for the two relays. Keep
its lowercase hex encoding in the private inventory. Configure the
[Worker](../../cloudflare/README.md) with `RELAY_TOKEN_SHA256`, the lowercase
SHA-256 of those 64 ASCII characters without a newline. Only the digest
goes into the Worker build or unit. Systemd reads the bearer from a
root-only environment file. Never use a client key or account token.

## Optional fair queuing on rebuild

`relay_fq` defaults to `false`. On a fresh VPS with `iproute2`, review the
egress interface and its queue tree with `ip link` and `tc qdisc show dev ens3`
(substitute the actual interface). To opt in, set the host's entry in the
private inventory for the rebuild only:

```yaml
    relay1.wilk.dev:
      relay_fq: true
      relay_fq_interface: ens3
```

Use a YAML boolean and one explicit non-loopback primary name (1–15
lowercase ASCII letters, digits, `_` or `-`, starting with a letter).
The play and `iroh-relay-fq.service` at boot add `fq_codel` only for a
lone `pfifo_fast` or `noqueue` root with handle `0:`. An existing `fq` or
`fq_codel` root or an `mq` root with only `fq` or `fq_codel` leaves needs
no change. Other trees fail the play or boot-time guard without modifying
the queues. Verify with `tc qdisc show dev ens3` after installation and
reboot. Omit both inputs on routine refreshes; this skips management
without undoing the opt-in.

To undo, remove both inputs and run `systemctl disable iroh-relay-fq.service`
as root. Remove `/etc/systemd/system/iroh-relay-fq.service` and
`/usr/local/sbin/iroh-relay-fq`, then run `systemctl daemon-reload`.
Reboot during maintenance to restore the host's default queues and check
`tc qdisc show dev ens3` again.

## Operator run and refresh

From this directory, with `INVENTORY` set to the private file path:

```sh
ansible-playbook -i "$INVENTORY" install.yml --syntax-check
ansible-playbook -i "$INVENTORY" install.yml
```

The second command deploys to relay1 then relay2. On each run the play
waits for the local listener, then checks `https://<hostname>/healthz`
directly from the controller. It requires trusted TLS, HTTP 200 without a
redirect, `status: ok` and `version: 1.7.0` before recording the revision
or advancing. A failure stops the rollout; correct it and rerun.

An unchanged run keeps a healthy process running. A changed unit, binary
or config triggers a restart, disconnecting clients. Startup requires the
pinned binary and an intact read-only snapshot of `/etc/iroh-relay.toml`.

Iroh 1.7.0 requires a contact for built-in ACME. Instead, on a fresh VPS
the play accepts the Let's Encrypt subscriber agreement and registers
**without email** using Ubuntu's Certbot. Preserve `/etc/letsencrypt`
privately. Existing lineages skip issuance; `certbot.timer` renews them.
The deploy hook restarts only a running relay for its renewed lineage.
Systemd passes the chain and key as read-only credentials to Iroh's
`Manual` TLS mode. Monitor certificate expiry and renewal failures on
both hosts; check `certbot renew --dry-run` after setup.

Each new authenticated relay v3 connection checks
`https://auth.wilk.dev/relay-auth` once, with a two-second deadline.
The Worker echoes the endpoint in `X-Lalia-Endpoint` on a registration
decision. A live denial evicts that endpoint. Without a valid decision
(including a timeout, 5xx or edge challenge), require a positive decision from the past seven days
on this host. Fallback does not renew it. The cache holds public IDs and
timestamps in the service's private `/var/lib/iroh-relay/confirmed.json`;
never distribute it between hosts. A device revoked during an outage may
still reach a relay until its next live decision or expiry.
Registration or removal needs no inventory refresh.
Rotation requires updating the Worker
digest and both relays; expect a denial interval. An existing link is
not rechecked. Peer membership checks apply separately to direct and
relayed traffic. HTTP probes and QAD remain public.

Check `systemctl status iroh-relay`, `journalctl -u iroh-relay` and `ss -lntu`
on each host (metrics only on `127.0.0.1:9090`). Verify trusted HTTPS at
`https://<hostname>/healthz` for each published address family, then test
an allowed relay-only connection and rejection of an unregistered endpoint.
An active unit or a successful health check alone does not prove admission.
From a controller with outbound UDP and HTTPS, run the following from
the repository root to verify QAD and explicit rejection at both hosts:

```sh
cargo test --frozen -p lalia --test operator_relays -- --ignored
```

For the positive check, run two authorized, connected profiles with
`LALIA_RELAY=https://relay1.wilk.dev/ LALIA_RELAY_ONLY=1` and verify
that each shows the other as relayed. Repeat with `relay2.wilk.dev`.
