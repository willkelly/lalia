//! Exercise the desktop owner against an in-memory disk and fake Windows.
use hegel::{TestCase, generators as gs};
use lalia_highlight_desktop::profile::{
    Access, Failure, Folder, Name, Owner, Record, Result, System, Ticket,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Default)]
enum Fault {
    #[default]
    None,
    Before,
    After,
    CancelBefore,
    CancelAfter,
    Reject,
    LostReply,
}

#[derive(Clone, Default)]
struct Calls {
    count: usize,
    at: usize,
    fault: Fault,
    removals: Vec<Name>,
}

#[derive(Clone)]
struct Job {
    name: Name,
    token: Name,
    running: bool,
    check: bool,
}

#[derive(Clone, Default)]
struct Fake {
    folder: Folder,
    disk: Option<Record>,
    candidate: Name,
    // The oracle remembers ownership independently of the saved record.
    owners: BTreeMap<Name, Folder>,
    windows: BTreeMap<Name, Access>,
    jobs: BTreeMap<Ticket, Job>,
    checking: bool,
    delayed: BTreeSet<Ticket>,
    watching: BTreeSet<Ticket>,
    latest: Ticket,
    damaged: Option<Name>,
    wrong_token: bool,
    collision: bool,
    // Report successful removal but leave these registrations in place.
    retained: BTreeSet<Name>,
    calls: Calls,
}

impl Fake {
    fn call<T>(&mut self, effect: impl FnOnce(&mut Self) -> T) -> Result<T> {
        self.calls.count += 1;
        // At most one read, nine three-call removals and two saves.
        // Even stopping sixteen workers and the check costs less.
        assert!(self.calls.count <= 30, "unbounded profile work");
        let fault = if self.calls.at == self.calls.count {
            self.calls.fault
        } else {
            Fault::None
        };
        match fault {
            Fault::Before => Err(Failure::Interrupted),
            Fault::CancelBefore => Err(Failure::Cancelled),
            Fault::Reject => Err(Failure::Refused),
            Fault::None => Ok(effect(self)),
            Fault::After => {
                effect(self);
                Err(Failure::Interrupted)
            }
            Fault::CancelAfter => {
                effect(self);
                Err(Failure::Cancelled)
            }
            Fault::LostReply => {
                effect(self);
                Err(Failure::Refused)
            }
        }
    }

    fn record(&self) -> &Record {
        self.disk.as_ref().expect("missing intent")
    }

    fn own(&self, name: Name) {
        let record = self.record();
        assert_eq!(record.folder, self.folder, "copied intent");
        assert!(
            record.current == Some(name) || record.pending.contains(&name),
            "missing intent"
        );
        assert_eq!(self.owners.get(&name), Some(&self.folder), "foreign name");
        assert_ne!(
            self.windows.get(&name),
            Some(&Access::Conflict),
            "changed foreign mapping"
        );
    }

    fn check(&self, admitted: Option<Ticket>) {
        let checks = self.jobs.values().filter(|job| job.check).count();
        assert!(checks <= 1, "second installation check");
        assert!(self.jobs.len() - checks <= 16, "worker limit");
        for (&ticket, job) in &self.jobs {
            self.own(job.name);
            // A refused child can remain suspended if its stop failed.
            // It may never be admitted or resumed.
            if job.running || Some(ticket) == admitted {
                assert_eq!(job.name, job.token, "wrong child token");
            }
            assert_eq!(self.record().current, Some(job.name));
            assert_eq!(
                self.windows.get(&job.name),
                Some(&Access::Narrowed),
                "unrestricted profile"
            );
            assert_ne!(self.damaged, Some(job.name), "damaged profile admitted");
        }
    }
}

impl System for Fake {
    fn folder(&self) -> Folder {
        self.folder
    }

    fn read(&mut self) -> Result<Option<Record>> {
        self.call(|s| s.disk.clone())
    }

    fn save(&mut self, record: &Record) -> Result<()> {
        assert_eq!(record.folder, self.folder);
        assert!(record.pending.len() <= 8, "rotation at eight");
        self.call(|s| s.disk = Some(record.clone()))
    }

    fn random_name(&mut self) -> Result<Name> {
        self.call(|s| {
            s.candidate += 1;
            s.candidate
        })
    }

    fn lookup(&mut self, name: Name) -> Result<Option<Access>> {
        self.call(|s| s.windows.get(&name).copied())
    }

