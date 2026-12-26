//! The witness belongs to the draw, including its runtime workers. Only
//! commands_loss_and_restart arms it. See doc/design/peer-first-failure.md.
use super::{OWNER, Watch};
use serde_json::json;
use std::fmt::{Arguments, Debug};
use std::io::{self, Write};
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Once};

// A second panic can reach the hook while the first one is being written.
static FIRST: Once = Once::new();

pub(super) struct Case {
    dir: PathBuf,
    tree: String,
    seed: u64,
    batch: u64,
    history: usize,
    phase: &'static str,
    step: usize,
    peer: Option<usize>,
    actions: Vec<String>,
    difference: Option<(String, String)>,
    pending: Option<String>,
}

pub struct Draw;

impl Drop for Draw {
    fn drop(&mut self) {
        OWNER.set(None);
    }
}

pub fn start(seed: u64, batch: u64, history: usize) -> Option<Draw> {
    let dir = std::env::var_os("LALIA_FAILURE_DIR")?;
    let tree = std::env::var("LALIA_TREE").expect("LALIA_FAILURE_DIR needs LALIA_TREE");
    assert!(matches!(tree.len(), 40 | 64) && tree.bytes().all(|b| b.is_ascii_hexdigit()));
    super::install_hook();
    let case = Case {
        dir: dir.into(),
        tree,
        seed,
        batch,
        history,
        phase: "setup",
        step: 0,
        peer: None,
        actions: Vec::new(),
        difference: None,
        pending: None,
    };
    let mut watch = Watch::new();
    watch.case = Some(Mutex::new(case));
    OWNER.set(Some(Arc::new(watch)));
    Some(Draw)
}

fn update(f: impl FnOnce(&mut Case)) {
    OWNER.with_borrow(|owner| {
        if let Some(case) = owner.as_ref().and_then(|w| w.case.as_ref()) {
            f(&mut case.lock().unwrap());
        }
    });
}

pub fn step(phase: &'static str, step: usize, peer: Option<usize>, action: Arguments<'_>) {
    update(|case| {
        case.phase = phase;
        case.step = step;
        case.peer = peer;
        case.actions.push(format!("{phase} {step}: {action}"));
    });
}

pub fn note(action: Arguments<'_>) {
    update(|case| case.actions.push(action.to_string()));
}

pub fn target(i: usize, action: Arguments<'_>) {
    update(|case| {
        case.peer = Some(i);
        case.actions.push(format!("peer {i}: {action}"));
    });
}

pub struct Checking(Option<usize>);

pub fn checking(i: usize) -> Checking {
    let mut old = None;
    update(|case| old = case.peer.replace(i));
    Checking(old)
}

impl Drop for Checking {
    fn drop(&mut self) {
        update(|case| case.peer = self.0);
    }
}

/// Only call at a failed check, with the kit's own labels and values.
pub fn difference(what: &str, expected: impl Debug, actual: impl Debug) {
    update(|case| {
        case.difference = Some((
            format!("{what}: {expected:?}"),
            format!("{what}: {actual:?}"),
        ));
    });
}

pub struct Pending(Option<String>);

/// Keep the cause only until the wait is dropped, even on cancellation.
pub fn waiting(what: impl FnOnce() -> String) -> Pending {
    let mut old = None;
    update(|case| old = case.pending.replace(what()));
    Pending(old)
}

impl Drop for Pending {
    fn drop(&mut self) {
        update(|case| case.pending = self.0.take());
    }
}

// No arbitrary assertion messages or Debug dumps. These operands are
// useful even when neither side is known to be the model.
fn comparison(message: &str) -> Option<(String, String)> {
    if message.starts_with("never reached [") {
        return Some(("directed row reached".into(), "missing".into()));
    }
    if message.starts_with("assertion failed: ") {
        return Some(("true".into(), "false".into()));
    }
    let relation = message
        .strip_prefix("assertion `left ")?
        .split_once(" right` failed")?
        .0;
    if !matches!(relation, "==" | "!=") {
        return None;
    }
    let scalar =
        |value: &str| matches!(value, "true" | "false" | "None") || value.parse::<i128>().is_ok();
    let (_, values) = message.split_once("\n  left: ")?;
    let (left, right) = values.split_once("\n right: ")?;
    (scalar(left) && scalar(right)).then(|| {
        (
            format!("left {relation} right"),
            format!("left={left} right={right}"),
        )
    })
}

pub(super) fn panic_at(location: Option<&Location<'_>>, message: &str) {
    let Ok(Some(owner)) = OWNER.try_with(|o| o.try_borrow().ok()?.clone()) else {
        return;
    };
    if owner.case.is_some() {
        let at = location.map(|l| {
            let file = l.file().rsplit(['/', '\\']).next().unwrap_or("?");
            format!("{file}:{}:{}", l.line(), l.column())
        });
        owner.record(at.as_deref().unwrap_or("panic"), comparison(message));
    }
}

impl Watch {
    pub(super) fn record(&self, at: &str, comparison: Option<(String, String)>) {
        let Some(case) = &self.case else { return };
        FIRST.call_once(|| {
            // The watch must also work if the device or its test is stuck.
            // Read only our own notes. Never ask a node here.
            let case = case.lock().unwrap_or_else(|e| e.into_inner());
            let mut waits: Vec<_> = self
                .waits
                .try_lock()
                .ok()
                .iter()
                .flat_map(|w| w.values())
                .map(|wait| {
                    // Omit caller paths and dumps of rows (including file names).
                    let what = wait.rsplit_once(" (").map_or(wait.as_str(), |(s, _)| s);
                    what.split(['"', '/', '\\', '{', '['])
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_owned()
                })
                .collect();
            waits.extend(case.pending.clone());
            let (expected, actual) =
                case.difference
                    .clone()
                    .or(comparison)
                    .unwrap_or_else(|| match at {
                        "Locked" | "InVain" | "Busy" => (
                            waits.last().cloned().unwrap_or_else(|| "progress".into()),
                            at.to_owned(),
                        ),
                        _ => (format!("check at {at} succeeds"), "panic".into()),
                    });
            let text = json!({
                "tree": case.tree, "seed": case.seed, "batch": case.batch,
                "batch_seed": case.seed.wrapping_add(case.batch), "history": case.history,
                "phase": case.phase, "step": case.step, "peer": case.peer,
                "actions": case.actions, "at": at, "expected": expected, "actual": actual,
                "waited_for": waits,
            });
            let name = format!("first-{}-{}", case.seed, case.batch);
            if let Err(error) = save(&case.dir, &name, &text.to_string()) {
                writeln!(io::stderr(), "FIRST FAILURE WRITE ERROR: {error}; {text}").ok();
            }
        });
    }
}

fn save(dir: &Path, name: &str, text: &str) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::Builder::new()
        .prefix(&format!("{name}-"))
        .suffix(".json")
        .tempfile_in(dir)?;
    writeln!(file, "{text}")?;
    file.as_file().sync_all()?;
    let path = dir.join(format!("{name}.json"));
    if let Err(error) = file.persist_noclobber(&path) {
        if error.error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error.error);
        }
        error.file.keep().map_err(|e| e.error)?;
    }
    Ok(())
}
