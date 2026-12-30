"""Run signed siblings in a temporary copy of the installed Linux API."""
import hashlib
import os
from pathlib import Path
import re
import signal
import shutil
import sqlite3
import subprocess
import sys
import tempfile

import installation
import passive
from silverblue import digest


def replace(source, old, new):
    assert source.count(old) == 1, old
    return source.replace(old, new)


def siblings(folder, commands=False):
    header = (passive.ROOT / "backend/release/vectors/list.txt").read_bytes().splitlines()
    with tempfile.TemporaryDirectory(dir=folder) as tmp:
        def keygen(*args):
            subprocess.run(["ssh-keygen", "-q", *args], cwd=tmp, check=True,
                           env={"PATH": os.environ["PATH"], "HOME": tmp},
                           stdin=subprocess.DEVNULL)

        if commands:
            header[2:4] = [b"answer command:units", b"argument post"]
            echo = (installation.HERE / "echo.wat").read_bytes()
            # At offset 13, CBOR text "!" is 0x61 0x21.
            echo = replace(echo, b"(memory.copy", b"""
              (if (i32.eq (i32.load16_u offset=13 (local.get $p)) (i32.const 0x2161))
                (then unreachable))
              (memory.copy""")
            guests = [("units", (installation.HERE / "units.wat").read_bytes()),
                      ("mirror", echo),
                      ("dice", (installation.HERE / "dice.wat").read_bytes())]
        else:
            plain = (installation.HERE / "reducing-list.wat").read_bytes()
            # The check and ordinary draws succeed. A width of 333 traps inside
            # the signed guest, without any way to alter the sealed worker.
            trap = replace(plain, b"(call $skip (i32.const 6))", b"""
              (call $skip (i32.const 1))
              (if (i32.eq (call $head) (i32.const 333)) (then unreachable))
              (call $skip (i32.const 4))""")
            guests = [("notes", trap), ("errands", plain), ("tasks", plain)]
        for name, body in guests:
            if name == "mirror":
                header[3] = b"argument"
            if name == "dice":
                header[2:4] = [b"answer command:roll", b"argument random post"]
            publisher = name + "-publisher" if commands else "publisher"
            if not (Path(tmp) / publisher).exists():
                keygen("-t", "ed25519", "-N", "", "-C", "", "-f", publisher)
            header[0] = (Path(tmp) / (publisher + ".pub")).read_bytes().strip()
            header[1] = name.encode()
            header[4] = str(len(body)).encode()
            header[5] = hashlib.sha256(body).hexdigest().encode()
            data = b"\n".join(header[:6]) + b"\n"
            (Path(tmp) / name).write_bytes(data)
            keygen("-Y", "sign", "-n", "lalia-extension", "-f", publisher, name)
            path = folder / (name + ".lalia")
            path.write_bytes(data + (Path(tmp) / (name + ".sig")).read_bytes() + body)
            yield digest(path)


def trace_install(source):
    # Only the disposable harness sees these diagnostics. The launcher
    # returns fixed reasons. Never print I/O error text or guest bytes.
    source = replace(source, "lalia_highlight_desktop::cleanup()", """
        lalia_highlight_desktop::cleanup().inspect_err(|e|
            eprintln!("Install cleanup: {:?}", e.kind()))""")
    source = replace(source, "let image = Installed::prepare()", """
        let began = Instant::now();
        let image = Installed::prepare().inspect_err(|cause|
            eprintln!("Install preparation (5 s startup) after {:?}: {cause:?}", began.elapsed()))""")
    source = replace(source, "launch(image, &package)", """
        launch(image, &package).inspect_err(|cause| {
            let elapsed = began.elapsed();
            let late = elapsed >= Duration::from_secs(5);
            eprintln!("Install launch after {elapsed:?} (5 s startup expired: {late}): {cause}");
        })""")
    source = replace(source, "let result = match &package.request", """
        let asked = Instant::now();
        let result = match &package.request""")
    return replace(source, "worker.shutdown().map_err(ChangeError::Check)?;", """
        if let Err(e) = &result {
            eprintln!("Install question (50 ms) after {:?}: {:?}", asked.elapsed(), e.kind());
        }
        worker.shutdown().inspect_err(|e| eprintln!("Install shutdown: {:?}", e.kind()))
            .map_err(ChangeError::Check)?;""")