    fn register(&mut self, name: Name) -> Result<()> {
        assert!(self.jobs.is_empty(), "registered while in use");
        assert!(
            !self.retained.contains(&name) || !self.windows.contains_key(&name),
            "forgot unconfirmed removal"
        );
        assert!(!self.windows.contains_key(&name), "adopted existing name");
        self.owners.entry(name).or_insert(self.folder);
        self.own(name);
        self.call(|s| {
            s.windows.insert(name, Access::Registered);
        })?;
        if std::mem::take(&mut self.collision) {
            return Err(Failure::Collision);
        }
        Ok(())
    }

    fn narrow(&mut self, name: Name) -> Result<()> {
        self.own(name);
        assert!(self.jobs.is_empty());
        assert_ne!(
            self.windows.get(&name),
            Some(&Access::Unfinished),
            "unfinished started"
        );
        assert_eq!(self.windows.get(&name), Some(&Access::Registered));
        self.call(|s| {
            s.windows.insert(name, Access::Narrowed);
        })
    }

    fn verify_tree(&mut self, name: Name) -> Result<bool> {
        self.own(name);
        self.call(|s| s.windows.get(&name) == Some(&Access::Narrowed) && s.damaged != Some(name))
    }

    fn remove(&mut self, name: Name) -> Result<()> {
        self.own(name);
        assert_ne!(
            self.windows.get(&name),
            Some(&Access::Unexpected),
            "deleted unexpected tree"
        );
        assert!(self.jobs.is_empty(), "removed while in use");
        assert!(!self.calls.removals.contains(&name), "repeated removal");
        self.calls.removals.push(name);
        self.call(|s| {
            if !s.retained.contains(&name) {
                s.windows.remove(&name);
            }
        })
    }

    fn verify_child(&mut self, name: Name, ticket: Ticket) -> Result<Name> {
        self.own(name);
        self.call(|s| {
            let token = if s.wrong_token { 0 } else { name };
            let job = Job {
                name,
                token,
                running: false,
                check: s.checking,
            };
            assert!(s.jobs.insert(ticket, job).is_none());
            s.latest = ticket;
            token
        })
    }

    fn resume(&mut self, ticket: Ticket) -> Result<()> {
        self.check(Some(ticket));
        self.call(|s| {
            let job = s.jobs.get_mut(&ticket).unwrap();
            assert!(!job.running, "double resume");
            job.running = true;
        })
    }

    fn stop(&mut self, ticket: Ticket) -> Result<bool> {
        self.watching.insert(ticket);
        self.call(|s| {
            if s.delayed.contains(&ticket) {
                return false;
            }
            s.jobs.remove(&ticket);
            true
        })
        .inspect(|confirmed| {
            if *confirmed {
                self.watching.remove(&ticket);
            }
        })
    }
}

#[derive(Clone, Copy)]
enum Action {
    Start,
    Check,
    Resume(Ticket),
    Exit(Ticket),
    Off,
    Remove,
    Restart,
    Copy,
    OtherVolume,
    Lose,
    Damage,
}

type Host = Owner<Fake>;

fn crash(host: &mut Host) {
    // Job close on process death. No suspended or running child survives.
    let mut fake = std::mem::take(host.system_mut());
    fake.jobs.clear();
    fake.watching.clear();
    fake.delayed.clear();
    *host = Owner::new(fake);
}

fn apply(host: &mut Host, action: Action, calls: Calls) -> Result<()> {
    host.system_mut().calls = calls;
    host.system_mut().checking = matches!(action, Action::Check);
    let result = match action {
        Action::Start => host
            .start()
            .map(|ticket| assert_eq!(ticket, host.system().latest)),
        Action::Check => host
            .start_check()
            .map(|ticket| assert_eq!(ticket, host.system().latest)),
        Action::Resume(ticket) => host.resume(ticket),
        Action::Exit(ticket) => host.stop(ticket),
        Action::Off => host.off(),
        Action::Remove => host.remove_last(),
        Action::Restart => {
            crash(host);
            host.cleanup()
        }
        Action::Copy | Action::OtherVolume | Action::Lose => {
            crash(host);
            let fake = host.system_mut();
            match action {
                Action::Copy => fake.folder.file_id[0] += 1,
                Action::OtherVolume => fake.folder.volume_serial += 1,
                _ => fake.disk = None,
            }
            Ok(())
        }
        Action::Damage => {
            let fake = host.system_mut();
            if fake.jobs.is_empty() {
                fake.damaged = fake.disk.as_ref().and_then(|r| r.current);
            }
            Ok(())
        }
    };
    if result == Err(Failure::Interrupted) {
        assert_eq!(
            host.system().calls.count,
            host.system().calls.at,
            "continued after crash"
        );
        crash(host);
    }
    let admitted = (matches!(action, Action::Start | Action::Check) && result.is_ok())
        .then_some(host.system().latest);
    host.system().check(admitted);
    result
}

