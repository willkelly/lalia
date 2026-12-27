//! One system picker in the app's main queue. Each selection owns its own
//! stream and video output, including when Control Center replaces a source.
use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, Message, class, define_class, msg_send};
use objc2_core_foundation::{CFDictionary, CGRect};
use objc2_core_graphics::CGRectMakeWithDictionaryRepresentation;
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
use objc2_foundation::{
	NSArray, NSBundle, NSDictionary, NSError, NSNotification, NSNotificationCenter, NSNumber, NSObject, NSObjectProtocol, NSString,
};
use objc2_screen_capture_kit::{
	SCContentFilter, SCContentSharingPicker as Picker, SCContentSharingPickerConfiguration as Configuration,
	SCContentSharingPickerMode as Mode, SCContentSharingPickerObserver, SCFrameStatus, SCShareableContentStyle,
	SCRunningApplication, SCStream, SCStreamConfiguration, SCStreamDelegate, SCStreamErrorCode as Code, SCStreamErrorDomain,
	SCStreamFrameInfoScreenRect, SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType,
};

use super::super::surface::surface_frame;
use super::{Application, Attempt, AudioChange, Kind};
use crate::FrameRate;

mod sound;

// Only numbers cross the error boundary. An NSError description can name the source.
const PICKER: u32 = 1;
const FILTER: u32 = 2;
const OUTPUT: u32 = 3;
const START: u32 = 4;
const STREAM: u32 = 5;
const RESIZE: u32 = 6;
const AUDIO: u32 = 7;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
	static NSWorkspaceWillSleepNotification: &'static NSString;
}

