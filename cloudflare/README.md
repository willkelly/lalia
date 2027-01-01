# Sign-in service

The service uses Discord for sign-in. It decides who may join the network,
signs the roster and tells the relays which devices are in it. Signing in
doesn't require the [Discord bridge](../bridge/README.md).

| File | |
|---|---|
| `worker.mjs` | the addresses, the sign-in with Discord, the relays' question |
| `downloads.mjs` | the page with the finished apps, for people with the role |
| `publish.mjs` | puts a release into the bucket of that page |
| `network.mjs` | the one object that keeps the roster and the open sign-ins, and signs |
| `rules.wasm`, `notices.mjs` | the rules, built from `backend/service`, and the licences of the packages in them; not in git |
| `rules.mjs` | calls the rules, here, in `founder.mjs` and in `deploy.mjs` |
| `first.mjs` | the same service with the empty classes of the one before it |
| `look.mjs` | reads what is live, changes nothing |
| `keys.mjs` | makes the keys of the network and the token of the relays, once, and keeps the key of the Discord bridge |
| `deploy.mjs` | puts this version live |
| `founder.mjs` | removes a lost device of the founder, lets in the Discord bridge and removes it |

## Checks

    npm ci
    ../tool/service-rules --test
    npm test

The tests run the service on Cloudflare's own runtime with a made-up Discord,
and the deployment with the real tool `cf` against an account in memory. They
contact nobody. `SEED` and `RUNS` choose the histories. With `RUNS`, the
deployment also loses each connection before the work and not only after it.

## Deploying

First `npm ci`. Sign the tool in once with `(p=$PWD; cd / && $p/node_modules/.bin/cf auth login)`:
in this folder it would ask for the settings of a deployment. Then, in this
folder, each only if the one before ended well:

1. `node look.mjs` reads what is live. It must end with "nothing stands out".
2. Only for a network that does not exist yet: `node keys.mjs --first-network`
   makes the keys, kept in `pass` as `lalia/network-keys`, and the token of the
   relays, kept as `lalia/relay-token`. What is there already stays, and it
   makes no keys if the service has a network or gives no clear answer. For an
   existing network, bring both entries from the machine that has them or from
   the second copy. Then `node keys.mjs --copy FOLDER` makes a second copy. It
   refuses a folder on the same disk as `pass`, as when a network folder is not
   mounted, and compares the copy byte for byte. The entries stay encrypted, so
   the GPG key needs a copy too. **Whoever loses the keys has to make a new
   network with everybody.** A lost token is only made anew, and the relays set
   up again.
3. `node deploy.mjs --founder DISCORD_ID` replaces the live service, whatever it
   was, under the same name and address. The ID is that of the person who makes
   the network. All other settings come from the version that is live, the
   relays' check value from the token in `pass` (or from the live version, if
   there is none in `pass`), and the Discord secret stays at Cloudflare. It asks
   whether the keys have a second copy before it goes on. **There is no
   way back to the old service after this.** Later versions need only
   `node deploy.mjs`.
4. The relays, in the order of [deploy/relay/README.md](../deploy/relay/README.md).
5. `node deploy.mjs --delete-old-data` lists what the old service left (its
   objects, its database, its secrets), asks, and deletes exactly that.

3 and 5 ask for typed words. Without a terminal they stop there, and nothing is
changed, unless an argument says the same about exactly this case. `--check`
shows the arguments that fit now:

| Argument | agrees that | stops if |
|---|---|---|
| `--agree-copied SHORT_NAME` | the keys with this short name have a second copy | `pass` holds other keys |
| `--agree-deploy COMMIT` | this commit goes live | the folder is at another commit, or has changes |
| `--agree-delete A,B,C` | exactly these things are deleted for good | anything more or less would be deleted |

If a network is live, `deploy.mjs` reads its roster first and changes nothing by
that. It says whether the new rules take it, how many people there are, and how
many have no first device: numbers only. If the answer is UNKNOWN, or anybody
has none, find out why before you go on.

`--check` with 3 and 5 stops before anything changes at Cloudflare. Each can be repeated.
If one stops, it says what is live now and what to do.

Is the Discord secret gone, make a new one in Discord's developer portal
(OAuth2, Reset Secret), save it with `pass insert lalia/discord-client-secret`,
and add `--discord-secret-from-pass` to step 3. Register the service's HTTPS
origin followed by `/api/auth/callback/discord` as the redirect in Discord.

The keys never lie in a file of their own, except for the moment of the first
upload: then they are in the user's runtime folder, readable only by that user.
Later uploads leave the secrets at Cloudflare as they are. Is one of them wrong
there, delete it with
`(p=$PWD; cd / && $p/node_modules/.bin/cf workers secrets delete NAME --worker=lalia-registration)`,
and `node deploy.mjs` sends it again from `pass`.

## If the founder has lost their only confirmed device

Nobody in the network may remove a device of the founder, so the keys do it.
Sign in with Lalia on the new computer first. Then, in this folder:

1. `node founder.mjs` lists the founder's active devices with their codes, and
   which of them are confirmed. It changes nothing.
2. `node founder.mjs --remove CODE` removes the lost one. Lalia shows the code of
   the computer that it runs on under "Devices": that one stays. Is one device
   left afterwards, it is confirmed by itself.

Both take the signing key from `pass`, keep it in memory only, and can be
repeated. Nothing is deployed.

## The Discord bridge

Only the network keys can admit a bridge. The network allows just one.
In this folder:

1. `node founder.mjs --bridge LINE` lets in the bridge whose program printed
   LINE, and prints the answer for it. Both hold public values only. Repeated,
   it prints the same answer again.
2. `node founder.mjs --remove-bridge` removes it, **for good**: it can't come
   back, and a new one can't come in yet. Its messages stay.

The live service must be from this version or a later one. If it is older, the
command says so and changes nothing.