fn run(host: &mut Host, action: Action) -> Result<()> {
    apply(host, action, Calls::default())
}

fn recover(mut host: Host) {
    // Even permanent tree damage must allow recovery under a fresh name.
    let fake = host.system_mut();
    fake.wrong_token = false;
    fake.retained.clear();
    let before = fake.windows.clone();
    let owned = fake.disk.clone().filter(|r| r.folder == fake.folder);
    run(&mut host, Action::Restart).unwrap();
    if let Some(record) = &host.system().disk
        && record.folder == host.system().folder
    {
        assert!(record.pending.is_empty(), "kept pending conflict");
        assert!(!record.removing, "lost uninstall");
    }
    run(&mut host, Action::Start).unwrap();
    let ticket = host.system().latest;
    run(&mut host, Action::Resume(ticket)).unwrap();
    assert!(host.system().jobs[&ticket].running);
    run(&mut host, Action::Remove).unwrap();
    run(&mut host, Action::Restart).unwrap();
    let fake = host.system();
    assert!(fake.jobs.is_empty());
    assert!(fake.record().current.is_none() && fake.record().pending.is_empty());
    let mut expected = before;
    if let Some(record) = owned {
        for name in record.current.into_iter().chain(record.pending) {
            if expected.get(&name) != Some(&Access::Conflict) {
                expected.remove(&name);
            }
        }
    }
    assert_eq!(fake.windows, expected, "lost or foreign registration");
}

// No restart, cleanup pass or replacement owner. Complete outstanding
// stop notifications, then prove all sixteen places can be used again.
fn continue_after_cancel(mut host: Host, action: Action) {
    let fake = host.system_mut();
    fake.wrong_token = false;
    fake.retained.clear();
    fake.delayed.clear();
    // Isolate cancellation from persistent damage with a full pending list.
    // The separate crash recovery property keeps the damage in place.
    fake.damaged = None;
    for ticket in std::mem::take(&mut fake.watching) {
        run(&mut host, Action::Exit(ticket)).unwrap();
    }
    if matches!(action, Action::Start | Action::Check | Action::Resume(_)) {
        assert!(host.system().jobs.is_empty(), "cancelled child leaked");
    } else {
        run(&mut host, Action::Off).unwrap();
    }
    if let Some(record) = &host.system().disk
        && record.removing
    {
        run(&mut host, Action::Remove).unwrap();
    }
    for _ in 0..16 {
        assert_eq!(
            run(&mut host, Action::Start),
            Ok(()),
            "cancelled place leaked"
        );
        let ticket = host.system().latest;
        run(&mut host, Action::Resume(ticket)).unwrap();
    }
    assert_eq!(host.system().jobs.len(), 16);
    run(&mut host, Action::Check).expect("cancelled check leaked");
    run(&mut host, Action::Off).unwrap();
}

// Replay each directed prefix with a crash or cancellation on either side
// of every outside call, rejection, and a committed effect with lost reply.
fn boundaries(host: &mut Host, action: Action, expected: Result<()>) {
    let before = host.clone();
    assert_eq!(run(host, action), expected);
    for at in 1..=host.system().calls.count {
        for fault in [
            Fault::Before,
            Fault::After,
            Fault::CancelBefore,
            Fault::CancelAfter,
            Fault::Reject,
            Fault::LostReply,
        ] {
            let mut test = before.clone();
            let result = apply(
                &mut test,
                action,
                Calls {
                    at,
                    fault,
                    ..Calls::default()
                },
            );
            assert!(test.system().calls.count >= at);
            if matches!(fault, Fault::CancelBefore | Fault::CancelAfter) {
                assert_eq!(result, Err(Failure::Cancelled), "ignored cancellation");
                continue_after_cancel(test, action);
                continue;
            }
            if matches!(fault, Fault::Before | Fault::After) {
                assert_eq!(result, Err(Failure::Interrupted));
                assert!(test.system().jobs.is_empty());
            }
            if matches!(action, Action::Resume(_)) {
                assert!(
                    test.system().jobs.is_empty(),
                    "uncertain resume left a child"
                );
            }
            recover(test);
        }
    }
}

