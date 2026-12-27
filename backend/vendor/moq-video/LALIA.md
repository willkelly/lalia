# Our copy of moq-video

The source of moq-video 0.22.7 from crates.io (sha256
d55bd9b6d6a7ef03c1a854b05b2521bf1ac04892f672c4d551a535712ae23b82, MIT or
Apache-2.0), without its examples, benches, development dependencies and the
sample pictures and videos of its tests, so those tests do not compile here. The
licence texts are from https://github.com/moq-dev/moq, since the package has none.

`src/capture/picker` uses the macOS 14 system picker without listing the
desktop. Each selection gets its own stream. From 15.2 a single window
with a verified owner can also supply the sound of that app, including its
other windows, on that very stream. Each enable gets its own audio output.
Replacement, suspension, sleep and teardown revoke delivery immediately.
`lalia-screen` exercises the picker with synthetic callbacks.

In `src/capture/wgc`, the Windows system picker runs on a thread with its
own window and message loop (`Win32_UI_Shell` in `windows` for
`IInitializeWithWindow`). Dropping the question cancels it. `Source::Picked`
keeps the exact item it returned, including when the frame pool changes
size. Closing that item ends the stream. The picker gives no window handle
or process; its display name is never used to find a window or its sound.

For a picked item, `frame/wgc.rs` chooses once between the video processor
and a CPU copy. `frame/d3d11/readback.rs` stages BGRA when discovery says
the processor is unsupported; `frame.rs` keeps that distinct from an error
on one frame. The same `I420::from_bgra` converts PipeWire pictures.
`lalia-test` exposes the synthetic comparison and the WARP test to
`backend/screen/tests/wgc.rs` only in development builds of the dependency.

One change is in `src/mf.rs`, with one more feature of `windows`: Windows N has
no Media Foundation, and the library is now looked for before its first use. A share
then uses OpenH264. `.cargo/config.toml` lets the program start without it.

Five are in `src/capture/pipewire.rs`, the last one in `portal.rs` beside it
too (`settle.rs` only lost a user):

- `Dequeued::new` built its value also for a null buffer. Dropping that gave the
  null pointer to PipeWire, which crashed when a screen changed its size.
  `then_some` is now `then`.
- A new size or format ended the stream, and going on needed the picker again or
  a saved permission. The stream now goes on, and the frames have the new size.
  `src/desk.rs` of lalia-screen waits until it holds still and makes a new encoder.
- One call of `process` may stand for several buffers, and only one was taken. The
  last picture before the screen became still then never came.
- What a screen draws after a new size but before our buffers for it exist is lost,
  and a still screen does not draw again. The capture is now started again as soon
  as these buffers are there, up to eight times without a picture in between. The
  format can be the one we had: of several quick changes only the last one comes. That
  a real desktop draws whenever a capture starts is an assumption until somebody
  has tried it on Sway and on GNOME with a still screen.
- `Kind::ScreenOrWindow` asks the desktop for both kinds, or for the one that it has.
  The answer may be either, never a virtual screen. Such a capture opens as soon as
  the person has picked, with the size that the desktop told (0x0 if none), and waits
  for a picture without a limit, since a window can be hidden. A source of one pixel
  has nothing to show, as niri's "Dynamic Cast Target" before something is chosen. A
  source of the desktop that goes away, of every kind, ends with `None` and no error.
  The stream and its node can both tell of one end, and the first reason counts.
- `Stream::window` tells the node of a picked window, for the question whose it is.
  No permission is asked to stay with the desktop (`PersistMode::DoNot`).

The third and fourth were seen with PipeWire 0.3.48 and the invented screen of `tool/screen-trial`,
which draws exactly once for each change.

What is left, measured with that screen when it stays still after a new size:

| PipeWire | Changes of the size | Picture lost | Stays wrong |
|---|---|---|---|
| 0.3.48 (Ubuntu 22.04), one change | 1420 | 8, each came with the next change on the screen | 0 |
| 0.3.48, three changes at once | 1330 | 12, ten of them came so | 2, until the share is started again |
| 0.3.48, five at once, two of them to the size it has | 400 | 4, each came so | 0 |
| 0.3.48, the same from a source with nothing to show | 400 | 4, each came so | 0 |
| Ubuntu 26.04's, three changes at once | 580 | 0 | 0 |

Waiting for the stop before the new start did not help (6 losses in 204, against 4 in
340 before). So the histories of `tests/nodes.rs` need a newer PipeWire than 0.3.48.

To take a newer version, copy its source here and make the six changes again.
When upstream has them all, delete this folder and the `[patch.crates-io]` entry.
