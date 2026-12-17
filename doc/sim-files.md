# File scenarios in `lalia-core`

Send one JSON object per line. Each returns one snapshot with the same
card fields and `file` actions as [paired files](files.md). Only the
simulator accepts these fixtures. Nothing advances on a timer.

`file_offer` defaults to `sender:"mira"`, `chat:"#dev"`, `id:"case"`,
`filename:"case.zip"`, `size:25165824` and `ts:0`. Set `sender:"will"`
to post a local offer instead. Both examples below can run in the same
session: the same ID in opposite directions gives two posts and two
cards. Join them by `(chat, sender, id)`. Repeating an offer preserves
the post and progress; changing its name or size gives `conflicting_offer`.
The other per-offer fixtures take the same optional `chat` and `id`.

With chat online, use `reject` on an outgoing card's `post_id` and
current attempt to set `post_rejected:true`. This concerns only the
timeline post. A subsequent `receipt` for that post clears the flag,
even if the offer was withdrawn in the meantime.

`file_source` controls Mira's reachability for all files, independent of
chat connectivity. Mira starts online. Going offline pauses incoming
network transfers and makes outgoing `recorder_online` false. Reconnecting
resumes eligible transfers without creating a receipt.

## Download from Mira

```jsonl
{"op":"file_offer"}
{"op":"file","action":{"op":"download","chat":"#dev","id":"case"}}
{"op":"file_progress","bytes":8388608}
{"op":"file_source","reachable":false}
{"op":"file_source","reachable":true}
{"op":"file_progress","bytes":25165824}
{"op":"file","action":{"op":"open","chat":"#dev","sender":"mira","id":"case"}}
```

`file_progress` takes an absolute byte count while fetching. It cannot
decrease or exceed the size. Reaching the size completes the download.
`file_deny` makes the current network reader wait for `source_denied`.
To retry, repeat the exact `file_offer`, then explicitly `download` again.
Reconnecting alone cannot clear a denial. Both reader commands accept an
optional `attempt` (default current). The first fetch is 1; every new
fetch increments it. Late results from a previous fetch cannot advance
or deny the next one. `file_revoke` and `file_expire` close Mira's offer.

## Offer to Mira and request recording

```jsonl
{"op":"file_offer","sender":"will","filename":"out.zip","size":100}
{"op":"file","action":{"op":"approve","chat":"#dev","sender":"will","id":"case"}}
{"op":"file_recorder","report":"progress","bytes":40}
{"op":"file_recorder","report":"source_denied"}
{"op":"file","action":{"op":"approve","chat":"#dev","id":"case"}}
{"op":"file_recorder","report":"progress","bytes":100,"lease":1}
{"op":"file_recorder","report":"retained"}
{"op":"file","action":{"op":"expire","chat":"#dev","id":"case"}}
```

Mira is a trusted recorder. Only `approve` starts a save. `file_recorder`
targets Will's outgoing offer and requires Mira online. `progress` updates
`saved_bytes` monotonically up to the file size. Even full progress is
`saving` until an explicit `retained` report confirms verified storage.

`policy`, `source_denied` and `cancelled` refuse a pending save. `revoked`
and `expired` end a pending or verified lease. Access stays open. Except
after `cancelled`, approve again to request a new lease. Reports default
to the current `lease` (initially 0); specify an old number to simulate a
late report during a new save. It cannot change the new lease. The local
`file` actions `revoke` and `expire` permanently close the **offer**.

## Local copies

Use `file_offer` instead of a path-based `offer`. Open and export check
local availability but have no filesystem effect or `file_path`. Will
can open an outgoing original even after closure; only a cached incoming
copy can be exported.
The fixture blob ID is lowercase BLAKE3 of UTF-8 `size:filename` (decimal
size); it does not refer to real media. File transfers are process-local.
With a chat state file, posts persist. Repeating a scenario reattaches
the card to the original post by chat, sender and offer ID, even when
the control supplies today's timestamp. The saved filename must match.
Only the post survives; fixture size and transfer progress are not
stored in chat. A fresh offer ID makes a separate post for the same
fixture, as in [real file transfers](files.md#sharing-again).

In the simulator `verify` on a cached incoming copy succeeds immediately:
no disk worker runs, so `checking` is false and `last_check` is null.
`verify` on any other card fails.