#[test]
fn crash_boundaries_and_lost_replies() {
    use Action::*;
    let mut host = Owner::new(Fake::default());
    for action in [
        Start,
        Resume(1),
        Off,
        Damage,
        Start,
        Copy,
        Start,
        OtherVolume,
        Start,
        Lose,
        Start,
        Off,
        Damage,
        Start,
        Restart,
        Start,
        Remove,
    ] {
        boundaries(&mut host, action, Ok(()));
    }
    let foreign = host.system().candidate + 1;
    host.system_mut()
        .windows
        .insert(foreign, Access::Registered);
    assert_eq!(
        run(&mut host, Start),
        Err(Failure::Refused),
        "adopted existing name"
    );
    assert!(host.system().record().current.is_none());
    assert_eq!(
        host.system().windows.get(&foreign),
        Some(&Access::Registered)
    );
}

#[test]
fn interrupted_creation_and_collision_recover_only_on_a_new_start() {
    use Action::*;
    for (fault, collision, registered) in [
        (Fault::Before, false, false),
        (Fault::After, false, true),
        (Fault::None, true, true),
    ] {
        let mut host = Owner::new(Fake {
            collision,
            ..Fake::default()
        });
        // Read, generate, check absence, save intent, then create.
        let result = apply(
            &mut host,
            Start,
            Calls {
                at: 5,
                fault,
                ..Calls::default()
            },
        );
        assert_eq!(
            result,
            Err(if collision {
                Failure::Collision
            } else {
                Failure::Interrupted
            }),
            "adopted during creation"
        );
        assert_eq!(host.system().record().current, Some(1));
        assert_eq!(host.system().windows.contains_key(&1), registered);
        assert!(host.system().calls.removals.is_empty());
        assert!(host.system().jobs.is_empty());
        run(&mut host, Restart).unwrap();
        run(&mut host, Start).unwrap();
        assert_eq!(host.system().record().current, Some(1));
        assert_eq!(host.system().windows.get(&1), Some(&Access::Narrowed));
        run(&mut host, Remove).unwrap();
        assert!(host.system().windows.is_empty());
        assert_eq!(host.system().record(), &Record::default());
    }
}

#[test]
fn failed_verification_drains_before_repair() {
    use Action::*;
    let mut host = Owner::new(Fake::default());
    run(&mut host, Start).unwrap();
    run(&mut host, Start).unwrap();
    run(&mut host, Resume(1)).unwrap();
    host.system_mut().wrong_token = true;
    assert_eq!(run(&mut host, Start), Err(Failure::Refused));
    host.system_mut().wrong_token = false;
    run(&mut host, Exit(1)).unwrap();
    assert_eq!(
        run(&mut host, Start),
        Err(Failure::Refused),
        "admitted while draining"
    );
    run(&mut host, Exit(2)).unwrap();
    boundaries(&mut host, Start, Ok(()));
    assert_eq!(
        host.system().record().current,
        Some(1),
        "skipped successful repair"
    );
    assert_eq!(host.system().calls.removals, [1], "repair count");
    let ticket = host.system().latest;
    assert!(host.system().jobs.contains_key(&ticket));
    let mut uncertain = host.clone();
    run(&mut host, Off).unwrap();
    assert_eq!(
        run(&mut host, Resume(ticket)),
        Err(Failure::Refused),
        "resumed after Off"
    );
    assert_eq!(
        apply(
            &mut uncertain,
            Off,
            Calls {
                at: 1,
                fault: Fault::Reject,
                ..Calls::default()
            }
        ),
        Err(Failure::Refused)
    );
    assert_eq!(
        run(&mut uncertain, Resume(ticket)),
        Err(Failure::Refused),
        "resumed during stop"
    );
    assert_eq!(
        run(&mut uncertain, Start),
        Ok(()),
        "blocked by stopping child"
    );
    host.system_mut().wrong_token = true;
    boundaries(&mut host, Start, Err(Failure::Refused));
    assert_eq!(host.system().candidate, 2, "rotation count");
    assert_eq!(host.system().calls.removals, [1], "repair count");
    recover(host);
}

