//! Legacy author-side courier plans. These are private journal records,
//! not authority to transmit a parcel.
use super::{Id, wire};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Wrap {
    pub reader: Id,
    pub ticket: Id,
    #[serde(with = "wire")]
    pub data: Vec<u8>,
}

// Each frame, including a 20 KiB body and its first eight wraps, fits
// the shared 64 KiB journal limit even after hex expansion.
pub const PAGE: usize = 8;

#[derive(Serialize, Deserialize)]
pub struct Page {
    pub event: Id,
    pub courier: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_term: Option<Id>,
    pub expires: u64,
    #[serde(with = "wire")]
    pub body: Vec<u8>,
    pub wraps: Vec<Wrap>,
    pub more: bool,
}

impl Page {
    pub fn pages(self) -> impl Iterator<Item = Self> {
        let mut wraps = self.wraps.into_iter();
        let mut body = self.body;
        std::iter::from_fn(move || {
            if wraps.len() == 0 {
                return None;
            }
            Some(Page {
                event: self.event,
                courier: self.courier,
                holder_term: self.holder_term,
                expires: self.expires,
                body: std::mem::take(&mut body),
                wraps: wraps.by_ref().take(PAGE).collect(),
                more: wraps.len() != 0,
            })
        })
    }
}

#[derive(Copy, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Stored,
    Declined,
    Refused,
}

#[derive(Serialize, Deserialize)]
pub struct Deposit {
    pub peer: Id,
    pub position: usize,
    pub ticket: Id,
    pub outcome: Outcome,
}

#[derive(Serialize, Deserialize)]
pub struct Withdrawn {
    pub peer: Id,
}
