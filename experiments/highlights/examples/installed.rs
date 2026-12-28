//! Disposable stand-in for the Linux download. No profile or app API.
#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    println!("Trial ready.");
    match check() {
        Ok(()) => println!("Highlight received."),
        Err(why) => println!("Highlights unavailable. {why}"),
    }
    println!("Trial finished.");
}

#[cfg(target_os = "linux")]
fn check() -> Result<(), &'static str> {
    use lalia_highlight_desktop::Installed;
    use std::io::{self, Read, Write};
    use std::time::{Duration, Instant};

    let installed = Installed::prepare().map_err(|why| why.message())?;
    // The test can change the installation at this precise boundary.
    const CHANGED: &str = "The worker changed before startup.";
    println!("Worker verified.");
    io::stdout().flush().map_err(|_| CHANGED)?;
    let mut go = [0];
    io::stdin().read_exact(&mut go).map_err(|_| CHANGED)?;
    if go != *b"!" && go != *b"?" {
        return Err(CHANGED);
    }
    let mut worker = installed.start(include_bytes!("../friends.wat"))?;
    // Let the Linux test inspect confinement before any message.
    let inspect = go == *b"?";
    if inspect {
        println!("Worker ready.");
        io::stdout().flush().map_err(|_| CHANGED)?;
        io::stdin().read_exact(&mut go).map_err(|_| CHANGED)?;
    }
    let result = if go != *b"!" {
        Err("Cancelled.")
    } else {
        let deadline = Instant::now() + Duration::from_secs(5);
        match worker.filter("film".into(), false, false, deadline) {
            Ok(3) => Ok(()),
            _ => Err("The worker failed its example check."),
        }
    };
    worker.shutdown().map_err(|_| "Worker cleanup failed.")?;
    if inspect {
        // Keep the parent alive until the test has checked for leaks.
        println!("Worker dropped.");
        io::stdout().flush().map_err(|_| CHANGED)?;
        io::stdin().read_exact(&mut go).map_err(|_| CHANGED)?;
    }
    result
}
