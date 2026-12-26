# Our copy of netwatch

The source of netwatch 0.20.3 from crates.io, MIT or Apache-2.0. The commit "Carry
netwatch 0.20.3 as published" holds it unchanged. The licence texts are from
https://github.com/n0-computer/net-tools at the commit in `.cargo_vcs_info.json`,
since the package has none. iroh uses it for its UDP sockets.

One change, in `src/udp.rs` (`SocketState::rebind`):

- When the network changes, iroh lets go of its port and binds the same one again. If
  another program had taken it in between, the error ended iroh's endpoint for good:
  every connection was lost and no new one possible until Lalia was started again. Now
  the socket takes any free port.

iroh 1.7.0 announces the new port itself when it saw the change of the network. After
an error of the socket alone it does not (`TODO` in iroh's `transports/ip.rs`). Peers then
reach us through a relay until the next change; without a relay we have to dial them.

Tried on 2026-12-24 with two endpoints and a relay on one computer, where another program
took the port. A connection that we had dialed went on directly after 0.3 s, and one that
the other side had dialed after at most 15 s, when its old path had timed out. Something
stays: while a connection that we dialed is open, the other side cannot open a second one
to us. iroh there keeps the old port as the chosen path and sends nowhere else.

Test: `backend/node/tests/port_taken.rs`.

This copy goes away with the first iroh whose netwatch survives a taken port. Then
delete this folder and the `[patch.crates-io]` entry in `Cargo.toml`; `port_taken.rs`
stays and must be green.
