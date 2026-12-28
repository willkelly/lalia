//! Developer CLI for disposable local directories. Private keys stay with
//! the author's own ssh-keygen. The recipient needs only the signed file.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod kit;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    return kit::run(&std::env::args().skip(1).collect::<Vec<_>>());
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    Err("desktop only".into())
}
