//! Says whether this version of Lalia opens a profile, while Lalia is closed:
//! `cargo run --release -p lalia-api --features convert --example check_profile -- FOLDER [PLACE]`.
//! It changes nothing in the profile. For a while there is a private copy in
//! PLACE, or else beside the profile. Ctrl+C ends it and removes the copy.
use lalia_api::api::{check_profile, left_checks};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[tokio::main]
async fn main() -> std::io::Result<ExitCode> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let folder = args.next().expect("the folder of a profile");
    let folder = folder.canonicalize()?;
    let beside = folder.parent().expect("a folder in another").to_owned();
    let place = args.next().unwrap_or(beside);
    for left in left_checks(&place)? {
        println!(
            "An earlier check was killed. If no other runs now, delete its copy of your \
             messages and keys: {}",
            left.display()
        );
    }
    let stop = Arc::new(AtomicBool::new(false));
    let asked = stop.clone();
    let mut check = tokio::task::spawn_blocking(move || check_profile(&folder, &place, &asked));
    let said = tokio::select! {
        said = &mut check => said,
        pressed = tokio::signal::ctrl_c() => {
            pressed?;
            stop.store(true, Ordering::Relaxed);
            check.await
        }
    };
    Ok(match said? {
        Ok(good) => {
            println!("{good}");
            ExitCode::SUCCESS
        }
        Err(reason) => {
            println!("not good: {reason}");
            ExitCode::FAILURE
        }
    })
}
