//! Captures and encodes one screen for the app that started it
//! (`src/program.rs`).
use std::process::ExitCode;

use lalia_screen::{Codec, Desk, Source, serve};
use tokio::runtime::Runtime;

fn source() -> Result<fn() -> Box<dyn Source>, &'static str> {
    #[cfg(feature = "drawn")]
    if std::env::args().nth(1).as_deref() == Some("--drawn") {
        return Ok(|| {
            Box::new(lalia_screen::Drawn {
                width: 640,
                height: 360,
                per_second: 30,
            })
        });
    }
    #[cfg(feature = "capture")]
    return Ok(|| Box::new(lalia_screen::Portal));
    #[cfg(not(feature = "capture"))]
    Err("this version of Lalia cannot capture a screen")
}

fn main() -> ExitCode {
    let end = source().map_err(Into::into).and_then(|source| {
        let runtime = Runtime::new()?;
        let desk = Desk::new(runtime.handle().clone(), Codec::Any, source);
        let end = runtime.block_on(serve(&desk, tokio::io::stdin(), tokio::io::stdout()));
        // A read of stdin may still be waiting, and nobody needs it.
        runtime.shutdown_background();
        end.map_err(Box::<dyn std::error::Error>::from)
    });
    match end {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
