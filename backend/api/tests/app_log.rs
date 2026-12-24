//! A program of its own, because the log takes what the whole process says.
use lalia_api::api::{log_line, start_log};

#[test]
fn the_log_holds_places_and_numbers_but_no_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.txt");
    start_log(path.to_str().unwrap().to_owned()).unwrap();
    let secret = "SECRET";
    tracing::error!(target: "lalia_test", count = 7, ok = false, secret, error = ?secret, other = %secret, "x {secret}");
    tracing::info!(target: "lalia_test", count = 8, "too quiet");
    tracing::error!(target: "iroh", count = 9, "not ours");
    log_line("open".to_owned());
    std::thread::spawn(move || panic!("{secret}"))
        .join()
        .unwrap_err();
    let log = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<_> = log.lines().collect();
    assert_eq!(lines.len(), 4, "{log}");
    assert!(lines[0].ends_with(" rust RELEASE none"), "{log}");
    assert!(lines[1].contains("ERROR lalia_test:"), "{log}");
    assert!(lines[1].ends_with(" count=7 ok=false"), "{log}");
    assert!(lines[2].ends_with(" app open"), "{log}");
    assert!(lines[3].contains(" rust PANIC app_log.rs:"), "{log}");
    assert!(!log.contains(secret), "{log}");
}
