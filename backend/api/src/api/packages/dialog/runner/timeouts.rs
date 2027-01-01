/// One bit per completed filter question, newest at the low end.
/// A replacement worker continues the same run and its history.
#[derive(Default)]
pub(super) struct Timeouts(u64);

impl Timeouts {
    pub(super) fn record(&mut self, timed_out: bool) {
        self.0 = (self.0 << 1) | u64::from(timed_out);
    }

    pub(super) fn too_slow(&self) -> bool {
        self.0.trailing_ones() >= 3 || self.0.count_ones() >= 8
    }
}
