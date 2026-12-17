//! Durable metadata for one authenticated pair. All I/O is confined to
//! the profile directory. Release a publication only after committing it.

use std::{io, path::Path};

use crate::{Peer, publication};
pub use lalia_core::catalog::Message;
use lalia_core::catalog::State;
use serde_json::Value;

pub type Effects = publication::Effects<Message, &'static str>;

pub struct Coordinator {
    state: State,
    store: publication::Store,
}

impl Coordinator {
    pub fn open(dir: &Path, peer: Peer, local: &str, remote: &str) -> io::Result<Self> {
        let (store, bytes) = publication::Store::open(dir, "catalog", "json", local, remote)?;
        let state = State::open(peer, local, remote, bytes.as_deref()).map_err(io::Error::other)?;
        Ok(Self { state, store })
    }

    fn commit(&mut self, next: State) -> Result<(), &'static str> {
        self.store
            .commit(&[&next.save().map_err(|_| "storage")?])
            .map_err(|_| {
                if self.store.uncertain {
                    "reopen"
                } else {
                    "storage"
                }
            })?;
        self.state = next;
        Ok(())
    }

    pub fn line(&mut self, line: &[u8]) -> Option<Effects> {
        self.command(serde_json::from_slice(line).ok()?)
    }

    pub fn command(&mut self, mut value: Value) -> Option<Effects> {
        if value["op"] != "catalog" {
            return None;
        }
        let seq = value["seq"].as_u64();
        let result = if self.store.uncertain {
            Err("reopen")
        } else if seq.is_none() && !value["seq"].is_null() {
            Err("invalid_command")
        } else {
            serde_json::from_value(value["action"].take())
                .map_err(|_| "invalid_command")
                .and_then(|action| {
                    let mut next = self.state.clone();
                    let message = next.command(action)?;
                    if message.is_some() {
                        self.commit(next)?;
                    } else {
                        self.state = next;
                    }
                    Ok(message.into_iter().collect())
                })
        };
        Some(Effects {
            seq,
            ..Effects::result(result)
        })
    }

    pub fn receive(&mut self, authenticated: &str, message: Message) -> Effects {
        let mut next = self.state.clone();
        let result = if self.store.uncertain {
            Err("reopen")
        } else {
            next.receive(authenticated, message).and_then(|changed| {
                if changed {
                    self.commit(next)?;
                }
                Ok(changed)
            })
        };
        Effects::received(result)
    }

    pub fn connected(&self) -> Effects {
        Effects::result(if self.store.uncertain {
            Err("reopen")
        } else {
            Ok(self.state.replay())
        })
    }

    pub fn view(&self) -> Value {
        if self.store.uncertain {
            Value::Null
        } else {
            self.state.view()
        }
    }
}
