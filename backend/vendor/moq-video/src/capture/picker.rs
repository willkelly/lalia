//! The system picker belongs to the application. A request owns it from
//! presentation until either the opening future or the stream is dropped.
//! No native object has to cross that boundary.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;

use super::{FrameChannel, Stream};
use crate::{Error, FrameRate, Surface};

#[cfg(target_os = "macos")]
mod apple;
mod audio;

pub use audio::{Application, AudioChange, AudioTime, Pcm, Sound};

#[cfg(target_os = "macos")]
pub fn sound_changed(id: u64) {
	apple::advance(id, None);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
	Window,
	Display,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
	Cancelled,
	Ended,
	Picker,
	Stream,
}

type Answer = Result<(u32, u32), Refusal>;

/// Each replacement filter has its own output. Even a late callback of
/// exactly the right size belongs to the old output.
enum Phase {
	Choosing,
	Starting(Kind, Option<Surface>),
	Sharing(Kind),
	Ended(Refusal),
}

struct State {
	phase: Phase,
	generation: u64,
	// A new choice can wait for the installed stream's busy operation.
	installed: Option<u64>,
	answer: Option<oneshot::Sender<Answer>>,
	audio: audio::Audio,
	#[cfg(target_os = "macos")]
	native: bool,
}

/// A callback destination for one presentation, never reused. Holding
/// this handle does not keep the request or its native stream open.
#[derive(Clone)]
pub struct Attempt {
	id: u64,
	state: Arc<Mutex<State>>,
	frames: Arc<FrameChannel>,
}

impl Attempt {
	pub fn id(&self) -> u64 {
		self.id
	}

	pub fn active(&self) -> bool {
		!matches!(self.state.lock().unwrap().phase, Phase::Ended(_))
	}

	pub fn choosing(&self) -> bool {
		matches!(self.state.lock().unwrap().phase, Phase::Choosing)
	}

	pub fn chosen(&self, kind: Kind) -> Option<u64> {
		let mut state = self.state.lock().unwrap();
		if !matches!(state.phase, Phase::Choosing) {
			return None;
		}
		state.phase = Phase::Starting(kind, None);
		state.generation = 1;
		Some(state.generation)
	}

	pub fn repick(&self, kind: Kind) -> Option<u64> {
		let mut state = self.state.lock().unwrap();
		let current = match state.phase {
			Phase::Starting(kind, _) | Phase::Sharing(kind) => kind,
			Phase::Choosing | Phase::Ended(_) => return None,
		};
		if kind != current {
			self.finish(&mut state, Refusal::Ended);
			return None;
		}
		// A second answer can overtake the first start. Discard its
		// pending picture, keeping the opening sender for the latest one.
		state.audio.clear();
		self.frames.forget();
		state.generation += 1;
		state.phase = Phase::Starting(kind, None);
		Some(state.generation)
	}

	pub fn install(&self, generation: u64) -> bool {
		let mut state = self.state.lock().unwrap();
		if generation != state.generation || !matches!(state.phase, Phase::Starting(..)) {
			return false;
		}
		state.installed = Some(generation);
		true
	}

	pub fn started(&self, generation: u64, width: u32, height: u32) -> bool {
		let mut state = self.state.lock().unwrap();
		if generation != state.generation {
			return false;
		}
		let Phase::Starting(kind, ref mut pending) = state.phase else {
			return false;
		};
		if let Some(surface) = pending.take() {
			self.frames.push(surface);
		}
		state.phase = Phase::Sharing(kind);
		state.audio.publish();
		if let Some(answer) = state.answer.take() {
			let _ = answer.send(Ok((width, height)));
		}
		true
	}

	/// Pictures already taken for encoding may drain, but a withdrawn,
	/// replaced or stopped selection cannot send a new capture.
	pub fn picture(&self, generation: u64, surface: Surface) {
		let mut state = self.state.lock().unwrap();
		if generation == state.generation {
			let sharing = matches!(state.phase, Phase::Sharing(_));
			state.audio.resume(sharing);
			match &mut state.phase {
				Phase::Starting(_, pending) => *pending = Some(surface),
				Phase::Sharing(_) => self.frames.push(surface),
				Phase::Choosing | Phase::Ended(_) => {}
			}
		}
	}

	/// A blank or suspended window is still shared, but the last surface
	/// must no longer be repeated. Only a new complete picture resumes it.
	pub fn blank(&self, generation: u64) {
		let mut state = self.state.lock().unwrap();
		if generation == state.generation {
			state.audio.pause();
			if let Phase::Starting(_, pending) = &mut state.phase {
				*pending = None;
			}
			self.frames.forget();
		}
	}

	pub fn cancelled(&self) {
		let mut state = self.state.lock().unwrap();
		if matches!(state.phase, Phase::Choosing) {
			self.finish(&mut state, Refusal::Cancelled);
		}
	}

	/// Sleep is terminal, even while choosing or waiting for a start.
	pub fn sleep(&self) {
		self.finish(&mut self.state.lock().unwrap(), Refusal::Ended);
	}