/// Register before dispatching presentation, including for a request
/// that hasn't reached the main queue. The token lives with the request.
pub(super) struct Sleep {
	center: Retained<NSNotificationCenter>,
	token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

// SAFETY: the opaque token is only passed back to the thread-safe center.
// The block owns an Attempt and never touches the picker off the main queue.
unsafe impl Send for Sleep {}

impl Sleep {
	pub(super) fn observe(attempt: Attempt) -> Self {
		let sleep = RcBlock::new(move |_: NonNull<NSNotification>| {
			attempt.sleep();
			let id = attempt.id();
			// Close native capture here too when delivered on the main
			// thread, unless AppKit reentered a picker operation.
			if MainThreadMarker::new().is_some()
				&& let Some(old) = OWNER.with(|slot| {
					slot.try_borrow_mut().ok()?.take_if(|owner| owner.attempt().id() == id)
				})
			{
				drop(old);
			}
		});
		// SAFETY: NSWorkspace's shared workspace and notification center
		// are available to background threads. Nil queue means synchronous
		// delivery; the center copies the block until removal.
		unsafe {
			let workspace: Retained<AnyObject> = msg_send![class!(NSWorkspace), sharedWorkspace];
			let center: Retained<NSNotificationCenter> = msg_send![&*workspace, notificationCenter];
			let token = center.addObserverForName_object_queue_usingBlock(
				Some(NSWorkspaceWillSleepNotification), None, None, &sleep,
			);
			Self { center, token }
		}
	}
}

impl Drop for Sleep {
	fn drop(&mut self) {
		unsafe { self.center.removeObserver((*self.token).as_ref()) };
	}
}

thread_local! {
	static OWNER: RefCell<Option<Owner>> = const { RefCell::new(None) };
	static LAST_PRESENTED: Cell<u64> = const { Cell::new(0) };
}

struct Owner {
	observer: Retained<Observer>,
	rate: FrameRate,
	capture: Option<Capture>,
}

impl Owner {
	fn attempt(&self) -> &Attempt {
		&self.observer.ivars().attempt
	}
}

impl Drop for Owner {
	fn drop(&mut self) {
		// Only the main queue installs or removes an owner. Remove it before
		// activating another, even when the old retire hasn't arrived yet.
		unsafe {
			let picker = Picker::sharedPicker();
			picker.removeObserver(ProtocolObject::from_ref(&*self.observer));
			picker.setActive(false);
		}
	}
}

pub(super) fn present(attempt: Attempt, rate: FrameRate) {
	// Two workers can submit to the main queue in the opposite order to
	// their requests. A superseded presentation must never take ownership.
	DispatchQueue::main().exec_async(move || {
		OWNER.with_borrow_mut(|slot| {
			if !attempt.active() || !attempt.choosing() {
				return;
			}
			let id = attempt.id();
			if id < LAST_PRESENTED.get() {
				attempt.cancelled();
				return;
			}
			if let Some(old) = slot {
				if old.attempt().id() == id {
					return;
				}
				// A pick on another queue can move Choosing to Starting.
				let _choices = old.observer.ivars().choices.lock().unwrap();
				if old.attempt().active() {
					if !old.attempt().choosing() {
						attempt.cancelled();
						return;
					}
					old.attempt().cancelled();
				}
			}
			drop(slot.take());
			let this = Observer::alloc().set_ivars(Arc::new(PickerState {
				attempt,
				choices: Mutex::default(),
			}));
			// SAFETY: the observer lives in OWNER until removed. Observer
			// callbacks never access OWNER synchronously.
			unsafe {
				let observer: Retained<Observer> = msg_send![super(this), init];
				let picker = Picker::sharedPicker();
				let config: Retained<Configuration> = Configuration::new();
				config.setAllowedPickerModes(Mode::SingleWindow | Mode::SingleDisplay);
				config.setAllowsChangingSelectedContent(true);
				picker.setDefaultConfiguration(&config);
				if !observer.ivars().attempt.active() || !observer.ivars().attempt.choosing() {
					return;
				}
				picker.addObserver(ProtocolObject::from_ref(&*observer));
				picker.setActive(true);
				LAST_PRESENTED.set(id);
				*slot = Some(Owner {
					observer,
					rate,
					capture: None,
				});
				picker.present();
			}
		});
	});
}

pub(super) fn retire(id: u64) {
	DispatchQueue::main().exec_async(move || {
		OWNER.with_borrow_mut(|slot| drop(slot.take_if(|owner| owner.attempt().id() == id)));
	});
}

fn deliver(id: u64, action: impl FnOnce(&mut Owner) + Send + 'static) {
	DispatchQueue::main().exec_async(move || {
		OWNER.with_borrow_mut(|slot| {
			if let Some(owner) = slot
				&& owner.attempt().id() == id
				&& owner.attempt().active()
			{
				action(owner);
			}
		});
	});
}

define_class!(
	#[unsafe(super(NSObject))]
	#[name = "LaliaSharingPickerObserver"]
	#[ivars = Arc<PickerState>]
	struct Observer;

	unsafe impl NSObjectProtocol for Observer {}

	unsafe impl SCContentSharingPickerObserver for Observer {
		#[unsafe(method(contentSharingPicker:didCancelForStream:))]
		unsafe fn cancel(&self, _picker: &Picker, stream: Option<&SCStream>) {
			// Cancelling a replacement leaves the original stream alone.
			let attempt = &self.ivars().attempt;
			if stream.is_none() && attempt.choosing() {
				attempt.cancelled();
			}
		}

		#[unsafe(method(contentSharingPickerStartDidFailWithError:))]
		unsafe fn failed(&self, error: &NSError) {
			let attempt = &self.ivars().attempt;
			if attempt.choosing() {
				attempt.failed(PICKER, error.code() as i64);
			}
		}

		#[unsafe(method(contentSharingPicker:didUpdateWithFilter:forStream:))]
		unsafe fn picked(&self, _picker: &Picker, filter: &SCContentFilter, stream: Option<&SCStream>) {
			self.ivars().select(filter, stream);
		}
	}
);

struct PickerState {
	attempt: Attempt,
	choices: Mutex<Choices>,
}

#[derive(Default)]
struct Choices {
	stream: Option<Retained<SCStream>>,
	replacing: Option<Retained<SCStream>>,
	pending: Option<Retained<SCContentFilter>>,
	generation: Option<u64>,
}

// SAFETY: the picker hands off a completed filter to the main queue. The
// retained streams here are only compared for identity, never messaged.
unsafe impl Send for Choices {}

impl PickerState {
	fn select(&self, filter: &SCContentFilter, stream: Option<&SCStream>) {
		let attempt = &self.attempt;
		let mut choices = self.choices.lock().unwrap();
		match stream {
			None if attempt.choosing() => {}
			Some(s)
				if choices.stream.as_deref().is_some_and(|current| std::ptr::eq(current, s))
					|| choices.replacing.as_deref().is_some_and(|old| std::ptr::eq(old, s)) => {}
			_ => return,
		}
		let kind = match unsafe { filter.style() } {
			SCShareableContentStyle::Window => Kind::Window,
			SCShareableContentStyle::Display => Kind::Display,
			other => {
				if let Some(generation) = choices.generation {
					attempt.stream_failed(generation, FILTER, other.0 as i64);
				} else {
					attempt.failed(FILTER, other.0 as i64);
				}
				return;
			}
		};
		// Close the frame gate at receipt, before dispatching to main. Only
		// the latest generation can publish pictures or complete a start.
		let generation = match stream {
			None => attempt.chosen(kind),
			Some(_) => attempt.repick(kind),
		};
		if let Some(generation) = generation {
			// While B starts, the picker may still name A when choosing C.
			// Keep A's identity only; its output can never become current again.
			choices.replacing = stream.map(Message::retain);
			choices.generation = Some(generation);
			if choices.pending.replace(filter.retain()).is_none() {
				advance(attempt.id(), None);
			}
		}
	}
}

struct Capture {
	stream: Retained<SCStream>,
	output: Retained<Output>,
	queue: DispatchRetained<DispatchQueue>,
	size: (u32, u32),
	busy: bool,
	audio: Option<Retained<sound::Output>>,
}

impl Drop for Capture {
	fn drop(&mut self) {
		// The start completion also stops a stream that only starts after this.
		unsafe { self.stream.stopCaptureWithCompletionHandler(None) };
	}
}

fn configuration((width, height): (u32, u32), rate: FrameRate, audio: bool) -> Retained<SCStreamConfiguration> {
	// SAFETY: even dimensions for NV12, a positive CMTime timescale and
	// stereo at 48 kHz. No microphone output; it is off by default on 15+.
	unsafe {
		let config = SCStreamConfiguration::new();
		config.setWidth(width as usize);
		config.setHeight(height as usize);
		config.setPixelFormat(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
		config.setExcludesCurrentProcessAudio(true);
		config.setSampleRate(48_000);
		config.setChannelCount(2);
		config.setCapturesAudio(audio);
		config.setShowsCursor(true);
		config.setScalesToFit(true);
		config.setIgnoreShadowsSingleWindow(true);
		let interval = match i32::try_from(rate.numerator()) {
			Ok(scale) => CMTime::new(i64::from(rate.denominator()), scale),
			Err(_) => CMTime::new(1, rate.numerator().div_ceil(rate.denominator()) as i32),
		};
		config.setMinimumFrameInterval(interval);
		config
	}
}

fn application(app: &SCRunningApplication) -> Application {
	unsafe {
		Application {
			pid: app.processID(),
			bundle: app.bundleIdentifier().to_string(),
			name: app.applicationName().to_string(),
		}
	}
}

fn owner(filter: &SCContentFilter) -> Option<String> {
	// SAFETY: access only the exact completed filter from SingleWindow.
	// Geometry and style alone on earlier systems cannot identify an app.
	if !objc2::available!(macos = 15.2) || unsafe { filter.style() } != SCShareableContentStyle::Window {
		return None;
	}
	let ours = NSBundle::mainBundle().bundleIdentifier()?.to_string();
	unsafe {
		let windows = filter.includedWindows();
		let apps = filter.includedApplications();
		if windows.count() != 1 || apps.count() > 1 {
			return None;
		}
		let app = windows.firstObject()?.owningApplication()?;
		let owner = application(&app);
		let included = apps.firstObject().map(|app| application(&app));
		owner.verified(&ours, std::process::id(), windows.count(), included.as_slice())
	}
}

impl Capture {
	fn start(state: Arc<PickerState>, generation: u64, filter: &SCContentFilter, rate: FrameRate) -> Option<Self> {
		let attempt = &state.attempt;
		let (width, height) = dimensions(unsafe { filter.contentRect() }).unwrap_or((1280, 720));
		let size = (width, height);
		let config = configuration(size, rate, false);
		if let Some(name) = owner(filter) {
			attempt.owner(generation, name);
		}
		let this = Output::alloc().set_ivars(Frames {
			attempt: attempt.clone(),
			generation,
			wanted: AtomicU64::new(pack(size)),
		});
		let output: Retained<Output> = unsafe { msg_send![super(this), init] };
		let queue = DispatchQueue::new("org.lalia.screen", None);
		// SAFETY: the filter is the picker's exact selection. Capture retains
		// the delegate and its serial sample queue for this stream's lifetime.
		let stream = unsafe {
			let delegate = ProtocolObject::from_ref(&*output);
			SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), filter, &config, Some(delegate))
		};
		let added = unsafe {
			let destination = ProtocolObject::from_ref(&*output);
			stream.addStreamOutput_type_sampleHandlerQueue_error(destination, SCStreamOutputType::Screen, Some(&queue))
		};
		if let Err(error) = added {
			attempt.stream_failed(generation, OUTPUT, error.code() as i64);
			return None;
		}
		{
			let mut choices = state.choices.lock().unwrap();
			if choices.generation != Some(generation) || !attempt.install(generation) {
				return None;
			}
			choices.stream = Some(stream.clone());
		}
		let starting = stream.clone();
		let complete = RcBlock::new(move |error: *mut NSError| {
			let attempt = &state.attempt;
			// SAFETY: ScreenCaptureKit supplies a borrowed error or null.
			if let Some(error) = unsafe { error.as_ref() } {
				stopped(attempt, generation, START, error);
			} else {
				let mut choices = state.choices.lock().unwrap();
				if attempt.started(generation, width, height) {
					choices.replacing = None;
				} else if choices.pending.is_none() || !attempt.active() {
					drop(choices);
					// Retirement may have stopped this stream before it started.
					// For a repick, advance drops it before starting its successor.
					unsafe { starting.stopCaptureWithCompletionHandler(None) };
				}
			}
			advance(attempt.id(), Some(generation));
		});
		unsafe { stream.startCaptureWithCompletionHandler(Some(&complete)) };
		Some(Self {
			stream,
			output,
			queue,
			size,
			busy: true,
			audio: None,
		})
	}
}

