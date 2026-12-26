//! Which relays iroh may choose our home from. An operator that fails us
//! stays out of the map until a check of our own shows that it admits this
//! device: iroh would keep picking a relay that answers probes and refuses us.
use super::{Node, facts::Observation, online::Online, profile::Relays};
use crate::link_io::{self, IoFuture};
use crate::link_timer::LinkClock;
use iroh::{Endpoint, RelayConfig, RelayUrl, Watcher, endpoint::RelayStatus};
use lalia_proto::link::Backoff;
use n0_future::StreamExt;
use std::{
    collections::BTreeSet,
    future::{pending, poll_fn},
    sync::{Arc, Weak},
    task::Poll,
};

const FIRST_WAIT: u64 = 60_000;
const LAST_WAIT: u64 = 15 * 60_000;
const CHECK_LIMIT: u64 = 10_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Home {
    Unknown,
    Connected,
    Failed,
}

fn home_status(statuses: &[RelayStatus], url: &RelayUrl) -> Home {
    match statuses.iter().find(|s| s.url() == url) {
        Some(s) if s.is_connected() => Home::Connected,
        Some(s) if s.last_error().is_some() => Home::Failed,
        _ => Home::Unknown,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    In,
    /// Out of the map until a check, which starts at this time.
    Waiting(u64),
    /// Out of the map with a check running, which fails at this time.
    Checking(u64),
}

/// What an operator showed last.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shown {
    /// It was our home, or has not been checked yet.
    Home,
    /// Its check passed, and it has not been our home since.
    Passed,
    /// Its check failed.
    Failed,
}

#[derive(Clone, Copy)]
struct Operator {
    place: Place,
    /// The next wait. Only a connection as our home shows that the relay
    /// works, so passing a check does not shorten it.
    wait: Backoff,
    shown: Shown,
    connected: bool,
    answers: bool,
}

impl Operator {
    fn fail(&mut self, now: u64, jitter: u8) {
        self.place = Place::Waiting(self.wait.failed([FIRST_WAIT, LAST_WAIT], now, jitter));
    }
}

#[derive(Clone, Copy)]
struct Plan {
    operators: [Operator; 2],
    public: bool,
    /// Whether any relay answered in the last report.
    online: Option<bool>,
}

impl Default for Plan {
    fn default() -> Self {
        let operator = Operator {
            place: Place::In,
            wait: Backoff::default(),
            shown: Shown::Home,
            connected: false,
            answers: false,
        };
        Self {
            operators: [operator; 2],
            public: false,
            online: None,
        }
    }
}

impl Plan {
    fn report(&mut self, answers: [bool; 2], online: bool, now: u64) {
        // Taking out an operator that passes checks but fails as home can
        // empty the next report. The public relays that then answer do not
        // mean that the network returned, and must not end its wait.
        if online && self.online == Some(false) {
            self.check_now(now, |operator| operator.shown != Shown::Passed);
        }
        self.online = Some(online);
        for (operator, answers) in self.operators.iter_mut().zip(answers) {
            operator.answers = answers;
        }
        self.choose_public();
    }

    /// Call this only when the status changed: a failure from before a
    /// successful check must not count against the relay again.
    fn home(&mut self, home: [Home; 2], now: u64, jitter: u8) {
        let mut lost = false;
        for (operator, home) in self.operators.iter_mut().zip(home) {
            operator.connected = home == Home::Connected;
            match (home, operator.place) {
                (Home::Connected, Place::In) => {
                    operator.wait = Backoff::default();
                    operator.shown = Shown::Home;
                }
                (Home::Failed, Place::In) => {
                    operator.fail(now, jitter);
                    lost = true;
                }
                (Home::Connected | Home::Failed, Place::Waiting(_) | Place::Checking(_))
                | (Home::Unknown, _) => {}
            }
        }
        // Never one that failed as home: two operators that pass checks and
        // then fail us would call each other in without a pause.
        if lost && self.operators.iter().all(|o| o.place != Place::In) {
            for operator in &mut self.operators {
                if operator.shown == Shown::Failed && matches!(operator.place, Place::Waiting(_)) {
                    operator.place = Place::Checking(now.saturating_add(CHECK_LIMIT));
                }
            }
        }
        self.choose_public();
    }

    fn checked(&mut self, i: usize, admitted: bool, now: u64, jitter: u8) {
        let operator = &mut self.operators[i];
        match operator.place {
            Place::Checking(_) => {
                if admitted {
                    operator.shown = Shown::Passed;
                    operator.place = Place::In;
                } else {
                    operator.shown = Shown::Failed;
                    operator.fail(now, jitter);
                }
            }
            Place::In | Place::Waiting(_) => {}
        }
        self.choose_public();
    }

    fn check_now(&mut self, now: u64, which: impl Fn(&Operator) -> bool) {
        for operator in self.operators.iter_mut().filter(|o| which(o)) {
            match operator.place {
                Place::In => {}
                Place::Waiting(_) => {
                    operator.place = Place::Checking(now.saturating_add(CHECK_LIMIT));
                    operator.wait = Backoff::default();
                }
                Place::Checking(_) => operator.wait = Backoff::default(),
            }
        }
    }

    fn next_due(&self) -> Option<u64> {
        let due = |operator: &Operator| match operator.place {
            Place::In => None,
            Place::Waiting(at) | Place::Checking(at) => Some(at),
        };
        self.operators.iter().filter_map(due).min()
    }

