//! Detached witnesses are not part of the signed triples. Share identical
//! proofs across voters without changing anyone's signed list. An event ID
//! can refer only to a full header already present in this removal.

use super::*;
use serde::{Deserializer, Serializer, de::Error as _};

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Entry<T> {
    Full(T),
    Shared(Id),
}

pub(crate) fn serialize<S: Serializer>(
    lists: &[Vec<Head>],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut seen = BTreeMap::new();
    let encoded: Vec<Vec<_>> = lists
        .iter()
        .map(|list| {
            list.iter()
                .map(|head| {
                    if seen.insert(head.event, head) == Some(head) {
                        Entry::Shared(head.event)
                    } else {
                        Entry::Full(head)
                    }
                })
                .collect()
        })
        .collect();
    encoded.serialize(serializer)
}

pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Vec<Head>>, D::Error> {
    let encoded = Vec::<Vec<Entry<Head>>>::deserialize(deserializer)?;
    if encoded.len() > 3 || encoded.iter().map(Vec::len).sum::<usize>() > MAX_TIPS {
        return Err(D::Error::custom("too many removal witnesses"));
    }
    // Check uniqueness before copying. A single large header can expand
    // at most once per signer, even on input with invalid signatures.
    let mut previous = BTreeMap::<Id, (usize, usize)>::new();
    let mut lists = Vec::<Vec<Head>>::new();
    for list in encoded {
        let mut seen = BTreeSet::new();
        let mut decoded = Vec::with_capacity(list.len());
        for item in list {
            let event = match &item {
                Entry::Full(head) => head.event,
                Entry::Shared(id) => *id,
            };
            if !seen.insert(event) {
                return Err(D::Error::custom("duplicate removal witness"));
            }
            decoded.push(match item {
                Entry::Full(head) => {
                    if let Some(&(voter, index)) = previous.get(&event)
                        && lists[voter][index] == head
                    {
                        return Err(D::Error::custom("repeated full removal witness"));
                    }
                    head
                }
                Entry::Shared(id) => {
                    let &(voter, index) = previous
                        .get(&id)
                        .ok_or_else(|| D::Error::custom("unknown removal witness"))?;
                    lists[voter][index].clone()
                }
            });
        }
        for (index, head) in decoded.iter().enumerate() {
            previous.insert(head.event, (lists.len(), index));
        }
        lists.push(decoded);
    }
    Ok(lists)
}
