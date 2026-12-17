use std::{
    env,
    io::{self, BufRead, Write},
    path::Path,
};

use lalia::simulator::{JsonLines, Simulator};

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let simulator = match (args.next(), args.next(), args.next()) {
        (None, None, None) => Simulator::default(),
        (Some(flag), None, None) if flag == "--setup" => Simulator::setup(),
        (Some(flag), Some(other), None) if flag == "--setup" && other == "--other" => {
            Simulator::setup_other()
        }
        (Some(path), None, None) => Simulator::open(Path::new(&path))?,
        _ => {
            return Err(io::Error::other(
                "usage: lalia-core [--setup [--other] | STATE_FILE]",
            ));
        }
    };
    let mut driver = JsonLines::new(simulator);
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().split(b'\n') {
        out.write_all(driver.send(&line?)?.as_bytes())?;
        out.flush()?;
    }
    Ok(())
}