fn rotate(host: &mut Host) {
    run(host, Action::Off).unwrap();
    let name = host.system().record().current.unwrap();
    host.system_mut().damaged = Some(name);
    host.system_mut().retained.insert(name);
    run(host, Action::Start).unwrap();
}

#[test]
fn pending_removals_and_interrupted_uninstall() {
    use Action::*;
    let mut host = Owner::new(Fake::default());
    run(&mut host, Start).unwrap();
    for _ in 0..8 {
        rotate(&mut host);
    }
    assert_eq!(host.system().record().current, Some(9));
    for _ in 1..16 {
        assert_eq!(
            run(&mut host, Start),
            Ok(()),
            "healthy profile blocked at eight"
        );
    }
    let tickets: Vec<_> = host.system().jobs.keys().copied().collect();
    assert_eq!(tickets.len(), 16);
    for ticket in tickets {
        run(&mut host, Resume(ticket)).unwrap();
    }
    run(&mut host, Off).unwrap();
    host.system_mut().damaged = Some(9);
    host.system_mut().retained.insert(9);
    let full = host.system().record().clone();
    assert_eq!(full.pending, (1..=8).collect::<Vec<_>>());
    assert_eq!(
        run(&mut host, Start),
        Err(Failure::Refused),
        "rotation at eight"
    );
    assert_eq!(host.system().candidate, 9, "rotation at eight");
    assert_eq!(host.system().calls.removals, [9], "repair skipped at eight");
    boundaries(&mut host, Restart, Ok(()));
    assert_eq!(host.system().record(), &full, "forgot unconfirmed removal");
    assert_eq!(
        host.system().calls.removals,
        full.pending,
        "pending retried"
    );
    host.system_mut().calls = Calls::default();
    assert_eq!(host.cleanup(), Err(Failure::Refused), "second cleanup");
    assert_eq!(
        run(&mut host, Start),
        Err(Failure::Refused),
        "rotation at eight"
    );
    host.system_mut().retained.remove(&6);
    boundaries(&mut host, Restart, Ok(()));
    assert_eq!(host.system().record().pending, [1, 2, 3, 4, 5, 7, 8]);
    boundaries(&mut host, Start, Ok(()));
    assert_eq!(host.system().record().pending, [1, 2, 3, 4, 5, 7, 8, 9]);
    host.system_mut().retained.clear();
    let mut uninstall = host.clone();
    uninstall.system_mut().retained.insert(10);
    assert_eq!(run(&mut uninstall, Remove), Err(Failure::Refused));
    uninstall.system_mut().retained.clear();
    boundaries(&mut uninstall, Restart, Ok(()));
    assert!(uninstall.system().windows.is_empty());
    boundaries(&mut host, Restart, Ok(()));
    let last = host.system().record().current.unwrap();
    host.system_mut().retained.insert(last);
    boundaries(&mut host, Remove, Err(Failure::Refused));
    assert!(host.system().record().removing, "removal not durable");
    let mut next = host.clone();
    run(&mut next, Start).unwrap();
    assert_ne!(
        next.system().record().current,
        Some(last),
        "reused retiring profile"
    );
    host.system_mut().retained.clear();
    boundaries(&mut host, Restart, Ok(()));
    assert!(!host.system().windows.contains_key(&last), "lost uninstall");
    assert!(host.system().record().current.is_none());
}

#[test]
fn cancelled_verification_arranges_its_own_exit_watch() {
    use Action::*;
    let mut host = Owner::new(Fake::default());
    run(&mut host, Start).unwrap();
    // Cancel just after verification. The caller never gets a ticket;
    // the watcher must nevertheless know which place to release.
    let mut cancelled = Owner::new(Fake::default());
    cancelled.system_mut().delayed.insert(1);
    let calls = Calls {
        at: host.system().calls.count,
        fault: Fault::CancelAfter,
        ..Calls::default()
    };
    assert_eq!(apply(&mut cancelled, Start, calls), Err(Failure::Cancelled));
    assert_eq!(
        cancelled.system().watching,
        BTreeSet::from([1]),
        "missing exit watcher"
    );
    continue_after_cancel(cancelled, Start);
}

