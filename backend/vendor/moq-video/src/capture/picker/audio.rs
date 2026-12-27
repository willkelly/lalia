//! The filter is the only authority for what to capture. Metadata can
//! disqualify a filter, never supply a substitute filter or a process tap.
use super::{Attempt, Kind, Phase, Request};

/// Only the picker produces selections; the caller chooses whether to hear
/// each one. Calls must return promptly and must not reenter the picker.
pub trait Sound: Send + Sync {
	fn replace(&self, name: Option<&str>);
	fn wanted(&self) -> Option<u64>;
	fn push(&self, id: u64, pairs: &[[f32; 2]]);
	fn fail(&self, id: u64);
}

impl Request {
	pub fn with_sound(self, sound: impl Sound + 'static) -> Self {
		self.owner.attempt.state.lock().unwrap().audio.sink = Some(Box::new(sound));
		self
	}
}

/// Used only while inspecting a single window on macOS 15.2 or newer.
pub struct Application {
	pub pid: i32,
	pub bundle: String,
	pub name: String,
}

impl Application {
	/// The window count and owningApplication are required independently
	/// of includedApplications, which can be empty for a window filter.
	pub fn verified(self, ours: &str, pid: u32, windows: usize, apps: &[Application]) -> Option<String> {
		let bundle = self.bundle.trim();
		let name = self.name.trim();
		if windows != 1
			|| self.pid <= 0
			|| u32::try_from(self.pid).ok()? == pid
			|| ours.is_empty()
			|| bundle.is_empty()
			|| bundle.eq_ignore_ascii_case(ours)
			|| name.is_empty()
			|| name.chars().any(char::is_control)
			|| apps.len() > 1
			|| apps.first().is_some_and(|app| app.pid != self.pid || app.bundle != self.bundle)
		{
			return None;
		}
		Some(name.to_owned())
	}
}

/// Numeric time on this SCStream's synchronization clock.
#[derive(Clone, Copy)]
pub struct AudioTime {
	pub ticks: i64,
	pub scale: i32,
	pub epoch: i64,
}

impl AudioTime {
	fn since(self, start: Self) -> bool {
		self.scale > 0 && start.scale > 0 && self.epoch == start.epoch
			&& i128::from(self.ticks) * i128::from(start.scale) >= i128::from(start.ticks) * i128::from(self.scale)
	}
}

/// The two native-endian packed float layouts supplied by ScreenCaptureKit.
pub enum Pcm<'a> {
	Interleaved(&'a [f32]),
	Planar(&'a [f32], &'a [f32]),
}

impl Pcm<'_> {
	pub fn stereo(self, frames: usize) -> Option<Vec<[f32; 2]>> {
		if !(1..=4800).contains(&frames) {
			return None;
		}
		match self {
			Self::Interleaved(all) if all.len() == 2 * frames => Some(all.chunks_exact(2).map(|p| [p[0], p[1]]).collect()),
			Self::Planar(left, right) if left.len() == frames && right.len() == frames => {
				Some(left.iter().zip(right).map(|(&l, &r)| [l, r]).collect())
			}
			_ => None,
		}
	}
}

#[derive(Default)]
pub(super) struct Audio {
	sink: Option<Box<dyn Sound>>,
	name: Option<String>,
	paused: bool,
	enabled: Option<(u64, AudioTime)>,
}

impl Audio {
	pub(super) fn publish(&self) {
		if !self.paused && let (Some(sink), Some(name)) = (&self.sink, &self.name) {
			sink.replace(Some(name));
		}
	}

	pub(super) fn pause(&mut self) {
		if !self.paused && self.name.is_some() {
			self.paused = true;
			self.enabled = None;
			if let Some(sink) = &self.sink {
				sink.replace(None);
			}
		}
	}

	pub(super) fn resume(&mut self, sharing: bool) {
		if self.paused {
			self.paused = false;
			if sharing {
				self.publish();
			}
		}
	}

	pub(super) fn clear(&mut self) {
		self.pause();
		self.paused = false;
		self.name = None;
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioChange {
	Enable(u64),
	Disable,
	Keep,
}

impl Attempt {
	/// Call before installing the stream output. A superseded start cannot
	/// supply metadata to its replacement, even for the same app.
	pub fn owner(&self, generation: u64, name: String) {
		let mut state = self.state.lock().unwrap();
		if state.generation == generation && matches!(state.phase, Phase::Starting(Kind::Window, _)) {
			state.audio.name = Some(name);
		}
	}

	pub fn audio_change(&self, generation: u64, installed: Option<u64>) -> AudioChange {
		let state = self.state.lock().unwrap();
		let audio = &state.audio;
		let wanted = if state.generation == generation && matches!(state.phase, Phase::Sharing(Kind::Window))
			&& !audio.paused && audio.name.is_some()
		{
			audio.sink.as_ref().and_then(|sink| sink.wanted())
		} else {
			None
		};
		match (installed, wanted) {
			(Some(old), Some(new)) if old == new => AudioChange::Keep,
			(Some(_), _) => AudioChange::Disable,
			(None, Some(new)) => AudioChange::Enable(new),
			(None, None) => AudioChange::Keep,
		}
	}

	pub fn audio_started(&self, generation: u64, id: u64, at: AudioTime) {
		let mut state = self.state.lock().unwrap();
		if state.generation == generation && state.audio.sink.as_ref().and_then(|s| s.wanted()) == Some(id) {
			state.audio.enabled = Some((id, at));
		}
	}

	pub fn accepts_audio(&self, generation: u64, id: u64, at: AudioTime) -> bool {
		let state = self.state.lock().unwrap();
		state.generation == generation && state.audio.enabled.is_some_and(|(current, start)| id == current && at.since(start))
			&& state.audio.sink.as_ref().and_then(|s| s.wanted()) == Some(id)
	}

	pub fn samples(&self, generation: u64, id: u64, at: AudioTime, pairs: &[[f32; 2]]) {
		let state = self.state.lock().unwrap();
		if state.generation == generation && state.audio.enabled.is_some_and(|(current, start)| id == current && at.since(start))
			&& let Some(sink) = &state.audio.sink
		{
			// The sink checks the id again under the revocation lock.
			sink.push(id, pairs);
		}
	}

	pub fn audio_failed(&self, generation: u64, id: u64) {
		let state = self.state.lock().unwrap();
		if state.generation == generation && let Some(sink) = &state.audio.sink {
			sink.fail(id);
		}
	}
}