fn revoked(stage: u32, error: &NSError) -> bool {
	let code = Code(error.code());
	let domain = unsafe { SCStreamErrorDomain };
	*error.domain() == *domain
		&& (matches!(code, Code::UserStopped | Code::SystemStoppedStream | Code::NoCaptureSource)
			|| (stage != START && code == Code::UserDeclined))
}

fn stopped(attempt: &Attempt, generation: u64, stage: u32, error: &NSError) {
	if revoked(stage, error) {
		if Code(error.code()) == Code::UserStopped {
			attempt.user_stopped(generation);
		} else {
			attempt.ended(generation);
		}
	} else {
		attempt.stream_failed(generation, stage, error.code() as i64);
	}
}

// The filter and on-screen rect both use points. As in screencapture.rs,
// capture at logical resolution and round down for 4:2:0 chroma.
fn dimensions(rect: CGRect) -> Option<(u32, u32)> {
	let even = |side: f64| (side as u32) & !1;
	let size = (even(rect.size.width), even(rect.size.height));
	(size.0 != 0 && size.1 != 0).then_some(size)
}

fn pack((width, height): (u32, u32)) -> u64 {
	u64::from(width) << 32 | u64::from(height)
}

struct Frames {
	attempt: Attempt,
	generation: u64,
	wanted: AtomicU64,
}

