//! Keep public relays out of Iroh's probe and home selection until needed.
use super::relay::{operators, public};
use iroh::{Endpoint, RelayConfig, RelayUrl, Watcher, endpoint::RelayStatus};
use std::{
    array,
    future::pending,
    time::{Duration, Instant},
};
use tokio::{sync::watch, task::JoinSet};

pub(super) struct Failover {
    changes: watch::Receiver<bool>,
    active: bool,
    // Dropping the set aborts the watcher, including its endpoint clone.
    _task: JoinSet<()>,
}

impl Failover {
    pub(super) fn new(endpoint: &Endpoint, enabled: bool) -> Self {
        let (tx, changes) = watch::channel(false);
        let mut task = JoinSet::new();
        if enabled {
            let endpoint = endpoint.clone();
            task.spawn(async move {
                endpoint.closed().run_until(track(&endpoint, tx)).await;
            });
        }
        Self {
            changes,
            active: false,
            _task: task,
        }
    }

    // Losing a select! race never interrupts a relay map change. Coalesce
    // transitions if the driver was busy when the operators recovered.
    pub(super) async fn next(&mut self) -> bool {
        let change = self
            .changes
            .wait_for(|active| *active != self.active)
            .await
            .map(|active| *active);
        match change {
            Ok(active) if self.changes.has_changed().is_ok() => {
                self.active = active;
                active
            }
            _ => pending().await,
        }
    }
}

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

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Operator {
    #[default]
    Candidate,
    // A successful QAD or HTTPS probe says nothing about WebSocket access.
    // Iroh will keep selecting the same fast but unusable home unless we
    // take it out of the map while trying the other operator.
    Excluded(Instant),
    // The other operator has since worked. Give this one another chance
    // before using public relays if that connection goes away.
    Standby,
    // Back in the map, but only an actual connection clears the failure.
    Retrying,
}

impl Operator {
    fn included(self) -> bool {
        matches!(self, Self::Candidate | Self::Retrying)
    }
}

#[derive(Clone, Copy, Default)]
struct Plan {
    operator: [Operator; 2],
    public: bool,
}

impl Plan {
    fn observe(&mut self, probes: [bool; 2], home: [Home; 2], public_reached: bool, now: Instant) {
        let connected = home.contains(&Home::Connected);
        for (state, status) in self.operator.iter_mut().zip(home) {
            match status {
                Home::Connected => *state = Operator::Candidate,
                Home::Failed if state.included() => *state = Operator::Excluded(now),
                _ if connected && !state.included() => *state = Operator::Standby,
                _ => {}
            }
        }

        if connected
            || self
                .operator
                .iter()
                .zip(probes)
                .any(|(&state, reached)| reached && state == Operator::Candidate)
        {
            self.public = false;
        } else if self.operator.contains(&Operator::Standby) {
            // Removing the failed home and restoring the standby both
            // trigger a new report; the current report predates the swap.
            for state in &mut self.operator {
                if *state == Operator::Standby {
                    *state = Operator::Candidate;
                }
            }
        } else if !probes.contains(&true) || !self.operator.contains(&Operator::Candidate) {
            self.public = true;
        }
        // If only the failed home was probed, wait for the fresh report
        // triggered by its removal before concluding the other is down.

        // If nothing public answers, keep both operators in the map:
        // otherwise a network outage could leave us with identical empty
        // reports and no way to observe operator recovery. Once a public
        // alternative answers, don't let reports triggered by map edits
        // immediately reinstate a rejected home. No timer of our own.
        if self.public {
            for state in &mut self.operator {
                if let Operator::Excluded(since) = *state
                    && (!public_reached || now.duration_since(since) >= Duration::from_secs(60))
                {
                    *state = Operator::Retrying;
                }
            }
        }
    }
}

async fn configure(endpoint: &Endpoint, url: &RelayUrl, include: bool) {
    if include {
        endpoint
            .insert_relay(url.clone(), RelayConfig::from(url.clone()).into())
            .await;
    } else {
        endpoint.remove_relay(url).await;
    }
}

