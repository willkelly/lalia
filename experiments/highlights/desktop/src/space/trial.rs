//! Manual run only, on a disposable offline Windows test machine.
use super::*;
use crate::{Filters, Installed, Running, cleanup};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

// Include all journals and children lost to job close before resume.
pub(super) static CREATED: AtomicUsize = AtomicUsize::new(0);
pub(super) static CHECKED: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
pub(super) struct Trial {
    lifetime: Option<Option<PipeWriter>>,
    expect_exit: bool,
    close_jobs: usize,
    exits: usize,
    times: Vec<(Duration, Duration)>,
}

impl Trial {
    pub(super) fn verified(&mut self, child: &mut Arc<launch::Child>) -> io::Result<()> {
        if let Some(pipe) = &mut self.lifetime {
            *pipe = Some(Arc::get_mut(child).unwrap().take_lifetime()?);
        }
        if self.close_jobs > 0 {
            self.close_jobs -= 1;
            Arc::get_mut(child).unwrap().close_suspended()?;
            self.exits += 1;
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(())
    }

    pub(super) fn started(&mut self, waiting: Instant, acquired: Instant) {
        self.times.push((acquired - waiting, acquired.elapsed()));
    }
}

// A pipe can close before the process handle signals. Observe the
// trapping worker's own exit before ordinary cleanup can kill it.
pub(super) fn before_stop(running: &super::Running) {
    let mut owner = running.space.0.lock().unwrap();
    let observe = std::mem::take(&mut owner.system_mut().trial.expect_exit);
    drop(owner);
    if observe {
        let _ = running.child.exit_code();
    }
}

// No name, record, data folder or input is supplied by the operator.
#[derive(Clone)]
struct Journal {
    directory: PathBuf,
    record: Arc<Mutex<Option<Record>>>,
}

impl Store for Journal {
    fn directory(&self) -> &Path {
        &self.directory
    }

    fn read(&self, _: Folder) -> io::Result<Option<Record>> {
        Ok(self.record.lock().unwrap().clone())
    }

    fn save(&self, folder: Folder, record: &Record) -> io::Result<()> {
        require(folder == record.folder && record.consistent())?;
        *self.record.lock().unwrap() = Some(record.clone());
        Ok(())
    }
}

impl Journal {
    fn open(&self) -> io::Result<Space> {
        Space::open(Box::new(self.clone()))
    }

    fn saved(&self) -> io::Result<Record> {
        self.record
            .lock()
            .unwrap()
            .clone()
            .ok_or(io::ErrorKind::NotFound.into())
    }
}

fn checked<T>(result: Result<T>) -> io::Result<T> {
    result.map_err(|_| io::Error::other("profile operation failed"))
}

const SAMPLE: &[u8] = include_bytes!("../../../friends.wat");

fn start(space: &Space, component: &[u8]) -> io::Result<Running> {
    Installed::prepare()
        .map_err(|e| io::Error::other(e.message()))?
        .in_space(space)
        .start(component)
        .map_err(io::Error::other)
}

fn answer(running: &mut Running) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_millis(50);
    require(running.filter("film".into(), false, false, deadline)? == 3)
}

fn first_answer(space: &Space) -> io::Result<()> {
    let began = Instant::now();
    let mut worker = start(space, SAMPLE)?;
    answer(&mut worker)?;
    println!("start_to_answer_us={}", began.elapsed().as_micros());
    worker.shutdown()
}

fn capacity(space: &Space) -> io::Result<()> {
    space.0.lock().unwrap().system_mut().trial.times.clear();
    let workers = std::thread::scope(|scope| {
        let mut starts = Vec::new();
        for _ in 0..16 {
            let mut place = Filters::reserve(1).map_err(io::Error::other)?;
            starts.push(scope.spawn(move || {
                let image = place.prepare().map_err(std::io::Error::other)?;
                image.in_space(space).start(SAMPLE)
            }));
        }
        starts
            .into_iter()
            .map(|thread| {
                thread
                    .join()
                    .map_err(|_| io::Error::other("start failed"))?
                    .map_err(io::Error::other)
            })
            .collect::<io::Result<Vec<_>>>()
    })?;
    require(Filters::reserve(1).is_err())?;
    {
        let owner = space.0.lock().unwrap();
        let system = owner.system();
        require(system.children.len() == 16 && system.trial.times.len() == 16)?;
        for (wait, held) in &system.trial.times {
            println!(
                "mutex wait_us={} held_us={}",
                wait.as_micros(),
                held.as_micros()
            );
        }
    }
    for mut worker in workers {
        answer(&mut worker)?;
        worker.shutdown()?;
    }
    require(space.0.lock().unwrap().system().children.is_empty())
}

fn only_child(space: &Space) -> io::Result<Arc<launch::Child>> {
    let owner = space.0.lock().unwrap();
    let children = &owner.system().children;
    require(children.len() == 1)?;
    Ok(children.values().next().unwrap().clone())
}

fn lifetime(space: &Space) -> io::Result<()> {
    space.0.lock().unwrap().system_mut().trial.lifetime = Some(None);
    let mut worker = start(space, SAMPLE)?;
    let child = only_child(space)?;
    answer(&mut worker)?;
    let life = space.0.lock().unwrap().system_mut().trial.lifetime.take();
    drop(life.flatten().ok_or(io::ErrorKind::NotFound)?);
    // Hold the job and both data pipes open until the process exits.
    require(child.exit_code()? == 0)?;
    worker.shutdown()?;
    println!("lifetime EOF stopped a ready worker");
    Ok(())
}

