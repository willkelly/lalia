//! One precompiled filter, one request at a time. The host can discard the
//! process at any point. No error messages or guest strings on the wire.
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod sandbox;

use std::io::{self, Read, Write};
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder};

wasmtime::component::bindgen!({ path: "highlight.wit" });

fn blob(input: &mut impl Read, max: usize) -> io::Result<Vec<u8>> {
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    let size = usize::try_from(u32::from_le_bytes(size)).unwrap();
    if size > max {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Seed the thread's hash tables before losing access to getrandom.
    let _seed = std::hash::RandomState::new();
    sandbox::enter()?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let bytes = blob(&mut input, 1 << 20)?;
    let mut config = Config::new();
    config
        .target("pulley64")?
        .consume_fuel(true)
        .signals_based_traps(false)
        .memory_init_cow(false)
        .memory_reservation(8 << 20)
        .memory_guard_size(0)
        .memory_reservation_for_growth(0);
    let engine = Engine::new(&config)?;
    let component = Component::new(&engine, bytes)?;
    if component.component_type().imports(&engine).next().is_some() {
        return Err("imports forbidden".into());
    }
    let linker = Linker::<StoreLimits>::new(&engine);
    let pre = HighlightPre::new(linker.instantiate_pre(&component)?)?;
    output.write_all(b"R")?;
    output.flush()?;
    let mut tag = [0];
    while input.read(&mut tag)? != 0 {
        let [flags] = tag;
        if flags > 3 {
            return Err("bad flags".into());
        }
        let text = String::from_utf8(blob(&mut input, (256 << 10) - 5)?)?;
        let limits = StoreLimitsBuilder::new()
            .memories(1)
            .memory_size(8 << 20)
            .instances(8)
            .tables(2)
            .table_elements(4096)
            .trap_on_grow_failure(true)
            .build();
        let mut store = Store::new(&engine, limits);
        store.limiter(|limits| limits);
        store.set_fuel(10_000_000)?;
        let answer = pre
            .instantiate(&mut store)
            .and_then(|guest| guest.call_filter(&mut store, &text, flags & 1 != 0, flags & 2 != 0));
        let code = match answer {
            Ok(Advice::Abstain) => 0,
            Ok(Advice::Suppress) => 1,
            Ok(Advice::Notify) => 2,
            Ok(Advice::Highlight(Class::Friends)) => 3,
            Err(_) => 255,
        };
        output.write_all(&[code])?;
        output.flush()?;
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    // Diagnostics from a parser can contain the input.
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(_) => std::process::ExitCode::FAILURE,
    }
}