#[test]
fn installation_check_holds_its_own_place_until_exit() {
    use Action::*;
    for first in [true, false] {
        let mut host = Owner::new(Fake::default());
        if first {
            boundaries(&mut host, Check, Ok(()));
        }
        for _ in 0..16 {
            run(&mut host, Start).unwrap();
        }
        if !first {
            run(&mut host, Check).unwrap();
        }
        let check = if first { 1 } else { 17 };
        assert_eq!(host.system().jobs.len(), 17);
        assert_eq!(host.system().windows.len(), 1);
        assert_eq!(
            run(&mut host, Check),
            Err(Failure::Refused),
            "second installation check"
        );
        assert_eq!(run(&mut host, Start), Err(Failure::Refused), "worker limit");
        for ticket in 1..=17 {
            run(&mut host, Resume(ticket)).unwrap();
        }
        host.system_mut().delayed.insert(check);
        assert_eq!(run(&mut host, Off), Err(Failure::Refused));
        assert_eq!(
            run(&mut host, Check),
            Err(Failure::Refused),
            "second installation check"
        );
        run(&mut host, Start).expect("blocked by stopping child");
        let worker = host.system().latest;
        run(&mut host, Exit(worker)).unwrap();
        // A failed verification cannot repair while only the check remains.
        host.system_mut().wrong_token = true;
        assert_eq!(run(&mut host, Start), Err(Failure::Refused));
        host.system_mut().wrong_token = false;
        assert!(host.system().calls.removals.is_empty());
        assert_eq!(run(&mut host, Remove), Err(Failure::Refused));
        assert!(host.system().record().removing);
        assert!(host.system().calls.removals.is_empty());
        host.system_mut().delayed.clear();
        run(&mut host, Exit(check)).unwrap();
        run(&mut host, Remove).unwrap();
        assert!(host.system().windows.is_empty());
        run(&mut host, Check).unwrap();
        run(&mut host, Exit(check)).unwrap();
        assert_eq!(
            run(&mut host, Check),
            Err(Failure::Refused),
            "second installation check"
        );
        run(&mut host, Remove).unwrap();
    }
}

#[test]
fn interrupted_registration_and_acl_propagation_are_recreated() {
    use Action::*;
    let mut host = Owner::new(Fake::default());
    run(&mut host, Start).unwrap();
    crash(&mut host);
    assert_eq!(Access::observed(true, &[false; 5]), Access::Registered);
    assert_eq!(Access::observed(true, &[true; 5]), Access::Narrowed);
    for observation in [
        Access::observed(false, &[]),
        Access::observed(false, &[false; 5]),
        Access::observed(true, &[false; 3]),
        Access::observed(true, &[true, true, false, false, false]),
        Access::observed(true, &[true, true, true, true, false]),
    ] {
        assert_eq!(observation, Access::Unfinished);
        host.system_mut().windows.insert(1, observation);
        let mut denied = host.clone();
        let fault = Calls {
            at: 2, // The first lookup, after reading the record.
            fault: Fault::Reject,
            ..Calls::default()
        };
        assert_eq!(apply(&mut denied, Start, fault), Err(Failure::Refused));
        assert_eq!(denied.system().calls.count, 2);
        assert!(denied.system().calls.removals.is_empty());
        let mut repair = host.clone();
        assert_eq!(run(&mut repair, Start), Ok(()), "unfinished stuck");
        assert_eq!(repair.system().calls.removals, [1]);
        assert_eq!(repair.system().record().current, Some(1));
        assert_eq!(repair.system().windows[&1], Access::Narrowed);
        let mut uninstall = host.clone();
        run(&mut uninstall, Remove).unwrap();
        assert!(uninstall.system().windows.is_empty());
        let mut restart = host.clone();
        restart.system_mut().disk.as_mut().unwrap().removing = true;
        run(&mut restart, Restart).unwrap();
        assert!(restart.system().windows.is_empty());
    }
}

#[test]
fn unexpected_contents_survive_rotation_removal_and_cleanup() {
    use Action::*;
    let mut host = Owner::new(Fake::default());
    run(&mut host, Check).unwrap();
    crash(&mut host);
    host.system_mut().windows.insert(1, Access::Unexpected);
    let mut uninstall = host.clone();
    run(&mut uninstall, Remove).unwrap();
    assert_eq!(uninstall.system().record().pending, [1]);
    assert_eq!(uninstall.system().record().current, None);
    assert_eq!(
        run(&mut host, Start),
        Ok(()),
        "unexpected tree blocked rotation"
    );
    assert_eq!(host.system().record().current, Some(2));
    run(&mut host, Remove).unwrap();
    for mut h in [uninstall, host] {
        run(&mut h, Restart).unwrap();
        assert_eq!(h.system().record().pending, [1], "forgot unexpected tree");
        assert_eq!(h.system().windows[&1], Access::Unexpected);
        h.system_mut().windows.insert(1, Access::Unfinished);
        run(&mut h, Restart).unwrap();
        assert!(h.system().windows.is_empty());
        assert!(h.system().record().pending.is_empty());
    }
}

