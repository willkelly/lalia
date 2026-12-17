# Home writer for the Discord pilot

Run these systemd **user** units on one trusted Linux machine under one
account. The writer runs one `lalia-peer` on an existing, enrolled, writable
General profile. Stop any other driver or desktop using it. Never run a second
writer, even on another device. See the [pilot limits and grant
procedure](../../../bridge/README.md) and [collector setup](../README.md).

## Offline check and install

Use systemd 254+, `/usr/bin/python3` 3.11+, `/usr/bin/ssh` (OpenSSH) and the standard user
unit and runtime directories. From the repository root, this checks the units
without installing or starting them, opening a profile or contacting either
collector:

```sh
systemd-analyze --user --generators=no verify \
  deploy/discord/home/lalia-discord-writer.service \
  deploy/discord/home/lalia-discord-pull@.service
```

For installation, as the writer user, set `PEER` to a trusted, verified
`lalia-peer` executable from the matching build. Only two Python modules
are needed here. Run the following with the services stopped:

```sh
umask 077
code="$HOME/.local/share/lalia/discord-writer"
config="$HOME/.config/lalia/discord-writer"
units="$HOME/.config/systemd/user"
install -d -m 0700 "$code" "$config"
mkdir -p "$units"
install -m 0700 "${PEER:?set PEER}" "$code/lalia-peer"
install -m 0600 bridge/writer.py bridge/delivery.py "$code/"
install -m 0600 deploy/discord/home/*.service "$units/"
```

## Private configuration

Create these regular files in `$config` as the writer user, **mode 0600**.
Keep the actual files, grants, hostnames and keys outside the checkout.

* `writer.json`: replace the placeholders with literal absolute paths
  (no `~`, `$HOME` or `%h` expansion) and each collector's own lowercase
  hex `authorization` from the founder. Check that the profile directory
  already contains the intended `network.json` before starting.

  ```json
  {
    "peer": "/absolute/home/.local/share/lalia/discord-writer/lalia-peer",
    "profile": "/absolute/private/path/to/network-profile",
    "authorizations": {
      "a": "<grant for collector a>",
      "b": "<grant for collector b>"
    }
  }
  ```

* `a.env`: one line `COLLECTOR_HOST=collector-a.invalid`.
* `b.env`: one line `COLLECTOR_HOST=collector-b.invalid`.
  Replace each example with the corresponding lowercase DNS name or IPv4
  address only. The unit supplies `lalia-outbox@`. Hostnames and key paths
  are visible in process arguments; never put secrets in the `.env` files.
* `a.key` and `b.key`: distinct dedicated SSH private identities. Provision
  each public half only for the matching collector's forced outbox command
  as `lalia-outbox`. Never use an administrator's login or key. No bot
  token or collector signing key belongs here.

* `a.known_hosts` and `b.known_hosts`: independently verified OpenSSH
  host-key entries, each naming only the corresponding exact destination.
  The pull uses only its own file and disables automatic key updates.

Strict host checking
and batch mode require trust and authentication to work without prompts.
For unattended operation the keys must be usable at boot without a desktop,
agent or interactive unlock. Use real destinations, not SSH aliases. The
client sets a connect timeout and server-alive probes directly. On
each VPS configure SSH client-alive probes for the transport login too
(e.g. `ClientAliveInterval 30`, `ClientAliveCountMax 3`) so a half-open
connection releases the collector's single outbox after network loss.

## Activate and verify (live operator steps)

For startup before login and continued operation after logout, arrange
`loginctl enable-linger "$USER"` with the administrator. The home directory,
units, keys and profile must be mounted and unlocked at boot. Without
lingering, enabling a user unit alone does not guarantee boot availability.

```sh
loginctl show-user "$USER" -p Linger
systemctl --user daemon-reload
systemctl --user enable --now lalia-discord-writer.service
systemctl --user is-enabled lalia-discord-writer.service
systemctl --user status lalia-discord-writer.service \
  lalia-discord-pull@a.service lalia-discord-pull@b.service
stat -c '%U %a %F %n' "$XDG_RUNTIME_DIR/lalia-discord" \
  "$XDG_RUNTIME_DIR/lalia-discord/a" "$XDG_RUNTIME_DIR/lalia-discord/b"
```

Enable only the writer. It starts both pulls; each starts after the writer
and stops before it. Only the writer owns the runtime directory. Expect
the same user, directory mode 0700 and two sockets with no group or other
access. The writer signals readiness after opening its network profile
and listening on both sockets. A closed connection or an exited writer
restarts with a delay increasing from two seconds to a minute, without
a start-rate cutoff. A failed pull does not restart the writer or its sibling.

Check both streams with an approved pilot message. Confirm each collector
clears its pending revision after a storage receipt and General shows one
copy. An active unit alone proves neither storage nor replication. During
a maintenance check, restart just `lalia-discord-pull@a.service` and verify
the other connection stays up. Verify automatic recovery after a writer
restart and after reboot without relying on an interactive login.

If `systemctl --user status lalia-discord-writer.service` reports
“Waiting for another General device to confirm storage”, bring another
authorized General device online. Both outboxes retain pending revisions
while the writer waits. The collectors can keep collecting in the meantime.

## Maintenance and failures

* Inspect `journalctl --user -u 'lalia-discord-*.service'` privately.
  Persistent writer failures: check file modes, paths,
  grants, exclusive profile access, read-only state and free space. For one
  failing stream check label, host, key, verified host key, forced command,
  remote service and outbox. Investigate host-key changes independently.
  Pending revisions survive missing receipts; never clear the spool to retry.
* For a host or identity change, restart only the affected pull, e.g.
  `systemctl --user restart lalia-discord-pull@a.service`. For a grant change
  or upgrade, `systemctl --user stop lalia-discord-writer.service` stops
  both pulls too. Preserve private configuration and profile state. For an
  upgrade repeat the offline check and install with matching code and binary.
  Run `systemctl --user daemon-reload`, then
  `systemctl --user start lalia-discord-writer.service` and repeat verification.
* For permanent shutdown use `systemctl --user disable --now
  lalia-discord-writer.service`. Check all three units are inactive before
  opening the profile elsewhere. Collectors continue spooling until
  separately stopped. Linger affects all this user's services.