	pub fn inactive(&self, generation: u64) {
		let mut state = self.state.lock().unwrap();
		if state.generation == generation
			&& matches!(state.phase, Phase::Starting(Kind::Window, _) | Phase::Sharing(Kind::Window))
		{
			self.finish(&mut state, Refusal::Ended);
		}
	}

	pub fn failed(&self, stage: u32, code: i64) {
		let mut state = self.state.lock().unwrap();
		if matches!(state.phase, Phase::Choosing) {
			tracing::warn!(stage, code, "picker");
			self.finish(&mut state, Refusal::Picker);
		}
	}

	/// The person's Stop also cancels any choice waiting to replace this stream.
	pub fn user_stopped(&self, generation: u64) {
		let mut state = self.state.lock().unwrap();
		if state.installed == Some(generation) {
			self.finish(&mut state, Refusal::Ended);
		}
	}

	pub fn ended(&self, generation: u64) {
		let mut state = self.state.lock().unwrap();
		if generation != 0 && generation == state.generation {
			self.finish(&mut state, Refusal::Ended);
		}
	}

	pub fn stream_failed(&self, generation: u64, stage: u32, code: i64) {
		let mut state = self.state.lock().unwrap();
		if generation != 0 && generation == state.generation && !matches!(state.phase, Phase::Ended(_)) {
			tracing::warn!(stage, code, "capture");
			self.finish(&mut state, Refusal::Stream);
		}
	}

	fn finish(&self, state: &mut State, why: Refusal) {
		if matches!(state.phase, Phase::Ended(_)) {
			return;
		}
		state.phase = Phase::Ended(why);
		state.audio.clear();
		// A blocked picture consumer must not keep a retired native stream
		// capturing while the worker waits to notice the end.
		#[cfg(target_os = "macos")]
		if state.native {
			apple::retire(self.id);
		}
		self.frames.forget();
		if let Some(answer) = state.answer.take() {
			let _ = answer.send(Err(why));
		}
		if why == Refusal::Stream {
			self.frames.fail(Error::Codec("macOS stopped sending pictures".into()));
		} else {
			self.frames.close();
		}
	}
}

struct Owner {
	attempt: Attempt,
	#[cfg(target_os = "macos")]
	_sleep: Option<apple::Sleep>,
}

impl Drop for Owner {
	fn drop(&mut self) {
		let attempt = &self.attempt;
		attempt.finish(&mut attempt.state.lock().unwrap(), Refusal::Ended);
	}
}

pub struct Request {
	owner: Owner,
	answer: oneshot::Receiver<Answer>,
	rate: FrameRate,
}

impl Request {
	/// Run the same opening, frame and cancellation paths with callbacks
	/// supplied by the caller. This never activates the shared picker.
	pub fn simulated(rate: FrameRate) -> (Self, Attempt) {
		Self::prepare(rate)
	}

	fn prepare(rate: FrameRate) -> (Self, Attempt) {
		static NEXT: AtomicU64 = AtomicU64::new(1);
		let (send, answer) = oneshot::channel();
		let attempt = Attempt {
			id: NEXT.fetch_add(1, Ordering::Relaxed),
			state: Arc::new(Mutex::new(State {
				phase: Phase::Choosing,
				generation: 0,
				installed: None,
				answer: Some(send),
				audio: audio::Audio::default(),
				#[cfg(target_os = "macos")]
				native: false,
			})),
			frames: FrameChannel::repeating(rate.interval()),
		};
		let owner = Owner {
			attempt: attempt.clone(),
			#[cfg(target_os = "macos")]
			_sleep: None,
		};
		(Self { owner, answer, rate }, attempt)
	}

	#[cfg(target_os = "macos")]
	pub fn present(rate: FrameRate) -> Self {
		Self::prepare(rate).0.show()
	}

	/// The caller keeps a handle to the same, newly created selection.
	#[cfg(target_os = "macos")]
	pub fn present_with_sound<S: Sound + 'static, T>(rate: FrameRate, make: impl FnOnce(u64) -> (S, T)) -> (Self, T) {
		let (request, attempt) = Self::prepare(rate);
		let (source, handle) = make(attempt.id());
		(request.with_sound(source).show(), handle)
	}

	#[cfg(target_os = "macos")]
	fn show(mut self) -> Self {
		self.owner.attempt.state.lock().unwrap().native = true;
		self.owner._sleep = Some(apple::Sleep::observe(self.owner.attempt.clone()));
		apple::present(self.owner.attempt.clone(), self.rate);
		self
	}

	/// Do not wait for a first picture: even a hidden window can open.
	pub async fn open(self) -> Result<Stream, Refusal> {
		let (width, height) = self.answer.await.map_err(|_| Refusal::Ended)??;
		let attempt = &self.owner.attempt;
		if let Phase::Ended(why) = attempt.state.lock().unwrap().phase {
			return Err(why);
		}
		Ok(Stream::new(
			attempt.frames.clone(), width, height, Some(self.rate), "picker".into(), None, Box::new(self.owner),
		))
	}
}
