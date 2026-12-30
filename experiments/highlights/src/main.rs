//! One precompiled component, one request at a time. The host can discard the
//! process at any point. No diagnostics from the guest on the wire.
mod budget;
#[path = "../pipe.rs"]
mod pipe;
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod sandbox;

use std::io::{self, Read, Write};
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder};

wasmtime::component::bindgen!({ path: "highlight.wit" });
wasmtime::component::bindgen!({ path: "drawing.wit" });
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
    Ok(store)
}

enum Pane {
    Drawing(DrawingPre<StoreLimits>),
    Reducing(ReducingPre<StoreLimits>),
}

fn drawings(
    engine: &Engine,
    pre: Pane,
    input: &mut impl Read,
    output: &mut impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    let reducing = matches!(pre, Pane::Reducing(_));
    output.write_all(if reducing { b"S" } else { b"D" })?;
    output.flush()?;
    let mut size = [0; 4];
    while input.read(&mut size[..1])? != 0 {
        input.read_exact(&mut size[1..])?;
        let size = u32::from_le_bytes(size);
        let flag = if reducing { size & pipe::REDUCING } else { 0 };
        let bytes = pipe::frame(input, size ^ flag, 1..=pipe::REQUEST)?;
        let mut store = fresh(engine)?;
        // Wasmtime charges one unit per u8 before allocating the result.
        // Take the owned copy before the guest's post-return frees it.
        store.set_hostcall_fuel(pipe::REPLY);
        let data = match &pre {
            Pane::Drawing(p) => p.instantiate(&mut store)?.call_draw(&mut store, &bytes)?,
            Pane::Reducing(p) => {
                let guest = p.instantiate(&mut store)?;
                if flag != 0 {
                    guest.call_reduce(&mut store, &bytes)?
                } else {
                    guest.call_draw(&mut store, &bytes)?
                }
            }
        };
        if !(1..=pipe::REPLY).contains(&data.len()) {
            return Err("bad drawing length".into());
        }
        output.write_all(&u32::try_from(data.len())?.to_le_bytes())?;
        output.write_all(&data)?;
        output.flush()?;
    }
    Ok(())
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
    let size = u32::from_le_bytes(size);
    let mode = size & (pipe::DRAWING | pipe::REDUCING);
    if mode == (pipe::DRAWING | pipe::REDUCING) {
        return Err("bad mode".into());
    }
    let bytes = pipe::frame(&mut input, size ^ mode, 1..=pipe::COMPONENT)?;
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
    let pre = linker.instantiate_pre(&component)?;
    if mode != 0 {
        let pane = if mode == pipe::REDUCING {
            Pane::Reducing(ReducingPre::new(pre)?)
        } else {
            Pane::Drawing(DrawingPre::new(pre)?)
        };
        return drawings(&engine, pane, &mut input, &mut output);
    }
    let pre = HighlightPre::new(pre)?;
    output.write_all(b"R")?;
    output.flush()?;
    let mut tag = [0];
    while input.read(&mut tag)? != 0 {
        let [flags] = tag;
        if flags > 3 {
            return Err("bad flags".into());
        }
        let mut length = [0; 4];
        input.read_exact(&mut length)?;
        let bytes = pipe::frame(&mut input, u32::from_le_bytes(length), 0..=(256 << 10) - 5)?;
        let text = String::from_utf8(bytes)?;
        let mut store = fresh(&engine)?;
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

fn stop(code: i32) -> ! {
    // Never allocate, format diagnostics or acquire stream locks here.
    #[cfg(unix)]
    unsafe {
        libc::_exit(code)
    }
    #[cfg(windows)]
    sandbox::stop(code)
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
