//! The codec is owned by one processing worker. Construction and
//! destruction happen outside the capture and render paths.
use super::{BLOCK, FRAME, SHARED, rate::Rate};
use std::{
    ffi::{c_int, c_void},
    marker::PhantomData,
    ptr::{self, NonNull},
};

const SAMPLE_RATE: c_int = 48_000;
const SAMPLES: c_int = 960;
const _: () = assert!(super::RATE == 48_000 && FRAME == 960);
const VOIP: c_int = 2048;
const AUDIO: c_int = 2049;
const SET_BITRATE: c_int = 4002;
const SET_VBR: c_int = 4006;
const SET_FEC: c_int = 4012;
const SET_LOSS: c_int = 4014;
const SET_DTX: c_int = 4016;
const RESET: c_int = 4028;

// Windows has to know that it is linked in and does not come from a DLL.
#[cfg_attr(windows, link(name = "opus", kind = "static", modifiers = "-bundle"))]
#[cfg_attr(not(windows), link(name = "opus"))]
unsafe extern "C" {
    fn opus_encoder_create(
        hz: c_int,
        channels: c_int,
        application: c_int,
        error: *mut c_int,
    ) -> *mut c_void;
    fn opus_encoder_destroy(state: *mut c_void);
    fn opus_encoder_ctl(state: *mut c_void, request: c_int, ...) -> c_int;
    fn opus_encode_float(
        state: *mut c_void,
        pcm: *const f32,
        samples: c_int,
        out: *mut u8,
        capacity: c_int,
    ) -> c_int;
    fn opus_decoder_get_size(channels: c_int) -> c_int;
    fn opus_decoder_create(hz: c_int, channels: c_int, error: *mut c_int) -> *mut c_void;
    fn opus_decoder_destroy(state: *mut c_void);
    fn opus_decoder_ctl(state: *mut c_void, request: c_int, ...) -> c_int;
    fn opus_packet_get_nb_samples(data: *const u8, len: c_int, hz: c_int) -> c_int;
    fn opus_decode_float(
        state: *mut c_void,
        data: *const u8,
        len: c_int,
        pcm: *mut f32,
        samples: c_int,
        fec: c_int,
    ) -> c_int;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Codec,
    InvalidInput,
    Discontinuity,
}

/// One moment of sound: a voice has one channel, a shared app has two.
pub trait Sample: Copy + Default {
    const CHANNELS: c_int;
    /// Whether a packet can have so many bytes.
    fn fits(len: usize) -> bool;
    fn with(self, other: Self, join: impl Fn(f32, f32) -> f32) -> Self;
    fn all(self, holds: impl Fn(f32) -> bool) -> bool;
}

impl Sample for f32 {
    const CHANNELS: c_int = 1;

    fn fits(len: usize) -> bool {
        matches!(len, 40 | 60 | 80)
    }

    fn with(self, other: Self, join: impl Fn(f32, f32) -> f32) -> Self {
        join(self, other)
    }

    fn all(self, holds: impl Fn(f32) -> bool) -> bool {
        holds(self)
    }
}

impl Sample for [f32; 2] {
    const CHANNELS: c_int = 2;

    fn fits(len: usize) -> bool {
        len == SHARED
    }

    fn with(self, other: Self, join: impl Fn(f32, f32) -> f32) -> Self {
        [join(self[0], other[0]), join(self[1], other[1])]
    }

    fn all(self, holds: impl Fn(f32) -> bool) -> bool {
        self.into_iter().all(holds)
    }
}

/// Owns an encoder of the library.
struct Handle(NonNull<c_void>);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: unique owner of the successful create below.
        unsafe { opus_encoder_destroy(self.0.as_ptr()) }
    }
}

impl Handle {
    fn new(channels: c_int, application: c_int) -> Result<Self, Error> {
        // SAFETY: libopus permits a null error pointer. A null result
        // indicates failure; otherwise ownership passes to this object.
        let raw =
            unsafe { opus_encoder_create(SAMPLE_RATE, channels, application, ptr::null_mut()) };
        let handle = Self(NonNull::new(raw).ok_or(Error::Codec)?);
        handle.set(SET_VBR, 0)?;
        handle.set(SET_DTX, 0)?;
        Ok(handle)
    }

    fn set(&self, request: c_int, value: c_int) -> Result<(), Error> {
        // SAFETY: all SET requests above take one promoted C int.
        if unsafe { opus_encoder_ctl(self.0.as_ptr(), request, value) } != 0 {
            return Err(Error::Codec);
        }
        Ok(())
    }
}

