"""Plant one fault at a time in a disposable copy of an experiment.

Run from the checkout with the same Rust and Python as check.py. Compile
the real module and its properties directly to avoid linking the app for
every fault. Use the landing runner's panic and assertion checks.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import planted

POLICY = Path("extension_points.rs")
POINTS = "points.exe" if os.name == "nt" else "points"
GUEST = Path("friends.wat")
LIST = Path("reducing-list.wat")
GUEST_TEST = Path("tests/guest.rs")
PIPE = Path("pipe.rs")
MARK = Path("tests/marks.rs")
STOP = Path("tests/stopping.rs")
PROFILE = Path("profile.rs")
DESCRIPTORS = Path("policy.rs")
SESSION = Path("tests/session.rs")
TIMEOUTS = Path("tests/timeouts.rs")
REVIEW = Path("review.rs")
DESCRIPTION = Path("description.rs")
CONSENT = Path("consent.rs")
DRAWING = Path("extensions/drawing.rs")
WIRE = Path("extensions/drawing/wire.rs")
REDUCTION = Path("extensions/drawing/reduction.rs")
CODE = Path("dynamic_code.rs")
MEMORY = Path("memory.rs")
HARDENED = Path("hardened.rs")

# Name, file, unique source fragment, replacement, expected failed assertion.
PROFILES = [
    ("missing-ace", DESCRIPTORS, "require(self == actual)",
     "require(self == actual || actual.entries.len() == 2)", "missing entry"),
    ("altered-ace", DESCRIPTORS, "require(self == actual)",
     "require(self.entries.len() == actual.entries.len())", "altered entry"),
    ("owner-write-dac", DESCRIPTORS, "Self::Thread => 0x120842",
     "Self::Thread => 0x160842", "owner can change rights"),
    ("ignore-critical", DESCRIPTORS, "entry.flags == flags",
     "entry.flags | CRITICAL == flags", "changed flag"),
    ("unsaved-name", PROFILE, "self.system.save(record)?;", "", "missing intent"),
    ("occupied-name", PROFILE, "|| self.system.lookup(name)?.is_some()", "", "adopted existing name"),
    ("create-collision", PROFILE, "self.system.register(name)?;",
     "match self.system.register(name) { Err(Failure::Collision) => (), result => result?, }",
     "adopted during creation"),
    ("stale-removal", PROFILE, "!record.removing || record.current != Some(name)",
     "!record.removing", "stale removal"),
    ("revived-removal", PROFILE, "!record.removing || record.current != Some(name)",
     "record.current != Some(name)", "revived removal"),
    ("copied-directory", PROFILE, "r.folder == folder",
     "r.folder.volume_serial == folder.volume_serial", "copied intent"),
    ("other-volume", PROFILE, "r.folder == folder", "r.folder.file_id == folder.file_id", "copied intent"),
    ("remove-foreign", PROFILE, "matches!(found, None | Some(Access::Conflict))",
     "found.is_none()", "changed foreign mapping"),
    ("keep-foreign", PROFILE, "Ok(_) => next.pending.retain", "Ok(Some(Access::Conflict)) => (), Ok(_) => next.pending.retain",
     "kept pending conflict"),
    ("unfinished-started", PROFILE, "if found == Some(Access::Unfinished) {", "if false {", "unfinished started"),
    ("unfinished-stuck", PROFILE, "if found == Some(Access::Unfinished) {",
     "if found == Some(Access::Unfinished) { return Err(Failure::Cancelled); } if false {", "unfinished stuck"),
    ("delete-unexpected", PROFILE, "if found == Some(Access::Unexpected) {",
     "if false {", "deleted unexpected tree"),
    ("forget-unexpected", PROFILE, "Ok(Some(Access::Unexpected)) => (),",
     "", "forgot unexpected tree"),
    ("queue-foreign", PROFILE, "if found == Some(Access::Conflict) {", "if false {", "kept current conflict"),
    ("ignored-damage", PROFILE, "if !self.system.verify_tree(name)?", "if false", "damaged profile admitted"),
    ("wrong-child", PROFILE, "Ok(token) if token == name", "Ok(token)", "wrong child token"),
    ("live-repair", PROFILE, "if !self.children.is_empty() {\n            return Err(Failure::Refused);\n        }\n        self.failed",
     "self.failed", "removed while in use"),
    ("forget-failure", PROFILE, "Err(Failure::Refused) => self.failed = Some(name)",
     "Err(Failure::Refused) => ()", "admitted while draining"),
    ("skip-repair", PROFILE, "match self.remove(name) {\n            Ok(None)",
     "match Err(Failure::Refused) {\n            Ok(None)", "skipped successful repair"),
    ("second-repair", PROFILE, "self.rotate(record, None, purpose)",
     "self.remove(name)?; self.rotate(record, None, purpose)", "repeated removal"),
    ("second-rotation", PROFILE, "let new = self.fresh(&mut record)?;",
     "self.fresh(&mut record)?; let new = self.fresh(&mut record)?;", "rotation count"),
    ("lost-resume-reply", PROFILE, "Err(Failure::Refused) => {\n                self.stop(ticket)?;",
     "Err(Failure::Refused) => {", "uncertain resume left a child"),
    ("resume-after-off", PROFILE, "pub fn off(&mut self) -> Result<()> {",
     "pub fn off(&mut self) -> Result<()> { if self.children.values().any(|c| c.stage == Stage::Suspended) { return Ok(()); }",
     "resumed after Off"),
    ("seventeenth-child", PROFILE, "Purpose::Worker => WORKER_LIMIT",
     "Purpose::Worker => WORKER_LIMIT + 1", "worker limit"),
    ("second-check", PROFILE, "Purpose::Check => 1", "Purpose::Check => 2", "second installation check"),
    ("rotate-at-eight", PROFILE, "record.current.is_some() && record.pending.len() == PENDING_LIMIT",
     "false", "rotation at eight"),
    ("block-at-eight", PROFILE, "let mut record = self.read()?;\n        let (name, found)",
     "let mut record = self.read()?; if record.pending.len() == PENDING_LIMIT { return Err(Failure::Refused); }\n        let (name, found)",
     "healthy profile blocked at eight"),
    ("block-on-stop", PROFILE, "used >= limit",
     "used >= limit || self.children.values().any(|c| c.stage == Stage::Stopping)",
     "blocked by stopping child"),
    ("early-release", PROFILE, "if !self.system.stop(ticket)? {",
     "if !self.system.stop(ticket)? { self.children.remove(&ticket);", "worker limit"),
    ("cancelled-ticket", PROFILE, "Err(Failure::Cancelled) => self.cancel(ticket),\n            _ =>",
     "Err(Failure::Cancelled) => Err(Failure::Cancelled),\n            _ =>", "cancelled place leaked"),
    ("cancelled-resume", PROFILE, "Err(Failure::Cancelled) => self.cancel(ticket),\n            Err(Failure::Refused)",
     "Err(Failure::Cancelled) => Err(Failure::Cancelled),\n            Err(Failure::Refused)", "cancelled child leaked"),
    ("read-error-as-missing", PROFILE, "let record = self.system.read()?;",
     "let record = self.system.read().unwrap_or(None);", "ignored read error"),
    ("reject-broken-record", PROFILE, "let record = self.system.read()?;",
     "let record = self.system.read()?; if record.as_ref().is_some_and(|r| r.pending.len() > PENDING_LIMIT) { return Err(Failure::Refused); }",
     "malformed record blocked cleanup"),
    ("trust-removal", PROFILE, "Some(_) => Err(Failure::Refused)", "Some(_) => Ok(None)", "forgot unconfirmed removal"),
    ("retry-pending", PROFILE, "Err(Failure::Refused) => (),\n            }",
     "Err(Failure::Refused) => { let _ = self.remove(name); }\n            }", "repeated removal"),
    ("repeat-cleanup", PROFILE, "self.cleaned || ", "", "second cleanup"),
    ("ignored-inventory", PROFILE, "if empty && next.current.is_some() {",
     "let _ = empty; if false {", "missing empty inventory intent"),
    ("assumed-empty", PROFILE, "if empty && next.current.is_some() {",
     "let _ = empty; if next.current.is_some() {", "lost installed copy"),
    ("forgot-uninstall", PROFILE, "if next.removing {", "if false {", "lost uninstall"),
    ("stop-before-save", PROFILE, "record.removing = true;\n        self.system.save(&record)?;\n        self.off()?;",
     "self.off()?; record.removing = true; self.system.save(&record)?;", "lost removal while stopping"),
    ("reuse-retiring", PROFILE, "|| record.removing {", "{", "reused retiring profile"),
]

SESSIONS = [
    ("read-after-revoke", SESSION, "!grant.read", "false", "revoked start"),
    ("mark-after-revoke", SESSION, "!grant.mark", "false", "revoked start"),
    ("restart-before-join", SESSION, "!matches!(self.phase, Off | Failed)", "false", "started during cleanup"),
    ("stale-activation", SESSION, "Starting && Rc::ptr_eq(run, &self.run)", "Starting", "late prewarm"),
    ("stale-death", SESSION, "if Rc::ptr_eq(run, &self.run)", "if true", "old worker death"),
    ("stale-join", SESSION, "Stopping && Rc::ptr_eq(run, &self.run)", "Stopping", "wrong join"),
    ("lost-reservation", SESSION, "self.cleanup_due && !cleaned", "false", "lost reservation"),
    ("stuck-stopping", SESSION, "Stopping && Rc::ptr_eq(run, &self.run)", "Stopping && clean && Rc::ptr_eq(run, &self.run)", "stuck stopping"),
    ("second-off", SESSION, "self.cleanup_due && !cleaned", "self.cleanup_due", "second Off required"),
    ("forget-cleanup", SESSION, "self.cleanup_due = !clean;", "", "lost cleanup reason"),
    ("miss-idle-exit", SESSION, "if j.retried {", "if true {", "lost on idle exit"),
    ("endless-retry", SESSION, "j.retried = true;", "", "retried twice"),
    ("reuse-dead-ticket", SESSION, "j.waiting = Some(Rc::new(()));", "", "reused dead question"),
    ("retry-with-spent-budget", SESSION, "j.deadline = None;", "", "lost on idle exit"),
    ("lost-stop-reason", SESSION, "self.failed = true", "self.failed = false", "stop reason"),
    ("inherit-rights", SESSION, "self.grant = None;", "", "wrong rights"),
    ("forget-session-end", SESSION, "self.ended |= matches!(event, End);", "", "session ended"),
    ("stopped-mark", SESSION, "self.rows.clear();\n            self.phase", "self.phase", "mark survived stop"),
    ("lost-result-wake", SESSION, "if j.marked {", "if false {", "lost result wake"),
    ("lost-stop-wake", SESSION, "self.revision += 1;\n    }\n\n    fn joined",
     "}\n\n    fn joined", "lost stop wake"),
    ("read-while-stopping", SESSION, "self.phase != On ||", "", "disclosure after stop"),
    ("blink-on-defocus", SESSION, "self.phase != On ||", "!looking || self.phase != On ||", "blink on defocus"),
    ("ignore-focus", SESSION, "None if !looking => continue,", "", "input behind dialog"),
    ("keep-hidden-edit", SESSION, "let mut before = std::mem::take",
     "if !looking { return; } let mut before = std::mem::take", "defocused stale mark"),
    ("include-own", SESSION, "!r.mine", "true", "question(bad)"),
    ("include-unsupported", SESSION, "r.supported", "true", "question(bad)"),
    ("include-spoiler", SESSION, '!r.text.contains("||")', "true", "question(bad)"),
    ("include-oversize", SESSION, "r.text.len() <= (256 << 10) - 5", "true", "question(bad)"),
    ("read-another-channel", SESSION, "g.channel != channel", "false", "wrong channel"),
    ("show-another-channel", SESSION, "g.channel == channel", "true", "cross-channel mark"),
    ("forget-deadline", SESSION, "now >= deadline", "now > deadline", "renewed deadline"),
    ("shared-budget", SESSION, "next.deadline = Some(now + 50)", "next.deadline = Some(50)", "expired while queued"),
    ("oldest-first", SESSION, "let next = self.rows.iter_mut().find", "let next = self.rows.iter_mut().rev().find", "newest first"),
    ("two-outstanding", SESSION, "if busy || !self.looking", "if !self.looking", "two outstanding"),
    ("dispatch-hidden", SESSION, "if busy || !self.looking", "if busy", "queued behind dialog"),
    ("early-slow-stop", TIMEOUTS, "trailing_ones() >= 3", "trailing_ones() >= 2", "not consecutive"),
    ("late-slow-stop", TIMEOUTS, "trailing_ones() >= 3", "trailing_ones() >= 4", "three slow replies"),
    ("count-old-timeouts", SESSION, "self.slow.record(late);", "if late { self.slow.record(true); }", "not consecutive"),
    ("early-window-stop", TIMEOUTS, "count_ones() >= 8", "count_ones() >= 7", "seven in the window"),
    ("late-window-stop", TIMEOUTS, "count_ones() >= 8", "count_ones() >= 9", "eight timeouts in the window"),
    ("never-expire-timeouts", TIMEOUTS, "self.0 << 1", "self.0.rotate_left(1)", "seven in the window"),
    ("lose-identity", SESSION, "Rc::ptr_eq(q, ticket)", "true", "edit back"),
    ("handle-twice", SESSION, "j.waiting = None;", "", "duplicate reply"),
    ("renew-on-reaction", SESSION, "position(|j| j.row == row)", "position(|j| false)", "lost pending question"),
    ("skip-edit", SESSION, "position(|j| j.row == row)", "position(|j| j.row.item == row.item)", "missed edit"),
    ("show-on-edit", SESSION, "j.row == displayed", "j.row.item == displayed.item", "wrong text"),
    ("show-on-neighbor", SESSION, "j.row == displayed", "j.row.text == displayed.text", "wrong item"),
    ("extra-slot", SESSION, ".take(64)", ".take(65)", "window limit"),
    ("keep-oldest", SESSION, ".rev()\n            .filter", ".filter", "oldest evicted"),
]
STOPS = [
    ("stop-unrelated", STOP, "if !self.approved.contains(&copy)", "if false", "unrelated install"),
    ("stop-everyone", STOP, "self.runs.retain(|run| run.copy != copy);",
     "self.runs.clear();", "surviving run"),
    ("keep-lane", STOP, "self.runs.retain(|run| run.copy != copy);", "", "published before exit"),
    ("keep-permission", STOP, "self.approved.retain(|&id| id != copy);", "", "surviving permissions"),
    ("old-start", STOP, "self.start = Rc::new(());", "", "expired start"),
    ("late-ready", STOP, "self.warming && Rc::ptr_eq(button, &self.start)", "self.warming", "late prewarm"),
    ("lose-boundary", STOP, "after: self.arrival", "after: 0", "arrival boundary"),
    ("replay-post", STOP, "run.after = nr;", "", "replayed arrival"),
    ("restart-clock", STOP, "round.retire(copy);", "round.deadline += 1; round.retire(copy);",
     "deadline restarted"),
    ("empty-survivor", STOP, "self.runs.retain(|run| run.copy != copy);",
     "self.runs.retain(|run| run.copy != copy); for run in &mut self.runs { run.queue.clear(); }",
     "survivor queue"),
    ("keep-vote", STOP, "self.votes.retain(|(id, _)| *id != copy);",
     "self.votes.retain(|(id, v)| *id != copy || v.is_some());", "retired vote"),
    ("count-twice", STOP, "if !self.approved.contains(&copy) {\n            return;",
     "if !self.approved.contains(&copy) { for r in &mut self.rounds { r.votes.pop(); r.settle(); } return;",
     "double completion"),
    ("strand-round", STOP, "self.settle();", "", "stranded round"),
    ("stop-in-order", STOP, "round.result.get_or_insert(false);", "", "access lost"),
    ("fifo-overflow", STOP, "run.queue.len() < 2", "run.queue.len() <= 2", "bounded queue"),
    ("miss-timeout", STOP, "if now >= round.deadline", "if now > round.deadline", "timeout survived change"),
    ("extend-deadline", STOP, "Some(true) && now < round.deadline", "Some(true) && now <= round.deadline",
     "deadline extended"),
    ("wait-forever", STOP, "&& now >= self.rounds[item].deadline", "&& false", "no reply"),
    ("clear-pause", STOP, "self.runs.retain(|run| run.copy != copy);",
     "self.runs.retain(|run| run.copy != copy); for run in &mut self.runs { run.paused = false; }",
     "timeout survived change"),
    ("forget-failures", STOP, "self.runs.retain(|run| run.copy != copy);",
     "self.runs.retain(|run| run.copy != copy); for run in &mut self.runs { run.failures = 0; }",
     "failure history"),
    ("publish-early", STOP, "!self.stopping.contains(&copy) &&", "", "published before exit"),
    ("skip-joining", STOP, "for id in self.approved.clone()",
     "self.stopping.clear(); for id in self.approved.clone()", "shutdown lost a worker"),
    ("orphan-prewarm", STOP, "self.stopping.extend(&self.approved);", "", "prewarm stop"),
    ("misroute-reply", STOP, "if run.busy != Some(item)", "let item = run.busy.unwrap_or(item); if run.busy != Some(item)",
     "stale reply"),
]
REVIEWS = [
    ("raw-poster", DESCRIPTION, "Posted by: {:?}\\nPosting device", "Posted by: {}\\nPosting device",
     "unquoted poster"),
    ("short-digest", DESCRIPTION, "hex::encode(details.pin)", "hex::encode(&details.pin[..16])",
     "incoming digest"),
    ("incoming-twice", REVIEW, 'copy(&mut text, "Installed — off", old);',
     'copy(&mut text, "Installed — off", incoming);', "Component: 8 bytes"),
    ("wrong-size", DESCRIPTION, "details.component_bytes", "details.component_bytes + 1",
     "Component: 1493 bytes"),
    ("hide-text", DESCRIPTION, "read new eligible text and mention and reply facts",
     "read mention and reply facts", "read new eligible text"),
    ("compare-name", REVIEW, "old.publisher == incoming.publisher", "old.name == incoming.name",
     "publisher comparison"),
    ("imply-grant", REVIEW, 'text.push_str("No access granted. Installation is unavailable.");',
     'text.push_str("Access granted.");', "No access granted."),
    ("wrong-reason", REVIEW, 'Damage::Invalid => "invalid package"',
     'Damage::Invalid => "unreadable"', "Damaged slot: friends"),
    ("hide-more", REVIEW, "if status.more {", "if false {", 'text.contains("first 32")'),
    ("hide-unexpected", REVIEW, "if status.unexpected {", "if false {",
     'text.contains("Unrecognized files")'),
]
CONSENTS = [
    ("late-pane", DRAWING, "self.exposure == action.exposure", "true", "stale exposure"),
    ("repeat-pane", DRAWING, "self.revision == action.revision", "true", "duplicate submit"),
    ("blurred-pane", DRAWING, "self.view.is_some_and(|v| v.focused)", "true", "blurred"),
    ("keep-hidden-pane", DRAWING, "self.view = view;", "if view.is_some() { self.view = view; }", "hidden"),
    ("long-label", WIRE, "label.len() > 1024", "false", "text bound"),
    ("wrong-target", DRAWING, "!ids.contains(&target)", "false", "bad leaf"),
    ("reject-unreadable", REDUCTION, "self.records\n            .extend(",
     "if changes.iter().any(|op| op.item.body.as_deref().is_some_and(|body| lalia_node::sync::app_reader::Body::read(body).is_none())) { return Err(Error::Invalid); } self.records.extend(",
     "unreadable target"),
    ("reject-oversized", REDUCTION, "self.records\n            .extend(",
     "if changes.iter().any(|op| op.item.body.is_none()) { return Err(Error::TooMuch); } self.records.extend(",
     "oversized target"),
    ("many-leaves", WIRE, "total + n > 256", "total + n > 264", "total"),
    ("short-reply", WIRE, "bytes.len() > 64 << 10", "bytes.len() >= 64 << 10", "edge.len() <= 65536"),
    ("drop-kind", DRAWING, "insert(key, (role, kind, target))", "insert(key, (role, 0, target))", "shown.enabled, expected.enabled"),
    ("other-example", CONSENT, "copy.pin.as_slice() == example.as_ref()",
     "copy.pin[..31] == example.as_ref()[..31]", "unreviewed bytes"),
    ("foreign-update", CONSENT, "old.publisher != incoming.publisher",
     "old.name != incoming.name", "foreign update"),
    ("hide-previous", CONSENT, 'copy(&mut text, "Installed", old);',
     'copy(&mut text, "Installed", incoming);', "old package digest"),
    ("short-chat", CONSENT, 'let mut text = format!("Chat: {}\\n", hex::encode(chat))',
     'let mut text = format!("Chat: {}\\n", hex::encode(&chat[..31]))', "exact ordered scope"),
    ("reverse-filters", CONSENT, "for details in copies {", "for details in copies.iter().rev() {",
     "exact ordered scope"),
    ("wrong-approval-label", CONSENT, 'Self::Approve => "Approve for this dialog without starting"',
     'Self::Approve => "Start comparison"', "approval action"),
    ("unchecked-replacement", CONSENT, "else if !supplied(incoming)",
     "else if installed.is_none() && !supplied(incoming)", "unreviewed replacement"),
    ("unchecked-grant", CONSENT, "[only] if supplied(only)", "[only]", "unreviewed grant"),
    ("extra-copy", CONSENT, "[only] if supplied(only)", "[only, ..] if supplied(only)", "mixed grant"),
    ("hide-revocation", CONSENT, "This extension turns off and loses",
     "This extension keeps", "turns off and loses its permissions"),
    ("start-on-install", CONSENT, 'text.push_str("Installing does not turn it on. ");',
     'text.push_str("Installing turns it on. ");', "Installing does not turn it on."),
    ("stop-others", CONSENT, 'text.push_str("Your other extensions keep running.");',
     'text.push_str("Your other extensions stop.");', "Your other extensions keep running."),
    ("hide-scope", CONSENT, "Only otherwise silent posts in channels set to Mentions.\\n",
     "All posts.\\n", "Only otherwise silent posts"),
    ("omit-boundary", CONSENT, "New arrivals only. No history. No marks displayed.",
     "No marks displayed.", "New arrivals only."),
    ("switch-counts", CONSENT, "report.skipped, report.failed", "report.failed, report.skipped",
     "comparison counts"),
    ("never-paused", CONSENT, "report.paused", "false", "comparison counts"),
    ("hide-partial-failure", CONSENT, "filter.failed,", "report.failed,", "comparison counts"),
    ("reverse-results", CONSENT, "report.providers.iter().enumerate()",
     "report.providers.iter().rev().enumerate()", "comparison counts"),
]
MARKS = [
    ("old-question", MARK, "Rc::ptr_eq(q, &id) && age < 50", "age < 50",
     "superseded reply consumed fresh work"),
    ("same-bytes", MARK, "&& *source == self.source", "&& source.1 == self.source.1",
     "unchanged_question((2, TEXT))"),
    ("same-revision", MARK, "&& *source == self.source", "&& source.0 == self.source.0",
     'unchanged_question((0, "b🎦éabcdefghijklmnop"))'),
    ("old-paint", MARK, "if *source == self.source", "if true", "painted old revision"),
    ("changed-text", MARK, "if *source == self.source", "if source.0 == self.source.0",
     "painted old text"),
    ("single-range", MARK, "(1..=16).contains", "(2..=16).contains", "valid ranges"),
    ("gap", MARK, "end <= a &&", "(end == 0 || end == a) &&", "valid ranges"),
    ("duplicate-answer", MARK, "(_, WorkerGone) => Gone,",
     "(_, WorkerGone) => Gone, (Shown(s, _), Reply(_, Ok(r))) => Shown(*s, r),",
     "second answer"),
    ("late-mark", MARK, "&& age < 50 &&", "&& age <= 50 &&", "accepted late reply"),
    ("no-expiry", MARK, "&& age >= 50 => Stale", "&& age > 50 => Stale", "host expiry left work"),
    ("old-expiry", MARK, "Rc::ptr_eq(q, &id) && age >= 50", "age >= 50", "expired superseded handle"),
    ("keep-replaced", MARK, "(_, Replace) => Replaced", "(_, Replace) => return",
     "retained invalid decoration"),
    ("split-character", MARK, "text.get(a..b).is_some()", "b <= text.len()",
     "rejected(vec![(0, 1), (2, 5)])"),
    ("empty-interval", MARK, "a < b &&", "a <= b &&", "rejected(vec![(0, 1), (1, 1)])"),
    ("extra-range", MARK, "1..=16", "1..=17", "rejected(seventeen)"),
    ("unordered", MARK, "end <= a && ", "", "rejected(vec![(0, 5), (1, 7)])"),
    ("extra-resident", MARK, "self.fifo.len() > 64", "self.fifo.len() > 65", "combined resident limit"),
    ("evict-newest", MARK, "self.fifo.pop_front()", "self.fifo.pop_back()", "oldest question survived"),
]
GRANT = "matches!(vote, Vote::Missing"
DECISION = "decide(normal, &votes)"
TRIAL = [
    ("ungranted-veto", POLICY, "Ok(1) if suppress", "Ok(1)", GRANT),
    ("ungranted-alert", POLICY, "Ok(2) if raise", "Ok(2)", GRANT),
    ("ungranted-highlight", POLICY, "Ok(3) if raise", "Ok(3)", GRANT),
    ("ignore-veto", POLICY, "if votes.contains(&Vote::Suppress)", "if false", DECISION),
    ("lost-suppressor", POLICY, "!votes.contains(&Vote::Missing { suppress: true })", "true", DECISION),
    ("full-suppressor", POLICY, "!votes.contains(&Vote::Skipped { suppress: true })", "true", DECISION),
    ("lose-class", POLICY, "return Decision::Friends;", "return Decision::Notify;", DECISION),
    ("lose-native", POLICY, "if normal {", "if false {", DECISION),
    ("early-pause", POLICY, "self.failures == 3", "self.failures == 2", "p.report.paused"),
    ("sticky-faults", POLICY, "self.failures = 0;", "", "p.report.paused"),
    ("dead-worker", POLICY, " || reply.is_err()", "", "p.report.paused"),
    ("missed-fault", POLICY, "self.report.failed += 1;", "", "p.report.failed"),
    ("skip-last-match", GUEST, "i32.lt_u", "i32.le_u", "text.contains"),
    ("prefix-only", GUEST, "(br $scan)", "(br $done)", "text.contains"),
    ("skip-set", LIST, "(if (i32.eq (local.get $kind) (i32.const 2)", "(if (i32.eq (local.get $kind) (i32.const 9)",
     "shown(0xf5)"),
    ("skip-remove", LIST, "(if (i32.eq (local.get $kind) (i32.const 3)", "(if (i32.eq (local.get $kind) (i32.const 9)",
     "13, 3, 10, 0xf6"),
    ("read-oversize", PIPE, "!sizes.contains(&n)", "n < *sizes.start()", "length check"),
    ("accept-empty", PIPE, "!sizes.contains(&n)", "n > *sizes.end()", "length check"),
]
PACKAGE = Path("package.rs")
BAD_HEADER = "open(&signed(&key, &bad, BODY)).is_err()"
BAD_REQUEST = "inspect(&signed(&key, &bad, BODY)).unwrap_err()"
PACKAGES = [
    ("comment", PACKAGE, "publisher.matches(' ').count() != 1", "false", BAD_HEADER),
    ("duplicate-kind", PACKAGE, "if !kinds.insert(number(kind)?)", "if !kinds.insert(number(kind)?) && false", BAD_REQUEST),
    ("more-rights", PACKAGE, "(!self.presence || self.people)", "true", BAD_REQUEST),
    ("unsafe-name", PACKAGE, " || b == b'-'", " || b == b'-' || b == b'/'", "header(&publisher, name, BODY)"),
    ("over-limit", PACKAGE, "header.size > u64::try_from(COMPONENT)", "header.size > u64::try_from(MAX_LEN)", "open(&signed(&key, &text, &body))"),
    ("oversized-armor", PACKAGE, "object.len().min(METADATA)", "object.len().min(MAX_LEN)", "metadata overflow"),
    ("different-body", PACKAGE, "!= header.digest", "== [0; 32]", "changed byte"),
    ("short-pin", PACKAGE, "pin: Sha256::digest(object)", "pin: Sha256::digest(component)", "package.pin"),
]
LIBRARY = Path("packages.rs")
DIALOG = Path("packages/dialog.rs")
RECOVERY = Path("packages/recovery.rs")
DAMAGE = "button {index}, action {action}, current {current}"
ACTION = "result.is_ok(), accepted"
BUTTON = "review {index}, action {action}"
INSTALLS = [
    ("inherited-lock", LIBRARY, "drop(self.lock.unlock());", "", "inherited library lock"),
    ("ignore-pin", LIBRARY, "if new.pin != pin", "if false", ACTION),
    ("stale-replacement", LIBRARY, " || old.pin != old_pin", "", ACTION),
    ("failed-check", LIBRARY, "check(new.component)?;", "drop(check(new.component));", ACTION),
    ("stale-removal", LIBRARY, "if installed.pin != pin", "if false", ACTION),
    ("startup-load", DIALOG, "pub(crate) fn new(dir: PathBuf) -> Self {",
     "pub(crate) fn new(dir: PathBuf) -> Self { drop(Library::open(&dir));",
     "opened library at startup"),
    ("expired-review", DIALOG, "Arc::ptr_eq(&p.selection, &proposal.selection)", "true", BUTTON),
    ("changed-review", DIALOG, "expected.current != proposal.current || expected.incoming != proposal.incoming",
     "false", BUTTON),
    ("failed-selection", DIALOG, "self.pending = None;\n        let selection", "let selection",
     "failed selection left a live button"),
    ("late-read", DIALOG, "Arc::ptr_eq(s, &selection)", "true", "late file read"),
    ("different-poster", DIALOG, "expected.posted_by != proposal.posted_by", "false", "changed sender"),
    ("revoked-during-read", DIALOG, "authorize()?", "authorize().unwrap_or(None)",
     "review after revocation"),
    ("expired-post", LIBRARY, "review.current()?;\n        check(new.component)?;", "check(new.component)?;",
     "checked expired post"),
    ("revoked-during-check", LIBRARY, "review.current()?;\n        if previous.is_some()", "if previous.is_some()",
     "published after revocation"),
    ("attachment-size", LIBRARY, "u64::try_from(self.bytes.len()) == Ok(size)", "true",
     "!review.matches_file(size + 1, &hash)"),
    ("attachment-digest", LIBRARY, "lalia_node::blake3_hash(&self.bytes) == *hash", "true",
     "!review.matches_file(size, &pin)"),
    ("unbounded-list", RECOVERY, ".take(LIMIT)", "", "listing with {} slots"),
    ("unbounded-lookup", LIBRARY, ".take(recovery::LIMIT)", "", "truncated lookup reported absence"),
    ("overfull-library", LIBRARY, "self.require_space()?;", "", "installed past listing limit"),
    ("wrong-slot", RECOVERY, "Ok(p) if p.name == name", "Ok(p) if true",
     "expected sorted slots with damage attributed to the filename"),
    ("changed-damage", RECOVERY, " || evidence != old.evidence", "", DAMAGE),
    ("old-discard", DIALOG, "Arc::ptr_eq(&p.selection, &removal.selection)", "true", DAMAGE),
    ("changed-discard", DIALOG, "expected.name != removal.name || expected.reason != removal.reason",
     "false", DAMAGE),
    ("lose-siblings", DIALOG, "self.changing(&expected.name);", "self.retire();", "unrelated grant lost"),
    ("preserve-old-start", DIALOG, "grant.selection = Arc::new(());", "", "old start"),
    ("position-shift", DIALOG, "(active.stop)(Some(original))", "(active.stop)(Some(index))",
     "original worker"),
    ("shuffle-rest", DIALOG, "grant.copies.remove(index);", "grant.copies.swap_remove(index);",
     "remaining order"),
    ("forget-running", DIALOG, "if !(active.stop)(Some(original))", "if { (active.stop)(Some(original)); true }",
     "original worker"),
    ("forget-prewarm", DIALOG, "self.running = None;", "", "stopped again"),
    ("stale-approval", DIALOG, "Arc::ptr_eq(&p.selection, &request.selection)", "true", "stale confirmation"),
    ("changed-chat", DIALOG, "expected.chat != request.chat || ", "", "modified chat"),
    ("changed-grant-pin", DIALOG, " || expected.copies != request.copies", "", "modified pin"),
    ("unreviewed-grant", DIALOG, "reviewed(package.component)?;", "", "unreviewed component"),
    ("changed-roster", DIALOG, "access(grant.chat)?.roster != grant.authority.roster", "false",
     "changed roster at confirmation"),
    ("lost-authority", DIALOG, "!(grant.authority.current)()", "false",
     "restored access at confirmation"),
    ("inherited-approval", DIALOG, "self.changing(&slot.name);", "",
     "identical update retained approval"),
    ("expired-stop", DIALOG, "incoming.current()?;", "", "expired post stopped comparison"),
    ("absent-slot", DIALOG, "self.changing(&slot.name);",
     "if expected.current.is_some() { self.changing(&slot.name); }", "missing slot kept its worker"),
    ("stale-enable", DIALOG, "!Arc::ptr_eq(&grant.selection, &button.selection)", "false", "stale enable"),
    ("redirected-enable", DIALOG, "grant.chat != button.chat", "false", "redirected enable"),
    ("changed-enable", DIALOG, "grant.copies != button.copies", "false", "modified enable digest"),
    ("double-enable", DIALOG, "self.running.is_some()", "false", "double enable"),
    ("changed-prewarm", DIALOG, "Review::read(&self.path)?.bytes != self.review.bytes", "false",
     "changed during prewarm"),
    ("late-launch-failure", DIALOG, "Arc::ptr_eq(&g.selection, &button.selection)", "true",
     "late failure revoked new run"),
    ("worker-after-revoke", DIALOG, "(active.stop)(None);", "drop(active);", "worker survived revocation"),
    ("unlink-before-stop", DIALOG, "let (expected, review) = self.take(proposal)?;",
     "if proposal.incoming.is_none() && self.running.is_some() { let run = self.running.take(); "
     "let result = self.take(proposal); self.running = run; let old = result?.0.current.unwrap(); "
     "self.library.remove(&old.name, old.pin)?; self.retire(); return Ok(()); }\n"
     "        let (expected, review) = self.take(proposal)?;", "slot changed before teardown"),
    ("inherited-failed-grant", DIALOG, ".inspect_err(|_| self.retire())", "", "enable retained expired grant"),
    ("erased-decision", DIALOG, "button.selection))\n        {\n            self.retire();",
     "button.selection))\n        {\n            self.revoke();", "failure erased newer decision"),
]

# These three need the system that they lock, so they run there and nowhere else.
REFUSE = " fn refuse(code: u8) -> ! { std::process::exit(code.into()) }"
CODES = [
    ("no-policy", CODE, "!prohibit() || ", "", "policy not in force"),
    ("thread-opt-out", CODE, "{ Flags: 1 }", "{ Flags: 3 }", "policy not in force"),
    ("pass-on-success", CODE, "failed\n        &&", "!failed\n        ||", "probe passed without the policy"),
]
CEILINGS = [
    ("no-ceiling", MEMORY, "unsafe { libc::setrlimit(libc::RLIMIT_AS, &bound) } == 0", "true", "ceiling not in force"),
    ("pass-on-success", MEMORY, "    }\n    false\n}", "    }\n    true\n}", "probe passed without the ceiling"),
    ("shared-code", MEMORY, "refuse(92)", "refuse(1)", "a failed ceiling needs its own code"),
]
SIGNATURES = [
    ("ordinary-memory", HARDENED, " | libc::MAP_JIT", "", "hardened runtime not in force"),
    ("pass-on-success", HARDENED, "    }\n    false\n}", "    }\n    true\n}", "probe passed without the signature"),
    ("unsigned-worker", HARDENED, '&["--options", "runtime"]', "&[]", "hardened runtime not in force"),
]


def artifacts(*args):
    output = subprocess.check_output([
        "cargo", "test", "--locked", "--offline", *args,
        "--no-run", "--message-format=json-render-diagnostics",
    ], cwd=ROOT)
    rows = [row for row in map(json.loads, output.splitlines())
            if row["reason"] == "compiler-artifact"]
    libraries = {row["target"]["name"]: Path(file) for row in rows
                 for file in row["filenames"] if file.endswith(".rlib")}
    return rows, libraries


def run(directory, module, file):
    env = dict(os.environ, HEGEL_DATABASE="disabled", HEGEL_SEED="145", RUST_BACKTRACE="0")
    selected = module + {
        GUEST: "::tests::guest::phrase_matches_utf8_substrings",
        LIST: "::tests::guest::list_folds_by_target",
    }.get(file, "::")
    result = subprocess.run([directory / POINTS, selected], cwd=directory, env=env, text=True,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    output = result.stdout.replace("\\", "/") if os.name == "nt" else result.stdout
    return planted.judged(directory, result.returncode, output)


def dynamic_code():
    rows, libraries = artifacts("--manifest-path", HERE / "Cargo.toml", "--bin", "lalia-highlight-worker")
    # Two versions of this crate are linked. Take the one of the worker.
    libraries["windows_sys"], = (
        Path(file) for row in rows if row["target"]["name"] == "windows_sys"
        and "Win32_System_SystemServices" in row["features"]
        for file in row["filenames"] if file.endswith(".rlib"))
    body = "mod dynamic_code; fn stop(code: i32) -> ! { std::process::exit(code) }" + REFUSE
    controls = {CODE: ("control", body, {CODE: (HERE / "src" / CODE).read_text()})}
    exercise(CODES, controls, libraries, ["windows_sys"])


def mac():
    _, libraries = artifacts("--manifest-path", HERE / "Cargo.toml", "--bin", "lalia-highlight-worker")
    controls = {file: (file.stem + "_control", f"mod {file.stem};" + REFUSE, {file: (HERE / "src" / file).read_text()})
                for file in (MEMORY, HARDENED)}
    exercise(CEILINGS + SIGNATURES, controls, libraries, ["libc"])


def marks():
    _, libraries = artifacts("--manifest-path", HERE / "Cargo.toml", "--test", "marks")
    files = {MARK: (HERE / MARK).read_text()}
    controls = {MARK: ("control", "mod tests { mod marks; }", files)}
    exercise(MARKS, controls, libraries, ["hegel"])


def session():
    _, libraries = artifacts("--manifest-path", HERE / "Cargo.toml", "--test", "session")
    source = ROOT / "backend/api/src/api/packages/dialog/runner/timeouts.rs"
    files = {SESSION: (HERE / SESSION).read_text().replace(
        "../../../" + str(source.relative_to(ROOT)), TIMEOUTS.name), TIMEOUTS: source.read_text()}
    controls = {SESSION: ("control", "mod tests { mod session; }", files)}
    exercise(SESSIONS, controls, libraries, ["hegel"])


def stopping():
    _, libraries = artifacts("--manifest-path", HERE / "Cargo.toml", "--test", "stopping")
    files = {STOP: (HERE / STOP).read_text()}
    controls = {STOP: ("control", "mod tests { mod stopping; }", files)}
    exercise(STOPS, controls, libraries, ["hegel"])


def profiles():
    _, libraries = artifacts("--manifest-path", HERE / "Cargo.toml", "--test", "profile")
    test = Path("tests/profile.rs")
    files = {PROFILE: (HERE / "desktop/src" / PROFILE).read_text(),
             test: (HERE / test).read_text().replace("lalia_highlight_desktop::profile", "super::super::profile")}
    controls = {PROFILE: ("control", "mod profile; mod tests { mod profile; }", files)}
    controls[DESCRIPTORS] = ("descriptors", "mod policy;", {
        DESCRIPTORS: (HERE / "desktop/src" / DESCRIPTORS).read_text()})
    exercise(PROFILES, controls, libraries, ["hegel"])


def reviews():
    _, libraries = artifacts("-p", "lalia-api", "--features", "desktop-extensions", "--test", "alerts")
    files = {f: (HERE / f).read_text() for f in (DESCRIPTION, REVIEW)}
    controls = {REVIEW: ("control", "mod description; mod review;", files)}
    exercise(REVIEWS, controls, libraries, ["hegel", "hex", "lalia_api"])


def consents():
    _, libraries = artifacts("-p", "lalia-api", "--features", "highlight-trial", "--test", "alerts")
    files = {f: (HERE / f).read_text() for f in (DESCRIPTION, CONSENT)}
    header = json.dumps(str(ROOT / "backend/release/vectors/friends.txt"), ensure_ascii=False)
    guest = json.dumps(str(HERE / GUEST), ensure_ascii=False)
    body = ('mod description; mod consent; mod attachments {'
            f'pub(super) const HEADER: &str = include_str!({header});'
            f'pub(super) const FRIENDS: &str = include_str!({guest});' + '}')
    src = ROOT / "backend/api/src/api"
    drawing = {p: (src / p).read_text() for p in (DRAWING, REDUCTION, WIRE, Path("extension_window.rs"))}
    controls = {
        CONSENT: ("control", body, files),
        # libtest matches substrings. Every fault also has a drawing:: module.
        DRAWING: ("original_pane", "use lalia_api::api::FileDto; mod extension_window; mod extensions { mod drawing; }", drawing),
    }
    exercise(CONSENTS, controls, libraries, ["hegel", "hex", "lalia_api", "lalia_node", "lalia_release", "ring", "minicbor", "tokio"])


def trial():
    rows, libraries = artifacts("--manifest-path", HERE / "Cargo.toml")
    worker, = (row["executable"] for row in rows
               if row["target"]["name"] == "lalia-highlight-worker" and not row["profile"]["test"])
    sources = {POLICY: (ROOT / "backend/api/src/api" / POLICY).read_text()}
    guest = {f: (HERE / f).read_text() for f in (GUEST, GUEST_TEST, LIST)}
    controls = {
        POLICY: ("control", "mod extension_points;", sources),
        GUEST: ("example", "mod tests { mod guest; }", guest),
        PIPE: ("framing", "mod pipe;", {PIPE: (HERE / PIPE).read_text()}),
    }
    exercise(TRIAL, controls, libraries, ["hegel", "lalia_highlight_desktop"], worker)


def packages():
    _, libraries = artifacts("-p", "lalia-release", "--lib")
    src = ROOT / "backend/release/src"
    files = {f: (src / f).read_text() for f in (PACKAGE, Path("package_tests.rs"))}
    controls = {PACKAGE: ("packages", "mod package; mod package_tests;", files)}
    exercise(PACKAGES, controls, libraries, ["hegel", "sha2", "hex", "data_encoding", "ed25519_dalek"])


def installs():
    _, libraries = artifacts("-p", "lalia-api", "--features", "highlight-trial", "--lib")
    src = ROOT / "backend/api/src/api"
    files = {f: (src / f).read_text() for f in (
        LIBRARY, DIALOG, RECOVERY, Path("packages/tests.rs"), Path("packages/recovery/tests.rs"),
        Path("packages/dialog/approval_tests.rs"))}
    controls = {LIBRARY: ("installs", "mod packages;", files)}
    exercise(INSTALLS, controls, libraries, ["hegel", "lalia_node", "lalia_highlight_desktop",
                                            "lalia_release", "tempfile"])


def exercise(faults, controls, libraries, deps, worker=None):
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp).resolve()
        if LIBRARY in controls:
            # Preserve the relative paths of the include_bytes! fixtures.
            for path in ("experiments/highlights/friends.wat", "backend/release/vectors/extension.txt",
                         "backend/release/vectors/friends.txt"):
                (directory / path).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(ROOT / path, directory / path)
            directory /= "backend/api/src"
            directory.mkdir(parents=True)
        # One link, isolated modules and a separate process per fault.
        modules = []
        if PACKAGE in controls:
            release = ROOT / "backend/release"
            shutil.copytree(release / "vectors", directory / "vectors")
            for part in ("keys", "manifest", "signature", "signature_tests"):
                path = json.dumps(str(release / "src" / f"{part}.rs"), ensure_ascii=False)
                modules.append(f'#[path = {path}] mod {part};\n')
            modules.append("use keys::{BadKeys, Keys};\n")

        def add(module, body, files):
            modules.append(f"mod {module} {{ {body} }}\n")
            for file, text in files.items():
                (directory / module / file.parent).mkdir(parents=True, exist_ok=True)
                (directory / module / file).write_text(text)

        for control in controls.values():
            add(*control)
        for i, (name, file, old, new, _) in enumerate(faults):
            _, body, files = next(control for control in controls.values() if file in control[2])
            source = files[file]
            if source.count(old) != 1:
                sys.exit(f"{name}: expected exactly one edit site in {file}")
            add(f"fault{i}", body, files | {file: source.replace(old, new)})
        (directory / "lib.rs").write_text("".join(modules))
        env = os.environ.copy()
        if worker:
            env["CARGO_BIN_EXE_lalia-highlight-worker"] = worker
        externs = [arg for dep in deps for arg in ("--extern", f"{dep}={libraries[dep]}")]
        cfg = ["--cfg", 'feature="highlight-trial"'] if LIBRARY in controls else []
        subprocess.run(["rustc", "--test", "--edition=2024", "-Aunused_variables", "-Adead_code", *cfg,
                        "-L", libraries["hegel"].parent, *externs,
                        "-o", POINTS, "lib.rs"], cwd=directory, env=env, check=True)
        def clean():
            for file, (module, _, _) in controls.items():
                control = run(directory, module, None)
                if control.state != "green":
                    sys.exit(control.output)
                print(f"CONTROL green, {planted.tests(control.output)} tests", flush=True)

        clean()
        failed = []
        for i, (name, file, _, _, assertion) in enumerate(faults):
            result = run(directory, f"fault{i}", file)
            hit = next((p for p in result.panics if planted.fits("code: " + assertion, p)), None)
            if result.state != "red" or not hit:
                print(f"NOT SHOWN {name}: {result.state}\n{result.output}", flush=True)
                failed.append(name)
            else:
                print(f"SHOWN {name}: {planted.place(hit)}", flush=True)
        clean()
        if failed:
            sys.exit("Not shown: " + ", ".join(failed))
        print(f"All {len(faults)} faults shown")


if __name__ == "__main__":
    if sys.platform == "win32":
        sys.exit(dynamic_code())
    if sys.platform == "darwin":
        sys.exit(mac())
    marks()
    session()
    stopping()
    profiles()
    reviews()
    consents()
    trial()
    packages()
    installs()