def test_api(folder, messages, pins, commands):
    # Neither the additional pins nor the synchronization points
    # exist in any Cargo build. Use the installed build's exact externs.
    src = folder / "src"
    shutil.copytree(passive.ROOT / "backend/api/src", src)
    dialog = src / "api/packages/dialog"
    path = dialog / "installation.rs"
    test = "pub(crate) fn pinned(&self) -> bool {"
    path.write_text(replace(trace_install(path.read_text()), test,
                            test + f"\nif matches!(hex::encode(self.pin).as_str(), {pins}) {{ return true; }}"))
    with (src / "lib.rs").open("a") as lib:
        lib.write("""
use std::sync::mpsc::{SyncSender, Receiver};
thread_local! {
    pub static SUBMISSION: std::cell::Cell<Option<(SyncSender<()>, Receiver<()>)>> =
        const { std::cell::Cell::new(None) };
}
pub static EXPIRED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub static TURNS: std::sync::OnceLock<std::sync::mpsc::Sender<(
    String, std::time::Instant, std::sync::mpsc::Sender<()>
)>> = std::sync::OnceLock::new();
pub static READING: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();
pub static ENDED: std::sync::OnceLock<std::sync::mpsc::Sender<()>> = std::sync::OnceLock::new();
""")
    path = dialog / "runner/records.rs"
    # Block only after the scheduler can see the save and take the page lock.
    saving = "pane.saving = true;\n        drop(page);\n        (self.wake)();"
    path.write_text(replace(path.read_text(), saving, saving + """
        if let Some((submitted, held)) = crate::SUBMISSION.take() {
            submitted.send(()).unwrap();
            held.recv().unwrap();
        }"""))
    path = dialog / "runner.rs"
    call = "let reply = question.ask(&mut worker, deadline, self);"
    path.write_text(replace(path.read_text(), call, """
            let deadline = if matches!(self.copy.name.as_str(), "notes" | "mirror") && crate::EXPIRED.fetch_update(
                Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                Instant::now()
            } else { deadline };
            """ + call))
    # Block a preparation outside all locks. A real OS read can also
    # remain blocked after the scheduler's deadline.
    turn = "let turn = self.turn()?;"
    path.write_text(replace(path.read_text(), turn, turn + """
        if let Some(starts) = crate::TURNS.get() {
            let (release, blocked) = std::sync::mpsc::channel();
            starts.send((self.copy.name.clone(), turn.began, release)).unwrap();
            blocked.recv().unwrap();
        }
        """))
    if commands:
        trial_dice(dialog)
    else:
        # Observe the terminal phase before asking for a new full frame:
        # a run with a stale read can vanish while the worker is reaped.
        publish = "page.pane.reset(keep);"
        path.write_text(replace(path.read_text(), publish, publish + """
            if self.copy.name == "notes" && matches!(page.phase, Phase::Failed(_))
                && let Some(ended) = crate::ENDED.get() {
                ended.send(()).unwrap();
            }
        """))
        path = dialog / "runner/schedule.rs"
        register = "pub(super) fn register(run: &Arc<Runner>) {"
        source = replace(path.read_text(), register, register + """
        if crate::TURNS.get().is_some() && run.copy.name == "notes" {
            let weak = Arc::downgrade(run);
            assert!(crate::READING.set(Box::new(move || {
                let run = weak.upgrade().unwrap();
                std::thread::spawn(move || {
                    run.writer.as_ref().unwrap().cancel_pending().unwrap();
                    run.changed();
                });
            })).is_ok());
        }
        """)
        wait = "page = self.next.wait(page).unwrap()"
        path.write_text(replace(source, wait, """{
            if self.copy.name == "notes" && let Some(replace) = crate::READING.get() {
                static ONCE: Once = Once::new();
                ONCE.call_once(replace);
            }
            """ + wait + "}"))
    output = folder / "liblalia_api.rlib"
    # The temporary app sits beside the worker, in a separate Cargo workspace.
    installed = installation.library(messages, "lalia_api")
    command = ["rustc", "--edition=2024", "--crate-name=lalia_api", "--crate-type=rlib",
               src / "lib.rs", "-o", output, "-L", installed.parent / "deps"]
    for feature in ("default", "libfido2", "desktop-extensions", "installed-extensions"):
        command.extend(["--cfg", f'feature="{feature}"'])
    for name in ("chrono", "flutter_rust_bridge", "hex", "lalia_node", "lalia_pictures",
                 "lalia_release", "lalia_screen", "minicbor", "ring", "tempfile", "tokio",
                 "tracing", "lalia_highlight_desktop"):
        command.extend(["--extern", f"{name}={installation.library(messages, name)}"])
    env = os.environ.copy()
    if commands:
        env["LALIA_LIST_TRIAL"] = (folder / "trial").read_text()
    subprocess.run(command, env=env, check=True)
    return output


