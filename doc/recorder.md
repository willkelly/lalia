# Paired recorder service

[Pair A and B](first-network.md#chat-between-two-paired-peers) first. Use a
dedicated, private profile on B, on durable storage with file locking,
atomic rename and sync. The service requires the existing identity and
`peer.json`. Run one process per profile. The recorder is the paired
recipient, not an additional participant or a public file server.

Add these local settings alongside the routes in each `peer.json`:

| What to acknowledge | A (sender) | B (recorder) |
| --- | --- | --- |
| Saved chat history | `"trust_recorder":true` | `"recorder":true` |
| Approved files | `"trust_file_recorder":true` | `"file_recorder":true` |

Each flag defaults to false. Enable either row or both. Restart A in
ordinary mode. For files, run B in the foreground under a supervisor with
a positive aggregate byte budget below 2⁵³ bytes so every reported
quantity is an exact JSON integer (here 10 GiB):

```sh
exec target/debug/lalia-peer "$HOME/.local/share/lalia/b" recorder 10737418240
```

For chat alone omit the number and leave `file_recorder` off. A budget
does not enable the role. The budget applies to the `recorder` command;
do not run an interactive peer instead to serve this profile.

On A, [offer and approve](files.md#local-commands) each file separately:

```json
{"op":"file","seq":1,"action":{"op":"offer","chat":"#dev","id":"f1","path":"/home/me/photo.jpg"}}
{"op":"file","seq":2,"action":{"op":"approve","chat":"#dev","id":"f1"}}
```

Wait for the successful `seq:1` response before approving. B saves chat
automatically. Neither the post nor a history acknowledgment authorizes a
file transfer. Only a matching approval from A starts a save. Check A's
`history` on the post and `retention:"retained"` on the file card. The
latter acknowledges verified installation and a committed lease; it
doesn't prove future availability or make B a download source for others.

## Operation and recovery

B ignores stdin, including EOF. Its private JSON Lines client requests
bounded chat snapshots. Stdout reports changes to `online`, file counts
(`saving`, `retained`, `refused`), `policy_refusals`, `file_quota` and
errors, without message text, names or paths. `file_quota` is null for
chat alone.
For file recording it shows `limit`, `charged` and `remaining` in bytes,
plus `unsettled`, the number of stopped transfers awaiting a final
measurement. `charged` includes reservations, not just bytes on disk.
Stop the process to change configuration. Restart it on the same profile to reconcile stages,
resume approved saves and replay receipts. Keep the entire profile together.
Finish or cancel manual downloads and close outgoing offers before switching
an interactive profile to service mode.

The file budget covers installed blobs and stages for this pair (including
archived chats) plus the missing bytes of each active save, even when
offline. Checking an installed copy needs no staging space. A replacement
after a failed check needs its own reservation. A missing or damaged
file at the final installation check expires the lease. A can approve
a new lease. An interrupted check retries on reconnect or restart.

If a save doesn't fit the recorder budget, B refuses it before
starting a transfer. B's `policy_refusals` breaks down the subset of
`refused` files for which A sees `retention:"refused"` and `refusal:"policy"`:

* `capacity`: the missing bytes didn't fit the budget.
* `disabled`: file recording was off.
* `publishing`: an earlier publication of this offer hadn't settled.
* `unspecified`: no local reason was recorded for this lease (older books).

Only B sees this breakdown. Counts cover the latest refused leases on
open offers. Freeing space alone does not change a
decision. Counts survive restarts. Once the cause is resolved, approve the
**same** offer again on A for a new lease. A lost connection or retryable
source failure keeps the reservation. A source denial refuses the lease;
a terminal disk or integrity failure expires it. Neither retries on its own.

Revocation, expiry and refusal release unused space once B has closed
the stage. An offline save that never started releases it immediately.
B counts any remaining prefix at its actual length, even beyond the last
reported progress. A renewed save must reserve the rest. A discard can
race installation: installed bytes stay charged, once per digest. If B
cannot confirm closure or inspect the file, it keeps the reservation.
After a worker confirms closure, a failed measurement is retried on the
next reconnect unless a newer attempt or active lease owns the stage.
If `unsettled` persists, fix the storage or lock problem and restart
without waiting for a reconnect. Startup recounts the store and unfinished
saves instead of using the old reservations. If existing files and outstanding
reservations exceed a lowered budget, startup fails (`too_large`) rather
than evicting data. Each active offer needs its own staging space even if
another offer has the same digest. Only the service should write this store.
Allow additional disk space for chat, metadata and filesystem overhead.

### Closed copies

Closing an offer discards its private stage, **not** the installed file.
An installed digest can also be a manual download, an outgoing import,
or another chat's copy. Even a recorder receipt can refer to a pre-existing
file. The books do not record exclusive ownership, so there is no safe
delete-by-offer command. Orphan digests also count towards the budget.

When the budget fills, stop the process and move the **whole** profile
to larger private storage if needed. Restart only that copy with a larger
budget, and renew the refused approvals on A. Moving individual blobs
can invalidate receipts and lose the only remaining copy of a file.

The service accepts up to 1,024 distinct file offers per sender across
all chats, including empty files and archived, revoked or expired offers.
At the limit it reports `too_large` for new offers. Existing offers can
still be replayed, approved or closed. Closing an offer preserves its ID
so a replay cannot reopen it. An interactive profile already above this
limit cannot start as a recorder.
