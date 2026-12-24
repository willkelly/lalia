# Two Iroh relays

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

## The binary

Both hosts run a patched `iroh-relay` **1.7.0-lalia**, which also has to run on
the computer that sets them up. The suffix tells the local access policy from
the stock relay; `/healthz` says `1.7.0`. `build` makes it from the published
crate, its Cargo.lock and the files here, and tests the policy. It ends with
the SHA-256 that `setup.mjs` wants. From the root of the repository:

```sh
guix time-machine -C channels.scm -- shell -m manifest.scm -- deploy/relay/build /PATH/iroh-relay-1.7.0.crate /NEW/FOLDER
```

## Order of the first setup

The relays ask the service about every device, so the service comes first. The
app knows public relays too and uses them while ours turn it away. So no state
below cuts anybody off, unless the public relays are down as well.

| After | relay1 | relay2 | The app meanwhile |
|---|---|---|---|
| (before) | its fixed list | its fixed list | a new network uses the public relays |
| 1. the service is live ([cloudflare](../../cloudflare/README.md)) | its fixed list | its fixed list | same |
| 2. `setup.mjs relay1.wilk.dev` | nobody: there is no network yet | its fixed list | same |
| 3. the founder has signed in | every device of the network | its fixed list | uses relay1 |
| 4. relay1 is checked, `setup.mjs relay2.wilk.dev` | every device of the network | every device of the network | uses both |

The other order is worse: the service before this one does not know the question,
so a relay that asks it lets nobody in. `setup.mjs` asks the service first and
refuses to go on in that case. If the service is out of order later, a relay
lets in every device that it has let in within the last seven days.

## Setting up, and the way back

`setup.mjs` takes the token of the relays from `pass`
(`lalia/relay-token`, made by `node keys.mjs`). It writes it into an inventory
with mode 0600 in a new folder of `$XDG_RUNTIME_DIR` and removes that folder when
ansible ends, also if that was stopped with Ctrl-C. Only a kill or a power cut
leaves it. The commands, in this folder, within
`guix shell node ansible-core openssh`, with the existing SSH setup and sudo:

```sh
node setup.mjs relay1.wilk.dev --binary /NEW/FOLDER/iroh-relay --sha256 SUM --check
node setup.mjs relay1.wilk.dev --binary /NEW/FOLDER/iroh-relay --sha256 SUM
node setup.mjs relay1.wilk.dev --back
```

| It says | Then |
|---|---|
| `relay1.wilk.dev asks the service now.` | done. The play has seen `/healthz` answer over trusted TLS |
| `... does not answer` | nothing was changed. Run the same command again |
| `... does not know this token` | nothing was changed. First the service |
| `The check of relay1.wilk.dev stopped` | nothing was changed. The lines above say why |
| `relay1.wilk.dev is not finished` | the connection was lost or a step failed. Run the same command again, or `--back`: both work from every point |

Before the first change the play keeps the binary, configuration, unit and
credential that ran before in `/etc/iroh-relay.before`, for root only, and never
writes there again. `--back` puts exactly these files back and starts them. It
needs neither the token nor the service. After it the old fixed list counts
again.

To see who is let in, from the root of the repository, in the build shell:

```sh
cargo run --locked -p lalia-node --example relay_probe https://relay1.wilk.dev
```

It asks with a new key that nobody has, so the answer must be `denied`. That a
device of the network is let in shows in Lalia on the founder's computer.

`tests/run IROH_RELAY RELAY_PROBE` goes through the whole table and the way back
with the real playbooks, in containers without a way out.

## Optional fair queuing on rebuild

`relay_fq` defaults to `false`. On a fresh VPS with `iproute2`, review the
egress interface and its queue tree with `ip link` and `tc qdisc show dev ens3`
(substitute the actual interface). To opt in, set the host's entry in the
inventory (`inventory()` in `setup.mjs`) for the rebuild only:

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

## What a run does

The play waits for the local listener, then checks `https://<hostname>/healthz`
from the controller. It requires trusted TLS, HTTP 200 without a redirect,
`status: ok` and `version: 1.7.0` before recording the revision. A failure stops
it; correct it and rerun.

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
For a new token, remove `lalia/relay-token` from `pass`, run `node keys.mjs`, put
the service live, then set up both relays again. Until a relay has the new token
it lets in only whom it knows from the last seven days. An existing link is
not rechecked. Peer membership checks apply separately to direct and
relayed traffic. HTTP probes and QAD remain public.

Check `systemctl status iroh-relay`, `journalctl -u iroh-relay` and `ss -lntu`
on each host (metrics only on `127.0.0.1:9090`). Verify trusted HTTPS at
`https://<hostname>/healthz` for each published address family, then test
an allowed relay-only connection and rejection of an unregistered endpoint.
In the metrics, `qad_incoming_error_total` also counts devices that hung up
because the other relay answered first. So errors at one relay are normal as
long as `qad_connections_total` grows at either of them.
An active unit or a successful health check alone does not prove admission.