def exercise(worker, pin, commands=False):
    with tempfile.TemporaryDirectory(dir=worker.parent) as directory:
        folder = Path(directory)
        installation.fixtures(folder)
        setup = folder / "prepare"
        installation.compile_caller(setup, passive.artifacts("test-support"), prepare=True)
        if digest(Path(shutil.copy(worker, folder))) != pin:
            sys.exit("Worker changed since pinning")
        os.environ["LALIA_BUILD_WORKER_SHA256"] = pin
        messages = passive.build(passive.INSTALLED)
        pins = " | ".join(f'"{pin}"' for pin in siblings(folder, commands))
        mode = "--commands" if commands else "--parallel"
        subprocess.run([setup, mode], cwd=folder, check=True)
        archive = test_api(folder, messages, pins, commands)
        app = folder / "parallel"
        installation.compile_caller(app, messages, source="parallel.rs", test_api=archive)
        if commands:
            verify_rolls(app, folder)
        else:
            profile = folder / "profile"
            saved = folder / "prepared"
            shutil.copytree(profile, saved)
            cpu = str(min(os.sched_getaffinity(0)))
            reading = ["taskset", "-c", cpu, app, mode, "reading"]
            # A substituted image must fail before a question, and the
            # failure must identify the stage even though the UI says Unavailable.
            image = folder / worker.name
            original = image.rename(folder / "original")
            image.write_bytes(b"wrong worker")
            image.chmod(0o700)
            refused = subprocess.run(reading, cwd=folder, capture_output=True)
            assert (refused.returncode == 101 and b"Install preparation" in refused.stderr
                    and b"does not match this build" in refused.stderr), refused
            original.replace(image)
            profile.rename(folder / "refused")
            shutil.copytree(saved, profile)
            subprocess.run(reading, cwd=folder, check=True)
            profile.rename(folder / "reading")
            saved.rename(profile)
            subprocess.run([app, mode], cwd=folder, check=True)