// Only the completion of a start or configuration update clears busy.
// Reconcile the newest selection first, then sound, then picture size.
pub(super) fn advance(id: u64, ready: Option<u64>) {
	deliver(id, move |owner| {
		if let Some(capture) = &mut owner.capture {
			if let Some(generation) = ready {
				if capture.output.ivars().generation != generation {
					return;
				}
				capture.busy = false;
			} else if capture.busy {
				return;
			}
		}
		let state = owner.observer.ivars();
		let pending = {
			let mut choices = state.choices.lock().unwrap();
			choices.pending.take().zip(choices.generation)
		};
		if let Some((filter, generation)) = pending {
			drop(owner.capture.take());
			owner.capture = Capture::start(state.clone(), generation, &filter, owner.rate);
			return;
		}
		let Some(capture) = &mut owner.capture else { return };
		let frames = capture.output.ivars();
		let generation = frames.generation;
		let attempt = frames.attempt.clone();
		let installed = capture.audio.as_ref().map(|output| output.id());
		let change = attempt.audio_change(generation, installed);
		match change {
			AudioChange::Enable(number) => {
				let output = sound::Output::new(attempt.clone(), generation, number);
				// SAFETY: same serial queue as the video output, so a
				// suspension gates subsequent audio before it is copied.
				let added = unsafe {
					capture.stream.addStreamOutput_type_sampleHandlerQueue_error(
						ProtocolObject::from_ref(&*output), SCStreamOutputType::Audio, Some(&capture.queue),
					)
				};
				if let Err(error) = added {
					tracing::warn!(stage = AUDIO, code = error.code(), "capture");
					attempt.audio_failed(generation, number);
					return;
				}
				capture.audio = Some(output);
			}
			AudioChange::Disable => {
				let Some(output) = capture.audio.take() else { return };
				let removed = unsafe {
					capture.stream.removeStreamOutput_type_error(ProtocolObject::from_ref(&*output), SCStreamOutputType::Audio)
				};
				if let Err(error) = removed {
					stopped(&attempt, generation, AUDIO, &error);
					return;
				}
			}
			AudioChange::Keep => {
				let wanted = frames.wanted.load(Ordering::SeqCst);
				if wanted == pack(capture.size) {
					return;
				}
				capture.size = ((wanted >> 32) as u32, wanted as u32);
			}
		}
		// Off, sleep or a repick may have arrived while attaching the
		// output. Reconcile again without requesting stale audio.
		if capture.audio.is_some()
			&& attempt.audio_change(generation, capture.audio.as_ref().map(|output| output.id())) == AudioChange::Disable
		{
			advance(id, None);
			return;
		}
		capture.busy = true;
		let config = configuration(capture.size, owner.rate, capture.audio.is_some());
		let stream = capture.stream.clone();
		let complete = RcBlock::new(move |error: *mut NSError| {
			let error = unsafe { error.as_ref() };
			match (change, error) {
				(AudioChange::Enable(number), None) => {
					if let Some(at) = sound::now(&stream) {
						attempt.audio_started(generation, number, at);
					} else {
						attempt.audio_failed(generation, number);
					}
				}
				(AudioChange::Enable(number), Some(error)) if !revoked(AUDIO, error) => {
					// Reconciliation detaches this output and explicitly
					// turns audio off before any later enable.
					tracing::warn!(stage = AUDIO, code = error.code(), "capture");
					attempt.audio_failed(generation, number);
				}
				(_, Some(error)) => {
					let stage = if change == AudioChange::Keep { RESIZE } else { AUDIO };
					stopped(&attempt, generation, stage, error);
				}
				(_, None) => {}
			}
			advance(id, Some(generation));
		});
		unsafe { capture.stream.updateConfiguration_completionHandler(&config, Some(&complete)) };
	});
}

