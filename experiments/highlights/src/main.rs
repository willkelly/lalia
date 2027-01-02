//! One precompiled component, one request at a time. The host can discard the
//! process at any point. No diagnostics from the guest on the wire.
mod budget;
#[cfg(test)]
mod limits;
#[path = "../pipe.rs"]
mod pipe;
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod sandbox;

use std::io::{self, Read, Write};
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder};

wasmtime::component::bindgen!({ path: "reducing.wit" });

fn fresh(engine: &Engine) -> wasmtime::Result<Store<StoreLimits>> {
    let limits = StoreLimitsBuilder::new()
        .memories(1)
        .memory_size(8 << 20)
        .instances(8)
        .tables(2)
        .table_elements(4096)
        .trap_on_grow_failure(true)
        .build();
    let mut store = Store::new(engine, limits);
    store.limiter(|limits| limits);
    store.set_fuel(10_000_000)?;
    // Wasmtime charges one unit per u8 before allocating the result.
    store.set_hostcall_fuel(pipe::REPLY);
    Ok(store)
}

fn turns(
    engine: &Engine,
    pre: ReducingPre<StoreLimits>,
    input: &mut impl Read,
    output: &mut impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    output.write_all(b"S")?;
    output.flush()?;
    let mut size = [0; 4];
    while input.read(&mut size[..1])? != 0 {
        input.read_exact(&mut size[1..])?;
        let size = u32::from_le_bytes(size);
        let bytes = pipe::frame(input, size & !pipe::REDUCING, 1..=pipe::REQUEST)?;
        let mut store = fresh(engine)?;
        let guest = pre.instantiate(&mut store)?;
        // Take the owned copy before the guest's post-return frees it.
        let data = if size & pipe::REDUCING != 0 {
            guest.call_reduce(&mut store, &bytes)?
        } else {
            guest.call_draw(&mut store, &bytes)?
        };
        if !(1..=pipe::REPLY).contains(&data.len()) {
            return Err("bad reply length".into());
        }
        output.write_all(&u32::try_from(data.len())?.to_le_bytes())?;
        output.write_all(&data)?;
        output.flush()?;
    }
    Ok(())
}

fn engine() -> wasmtime::Result<Engine> {
    let mut config = Config::new();
    config
        .target("pulley64")?
        .consume_fuel(true)
        .signals_based_traps(false)
        .memory_init_cow(false)
        .memory_reservation(8 << 20)
        .memory_guard_size(0)
        .memory_reservation_for_growth(0);
    Engine::new(&config)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Seed the thread's hash tables before losing access to getrandom.
    let _seed = std::hash::RandomState::new();
    sandbox::enter()?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    output.write_all(b"A")?;
    output.flush()?;
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    let bytes = pipe::frame(&mut input, u32::from_le_bytes(size), 1..=pipe::COMPONENT)?;
    let engine = engine()?;
    let component = Component::new(&engine, bytes)?;
    if component.component_type().imports(&engine).next().is_some() {
        return Err("imports forbidden".into());
    }
    let linker = Linker::<StoreLimits>::new(&engine);
    let pre = ReducingPre::new(linker.instantiate_pre(&component)?)?;
    turns(&engine, pre, &mut input, &mut output)
}

fn stop(code: i32) -> ! {
    // Never allocate, format diagnostics or acquire stream locks here.
    #[cfg(unix)]
    unsafe {
        libc::_exit(code)
    }
    #[cfg(windows)]
    sandbox::stop(code)
}

/// This computer does not hold a lock. The host reads the code where it
/// expects `A`, so it need not guess from the way a process ended.
#[cfg(any(windows, target_os = "macos"))]
fn refuse(code: u8) -> ! {
    let mut output = io::stdout();
    // Nobody may be listening. The exit code says the same.
    let _ = output.write_all(&[code]).and_then(|()| output.flush());
    stop(code.into())
}

fn silent_panics() {
    std::panic::set_hook(Box::new(|_| stop(82)));
}

fn main() -> std::process::ExitCode {
    silent_panics();
    #[cfg(target_os = "macos")]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--probe")
    {
        stop(0);
    }
    // Diagnostics from a parser can contain the input.
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(_) => std::process::ExitCode::FAILURE,
    }
}
