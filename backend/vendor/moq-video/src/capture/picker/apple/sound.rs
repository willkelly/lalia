//! One audio output per enable. Never lend an Apple buffer to the worker.
use std::ptr::{self, NonNull};

use objc2::rc::Retained;
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{
	CMAudioFormatDescriptionGetStreamBasicDescription, CMBlockBuffer, CMSampleBuffer, CMTime, CMTimeFlags,
	kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
};
use objc2_foundation::{NSObject, NSObjectProtocol};
use objc2_screen_capture_kit::{SCStream, SCStreamOutput, SCStreamOutputType};

use super::super::{Attempt, AudioTime, Pcm};

fn numeric(time: CMTime) -> Option<AudioTime> {
	(time.flags.contains(CMTimeFlags::Valid) && !time.flags.intersects(CMTimeFlags::ImpliedValueFlagsMask)
		&& time.timescale > 0).then_some(AudioTime { ticks: time.value, scale: time.timescale, epoch: time.epoch })
}

pub(super) fn now(stream: &SCStream) -> Option<AudioTime> {
	numeric(unsafe { stream.synchronizationClock()?.time() })
}

pub(super) struct Samples {
	attempt: Attempt,
	generation: u64,
	id: u64,
}

define_class!(
	#[unsafe(super(NSObject))]
	#[name = "LaliaSharingAudioOutput"]
	#[ivars = Samples]
	pub(super) struct Output;

	unsafe impl NSObjectProtocol for Output {}

	unsafe impl SCStreamOutput for Output {
		#[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
		unsafe fn did_output(&self, _stream: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
			if kind != SCStreamOutputType::Audio {
				return;
			}
			let Samples { attempt, generation, id } = self.ivars();
			// SAFETY: the stream lends the sample for this callback only.
			let Some(at) = (unsafe {
				if !sample.is_valid() || !sample.data_is_ready() || sample.num_samples() == 0 {
					return;
				}
				numeric(sample.presentation_time_stamp())
			}) else {
				attempt.audio_failed(*generation, *id);
				return;
			};
			if !attempt.accepts_audio(*generation, *id, at) {
				return;
			}
			if let Some(pairs) = copy(sample) {
				attempt.samples(*generation, *id, at, &pairs);
			} else {
				attempt.audio_failed(*generation, *id);
			}
		}
	}
);

impl Output {
	pub(super) fn new(attempt: Attempt, generation: u64, id: u64) -> Retained<Self> {
		let this = Self::alloc().set_ivars(Samples { attempt, generation, id });
		unsafe { msg_send![super(this), init] }
	}

	pub(super) fn id(&self) -> u64 {
		self.ivars().id
	}
}

// CoreAudioTypes.h: AudioBufferList has a variable-length trailing
// array of AudioBuffers. Allow at most two, one for each stereo plane.
#[repr(C)]
#[derive(Default)]
struct Buffers {
	count: u32,
	buffers: [Buffer; 2],
}

#[repr(C)]
#[derive(Default)]
struct Buffer {
	channels: u32,
	bytes: u32,
	data: *const f32,
}

impl Buffer {
	/// SAFETY: `block` must be the retained owner of this buffer.
	unsafe fn floats<'a>(&self, _block: &'a CMBlockBuffer, channels: u32, frames: usize) -> Option<&'a [f32]> {
		let len = frames.checked_mul(usize::try_from(channels).ok()?)?;
		if self.channels != channels || usize::try_from(self.bytes).ok()? != len.checked_mul(size_of::<f32>())?
			|| self.data.is_null() || !self.data.is_aligned()
		{
			return None;
		}
		// SAFETY: Core Media supplies contiguous data, and length, format
		// and alignment have been checked. The slice cannot outlive block.
		Some(unsafe { std::slice::from_raw_parts(self.data, len) })
	}
}

fn copy(sample: &CMSampleBuffer) -> Option<Vec<[f32; 2]>> {
	// CoreAudioTypes.h: native-endian packed Float32 on both Mac targets.
	const FLOAT_PACKED: u32 = 1 | (1 << 3);
	const PLANAR: u32 = 1 << 5;
	// SAFETY: the description owns the ASBD. The output list has room
	// for both planes; the returned block owns all their bytes until copied.
	unsafe {
		let frames = usize::try_from(sample.num_samples()).ok()?;
		if !(1..=4800).contains(&frames) {
			return None;
		}
		let description = sample.format_description()?;
		let format = CMAudioFormatDescriptionGetStreamBasicDescription(&description).as_ref()?;
		let planar = format.mFormatFlags & PLANAR != 0;
		if format.mFormatID != u32::from_be_bytes(*b"lpcm") || format.mSampleRate != 48_000.
			|| format.mFormatFlags & !PLANAR != FLOAT_PACKED || format.mChannelsPerFrame != 2
			|| format.mBitsPerChannel != 32 || format.mFramesPerPacket != 1
			|| format.mBytesPerFrame != (if planar { 4 } else { 8 }) || format.mBytesPerPacket != format.mBytesPerFrame
		{
			return None;
		}
		let mut list = Buffers::default();
		let mut block = ptr::null_mut();
		let result = sample.audio_buffer_list_with_retained_block_buffer(
			ptr::null_mut(), ptr::from_mut(&mut list).cast(), size_of::<Buffers>(), None, None,
			kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment, &mut block,
		);
		if result != 0 {
			return None;
		}
		let block = CFRetained::from_raw(NonNull::new(block)?);
		let [first, second] = &list.buffers;
		let pcm = match (planar, list.count) {
			(false, 1) => Pcm::Interleaved(first.floats(&block, 2, frames)?),
			(true, 2) => Pcm::Planar(first.floats(&block, 1, frames)?, second.floats(&block, 1, frames)?),
			_ => return None,
		};
		pcm.stereo(frames)
	}
}
