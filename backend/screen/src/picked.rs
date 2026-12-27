//! App sound belongs to a single picker selection. The local recording
//! line can deliver already written packets after close, so the sender
//! also needs the gate that the picker closes at callback receipt.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

type Pair = [f32; 2];
type Wake = Box<dyn Fn() + Send>;
// 100 ms of stereo at 48 kHz, independent of the size of a callback.
const LIMIT: usize = 4_800;

fn next() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A local label and an opaque selection key. Never resolve by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickedApp {
    pub name: String,
    pub key: String,
}

struct Active {
    id: u64,
    failed: Arc<AtomicBool>,
    samples: VecDeque<Pair>,
    wake: Option<Wake>,
}

impl Active {
    fn signal(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }
}

#[derive(Default)]
struct State {
    ended: bool,
    active: Option<Active>,
}

struct Inner {
    state: Mutex<State>,
    offer: watch::Sender<Option<PickedApp>>,
    // Schedule reconciliation with the native stream. Never reenter.
    changed: Box<dyn Fn() + Send + Sync>,
}

impl Inner {
    fn retire(&self, state: &mut State, failed: bool) {
        if let Some(old) = state.active.take() {
            if failed {
                old.failed.store(true, Ordering::Release);
                // The recording may not have been taken by the runner yet.
                self.offer.send_modify(|_| {});
            }
            old.signal();
            (self.changed)();
        }
    }

    fn stop(&self, id: u64, failed: bool) {
        let mut state = self.state.lock().unwrap();
        if state.active.as_ref().is_some_and(|a| a.id == id) {
            self.retire(&mut state, failed);
        }
    }
}

/// The capture side. The picker serializes selection changes; samples
/// and failures can arrive late on any queue, always with their own id.
pub struct PickedSource {
    sound: PickedSound,
}

#[cfg(any(test, feature = "test-support"))]
mod observe {
    use super::*;

    impl PickedSource {
        pub fn simulated() -> (Self, PickedSound) {
            Self::new(|| {})
        }
    }
}

impl PickedSource {
    #[cfg(any(
        test,
        feature = "test-support",
        all(feature = "mac-picker", target_os = "macos")
    ))]
    pub(crate) fn new(changed: impl Fn() + Send + Sync + 'static) -> (Self, PickedSound) {
        let sound = PickedSound(Arc::new(Inner {
            state: Mutex::default(),
            offer: watch::Sender::new(None),
            changed: Box::new(changed),
        }));
        let source = Self {
            sound: sound.clone(),
        };
        (source, sound)
    }

    pub fn replace(&self, name: Option<&str>) {
        let inner = &self.sound.0;
        let mut state = inner.state.lock().unwrap();
        if state.ended {
            return;
        }
        inner.retire(&mut state, false);
        let offer = name.map(|name| PickedApp {
            name: name.to_owned(),
            key: next().to_string(),
        });
        inner.offer.send_replace(offer);
    }

    pub fn wanted(&self) -> Option<u64> {
        let state = self.sound.0.state.lock().unwrap();
        state.active.as_ref().map(|a| a.id)
    }

    pub fn fail(&self, id: u64) {
        self.sound.0.stop(id, true);
    }

    pub fn push(&self, id: u64, pairs: &[Pair]) {
        let mut state = self.sound.0.state.lock().unwrap();
        if let Some(active) = state.active.as_mut().filter(|a| a.id == id) {
            let pairs = &pairs[pairs.len().saturating_sub(LIMIT)..];
            let extra = (active.samples.len() + pairs.len()).saturating_sub(LIMIT);
            active.samples.drain(..extra);
            active.samples.extend(pairs);
            active.signal();
        }
    }
}

impl Drop for PickedSource {
    fn drop(&mut self) {
        self.sound.end();
    }
}

/// One per share, even when the current selection permits no sound.
#[derive(Clone)]
pub struct PickedSound(Arc<Inner>);

impl PickedSound {
    /// Read the initial value too. Release the watch borrow before calling
    /// back. A recording failure signals a change even for the same offer.
    pub fn subscribe(&self) -> watch::Receiver<Option<PickedApp>> {
        self.0.offer.subscribe()
    }

    pub fn current(&self) -> Option<PickedApp> {
        self.0.offer.borrow().clone()
    }

    fn matches(&self, key: &str) -> bool {
        let offer = self.0.offer.borrow();
        offer.as_ref().is_some_and(|a| a.key == key)
    }

    pub fn enable(&self, key: &str) -> Option<(SoundGate, PickedPcm)> {
        let mut state = self.0.state.lock().unwrap();
        if state.ended || state.active.is_some() || !self.matches(key) {
            return None;
        }
        let gate = SoundGate {
            inner: self.0.clone(),
            id: next(),
            failed: Arc::default(),
        };
        state.active = Some(Active {
            id: gate.id,
            failed: gate.failed.clone(),
            samples: VecDeque::with_capacity(LIMIT),
            wake: None,
        });
        (self.0.changed)();
        Some((gate.clone(), PickedPcm(gate)))
    }

    /// Off retains the offer, so the same app can be enabled again.
    pub fn disable(&self, key: &str) -> bool {
        let mut state = self.0.state.lock().unwrap();
        if !self.matches(key) {
            return false;
        }
        self.0.retire(&mut state, false);
        true
    }

    pub(crate) fn end(&self) {
        let mut state = self.0.state.lock().unwrap();
        if !state.ended {
            state.ended = true;
            self.0.retire(&mut state, false);
            self.0.offer.send_replace(None);
        }
    }
}

