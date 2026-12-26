//! A line between the core and the sound worker: two queues of bytes in
//! memory, one for each way. Neither end ever waits in here. An end is woken
//! when there may be something to read, when a queue that was full has room
//! again, and when the other end is gone.
//!
//! The core and the worker are in two libraries, each with a copy of this
//! file. So only [`Line`] goes from one to the other: plain C, and all that it
//! does happens in the library that made it.
use std::{
    collections::VecDeque,
    ffi::c_void,
    io::{self, Read, Write},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

#[cfg(test)]
mod tests;

/// Bound each direction independently. A stalled reader also leaves the
/// sender's outbox to discard the oldest unstarted packets.
const MOST: usize = 1 << 16;

type Wake = Box<dyn Fn() + Send>;

#[derive(Default)]
struct Half {
    /// What this end can read.
    bytes: VecDeque<u8>,
    /// The writer could not fit a whole frame in the remaining room.
    short: bool,
    wake: Option<Wake>,
}

#[derive(Default)]
struct Both {
    halves: [Half; 2],
    ended: bool,
}

/// One end. It ends the line when it is dropped.
pub struct End {
    both: Arc<Mutex<Both>>,
    me: usize,
}

pub fn pair() -> [End; 2] {
    let both = Arc::<Mutex<Both>>::default();
    [0, 1].map(|me| End {
        both: Arc::clone(&both),
        me,
    })
}

impl Half {
    fn wake(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }
}

impl End {
    fn both(&self) -> MutexGuard<'_, Both> {
        self.both.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Who is woken from now on, and at once, for what came before. It is
    /// called with the line locked, so it may neither wait nor use the line.
    /// Once this has returned, the one before is not called any more.
    pub fn wakes(&self, wake: Option<Wake>) {
        let both = &mut *self.both();
        let half = &mut both.halves[self.me];
        half.wake = wake;
        half.wake();
    }

    /// Wakes this end itself, because it has left something for later.
    pub fn again(&self) {
        self.both().halves[self.me].wake();
    }

    /// Whether a read, or also a write, has something to say now.
    pub fn ready(&self, write: bool) -> bool {
        let both = self.both();
        let room = write && both.halves[1 - self.me].bytes.len() < MOST;
        both.ended || room || !both.halves[self.me].bytes.is_empty()
    }

    /// From any thread. What was written before can still be read.
    pub fn end(&self) {
        let mut both = self.both();
        both.ended = true;
        both.halves.iter().for_each(Half::wake);
    }

    fn send(&self, buf: &[u8], whole: bool) -> io::Result<usize> {
        let mut both = self.both();
        if both.ended {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let other = &mut both.halves[1 - self.me];
        let count = buf.len().min(MOST - other.bytes.len());
        if whole && count < buf.len() {
            other.short = true;
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if count > 0 {
            other.bytes.extend(&buf[..count]);
            other.wake();
        } else if !buf.is_empty() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(count)
    }
}

impl Drop for End {
    fn drop(&mut self) {
        self.both().halves[self.me].wake = None;
        self.end();
    }
}

impl Read for &End {
    /// 0 is the end.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut both = self.both();
        let half = &mut both.halves[self.me];
        let full = half.bytes.len() == MOST;
        let count = half.bytes.read(buf)?;
        if count > 0 && (full || half.short) {
            half.short = false;
            both.halves[1 - self.me].wake();
        }
        if count == 0 && !buf.is_empty() && !both.ended {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(count)
    }
}

impl Write for &End {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.send(buf, false)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What `read` and `write` say when they would wait.
const LATER: isize = -1;

type Data = *mut c_void;
type WakeC = unsafe extern "C" fn(Data);

/// `LaliaLine` in line.h, an end in the hands of the other library. It may be
/// copied, but only one copy is dropped.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Line {
    end: Data,
    read: unsafe extern "C" fn(Data, *mut u8, usize) -> isize,
    write: unsafe extern "C" fn(Data, *const u8, usize) -> isize,
    wakes: unsafe extern "C" fn(Data, Option<WakeC>, Data),
    again: unsafe extern "C" fn(Data),
    stop: unsafe extern "C" fn(Data),
    drop: unsafe extern "C" fn(Data),
}

/// SAFETY: `end` is that of a [`Line`] that nobody has dropped.
unsafe fn end<'a>(end: Data) -> &'a End {
    // SAFETY: see above. `Line::from` made it of a box.
    unsafe { &*end.cast::<End>() }
}

fn count(result: io::Result<usize>) -> isize {
    match result {
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => LATER,
        // Nothing can be written any more, and nothing is left to read.
        result => result.map_or(0, usize::cast_signed),
    }
}

unsafe extern "C" fn read(line: Data, bytes: *mut u8, most: usize) -> isize {
    // SAFETY: the caller lends so many bytes for this call.
    let (mut end, bytes) = unsafe { (end(line), std::slice::from_raw_parts_mut(bytes, most)) };
    count(end.read(bytes))
}

unsafe extern "C" fn write(line: Data, bytes: *const u8, most: usize) -> isize {
    // SAFETY: the caller lends so many bytes for this call.
    let (end, bytes) = unsafe { (end(line), std::slice::from_raw_parts(bytes, most)) };
    // The worker writes one frame at a time. A recording shares its line
    // with higher-priority Plays controls, so never split such a frame.
    count(end.send(bytes, most <= MOST))
}

unsafe extern "C" fn wakes(line: Data, wake: Option<WakeC>, data: Data) {
    struct Whom(Data);
    // SAFETY: line.h says that WAKE is called from any thread.
    unsafe impl Send for Whom {}
    impl Whom {
        fn data(&self) -> Data {
            self.0
        }
    }
    let whom = Whom(data);
    let wake = wake.map(|wake| -> Wake {
        // SAFETY: the caller keeps DATA until it names another one.
        Box::new(move || unsafe { wake(whom.data()) })
    });
    // SAFETY: the caller has a line that nobody has dropped.
    unsafe { end(line) }.wakes(wake);
}

unsafe extern "C" fn again(line: Data) {
    // SAFETY: the caller has a line that nobody has dropped.
    unsafe { end(line) }.again();
}

unsafe extern "C" fn stop(line: Data) {
    // SAFETY: the caller has a line that nobody has dropped.
    unsafe { end(line) }.end();
}

unsafe extern "C" fn drop_end(line: Data) {
    // SAFETY: the caller drops it once, and `Line::from` made it of a box.
    drop(unsafe { Box::from_raw(line.cast::<End>()) });
}

impl Line {
    /// Ends it.
    ///
    /// # Safety
    /// Once, and nobody uses a copy of it after that.
    pub unsafe fn drop(self) {
        // SAFETY: see above.
        unsafe { (self.drop)(self.end) }
    }
}

impl From<End> for Line {
    fn from(end: End) -> Self {
        Self {
            end: Box::into_raw(Box::new(end)).cast(),
            read,
            write,
            wakes,
            again,
            stop,
            drop: drop_end,
        }
    }
}

/// The native worker checks stand in for the core, using the same queues.
#[cfg(feature = "opus")]
#[unsafe(no_mangle)]
extern "C" fn lalia_line_pair(lines: &mut std::mem::MaybeUninit<[Line; 2]>) {
    lines.write(pair().map(Line::from));
}

/// The worker's side: a line that it only borrows. Its owner drops it after
/// the worker has ended.
#[cfg(feature = "opus")]
pub(crate) struct Lent(Line);

#[cfg(feature = "opus")]
impl Lent {
    /// SAFETY: LINE stays until this is gone, and only one thread at a time
    /// reads and writes.
    pub(crate) unsafe fn new(line: Line) -> Self {
        Self(line)
    }

    pub(crate) fn again(&self) {
        // SAFETY: see `new`.
        unsafe { (self.0.again)(self.0.end) }
    }
}

#[cfg(feature = "opus")]
fn said(count: isize, end: io::Result<usize>) -> io::Result<usize> {
    match usize::try_from(count) {
        Ok(0) => end,
        Ok(count) => Ok(count),
        Err(_) => Err(io::ErrorKind::WouldBlock.into()),
    }
}

#[cfg(feature = "opus")]
impl Read for &Lent {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // SAFETY: see `new`; the buffer is lent for this call.
        let count = unsafe { (self.0.read)(self.0.end, buf.as_mut_ptr(), buf.len()) };
        said(count, Ok(0))
    }
}

#[cfg(feature = "opus")]
impl Write for &Lent {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // SAFETY: see `new`; the bytes are lent for this call.
        let count = unsafe { (self.0.write)(self.0.end, buf.as_ptr(), buf.len()) };
        said(count, Err(io::ErrorKind::BrokenPipe.into()))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
