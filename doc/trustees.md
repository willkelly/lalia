# Make a network decision with three trustees

Three distinct trustees can act together without the founder online.
Each signs on their own device. Exchange only the proposal and the three
contribution files. Keep profile directories and private keys on their
respective devices.

## Prepare

Start with [network profiles](first-network.md#start-a-network). To appoint the
first three trustees, the [founder](first-network.md#manage-membership) runs
`lalia-peer FOUNDER network trust ENDPOINT` once for each of them. Run the
peers to sync membership, General and Safe mode history. **Stop the driver or desktop
app before running an offline command on that profile.** Each command needs
exclusive access.

Run `lalia-peer PROFILE network members` to list certified account revisions
and their endpoints. Check who owns each ID independently. Use full endpoint
IDs or `revision:HEX` with the full revision ID. An ambiguous endpoint
requires a revision. The list includes historical entries, even if they can
no longer sign. Withdraw trust separately for every trusted revision of a
disputed account; one removal then covers all its devices and revisions.
The founder cannot be a target. None of the
three trustees may be the target.

| Action | Target | Result |
| --- | --- | --- |
| `trust` | Ordinary member | Makes the member a trustee. |
| `withdraw-trust` | Trustee | Ends the role, retaining membership. |
| `remove` | Ordinary member | Ends membership. First withdraw trust from a trustee in a separate decision. |

## Recognize accounts

You can give an account a private label on this profile. Use the same full
endpoint ID or `revision:HEX` as for a decision:

```sh
lalia-peer PROFILE network label TARGET "Sam from choir"
lalia-peer PROFILE network members
lalia-peer PROFILE network unlabel TARGET
```

Run `label` again to replace the label. Use up to 128 UTF-8 bytes, without
leading or trailing whitespace, control characters or text direction
overrides. Labels apply to every revision of the same account in this
network. They stay on this device in the encrypted profile (in
`PROFILE/network.labels` on legacy profiles) and are never sent to peers
or included in a proposal, digest or vote.

`members`, `review` and `check-contribution` show your local label first.
If you clear it or haven't set one, **calls themselves** shows the name
the account supplied for that revision, if any. Members can supply this
name with `--name NAME` when running `network create` or `network request`.
The author code is the first eight hex digits of the endpoint ID, as in
chat. Device and message codes likewise abbreviate the full IDs shown
alongside them. Names and short codes can coincide. Always compare the full
IDs; only full endpoint or revision IDs can select a target or trustee.

If the profile opens but the private labels are unreadable, review, preview, signing and
vote checks warn on stderr and use signed names where available, plus the
ID codes. The warning stays out of the vote file. `members`, `label` and
`unlabel` report an error and leave the labels intact.

## Propose

Any active member can prepare a proposal. Here `PROFILE` is a local profile
path and `TARGET`, `ALICE`, `BOB` and `CAROL` are endpoint IDs. Replace
these placeholders and choose one action:

```sh
lalia-peer PROFILE network propose trust TARGET ALICE BOB CAROL > proposal.json
```

Save the files outside the profile. Check each command's exit status before
using its output. Send the same `proposal.json` to all three trustees.
The proposal is unsigned and grants no authority.

## Review and sign separately

On **each** trustee's device, using their own `PROFILE`:

```sh
lalia-peer PROFILE network review proposal.json
```

Check the network and genesis, decision, target account revision and
endpoints, and all three trustee accounts. These identities come from the
local verified directory. Compare the proposed and local control sets.
The listed parent IDs identify the latest controls the proposer saw on
each branch. They commit to all earlier controls on those branches. You
need those controls to verify the proposal. Unrelated additions can leave
it valid.

For `remove`, check **every revision and device** of the target. Review
previews your own Safe mode and General history separately. A **message
chain** links posts from one device in one conversation. Review lists
the last post in each chain by position and message ID, then follows its
signed links backwards to count the earlier posts it covers. A position
alone never covers a post.

For example, if you hold posts 1 and 3 but lack the header for 2, review
lists two chains ending at 1 and 3. If the missing header arrives and
links them, the chain ending at 3 covers all three posts. If the device
signed two different posts at 2, the link from 3 covers only the one it
names. The other needs a separate chain. Compare the full message IDs
even when positions match.

If the removal proof cannot fit every chain, the command reports how
many it skipped in each conversation on each device. It prioritizes one
longest chain per conversation and device before filling the remaining
space. Each trustee gets a third of the space. Another trustee's vote
can cover a chain your vote omitted. Messages outside all signed chains
disappear from active members' histories.

Even one chain per device can exceed a trustee's share of the proof if the
account has many devices. The limit of 256 devices applies to each account
revision, not to the account root across revisions.

The founder can run `lalia-peer PROFILE network remove TARGET --preview`
to see the current selection and omissions. If all local chains fit,
`lalia-peer PROFILE network remove TARGET` signs and publishes the removal.
If even one chain does not fit, that command reports the omissions and stops
before signing. Review the preview and, only if you accept the loss, run
`lalia-peer PROFILE network remove TARGET --accept-omissions`. This uses
the history held at signing, which may have changed since the preview.

**Covered local posts** counts each reachable post once, including posts
held only as headers. Two posts at the same position count as two posts
but one position. From 1 through the highest listed position, each
position without a covered message body here counts as a **gap**.
A gap can fill later, but only a matching signed chain can establish
coverage.

**Only posts citing an admission in the proposal's snapshot count.**
The same device can post under different invitations. Review lists
**local posts excluded by this proposal** separately for each revision
and device, including headers without text. For example, if only post 2
cites an admission outside the snapshot, it cannot link 3 back to 1.
Posts 1 and 3 remain in separate chains. The exclusion does not block signing.
To include the new admission, prepare a fresh proposal and collect new
approvals.

**Each vote uses the trustee's local message chains at signing.** The proposal
fixes the account, trustees and network snapshot. The removal combines
all three lists of chains. If Alice and Bob sign different branches,
both branches count, even if Carol signs an empty list. If all three omit
a device, none of its messages remain eligible to sync.

Each signer also witnesses the target's latest signed public name known
to them at signing, or records that they have none. Review shows this
separately from your private label. The newest verified name among the
three observations stays on the member's old posts. If nobody saw a
rename, use the signup name or account code. A later rename cannot
change that history.

Only if you agree, replace `DIGEST` below with the **full 64 hex characters**
after `Statement digest:` in your own review. Never use a digest supplied
by someone else. Use a distinct output filename on each device:

```sh
lalia-peer PROFILE network contribute proposal.json --approve DIGEST > alice.json
```

The profile does not save reviews. `--approve` gives your explicit consent
to that exact proposal digest. Signing rechecks the proposal and trustee
authority. For removal the vote includes the signed header of the last
post of each selected chain, without message text. Posts and renames you
receive between review and signing can change your observations without
changing the digest or requiring another review. Return just the resulting
contribution. To decline, do not sign.

**Votes do not expire.** There is no deadline to gather all three. Instead,
peers check for changes to the target and the trustees' authority:

* Any subsequent decision about the target makes the proposal stale,
  even if another decision later restores the target's original status.
* An effective withdrawal of a signer's trust concurrent with the decision
  always vetoes that signer's vote. Restoring trust cannot revive a vote
  from an earlier term.

## Verify and apply

Any active member with the necessary controls can verify the contributions.
Check each reported trustee and statement digest against your review.
For removal, compare the **message chains** and **public name witnessed**
in the three reports. The
counts describe your own device, not the signer's. A vote supplies the
signed header of each chain's last post, so you can check its link to
an earlier local post even if you never received the last post yourself.
That last post only counts as local if you already hold it.
**Local posts outside these chains** may be covered by another vote or
become reachable when a missing header arrives. No vote on this proposal
can cover the separately listed excluded posts.

```sh
lalia-peer PROFILE network check-contribution proposal.json alice.json
lalia-peer PROFILE network check-contribution proposal.json bob.json
lalia-peer PROFILE network check-contribution proposal.json carol.json
lalia-peer PROFILE network combine proposal.json alice.json bob.json carol.json
```

`combine` independently verifies the proposal, all three signatures in
any order and the author, admission, position and message ID of each
chain's last post. It rejects missing, duplicate, invalid or mismatched
votes. The final removal ID
differs from the proposal digest: it commits to all three lists and name
observations. The member combining the votes adds no further observations.
On success it saves the signed decision immediately in this profile and
pins the new control set in the journal. Restart the peer to share it
through normal synchronization. If a decision has become stale, sync and
start again with a fresh review and three new approvals.

If several removals of the same account take effect concurrently, peers
use the founder's chains in each conversation where a founder removal
includes at least one chain. In other conversations they use the trustees'
chains. At least one selected removal must cover the exact post through
a chain whose admissions are all in that removal's snapshot. An invitation
by the removed member can survive if any of the removers saw it, even one
who signed no chains.
