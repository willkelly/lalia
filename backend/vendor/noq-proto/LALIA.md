# Our copy of noq-proto

The source of noq-proto 1.7.0 from crates.io, MIT or Apache-2.0. The commit
"Carry noq-proto 1.7.0 as published" holds it unchanged. iroh uses it for every
connection.

Our changes, all in `src/connection/mod.rs`, one commit each:

1. Path numbers that were never seen (`abandon_unseen_path`)

- A connection has a stock of 8 path numbers. When a side gives a path up, the
  other one answers and allows one more number. noq did neither when no packet of
  that path had ever arrived there. After seven such paths a connection could open
  no other, and a link on the relay stayed there until it ended. The draft demands
  the answer (draft-ietf-quic-multipath-21, section 3.4: "When an endpoint receives a
  PATH_ABANDON frame, it MUST send a corresponding PATH_ABANDON frame"), calls this
  case "not an error", and leaves the limit to each side.
- The number is replaced after 3 PTO, when the state of the old one is gone. So a
  peer never makes us hold more than 8 at a time, however fast it gives paths up.
  The idea to wait is from the fork agent-habilis/noq (pull request 2), no code is.

It helps as soon as the side that accepted the connection has it. Only the side
that dialed opens paths, so it needs nothing.

2. The keep-alive of a path (`on_packet_authenticated`)

- Only sending on a path puts its keep-alive off, receiving does not any more. A side
  that only received on a path never sent there, because its answers go over the path
  that carries its data. So when the direct path failed in one direction, the other side
  could hear nothing for 15 s although the relay worked, and the whole call ended.
- An unused path now carries a small packet from each side every 5 s, not from one side.

Each side keeps the path open for the limit of the other. So the change protects the
other side, also an old one. A new side with an old one opposite can still lose the call.

Tests: `path_numbers.rs` and `path_keep_alive.rs` in `backend/node/tests`, and
`unseen_paths_return_their_ids` among noq's own, which our workspace does not run.

This copy goes away with the first iroh whose noq has the repairs. The public issue
for the first change is https://github.com/n0-computer/noq/issues/804. If a release has only
one of them, take its source and keep the commit of the other. Then delete this folder and the
`[patch.crates-io]` entry in `Cargo.toml`; the tests stay and must be green.
