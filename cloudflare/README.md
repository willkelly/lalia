# Lalia registration (P01)

`entry.mjs` serves `/account`, Better Auth and the device API. On first
sign-in Discord must return a profile with a verified email, and the guild member
for the same user must have the configured role and not be pending.
The scopes are `identify`, `email` and `guilds.members.read`. Returning
Discord logins repeat the guild check for automatic admission to a new
network. Only a positive result binds the Discord ID, guild and role to
that session. Losing the role or a failed member lookup does not prevent
an existing account from signing in or revoke a device. Eligibility
alone cannot admit an account to a network.

The [Iroh relays](../deploy/relay/README.md) authenticate empty
`POST /relay-auth` requests with a dedicated bearer. Set the optional
`RELAY_TOKEN_SHA256` build binding to the lowercase SHA-256 of the 64
lowercase hex token characters, without a newline. No binding means deny
all. The registration object checks `X-Iroh-Endpoint-Id` against a
completed registration and an unsuspended account on each handshake.
Only registry decisions include `X-Lalia-Endpoint`. Return 503 for
unavailable storage so each relay can consult its own last-known
approval. A live 403 decision evicts that approval.
This grants transport only. A native login receipt alone does not
register an endpoint or confer network membership.

With recovery enabled, the confirmed account object decides relay access
for signup and service-added devices. D1 routes the endpoint to that
object and checks the linked Discord owner on every handshake. A route
survives a cut, including one already present at first confirmation, so
an older registration cannot restore access. Only endpoints without a
linked route use the original registration object. Reconfirm older
directories with an authenticated upload to populate the routing index.

A confirmed directory can also witness a network removal before the
removed account's own object hears it. D1 routes that revision to each
observer for a deny-only check against its current verified directory.
This covers later sign-ins unknown to the observer. A failed publication
can leave a routing hint but cannot assert a removal. Historical paired
endpoints reserve routes too, without granting transport rights.

After admission, sign in again before adding a backup method or a device
if more than ten minutes have passed. Passkeys require user verification
and a discoverable credential on the configured origin. Google must be
linked explicitly, even for the same email address.
Local passwords require a unique username and verified recovery email.
Use 15–128 characters, for example several unrelated words. Enrollment,
replacement and reset check new passwords locally for common choices and
repeated patterns. Existing passwords continue to work.
Sign in with Discord to refresh the recovery email after changing it.
An unverified, unavailable or conflicting Discord address pauses recovery
until the next successful refresh. Changing the address invalidates old
reset links. To change an enrolled password without email, sign in with
Discord and use **Change password** within ten minutes. This works even
when the reset email budget is spent. It keeps your username and current
session, invalidates outstanding reset links and ends other sessions in
one D1 transaction. Only a session created by the Discord OAuth callback
qualifies; refreshing recovery details requires signing in again.
Reset links go only to enrolled users, and a successful reset signs out
all sessions. Browser sign-in does not recover encryption keys or grant
access to any peer's chats.

On `/account`, review and remove individual Google links, passkeys and
registered devices, or sign out one browser session or every session.
The list shows up to 100 recent sessions and warns if older ones are
omitted. Signing out of all sessions includes any omitted sessions.
Removing a linked sign-in or adding a password also ends the other
browser sessions. Changes require a fresh sign-in. Discord remains
linked. Removing a registration does not erase
that device's local files or revoke an independently configured pairing.

Adding, changing or resetting a password, revoking another session or all
sessions, unlinking Google or deleting a passkey also cancels pending
device codes for that account. This registry step follows the account
change. A `409` with `committed: true` means the primary change succeeded
but cleanup failed. Do not repeat the change. Sign in again and review
sessions and pending codes on `/account`.
Signing out clears this tab's device request; reopen it from Lalia
after signing in again.

Better Auth stores users, sign-in methods and sessions in D1. The Worker
names its SQLite-backed `Registration` Durable Object with the full
canonical `PUBLIC_ORIGIN` (`https://` plus the hostname). Changing the
production hostname selects a different device registry with its own
request counters, even with the same D1 database. It does not migrate registrations
or passkeys. Keep the hostname stable and use it for OAuth callbacks.
Multiple independently confirmed endpoints can belong to one Lalia
account. Removing an endpoint invalidates its registration; linking again
requires a fresh browser confirmation and device proof.

## Configuration and checks

Copy [deploy.env.example](deploy.env.example) to a private location such
as `~/.config/lalia/cloudflare.env`. Its comments explain how to get each
value. The `_PASS` settings name `pass` entries, not Worker bindings:
`cf` does not resolve them itself. Keep secrets out of the build variables
and supply their values separately to `npm run deploy:checked -- --secrets-file` under
the corresponding binding names without `_PASS`.

