# Two independent Discord collectors

Use two separate Ubuntu 24.04+ VPSes with systemd, `/usr/bin/python3` 3.11
or newer, current apt indexes and working clocks. Allow outbound DNS,
package downloads, Discord HTTPS and Gateway WSS. Use existing SSH and
sudo access for administration.
The collectors need no inbound port. Each keeps its own Ed25519 key,
SQLite spool and cursors; never clone initialized state between hosts.

## Controller and bootstrap

Use ansible-core 2.20+ and `pass` on the controller. Run from this
directory with the standard SSH connection plugin, remote file retention
off and no debug logging or session recording. Activation requires an
absolute, writable mode-0700 `ANSIBLE_LOCAL_TEMP`. Use a private runtime
directory for temporary copies, e.g. on a systemd login:

```sh
export ANSIBLE_LOCAL_TEMP="${XDG_RUNTIME_DIR:?}/lalia-ansible"
install -d -m 0700 "$ANSIBLE_LOCAL_TEMP"
```

Keep a mode-0600 YAML inventory **outside the checkout**. Replace the two
placeholders with distinct SSH hosts. Supply an absolute controller path
to a trusted `lalia-discord` executable for the target architecture and
its independently verified binary SHA-256. Use host variables for different
builds. Set `INVENTORY` to the private inventory path.

```yaml
discord_collectors:
  hosts:
    collector-a.invalid: {}
    collector-b.invalid: {}
  vars:
    discord_binary: "/absolute/path/to/lalia-discord"
    discord_sha256: "<64 lowercase hex digits>"
    discord_bootstrap: true
```

These checks run only on the controller and never invoke `pass`.
`--check` alone contacts hosts.

```sh
ansible-playbook -i "$INVENTORY" install.yml --syntax-check
ansible-playbook -i "$INVENTORY" install.yml --tags preflight
```

For the operator rollout, run `ansible-playbook -i "$INVENTORY" install.yml`.
Bootstrap installs the signer, collector, pinned virtual environment and
unit without enabling or starting it. It runs `init` as `lalia-discord`
only if `/var/lib/lalia-discord/bridge.key` is absent. An existing key
must pass `public`; bootstrap refuses a configured host.

In a private session on **each** VPS, inspect only the public half:

```sh
sudo -n -u lalia-discord /opt/lalia-discord/lalia-discord /var/lib/lalia-discord/bridge.key public
```

Verify the identities differ. Review the pilot scope with the founder
and obtain a separate grant for each public key as described in the
[bridge guide](../../bridge/README.md). Keep both grants on the designated
General writer. Neither VPS needs a member account or General keys.

## Activation and refresh

Prepare separate private JSON files on the controller, one per collector.
Use the same approved network genesis, guild and channel allowlist on both. Each
baseline is an **exclusive** initial REST cursor; use decimal ID strings.
Changing a baseline does not rewind a saved cursor.

Each fresh Gateway session checks the collected live rows again. Budget
roughly one history request per 100 messages in dense channels, plus
individual requests for missing messages. An interrupted sweep resumes
from a committed batch. Older receipts include display names in their
hashes; a changed name or metadata can cause one extra submission during
upgrade. Exact replays upgrade locally without a submission.

```json
{
  "genesis": "<64 lowercase hex digits>",
  "guild": "<guild ID>",
  "baselines": {"<channel ID>": "<message ID>"}
}
```

Keep each configuration in a nonempty, regular mode-0600 file outside the
checkout. Put the **bot** token in a dedicated controller password-store
entry: one printable ASCII line without spaces, metadata or `Bot ` prefix.
For the inbound pilot, grant the bot only **View Channel** and **Read Message History** in the
approved channels. Enable the privileged **Message Content** intent.
Use a different dedicated Ed25519 SSH identity
for each writer connection, separate from both signing identities. Only
reference the bare OpenSSH **public** key files by path in inventory.

