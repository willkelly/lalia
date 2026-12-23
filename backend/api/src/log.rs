//! The log a person can send when something does not work. It cannot hold a
//! message text, a name, a key or an address: of each event it takes the
//! place in our source and the numbers, never anything formatted.
use std::fmt::{Debug, Write as _};
use std::fs::File;
use std::io::Write as _;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

static FILE: OnceLock<File> = OnceLock::new();

/// Adds a line of the `app` or of `rust`. Nobody else writes to the file while it is open here.
pub(crate) fn line(who: &str, text: &str) {
    let Some(mut file) = FILE.get() else { return };
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |t| t.as_millis());
    // One write per line, because many threads come here. If it fails there
    // is nowhere left to say so, and the app goes on.
    drop(file.write_all(format!("{ms} {who} {text}\n").as_bytes()));
}

struct Log;

#[derive(Default)]
struct Numbers(String);

impl Numbers {
    fn add(&mut self, field: &Field, value: impl std::fmt::Display) {
        write!(self.0, " {}={value}", field.name()).expect("a String takes all text");
    }
}

impl Visit for Numbers {
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.add(field, value);
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.add(field, value);
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.add(field, value);
    }
    // Everything else arrives here and may hold anything, so it stays out.
    fn record_debug(&mut self, _: &Field, _: &dyn Debug) {}
}

fn place(meta: &Metadata<'_>) -> String {
    format!(
        "{} {}:{}",
        meta.level(),
        meta.target(),
        meta.line().unwrap_or_default()
    )
}

impl Subscriber for Log {
    fn enabled(&self, meta: &Metadata<'_>) -> bool {
        meta.is_event() && *meta.level() <= Level::WARN && meta.target().starts_with("lalia_")
    }
    fn event(&self, event: &Event<'_>) {
        let mut numbers = Numbers::default();
        event.record(&mut numbers);
        line("rust", &(place(event.metadata()) + &numbers.0));
    }
    // `enabled` refuses every span, so none of these is ever asked for.
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

/// Appends which release this is, and the warnings, errors and panics of this process, to `path`. A
/// second call changes nothing.
pub(crate) fn start(path: &str) -> std::io::Result<()> {
    let file = File::options().append(true).create(true).open(path)?;
    if FILE.set(file).is_ok() && tracing::subscriber::set_global_default(Log).is_ok() {
        line(
            "rust",
            &match lalia_release::Built::this() {
                Some(built) => format!(
                    "RELEASE keys={} number={}",
                    built.keys.generation, built.number
                ),
                None => "RELEASE none".to_owned(),
            },
        );
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // The payload is formatted text. The place is enough.
            let (file, line) = info.location().map_or(("?", 0), |l| (l.file(), l.line()));
            let file = file.rsplit(['/', '\\']).next().unwrap_or(file);
            self::line("rust", &format!("PANIC {file}:{line}"));
            before(info);
        }));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_log_holds_places_and_numbers_but_no_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.txt");
        super::start(path.to_str().unwrap()).unwrap();
        let secret = "SECRET";
        tracing::error!(count = 7, ok = false, secret, error = ?secret, other = %secret, "x {secret}");
        tracing::info!(count = 8, "too quiet");
        tracing::error!(target: "iroh", count = 9, "not ours");
        super::line("app", "open");
        std::thread::spawn(move || panic!("{secret}"))
            .join()
            .unwrap_err();
        let log = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<_> = log.lines().collect();
        assert_eq!(lines.len(), 4, "{log}");
        assert!(lines[0].ends_with(" rust RELEASE none"), "{log}");
        assert!(lines[1].contains("ERROR lalia_api::log::tests:"), "{log}");
        assert!(lines[1].ends_with(" count=7 ok=false"), "{log}");
        assert!(lines[2].ends_with(" app open"), "{log}");
        assert!(lines[3].contains(" rust PANIC log.rs:"), "{log}");
        assert!(!log.contains(secret), "{log}");
    }
}
