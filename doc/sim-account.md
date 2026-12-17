# Simulated profile registration

`lalia-core` includes `account` on every paired snapshot, starting at `unknown`.
The fixture lasts for one process, even with a chat state file. It uses
`https://registry.invalid`, a fixed endpoint and a dummy ticket. No browser,
network, profile key or credentials are needed.

Send these [registration commands](contract.md#profile-registration) and
the simulator-only `account_confirm` in order:

```json
{"op":"register_status","seq":1}
{"op":"register_begin","seq":2}
{"op":"account_confirm","seq":3}
{"op":"register_status","seq":4}
{"op":"register_finish","code":"01234567","seq":5}
```

1. The first status check returns `unregistered`.
2. Begin returns `pending` with `account.browser_url` **only on that reply**.
3. Use `account_confirm` in place of opening the link. It returns `code_required`.
4. Status also returns `code_required`. Repeating begin gives the link again
   without resetting a live code's guess count.
5. Finish returns `registered` with `account.account_id:"sim-account"`.
   Subsequent begin, status and well-formed finish requests return that ID.

`register_cancel` is local. It acknowledges immediately, preserves the
attempt and any armed network fault, and succeeds even when idle.

## Hold a request in flight

Ordinary requests complete immediately. To delay one until you explicitly
release or cancel it, wrap a begin, status or finish in `account_hold`.
The nested `request` needs its own nonnegative integer `seq`.

```json
{"op":"account_hold","seq":10,"request":{"op":"register_begin","seq":11}}
{"op":"register_status","seq":12}
{"op":"register_cancel","seq":13}
{"op":"account_hold","seq":14,"request":{"op":"register_status","seq":15}}
{"op":"account_release","seq":16}
```

* Snapshot 10 acknowledges the hold. `account.in_flight` is `11` on
  this and intervening snapshots. Chat continues. Request 12 and any
  other begin, status, finish or hold return `registration_busy`.
* Snapshot 13 acknowledges the cancel and carries
  `account.completion:{"seq":11,"error":"registration_cancelled"}`.
  The held begin never reaches the registry.
* Snapshot 16 acknowledges release and carries `account.completion:{"seq":15}`
  on success. Release delivers the request exactly once, using the registry
  state and fault at release time. Releasing while idle returns `invalid_request`.

The simulator emits **one snapshot per input**, echoing the outer `seq`.
Where the paired peer sends a separate request reply before the cancel
acknowledgment, the simulator puts the held result in `account.completion`
on the acknowledgment only. Read any `error`, `retry_after` or `browser_url`
for that request there; `account.state` shows the resulting state.
`account.in_flight` disappears on completion. No timer advances the request.

## Exercise failures

Finish accepts a string of eight ASCII digits. Malformed input returns
`invalid_code_format` without spending a guess. After confirmation, the
first four wrong guesses return `invalid_code`; the fifth returns
`code_exhausted` and state `retry`. `account_confirm` then returns
`invalid_request` until `register_begin` succeeds again. Confirm after
begin to get five new guesses. Finishing without an attempt returns
`unknown_attempt`; finishing before confirmation or after exhaustion
returns `code_unavailable`.

`{"op":"account_expire"}` removes the unfinished attempt at the registry.
The displayed state stays unchanged until the client checks: status or a
well-formed finish then returns `unknown_attempt` and `retry`. Begin again
before confirming. Expiring a missing or registered attempt returns
`invalid_request`.

```json
{"op":"account_error","error_kind":"rate_limited","retry_after":30,"seq":6}
{"op":"register_status","seq":7}
{"op":"register_status","seq":8}
```

`account_error` acknowledges successfully and arms a fault for the next
begin, status or finish delivered to the registry. Holding a request,
local rejection and cancellation leave it armed. A later valid
`account_error` replaces it.
In this example only reply 7 has `error`, `error_kind` and `account.error`
set to `rate_limited`, with `account.retry_after:30`. Reply 8 succeeds.

* `rate_limited` preserves the state. Only this fault accepts `retry_after`,
  an optional integer from 0 through 4294967295 seconds.
* `transport_error` also preserves the state and remaining guesses.
* `account_disabled` clears the attempt and account ID, returning `unregistered`.

Invalid fault parameters or confirmation without an outstanding attempt
return `invalid_request`.
