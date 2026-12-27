//! The strong noise suppression for the sound worker. One thread reads the
//! model, because that takes seconds; everything else is on the worker's.
use super::{
    Block, Noise, State, Strong,
    deep::{Deep, Files, Model},
};
use crate::BLOCK;
use std::{
    ffi::{CStr, c_char},
    path::{Path, PathBuf},
    sync::{
        Mutex, PoisonError,
        mpsc::{Receiver, TryRecvError, channel},
    },
};

type Clock = extern "C" fn() -> i64;

struct Timed {
    deep: Deep,
    now: Clock,
}

impl Strong for Timed {
    fn run(&mut self, input: &Block, output: &mut Block) -> Option<u32> {
        let start = (self.now)();
        self.deep.run(input, output).ok()?;
        let elapsed = (self.now)().saturating_sub(start);
        Some(u32::try_from(elapsed).unwrap_or(u32::MAX))
    }
    fn hush(&mut self) {
        self.deep.hush();
    }
}

struct Native {
    noise: Noise<Timed>,
    now: Clock,
    folder: Option<PathBuf>,
    reading: Option<Receiver<Model>>,
}

/// The model and its folder, kept from the first call on: the next one has the
/// strong noise suppression from its first word. What it learns of a room stays
/// with each call.
static KEPT: Mutex<Option<(PathBuf, Model)>> = Mutex::new(None);

/// If it fails, nothing comes and the channel ends.
fn read(folder: Option<&Path>) -> Receiver<Model> {
    let (send, model) = channel();
    let Some(folder) = folder.map(Path::to_owned) else {
        return model;
    };
    std::thread::spawn(move || {
        // Whoever comes second waits here and does not read it again.
        let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.as_ref().is_none_or(|(of, _)| *of != folder) {
            *kept = Some((folder.clone(), load(&folder)?));
        }
        send.send(kept.as_ref()?.1.clone()).ok()
    });
    model
}

fn load(folder: &Path) -> Option<Model> {
    let part = |name| std::fs::read(folder.join(name)).ok();
    let model = Model::read(&Files {
        encoder: &part("enc.onnx")?,
        bands: &part("erb_dec.onnx")?,
        filter: &part("df_dec.onnx")?,
    })
    .ok()?;
    // The first block takes long, so it is not one of the microphone.
    let mut first = Deep::new(&model).ok()?;
    first.run(&[0.01; BLOCK], &mut [0.; BLOCK]).ok()?;
    Some(model)
}

impl Native {
    /// The model comes, or nothing does.
    fn arrive(&mut self) {
        if self.noise.wished && self.noise.state() == State::Loading {
            let Some(reading) = &self.reading else {
                self.reading = Some(read(self.folder.as_deref()));
                return;
            };
            match reading.try_recv() {
                Ok(model) => {
                    let now = self.now;
                    self.noise
                        .loaded(Deep::new(&model).ok().map(|deep| Timed { deep, now }));
                }
                Err(TryRecvError::Disconnected) => self.noise.loaded(None),
                Err(TryRecvError::Empty) => {}
            }
            if self.noise.state() != State::Loading {
                self.reading = None;
            }
        }
    }

    fn turn(&mut self, on: bool) {
        self.noise.turn(on);
        self.arrive();
    }

    fn run(&mut self, on: bool, input: &Block, light: &Block, sure: f32, output: &mut Block) {
        self.arrive();
        self.noise
            .run(on && self.noise.wished, input, light, sure, output);
    }
}

/// Null asks for the bundled model. Keep native paths even on Windows.
#[unsafe(no_mangle)]
unsafe extern "C" fn lalia_noise_create(folder: *const c_char, now: Clock) -> Box<Native> {
    let folder = if folder.is_null() {
        std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.join("data").join("noise")))
    } else {
        // SAFETY: the caller lends a string that ends with a zero.
        path(unsafe { CStr::from_ptr(folder) })
    };
    Box::new(Native {
        // A caller without switches wants Strong on the first block. The
        // worker tells us its choice before that. Do no work until then.
        noise: Noise {
            wished: true,
            ..Noise::default()
        },
        now,
        reading: None,
        folder,
    })
}

#[cfg(unix)]
fn path(name: &CStr) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    Some(std::ffi::OsStr::from_bytes(name.to_bytes()).into())
}

/// Its paths are no bytes. The worker gives them as UTF-8.
#[cfg(windows)]
fn path(name: &CStr) -> Option<PathBuf> {
    name.to_str().ok().map(PathBuf::from)
}

#[unsafe(no_mangle)]
extern "C" fn lalia_noise_destroy(noise: Option<Box<Native>>) {
    drop(noise);
}

#[unsafe(no_mangle)]
extern "C" fn lalia_noise_run(
    noise: &mut Native,
    on: bool,
    input: &Block,
    light: &Block,
    sure: f32,
    output: &mut Block,
) {
    noise.run(on, input, light, sure, output);
}

#[unsafe(no_mangle)]
extern "C" fn lalia_noise_turn(noise: &mut Native, on: bool) {
    noise.turn(on);
}

#[unsafe(no_mangle)]
extern "C" fn lalia_noise_pause(noise: &mut Native) {
    noise.noise.pause();
}

#[unsafe(no_mangle)]
extern "C" fn lalia_noise_state(noise: &Native) -> State {
    noise.noise.state()
}

#[cfg(windows)]
#[unsafe(no_mangle)]
extern "C" fn lalia_noise_heard(noise: &Native) -> bool {
    noise.noise.heard
}

#[unsafe(no_mangle)]
extern "C" fn lalia_noise_slowest(noise: &Native, us: &mut [u32; 4]) {
    *us = noise.noise.slowest();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A worker may choose Simple before the first block. Neither the
    /// switch nor a block may even start reading the model.
    #[test]
    fn off_and_on_tries_again_without_a_microphone() {
        extern "C" fn now() -> i64 {
            0
        }
        let folder = c"/there is no model here";
        // SAFETY: the static C string is terminated and lives past this call.
        let mut native = unsafe { lalia_noise_create(folder.as_ptr(), now) };
        assert!(native.reading.is_none());
        native.turn(false);
        let light = [0.25; BLOCK];
        let mut out = [0.; BLOCK];
        for on in [true, false, true] {
            native.run(on, &[0.; BLOCK], &light, 1., &mut out);
            assert_eq!(out, light);
            assert!(native.reading.is_none());
        }
        native.turn(true);
        for _ in 0..3 {
            while native.noise.state() == State::Loading {
                native.arrive();
                std::thread::yield_now();
            }
            assert_eq!(native.noise.state(), State::Broken);
            native.turn(true);
            assert_eq!(native.noise.state(), State::Broken, "nobody switched");
            native.turn(false);
            assert_eq!(native.noise.state(), State::Broken, "only off");
            native.turn(true);
            assert_eq!(native.noise.state(), State::Loading, "off and on");
        }
    }
}