**Wave 2 outbound setup (planned).** We want every channel
available for mirroring. Grant the sender bot **Manage Webhooks** at guild
level when deploying outbound support. Sending remains opt-in per channel.
The bot creates or reuses its own `Lalia` webhook. Do not provision
webhooks by hand or add webhook URLs to `pass`. See the
[sender transitions](../../bridge/README.md#outbound-delivery-wave-2).

For previously bootstrapped hosts keep the existing state and skip `init`.
Remove `discord_bootstrap` and `discord_token` from inventory. Retain the
binary path and digest and add the following inputs (host variables can
override the shared ones):

```yaml
discord_collectors:
  hosts:
    collector-a.invalid:
      discord_config: "/absolute/private/path/collector-a.json"
      discord_outbox_public_key: "/absolute/private/path/outbox-a.pub"
    collector-b.invalid:
      discord_config: "/absolute/private/path/collector-b.json"
      discord_outbox_public_key: "/absolute/private/path/outbox-b.pub"
  vars:
    discord_binary: "/absolute/path/to/lalia-discord"
    discord_sha256: "<64 lowercase hex digits>"
    discord_token_entry: "<password-store entry name>"
    discord_token_generation: 1
```

Repeat preflight, then the operator rollout. Ansible updates one host at a
time. On first activation it reads the entry with `pass show` on the
controller and atomically installs `/etc/lalia-discord/token` as root,
mode 0600, in a root-only 0700 directory. Private tasks suppress logs and
diffs. The token is plaintext on the VPS; protect disk snapshots and
backups accordingly. At every service start, systemd uses `LoadCredential`
to supply read-only runtime copies of `config` and `token`. The enabled
service starts at boot without access to the controller or `pass`, and
restarts after failures with backoff up to five minutes.

### Rotation and incident response

Reset the bot token in the Discord Developer Portal, update the dedicated
controller `pass` entry, increment `discord_token_generation` in inventory,
and rerun preflight and rollout for **both** hosts. Keep the new generation
in inventory. An unchanged selection reuses the installed token without
reading the password store. Changing the entry name also rotates the token.
Replace the public key file and rerun to replace SSH access;
end existing sessions separately. Changed service inputs trigger a restart;
an unchanged running service stays up. A replacement VPS needs its own
bootstrap, new signing grant and token installation.

If a collector is compromised, stop its pull and service, and **revoke
its signing key** using the founder's `network revoke-discord` procedure
in the [bridge guide](../../bridge/README.md). This invalidates historical
pages from that key too. Rotate the bot token on trusted hosts and grant a
fresh signing identity only after rebuilding the compromised collector.

On each host check `systemctl is-active lalia-discord.service` and
`sudo test -S /run/lalia-discord/outbox.sock`. A successful start alone
does not establish Gateway access or delivery. Verify a permitted pilot
message through each stream and the writer's storage receipt.

## Private outbox transport

Follow the [writer setup](../../bridge/README.md#running-the-pilot) and
verify both SSH host keys. Put each pin in a separate mode-0600
`LABEL.known_hosts` beside the corresponding private identity (see the
[home units](home/)). Run each pull from the repository root with
the matching mode-0600 private identity on the writer. It opens SSH with
**no remote command** and no SSH agent:

```sh
python3 -E -s -B bridge/writer.py pull "$LABEL" "lalia-outbox@$HOST" "$IDENTITY"
```

The root-owned `authorized_keys` forces `collector.py connect` and disables
forwarding, PTYs and user startup scripts. Reserve this account for that
one key; grant no other authentication paths or sudo rights. The
`lalia-outbox` group can traverse `/run/lalia-discord` (0750) and exchange
pages and receipts on `outbox.sock` (0660), but cannot replace the socket.
The signer is executable only by root and the collector group. Signing
state and the spool stay under `/var/lib/lalia-discord` (0700). Pair each
stream with its own grant. Keep stdio private and reconnect after restarts.

## Suspension and removal

To suspend, stop the writer pulls, stop and disable `lalia-discord.service`
on both hosts and pause activation runs. To remove the units, code,
transport access, configuration and bot credentials:

```sh
ansible-playbook -i "$INVENTORY" uninstall.yml -e '{"discord_uninstall":true}'
```

This preserves the collector account, signing key, SQLite spool and pending
deliveries. To **permanently erase** those too, explicitly include
`"discord_purge_state":true` in the same JSON object. Use JSON booleans,
not strings. Limit removal to a single host with `--limit` if needed.
The play leaves installed packages and the controller password store alone.