/// The sound of an app: music as well as speech, at 128 kbit/s.
pub struct SharedEncoder {
    handle: Handle,
    packet: [u8; SHARED],
}

impl SharedEncoder {
    pub fn new() -> Result<Self, Error> {
        let handle = Handle::new(<[f32; 2]>::CHANNELS, AUDIO)?;
        handle.set(SET_BITRATE, 128_000)?;
        Ok(Self {
            handle,
            packet: [0; SHARED],
        })
    }

    pub fn encode(&mut self, pcm: &[[f32; 2]; FRAME]) -> Result<&[u8], Error> {
        let size = c_int::try_from(SHARED).map_err(|_| Error::Codec)?;
        // SAFETY: one full frame of two channels, and the size of the packet.
        let n = unsafe {
            opus_encode_float(
                self.handle.0.as_ptr(),
                pcm.as_ptr().cast(),
                SAMPLES,
                self.packet.as_mut_ptr(),
                size,
            )
        };
        if n != size {
            return Err(Error::Codec);
        }
        Ok(&self.packet)
    }
}

/// A fresh instance per capture permit. No old half-packet or prediction
/// history may carry over through a mute or a device change.
pub struct Encoder {
    handle: Handle,
    next: Option<u64>,
    half: bool,
    failed: bool,
    pcm: [f32; FRAME],
    packet: [u8; 80],
    bytes: c_int,
}

impl Encoder {
    pub(crate) fn started(&self) -> bool {
        self.next.is_some()
    }

    /// Discard both prediction and a possible half-frame on a playback
    /// underrun. OPUS_RESET_STATE retains the negotiated rate and FEC.
    pub(crate) fn rebuffer(&mut self) -> Result<(), Error> {
        // SAFETY: RESET takes no argument; the encoder is uniquely owned.
        if self.failed || unsafe { opus_encoder_ctl(self.handle.0.as_ptr(), RESET) } != 0 {
            self.failed = true;
            return Err(Error::Codec);
        }
        self.next = None;
        self.half = false;
        Ok(())
    }

    pub fn new() -> Result<Self, Error> {
        let mut encoder = Self {
            handle: Handle::new(f32::CHANNELS, VOIP)?,
            next: None,
            half: false,
            failed: false,
            pcm: [0.; FRAME],
            packet: [0; 80],
            bytes: 0,
        };
        encoder.configure(Rate::High, 0)?;
        Ok(encoder)
    }

    pub fn configure(&mut self, rate: Rate, loss_percent: u32) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Codec);
        }
        self.failed = true;
        if loss_percent > 100 {
            return Err(Error::InvalidInput);
        }
        let loss = c_int::try_from(loss_percent).map_err(|_| Error::InvalidInput)?;
        self.handle.set(SET_LOSS, loss)?;
        // Mode 2 allows in-band FEC for speech without forcing SILK
        // for tonal content. Forced SILK can nearly silence a sustained
        // tone when stepping from 32 to 24 kbit/s in CBR mode.
        self.handle.set(SET_FEC, if loss > 0 { 2 } else { 0 })?;
        let bits = rate.bits_per_second();
        // 50 packets/second, eight bits per byte. Keep the C buffer
        // length check local even if a future rate adds another tier.
        let bytes = bits / 400;
        if !(1..=80).contains(&bytes) {
            return Err(Error::InvalidInput);
        }
        self.handle.set(SET_BITRATE, bits)?;
        self.bytes = bytes;
        self.failed = false;
        Ok(())
    }

    /// `at` is the first sample of a processed 10 ms block. Drop this
    /// encoder on any error; the capture gate must close before recovery.
    pub fn capture(&mut self, at: u64, input: &[f32; BLOCK]) -> Result<Option<&[u8]>, Error> {
        if self.failed {
            return Err(Error::Codec);
        }
        self.failed = true;
        if self.next.is_some_and(|next| at != next) {
            return Err(Error::Discontinuity);
        }
        self.next = Some(at.checked_add(480).ok_or(Error::Discontinuity)?);
        let offset = if self.half { BLOCK } else { 0 };
        for (out, &sample) in self.pcm[offset..].iter_mut().zip(input) {
            if !sample.is_finite() {
                return Err(Error::InvalidInput);
            }
            *out = sample.clamp(-1., 1.);
        }
        self.half = !self.half;
        if self.half {
            self.failed = false;
            return Ok(None);
        }
        // SAFETY: one full mono frame; the maximum rate gives 80 bytes.
        let n = unsafe {
            opus_encode_float(
                self.handle.0.as_ptr(),
                self.pcm.as_ptr(),
                SAMPLES,
                self.packet.as_mut_ptr(),
                self.bytes,
            )
        };
        if n != self.bytes {
            return Err(Error::Codec);
        }
        self.failed = false;
        Ok(Some(
            &self.packet[..usize::try_from(n).map_err(|_| Error::Codec)?],
        ))
    }
}

