//! Linux launcher test only. Report facts about this process, never its data.
#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    use lalia_highlight_desktop::Worker;
    use std::env;
    use std::fs::read_link;
    use std::io::{self, Read, Write};
    use std::path::Path;
    use std::time::{Duration, Instant};

    // The parent starts with deliberately different settings. The
    // developer launcher starts this same program with no arguments.
    if env::args_os().nth(1).is_some_and(|arg| arg == "check") {
        assert!(env::var_os("LALIA_STREAM_TEST").is_some());
        assert_ne!(env::current_dir()?, Path::new("/"));
        assert_ne!(read_link("/proc/self/fd/2")?, Path::new("/dev/null"));
        let mut worker = Worker::start(&env::current_exe()?, &[])?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let facts = worker.filter(String::new(), false, false, deadline)?;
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

    // Answer only the empty component and one empty message.
    let mut request = [0; 5];
    io::stdin().read_exact(&mut request[..4])?;
    assert_eq!(request, [0; 5]);
    io::stdout().write_all(b"R")?;
    io::stdout().flush()?;
    io::stdin().read_exact(&mut request)?;
    assert_eq!(request, [0; 5]);
    io::stdout().write_all(&[facts])?;
    io::stdout().flush()
}