def trial_dice(dialog):
    """Only the disposable caller can supply a block or cut a submission."""
    path = dialog / "runner/cards.rs"
    source = path.read_text()
    fill, = re.findall(r"SystemRandom::new\(\)\s*\.fill\(block\)", source)
    source = replace(source, "use ring::rand::{SecureRandom, SystemRandom};", """
fn cut(point: &str) {
    if std::env::args().nth(2).as_deref() == Some(point) {
        println!("cut {point}");
        std::thread::park();
        panic!("resumed");
    }
}
fn draw(id: &str, block: &mut [u8]) -> std::io::Result<()> {
    println!("block {id} {}", block.len());
    std::io::Read::read_exact(&mut std::io::stdin(), block)
}
""")
    source = replace(source, fill, "draw(&id, block)")
    # Plant the old decoder fault only in a separate disposable process.
    source = replace(source, "command::Request::new(&argument, sizing)", """
        command::Request::new(&argument, if std::env::args().nth(3).as_deref() == Some("fault") {
            random
        } else { sizing })""")
    post = "let outcome = match node"
    source = replace(source, post, """
        cut("before");
        // The test parent arranges an erase of 9, then Off during 11.
        static SAVED: std::sync::Mutex<Option<lalia_node::CommandRequest<lalia_node::ChatCommand>>> =
            std::sync::Mutex::new(None);
        // A reader holds the page from before the queue through commit.
        let reader = if window[15] == 9 {
            *SAVED.lock().unwrap() = Some(make()?);
            let run = self.clone();
            let (ready, start) = std::sync::mpsc::sync_channel(0);
            let (end, release) = std::sync::mpsc::sync_channel(0);
            let thread = std::thread::spawn(move || {
                let _page = run.page.lock().unwrap();
                ready.send(()).unwrap();
                let _ = release.recv();
            });
            start.recv().unwrap();
            Some((end, thread))
        } else { None };
        if let Some((submitted, held)) = crate::SUBMISSION.take() {
            submitted.send(()).unwrap();
            held.recv().unwrap();
        }
        if window[15] == 11 {
            let erased = SAVED.lock().unwrap().take().unwrap();
            let replay = node.post_answer(erased, None::<Consent>).await.unwrap();
            assert!(matches!(replay, CommandOutcome::Done { replayed: true, .. }));
            println!("Receipt after erasure and Off passed");
        }
        """ + post)
    send = "node.post_answer(make()?, Some(consent)).await"
    source = replace(source, send, send + """.and_then(|result| {
        if window[15] == 10 {
            assert!(matches!(result, CommandOutcome::Done { replayed: false, .. }));
            return Err(std::io::Error::other("lost reply").into());
        }
        Ok(result)
    })""")
    source = replace(source, "match outcome {", """
        if let Some((end, thread)) = reader {
            end.send(()).unwrap();
            thread.join().unwrap();
            assert!(matches!(outcome, CommandOutcome::Done { replayed: false, .. }));
            println!("Posted with the page locked");
        }
        if matches!(window[15], 11 | 30) {
            assert!(matches!(outcome, CommandOutcome::Refused(CommandRefusal::NoAccess)));
        }
        if window[15] == 10 {
            assert!(matches!(outcome, CommandOutcome::Done { replayed: true, .. }));
        }
        if matches!(outcome, CommandOutcome::Done { .. }) { cut("after"); }
        match outcome {""")
    path.write_text(source)
    path = dialog / "runner/command.rs"
    path.write_text(replace(path.read_text(), "let raw = draw(self.bytes)?;", """
        // The private event follows the fixed twelve-byte draw prefix.
        let (_, block): (&str, Option<ByteVec>) = minicbor::decode(&self.bytes[12..]).unwrap();
        if self.allow_random { println!("sizing"); }
        if let Some(block) = block {
            assert!(!self.allow_random);
            assert_eq!(block.len(), 1024);
            println!("rolling");
            if std::env::args().nth(2).as_deref() == Some("retry") {
                static OLD: std::sync::Mutex<Option<Vec<u8>>> = std::sync::Mutex::new(None);
                let mut old = OLD.lock().unwrap();
                if let Some(last) = old.take() {
                    assert!(last == self.bytes);
                } else {
                    *old = Some(self.bytes);
                    return Err(std::io::ErrorKind::TimedOut.into());
                }
            }
        }
        let mut raw = draw(self.bytes)?;
        if self.allow_random {
            let maximum = match std::env::args().nth(2).as_deref() {
                Some("oversize") => Some(1032),
                Some("overrun") => Some(2),
                _ => None,
            };
            if let Some(maximum) = maximum {
                raw = minicbor::to_vec((Vec::<()>::new(), ByteVec::from(vec![]),
                                        (1, 1024, maximum))).unwrap();
            }
        }"""))