* Set `PUBLIC_ORIGIN` to the canonical HTTPS origin without a port or
  trailing slash, plus `DISCORD_CLIENT_ID`, `DISCORD_GUILD_ID`, `DISCORD_ROLE_ID`.
  Deployment assigns that hostname as the Worker's sole production custom
  domain, with `workers.dev` and preview URLs disabled. Use an available
  hostname in an active Cloudflare zone you own. Check for conflicting
  routes and DNS records before deploying. Cloudflare manages DNS and TLS for the
  [Custom Domain](https://developers.cloudflare.com/workers/configuration/routing/custom-domains/).
  Register `{PUBLIC_ORIGIN}/api/auth/callback/discord` with Discord.
  Set `DISCORD_CLIENT_SECRET` and an independent high-entropy
  `BETTER_AUTH_SECRET` (at least 32 random bytes) as Worker secrets.
* Bind `AUTH_DB` to `lalia-accounts` and apply the SQL files in `migrations/`
  in order through `0007_discord_role.sql` before serving requests.
  The opt-in recovery build additionally requires explicit application
  of `recovery-migrations/0004_recovery.sql`, `0005_native_login.sql`,
  `0006_native_directory.sql`, `0008_relay_directory.sql`,
  `0009_service_directory.sql` and `0010_relay_removals.sql` in that order.
  These are outside the default
  migration directory. Review the database's migration history and
  intended files separately. The pinned `cf` 1.1.0 `deploy --prebuilt`
  handles Durable Object exports, not SQL files.
* Use a Workers plan supporting the configured 500 ms CPU allowance
  and a 10 MiB compressed upload. Deployment preflight prints the sum
  of gzipped JavaScript and Wasm module sizes and rejects builds leaving
  less than 512 KiB free. This local estimate excludes source maps and
  the single static source archive, checked against its own 25 MiB limit.
  Local workerd password operations took about 80–110 ms elapsed time;
  measure CPU on the target plan before opening sign-in. Invocation logs,
  traces and Better Auth diagnostics are disabled. The entrypoint logs
  fixed messages for throttling and service failures. Reset email delivery
  failures log a fixed message without addresses, links or provider details.
* Before deployment, turn **Pseudo IPv4 off** in Cloudflare and ensure
  Cloudflare supplies `CF-Connecting-IP` on every request. Check the other
  Workers in the account for use of rate limit namespace `1763452881`.
  The ID is chosen in code, not reserved through Cloudflare. Reusing a
  namespace and key can share counters across Workers.
* `AUTH_BURST` runs inside `lalia-registration`, so it cannot prevent
  invocation costs. Pre-invocation WAF rate limiting is separate. On a
  [Free zone](https://developers.cloudflare.com/waf/rate-limiting-rules/#availability)
  the single rate limiting rule can match the URI path but cannot narrow
  it by hostname. A path-only rule can affect unrelated hosts in the zone.
  Use a plan supporting hostname matching for a registration-only WAF
  rule on a shared zone. Set alerts for sustained 429s, 5xx errors, Worker
  CPU and Durable Object storage growth.
* To suspend a member, set `suspended = 1` on their D1 `user` row by
  `discordId`. This revokes browser sessions and reset links and stops
  the registry from confirming the account to devices. Set it to `0`
  to allow a new sign-in. The existing endpoint associations are kept.
* For Google, set `GOOGLE_CLIENT_ID`, provision `GOOGLE_CLIENT_SECRET`
  as a secret, and register `{PUBLIC_ORIGIN}/api/auth/callback/google`.
* Leave `RESET_FROM` unset to keep email disabled. For password
  enrollment and recovery, configure Cloudflare Email
  Sending for your domain and set `RESET_FROM` to its sender address.
  The build then binds `EMAIL` with that sender.

For a local build with Node 26.12, Git, tar and the pinned Cloudflare CLI,
start at the checkout root or in the extracted `lalia-worker-<commit>/`.
The last command also needs Chromium. Before running these commands,
export `TMPDIR` as the absolute path of an existing private directory
outside the checkout. The notice and rebuild tests require it.

```sh
cd cloudflare
npm ci
npm test
PUBLIC_ORIGIN=https://auth.example.org DISCORD_CLIENT_ID=123456789 \
  DISCORD_GUILD_ID=111 DISCORD_ROLE_ID=222 npm run build
npm run test:runtime
CHROMIUM=/path/to/chromium node --test tests/account-browser.mjs tests/passkey-runtime.mjs
```

`npm test` includes generated registration traces using fast-check and
SQLite, plus a deterministic binding stub for the 80th and 81st requests.

### First membership

Automatic admission is opt-in on the recovery build. `DISCORD_ADMISSION`
is `genesis:founder:delegation` in lowercase hex. The first two IDs
select the founder's confirmed directory. The last field is the
founder-signed delegation
for the configured service, guild and role. Changing the predicate or
founder term requires a fresh delegation. Omit the binding to stop
offering new memberships. No founder secret belongs in the Worker.
On the founder device, review the `tip` from `network devices` and
run `lalia-peer DIR network delegate-discord-admission EXPECTED_TIP`
with `{"guild":"111","role":"222"}` on stdin, substituting the two
configured IDs. The output is the public binding.

On Linux, **Register** saves a recovery code locally. The first browser
login requests `signup: true` on `/native/directory`. Only an authorized
offer includes a service-signed challenge. The peer signs a linked
signup for that network; `/native/enroll` consumes the code. If delivery
fails, reopen the profile with the saved recovery code and the same
Discord identity. No browser or server receives the recovery code.

After linked enrollment, **Join with Discord** obtains a fresh native login. Without an indexed
membership, `/native/directory` may return an `admission` offer with a
pin, founder revision, parent tip and predicate. The app signs a request
for this exact view and redeems the code at `/native/admit`. Neither
the offer nor the browser login discloses any member list. The issuer
checks prior links including removed accounts, spends the login, and
commits the new signed directory in the founder object. The guest
object independently verifies it before the app receives the directory.
If delivery fails after publication, retry the same signed request
with fresh login credentials. Previously admitted devices do not
need the role to retrieve their signed result.
If only the login spend committed, a fresh eligible login may repeat
the same verified control. To refresh an outdated offer, present the
original signed request at lookup. The service checks the old consent,
the linked identity and the absence of a prior membership before the
peer replaces the request.

### Single-use invitations

In Linux setup, choose **Invite a member** → **Create invitation link**,
sign in, then **Copy invitation link**. Send it privately. It lasts 24
hours. The recipient copies the address, chooses **Register** → **Use
invitation link**, and checks the network and Discord identity in the
browser. If setup closes before the join finishes, copy the same link
again. Lalia saves the signed request but not the token.

With the same `DISCORD_ADMISSION` binding, `/native/invite` accepts a
signed delegation from a linked member after native sign-in. The founder
object checks the member's path in its own confirmed view and stores the
signed scope against the token digest. It accepts at most 64 outstanding
links per inviter. No token goes in a directory or provider callback.

Opening `https://auth.wilk.dev/invite#<token>` requests only `/invite`;
the fragment stays in the browser, out of HTTP access logs. The static
page is identical even for an expired or spent link. The app sends only the digest
to the native browser flow. Confirmation binds the code to the displayed
Discord identity, network and digest. Only the native exchange presents
the token in a POST body. The invitation replaces the role predicate
for membership, not the first Discord registration check.

All invitations use the same founder object and signed guest request as
role admission. The object consumes the link with the directory commit;
retry the identical signed request after a lost reply. A founder can
readmit a removed member
only as a fresh linked account of the same Discord owner. The signed
predecessor chain can disambiguate sign-in routes. It grants no access
to the previous account's private history.

For a return, **Register** in a new folder with the original Discord
account, without a link. The founder object verifies the removal and
the prior enrollment's owner before challenge and at enrollment. It
returns only a pin for signup. Before joining, choose **Copy new account
ID** and send it to the founder. In **Invite a member** the founder
copies this ID, selects the previous account, checks both IDs and
creates a return invitation. Use that link to finish joining. A second
return must name the latest removed account.

### Device sign-in

For an existing account, `/native/device` verifies the two-key request
against the confirmed directory. The account object publishes the
service-signed addition before returning the receipt. If that reply is
lost, **Continue sign-in** uses a fresh login to retrieve the directory
and match the saved attempt. An already published addition needs no
second signature. If only the login was spent, retry with the original
keys and attempt against the same parent. No spent session is restored.

### Device removal

`/account#devices` lists linked networks after a fresh Discord sign-in.
The `linked_accounts` cursor pages through D1 routing hints. Each
`devices` read checks the linked owner and confirmed directory again.
The owner confirms a specific fingerprint and network before the browser
seals a new history generation. `revoke_device` spends one login and
publishes the signed cut in that account's object before replying.
After a lost reply, sign in again and check the list.

Peers send detached, signed Safe and General positions via `owner_heads`
on `/recovery/device`. The object keeps at most two equal-sequence
events per reporter, target and conversation. An observation that would
put a target over 256 distinct positions or 512 KiB rolls back in full.
These observations cannot establish that every message was seen. See
service-managed devices
for issuance, replay and the limited reply to a retired installation.

### Local recovery build

The default build leaves network recovery off. To test the optional
entry point, run `tool/recovery-wasm` at the repository root with Python
3.11 or later and Node. This checks the same project source list used
by the recipient build with your local Cargo cache, then compares the
native and Wasm sign-in, admission and removal verifiers with WebCrypto.
The adjacent `lalia_rekey.wasm` is a separate, import-free browser module.
It shares the native HPKE code and context labels. The browser fills
one-use Wasm memory with fresh randomness and clears it after sealing
the survivor and recovery wraps. Only the public key and ciphertexts
leave the browser with the reviewed identifiers. Then
export the absolute output path as `LALIA_RECOVERY_WASM`. Also export
`LALIA_PEER` and `LALIA_RECOVERY_AUTHORITY` as in `doc/recovery.md`.
From `cloudflare/`, with the scratch directory configured as above:

```sh
PUBLIC_ORIGIN=https://auth.example.org DISCORD_CLIENT_ID=123456789 \
  DISCORD_GUILD_ID=111 DISCORD_ROLE_ID=222 \
  RECOVERY_SERVICE="$(node -p 'crypto.randomBytes(32).toString("hex")')" npm run build
CHROMIUM=/path/to/chromium LALIA_RECOVERY_BUNDLE=1 unshare --user --map-root-user --net sh -ec '
  ip link set lo up
  exec node --test --test-name-pattern="Discord and device HTTP|built recovery page" tests/recovery-peer.mjs'
```

The local runtime replaces the placeholder public binding with an
ephemeral keypair and simulates Discord. It checks the bundled Wasm
bytes, public account router, Discord callback and session, native
route, private D1 enrollment, and the per-account SQLite object.
The Chromium test feeds the real peer's public JSON to the built page
and returns the signed enrollment, pending and cancelled receipts to
the peer for verification.
Using a bare Wasm module is for development. To produce a source offer
and deployment stamp, use the isolated build below instead.

### Recovery verifier and corresponding source

Use x86-64 Linux, Python 3.11 or later, and Guix at the revision in
`channels.scm`. The build records the compiler, Clang, LLD, Wasm sysroot and Rust
library source in `cargo/index.json`. Start at the repository or extracted
archive root with a private absolute `TMPDIR` outside the checkout. Warm
the pinned Guix outputs and the Cargo registry metadata first (network
access may be required):

```sh
guix build --no-grafts rust -e '(@ (gnu packages rust) rust-sysroot-for-wasm32-unknown-unknown)'
guix shell -m manifest.scm lld clang -- cargo tree --locked -p lalia-core \
  --no-default-features --features recovery-worker,browser-rekey --edges normal,build \
  --target wasm32-unknown-unknown --target x86_64-unknown-linux-gnu
work=$(mktemp -d "$TMPDIR/verifier.XXXXXXXX")
# When rebuilding the download, add --supplied cargo to the Python command.
python3 -B tool/recovery-source.py "$work/inputs"
export LALIA_RECOVERY_WASM="$work/inputs/lalia_core.wasm"
```

With `--supplied cargo`, the isolated build uses only the offered `.crate`
files and the registry index. Compare `cargo/index.json` and
`cargo/RUST-NOTICES.txt` with their counterparts in `$work/inputs` and
check both Wasm SHA-256 values against `wasmSHA256` and `rekeySHA256`. Keep `LALIA_RECOVERY_WASM`
set through build, checks and deployment. Use the public settings in
the local example above for tests. Only the full project includes the
desktop peer for the separate cross-language tests.

### Preparing coordinated recovery for production

Enable only after review and explicit release approval. Keep the service
key stable across builds, upgrades and rollbacks: enrolled users rely on
it to verify notices. Do not use a sample pin or test key.

1. On the operator's trusted offline machine, create a dedicated Ed25519
   key pair once with Node's `crypto.generateKeyPairSync("ed25519")`.
   Have the generator send the
   lowercase hex of the private PKCS#8 DER directly to a new `pass`
   entry over private stdin (`pass insert --multiline`), without terminal
   output, command arguments, shell tracing or temporary plaintext files.
   Check that insertion succeeded and that the encrypted backup can be
   restored. Do not overwrite an existing entry.
2. Export **only** the lowercase hex of the 32 raw public key bytes.
   Independently derive it again from the stored key and compare. Distribute
   that pin to clients (`LALIA_RECOVERY_SERVICE`) independently of the
   service. Build with the same public `RECOVERY_SERVICE` and the reviewed
   verifier. Apply the reviewed D1 migration separately.
3. Use the private secrets file procedure below, including the stored
   PKCS#8 hex as the **secret** binding `RECOVERY_SIGNING_KEY`. Keep it
   out of build variables and source archives. Confirm the public pin and
   binding names before upload; verify the signed challenge against the
   distributed pin after release.

Both the local deployment check and deployment itself require
`--with-recovery` **before** `--check` or `--secrets-file` for this
configuration. The flag checks the public pin, secret binding and SQLite
export together. Providing `--secrets-file` with `--check` also checks
the derived public pin without deploying. Deployment always checks it.
The flag does not bypass source, build or runtime checks.

There is no automatic pin rollover. For planned rotation, retain the old
key until a reviewed migration can move existing enrollments and pending
requests, and distribute the new pin independently. If compromise is
suspected, suspend coordinated recovery and new enrollments, revoke access
to the key and notify members through an independent channel. Preserve
the signed records for review. Do not silently repin existing accounts,
resume outstanding approvals or redeploy a suspect key. Clients can keep
using chat and offline code recovery while service trust is re-established.

### Registration runtime

`npm run test:runtime` runs the built Worker with local D1, a real Durable
Object and simulated Discord and email in Miniflare. It uses the built
`AUTH_BURST` namespace and policy for Miniflare's local rate limiter.
The simulated password client uses `192.0.2.2` and the other POSTs in
the account flow use `192.0.2.1` so the compressed end-to-end scenario
doesn't exhaust one auth budget. For the longer session-list quota,
the test uses a second local rate limit namespace
after 15 listings to model a different location. D1 and the registry
stay shared, so listing 31 hits the one-minute quota.

Only the final burst check passes the built Worker a test binding that
counts keys in one fixed window. Miniflare's native windows follow the
wall clock and can expire during a burst on slow disks. Each budget must
allow 80 requests from rotating hosts in one IPv6 /64 and throttle the
next request. With the local session table temporarily renamed, controls
from a different /64 log expected failures and return `503`, while
throttled requests return `429` before lookup. Browser
tests use in-memory routes and a virtual authenticator. The passkey
test registers and signs in through the built Worker, checking that
the authenticator counter in D1 advances. None of these
checks contact a real identity provider or send email. The example
values are for building only. Do not log request URLs or bodies: they
contain private tickets, proofs and codes.

## Worker notices and corresponding source

The Worker is licensed under **AGPL-3.0-or-later**. Each clean Git build
serves `/source/lalia-worker-<full Git commit>-src.tar.gz` or, with
the recovery verifier, `/source/lalia-recovery-worker-<full Git commit>-src.tar.gz`.
Registration,
confirmation, sign-in, account and reset pages link directly to this
download and show its SHA-256. It needs no account, ticket, JavaScript
or separate source host. Compare the displayed digest with the output
of `sha256sum lalia-worker-<commit>-src.tar.gz` before extraction.
Only successful GET and HEAD requests at the exact revision URL are
publicly cacheable (immutable for one year); other responses use `no-store`.

The archive contains the committed `cloudflare/` sources, this guide,
the deployment template, migrations, `doc/vectors/recovery-service.json`,
npm lockfile, root `LICENSE` and
`THIRD-PARTY.txt`. `npm/` contains the original `.tgz` for every npm
package contributing a bundled module or generating a virtual input.
`npm/index.json` lists each installation path (including nested versions),
name, version, lockfile integrity and archive filename. Paths sharing the
same SHA-512 share one file. Its `generated` table maps virtual IDs to
the originating package path, editable source file, original generator
digest (`generatorSHA256`), shipped digest (`sha256`) and `mode`
(`pinned` or `overridden`).
It includes the Cloudflare entry's `export-types` import even though
tree shaking removes it from the final chunks.

The recovery archive additionally contains exactly the project inputs
listed in `tool/recovery-files`, including Cargo manifests and lockfile,
the Rust verifier sources, Guix pins and build scripts. `cargo/` holds
the original locked crate archives, SHA-256 index, and Rust dependency
and runtime notices. The Wasm binary is rebuilt from these inputs.
Follow the verifier instructions above before building the Worker.

### Rebuild the download

From the extracted root, use the following in place of `cd cloudflare`
and `npm ci` above. Use absolute paths so npm treats the inputs as local
files. The complete lock also pins separate build and test tools and
platform binaries. npm fetches any missing ones; use `npm ci --offline`
instead if they are already cached.

```sh
cd cloudflare
npm cache add --offline "$PWD"/../npm/*.tgz
npm ci --prefer-offline
```

Continue with `npm test` and the local build and runtime commands above.
An extracted tree has no Git history and builds a development Worker
without a source offer, as in a dirty checkout. For local experiments
you can edit an installed dependency after `npm ci`; release builds
require the bundled npm files to match the lock.

### Edit a generated helper and offer the modified source

The Rolldown npm archive alone does not contain the runtime source
supplied by its native binding. The editable copies are in `virtual/`.
From the extracted `cloudflare/`, edit a helper, for example
`virtual/rolldown-runtime.js`, and run `sha256sum virtual/rolldown-runtime.js`.
Add the path and the resulting 64 hexadecimal digits to `virtual/overrides.json`:

```json
{ "virtual/rolldown-runtime.js": "<SHA-256 of the edited file>" }
```

Repeat the digest step after each edit. Leave the generator pins in
`notices.mjs` alone. Every build verifies the original generator output
and the checked-in files. Only a declared, digest-matched override replaces
the generator output. To undo an override, restore the original file from
the download and remove its map entry.

To offer your revision, **in a fresh extraction only**, move the top-level
`npm/` outside the tree after seeding the cache. From the extracted root,
initialize a new Git repository with `git init`, stage `LICENSE`,
`THIRD-PARTY.txt`, `doc/vectors/recovery-service.json` and `cloudflare/`,
review the staged changes and commit
them yourself. Review any new Worker files for public download and list
their exact paths in `publicSources` in `cloudflare/notices.mjs`. From
`cloudflare/`, follow the release checks below. The clean build offers
your own commit, including the edited helper and override declaration.

### Release checks

Use a clean Git checkout and a fresh `npm ci` from the committed lockfile.
Keep its cache through the release checks. For a custom cache, export
`npm_config_cache` as an absolute path outside the checkout before install
and keep it set for all commands. Direct `node notices.mjs` calls without
that setting use `~/.npm`, including in the pure Guix collector. The
collector needs the contributing packages in that cache. Archive assembly
is offline and fails if a locked download is missing or differs.
Run `npm run build` (`cf build`) with the intended **public** settings,
then `npm run test:runtime` to check the links and download the exact
archive anonymously in Miniflare. In `cloudflare/`, with the same install
and Build Output, run:

```sh
npm run notices
npm run notices:check
npm run test:rebuild
```

The first writes `.cloudflare/notices/THIRD-PARTY.txt`, `SOURCE.json`,
the source download under `.cloudflare/source/` and, for recovery,
`RUST-NOTICES.txt`. Review the archive and notices. The second regenerates and compares them byte
for byte without rewriting them. Both check the deployed asset bytes
and the digest embedded in the Worker.
The third command needs Linux user and network namespaces, `unshare`
and `ip`. It creates a loopback-only namespace and a private test tree
under `TMPDIR`, seeds a fresh cache with the downloaded packages and
other locked tools from the local cache, and rebuilds offline. It checks
the development Worker, rejects an undeclared edit, then commits a
declared helper edit **only in the disposable repository** and checks
the new anonymous offer in Miniflare. For recovery, deployment preflight
also runs this check and requires a byte-identical verifier, index and
notices from the extracted offer. No deployment credentials are needed.
Rebuild if the commit, installed inputs or output change.

Vite collects notices from the rendered chunks and embeds the digest.
The archive ships as the only Workers Static Asset in the same Build
Output. The Worker runs first on every path and streams the asset through
the `SOURCE` binding after checking the origin, method and revision.
The build hashes the complete output, including the asset, maps and both
configs.
The build stamp `.cloudflare/worker-build.json` and `SOURCE.json` stay
outside the archive. `SOURCE.json` records the clean commit (`source`),
same-origin path (`sourceURL`) and download digest (`archiveSHA256`).
Keep generated files out of Git; never commit local settings or secrets.

`SOURCE.json` lists each chunk's modules, including lazy chunks and
re-exports. Each npm path, including nested installs, is matched to the
lockfile and installed name, version and declared license. Collection
verifies each tarball's SHA-512 and compares installed package metadata,
bundled npm files and notice texts with its regular `package/` members.
It accepts the locked packages' simple ustar layout and rejects unsupported
extensions. `SOURCE.json` retains the emitted ID-to-package `generated`
map and adds `generatedSources`, the same full table as `npm/index.json`'s
`generated`. Review changes to the generators and their output before
updating the original pins and copies, including template whitespace. No local build
configuration or captured generator output is added to the download.
Review redistribution rights and Cloudflare terms before publication.
Review the top-level license, copyright, third-party and notice texts
against the actual code, including vendored code, generated helpers,
embedded data and file headers. A name or SPDX label cannot establish
completeness or compatibility.

Missing license texts leave review output and **fail both commands**.
Verify the terms for the exact release and bundled code. Commit the
copyright, license text and provenance in
`notice-supplements/<name>@<version>.txt` and rebuild. Recheck supplements
whenever locked inputs change.

The `moduleCredits` entries in `notices.mjs` require additional,
version-specific supplements **alongside** the package licenses. Compare
the headers in `@hexagon/base64`'s `src/base64.js`, `@noble/ciphers`'
`utils.js` and `pvutils`' `build/utils.es.js` with their root licenses.
Keep both sets of credits. The offline rebuild reconstructs `THIRD-PARTY.txt`
from the extracted supplements and the packages installed from the offer.

The [Zod supplement](notice-supplements/zod@4.6.6.txt) covers the full
supplied npm archive. Zod credits Brock Adams's CC BY-SA 2.5 answer for
the datetime pattern and Valibot for the Luhn helper. Review rendered
JavaScript separately from source maps and the source asset. A module
in `SOURCE.json` does not mean all its functions survived tree shaking.

`@cloudflare/vite-plugin@2.0.3` declares MIT but ships no license file.
Its [supplement](notice-supplements/@cloudflare/vite-plugin@2.0.3.txt)
uses `LICENSE-MIT` from the workers-sdk commit identified by both the
release tag and npm provenance. The `virtual:cloudflare/worker-entry`
template in the installed plugin matches `src/plugins/virtual-modules.ts`
in that release's `packages/vite-plugin-cloudflare` directory.

Keep the public build settings exported. Run the release gate locally
on the reviewed output without uploading or provisioning a domain:

```sh
npm run deploy:checked -- --check
```

Both `--check` and deployment check the clean revision, public bindings,
notices and output hashes. In the built `worker.config.json`, `domains`
must contain only the hostname of `PUBLIC_ORIGIN` as a string
([production traffic only](https://developers.cloudflare.com/cf/projects/cloudflare-config/#configure-the-worker)).
`workersDev` and `previewUrls` must both be explicitly `false`; `route`,
`routes` and `triggers` must be absent. The gate checks the actual
`env.AUTH_BURST` binding emitted by `cf build` for the exact type,
namespace, limit and period below. In Miniflare it compares the
anonymous download's SHA-256 with both the account page and `archiveSHA256`
in `SOURCE.json`.

### Deploy to production

Confirm the target Cloudflare account and zone. Immediately before
deployment, create a private directory with `mktemp -d` under the absolute
`TMPDIR` outside the checkout. Set `umask 077` and arrange cleanup on
exit, including failure or interruption, before writing `secrets.json`
there. Have your secret manager write a mode `0600` JSON object mapping
`BETTER_AUTH_SECRET`, `DISCORD_CLIENT_SECRET` and, if Google is enabled,
`GOOGLE_CLIENT_SECRET` to their string values. Reuse the existing signing
secret on updates. Keep values out of command arguments, logs and build
settings. Pass only the absolute file path:

```sh
npm run deploy:checked -- --secrets-file /absolute/path/to/secrets.json
```

The command repeats the checks and runs the pinned `cf deploy --prebuilt`.
Remove the temporary file and its directory on exit and verify cleanup.
In **Workers & Pages → lalia-registration → Settings → Domains & Routes**,
verify the sole production hostname and disabled `workers.dev` and preview
URLs. Record the Worker version ID alongside the checked manifest, notices
and source archive. For each running version, including rollbacks, download
`PUBLIC_ORIGIN` plus `sourceURL` anonymously and compare its SHA-256
with `archiveSHA256`. The offline check cannot verify a live deployment.

After deployment, verify the running version has the checked `AUTH_BURST`
binding. From a dedicated test network, use a short burst of anonymous
GETs to the unused path `/api/auth/burst-check` on the registration host.
Send no cookies or credentials. Expect `404` initially, then a Worker
`429 rate_limited` with `Retry-After: 10` near the configured threshold.
After the retry interval, check that a single GET returns `404` again.
Window boundaries and location changes can affect the count. If results
differ, check the running binding and any WAF responses. This check
spends the test network's auth budget without initiating a sign-in.

### Detach the production hostname

1. Pause deployments: deploying with the same `PUBLIC_ORIGIN` can reattach
   the domain. Detaching the sole hostname takes registration offline.
2. [List Worker Domains](https://developers.cloudflare.com/api/resources/workers/subresources/domains/methods/list/)
   with `GET /accounts/{account_id}/workers/domains`. Match the exact
   hostname, zone and `lalia-registration` service. Stop unless there is
   exactly one match. Use its `id` as `domain_id`, not the zone ID.
3. [Detach Worker Domain](https://developers.cloudflare.com/api/resources/workers/subresources/domains/methods/delete/)
   with `DELETE /accounts/{account_id}/workers/domains/{domain_id}`.
   Check for `success: true`, list again and verify the attachment is gone.
   This removes the domain mapping; keep the Worker, D1 and Durable Object.
4. Check DNS and **SSL/TLS → Edge Certificates** in the zone. Cloudflare
   [does not automatically delete the associated Advanced Certificate](https://developers.cloudflare.com/workers/configuration/routing/custom-domains/#certificates).
   Remove it only after confirming it is unused.

## Request budgets

### Worker burst limits

The registration Worker's [Rate Limiting binding](https://developers.cloudflare.com/workers/runtime-apis/bindings/rate-limit/)
(`AUTH_BURST`, type `rate-limit`, namespace `1763452881`) has three
independent budgets of **80 requests per 10 seconds per network**:

* **Auth:** all methods and paths starting with `/api/auth/`, including
  OAuth callbacks and unknown actions.
* **Account:** `/account/` actions that look up a session, including
  changes. Loading the account page normally spends one request signed
  out (`info`) or three signed in (`info`, `endpoints`, `sessions`).
  Twenty-seven simultaneous signed-in page loads behind one public IP can
  therefore exceed this budget (81 requests).
* **Confirmation:** `POST /register/confirm` only.

Keys use `CF-Connecting-IP`, grouping IPv4-mapped addresses with IPv4
and IPv6 addresses by /64. Missing or invalid addresses share one key
per budget. People on the same network share these limits. Counters are
approximate and local to each Cloudflare location. Static pages and
assets, source downloads and signed device operations spend no burst
credits. The registry quotas below apply independently.

Before charging, the Worker rejects an explicitly foreign `Origin` or
`Sec-Fetch-Site: same-site` or `cross-site` with `403`. Only a top-level
GET navigation (`Sec-Fetch-Mode: navigate`, `Sec-Fetch-Dest: document`)
to the Discord or Google OAuth callback can use `cross-site`. Frames
and foreign `Origin` headers still fail. The burst check precedes body
reads, session lookups and registry charges. Later validation failures
can therefore count toward a burst. Cross-site requests from older browsers
that send neither `Origin` nor `Sec-Fetch-Site` also count.

Excess requests get `429`, `Retry-After: 10` and `Cache-Control: no-store`.
APIs return `rate_limited` JSON. OAuth return and confirmation navigations
show a plain retry page. Wait before retrying; switching sign-in methods
uses the same auth budget. Binding failures return `503 unavailable`.

### Registry limits

The registry counts each action separately, per network and across the
origin. A network is one IPv4 address (including its IPv4-mapped IPv6
form) or an IPv6 /64. Each IPv6 /48 also shares eight times the network
budget in each window. Missing and invalid addresses share one budget.
Keys are keyed digests. Each counter has a fixed window starting with
its first charge. A registry refusal spends no registry credits and never
extends expiry. Attempts admitted to authentication count even if sign-in
fails.

| Action (each independently) | Window | Network | Origin |
| --- | ---: | ---: | ---: |
| Register: begin | 10 min | 20 | 40,960 |
| Register: status | 1 min | 120 | 163,840 |
| Register: finish, social sign-in, passkey sign-in options or verification | 1 min | 30 | 40,960 |
| Username sign-in | 5 min | 30 | 40,960 |
| Request password reset | 15 min | 15 | 10,240 |
| Submit password reset | 5 min | 15 | 10,240 |
| List sessions | 1 min | 30 | 40,960 |
| Enroll password | 5 min | 10 | 10,240 |
| Link Google | 1 min | 10 | 10,240 |
| Passkey enrollment options or verification | 1 min | 15 | 10,240 |

Session listings require an admitted member. Enrollment and linking
require a fresh session. Those checks precede charging. Passkey options
and session listings also require same-origin browser context.

For each username, up to eight sign-ins per network and 32 across
networks can proceed in five minutes. A separate 24-hour window allows
100 attempts per username and 300 per network (2,400 per IPv6 /48).
The origin-wide limit resets after five minutes; unrelated networks
and usernames never share a daily budget. Only attempts that pass all
limits spend daily credits, including unsuccessful sign-ins. Each can
create at most one daily username key and two daily network keys.

To bound storage, an origin shares 12,288 new daily counters per five
minutes, including reactivations after expiry. A further 2,048 are
reserved for new username counters on networks whose daily counters
(both /64 and /48 for IPv6) were already live when that window opened.
Starting a network counter during the window does not qualify it for
the reserve. A request that would exceed its budget gets a five-minute
retry interval and spends no credits. Requests using only live counters
can continue. A 24-hour span overlaps at most 289 such windows, including
partial windows at both ends. After one day under this policy that bounds
live daily counters at 4,143,104 per origin, even across secret rotations.

Expired counters stop counting at their deadline, even if cleanup is
behind. Each admission removes up to 64 of the oldest expired counters
before writing at most nine keys. While a backlog remains the table
therefore shrinks; a refusal writes no counters. When traffic stops,
the registry alarm removes up to 1,024 expired counters at a time and
rearms for the earliest remaining deadline, including overdue ones.

Reset requests are also limited to three per network and mailbox and
12 across networks per mailbox in 15 minutes. An active link suppresses
duplicate mail. At most three links can be issued per mailbox in a
rolling day.

`429 rate_limited` gives `Retry-After` in seconds. It reports the full
length of the longest exhausted window to avoid disclosing another
caller's timing. If password sign-in is limited, use Discord or a
previously added passkey, or retry after five minutes or a day as indicated.

## Device protocol

Persist a cryptographically random 32-byte `attempt` with the profile **before**
the first request. Reuse it and the same Iroh key across retries and restarts.
Show the full `endpoint` on the device for comparison. For `begin` or `status`,
POST JSON to `/register/{operation}` on the trusted origin:

```json
{
  "attempt": "abababababababababababababababababababababababababababababababab",
  "endpoint": "445d8349eac884b12b1ecd103f94285f052431602522dd413f87c22306f6c0a9",
  "issued_at": 1800000000,
  "signature": "13c4fcf8352c5bac59615b92a9af061bf2b5cb8c0bf25647f42929c9bd70a8acafb60e3545661f6d926333637ea74cfb9bf3f3d38e7edf6aeab24b1d31647d0d"
}
```

This verification vector is for `begin` at `https://auth.example.org` at
the indicated Unix second. Use `Content-Type: application/json`. Encode
attempt, raw 32-byte Ed25519 public key and 64-byte signature as lowercase
hex. Sign these UTF-8 bytes directly with the Iroh secret key (LF including
the last one, decimal integer Unix seconds within ±300 s of server time):

```rust
format!("lalia/registration/{operation}\n{origin}\n{attempt}\n{endpoint}\n{issued_at}\n")
```

After browser confirmation, `POST /register/finish` with the same fields
plus `"code":"01234567"` (exactly eight ASCII digits, including leading
zeros). Sign the additional line too:

```rust
format!("lalia/registration/finish\n{origin}\n{attempt}\n{endpoint}\n{issued_at}\n{code}\n")
```

* `200 {"status":"registered","account_id":"…"}` means account ready.
  The opaque Lalia ID is 1–128 ASCII letters, digits, `_` or `-`.
  `begin` and `status` return an existing identity
  even on a new attempt. Retrying `finish` for the registered attempt also
  returns success if the original response was lost.
* `begin`: `200 {"status":"pending","browser_url":"…"}`. Open this private
  same-origin URL in the system browser. Repeating begin reuses the URL.
  GET is inert. The URL is `/register/open#ticket=` followed by 64 lowercase
  hex digits. The ticket expires ten minutes after issuance. The account
  page replaces the fragment with a random tab-local resume handle. Only
  same-origin POST bodies carry the ticket to the server. Old `?ticket=`
  links are also accepted and stripped on arrival.
* `status`: `200 {"status":"pending"}` while awaiting browser confirmation,
  `200 {"status":"code_required"}` while the app should ask for the code,
  or `200 {"status":"retry"}` after code expiry, cancellation or exhaustion.
  Check status on return or uncertain delivery. Re-sign with fresh time
  and the same attempt after a transport failure. On retry or
  `404 unknown_attempt` (missing/expired), use begin to resume.
* `finish`: Enter the browser code **only in your own Lalia app; never
  share it**. It expires after two minutes or at ticket expiry, whichever
  comes first. `409 invalid_code` allows another guess. After five wrong
  tries (`409 code_exhausted`) or `409 code_unavailable`, restart the
  browser flow. Only signed finish can create a link.
* Errors use `{"error":"…"}`. Correct `400 invalid_request`, `401 clock_skew`
  or `401 invalid_proof` before retrying. `403 account_disabled` means
  the server does not recognize an active account for this endpoint.
  `409 attempt_taken` means another
  key owns that ID; `409 attempt_in_progress` means recover this endpoint's
  pending ID or wait for expiry. `503 overloaded` means all 4096 pending
  slots are occupied; retry later. Existing attempts are never evicted.
  For `429 rate_limited`, wait at least `Retry-After` seconds before
  retrying (see [Request budgets](#request-budgets)).

After sign-in, check the displayed endpoint and Discord ID. Same-origin
`POST /register/confirm` issues the displayed code once. Only a digest
bound to the attempt is stored. Review pending codes on `/account` by
endpoint and expiry. Cancelling a code invalidates that issuance only;
the device can request another confirmation within the ticket lifetime.
No device secret, OAuth code or OAuth token
enters storage. Expired attempts are rejected immediately. A Durable Object
alarm prunes idle codes and attempts.
