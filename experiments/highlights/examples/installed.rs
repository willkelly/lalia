//! Disposable stand-in for the installed host. No profile or app API.
#[cfg(not(unix))]
fn main() {}

#[cfg(target_os = "macos")]
#[path = "../src/probes.rs"]
mod probes;

#[cfg(target_os = "macos")]
fn control() {
    use std::ffi::CString;
    use std::io;
    use std::net::{Ipv4Addr, TcpListener};
    let exe = std::env::current_exe().unwrap();
    let worker = exe
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("Helpers/lalia-highlight-worker");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let checks = probes::attempts(
        &std::env::current_dir().unwrap(),
        listener.local_addr().unwrap().port(),
        &CString::new(worker.as_os_str().as_encoded_bytes()).unwrap(),
    );
    assert!(checks.iter().all(Result::is_ok), "{checks:?}");
    assert!(listener.accept().is_ok());
    for i in 0..4 {
        let mut results = std::array::from_fn(|_| Err(io::Error::from_raw_os_error(libc::EPERM)));
        assert!(probes::denied(&results));
        for fault in [
            Ok(()),
            Err(io::Error::other("skipped")),
            Err(io::Error::from_raw_os_error(libc::ENOENT)),
        ] {
            results[i] = fault;
            assert!(!probes::denied(&results), "check {i}");
        }
    }
}

#[cfg(unix)]
fn main() {
    #[cfg(target_os = "macos")]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "control")
    {
        return control();
    }
    println!("Trial ready.");
    match check() {
        Ok(()) => println!("Highlight received."),
        Err(why) => println!("Highlights unavailable. {why}"),
    }
    println!("Trial finished.");
}

#[cfg(unix)]
fn check() -> Result<(), Box<dyn std::error::Error>> {
    use lalia_highlight_desktop::Installed;
    use std::io::{self, Read, Write};
    use std::time::{Duration, Instant};

    let timed = std::env::args_os().nth(1).is_some_and(|arg| arg == "timed");
    let began = Instant::now();
    let report = |times: [Option<u128>; 3]| {
        let total = began.elapsed().as_micros();
        let [digest, spawn, compile] =
            times.map(|us| us.map_or_else(|| "incomplete".to_owned(), |n| n.to_string()));
        println!(
            "Startup digest_us={digest} spawn_to_A_us={spawn} A_to_S_us={compile} total_us={total}"
        );
    };
    let installed = Installed::prepare().map_err(|why| {
        if timed {
            // Digest verification is the last step of preparation.
            report([None; 3]);
        }
        why.message()
    })?;
    // The test can change the installation at this precise boundary.
    const CHANGED: &str = "The worker changed before startup.";
    println!("Worker verified.");
    io::stdout().flush().map_err(|_| CHANGED)?;
    let mut go = [0];
    io::stdin().read_exact(&mut go).map_err(|_| CHANGED)?;
    if go != *b"!" && go != *b"?" {
        return Err(CHANGED.into());
    }
    let component = include_bytes!("../friends.wat");
    let mut worker = if timed {
        installed.timed_start(component, report)?
    } else {
        installed.start(component)?
    };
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
    Ok(result?)
}
