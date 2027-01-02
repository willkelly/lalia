//! Linux launcher test only. Report facts about this process, never its data.
#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    use lalia_highlight_desktop::{Installed, Worker, refusal};
    use std::env;
    use std::fs::read_link;
    use std::io::{self, Read, Write};
    use std::path::Path;
    use std::time::{Duration, Instant};

    // Copies with these names plant faults in the disposable test folder.
    let exe = env::current_exe()?;
    if let Some(fault) = exe.file_name().and_then(|name| name.to_str()) {
        let mut byte = [0];
        match fault {
            "early" => {
                // Receiving even a length byte before A would break the
                // deadlock and give InvalidData instead of TimedOut.
                io::stdin().read_exact(&mut byte)?;
                return io::stdout().write_all(b"E");
            }
            "refused" => return io::stdout().write_all(b"S"),
            "failed" => return Ok(()),
            "refused91" => return io::stdout().write_all(&[91]),
            "refused92" => return io::stdout().write_all(&[92]),
            "refused93" => return io::stdout().write_all(&[93]),
            _ => {}
        }
    }
    // The parent starts with deliberately different settings.
    if env::args_os().nth(1).is_some_and(|arg| arg == "check") {
        assert!(env::var_os("LALIA_STREAM_TEST").is_some());
        assert_ne!(env::current_dir()?, Path::new("/"));
        assert_ne!(read_link("/proc/self/fd/2")?, Path::new("/dev/null"));
        let prepared = Installed::prepare().unwrap();
        for (name, why) in [
            ("early", io::ErrorKind::TimedOut),
            ("refused", io::ErrorKind::InvalidData),
            ("failed", io::ErrorKind::UnexpectedEof),
        ] {
            let path = exe.with_file_name(name);
            let error = Worker::start(&path, b"not sent")
                .err()
                .expect("unexpected start");
            assert_eq!(error.kind(), why, "{name}");
            assert_eq!(refusal(&error), None, "{name}");
        }
        for code in 91..=93 {
            let path = exe.with_file_name(format!("refused{code}"));
            let error = Worker::start(&path, b"not sent")
                .err()
                .expect("unexpected start");
            assert_eq!(refusal(&error), Some(code));
        }
        // The blocked read above used the whole startup budget. Starting
        // a previously prepared image must not give it a new five seconds.
        assert_eq!(
            prepared
                .start(include_bytes!("../friends.wat"))
                .err()
                .map(|why| why.to_string()),
            Some("The worker startup deadline expired.".into())
        );
        let mut worker = Worker::start(&exe, b"C")?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let reply = worker.draw(vec![0x80], deadline)?;
        assert_eq!(reply.len(), 1);
        let facts = reply[0];
        assert_ne!(facts & 1, 0, "inherited environment");
        assert_ne!(facts & 2, 0, "wrong working directory");
        assert_ne!(facts & 4, 0, "stderr is not the null device");
        assert_ne!(facts & 8, 0, "expected two separate pipes");
        return Ok(());
    }

    let input = read_link("/proc/self/fd/0")?;
    let output = read_link("/proc/self/fd/1")?;
    let pipes = input != output
        && [&input, &output]
            .iter()
            .all(|path| path.as_os_str().as_encoded_bytes().starts_with(b"pipe:["));
    let facts = u8::from(env::vars_os().next().is_none())
        | (u8::from(env::current_dir()? == Path::new("/")) << 1)
        | (u8::from(read_link("/proc/self/fd/2")? == Path::new("/dev/null")) << 2)
        | (u8::from(pipes) << 3);

    // Answer only the stand-in component and one empty array.
    let mut request = [0; 5];
    io::stdout().write_all(b"A")?;
    io::stdout().flush()?;
    io::stdin().read_exact(&mut request)?;
    assert_eq!(request, [1, 0, 0, 0, b'C']);
    io::stdout().write_all(b"S")?;
    io::stdout().flush()?;
    io::stdin().read_exact(&mut request)?;
    assert_eq!(request, [1, 0, 0, 0, 0x80]);
    io::stdout().write_all(&[1, 0, 0, 0, facts])?;
    io::stdout().flush()
}
