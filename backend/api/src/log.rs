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

/// Windows sent a click to another running copy. Never log its arguments.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub extern "C" fn lalia_log_other_notification() {
    line("notification", "other_session=1");
}

/// Step numbers are in notify_setup.h. No shortcut paths or session IDs.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub extern "C" fn lalia_log_notification_setup(step: u32, code: u32) -> bool {
    if FILE.get().is_none() {
        return false;
    }
    line("notification", &format!("step={step} code={code}"));
    true
}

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
