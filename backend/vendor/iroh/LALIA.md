# Our copy of iroh

iroh 1.7.0 from crates.io (MIT or Apache-2.0). The commit “Carry iroh
1.7.0 as published” holds it unchanged. The archive's SHA-256 is
`1a77268a1eee8cc08d4379f5ec1fb141ed801e8d3b002cd2eaa339505dcb0359`.

One change in `src/endpoint/connection.rs`: expose noq's existing
`Connection::set_send_window`. The builder can set it at the start,
but a share may change paths and viewers on an established connection.
Limiting outstanding stream bytes while sending pictures over a relay
leaves room for voice on its TCP connection. See `relay_home.rs` in
the node tests.

Local only. Nothing sent upstream. Drop this copy when a release exposes
the setter.
