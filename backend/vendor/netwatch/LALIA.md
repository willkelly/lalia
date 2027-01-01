# Our copy of netwatch

The source of netwatch 0.20.3 from crates.io, MIT or Apache-2.0. The commit "Carry
netwatch 0.20.3 as published" holds it unchanged. The licence texts are from
https://github.com/n0-computer/net-tools at the commit in `.cargo_vcs_info.json`,
since the package has none. iroh uses it for its UDP sockets.

Two changes in `src/udp.rs`:

- When the network changes, iroh lets go of its port and binds the same one again. If
  another program had taken it in between, the error ended iroh's endpoint for good:
  every connection was lost and no new one possible until Lalia was started again. Now
  the socket takes any free port.
- `BindOptions::preferred_ports` lets a caller requesting port zero give a
  range and starting point. `SocketState::bind` tries the range once on the
  socket itself, then port zero. A rebind uses the same code, starting at
  the current port if in range. Outside the range, only recovery from a
  socket error tries to keep that port first. An explicit rebind gives the
  range another chance. Without the option the old behavior stays.

iroh 1.7.0 announces the new port itself when it saw the change of the network. After
an error of the socket alone it does not (`TODO` in iroh's `transports/ip.rs`). Peers then
reach us through a relay until the next change; without a relay we have to dial them.

Tried on 2026-12-24 with two endpoints and a relay on one computer, where another program
took the port. A connection that we had dialed went on directly after 0.3 s, and one that
the other side had dialed after at most 15 s, when its old path had timed out. Something
stays: while a connection that we dialed is open, the other side cannot open a second one
to us. iroh there keeps the old port as the chosen path and sends nowhere else.

Tests: `backend/node/tests/port_taken.rs`, `ports` in the node's
`sync/profile.rs`, and the socket recovery test in `src/udp.rs`.

This copy goes away when iroh's netwatch survives a taken port and supports
preferred ports on bind and rebind. Then
delete this folder and the `[patch.crates-io]` entry in `Cargo.toml`; `port_taken.rs`
stays and must be green.