/// A new gate for every recording, including Off then On for the same app.
#[derive(Clone)]
pub struct SoundGate {
    inner: Arc<Inner>,
    id: u64,
    failed: Arc<AtomicBool>,
}

impl SoundGate {
    /// Check and enqueue the packet in one critical section. The closure
    /// must not wait or call back into this share.
    pub fn send(&self, f: impl FnOnce()) -> bool {
        let state = self.inner.state.lock().unwrap();
        if state.active.as_ref().is_some_and(|a| a.id == self.id) {
            f();
            true
        } else {
            false
        }
    }

    pub fn valid(&self) -> bool {
        self.send(|| {})
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    /// Call before disposing of the reader on normal teardown.
    pub fn stop(&self) {
        self.inner.stop(self.id, false);
    }
}

/// A single reader of 48 kHz stereo. Losing it while live is a failure.
pub struct PickedPcm(SoundGate);

impl PickedPcm {
    /// Zero if empty, None on revocation (including any unread samples).
    pub fn read(&self, out: &mut [Pair]) -> Option<usize> {
        let mut state = self.0.inner.state.lock().unwrap();
        let active = state.active.as_mut().filter(|a| a.id == self.0.id)?;
        let n = out.len().min(active.samples.len());
        for (dst, pair) in out.iter_mut().zip(active.samples.drain(..n)) {
            *dst = pair;
        }
        Some(n)
    }

    /// Signal only, under the gate lock. Called immediately too, even on
    /// an already revoked reader. None synchronously unregisters the wake.
    pub fn wakes(&self, wake: Option<Wake>) {
        let mut state = self.0.inner.state.lock().unwrap();
        if let Some(signal) = &wake {
            signal();
        }
        if let Some(active) = state.active.as_mut().filter(|a| a.id == self.0.id) {
            active.wake = wake;
        }
    }
}

impl Drop for PickedPcm {
    fn drop(&mut self) {
        self.0.inner.stop(self.0.id, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_packet_cannot_cross_a_repick_or_an_off_on() {
        let (source, sound) = PickedSource::simulated();
        let mut offers = sound.subscribe();
        assert!(sound.enable("").is_none());
        source.replace(Some("A"));
        let a = offers.borrow_and_update().clone().unwrap();
        let (old, reader) = sound.enable(&a.key).unwrap();
        assert!(sound.enable(&a.key).is_none());
        let id = source.wanted().unwrap();
        source.push(id, &[[1., 2.]]);
        assert!(old.send(|| {}));
        source.replace(Some("A"));
        let b = offers.borrow_and_update().clone().unwrap();
        assert_ne!(a.key, b.key);
        assert!(sound.enable(&a.key).is_none());
        assert!(!sound.disable(&a.key));
        assert_eq!(reader.read(&mut [[0.; 2]]), None);
        assert!(!old.send(|| panic!("buffered packet after repick")));
        assert!(!old.failed());

        let (first, pending) = sound.enable(&b.key).unwrap();
        assert!(sound.disable(&b.key));
        let (second, latest) = sound.enable(&b.key).unwrap();
        drop((reader, pending));
        first.stop();
        source.fail(id);
        source.push(id, &[[1., 2.]]);
        assert!(!first.send(|| panic!("packet from before Off")));
        assert!(second.valid());
        assert_eq!(latest.read(&mut [[0.; 2]]), Some(0));
        sound.end();
        source.replace(Some("C"));
        assert!(sound.current().is_none());
        assert!(!second.valid());
        drop(latest);
        assert!(!second.failed());
    }

    #[test]
    fn only_the_newest_stereo_frames_wait_and_wakes_can_be_removed() {
        let (source, sound) = PickedSource::simulated();
        source.replace(Some("A"));
        let (gate, pcm) = sound.enable(&sound.current().unwrap().key).unwrap();
        let id = source.wanted().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        pcm.wakes(Some(Box::new(move || tx.send(()).unwrap())));
        rx.try_recv().unwrap();
        source.push(id, &[[1., -1.]; LIMIT + 1]);
        rx.try_recv().unwrap();
        source.push(id, &[[2., -2.], [3., -3.]]);
        rx.try_recv().unwrap();
        let mut out = vec![[0.; 2]; LIMIT + 1];
        assert_eq!(pcm.read(&mut out), Some(LIMIT));
        let tail = [[1., -1.], [2., -2.], [3., -3.], [0.; 2]];
        assert_eq!(&out[LIMIT - 3..], &tail);
        pcm.wakes(None);
        source.push(id, &[[4., -4.]]);
        gate.stop();
        assert!(rx.try_recv().is_err());
        assert_eq!(pcm.read(&mut out), None);
    }

    #[test]
    fn failure_wakes_both_sides_even_before_take() {
        let (source, sound) = PickedSource::simulated();
        source.replace(Some("A"));
        let app = sound.current().unwrap();
        let mut offers = sound.subscribe();
        for lost in [false, true] {
            let (gate, pcm) = sound.enable(&app.key).unwrap();
            if lost {
                drop(pcm);
            } else {
                source.fail(source.wanted().unwrap());
                let (tx, rx) = std::sync::mpsc::channel();
                pcm.wakes(Some(Box::new(move || tx.send(()).unwrap())));
                rx.try_recv().unwrap();
                assert!(pcm.read(&mut [[0.; 2]]).is_none());
            }
            assert!(offers.has_changed().unwrap());
            assert_eq!(offers.borrow_and_update().as_ref(), Some(&app));
            assert!(gate.failed());
            assert!(!gate.valid());
        }
    }
}
