# The service at auth.wilk.dev

It decides who may join the network, signs the roster, and tells the relays
which devices are in it. States, refusals and attacks are tables in
doc/design/membership.md, section 2.

| File | |
|---|---|
| `worker.mjs` | the addresses, the sign-in with Discord, the relays' question |
| `network.mjs` | the one object that keeps the roster and the open sign-ins, and signs |
| `rules.wasm`, `notices.mjs` | the rules, built from `backend/service`, and the licences of the packages in them; not in git |
| `first.mjs` | the same service with the empty classes of the one before it |
| `look.mjs` | reads what is live, changes nothing |
| `keys.mjs` | makes the keys of the network, once |
| `deploy.mjs` | puts this version live |

## Checks

    npm ci
    ../tool/service-rules --test
    npm test

The tests run the service on Cloudflare's own runtime with a made-up Discord,
and the deployment with the real tool `cf` against an account in memory. They
contact nobody. `SEED` and `RUNS` choose the histories.

## Deploying

First `npm ci`. Sign the tool in once with `(p=$PWD; cd / && $p/node_modules/.bin/cf auth login)`:
in this folder it would ask for the settings of a deployment. Then, in this
folder, each only if the one before ended well:

1. `node look.mjs` reads what is live. It must end with "nothing stands out".
2. `node keys.mjs` makes the keys and keeps them in `pass` as
   `lalia/network-keys`, and says how to make a second copy. The entry stays
   encrypted, so the GPG key needs a copy too. **Whoever loses these keys has to
   make a new network with everybody.**
3. `node deploy.mjs --founder DISCORD_ID` replaces the live service, whatever it
   was, under the same name and address. The ID is that of the person who makes
   the network. All other settings, also the relays' check value, come from the
   version that is live, and the Discord secret stays at Cloudflare. It asks
   whether the keys have a second copy before it goes on. **There is no
   way back to the old service after this.** From the moment you make the new
   network, your relays turn away every device of the old one. Later versions need only
   `node deploy.mjs`.
4. `node deploy.mjs --delete-old-data` lists what the old service left (its
   objects, its database, its secrets), asks, and deletes exactly that.

`--check` with the last two stops before anything changes. Each can be repeated.
If one stops, it says what is live now and what to do.

Is the Discord secret gone, make a new one in Discord's developer portal
(OAuth2, Reset Secret), save it with `pass insert lalia/discord-client-secret`,
and add `--discord-secret-from-pass` to step 3. Discord must have
`https://auth.wilk.dev/api/auth/callback/discord` as a redirect.

The keys never lie in a file of their own, except for the moment of the first
upload: then they are in the user's runtime folder, readable only by that user.
Later uploads leave the secrets at Cloudflare as they are. Is one of them wrong
there, delete it with
`(p=$PWD; cd / && $p/node_modules/.bin/cf workers secrets delete NAME --worker=lalia-registration)`,
and `node deploy.mjs` sends it again from `pass`.
