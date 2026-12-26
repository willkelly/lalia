//! What niri 26.04 and newer tells over its own socket, one line of JSON each
//! way (`niri-ipc` 26.4.0: `Casts` and `Windows`).
use std::io;
use std::path::Path;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// Far more than any number of windows needs.
const LONGEST: u64 = 16 << 20;

/// The process that has the window behind this `PipeWire` node. None: it is no
/// window, or niri cannot say, or the person has made it the cast that they
/// point at one window after the other. niri may change the window of any cast
/// later, and this asks once.
pub async fn window_process(socket: &Path, node: u32) -> Option<u32> {
    let casts = ask(socket, "Casts").await?;
    let mut casts = casts.as_array()?.iter();
    let cast = casts.find(|cast| cast["pw_node_id"] == node)?;
    if cast["is_dynamic_target"] != false {
        return None;
    }
    let id = cast["target"]["Window"]["id"].as_u64()?;
    let windows = ask(socket, "Windows").await?;
    let mut windows = windows.as_array()?.iter();
    let window = windows.find(|window| window["id"] == id)?;
    let process = u32::try_from(window["pid"].as_u64()?).ok()?;
    (process > 0).then_some(process)
}

async fn ask(socket: &Path, what: &str) -> Option<Value> {
    let answer = async {
        let mut niri = UnixStream::connect(socket).await?;
        niri.write_all(format!("\"{what}\"\n").as_bytes()).await?;
        let mut line = Vec::new();
        let mut answer = BufReader::new(niri.take(LONGEST));
        answer.read_until(b'\n', &mut line).await?;
        serde_json::from_slice::<Value>(&line).map_err(io::Error::from)
    };
    match answer.await {
        Ok(answer) => answer.get("Ok")?.get(what).cloned(),
        Err(error) => {
            tracing::info!(%error, what, "niri does not say");
            None
        }
    }
}
