//! Only the initial correlated snapshot opens device-local recall. The
//! driver serializes commits under the profile lock.
use super::{Id, Result, Value, seal};
use lalia::network_commands::{Entry, LIMIT, State, UNAVAILABLE, open_legacy_repairing, valid};
use serde::Serialize;
use std::{collections::VecDeque, io::Write, path::Path, sync::mpsc, thread};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

const BUSY: &str = "Command history queue is full. This command was not saved.";

struct Command {
    text: Zeroizing<String>,
    target: Zeroizing<Option<String>>,
}

impl Command {
    fn take(value: &mut Value) -> Result<Self> {
        let Value::String(text) = &mut value["text"] else {
            return Err("Invalid command history request.".into());
        };
        let text = Zeroizing::new(std::mem::take(text));
        let target = match &mut value["target"] {
            Value::Null => None,
            Value::String(target) => Some(std::mem::take(target)),
            _ => return Err("Invalid command history request.".into()),
        };
        Ok(Self {
            text,
            target: Zeroizing::new(target),
        })
    }

    fn entry(&self) -> Entry<'_> {
        (&self.text, self.target.as_deref())
    }
}

impl Serialize for Command {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.entry().serialize(serializer)
    }
}

// Wipe rejected and extra request fields too. The two admitted strings
// move directly into the queue without a second plaintext allocation.
pub(super) use seal::wipe;

struct Save {
    command: Command,
    done: oneshot::Sender<()>,
}

pub(super) struct Loaded {
    history: Option<Vec<Command>>,
    warning: Option<&'static str>,
}

impl Loaded {
    pub(super) fn write(self, mut out: impl Write, snapshot: &mut Value) -> std::io::Result<()> {
        #[derive(Serialize)]
        struct Reply<'a> {
            #[serde(flatten)]
            snapshot: &'a Value,
            #[serde(skip_serializing_if = "Option::is_none")]
            command_history: Option<Vec<Command>>,
        }
        if let Some(warning) = self.warning {
            let prior = snapshot["network_warning"].as_str().unwrap_or("");
            snapshot["network_warning"] = format!("{prior} {warning}").trim().into();
        }
        // Serialize from the protected entries rather than placing a
        // plaintext copy in the general-purpose JSON snapshot.
        serde_json::to_writer(
            &mut out,
            &Reply {
                snapshot,
                command_history: self.history,
            },
        )?;
        writeln!(out)
    }
}

// Keep correlations on the driver side. A panic or storage failure drops
// the outstanding senders, yielding one failure for each accepted request.
enum Pending {
    Open(oneshot::Receiver<Loaded>),
    Save(oneshot::Receiver<()>),
}

#[derive(Default)]
pub(super) struct Driver {
    sender: Option<mpsc::SyncSender<Save>>,
    worker: Option<thread::JoinHandle<()>>,
    pending: VecDeque<(u64, Pending)>,
}

impl Driver {
    pub(super) fn start(&mut self, seq: u64, dir: &Path, key: seal::Key, genesis: Id) -> bool {
        self.launch(seq, dir, key, genesis, || {})
    }

    fn launch(
        &mut self,
        seq: u64,
        dir: &Path,
        key: seal::Key,
        genesis: Id,
        before_save: impl Fn() + Send + 'static,
    ) -> bool {
        if self.sender.is_some() {
            return false;
        }
        let dir = dir.to_owned();
        let (sender, saves) = mpsc::sync_channel::<Save>(LIMIT);
        let (opened, result) = oneshot::channel();
        self.sender = Some(sender);
        self.pending.push_back((seq, Pending::Open(result)));
        self.worker = thread::Builder::new()
            .name("command-history".into())
            .spawn(move || {
                let Ok((cache, warning)) = open_legacy_repairing(&dir, &key, genesis) else {
                    return;
                };
                let history = cache
                    .entries()
                    .map(|(text, target)| Command {
                        text: Zeroizing::new(text.to_owned()),
                        target: Zeroizing::new(target.map(str::to_owned)),
                    })
                    .collect();
                let _ = opened.send(Loaded {
                    history: Some(history),
                    warning,
                });
                let mut state = State::Ready(cache);
                for Save { command, done } in saves {
                    before_save();
                    if state
                        .remember(&dir, &key, genesis, command.entry())
                        .is_err()
                    {
                        return;
                    }
                    let _ = done.send(());
                }
            })
            .inspect_err(|error| eprintln!("Could not start command history worker: {error}"))
            .ok();
        true
    }

    pub(super) fn remember(&mut self, seq: u64, mut request: Value) -> Result<()> {
        let entry = Command::take(&mut request);
        wipe(&mut request);
        let command = entry?;
        if !valid(command.entry()) {
            return Err("Invalid command history entry.".into());
        }
        let opening = matches!(self.pending.front(), Some((_, Pending::Open(_))));
        if self.pending.len() - usize::from(opening) >= LIMIT {
            return Err(BUSY.into());
        }
        let (done, result) = oneshot::channel();
        self.sender
            .as_ref()
            .ok_or(UNAVAILABLE)?
            .try_send(Save { command, done })
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => BUSY,
                mpsc::TrySendError::Disconnected(_) => UNAVAILABLE,
            })?;
        self.pending.push_back((seq, Pending::Save(result)));
        Ok(())
    }

    pub(super) async fn next(&mut self) -> (u64, Option<String>, Option<Loaded>) {
        let Some((seq, pending)) = self.pending.front_mut() else {
            return std::future::pending().await;
        };
        let result = match pending {
            Pending::Open(reply) => (
                *seq,
                None,
                Some(reply.await.unwrap_or(Loaded {
                    history: None,
                    warning: Some(UNAVAILABLE),
                })),
            ),
            Pending::Save(reply) => (*seq, reply.await.err().map(|_| UNAVAILABLE.into()), None),
        };
        self.pending.pop_front();
        result
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            // The worker has no dependency on a running event loop or on
            // its replies being read. Join even during error unwinding.
            let join = || {
                if worker.join().is_err() {
                    eprintln!("Command history worker stopped unexpectedly.");
                }
            };
            if tokio::runtime::Handle::try_current().is_ok_and(|handle| {
                handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
            }) {
                tokio::task::block_in_place(join);
            } else {
                join();
            }
        }
    }
}

#[cfg(test)]
#[path = "command_tests.rs"]
mod tests;
