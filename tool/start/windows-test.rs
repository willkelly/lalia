use std::env;
use std::fs::OpenOptions;
use std::io::Write;

fn main() {
    assert!(env::args().skip(1).eq(["a b", "東京"]));
    let path = env::current_exe().unwrap();
    let number = path
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    let mut heard = OpenOptions::new()
        .create(true)
        .append(true)
        .open("heard")
        .unwrap();
    let word = |name| env::var(name).unwrap_or_else(|_| "-".into());
    writeln!(
        heard,
        "{number} {} {}",
        word("LALIA_OLDER"),
        word("LALIA_FAILED")
    )
    .unwrap();
    if number == "5" {
        std::process::exit(word("TRIAL").parse().unwrap());
    }
}