def verify_rolls(app, folder):
    def action(window):
        return f"{window:032x}{1:016x}"

    draws = set()
    profile = folder / "profile"
    saved = folder / "prepared"
    shutil.copytree(profile, saved)
    cpu = str(min(os.sched_getaffinity(0)))
    subprocess.run(["taskset", "-c", cpu, app, "--commands", "turns"], cwd=folder, check=True)
    profile.rename(folder / "turns")
    shutil.copytree(saved, profile)
    fault = subprocess.run([app, "--commands", "declined", "fault"], cwd=folder,
                           stdin=subprocess.DEVNULL, capture_output=True)
    assert fault.returncode == 101 and b"declined random must stay private: Changed" in fault.stderr, fault
    print("SHOWN declined-random-crash: parallel.rs")
    profile.rename(folder / "fault")
    shutil.copytree(saved, profile)
    for mode, windows, committed in [("declined", [], []),
                                     ("before", [12], []), ("after", [13], [13]),
                                     ("oversize", [], []), ("overrun", [15], []),
                                     ("exhaust", [16], []), ("retry", [17], [17]),
                                     (None, [7, 8, 9, 10, 11, 18, 30], [8, 9, 10])]:
        cut = mode in ("before", "after")
        args = [app, "--commands"]
        calls = {"sizing": 0, "rolling": 0}
        with subprocess.Popen(args + ([mode] if mode else []), cwd=folder, stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=False) as child:
            try:
                for raw in child.stdout:
                    line = raw.decode().rstrip()
                    if line.startswith("block "):
                        _, key, size = line.split()
                        assert key not in draws and key in map(action, windows)
                        assert size == "1024"
                        draws.add(key)
                        child.stdin.write(bytes([255 if mode == "exhaust" else 0]) * int(size))
                        child.stdin.flush()
                    elif line.startswith("cut "):
                        assert cut and line == "cut " + mode
                        child.kill()
                    elif line in calls:
                        calls[line] += 1
                    else:
                        print(line)
            except BaseException:
                child.kill()
                raise
            assert child.wait() == (-signal.SIGKILL if cut else 0)
        assert draws.issuperset(map(action, windows))
        private = {None: 12, "declined": 2, "oversize": 1}.get(mode, 0)
        assert calls == {"sizing": len(windows) + private,
                         "rolling": len(windows) + (mode == "retry")}, calls
        if cut:
            subprocess.run(args + ["reopen-" + mode], cwd=folder, check=True)
        db = sqlite3.connect((profile / "lalia.sqlite3").as_uri() + "?mode=ro", uri=True)
        try:
            records = dict(db.execute("SELECT action_id, event FROM sent"))
            expected = {"units", "mirror", "dice"} | set(map(action, committed))
            if mode is None:
                expected.update(["post-0", "post-1", "erase-roll", action(45)])
            assert records.keys() == expected
            signed = [r[0] for r in db.execute("SELECT event FROM sync_records WHERE kind=0")]
            assert sorted(signed) == sorted(event for key, event in records.items() if key != action(9))
            assert not db.execute("SELECT 1 FROM drafts").fetchone()
        finally:
            db.close()
        print("Dice", mode or "ordinary", calls, "receipts", len(committed), "signed", len(signed))
        if mode:
            profile.rename(folder / mode)
            shutil.copytree(saved, profile)


if __name__ == "__main__":
    exercise(Path(sys.argv[1]).resolve(), sys.argv[2], sys.argv[3:] == ["--commands"])
