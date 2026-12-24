//! Writes the synthetic profiles of this version, which later versions have to
//! open: `cargo run -p lalia-api --example write_profile -- FOLDER`.
#[path = "../tests/support/profile.rs"]
mod profile;

fn main() {
    let root = std::env::args().nth(1).expect("the folder to write to");
    std::fs::create_dir(&root).expect("a new folder");
    profile::write(root.as_ref());
}
