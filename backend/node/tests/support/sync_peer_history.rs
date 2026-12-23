//! The same external choices can drive in-memory reducers and paused node
//! sockets. Each adapter lists only work currently enabled by its peers.
use hegel::{TestCase, generators as gs};

#[derive(Clone, Copy, Debug)]
pub enum Change {
    Commit {
        at: usize,
        relay: bool,
        control: bool,
    },
    Connect,
    Lose(usize),
    Restart(usize),
    WithdrawWitness,
    Trigger,
    Room,
    LateCallback,
}

pub trait Peers {
    type Work: Copy;
    fn ready(&self) -> Vec<Self::Work>;
    fn deliver(&mut self, work: Self::Work);
    fn changes(&self) -> Vec<Change>;
    fn change(&mut self, event: Change);
    fn check(&self);
    fn settle(&mut self);
    fn converged(&self);
}

fn draw<T: Copy>(tc: &TestCase, options: &[T]) -> T {
    options[tc.draw(gs::integers::<usize>().max_value(options.len() - 1))]
}

pub fn run(tc: &TestCase, peers: &mut impl Peers) {
    peers.check();
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(32).max_value(64)) {
        let ready = peers.ready();
        if ready.is_empty() || tc.draw(gs::integers::<u8>().max_value(5)) == 0 {
            peers.change(draw(tc, &peers.changes()));
        } else {
            peers.deliver(draw(tc, &ready));
        }
        peers.check();
    }
    finish(tc, peers);
}

pub fn finish(tc: &TestCase, peers: &mut impl Peers) {
    peers.settle();
    peers.check();
    loop {
        let ready = peers.ready();
        if ready.is_empty() {
            break;
        }
        peers.deliver(draw(tc, &ready));
        peers.check();
    }
    peers.converged();
}