#[test]
fn reconcile_an_interrupted_first_install_or_last_unlink() {
    let mut host = Owner::new(Fake::default());
    run(&mut host, Action::Check).unwrap();
    run(&mut host, Action::Exit(1)).unwrap();
    let mut retained = Owner::new(host.system().clone());
    retained.reconcile(false).unwrap();
    assert!(
        retained.system().windows.contains_key(&1),
        "lost installed copy"
    );
    assert_eq!(retained.reconcile(true), Err(Failure::Refused));

    let mut fake = host.system().clone();
    fake.calls = Calls {
        at: 2,
        fault: Fault::LostReply,
        ..Calls::default()
    };
    let mut interrupted = Owner::new(fake);
    assert_eq!(
        interrupted.reconcile(true),
        Err(Failure::Refused),
        "missing empty inventory intent"
    );
    assert!(interrupted.system().record().removing);
    assert!(interrupted.system().calls.removals.is_empty());

    let mut empty = Owner::new(host.system().clone());
    empty.reconcile(true).unwrap();
    assert!(empty.system().windows.is_empty());
    assert_eq!(empty.system().record(), &Record::default());
    let mut fresh = Owner::new(Fake::default());
    fresh.reconcile(true).unwrap();
    assert!(fresh.system().disk.is_none());

    // Interrupt the installation check immediately after Windows creates
    // the profile, then immediately after the grant has been restricted.
    for (at, state) in [(5, Access::Registered), (6, Access::Narrowed)] {
        let mut host = Owner::new(Fake::default());
        let fault = Calls {
            at,
            fault: Fault::After,
            ..Calls::default()
        };
        assert_eq!(
            apply(&mut host, Action::Check, fault),
            Err(Failure::Interrupted)
        );
        assert_eq!(host.system().windows[&1], state);
        assert_eq!(host.system().record().current, Some(1));
        host.reconcile(true).unwrap();
        assert_eq!(host.system().calls.removals, [1]);
        assert!(host.system().windows.is_empty());
        assert_eq!(host.system().record(), &Record::default());
    }
}

#[test]
fn stopping_holds_only_its_place_until_exit() {
    use Action::*;
    let mut host = Owner::new(Fake::default());
    run(&mut host, Start).unwrap();
    run(&mut host, Resume(1)).unwrap();
    host.system_mut().delayed.insert(1);
    assert_eq!(run(&mut host, Exit(1)), Err(Failure::Refused));
    for _ in 1..16 {
        assert_eq!(run(&mut host, Start), Ok(()), "blocked by stopping child");
    }
    assert_eq!(
        run(&mut host, Start),
        Err(Failure::Refused),
        "lost stopping place"
    );
    assert_eq!(run(&mut host, Remove), Err(Failure::Refused));
    assert_eq!(host.system().jobs.len(), 1, "did not stop other children");
    assert_eq!(host.system().watching, BTreeSet::from([1]));
    assert!(host.system().calls.removals.is_empty());
    assert_eq!(host.finish_after_exit(1), Err(Failure::Refused));
    host.system_mut().delayed.clear();
    run(&mut host, Exit(1)).unwrap();
    let mut restart = host.clone();
    run(&mut restart, Restart).unwrap();
    assert!(
        restart.system().windows.is_empty(),
        "lost removal while stopping"
    );
    assert_eq!(restart.system().record(), &Record::default());
    let mut callback = host.clone();
    assert_eq!(
        callback.finish_after_exit(2),
        Err(Failure::Refused),
        "stale removal"
    );
    let mut changed = host.clone();
    changed.system_mut().disk.as_mut().unwrap().removing = false;
    assert_eq!(
        changed.finish_after_exit(1),
        Err(Failure::Refused),
        "revived removal"
    );
    callback.finish_after_exit(1).unwrap();
    assert!(callback.system().windows.is_empty());
    assert_eq!(callback.finish_after_exit(1), Err(Failure::Refused));
    run(&mut host, Remove).unwrap();
    assert!(host.system().windows.is_empty());
}