define_class!(
	#[unsafe(super(NSObject))]
	#[name = "LaliaSharingOutput"]
	#[ivars = Frames]
	struct Output;

	unsafe impl NSObjectProtocol for Output {}

	unsafe impl SCStreamDelegate for Output {
		#[unsafe(method(streamDidBecomeInactive:))]
		unsafe fn inactive(&self, _stream: &SCStream) {
			let frames = self.ivars();
			frames.attempt.inactive(frames.generation);
		}

		#[unsafe(method(stream:didStopWithError:))]
		unsafe fn did_stop(&self, _stream: &SCStream, error: &NSError) {
			let frames = self.ivars();
			stopped(&frames.attempt, frames.generation, STREAM, error);
		}
	}

	unsafe impl SCStreamOutput for Output {
		#[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
		unsafe fn did_output(&self, _stream: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
			if kind == SCStreamOutputType::Screen {
				self.ivars().receive(sample);
			}
		}
	}
);

type Info = NSDictionary<NSString, AnyObject>;

fn info(sample: &CMSampleBuffer) -> Option<Retained<Info>> {
	// SAFETY: Core Media supplies one dictionary of sample attachments per
	// sample, with CFString keys and bridged Foundation values.
	unsafe {
		if !sample.is_valid() {
			return None;
		}
		let attachments = sample.sample_attachments_array(false)?;
		let array: &NSArray<Info> = attachments.cast_unchecked::<Info>().as_ref();
		array.firstObject()
	}
}

fn screen_rect(info: &Info) -> Option<CGRect> {
	let value = info.objectForKey(unsafe { SCStreamFrameInfoScreenRect })?;
	let dict = value.downcast_ref::<NSDictionary>()?;
	let dict: &CFDictionary<AnyObject, AnyObject> = dict.as_ref();
	let mut rect = CGRect::default();
	// SAFETY: the frame's on-screen rectangle is a CG dictionary and the
	// destination is writable for the duration of this call.
	unsafe { CGRectMakeWithDictionaryRepresentation(Some(dict.as_opaque()), &mut rect) }.then_some(rect)
}

impl Frames {
	fn receive(&self, sample: &CMSampleBuffer) {
		let info = info(sample);
		let status = info
			.as_ref()
			.and_then(|info| info.objectForKey(unsafe { SCStreamFrameInfoStatus }))
			.and_then(|value| value.downcast::<NSNumber>().ok())
			.map(|number| SCFrameStatus(number.integerValue()));
		match status {
			Some(SCFrameStatus::Idle) => return,
			Some(SCFrameStatus::Stopped) => return self.attempt.ended(self.generation),
			Some(SCFrameStatus::Complete) => {}
			_ => return self.attempt.blank(self.generation),
		}
		let Some(surface) = surface_frame(sample) else {
			return self.attempt.blank(self.generation);
		};
		if let Some(rect) = info.as_deref().and_then(screen_rect) {
			let Some(size) = dimensions(rect) else {
				return self.attempt.blank(self.generation);
			};
			let size = pack(size);
			if self.wanted.swap(size, Ordering::SeqCst) != size {
				advance(self.attempt.id(), None);
			}
		}
		self.attempt.picture(self.generation, surface);
	}
}
