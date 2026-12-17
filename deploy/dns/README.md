# Relay DNS

This OpenTofu root owns only the two A and two AAAA records for the
operator relays. They must be DNS-only: clients speak directly to the
relays over HTTPS and QUIC. The account Worker is managed separately.

Use a Cloudflare API token with DNS edit permission for `wilk.dev` in
`CLOUDFLARE_API_TOKEN` and the zone ID in `TF_VAR_zone_id`. Never put the
token in a variable file or a command argument. Keep the same private
state directory across applications and VPS rebuilds. From this directory:

```sh
umask 077
state="${XDG_STATE_HOME:-$HOME/.local/state}/lalia/relay-dns"
mkdir -p "$state"
export TF_DATA_DIR="$state/data"
tofu init
tofu validate
tofu plan -state="$state/terraform.tfstate" -out="$state/relay.tfplan"
tofu show "$state/relay.tfplan"
```

On first installation expect exactly four creates. If records already
exist, check ownership and import them by ID before planning. Apply
only the reviewed plan with the same state path:

```sh
tofu apply -state="$state/terraform.tfstate" "$state/relay.tfplan"
```

Confirm both address families resolve to the intended hosts before
requesting certificates. Back up the state privately, outside Git.
On a rebuild, expect an address change to update the record in place.
If the provider proposes replacement, `prevent_destroy` will block it.
Check for a changed resource key or record type and reconcile the binding
with the existing Cloudflare record before planning again. A deliberate
delete and recreate needs a separately reviewed DNS change.