async fn track(endpoint: &Endpoint, changes: watch::Sender<bool>) {
    let mut reports = endpoint.net_report();
    let mut homes = endpoint.home_relay_status();
    let mut plan = Plan::default();
    loop {
        if let Some(report) = reports.get() {
            let statuses = homes.get();
            let probes = array::from_fn(|i| {
                report
                    .relay_latency
                    .iter()
                    .any(|(_, url, _)| url == &operators()[i])
            });
            let home = array::from_fn(|i| home_status(&statuses, &operators()[i]));
            let public_reached = plan.public
                && (statuses
                    .iter()
                    .any(|s| s.is_connected() && public().contains(s.url()))
                    || report
                        .relay_latency
                        .iter()
                        .any(|(_, url, _)| public().contains(url)));
            let old = plan;
            plan.observe(probes, home, public_reached, Instant::now());
            for (i, url) in operators().iter().enumerate() {
                if old.operator[i].included() != plan.operator[i].included() {
                    configure(endpoint, url, plan.operator[i].included()).await;
                }
            }
            if old.public != plan.public {
                for url in public() {
                    configure(endpoint, url, plan.public).await;
                }
                changes.send_replace(plan.public);
            }
        }
        tokio::select! {
            report = reports.updated() => if report.is_err() { return; },
            status = homes.updated() => if status.is_err() { return; },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Home::*, *};

    #[test]
    fn either_operator_prevents_fallback_even_if_its_probe_is_missing_while_connected() {
        let mut plan = Plan::default();
        let now = Instant::now();
        for probes in [[true, true], [true, false], [false, true]] {
            plan.observe(probes, [Unknown; 2], false, now);
            assert!(!plan.public);
        }
        plan.observe([false; 2], [Unknown, Connected], false, now);
        assert!(!plan.public);
        plan.observe([false; 2], [Unknown; 2], false, now);
        assert!(plan.public);
        assert!(plan.operator.into_iter().all(Operator::included));
        plan.observe([true, false], [Unknown; 2], true, now);
        assert!(!plan.public);
    }

    #[test]
    fn failed_home_gives_the_unmeasured_operator_its_own_report() {
        let now = Instant::now();
        let mut plan = Plan::default();
        plan.observe([false, true], [Unknown, Failed], false, now);
        assert!(!plan.public);
        assert_eq!(plan.operator.map(Operator::included), [true, false]);
        let mut unreachable = plan;
        unreachable.observe([false; 2], [Unknown; 2], false, now);
        assert!(unreachable.public);
        assert!(unreachable.operator.into_iter().all(Operator::included));
        plan.observe([true, false], [Connected, Unknown], false, now);
        assert!(!plan.public);
        plan.observe([true, false], [Failed, Unknown], false, now);
        assert!(!plan.public);
        assert_eq!(plan.operator.map(Operator::included), [false, true]);
    }

    #[test]
    fn successful_probes_cannot_undo_two_websocket_rejections() {
        let mut plan = Plan::default();
        let now = Instant::now();
        plan.observe([true; 2], [Failed, Unknown], false, now);
        assert!(!plan.public);
        plan.observe([true; 2], [Unknown, Failed], false, now);
        assert!(plan.public);
        assert!(plan.operator.into_iter().all(Operator::included));
        plan.observe([true; 2], [Failed, Unknown], true, now);
        plan.observe([true; 2], [Unknown, Failed], true, now);
        plan.observe([true; 2], [Unknown; 2], true, now);
        assert!(plan.public);
        assert_eq!(plan.operator.map(Operator::included), [false; 2]);

        let later = now + Duration::from_secs(90);
        plan.observe([false; 2], [Unknown; 2], true, later);
        assert!(plan.operator.into_iter().all(Operator::included));
        plan.observe([true; 2], [Unknown; 2], true, later);
        assert!(plan.public);
        plan.observe([true; 2], [Failed, Unknown], true, later);
        assert!(plan.public);
        plan.observe([true; 2], [Unknown, Connected], true, later);
        assert!(!plan.public);
    }

    #[tokio::test]
    async fn cancelled_wait_resumes_with_only_the_current_route_change() {
        let (tx, changes) = watch::channel(false);
        let mut watcher = Failover {
            changes,
            active: false,
            _task: JoinSet::new(),
        };
        tokio::select! {
            biased;
            _ = watcher.next() => panic!("signalled before a report"),
            () = std::future::ready(()) => {}
        }
        tx.send_replace(true);
        assert!(watcher.next().await);
        tx.send_replace(false);
        tx.send_replace(true);
        tokio::select! {
            biased;
            _ = watcher.next() => panic!("reported a stale recovery"),
            () = std::future::ready(()) => {}
        }
        tx.send_replace(false);
        assert!(!watcher.next().await);
    }

    #[tokio::test]
    async fn disabled_and_closed_watchers_never_signal() -> super::super::Result<()> {
        let endpoint = Endpoint::builder(iroh::endpoint::presets::Minimal)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")?
            .bind()
            .await?;
        let mut disabled = Failover::new(&endpoint, false);
        let mut enabled = Failover::new(&endpoint, true);
        endpoint.close().await;
        assert!(enabled.changes.changed().await.is_err());
        tokio::select! {
            biased;
            _ = disabled.next() => panic!("disabled watcher signalled"),
            _ = enabled.next() => panic!("closed watcher signalled"),
            () = std::future::ready(()) => {}
        }
        Ok(())
    }
}
