# Getting my history from peers on a fresh device

**Proposal for review.** I sign in while my other devices are offline.
Lalia asks available peers for missing ranges of encrypted messages,
verifies them and opens my channel and DM history locally. The unit of
storage and forwarding is a message. No database, profile, backup file
or SQL change stream travels between peers. **Any normal peer can keep
encrypted copies.** No special role, founder grant, contact card, operator
CLI or per-device review. Keeping bytes does not grant access to them.

## Device states

| Proposed cut | State | Transition | Sign-in screen |
| --- | --- | --- | --- |
| v1 | Sign in | Sign in to `auth.wilk.dev` for a new sending device. Offer a separate local history unlock. **Never invoke `recover`, replace the account root, retire offline devices or rotate their keys.** No sibling, founder or chat participant needs to be online. | **Sign in** · **Unlock earlier messages** |
| v1 | Discover | Verify the network, account, controls, heads and policy. Freeze finite targets. Check independent floors. | **Checking history** |
| v1 | Send | Add the new device with the [service receipt](#adding-a-sending-device). Commit its own fresh writer and reconcile applicable policy. Sending does not wait for a sibling or an older history download. | Enable the composer for eligible conversations. |
| v1 | Fetch | Verify recent ranges first. Commit evidence, restrictions, gaps and cursor together. Continue older ranges on demand. Cancel keeps verified progress. | **Loading messages** |
| v1 | Interrupted | Reauthenticate on reconnect. Ask another peer for missing ranges. Report contradictions, preserve both claims and never lower a pin or open empty history on failure. | **History incomplete · Resume** |
| v1 | Caught up | Read verified ranges locally offline. Keep gaps and partial search coverage visible. Process later announcements through the same reducers. | **Done** |
| Later | Passkey | Use the enrolled PRF envelope instead of the code. | **Use passkey** |

**Decided: sending is part of sign-in.** Central authentication
alone authorizes one additional device with the same message access as
its siblings. The recovery code unlocks stored encrypted copies when
no sibling is reachable; it is never a condition of sending. There
is no pairing step. History access alone never makes a writer. If the
service is unavailable, keep verified reading available and show
**Sign in to send** with the draft intact. Already enrolled devices
do not depend on service availability to continue chatting.

Bind progress and cancellation to the account, peer, requested interval
and generation. Announce failures and coverage accessibly. No per-channel
holder cards, storage roles or transfer queues in the normal sign-in path.

## Storing and forwarding

| Proposed cut | Peer state / event | Check and effect |
| --- | --- | --- |
| v1 | Ordinary peer | Advertise available credit independently of channel membership or posting authority. Explain sharing and metadata at setup. A relay running the peer protocol participates on the same terms. |
| v1 | Local commit | Record forwarding work with each eligible message. Wake on commit, reconnect or credit. Include previously retained history. Neither sending nor reading waits for storage. |
| v1 | Offer | Require an authenticated, authorized writer and credit. Bind scope, handle, part, digest, length and request. Reject invalid or oversized offers before allocation. |
| v1 | Receiving | Verify the signed outer record, grant, ciphertext hash and length. Stage ciphertext privately. A cut leaves no advertised partial message. Equal deposits are idempotent. |
| v1 | Stored | Sync the object and commit its inventory entry before issuing a signed receipt. Preserve the original bytes. No expiry tied to courier TTL, pickup, disconnect or logout. |
| v1 | Confirmed | Verify and pin the inventory extension and exact deposit. Track coverage per source and peer. Custody is neither delivery nor a read receipt. |
| v1 | Heads / range / get | Verify the fresh session and scope before disclosing even an inventory. Serve only the named pinned view within credit. Recheck authorization before each release. |
| v1 | Stop sharing | Stop new admissions. Maintain prior obligations during repair. Do not discard confirmed copies merely because the limit changed. |
| v1 | Revocation or pruning | Stop affected releases and forwarding immediately. Retain floors, conflicts and tombstones. Report unresolved cleanup or lost coverage. |
| Later | Never-accepted DMs beyond courier expiry | Separate pending delivery review. A sender cannot insert history into the recipient's account. |

An always-on peer could run at home or beside a VPS relay. A relay
cannot recover message objects from opaque transport traffic: a sender
must intentionally forward them using the negotiated peer protocol.
Neither a special storage identity nor access to chat is required.
Hosting and deployment remain separate decisions.

## How many copies, and who gets them?

**Release target:** keep the local original plus two confirmed copies on
distinct other peers. Reserve one for a designated always-on peer;
place the other by available credit, preferably with a different operator.
One other peer is useful; report reduced coverage. Two devices behind
the same operator are not two known independent failure domains. A
fresh device needs at least one reachable copy of each required object,
including the key directory, controls, manifests and policy.

Default to **100 MB per installation** (100,000,000 bytes) for other
people's copies, including indexes and staging. Allow adjustment or
**Off** at setup and later, independently of chat access. Operators can
raise the same limit on always-on peers. Reserve credit before writing.
Show **Moving copies** while draining. If no replacement can be verified,
retain the copy, show **Waiting for another peer**, and never report
migration complete. Measure the default against synthetic traffic before
shipping, including the 1,024-byte minimum padded bucket, signed header,
wrap and index overhead for short DMs. Count bytes on disk, not text size.

* Group adjacent encrypted messages into offers of at most 1 MB including
  evidence. Split at object boundaries, request credit for actual stored
  bytes and offer smaller groups where necessary. Keep large detached
  dependencies separately charged. Pick two distinct destinations without
  replacement. Choose within the always-on set first. Weight each draw
  by available credit for this depositor, so a peer offering 10 GB gets
  about 100 times the share of an equally reachable 100 MB peer while
  both are empty. Use rounded-down credit bands, not disclosed disk size.
  Hash the opaque group ID and copy ordinal into the cumulative weights
  in peer-key order. Walk the remaining candidates on refusal. Verify
  actual placement: advertised capacity is not proof of availability or
  independence. Pin confirmed copies rather than reshuffling
  history on every join. Include their authenticated routes in the
  encrypted discovery data. An offline peer is not proof of loss. When
  only small peers are reachable, spread groups across them and show
  missing copies and uncovered ranges as capacity runs out.
* Each peer enforces one local disk budget, per-depositor shares,
  bounded pending bytes, request and connection limits, and fair
  service. Charge the authenticated depositor, never an alleged
  author or recipient. Group known devices by account. Cap unknown
  identities collectively so new keys cannot multiply free space.
  Preserve space for policy and control updates. Never evict someone
  else's confirmed work to admit a new offer.
* On announced departure, verified loss or quota reduction, advertise
  the affected ranges for repair. Authorized devices replace missing
  copies using the original deposits. Confirm replacement before
  voluntary retirement; a peer owner can always remove
  local bytes. No remote wipe by digest or handle. Only verified
  scoped authority can publish a prune. Never treat a receipt as
  perpetual storage or a second receipt by the same peer as redundancy.

### Always-on DM placement

The [trial](#sending-and-recovering-a-private-range-on-a-full-link)
draws twice from connected peers. Even a large offer can lose both draws.
The retired `holderKey` controls reserve keys **outside** membership;
they cannot designate an ordinary peer. Keep them historical. Reuse
ordinary full links, `directHistory`, `network.copies`, owner-only
inventory and capacity notifications. No separate operator protocol.

| State / event | Placement rule | What people see |
| --- | --- | --- |
| Designate | The founder selects exact registered installations in the network directory. Use the signed preference; intersect it with current eligible peers. Storage stays opt-in and local. | **Always-on copies** lists active, offline and unavailable destinations. A designation grants no reading or writing rights. |
| New original or missing copy | Reserve the first slot for one eligible designated endpoint with room. Use the existing deterministic credit draw within that set. Draw the second from all remaining eligible endpoints without replacement. Count pending offers as reservations, never confirmations. | Sending and receiving never wait for replication. Count coverage only for the exact stored address, not an advertised budget or later head. |
| Slow, offline, full or refusing | Try the next eligible designated peer. Allow ordinary copies immediately if needed; two ordinary confirmations **do not** settle the always-on slot. | Show **Waiting for an always-on copy** until covered. Distinguish no designation, unavailable, and full. No manual retry. |
| Reconnect, eligibility change, credit increase or loss | Wake the ordinary inventory scan. Check every saved address, including holes between heads. Repair the missing designated slot even after two earlier ordinary successes. Reuse exact signed ciphertext; never delete an extra copy to meet a count. | Clear the gap only on confirmation. Disconnected means unverified, not deleted. |
| Inventory credit | `heads` advertises a placement weight, never the byte balance. Below one disk block report zero; otherwise use power-of-two bands capped at 64 MiB, with one band for all positive balances up to the maximum entry size. Check exact local charges at deposit. | A member cannot track individual changes in the shared balance within a band. A weight is not a reservation. |
| Near limit or refused for space | At 90% of the configured limit, or when an eligible deposit cannot fit, notify the store owner and active founder privately on the existing full link. Send aggregate used/limit and pressure only. Refresh on change and reconnect. | Show **Almost full** or **Full** beside the installation and its budget. Raise **History sharing** on that host. No remote disk control, message counts, contacts or block information. |
| Retired, revoked, Off or damaged | Stop new placement there; recompute coverage and wake repair. Enforce existing evidence, opt-out, quarantine and reviewed-free rules. | Show missing coverage until repaired. Never count a disabled or unreadable store as healthy. |

Only the **total local budget** limits a designated store's valid
deposits. Keep the half-budget per account on ordinary stores. Preserve
fair scheduling, bounded work, actual allocation charges and verification
on both. Blind custody is independent of the store operator's DM block
list; it must not disclose that policy. Never export a suppressed message
or use storage to deliver to a blocked contact.

Designate installations of [services with blind custody](#service-accounts).
Keep the same-account exclusion: an entitled sibling is not blind
custody. One storage account can serve all human accounts, including
the founder. Its installations are distinct peers but not necessarily
independent failure domains.

**Coverage limits.** The issuer must reach a willing store with room.
Repair retained earlier ranges by verifying the original signed
issuer view and current owner authorization. Never treat a fetched row
as a new original, a delivery or a reason to send. Lost originals with
no surviving authorized copy, missing dependencies, expired courier-only
mail and offline DM file bytes cannot be recreated. No capacity signal
proves a store kept the data.

Test all reply orders, ordinary-first then designated reconnect, stale
or missing inventories, crossed reservations, full then increased
capacity, restart, old generations, removal during transfer and a
founder who is not a participant. With one storage account and two
installations check the founder's own sent and received ranges, missing
predecessors and same-account refusal. Verify exact range recovery with both
correspondents offline, no message delivery effects and no disclosure
of the other party, private policy or per-account usage to the founder.

### Scoped service links

Use the ordinary authenticated full connection and existing control and
copy messages. Select the scope from the signed installations before
subscribing to any feeds. No remote capability claim can widen it.

| Event | Allowed transition |
| --- | --- |
| Two active people | Existing human sync. A service is never a member of either human neighbor ring. |
| Selecting routes | Reserve up to eight of the person's 64 routes for designated installations before filling spare slots with other services. Preserve the symmetric human rings. A headless service accepts up to 256 human installations, founder first. |
| Opening or restarting a custody route | The human dials the full protocol regardless of endpoint order. The store may announce readiness with the existing boot proof to wake offline clients. Only the initiator/responder ordering changes; bind both halves to the same authenticated connection and independently pinned genesis. Never negotiate text fallback for custody. |
| One person and one active service | On the full protocol only, exchange roster inventories and original control proofs. No Safe, names, DM delivery, courier, block, file or voice lane. Enable sealed range exchange only for blind custody. Reject other requests before dispatch. |
| Public reader, with or without blind custody | After controls, the person may offer public frames using `chat_offer` and `chat`. Omit archive flags and keys. Request missing bodies, including upgrades of held headers. Authenticate the exact event and the zero or one committed objects before saving. No reverse inventory or post. |
| Position-only offer | A sender may mark positions it can only send as headers with `chat_positions`, a 16-digit lowercase hex mask in filtered offer order, low bit first. Only on a public reader link, never with `chat_archived`. Reject bits outside the page. This is a hint for this offer, never evidence of the kind or authority to release. |
| Reader decision | Always request an unknown position. Skip an already authenticated header only if marked position-only on this offer. Without the hint, ask for the missing body, including on the same version from another source that has a missing creation. A held body needs neither. Older readers ignore the optional field. |
| Deferred public frame | On a missing creation or witnessed predecessor, defer. When its evidence arrives, wake the existing pending pass with `chat_fetch` for deferred work only. A transport acceptance updates the link cursor, never a human receipt. |
| Local public replay | Save a bare single-post wrap in the selected input. Tag 8 for public bodies, tag 16 for detached General positions with the same time, event and sealed packet framing. Reject archive material, reverify signatures and commitments and recheck the final roster. Header-only positions participate in replay but cannot satisfy a body request. |
| Detached Discord history | After independent carrier and collector verification, the reader can request missing parts with exact `discord_parts` and `discord_manifest` IDs on the same full link. No confirmation challenge, reverse serving, or custody credit. The person checks current reader permission, carrier scope and release evidence, then uses the normal leased, damage- and suppression-aware part read. |
| Reader receives parts | Recheck connection, human grant, current reader installation, cut, event, manifest and each signed slot before one witnessed save. Invalidate outstanding reads on a roster change or uncertain history. A partial response leaves holes; later inventory changes and new connections can repair them. Retain signed deletes even after collector retirement. |
| Current control pass complete | The person may ask for their own inventory and missing sealed ranges and offer their own originals. The host may request an empty reverse inventory to signal capacity changes; it gets no personal inventory or plaintext. Recheck the exact live roles on each operation. |
| Repair after a key rotation | The original writer must remain active. Verify the unchanged ciphertext under its historical signed frontier and require the generation in that owner's certified history. A sibling can fetch but cannot deposit as that writer. Never issue from fetched copies. |
| Roster refresh or retirement | Fence replies crossing a revision. Stop on loss of either role; never fall through to a person link. Re-evaluate the signed preference and local credit before each new reservation. |
| Link failure | Refuse only the failed entry, so a bad entry cannot latch the lane or trigger a reconnect loop. A failed connection task closes only that exact connection, never its replacement or another member's link. Failure of the shared writer, installation or authority still fences the service. |
| Public reader unavailable | Stop public transfers and withdraw the reader. Keep authorized blind custody running. If a human cannot produce an eligible public frame, withhold that item without suspending human chat. |

On a storage link, extend the reverse `copy_sync` wake with
`capacity: [epoch, enabled, pressure]`. Keep accepting the original
`heads: [null, epoch]` probe. Neither request returns any owner data.
The authenticated route identifies the installation; fields cannot
identify a different subject or change any permission.

| Event | Store | Owner |
| --- | --- | --- |
| Open, reauthorize, or change budget | Send the epoch and whether new storage is enabled. Use `null` pressure except for a current founder on a designated store. | Refresh the inventory on a new epoch. Off allows reads but does not count toward live coverage. |
| Unreadable entries at open | Charge quarantined bytes, tell the operator and disable deposits. Continue serving intact copies to their owners. | Treat as storage off. Do not disclose which owners have damaged copies. |
| 90% used or a verified deposit exceeds the remaining budget | Notify the local operator. Send `[used_bytes, limit_bytes, refused_for_space]` only on the active founder's link. Round shared usage down to tenths of the budget, capped at the budget. Coalesce changes. Only a new write clears a previous refusal, not an exact retry; recheck actual fullness. | Check the current designation and founder before showing pressure. Repeated notices at the same epoch do not start another inventory scan. |
| Full or invalid deposit | Return `full` to the depositor only on a storage link for an authenticated capacity refusal. Otherwise use the existing `refused`. | Release the reservation and consider other destinations. Never infer space pressure from a generic refusal. |
| Disconnect, authority loss or changed selection | Withdraw obsolete reports. | Drop live status and recompute coverage. Neither an alert nor an inventory head proves custody of its predecessors. |

### Local NAS custody

Dedicate a private directory **below** an existing mount to a blind
installation. Keep `profile.db` on local disk. The archive is independent
of DM credit and the desktop download cache.

| Event | Transition |
| --- | --- |
| Open | Require the selected writer, active `blind_custody`, an existing private directory and an exclusive lock. Before initializing or reopening, check the held root with `fstatfs` for NFS or SMB and verify the owner and mode 0700. Scope content by genesis and installation. Do not create the mount directory when the NAS disappears. |
| Deposit | The caller supplies sealed bytes, BLAKE3 ID and exact ciphertext length. Stream to private staging through EOF, verify both fields, sync and publish by rename. No eviction, aggregate quota, file-count or attachment-size policy. An interrupted import gives no credit. |
| Exact lookup | Recheck the writer, role and directory identity. Verify the full digest and length before returning a read handle. Missing or damaged data is unavailable until repaired with verified ciphertext. Never use a filename as an address. |
| Permission or volume lost | Refuse new operations. Keep the volume intact. Presence gives no content rights, delivery receipt or collector confirmation. |
| Volume restored | Drop a failed directory handle and lock. Only on the next explicit operation, open the existing private root again, check current scope and take a fresh lock. Never retry the failed operation or write through a replaced handle. Only startup can initialize a missing scoped directory. Treat network filesystem locks as host-local; use one installation only. The systemd sandbox hides `/mnt` and binds only the archive. After a late or replacement mount the configured `.mount` unit triggers a restart of a running peer, giving it a fresh sandbox. Leave a stopped peer stopped. |
| Erase (required before connecting real media) | Verify the signed tombstone and exact attachment mapping, withdraw leases, and persist suppression before unlink. Remove every mapping and key wrap; keep ciphertext only for another independently verified live reference. Sync the directory, verify absence, and only then confirm cleanup. A missing mount or interruption leaves erasure pending, with reads and re-deposit fenced. |

The archive has no decryption keys. The collector must seal files before
deposit. The bridge must bind the expected identity to a verified current
attachment and apply deletion, authority and lease checks before any
on-demand network transfer. No peer can initiate an archive deposit.
Keep mirroring disconnected until erasure and restart have passed a
real-media test. Unlike bounded DM copies, this store has no budget or
owner range chain, and shares the verified file store with downloads.

### Service accounts

Use one immutable signed service marker with explicit capabilities on
the stable member account. An installation preference cannot grant
capabilities. Unknown required capabilities confer no authority; never
fall back to treating an unsupported service as a person.

| State | Transition |
| --- | --- |
| Register headless | On the host generate and keep the keys, verifier and state. Bind the usual random loopback port. Print **On your computer run `ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:PORT:127.0.0.1:PORT HOST`, then open URL** with both ports, the operator-supplied SSH destination and public PKCE URL filled in. Never print the callback or secrets. The unchanged native redirect reaches the waiting host, which checks issuer and state and redeems once. Close the forward afterwards. |
| Enroll | The authenticated founder registers a distinct service identity at `auth.wilk.dev` with the same linked signup and invitation checks. No shared founder device credentials. Initially only the founder's authenticated management session can enroll or add installations. The long-term direction is for any member to add services. |
| Verify service ownership | Bind the service to the admitting human's enrollment link from its verified invitation. Use that same link on offer, issue, retry, replay and later sign-in. Require both enrollments to belong to the same authenticated owner. Neither a current role nor a change of root reassigns an existing service. |
| Add installation | Select that identity during the same browser flow. The host gets an ordinary sibling grant with its own keys. Designate each installation separately; removing one never transfers its preference to another. |
| Blind custody | Store and relay sealed originals. No read or search rights. Other accounts' DM ranges remain encrypted and owner-only, including on a host that also serves public history. |
| Public history | Founder-approved `public_read` covers all public channels, independent of blind custody. A NAS keeping both kinds of history needs both capabilities. Recheck authority before serving. |
| Search helper | Answer [opt-in searches](storage-sqlite.md#wave-3-search-settings-and-coverage) only within current public read scope. Never infer permission from possessing a copy or from the asker's membership. |
| Verify traffic | Accept only enrollment, sync and authorized service operations. Services can relay original signatures but never author posts (including Safe), DMs, notes, files, Watch actions, reactions, voice or other content. Enforce at receivers on live input and replay, not just in the UI. |
| Verify governance | Services cannot invite, hold trust or office, succeed an administrator, vote or count toward any threshold, including three-account co-signing. Check the stable marker even on an undesignated installation. |
| Present | Project the verified marker consistently on live and saved rosters. Show services as services, including **History sharing** and **Always-on copies** where applicable. Never list them as people in Members, DM targets (including commands), mentions, Friends, presence, voice or call invitations. Do not filter their membership proofs out of channel or copy verification. |

The native fragment and POST select `service_account=new` for first
enrollment or `service_account=<exact revision>` for another installation.
Show the network, selection and signed-in Discord identity before returning
the code. Bind the code to `SHA256("lalia/service\0" + genesis + selection
+ code)` instead of the personal or invitation digest. The founder's
confirmed object checks a fresh owner login before returning the signup
pin. After enrollment the founder signs a single-use link for the exact
marked proof. Redeem using ordinary link
consent. Both admission and installation recheck that the two enrollment
links have the same Discord owner at login consumption. Only device
management combines the two routing indexes; personal login and return
discovery never choose a service. The destination object independently
checks the signed marker even for a single matching route.

#### Linux service setup

Build `dart compile exe bin/lalia_service.dart -o /path/to/lalia-service`
in `app/` after resolving the pinned dependencies. Install it beside the
matching `lalia-peer` or set `LALIA_PEER` to its absolute path. On both
machines configure `LALIA_RECOVERY_ORIGIN=https://auth.wilk.dev` and
`LALIA_RECOVERY_SERVICE` with the independently verified public key.
Use a private exchange directory (mode 0700) outside the profile on each
machine. Run the host commands as the account that will own the profile.

1. On the host choose an empty profile path and the smallest capability
   list needed, in signed order. For a blind store use
   `caps=blind_custody`; for a public search service use
   `caps=public_read,search_helper`. Run `lalia-service code recovery`
   and save the code securely offline. Then run
   `lalia-service register user@host /path/to/profile "$caps" recovery proof`.
   Start the printed forward on the browser computer before opening the
   URL. Close the forward afterwards. If the port is occupied, cancel
   setup with Ctrl-C and rerun for a new port.
2. Transfer only `proof` to the founder computer. Compare the printed
   service revision over a trusted channel. Close the founder profile
   in Lalia and run
   `lalia-service invite /path/to/founder "$caps" "$revision" proof link`
   with the same capabilities and exact revision. Sign in locally as
   the founder. The founder root stays on this computer.
3. Transfer `link` privately to the host, mode 0600. Run
   `lalia-service join user@host /path/to/profile "$caps" link`.
   Follow the new browser instructions. After success remove the local
   exchange copies, keeping the recovery code offline.
4. To add another installation, on that host run
   `lalia-service install user@other /path/to/new-profile "$revision"`.
   No recovery code, invitation or copy of the first profile is needed.
5. For a blind store start
   `lalia-peer /path/to/profile network serve-copies 10000000000`
   as the profile owner. The last argument is the local byte budget
   (here 10 GB, maximum 1 TB). Use zero to serve existing copies without
   accepting new ones. Restart with a new budget to change it. Keep the
   recovery origin and key configured for directory updates. The service
    holds the profile lock, checks the active installation, and opens only
    roster and sealed storage links. Stop the process before using setup
    commands on the same profile.
6. For public history run
   `lalia-peer /path/to/profile network serve-service 0` instead.
   This requires `public_read`. On a combined installation the final
   argument sets the same blind-copy budget as `serve-copies`; on a
   public-only installation it must be zero. Public history is separate
   from that budget. `serve-copies` alone never accepts public messages.

Retry an interrupted command with the same inputs. For a lost reply
retry `join` first without flags; use `--refresh` only to request a
changed parent. Outputs never overwrite existing files. A service
installation cannot be opened as a personal chat profile.

#### Service coverage checks

Keep the marker
separate from the mutable installation preference: a temporarily
undesignated host must not appear as a person. Test a forwarded browser
return with a synthetic issuer, an occupied browser port, cancellation,
wrong identity and a second installation. Check that the service account
can supply channel history but cannot open a human's DM range. Submit
correctly signed forbidden content and governance actions from a storage
device; reject each while allowing the same device to relay a human's
valid originals. Three distinct services must yield zero votes. Verify
that blind custody alone cannot answer a query and revoking reader scope
withdraws even a prepared result.

**1.0 direction, outside v0.1.** Keep a small chat core and move optional
features to sandboxed WASM extensions where practical. Share signed,
content-addressed modules over Lalia using signed offers and blob transfer.
Receiving bytes is not installation. Each person explicitly installs
after reviewing requested capabilities. Expose only capability-scoped
host APIs; an update cannot silently widen grants. Keep inexpensive
extension points such as search query kinds in today's designs.

## Message paths

* **Channels.** Reuse [General's signed deposits and detached epoch
  manifests](blind-holder.md#objects) wherever applicable. Preserve each
  original signed message, exact ciphertext, historical grant and
  dependencies including revisions, bridge pages and tombstones. Carry
  encrypted attachment references and request ciphertext blobs by digest.
  For a channel without a sealed deposit, including retained Safe records,
  seal the original signed wire for its actual authorized audience before
  offering it. Never widen access to a private channel by using the
  network-wide recipient set. Verify membership, historical audience,
  key generation and removal cuts independently on read.
* **DMs.** An author's installation stores the original signed `directText`
  in its own private account stream. An accepting recipient stores its
  verified copy in its own stream. Encrypt each copy independently to
  that account's certified history generation, including for older retained
  messages. Use fresh content keys, sealed metadata, padded bodies and
  opaque account handles. A writer for A cannot enumerate or write B's
  private history. A new device of A can open both sent and received
  messages, including those older than fourteen days, without A's old
  endpoint keys or B. Deduplicate by verified inner ID, never text or
  timestamp. Never index DM objects in the public General inventory.
* **While all recipients are offline.** Ordinary live delivery and
  [courier pickup](direct-courier.md) continue independently. A message
  never accepted by B is not yet in B's history. If it must survive for
  B beyond courier expiry before first acceptance, review a distinct
  account-addressed pending lane with bounded admission, revocation and
  blocked-sender treatment. Never turn sender deposits into accepted DMs,
  or reveal B's blocks through a storage response.
* **Policy and evidence.** Also exchange owner-only sealed records for
  original receipts, positions, gaps, verified acceptance evidence,
  signed block decisions and views, recovery fences, suppression and
  erasure. Include message dependencies necessary for independent replay.
  No public block list, third-party courier custody or device secrets.
  Managed backups remain a separate explicit option for offline copies,
  including drafts, notes and unsent work. Enabling history forwarding
  does not opt users into exporting private unsent work.

Retain the canonical signed wire format and normal verification and
deduplication paths. A private history envelope binds the account,
network, generation, source, original role, event and evidence **inside**
the sealed data. Bind outer handle, purpose, generation, part and
ciphertext commitment to the authenticated wrapping context. Separate
history retrieval from delivery by a required protocol feature. No
plaintext fallback, live ACK, requeue, notification, mirror or courier
deposit caused by importing a historical position, including on restart.

### One encrypted DM copy

**Proposed first format for review.** Separate the bounded object codec
from live permission, selection, pinning, retention and display. Use the
existing signed deterministic CBOR and HPKE implementations. A sender
and a recipient each make their own private copy; a storage peer only
needs the outer bytes. No courier expiry, recipient-device ticket or
public DM index.

| State | Required inputs and transition |
| --- | --- |
| Eligible locally | Read an exact committed original under a policy lease. Require an eligible sent, mirrored or accepted event, current owner installation grant and unique current account history recipient. Never source from transport staging, a blocked charge, draft or pending courier offer. |
| Seal | Reverify `directText` with the original revision and device. Check that this account is the signed sender for an outgoing copy or the signed recipient for an incoming one. Reject self, unrelated or inferred participants. Preserve exact wire and first receipt, including optional fields. Use fresh randomness once. |
| Publish | Durably bind the sealed object to its source position and manifest before offering it. On retry forward identical bytes. Recheck current permission, lease and suppression. A cut before publication cannot claim coverage. |
| Store | Reconstruct the signed roster frontier from verified controls. Check the outer signer, owner, generation, length, digest and required features. Recheck the current depositor independently. Charge the depositor, not the claimed inner author. No content key needed. |
| Open | Require the expected owner and object digest from authenticated selection, historical outer proof and the matching certified generation. Open the wrap, verify the body, reverify the original signed event and compare its ID and role with the sealed metadata and manifest. |
| Admit | Admit as historical evidence only after the normal current authority, policy and removal checks. No local retry wire or fresh acceptance. Keep conflicting evidence, never infer delivery. |
| Rejected | Unknown required features, a missing frontier, failed verification or a changed grant leave a gap. Never retry an object as a live delivery. |

Use these fields in order. IDs are 32-byte strings. `H` is the existing
signed-record hash with the indicated domain. `issuer` is the certified
device sealing **this copy**, not necessarily the original writer.
`controls` is the exact roster tip of the independently reconstructed
view. The deposit envelope supplies the detached frontier and the
claimed owner, issuer and handle. Use them only to construct the expected
scope; require the signed header to match it. `owner` is the stable account,
`revision` its exact revision in that view, `generation` its X25519
history public key and `handle` a random opaque stream ID per source
and generation. A store learns those outer bindings.
It can link all of the owner's DM copies it sees, even across different
handles, by the stable owner ID. It sees which installation sealed each,
the size bucket and timing. The handle alone is not an anonymity measure.
An auth-enrolled device with a current grant can seal and offer its own
eligible copies. It cannot sign as the original author or republish a
restored event merely because it now has a grant.

```
scope       = [network, genesis, owner, revision, issuer, controls,
               generation, handle]
aad         = H("directHistoryBody", scope)
digest      = H("directHistoryCiphertext", body)
info        = H("directHistoryWrap", [scope, length, digest])
header      = signed directHistory [scope, length, digest, wrap, requires, extensions]
object      = [headerBytes, body]
address     = H("directHistoryObject", object)
```

`body` is nonce, ciphertext and tag under a fresh random 256-bit
ChaCha20-Poly1305 key with a fresh 96-bit nonce and `aad`. `length` is
its exact byte length. `wrap` is the existing 80-byte HPKE wrap of that
key to `generation` with `info`. Use empty requirements and extensions
initially. Preserve the entire signed header for forwarding. Reject a
header over 1,024 bytes or an impossible body length before allocation.

For a bounded, wipeable plaintext use a one-byte direction (0 outgoing,
1 incoming), original author revision, original device, event ID, signed
64-bit first-receipt milliseconds and unsigned 16-bit wire length, then
the original `directText` padded with zeroes to the smallest fitting
courier bucket (1,024, 4,096, 16,384 or 20,480 bytes). Integers are
big-endian. Reject alternate padding, directions or trailing bytes.
The outer signature authenticates the installation's account of receipt,
not independent delivery or original authorship. Use `restore_direct`
even for outgoing history; never `restore_local_direct`.

### First ordinary-peer range

For the private trial, reuse the signed `directHistory` header as a
one-message writer manifest. Use the existing full member link. Do not
advertise private entries on the channel feed. Keep ordinary Safe and
General sync independent, including when this extension is unsupported.

* Start a random handle per issuing installation and history generation.
  The first entry has position 1 and a null predecessor. Each successor
  adds one and names the exact previous `directHistoryObject` address.
  These are copy positions, never DM sending positions. Keep the handle
  across unrelated control changes. The signed scope of each entry
  includes its own exact issuer view.
* Require `history-range` in the header and put
  `[position, previous, sealedSelection]` at `extensions["history-range"]`.
  The selection is direction, event ID and first receipt in the same
  encoding as the body. Use the same fresh content key with an independent
  nonce and `H("directHistorySelection", [info, position, previous])`
  as associated data. This keeps the original event, direction and time
  out of the public header. The pinned address authenticates the whole
  object including this mapping. Require both the mapping and inner
  original to agree. No second signature, recipient wrap or key directory.
* Carry `[owner, issuer, handle, packedFrontier, header, body]` as
  deterministic CBOR. `packedFrontier` concatenates the 32-byte control
  IDs in their canonical order. Only accept the exact frontier reconstructed
  from verified controls. Bound the whole message before decoding.

| State | Transition |
| --- | --- |
| Publish | Seal only eligible committed originals. Save the exact entry before offering it. Replay identical bytes after interruption. |
| Store | Require the active issuing endpoint on a full link, an unambiguous current key and a matching signed entry from a certified generation. Deduplicate by address. Charge the authenticated account before publication, including staging and index bytes. No expiry or automatic eviction. |
| Discover | Return heads only to a current device of the owning stable account. Pin each signed head separately from the storing peer's report. An unknown or revoked device or a handle alone selects nothing. |
| Fetch | Start at a frozen head and request predecessors by exact address and position. Batch up to 64 entries and 1 MB including evidence, checking in order. A second store can fill a hole. A wrong stream, substitution, omission, fork or unsupported entry cannot advance the verified chain across that position. Keep competing heads. |
| Open | Recheck membership and applicable restrictions. Open the sealed selection with the certified historical generation, then verify the original against it. Never count an unavailable key or policy as an empty range. Preserve received evidence without triggering delivery. |
| Off / reduced credit | Stop new admissions at the limit. Keep existing copies available to authorized readers. Offer **Free N MB of stored copies** with the warning **Members may lose a backup copy.** Confirm against the reviewed set, never delete personal history, and show actual space reclaimed. |
| Verified network removal | Stop serving immediately. Delete copies for a permanently removed owner. A disconnected endpoint, revoked device, disputed grant, temporary update hold or replacement revision is not removal of the stable account. |

Show **History sharing** with **100 MB** selected initially, adjustable
in decimal MB or **Off**. Distinguish space for other members' encrypted
copies from personal history and temporary courier mail. Explain that a
storage peer sees the owner, issuing device, copy order and size bucket.
Show coverage only through verified advertised heads; never claim that
one peer can prove there are no newer messages.

### Local custody of private ranges

Under the Linux profile lock, keep other members' entries in
`network.copies`, outside both the personal writer and the temporary
courier spool. Use an installation-local seal bound to the network,
storage device and address. Rebuild the index from those files. Refuse
unexpected files and aliases, clean only the private single pending file
and pause this service on uncertain directory state. Quarantine unreadable
or unsupported entries in place: charge their space, report their count,
omit them from discovery and reads, and retry verification on next open.
Reviewed freeing includes them without requiring decryption. Never block
Safe or General on sharing.

Charge at least one allocation block per entry plus index and directory
overhead. On ordinary stores give one stable account at most half the
budget across all its devices. A designated store uses its total budget.
Reserve before staging; sync, install without replacement and
sync the directory before confirming. Duplicate submissions must match
the saved bytes and need no new space. A store may have disconnected
ranges or conflicting branches. Keep all their ends discoverable, and
stop a page at a missing predecessor. Only an active owner device may
discover or read them, even if another member knows an exact digest.
Blocking a member's DMs does not stop storing their encrypted copies
within the same quota: refusing just their deposits would reveal the block.

### Sending and recovering a private range on a full link

Keep two local extension types in the selected encrypted input log. A
published copy holds its source event ID and exact range packet. A fetched
copy holds just the range packet. Neither is a delivery frame. Only a
committed private text frame can supply an original for publication. Keep
its index and preceding private chain tip so the writer can reopen it
without retaining a second cleartext body. Check blocks, the current grant
and generation again before offering. Reuse the saved packet after restart;
a new generation starts a different handle. Preserve previous generations.

After controls, ask for storage credit and owner-only heads. Send eligible
copies to at most two available stores at a time. A store's confirmation
only names an address; it cannot confirm delivery. Advance a local scan
one offer at a time. Stop on refusal, a control change or disconnect.
Resume on a new link or local change. Off stops new deposits, not reads.
For this trial, use only connected peers that have already offered credit.
Round down to 4 KiB bands and use the two halves of the signed event
digest for two credit-weighted draws in endpoint order without replacement.
Count pending and confirmed placements before filling any remaining slot.
Do not wait for other peers to answer before making the first copy.
Changing the quota or freeing copies changes a link-local capacity
counter in the next heads request. A change invalidates prior placement
confirmations on that link. Release an outstanding reservation on refusal
or disconnect so another connected peer can take it. Do not send a
refused store another deposit until its capacity changes or it reconnects.

On reconnect show the issuing device each stored address so it can skip
duplicate uploads without assuming that a whole run survived. Other owner
devices see only disconnected ends, including forks. An entry quarantined
at open contributes no predecessor edge. If a later read fails, expose its
previously verified predecessor as another end. Return the readable prefix
of a page. On a fetch starting at the hole, `Heads(0, [predecessor])` may
suggest a new walk within this owner’s inventory. Follow at most one such
hint before verifying another new pin. Never count that hint as credit or
confirmation. A refusal for one address ends only that walk.
Count an advertised address toward placement only when already pinned
locally. Never use a listing as evidence of delivery or recovery. A new
DM wakes placement only; discover again for changed controls or capacity,
a new link, or a newly verified gap. An interrupted request releases its
reservation but is not an explicit refusal.

For each advertised end, fetch the exact address, then walk signed
predecessors. A stored, verified successor with an absent predecessor
also supplies a starting address on another link. Keep competing ends.
Pin verified packets before display. Missing keys, policy or data leave
history incomplete. A new device must satisfy the same local block policy
before showing private history, including after restart. Historical rows
participate in position and gap checks but never enter the inbox, send
queue, receipt ledger or a new publication scan. A live copy of the same
event takes precedence.

Use the existing bounded transport envelope. A wire page may contain
fewer than 64 entries to leave room for hex encoding and framing. Continue
from the last verified predecessor, never from a cursor chosen by the
store. Advance to another full page of advertised heads only after seeing
at least one known or newly verified address. Surface a missing predecessor
or a locked copy in **History sharing**; a silent store cannot establish
that there is nothing newer.

## Unlock and authorization with no other device

The bootstrap object is a small encrypted **key directory**, not a copy
of the history. Bind the network pin, stable signup, certified account
revision, history generations, read credentials, opaque discovery handles,
trusted peer keys and known head commitments. Sign its updates, link to
the predecessor and preserve conflicting successors. Store it redundantly
with the message peers. A generation is not recoverable until both its
directory update and the corresponding messages are available.

1. Start with ordinary bootstrap peers and referrals. Publish opaque
   signed directory locations there so discovery does not require a
   prior local route list. A private network still needs a reachable
   bootstrap address. For the existing
   [recovery code](recovery.md), derive a purpose-specific opaque lookup
   and separate bootstrap unlock and challenge keys from the random seed
   using new HKDF labels. Lookup must not require the unknown account
   ID inside the directory. Never send the code to a peer. Verify the
   recovered pin, signup, revision and certified recovery commitments;
   open and verify every applicable history generation,
   including concurrent generations.
2. **Later:** alternatively enroll a discoverable, user-verified passkey with a
   tested PRF path. A separate local PRF-derived envelope opens the same
   history material without exposing the code or account reset key.
   Authenticate credential, relying party, origin, service and generation.
   A public assertion or registry login alone cannot decrypt history.
   No storage-controlled page sees the PRF output. Prove portability to
   another Linux device before offering this choice.
3. Provision a dedicated account-certified history-read verification key
   at setup. Unlock its private counterpart from the directory. Bind
   a fresh ephemeral endpoint and both session challenges to this
   read-only authority. A returning certified device may instead prove
   current device authority. Require current scope checks at the store:
   private ranges only for the owning account, channel ranges only for
   eligible readers. Never accept a handle alone. A bootstrap lookup
   grants no message access. Neither path grants posting, account reset,
   pairing, voice, upload or administrative authority.
4. Rotate read credentials and history generations after compromise or
   device revocation. Distribute directory updates only to surviving
   unlock methods and authorized devices. Verify old-generation access
   before indicating continuity. Old secrets and copied ciphertext
   cannot be recalled. A disconnected store may not yet know a cut;
   never encrypt later messages to revoked generations.

### Opening the certified history keys

First implement this read-only step independently of peer discovery,
session authority or file publication. Use it for the existing
`check-recovery` command too. Its inputs are the code, a verified
`Roster` and the exact certified account revision. A directory is
untrusted until separate checks establish the expected network and
stable account, authority, freshness against available floors and
the signed binding of that revision. Successful key opening alone
does **not** establish those checks.

| State | Check | Result |
| --- | --- | --- |
| Enrolled | Resolve `Roster::recovery` and `recovery_context` for that revision. Check both derived public keys. | Use the original enrollment salt and scope, which can predate the final genesis and signup IDs. Never sign anything. |
| Coverage | Require a nonempty `history_generations` list ending at the current `history_key` and exact coverage by certified wraps. | A missing, extra or ambiguous generation cannot produce a partial unlock. |
| Opening | Open every existing HPKE wrap with `Keys::unwrap`, checking the resulting public key against the expected generation. | Retain only history keys, in authority order. Drop code and recovery secrets. A bad last wrap discards the entire result. |
| Verified | Return the complete set to the private caller. `check-recovery` discards it. | No profile files, endpoint, device grant, reset, peer effect or new authority. |

The normal check deliberately refuses an unresolved rotation fork
with no current generation. Do not treat a rival generation as current.
The existing destructive recovery path can open both branches for
reconciliation; never enter it from sign-in. Keep any missing coverage
visible until a verified resolution includes the historical generations.

## Adding a sending device

**Decided, for local trials only.** Trust `auth.wilk.dev` to vouch
for a new device of a linked account. A stolen login or compromised
service **can add a device that sends as the owner and reads the owner's
past and future messages**. The mitigation is a persistent alert with
**Manage devices** on existing devices. A cut cannot recall copies. Never share
the account root, sibling signing keys or writer positions.
An attacker controlling the service can also authorize a concurrent
device claiming a rotation's public key as its recipient. The resulting
key conflict suspends the account and can force a code-authorized reset.

The separate [offline reset](recovery.md#recover-after-device-loss) retains
its own code-based authority. Never call it during sign-in.

### What a new login can read

| Content | Ordinary sync with a newly admitted device, without the code |
| --- | --- |
| Safe | Retained relayable text, normally about a week. Transport encryption only. |
| General and other visible channels | Old and new eligible messages. `Chat::release` can send a link-key copy without an account history key. This is intended: history belongs to everyone who can see the channel. Shared notes follow channel access. |
| Incoming DMs | An eligible original author can resend old local posts to a newly seen recipient endpoint, even after another device acknowledged them. |
| Outgoing DMs | An eligible sibling can mirror posts it authored to the new endpoint. Ordinary direct sync does not forward messages it only received or mirrored. Offline authors cannot provide these copies until they reconnect. |
| Encrypted private archives | A sibling may automatically hand over the certified account history keys after verifying both current grants. Without a reachable sibling, unlock the stored encrypted copies locally with the recovery code. A login alone supplies no decryption secret. |
| Private notes and drafts | Local content; ordinary peer chat has no path to obtain it. Do not treat sign-in as permission to restore it from a backup. |

`Messages::next` and `Outbox::next` track ACKs per endpoint. The
original signed text travels over the authenticated link. This is
intentional: all certified devices are entitled to the same messages.
Keep ordinary block, deletion and membership checks. Entitlement does
not guarantee availability; report gaps rather than assuming a complete
history.

#### Sibling history unlock

Use the existing private sibling connection after its signed block view
has been accepted. No new connection, prompt or public inventory. A key
transfer never counts as policy recovery or as a message receipt.

| State | Action |
| --- | --- |
| Full link, current matching accounts | After block sync, ask for missing certified public generations, newest first, one at a time. Skip keys already open. No requests on Safe-only links or during an update hold. |
| Request | Check both active grants against the same current account revision, a usable current history key and the requested generation. HPKE-wrap that history secret to the requesting device's certified recipient. Bind genesis, account, source device, destination device and generation. |
| Reply | Recheck current grants and outstanding certified generation. Unrelated roster advances can leave these unchanged. Unwrap with the local device key, verify the public result and install without replacement before making the key available to live archive reads. |
| Offline, unsupported, stale or invalid | Leave missing generations locked. Keep existing keys and the committed block view. A later sibling sync or **Unlock earlier messages** can supply missing keys. Never transfer a device signing key, account root or writer position. |

### Native login and one receipt

Use the [system browser and loopback redirect](https://www.rfc-editor.org/rfc/rfc8252)
with PKCE S256. The native app binds a random port on a literal loopback
address before opening the browser. Use a fresh state, fixed callback
path and exact redirect URI. Check state and issuer, redeem the single-use
authorization code at the pinned origin with the private verifier and
close the listener. Do not log callback URLs, put credentials in the
device request or send recovery material to a browser. The browser
authenticates the person; it never selects another app's device.

The native Linux trial uses a single-purpose authorization code. The
app opens `https://auth.wilk.dev/account/native` with the public PKCE
challenge, redirect and state in the fragment. The browser offers
**Sign in with Discord** and keeps only those parameters and a random
return handle in that tab during provider login. On return, a same-origin
browser POST requests a random 32-byte code, bound to this fresh login,
service key, S256 challenge and exact `http://127.0.0.1:PORT/lalia`
redirect. Return `code`, `state` and `iss` to that address. Reject any
other host, path, method, unexpected or repeated fields. Neither the
device request nor the verifier enters the browser.

On a blank installation, first read the confirmed directory with
`POST /native/directory` using only `code`, `redirect_uri` and
`code_verifier`. Then redeem at `POST /native/device` with those fields
and the app's own request. There is no reusable access token. Keep only the
code hash for at most one minute of validity. Atomically clear it on a
matching redemption before forwarding the session identity privately
to the issuer. Session deletion removes the code row. On cancellation,
close the loopback listener and discard the verifier. On failure after
redemption, sign in again. Never follow redirects from the exchange.

| State | Transition |
| --- | --- |
| Linked | Verify the [coordinated signup](recovery.md#coordinated-signup-offline-testing), service pin and original enrollment link. Match the linked identity, never a supplied name, email or revision alone. |
| Browser | On **Sign in**, open the system browser. No second approval dialog. |
| Located | Before redemption, allow one read with the same service, S256, redirect, code and deadline. Look up the confirmed genesis and revision by the live session's linked identity. A missing or ambiguous match cannot select an account. Use the existing owner `catch_up` checks, including fresh membership verification. Return `{network_pin, account, confirmed_directory}`. No provisional uploads, names, client-specified IDs or keys. |
| Prepared | Verify the returned directory against the network pin from the trusted login service, the exact revision and the independently configured service key. Generate fresh keys under lock. Stop on cancellation or a changed tip. |
| Signed in | The authenticated app submits its dual-signed device request, genesis, revision, current tip and fresh random attempt directly over HTTPS. No review ticket, persistent stream or peer vote. |
| Issue | Require the fresh unsuspended linked login, exact confirmed public view and eligible account. Reconstruct the statement from verified inputs. Check the signature, derive all admission paths and independently replay the extending directory. |
| Publish | Spend the login against the same parent, device and attempt. Check the tip, confirmation and deadline again inside the directory transaction. Save the proof, verification state, reader index and frontier together before returning the receipt. Invalidate existing watches. |
| Spend without publication | Never refund a session. A fresh login can retry the same device, link, parent and attempt. Serialize competing spends; only the winning transaction can release a signature. A verified change of parent requires a fresh attempt. |
| Install | Verify the service signature, exact request, parent and interval. Derive the same paths locally. Persist the addition before preparing a fresh writer. |
| Publication without delivery | A fresh authenticated lookup returns the committed proof. Match **all** the prepared attempt's paths in that directory, check the device is currently active and resume locally, even after receipt expiry. Never reissue for a removed or disputed device. |
| Unlock separately | Prefer verified sibling key transfer. If no sibling is available, offer **Unlock earlier messages** with `Code::open_history` locally. Verify every certified generation. Wrong code or missing wraps leave encrypted copies locked, never an empty success. Ordinary sync and sending stay independent. |

Use the existing confirmed directory in
the account's recovery object. A provisional upload cannot authorize its
own confirmation. Look up the linked login before running the verifier.
Use the earlier of session expiry and ten minutes from login, rounded
down to a whole second. After signing, spend the session and reserve
`(revision, attempt)` in the existing private login ledger in one
conditional write. Recheck the linked identity, session and deadline
in that write, then publish against the exact tip before returning
`{receipt}`. A race can waste a login but cannot release a stale grant.
The public browser operations cannot invoke this issuer.

Index the actual `(genesis, account revision)` only after the linked
owner confirms the signed view. The original enrollment's network and
pre-link revision are **not** these IDs. The index only locates an
object: never use it to authorize a read. A failed index write can be
repaired by repeating the authenticated directory upload. A lost lookup
reply requires a new login; neither lookup nor redemption extends the
original one-minute deadline.

Linux setup offers **Sign in** only for the configured issuer and key.
If multiple linked networks match, explain that this sign-in requires
a single network. A verified chain of founder readmissions in one
network resolves to the latest separate account. On cancellation close the
browser listener. After its return, pass only the raw directory response
to the stopped peer with a local bind address and the configured pin.
On success redeem its public packet once, then give it that same directory,
attempt and receipt. On **Continue sign-in**, repeat the authenticated directory
lookup. For a prepared writer keep the local keys, require the same scope
and a verified extension of the saved view. Check for the exact committed
addition before preparing any new attempt. Keep the original attempt on
an unchanged parent, including when an earlier write is in flight. For
an authorized writer finish the saved addition against its exact parent
and merge current evidence without requesting another receipt. Open chat
only after the installer has settled the profile.

Use canonical signed CBOR. The device request ID commits to the fresh
keys. Genesis binds the network pin, the exact verified tip binds the
authority, admissions and history generation. The revision and link
identify the enrollment. No OAuth state, login identifiers or secrets in
public evidence.

```
scope = ["https://auth.wilk.dev", service, link, genesis, revision,
         tip, deviceRequestID, attempt]
receipt = signed signInDevice [scope, issued, expires, requires, extensions]
requires = ["service-add"]
```

Require `issued < expires`, at most 600,000 ms apart, exact JavaScript
integers in Unix milliseconds, expiry no later than the fresh login
deadline. At first signing require `issued <= now + 120000` and strictly
`now < expires`. Historical replay checks the signed interval, never the
current clock. Expiry cannot undo a completed grant.

* Independent valid additions commute. Preserve all earlier grants. Merge
  exact retries once; fence disputed keys and conflicting uses of one
  attempt. A withheld control is not proof of absence. A concurrent cut,
  reset, root change or code replacement that invalidates the cited
  authority fences an unseen addition; do not silently certify it in the
  new term. A later cut must cover the addition to retain it as a survivor.
  Keep historical evidence and require fresh authorization for a new
  device. Ignore unrelated changes as a reason to evict existing devices.
* An authenticated private history range can supply an offline sibling's
  signed baseline only with a complete, verifiable policy closure, current
  grant and applicable floors. Merge all known decisions and fences first.
  Missing coverage keeps [private gates](conversation-states.md) closed for
  unresolved targets, not public chat. Never count the new empty profile as
  a legacy contributor. Review the detached baseline proof before use.
* Release enrollment requires a verified service link. Recreate unlinked
  trial profiles through **Register** in a new folder.

The alert is local to each sibling, keyed by grant ID. Derive the date
from the signed issuance time and the fingerprint from the verified
endpoint. Keep it across restarts until acknowledged there or resolved by
a verified cut. Opening the browser neither acknowledges a notice nor
removes a device.

#### Local sign-in alert

On each verified directory change and reopen, select the newest outstanding
grant for this account by signed issuance and then grant ID. Skip this
installation's own grants, grants already in the signed past when this
installation joined, and devices with verified cuts. Show concurrent
additions too. Suspension alone is not removal. Show one persistent
**New device added via sign-in** banner with the date and short endpoint
ID (full fingerprint in a tooltip), independent of names, chat and send state.
**Recognize** acknowledges just the displayed grant here. Only advance
to the next notice after durable local success or verified removal.
Ignore stale actions rather than applying them to the next notice.

The driver can recreate every alert from the verified roster. Persist
only a bounded set of installation-keyed digests of acknowledged grants
in `network.sign-in-seen`. No network effect, inclusion in backups or
trust decision. Missing, corrupted or copied preferences can reshow an
alert but cannot acknowledge an unknown grant. Never use these preferences
as cut authority.

#### Device management at auth.wilk.dev

**Local implementation, not deployed.** The sign-in alert opens the
account site. For linked accounts the service publishes additions and
removals. The verified directory is the only roster; the web list is
a projection. Linux setup uses the configured issuer for registration,
invitations and sign-in. Older trial pairing requests cannot be resumed.

| State | Transition | Visible result |
| --- | --- | --- |
| New network or invited member | Require [coordinated signup](recovery.md#coordinated-signup-offline-testing) with the pinned issuer before genesis or admission. Verify the signed link at both invitation and installation. Membership and login are separate decisions. | **Register** through `auth.wilk.dev`. Interrupted enrollment resumes the same request. No offline signup fallback. |
| Missing or different signup issuer, empty folder | Never initialize an account or offer pin, request or pairing exchange. Keep the offline demo separate. | Explain the missing service configuration. |
| Unfinished trial pairing | Preserve all files. Do not open chat, sign a new request, install an approval or discard the pending state. | Explain that setup needs a new folder and browser sign-in. |
| Installed folder | Preserve offline chat, connection settings and recovery. Require the configured service for **Invite a member**. | Offer **Manage devices** in place of device pairing. |
| Legacy commands, service enrollment present | Refuse local pairing, root device removal and manual invitation or join, including a linked guest presented to an offline inviter. Check the signed account before preparing a pairing request and the verified directory before approval or installation. An old offer without the account proof cannot be resumed. | Leave the profile and pending files intact. Use browser sign-in and **Manage devices**. |
| Chat or sign-in notice | **Manage devices** opens the fixed HTTPS account page in the system browser. Pass no account, credentials, endpoint or callback. Keep **Recognize** local. | The site authenticates the owner and lists devices by network, addition date and fingerprint. No removal on navigation. |
| Add | At redemption verify the fresh login, pinned enrollment and dual-signed request. Auth signs and commits the complete addition to the confirmed directory **before** returning it. | Even if the installer disappears, the owner can see and remove the grant. A fresh login with the same prepared keys can retrieve the committed proof, never reactivate a removed device. |
| Remove | After fresh authentication bind the choice to the exact linked account, revision, device and reviewed directory tip. Prepare the signed cut and commit against that tip. | Confirm only durable publication. Explain that disconnected peers can lag and previous copies cannot be recalled. |
| Last device | Cut immediately. Require exactly zero survivor wraps and one wrap for the anchored recovery key. Keep the account and service link eligible for an addition without any active endpoint. | Sign in on a fresh installation; use the code locally to recover history. |
| Device holding the current root (including the last device) | Cut the device immediately. The root secret may have been copied. Never allow it to reinstate the device or bypass service enrollment. | Persist **Replace your account key with your recovery code** on the site and remaining or newly added devices. Link to [account replacement](recovery.md#recover-after-device-loss) until verified replacement. |
| Root exposure | Preserve root decisions in the cut's signed past. A concurrent or later root decision has no effect unless signed under a reset descending from the cut. This applies to succession, governance, delegations, names and founder controls. Device grants, service operations and the offline code have their own authority. | Keep sign-in, surviving devices and code recovery available. A routine rotation cannot lift the restriction. |
| Concurrent code reset and service cut | Retain the retirement and its service notice. Check the signed `rootDevice` on a concurrent reset, even for an ordinary sign-in. A reset already superseded in the cut's signed past cannot expose the current key. For older resets without the field consider all survivors possible holders. Never install a parallel rekey sealed to a superseded code as the new history generation. | Removing a non-holder leaves governance available. A concurrent reset cannot reinstate the device or clear an exposure warning, in either delivery order. |
| Replace after a service cut | On an active installation review the exact tip and all active devices. Require the old offline code, a different saved code and a matching local recipient key. Issue one ordinary account reset with fresh root and history key, keeping exactly those devices. No pairing, new endpoint or reinstatement. | Sign in first if no installation remains. Remove any more lost devices through **Manage devices** before replacing the key. |
| Commit a replacement | After checking both codes, stage the exact signed reset and its parent tip with the private root seed, authenticated by the local endpoint. Use the device-authorized directory advance at the pinned account service. Its confirmed frontier must be included and the transaction must still see that frontier or the exact same result. Only after confirmation publish the directory locally. No codes, history secrets or root seed leave the peer. | Two surviving devices can review the same cut. Only one reset can commit; the other must sync the winner, never gossip its own proposal. |
| Reserve verification across a reset | Only a device signature under the **currently stored** device key can reserve an upload naming a different recovery authority. Require the exact signed tip and proposed authority from the verified result, including after any continuation. The code-only path always requires the stored authority. | This reserves verification work only. The reset still needs all ordinary signatures; no notice or account state is returned. |
| Interrupted replacement | Recheck the tip, local grant, signed intent and reset proof. Retry only those exact bytes through the service, even after a lost reply. If the local tip changed under the same root, first confirm the new directory without the staged reset to exclude a late commit, then drop the stale proposal and require review. After local publication only finish installing the exact root verified in the witnessed directory. Never sign another change to finish. | Keep both codes until **Check recovery code** verifies the new one. **Finish saving key** resumes the signed change. On refusal open chat to sync first. |
| Another device changed the root before publication | Only disregard a local intent signed by this endpoint for this network and revision, naming a verified previous root and a proposed key absent from the entire root history. Retire that intent under lock before staging a new change. Never reuse its seed. | A damaged, foreign or previously published intent cannot authorize a different key. A pending current key still requires finishing installation. |
| Duplicate or race | Serialize changes in the account's existing directory owner. Already cut means success with the original proof. If the view changed, recheck the target and recompute the survivor set before signing. Never retarget a replacement. | Two removals of one device cause one rotation. An add or different removal uses the preceding committed result. No sibling vote, fork prompt or recovery code. |
| Offline, missing or invalid response | Keep the last verified directory and all local floors. No lease, negative inference or startup wait. Use existing directory watches, reconnect and peer catch-up. | Existing devices work offline. The site cannot confirm a failed write; on return show the committed state. |
| Verified cut, from any transport | Stop affected links and queued releases immediately. Persist merged evidence and signing floors before any new audience effect. Recheck Safe, channels, DMs, couriers, history, key handoff, media and files. | Informed peers neither accept new work from nor send new traffic to the device. On that installation show **This device was removed**. Previously received keys, messages and external copies cannot be recalled. |

The chat driver no longer issues sibling cuts. Keep recognition,
historical signature and signer-age checks, ordinary directory
verification, key rotation, reset and independent conflict handling.
The offline test networks created by `create` and `request` have no
service enrollment. Neither command can modify an installation. Retire
their legacy commands together with those fixtures. Exercise the linked
entry points against a synthetic issuer, without a release switch for
tests. The founder root is not an alternative device manager.

**Authority during an outage.** Keep `netRemove`, the independently
signed network membership cut. It removes an account from this network,
including all its devices; it cannot selectively revoke an installation,
change a login, enroll a replacement or recover the account. Do not label
it as device removal. An informed peer enforces this cut even if the site
is down. The site must merge the cut before issuing further grants on
the affected path. No login or invitation undoes an observed cut.

#### First membership and return visits

Use the existing login, linked enrollment, signed directory and native
PKCE exchange. The founder must explicitly authorize the issuer to admit
new accounts to a particular genesis. A login is neither a founder key
nor a network invitation. Never send founder secrets to the site.

| State | Transition |
| --- | --- |
| No linked membership | On a fresh Discord login check the configured guild and role for that exact Discord ID. Require a non-pending member. Do not reuse an old account-creation check, email address, provider name or client assertion. A failed check cannot grant a membership. |
| Manual invitation | A current authorized inviter chooses the network. Issue an expiring, random, single-use `https://auth.wilk.dev/invite#<token>`; retain only its digest and the signed invitation scope. Opening or previewing a link requests only `/invite`. Do not log or forward the URL to Discord. Confirm the network and signed-in identity before redemption. |
| Eligible via either route | Verify the exact linked account, fresh device request and current signed admission authority. Bind the approval to the network, parent, inviter authority, account and request. Commit membership before exposing the signed result. Consume an invitation only with that result. A duplicate for the same attempt retrieves the same result; a race for a different account cannot transfer it. |
| Interrupted or stale | No partial installer and no replacement of a published writer. Reopen the original request with fresh authentication. An expired, withdrawn, spent or unauthorized invitation grants nothing. Do not silently choose a different network. |
| Existing member | Use the confirmed directory and ordinary device addition. Role loss alone does not cut earlier membership. A suspended account, unresolved fork or removed admission must not receive a new grant through the automatic route. |
| Wrongly removed | The current founder can explicitly sign a **new** admission descending from the observed cut. Verify the new path independently. Retain the cut, its message floors and the retired grants. Use a new account if identity continuity is unwanted. A repeated login cannot act as the founder. |
| Recovery code | Offer **Copy** and allow paste into the local unlock form. Explain that the code should be stored safely, separately from the device. Do not force retyping. Never put the code in a browser, URL, shared history or command recall. |

**Discord eligibility for automatic admission.** Treat the provider check
as evidence for one login. It does not grant network membership.

| Event | Transition |
| --- | --- |
| First Discord registration | Require verified email and a positive member response. Bind the exact Discord ID, guild and role to the session created by that callback. |
| Returning Discord sign-in | Repeat the member lookup with the current callback's token and granted scope. Missing scope, role loss, pending membership, wrong identity or guild, malformed response or provider failure leaves the new session without eligibility. Existing login and recovery remain available. |
| Other sign-in, linking or earlier session | Never inherit another session's check. Store no access token or full member response. |
| Consider automatic admission | In one database read require the live, unsuspended, under-ten-minute Discord session, original provider binding, matching enrollment and current configured guild and role. Recheck when consuming the login. Check founder authority, network and request independently. |

**Native admission after linked signup.** Use the signed
first membership
and the existing pending request file. Keep the bind address local.

| State | Transition |
| --- | --- |
| Founder | Require the exact reviewed roster tip, enrolled service and current founder root. Sign only the specified guild and role. Output the public Worker binding. |
| Register | Request signup on the one native directory lookup. Only a verified first-membership offer may carry a signed signup challenge. Existing memberships use ordinary sign-in. Sign the enrollment locally for the offered network. Redeem this PKCE code once for the enrollment receipt. Enrollment spends the login and confers no membership. |
| Interrupted enrollment | Keep the original draft, keys and network. A fresh challenge may renew the draft; the service returns the same receipt for an already linked signup. Once signed locally, preserve the receipt in the existing pending enrollment until publication so only the original code can complete it. |
| Join | Use a separate fresh login. If a prepared attempt exists, submit it directly, even if the reply was lost before the guest directory was indexed. Otherwise discover the current offer, then prepare and redeem. A changed parent requires explicit refresh. |
| Login spent, publication interrupted | Never restore a spent session. With a fresh eligible login and an unchanged parent, repeat only the identical verified admission ID for that account, attempt, link and device. Serialize competing spends. If already published, retrieve the signed result instead. |
| Prepared signup | Verify the offered pin against the linked signup, the independent service pin and both local keys. Bind one signed attempt to the offered tip. Save it atomically in `network.request` before returning its public packet. |
| Lost reply | Reopen with the same keys and return the saved packet. Never quietly retarget a prepared request. For an explicit refresh, present that packet on lookup. Require a changed parent, verify both old signatures and the linked login, and refuse an offer if the guest was already admitted, even before indexing. Only the new signed request can authorize publication. |
| Finish | Require the selected pin and revision, the exact signed admission under the approved parent and an active matching local device. Prepare empty storage at the admitted prefix, publish the extending verified directory last and adopt any additional controls on open. |
| Uncertain or changed | A missing key, altered pending record, retired grant or unverified reply cannot publish a profile. Never replace a selected writer. |

#### Relay admission

Use Iroh 1.7.0's HTTP access check in place of the inventory allowlist.
The signed roster controls application access even over a direct path.
The relay only checks whether an authenticated endpoint can establish a
new relayed connection.

| Event | Decision |
| --- | --- |
| Incoming relay connection | Iroh sends an empty HTTPS `POST /relay-auth` with `X-Iroh-Endpoint-Id` and the relay's independent bearer token. Check the origin, method, body, canonical ID and token before looking up a device. Never accept an account cookie, deprecated header alone or an ID in the URL. |
| Registered endpoint | Resolve the exact registered endpoint in the existing registration object. Require its owner to exist and be unsuspended, then recheck the same registration after the account read. Only then respond `200` with body `true`. Do not return an account identifier. |
| Pending, unregistered, removed or suspended | Deny. A second registration needs its own current authorization. A login, issued code or provisional directory alone cannot enable relay access. Project committed device additions and cuts into registration; do not use registration as a membership proof. |
| Authority unavailable | Preserve an unavailable registry or account service as HTTP 503. Never translate an outage into a live revocation. |

**Linked endpoint projection.** Keep the mapping to an account object
separate from its decision. A late index write must never restore an
older authorization. The registration object handles legacy endpoints
only until the duplicate setup path is retired.

| Event | Transition |
| --- | --- |
| Verified directory | In the same object transaction as the signed proof and tip, replace the active endpoint set for the exact enrolled revision. Include only signup devices and surviving service-granted paths. A pairing, receipt in isolation, inactive grant or another member's endpoint does not qualify. |
| Confirmed owner | Before spending a publication permit or publishing the first owner-confirmed view or any newly observed devices, reserve private D1 routes to the network, revision and enrollment link. Include historical signup, paired and sign-in endpoints, even if already cut. No routes from provisional uploads. A failed object commit leaves only a hint; a fresh authenticated lookup also backfills pre-projection views. A device cut of an indexed endpoint needs no routing write. |
| Another confirmed directory observes removal | For each effective removal of another linked revision, reserve its historical endpoint routes and a `(genesis, revision) → observer` hint before commit. Replace the observer's removal projection atomically with its verified tip. Never advance the removed account's own independent frontier or grant access by observation. |
| Removal hints exist | Before returning success, check each observer's current confirmed projection for this exact genesis, revision and enrollment link. A current removal denies even devices unknown to the observer, including when another check is unavailable. Without a live denial, any unavailable check means outage. Failed publication or a displaced decision cannot assert a removal. Readmission has a separate revision. |
| Relay check | After authenticating the relay, consult the linked route first. Check the linked owner and Discord association are live and unsuspended and the same confirmed object still lists that endpoint at its current tip. Return only the endpoint-bound boolean. An unavailable check is an outage. |
| Cut, conflict or suspension | Immediately deny from the current view or live owner state. Keep historical routes so a stale registration cannot overrule a cut. Never select between conflicting owners by arrival order. Only endpoints without a linked route can use the older registration flow. |

Always-on services can use the same route and object decision once their
signed service identity is bound to the responsible owner. Placement
preferences alone must never authorize transport.

Each relay runs the pinned 1.7.0 server with a small change to its HTTP
`AccessControl` implementation. This replaces the stock unconditional
denial on connection failure, using the same process, systemd unit, TLS
roots, authenticated endpoint ID and HTTP client. No second listener,
Worker-side cache, static list or synchronization job. The private
systemd state directory belongs to this relay only.

| Relay event | Decision and local state |
| --- | --- |
| Handshake | Serialize checks of the same endpoint. Always try the configured HTTPS authority first, once, without redirects. Bound the call including the body to two seconds. Never send the relay bearer elsewhere. |
| Exact HTTP 200 body `true` with matching `X-Lalia-Endpoint` | Record only the authenticated endpoint and last confirmation time. Atomically replace the private file and sync its directory. Allow. A new approval supersedes any prior denial. |
| Network unreachable, timeout or HTTP 5xx | Allow only a positive record on this host for that exact endpoint confirmed within the last seven days. Never refresh the timestamp on fallback. An unknown endpoint, expired or future timestamp, or unreadable record denies. |
| HTTP 403 body `false` with matching `X-Lalia-Endpoint` | Deny and evict the endpoint before releasing the next request. |
| Other response | An edge challenge, redirect, bad bearer or malformed response cannot speak for the registry. Log the outage and use the same unrefreshed fallback. A missing bearer or wrong authority prevents startup. |
| Restart during outage | Retain completed decisions across service and machine restarts. Ignore temporary files. Never authorize using a stale record after a failed eviction. |
| Membership or account change | A live denial overrides local history. During an outage the relay cannot learn a new revocation. Existing links are not reauthenticated here. Peers independently enforce verified roster cuts and retire links. |

### From verified proofs to a roster path

A signed login receipt does not override `Roster::active`. Derive one
path per surviving admission from
the service receipt in the exact parent view. The new device has already
signed the request with both keys. The installer and the service must
independently produce identical paths.

```
grant = receiptRecordID
path = H("sign-in-path", [grant, revision, deviceRequestID,
                          admission, set("parents", frontier)])
```

Use the receipt as the control wire. Supply the original request and
attempt ID alongside the control. As with other controls
the sorted frontier is detached. Use only the exact antichain, including
singleton genesis when it is the entire view. Keep the 4 KiB cap on
each signed record. Charge each path's parents, control ID, nine detached
IDs and the signed wires (one ID per started 32 bytes of their
combined length) to the directory budget. Apply the existing 4 MiB JSON
relay limit per path. Reject excess before publication. No splitting one
proof across partially installed controls.

| State | Check and transition |
| --- | --- |
| Prepare | Verify the full public proofs against the locked parent view and independent service pin. Build all paths as siblings with identical parents, request and grant. Retry the saved signed bytes; never bind a stale receipt to the new tip. |
| Authenticate | Check every duplicate's original wire, exact signer, request ID, path, grant and dependencies. Reconstruct the signed view from ancestors only. Use its anchored service binding for replay, never a pin supplied by the new device. Require the admission among the signed surviving admissions. Reject fabricated evidence before adding any key claim. |
| Project | Evaluate the receipt and ordinary device conflict rules in that parent view. Keep the pairing path `(admission, control ID)` on the device. A posted message still cites its actual admission. An invitation cites its specific authorization. If one admission falls, a different surviving authorized path can still support the device, never an invitation on the lost path. |
| Merge | Keep independent concurrent grants. Deduplicate notices and local installation by grant, not by path. Preserve conflicting uses of `(revision, attempt)` for different grants; suspend all such paths and dependent work without disabling unrelated devices. Resolve neither by arrival order nor by hash. A conflict in the future cannot retroactively enter an earlier signed snapshot. |
| Reconcile | Apply ordinary removal, suspension, reset, revocation, key reuse and root succession rules. Additionally fence an addition concurrent with a code replacement, even when the account root did not change. A code replacement descending from the addition preserves the already witnessed device. A signed rotation must cover every eligible survivor in its own view. A concurrent addition absent from that audience cannot join retroactively. |
| Activate | Require the exact new device active under the final merged view, matching local keys, fresh durable writer barriers and the policy gates above. Publish grant and notice evidence before chat effects. A historical or suspended path never permits new signing. |

Verify in dependency order without recursively calling full directory
verification for every nested sign-in. Reuse the projection's historical
path and authority checks. Check the full control-set tip over **all**
observed ancestors, including parked and opaque records. Check the
cited admission against effective admissions at that snapshot.
Never substitute the receiver's current root, recovery key, generation,
device set or service configuration for the historical one. Refuse the
whole candidate directory if a sign-in was ineffective or unauthorized
in its own parent view. Preserve the previous verified directory. A
valid addition suspended by a later merge stays in the evidence.
The service grant ships as an ordinary required control. Never strip
the control to manufacture an old-reader view.

Before live activation, generate reordered merges with repeated paths,
two independent additions, conflicting attempts, a concurrent veto of
one admission, stale and later root/code changes, an unseen device cut
and a reset. Verify a signed post and an encrypted DM copy by the new
device, acceptance by a returning sibling, exact rejection after a cut
and unchanged original grants. Check historical-reader refusal and
preservation of the last usable profile on failure.

### Installing the fresh writer

**For review, private Linux trial first.** No sign-in command on an
existing profile. Use `ProfileLock` on a new private directory from
the first emptiness check through preparation. Reacquire it before
reading any local state on resume. Hold it across every state change.
An in-flight browser interaction neither owns the lock nor supplies a
path. Bind each continuation to the exact attempt and phase. Keep one
private `network.sign-in` intent. No marker plus no installed profile
is **not** an invitation to reuse any keys found there.
Resolve the existing parent once per transition, so system links such as
`/home` to `/var/home` work. Use the resolved path throughout the locked
operation. Never follow a link at the destination itself or for a device
file. A changed parent cannot supply a different attempt or device.

| State | Durable transition and allowed effects |
| --- | --- |
| Empty | Verify the public directory against the independent pin, service and selected revision. Create the six fresh device files used by pairing: endpoint identity, everyday key, HPKE recipient key, archive key and both empty signing barriers. Generate incarnation and attempt independently. Sync files and directory, including the new directory's parent. No account root. |
| Prepared | Save the exact verified parent directory, pin, revision, service, bind address, incarnation, attempt and a purpose-separated fingerprint over the intent and all six files. Only then construct the dual-signed request. Re-read and compare keys, barriers, device ID and tip on every resume. Emit only public request fields. An incomplete preparation with no intent stays inactive. |
| Authorized | Recheck the exact parent, independent floors and live authority. Require the exact local endpoint, signing and recipient keys active and the grant in verified notices. Save the signed addition by synced replacement of the intent before sharing a control. Never persist OAuth credentials in this intent. |
| Installing | Replay the saved result independently. Verify both signing barriers are exactly the new signing public key. Pin the complete control set before publishing the profile. No history key is required. |
| Installed | Publish `network.json` last, exclusively, with the verified directory. Sync the directory. Remove the intent and sync before reporting success. A crash with both files is **already installed**: compare the grant, recheck all floors and finish cleanup, never rewrite a profile, stream, journal or database from the intent. A later cut or update pause stays effective. |
| Active | Reopen through normal writer checks. Use a fresh DM run. Bootstrap `AccountBlocks` without signup or legacy credit. A missing baseline fences unresolved private targets, never channel posting. Queue the control dependencies ahead of any dependent event. Reconcile other verified evidence before each live effect. No success UI until the active local grant and storage gates pass. |

Reject unexpected entries, additional writer state, aliases, shared
permissions, changed secrets, different pending work and journal or
profile rollback. Never select a generation by filename alone. Bound
every intent read before allocation. Never use a partially staged
profile for ordinary startup, setup, export or peer discovery. Between
processes reverify the coordinator and locally known floors before first
publication; a changed parent before authorization requires a fresh
attempt. After authorization replay against the saved parent, then merge
the independently verified current directory. Never sign again or change
the parents of the grant. Pin the original addition's control set
deterministically so an interrupted first write has exactly one valid
prefix. Publish the verified union, preserving any already published
extension. A restart with a published profile must verify that it extends
the original addition and matches the installation settings exactly.
Record further advances as ordinary directory updates. As on ordinary
open, pin outstanding control IDs before any live effect. A concurrently
learned cut, conflicting grant, rekey, replacement or unsupported view
stops activation; do not silently rebase or discard the evidence. Receipt
expiry is checked on fresh delivery, never to invalidate saved grants.

For the isolated journal trial, use `Log::pin_initial` under the original
lock and verify on restart that only the expected controls are present.
After provisioning, stage each intent change, head and profile
through `network.initial.partial` in the destination directory. On resume
validate the committed intent, scope, device and inventory first. Discard
and sync at most one private, singly linked staging file with that exact
name and a bounded length. Never select it or sweep `.tmp*`. A crash
before a complete prepared intent leaves no usable attempt. Preserve
that directory and restart in a new empty one with independent keys.
For the selected SQLite writer, require its own initial settled witness,
selector and independent signing floors. Never initialize a journal
beside a SQLite profile or switch formats to recover a failed install.
Inject interruption at every file and control barrier. Include a first
post followed by a stale leftover marker, a missing or advanced stream,
an extra key, a changed service and a cut during installation.

### Compatibility and the first link

**Decided: no compatibility negotiation for sign-in.** Neither
the coordinator nor the native app asks other installations for proof
of support. An offline or outdated device cannot veto another person's
sign-in. No new software inventory, cache or device-count limit.

For private rollout use at most one owner switch per network for new
issuance. Before enabling, warn that the first addition affects older
builds across **all accounts**. List affected devices known from existing
information by verified account and endpoint fingerprint. Mark unknown
versions as such; neither an offline device nor a chat protocol number
establishes compatibility. The list is advisory. Disabling issuance
does not revoke a grant or change historical replay.

Apply the ordinary required-rule pause.
Keep Safe text working. Never automatically send drafts on upgrade.
The historical [pre-sign-in fixture](linux-playback.md) rejects an
incoming directory and retains its old view, or refuses to open a profile
already containing `SignIn`. It predates graceful degradation. Preserve
its files and reopen with an updated build.

`network_routes` admits known live endpoints and a separate final removal
path. A fresh device is initially neither on a returning peer. Publish
the signed addition with the existing coordinator directory upload.
The receipt alone cannot substitute for this device-signed addition.
Let authorized members learn it through coordinator catch-up. Verify the
complete candidate against the receiver's own pin and merge with all
known controls. Persist controls and pins, queue sibling notices and
recheck the current active grant before ordinary route selection. Never
omit a required path for a mixed-version link. No introduction handshake
or exception to peer admission. A returning sibling's account-only watch
is insufficient when all siblings are offline: exercise catch-up by a
different member without disclosing replacement status or private state.

For the private trial each confirmed `(genesis, revision)` already has
one public directory. On chat open and on a roster change, watch our
own account and those of the existing symmetric relay neighbors, only
where enrolled with the configured service. The account ring stays
stable across device additions, so the old neighbors can learn a new
representative before the first link.
The reader need only be a current device in the same network. Its own
account need not have enrolled. Keep the existing replacement subscription
private to that account. At most seven directory watches per device:
the local account and three accounts each way on the ring.

| State | Transition |
| --- | --- |
| Publish | As today, send the local signed directory through `advance`. A fresh device absent from the saved view can extend it by bounded observation. No new authority from a receipt alone. |
| Watch | Use the service's existing one-use status challenge. Sign `lalia/recovery/directory-read\0` followed by the challenge signature, genesis, enrolled revision, reader endpoint and local tip (raw fixed-width bytes), with the active reader's everyday key. Send `watch_directory` with those fields and the challenge. This signature cannot read status or authorize any change. |
| Check | Verify the saved proof and current reader against the confirmed tip. Recheck that tip and consume the challenge before supplying the public directory if tips differ, or null if equal. Never include replacement evidence or status. Bound directory watches separately from personal watches. |
| Refresh | Only a public directory change sends `{"refresh":true}` and closes that watch. Reauthorize before disclosing anything else. A replacement notice alone must not wake these readers. |
| Learn | Verify against the local genesis, merge signed controls (including local-only branches), and apply through the ordinary durable roster transition. Ignore a redundant view. A changed roster replaces the watches. A failed read grants no route and does not prevent ordinary chat. |

## What a storing peer learns

It sees connecting endpoints and routes, depositor and reader proofs,
signed outer headers, ciphertext lengths, timing, repeated handles,
inventory order and which objects are fetched together. General proofs
can identify the network and writer. An account-scoped DM proof may
identify the account keeping its copy; keep its counterpart, inner IDs,
text and private policy inside encryption. Timing may still link two
participants. A peer already entitled to a channel can of course read
that channel. Storing copies gives it no new keys. Static recoverable
history does not provide forward secrecy.

## “My history from x to y”

Reuse history transport with explicit
feature negotiation. A calendar interval is a UI filter, not a proof:
messages can be backdated and concurrent writers have no common clock.

| Request | Verification and progress |
| --- | --- |
| `heads` | Discover signed writer manifests and signed storage inventories for each eligible handle. Pin the source, predecessor, committed end and digest. Preserve distinct branches. A storage promise is not a source commitment. |
| `range` | Translate the missing source interval into inclusive inventory positions at a named head. Keep the mapping from original positions to deposits inside sealed manifests. Never treat a DM sequence hint as authority or assume one globally contiguous writer. |
| `page` | Check exact request, head, interval, order, proofs, predecessor and continuation. Charge bytes and entries, including rejected rows. A missing middle, empty nonterminal page or premature end is a gap. Verify suffixes against authenticated manifest proofs; do not advance a contiguous prefix over a hole. |
| `get` | Fetch the original deposits and dependencies by digest. Verify outer and inner records, scoped keys, exact lengths, policy and historical evidence. Missing, substituted or unsupported required objects keep coverage incomplete. |
| `changed` / cancel | Freeze each pass. Queue one successor on new evidence. Invalidate stale offers on disconnect or cancellation. Release cursors, leases and SQL transactions before network or UI waits. |

For example, if a writer commits through 120 and one peer returns
101–109 and 111–120, request 110 from another peer. Keep 110 missing
even if a page says “done”. A second copy of 109 or a claimed head of
109 cannot close it. A signed prune can explain a missing body, never
reconstruct it.

Compare every known writer's claimed range against the verified deposits,
not just against what one store chose to list. Keep conflicts and
independent floors across opt-out and restart. A blank device with a
static secret cannot prove a lone peer did not hide a whole newer signed
suffix or writer, including a deletion. Compare independent peers and
remembered heads when available. Report **through the advertised heads**
and unknown freshness honestly. Stronger freshness requires an independent
current witness. No store can recover a change never forwarded to it.

## Before display and before release

Apply all known suppression, expiry, erasure, blocks and recovery fences
before admitting bodies. A missing policy dependency restricts affected
reads. Recheck on display, search, previews, quotes, accessibility,
copy and PRIMARY. New restrictions invalidate affected rows immediately.
Request history policy before content and never let an older peer clear
a newer restriction. A restored view is not proof of live block coverage.

Review the trust and enrollment mechanism, permission expiry, signed
directory and range formats, retention, quotas, revocation, deletion and
first-delivery scope before implementation. Keep existing holder pins
and conflicts during retirement of the dedicated role. Cloud remains
design-only.

Test with synthetic messages and a storage peer as the only reachable
endpoint. Remove original installation keys. Exercise code unlock now
and passkey separately when added. In a second test keep a sibling offline
through sign-in. Send from the new device with the sibling offline, then
prove the sibling can send under its original grant without a reset.
Reconnect both a root and a paired sibling. Each must show its own
persistent notice exactly once per grant, including after restart.
Open **Manage devices** from the paired sibling, remove the new device
on the site and verify that replay cannot reactivate it. Exercise a lost
add reply, duplicate removes, concurrent add and remove, disconnected
operation and catch-up after restart. Reject peer-issued changes to a
managed account.
Compare local history after disconnect against the admitted channel and
DM union, including long-retained messages, multiple writers,
edits, blocks, removals and gaps. Check no peer plaintext and zero
outbound delivery effects. Generate truncation, conflicting heads,
wrong audiences, stale responses, duplicate receipts, partial transfer,
rotation, deletion and crashes at each durable boundary. Exercise
progress, restart, cancellation and accessible warnings with Hegel,
Dart and Bombadil.

Test placement with mixed 100 MB and larger regularly reachable peers,
then disconnect the larger ones. Measure the share of actual charged
bytes, independent copies and missing ranges, including tiny messages,
backpressure, dishonest credit, partial groups and a full small-peer pool.
