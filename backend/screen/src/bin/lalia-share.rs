//! Captures and encodes one screen for the app that started it
//! (`src/program.rs`).
#![cfg_attr(windows, windows_subsystem = "windows")]
use std::process::ExitCode;

use lalia_screen::{Codec, Desk, Source, serve};
use tokio::runtime::Runtime;

fn source() -> Result<fn() -> Box<dyn Source>, &'static str> {
    // An invocation for invented pictures must never open the desktop
    // picker, even if this copy came without the drawn feature.
    if let Some(arg) = std::env::args_os().nth(1) {
        if arg != "--drawn" {
            return Err("unknown argument to lalia-share");
        }
        #[cfg(not(feature = "drawn"))]
        return Err("this version of Lalia cannot draw an invented screen");
        #[cfg(feature = "drawn")]
        return Ok(|| {
            Box::new(lalia_screen::Drawn {
                width: 640,
                height: 360,
                per_second: 30,
            })
        });
    }
    #[cfg(all(feature = "capture", target_os = "linux"))]
    return Ok(|| Box::new(lalia_screen::Portal));
    #[cfg(all(feature = "capture", windows))]
    return Ok(|| Box::new(lalia_screen::Wgc));
    #[cfg(not(all(feature = "capture", any(target_os = "linux", windows))))]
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