    fn tick(&mut self, now: u64, jitter: u8) {
        for operator in &mut self.operators {
            match operator.place {
                Place::Waiting(at) if at <= now => {
                    operator.place = Place::Checking(now.saturating_add(CHECK_LIMIT));
                }
                Place::Checking(at) if at <= now => {
                    operator.shown = Shown::Failed;
                    operator.fail(now, jitter);
                }
                Place::In | Place::Waiting(_) | Place::Checking(_) => {}
            }
        }
    }

    fn choose_public(&mut self) {
        let operators = &self.operators;
        let included = |o: &Operator| o.place == Place::In;
        if self.online.is_none() {
            return;
        }
        if operators
            .iter()
            .any(|o| included(o) && (o.connected || o.answers))
        {
            self.public = false;
        } else if !operators.iter().any(included) || !operators.iter().any(|o| o.answers) {
            self.public = true;
        }
        // Otherwise only an operator that is out now answered. Taking it out
        // started a new report, and that one decides.
    }
}

impl Relays {
    async fn configure(
        &self,
        node: &Weak<Node>,
        endpoint: &Endpoint,
        url: &RelayUrl,
        include: bool,
    ) {
        if include {
            endpoint
                .insert_relay(url.clone(), RelayConfig::from(url.clone()).into())
                .await;
        } else {
            endpoint.remove_relay(url).await;
        }
        if let Some(node) = node.upgrade() {
            node.state
                .lock()
                .unwrap()
                .observer
                .record(|| Observation::RelayMap(self.map.urls()));
        }
    }
}

impl Node {
    /// The operators' relays may admit this device from now on.
    pub fn device_registered(&self) {
        self.driver.registered.notify_one();
    }
}

type Checks<'a> = [Option<IoFuture<'a, ()>>; 2];

async fn next_answer(checks: &mut Checks<'_>) -> (usize, anyhow::Result<()>) {
    poll_fn(|cx| {
        for (i, check) in checks.iter_mut().enumerate() {
            if let Some(check) = check
                && let Poll::Ready(result) = check.as_mut().poll(cx)
            {
                return Poll::Ready((i, result));
            }
        }
        Poll::Pending
    })
    .await
}

pub(super) async fn track(
    weak: Weak<Node>,
    clock: &dyn LinkClock,
    Online {
        endpoint,
        transport,
        ..
    }: Online,
    relays: Arc<Relays>,
) {
    let Some(node) = weak.upgrade() else { return };
    let registered = node.driver.registered.clone();
    drop(node);
    let mut reports = endpoint.net_report().stream();
    let mut homes = endpoint.home_relay_status().stream();
    let mut connected = BTreeSet::new();
    let mut checks: Checks<'_> = [None, None];
    let mut plan = Plan::default();
    loop {
        let old = plan;
        let mut new_home = false;
        let mut admitted = None;
        let due = async {
            match old.next_due() {
                Some(at) => clock.until(at).await,
                None => pending().await,
            }
        };
        tokio::select! {
            report = reports.next() => match report {
                Some(Some(report)) => {
                    let answered: BTreeSet<_> =
                        report.relay_latency.iter().map(|(_, url, _)| url).collect();
                    let answers = relays.operators.each_ref().map(|url| answered.contains(url));
                    plan.report(answers, !answered.is_empty(), clock.now());
                }
                Some(None) => {}
                None => return,
            },
            statuses = homes.next() => {
                let Some(statuses) = statuses else { return };
                let home = relays.operators.each_ref().map(|url| home_status(&statuses, url));
                plan.home(home, clock.now(), clock.jitter());
                let now: BTreeSet<_> = statuses
                    .iter()
                    .filter(|s| s.is_connected())
                    .map(|s| s.url().clone())
                    .collect();
                new_home = !now.is_subset(&connected);
                connected = now;
                // One that admits us counts more than one that does not.
                let mut ours = statuses.iter().filter(|s| relays.operators.contains(s.url()));
                if home.contains(&Home::Connected) {
                    admitted = Some(true);
                } else if ours.any(|s| s.auth_denied_reason().is_some()) {
                    admitted = Some(false);
                }
            },
            () = registered.notified() => plan.check_now(clock.now(), |_| true),
            (i, result) = next_answer(&mut checks) => {
                tracing::debug!(relay = %relays.operators[i], ?result, "relay checked");
                plan.checked(i, result.is_ok(), clock.now(), clock.jitter());
                admitted = match &result {
                    Ok(()) => Some(true),
                    Err(error) => link_io::turned_away(error).then_some(false),
                };
            },
            () = due => plan.tick(clock.now(), clock.jitter()),
        }
        if let Some(admitted) = admitted {
            let Some(node) = weak.upgrade() else { return };
            if node.relay_answered(admitted).is_err() {
                return;
            }
        }
        for (i, url) in relays.operators.iter().enumerate() {
            let place = plan.operators[i].place;
            match place {
                Place::Checking(_) => {
                    checks[i].get_or_insert_with(|| transport.check(url.clone()));
                }
                Place::In | Place::Waiting(_) => checks[i] = None,
            }
            let include = place == Place::In;
            if include != (old.operators[i].place == Place::In) {
                relays.configure(&weak, &endpoint, url, include).await;
            }
        }
        let moved = old.public != plan.public;
        if moved {
            for url in &relays.public {
                relays.configure(&weak, &endpoint, url, plan.public).await;
            }
        }
        if moved || new_home {
            let Some(node) = weak.upgrade() else { return };
            let told = node.with_links(|links, _| {
                if moved {
                    links.home_changed(plan.public);
                }
                if new_home {
                    links.keeper.news_for_all();
                }
            });
            if told.is_err() {
                return;
            }
            node.driver.wake.notify_one();
        }
    }
}

#[cfg(test)]
#[path = "relays_tests.rs"]
pub(super) mod tests;