fn image() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("image");
    let limit = 128 << 20;
    require(source(&path, limit).is_err())?;
    for size in [0, 1, limit - 1, limit, limit + 1] {
        File::create(&path)?.set_len(size)?;
        require(source(&path, limit).is_ok() == (1..=limit).contains(&size))?;
    }
    File::create(&path)?.set_len(1)?;
    std::fs::hard_link(&path, dir.path().join("second"))?;
    require(source(&path, limit).is_err())?;
    println!("missing, size and linked image checks");
    dir.close()
}

fn exercise(space: &Space, journal: &Journal, local: &Path) -> io::Result<()> {
    image()?;
    checked(space.recover(false))?;
    first_answer(space)?;
    let first = journal.saved()?;
    let name = first.current.ok_or(io::ErrorKind::NotFound)?;
    let original = Profile::new(local, name)?;
    require(original.lookup()? == Some(Access::Narrowed))?;
    let copy = tempfile::tempdir()?;
    let other = Journal {
        directory: copy.path().into(),
        record: Arc::new(Mutex::new(Some(first.clone()))),
    };
    checked(other.open()?.recover(true))?;
    require(other.saved()? == first && original.lookup()? == Some(Access::Narrowed))?;
    println!("narrowed; copied journal could not remove registration");
    capacity(space)?;
    require(journal.saved()? == first)?;
    println!("sixteen starts, answers and exits");
    lifetime(space)?;

    // Lose a verified suspended child by job close. Once: repair.
    // Twice: fail the repair too and require precisely one rotation.
    for (lost, exits) in [(1, 1), (2, 3)] {
        space.0.lock().unwrap().system_mut().trial.close_jobs = lost;
        first_answer(space)?;
        require(space.0.lock().unwrap().system().trial.exits == exits)?;
        if lost == 1 {
            require(journal.saved()? == first)?;
        }
    }
    let rotated = journal.saved()?;
    let current = rotated.current.ok_or(io::ErrorKind::NotFound)?;
    require(current != name && rotated.pending == [name])?;
    let profile = Profile::new(local, current)?;
    require(profile.lookup()? == Some(Access::Narrowed))?;
    println!("job close confirmed; repair and rotation");

    // A separate in-memory copy bound to the same folder. Never submit
    // its seven absent names to recovery or removal.
    let mut full = rotated.clone();
    for _ in 1..8 {
        let next = checked(space.0.lock().unwrap().system_mut().random_name())?;
        require(Profile::new(local, next)?.absent()?)?;
        full.pending.push(next);
    }
    let copy = Journal {
        directory: journal.directory.clone(),
        record: Arc::default(),
    };
    copy.save(full.folder, &full)?;
    let crowded = copy.open()?;
    first_answer(&crowded)?;
    full.removing = true;
    copy.save(full.folder, &full)?;
    require(crowded.0.lock().unwrap().start_check() == Err(Failure::Refused))?;
    require(crowded.problem().is_none() && copy.saved()? == full)?;
    full.removing = false;
    copy.save(full.folder, &full)?;
    first_answer(&crowded)?;
    crowded.close();
    println!("eight pending: healthy start, ninth refused");

    let mut trap = start(space, SAMPLE)?;
    let child = only_child(space)?;
    answer(&mut trap)?;
    // friends.wat deliberately traps on every request shorter than 16 bytes.
    space.0.lock().unwrap().system_mut().trial.expect_exit = true;
    let result = trap.draw(vec![0xff], Instant::now() + Duration::from_millis(50));
    trap.shutdown()?;
    require(result.is_err_and(|e| e.kind() == io::ErrorKind::UnexpectedEof))?;
    require(child.exit_code()? == 1)?;
    drop(child);
    println!("valid reply, then EOF and exit 1 on the trapping input");
    checked(space.remove_last())?;
    require(profile.absent()? && checked(space.pending())?)?;
    space.close();
    let reopened = journal.open()?;
    checked(reopened.recover(true))?;
    require(!checked(reopened.pending())? && original.absent()? && profile.absent()?)
}

fn dumps(local: &Path) -> io::Result<BTreeSet<OsString>> {
    match std::fs::read_dir(local.join("CrashDumps")) {
        Ok(files) => files.map(|f| f.map(|entry| entry.file_name())).collect(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(e) => Err(e),
    }
}

#[test]
#[ignore = "only in the supervised offline Windows VM"]
fn offline_box() -> io::Result<()> {
    require(std::env::var("LALIA_OFFLINE_VM").as_deref() == Ok("disposable"))?;
    require(std::env::var("USERNAME").as_deref() == Ok("W7Lab"))?;
    let local = PathBuf::from(platform::windows_folders()?.0);
    let before = dumps(&local)?;
    let temp = tempfile::tempdir()?;
    let journal = Journal {
        directory: temp.path().into(),
        record: Arc::default(),
    };
    let space = journal.open()?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        exercise(&space, &journal, &local)
    }));
    let result = result.unwrap_or_else(|_| Err(io::Error::other("exercise panicked")));
    space.0.clear_poison();
    journal.record.clear_poison();
    if result.is_err() {
        println!("failed stage: {:?}", space.problem());
    }
    space.close();
    let stopped = cleanup();
    if stopped.is_err() {
        println!("worker cleanup failed");
    }
    drop(space);
    let last = journal.open()?;
    checked(last.recover(true))?;
    require(!checked(last.pending())?)?;
    stopped?;
    println!("registration, folder and registry cleanup complete");
    result?;
    require(dumps(&local)? == before)?;
    println!("CrashDumps unchanged");
    let created = CREATED.load(Ordering::Relaxed);
    let checked = CHECKED.load(Ordering::Relaxed);
    println!("LPAC: four access checks and zero capabilities for {checked}/{created} workers");
    // Five first answers, capacity, lifetime, trap and three job closes.
    require(created == 5 + 16 + 1 + 1 + 3 && checked == created)?;
    Ok(())
}
