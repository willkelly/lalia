# What can we cut before the private release?

**Recommendation: one browser login, one device request from Lalia.**
Let `auth.wilk.dev` vouch for identity with a short signed
statement. Retire the ticket and live connection experiment. Keep
message and history keys on devices. A crash must not reuse a signing
position, and an update must not silently undo a removal.
This is a review of the local trials, not a deployment plan.

## Sign-in

Open the system browser from Lalia. Use the native authorization-code
flow with [loopback redirect](https://www.rfc-editor.org/rfc/rfc8252#section-7.3)
and [PKCE](https://www.rfc-editor.org/rfc/rfc7636). Lalia listens briefly
on a random port on a literal loopback address, checks the return state,
then redeems the single-use code over HTTPS at the pinned origin using
its private verifier (S256). Bind the exact redirect and purpose. Only
the short-lived authorization code and state return through the browser.
The recovery code stays in Lalia. This needs support at the login
service; it is not a feature of the existing signup endpoint.

**Owner decision: the service alone can authorize a new sender.** Drop
the native countersignature. A stolen login or dishonest service can
add a device with the owner's full message access, past and future.
Warn each existing device persistently and let it remove the new one.
Removal stops future access when peers learn the cut. It cannot recall
copies already obtained.

**What could that device read?** By design, any retained Safe or General
text a member can see, including old posts. It can also get old
incoming DMs from their original authors and old outgoing DMs from the
owner's other devices when those authors reconnect. Each new endpoint
starts with no delivery acknowledgements. This is intended. A certified
sibling may automatically share the account's history keys. When all
siblings are offline, the recovery code opens stored encrypted copies.
Login alone does not decrypt ciphertext. Private notes and drafts on
another disk do not travel through chat. Shared notes are channel content.
See [the delivery paths](personal-history.md#what-a-new-login-can-read).

| Mechanism | Real failure it addresses | Smallest reasonable choice |
| --- | --- | --- |
| Ticket, two displays, endpoint comparison, stream handles and signatures | A person follows somebody else's pairing link and approves the wrong laptop. A second app intercepts a browser reply. | Delete the pairing ceremony. The app that started login redeems it and submits its own signed device request without another approval dialog. PKCE stops use of an intercepted code; it cannot make a malicious app trustworthy. |
| Stream slots, eviction policy, address grouping and wakeups | Idle connections fill the server while the owner is still pasting a ticket. | Delete with the streams. Keep normal request size, login expiry and service rate limits. |
| Fresh login, enrollment lookup and signed receipt | A reused browser session or a changed Discord name points at the wrong account. Peers offline at sign-in later need evidence. | Keep a fresh linked login and one short-lived receipt bound to this account, network, device and current authority. Reuse the existing verified directory. |
| Separate challenge, confirmation, spend and lost-reply retrieval | Two submissions race, or Wi-Fi dies after the service commits. | Spend the login once for the exact request. A lost reply means signing in again. If the signed addition was saved locally, resume it instead. |
| Native recovery-code signature and history unlock | A bad key wrap leaves an apparently successful but empty history. | Delete the signature. Verify every history key locally; a failed unlock does not disable sending. |
| Peer proofs for account actions | Two offline devices disagree on a device removal or recovery. | For linked accounts prefer one service-signed decision over collecting peer endorsements. Keep signed evidence so offline peers can enforce removals later. A service decision cannot itself rotate the content keys or recover an unlinked account. |
| Fresh keys, installation marker and staged files | Power fails halfway through setup, or the owner selects a populated profile. Reusing another writer's state risks two messages at one position. | Preserve an incomplete setup and start in a new empty directory. Once the signed result is durable, finish under lock and publish the profile last. Do not copy sibling positions. |
| All-device readiness | A laptop left in a drawer cannot understand a new control. | Delete. List known affected devices before enablement; unknown versions stay unknown. Keep Safe chat usable on future update holds. |
| Separate first-link protocol | An existing member cannot route a connection from a new endpoint yet. | First try distributing the ordinary public control through existing directory sync. If no reachable member can learn it this way, report the missing path. Do not weaken membership checks. |

Before shipping, demonstrate a crossed browser return, a lost
reply, offline siblings and a restart after saving the grant. A new login after
a lost reply is the main user-visible cost of the simpler flow.

## Storage and distribution

| Mechanism | Real failure it addresses | Smallest reasonable choice |
| --- | --- | --- |
| SQLCipher, WAL and transactions | A crash splits a message from its index or ACK. A copied database exposes plaintext. | Keep one encrypted database and SQLite's own commit and recovery. Delete the experimental page trees and duplicate indexes after transferring their behavior tests. |
| External witness, pending intent and signing floors | Restoring yesterday's valid encrypted DB alone loses confirmed writes and can rewind the writer. A crash between the DB commit and the outside marker looks similar. | Keep one independent selection and the existing signing floors. The staging trial records the previous and expected commitments in the transaction itself. Never ACK before advancing the marker. Restoring *all* files together defeats a purely local witness. |
| Clean-close marker and repeated full replay | A process dies with work in flight. Scanning years of history on every launch delays chat. | Keep the clean flag in the same witness if measured startup needs it. Run full replay at migration and uncertain recovery; use indexed reads on clean open. Avoid another log. |
| Sealed courier inventory, migration and file-by-file retirement | Restarting during a move can lose the only offline copy, reset expiry or charge a ticket twice. | Prefer leaving third-party mail in the existing bounded spool, outside the personal database and backups. Then there is no move or retirement list. Keep expiry, consent, quota and ticket checks. This changes the proposed SQLite switch; prove restart and backup exclusion before removing the migration gate. |
| Rust verifier compiled to Wasm | Separate JS and Rust parsers disagree about which device the service signed for. | Keep one verifier if the service needs to check public evidence. Do not add a second signature format. |
| Per-file Wasm source inventory and repeated recipient rebuilds | A release omits a Rust module, notice or dependency, or includes private files. | Prefer one reviewed public source tree, locked inputs and one clean recipient rebuild per release. Reuse it across downloads. Remove the hand-maintained subset only when the complete public tree fits the distribution channel and reproduces the binary. Keep source access, hashes and notices. |
| Special holder identity, cards, permissions, routing and storage | An always-on machine keeps history when laptops sleep. An old opt-out must not turn into consent. | Removed the live lanes **before** replacing their coverage. Current builds cannot retrieve General history held only by an operator. Preserve operator directories, cuts, pins, conflicts and opt-outs. Require independently verified replacement copies before retiring custody. Never silently transfer consent. |

The [sign-in trial](personal-history.md), [storage switch](storage-sqlite.md),
[source builder](../tool/recovery-source.py) and [historical holder
design](blind-holder.md) describe the current mechanisms. The proposed
cuts above are not claims that the replacements have shipped.

## Which keys still earn their keep?

* **After removal:** keep the signed cut, new sender epochs and fresh
  account history key wrapped only to survivors. Recheck the audience
  before each release. Someone who copied an old key must not get future
  messages. This takes effect as writers learn the cut.
* **Before removal:** all current devices of the same account have equal
  access. Keep old keys so old ciphertext remains readable. Hand them
  over from a sibling without another vote or code prompt. Per-generation
  recovery wraps are a way to open stored copies with no sibling online,
  not a new access decision for each generation.
* **Local protection:** keep device signing, endpoint and local database
  secrets private to each installation. Sharing a message or an account
  history key does not require copying a device's writer or database.
* **Identity:** trust the pinned login service. A service compromise can
  create a real device, so checks requiring *a* device signature do not
  defeat it. The separate [code replacement](recovery.md) flow also
  trusts service time. Keep the distinction between adding a device and
  replacing the root. A compromised service is a reason to show the
  persistent notice. Independently retained copies and keys make a
  [fork](history.md#recovery-onto-a-new-network) possible in principle.

## Could a new run on every launch replace the witness?

**For message positions alone, potentially. For the whole profile, no.**
DMs already have a run field. General and Safe sequence by certified device;
starting again at one under that key is a fork. A new certified device
per launch would change membership, notices and key distribution. It is
not just a counter reset. Changing Safe's wire would break the help line.

Starting a run only after an unclean close also misses a restored *clean*
snapshot. More importantly, a fresh run does not restore a forgotten
block, removal, deletion, courier exposure or acknowledged message.
An explicit old-backup restore can show a gap and reconcile policy before
sending; silent DB rollback during normal use cannot assume that consent.
The byte cost is secondary. At ten launches a day, a control per launch
would add 3,650 controls per device per year. Starting on the first post
instead costs nothing for read-only sessions.

**Staging experiment:** one FULL transaction, then one synced marker
replacement before any external effect or next batch. This cuts one file
sync, rename and directory sync per batch. If the database is ahead on
reopen, verify its input prefix and recompute the commitment. Require the
transaction's exact expected result and its exact predecessor in the
independent marker. A missing marker, skipped batch or rollback of the
database alone stops recovery. This removes the pre-commit file write
and intent state. It does not eliminate the signing floors, clean-close
flag or independent rollback check. See the [crash cases](storage-sqlite.md).