pub struct Decoder<S = f32> {
    state: NonNull<c_void>,
    /// Its state after the last real packet, while it makes up sound.
    before: Box<[u8]>,
    invents: bool,
    sample: PhantomData<S>,
}

impl<S> Drop for Decoder<S> {
    fn drop(&mut self) {
        // SAFETY: unique owner, constructed by opus_decoder_create.
        unsafe { opus_decoder_destroy(self.state.as_ptr()) }
    }
}

#[derive(Clone, Copy)]
pub enum Input<'a> {
    Packet(&'a [u8]),
    /// Decode only the preceding frame; retain this packet for its own turn.
    Recovery(&'a [u8]),
    Lost,
}

impl Decoder {
    pub fn new() -> Result<Self, Error> {
        Self::create()
    }
}

impl Decoder<[f32; 2]> {
    pub fn stereo() -> Result<Self, Error> {
        Self::create()
    }
}

impl<S: Sample> Decoder<S> {
    fn create() -> Result<Self, Error> {
        // SAFETY: the optional error pointer is null, result checked.
        let raw = unsafe { opus_decoder_create(SAMPLE_RATE, S::CHANNELS, ptr::null_mut()) };
        let state = NonNull::new(raw).ok_or(Error::Codec)?;
        let mut decoder = Self {
            state,
            before: Box::default(),
            invents: false,
            sample: PhantomData,
        };
        // SAFETY: no pointer is involved.
        let size = unsafe { opus_decoder_get_size(S::CHANNELS) };
        match usize::try_from(size) {
            Ok(size) if size > 0 => decoder.before = vec![0; size].into(),
            _ => return Err(Error::Codec),
        }
        Ok(decoder)
    }

    /// The packet that was waited for has come: go on as if nothing had been
    /// made up meanwhile. Otherwise its sound is 4 to 13 dB too soft. False if
    /// nothing was made up.
    pub fn go_back(&mut self) -> bool {
        let invents = std::mem::take(&mut self.invents);
        if invents {
            // SAFETY: opus.h: "The decoder state is always continuous in
            // memory and only a shallow copy is sufficient to copy it (e.g.
            // memcpy())". It has this size for so many channels.
            unsafe {
                self.state
                    .cast::<u8>()
                    .as_ptr()
                    .copy_from_nonoverlapping(self.before.as_ptr(), self.before.len());
            }
        }
        invents
    }

    pub fn reset(&mut self) -> Result<(), Error> {
        // SAFETY: RESET takes no additional argument.
        if unsafe { opus_decoder_ctl(self.state.as_ptr(), RESET) } != 0 {
            return Err(Error::Codec);
        }
        self.invents = false;
        Ok(())
    }

    pub fn decode(&mut self, input: Input<'_>, out: &mut [S; FRAME]) -> Result<(), Error> {
        out.fill(S::default());
        let (data, len) = match input {
            Input::Packet(packet) | Input::Recovery(packet) => {
                if !S::fits(packet.len()) || S::CHANNELS == 1 && packet[0] & 4 != 0 {
                    return Err(Error::InvalidInput);
                }
                let len = c_int::try_from(packet.len()).map_err(|_| Error::InvalidInput)?;
                // SAFETY: packet remains readable for len bytes.
                if unsafe { opus_packet_get_nb_samples(packet.as_ptr(), len, SAMPLE_RATE) }
                    != SAMPLES
                {
                    return Err(Error::InvalidInput);
                }
                (packet.as_ptr(), len)
            }
            Input::Lost => (ptr::null(), 0),
        };
        if matches!(input, Input::Lost) && !self.invents {
            // SAFETY: as in go_back.
            unsafe {
                self.before
                    .as_mut_ptr()
                    .copy_from_nonoverlapping(self.state.cast::<u8>().as_ptr(), self.before.len());
            }
        }
        self.invents = matches!(input, Input::Lost);
        let fec = c_int::from(matches!(input, Input::Recovery(_)));
        // SAFETY: a full frame of all channels, checked input or the libopus PLC sentinel.
        let n = unsafe {
            opus_decode_float(
                self.state.as_ptr(),
                data,
                len,
                out.as_mut_ptr().cast(),
                SAMPLES,
                fec,
            )
        };
        if n != SAMPLES || !out.iter().all(|v| v.all(f32::is_finite)) {
            out.fill(S::default());
            return Err(Error::Codec);
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