#[test]
fn malformed_records_grant_nothing_and_read_errors_preserve_them() {
    use Action::*;
    let mut original = Owner::new(Fake::default());
    run(&mut original, Start).unwrap();
    run(&mut original, Off).unwrap();
    for (current, pending, removing) in [
        (Some(1), (2..=10).collect(), false),
        (Some(1), vec![2, 2], false),
        (Some(1), vec![1], false),
        (None, vec![1], true),
    ] {
        let mut host = original.clone();
        let record = Record {
            folder: host.system().folder,
            current,
            pending,
            removing,
        };
        host.system_mut().disk = Some(record.clone());
        assert_eq!(
            run(&mut host, Restart),
            Ok(()),
            "malformed record blocked cleanup"
        );
        assert_eq!(host.system().record(), &record, "used malformed record");
        assert_eq!(
            run(&mut host, Start),
            Ok(()),
            "malformed record blocked start"
        );
        assert_ne!(
            host.system().record().current,
            Some(1),
            "adopted malformed record"
        );
        assert!(host.system().record().pending.is_empty());
        run(&mut host, Remove).unwrap();
        assert_eq!(host.system().windows, original.system().windows);
    }
    let saved = original.system().disk.clone();
    for fault in [Fault::Reject, Fault::LostReply] {
        let calls = Calls {
            at: 1,
            fault,
            ..Calls::default()
        };
        assert_eq!(
            apply(&mut original, Start, calls),
            Err(Failure::Refused),
            "ignored read error"
        );
        assert_eq!(original.system().disk, saved);
    }
    run(&mut original, Start).unwrap();
    assert_eq!(original.system().record().current, Some(1));
}

#[test]
fn conflicting_mappings_are_forgotten() {
    use Action::*;
    let mut host = Owner::new(Fake::default());
    run(&mut host, Start).unwrap();
    rotate(&mut host);
    run(&mut host, Off).unwrap();
    host.system_mut().windows.insert(1, Access::Conflict);
    boundaries(&mut host, Restart, Ok(()));
    assert!(
        host.system().record().pending.is_empty(),
        "kept pending conflict"
    );
    let mut uninstall = host.clone();
    uninstall.system_mut().retained.insert(2);
    assert_eq!(run(&mut uninstall, Remove), Err(Failure::Refused));
    uninstall.system_mut().windows.insert(2, Access::Conflict);
    boundaries(&mut uninstall, Restart, Ok(()));
    assert!(
        !uninstall.system().record().removing,
        "stuck on foreign uninstall"
    );
    assert!(uninstall.system().record().current.is_none());
    host.system_mut().windows.insert(2, Access::Conflict);
    boundaries(&mut host, Start, Ok(()));
    assert!(
        host.system().record().pending.is_empty(),
        "kept current conflict"
    );
    for name in [1, 2] {
        assert_eq!(
            host.system().windows.get(&name),
            Some(&Access::Conflict),
            "changed foreign mapping"
        );
    }
    recover(host);
}

#[hegel::test(test_cases = 96)]
fn concurrent_starts_and_directory_changes(tc: TestCase) {
    use Action::*;
    let mut host = Owner::new(Fake::default());
    for _ in 0..16 {
        run(&mut host, Start).unwrap();
    }
    for ticket in (1..=16).rev() {
        run(&mut host, Resume(ticket)).unwrap();
    }
    assert_eq!(host.system().jobs.len(), 16);
    assert_eq!(run(&mut host, Start), Err(Failure::Refused), "worker limit");
    for _ in 0..64 {
        let ticket = host
            .system()
            .latest
            .saturating_sub(tc.draw(gs::integers::<u64>().max_value(16)));
        let action = match tc.draw(gs::integers::<u8>().max_value(31)) {
            0 => Off,
            1 => Remove,
            2 => Restart,
            3 => Copy,
            4 => Lose,
            5 => Damage,
            6..=10 => Exit(ticket),
            11..=19 => Resume(ticket),
            20 => OtherVolume,
            21 => Check,
            _ => Start,
        };
        let fault = match tc.draw(gs::integers::<u8>().max_value(7)) {
            0 => Fault::Before,
            1 => Fault::After,
            2 => Fault::Reject,
            3 => Fault::LostReply,
            _ => Fault::None,
        };
        let at = tc.draw(gs::integers::<usize>().min_value(1).max_value(30));
        let _ = apply(
            &mut host,
            action,
            Calls {
                at,
                fault,
                ..Calls::default()
            },
        );
        recover(host.clone());
    }
}
