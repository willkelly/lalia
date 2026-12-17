//! One interpretation of the signed parent commitment. An invitation has
//! one direct dependency. A governance decision observes the entire past
//! of its tips, even controls that have no effect in the projection.

use super::*;

// A replay may have a million controls. Bound the combined bitsets even
// when many long, interleaved branches have almost no common prefix.
pub(super) const CACHE_WORDS: usize = (8 * 1024 * 1024) / size_of::<u64>();

#[derive(Debug)]
struct Past {
    prefix: usize,
    words: Vec<u64>,
}

impl Past {
    // Cache the expansion already needed to validate a decision. Trim
    // both the common prefix and any trailing concurrent controls.
    fn cache(included: &[bool], left: &mut usize) -> Option<Arc<Self>> {
        let prefix = included.iter().take_while(|&&seen| seen).count();
        let end = included.iter().rposition(|&seen| seen).map_or(0, |i| i + 1);
        let len = (end - prefix).div_ceil(64);
        *left = left.checked_sub(len)?;
        let mut words = vec![0; len];
        for (i, &seen) in included[prefix..end].iter().enumerate() {
            if seen {
                words[i / 64] |= 1 << (i % 64);
            }
        }
        Some(Arc::new(Self { prefix, words }))
    }

    fn contains(&self, i: usize) -> bool {
        let Some(offset) = i.checked_sub(self.prefix) else {
            return true;
        };
        self.words
            .get(offset / 64)
            .is_some_and(|word| word & (1 << (offset % 64)) != 0)
    }
}

#[derive(Clone, Debug, Default)]
struct Row {
    // No edges means *all* earlier positions: genesis or a frontier join.
    edges: Vec<usize>,
    cached: Option<Arc<Past>>,
}

/// Topological positions are local to this replay. Only IDs cross the wire.
/// Keep space linear in the evidence, not a copy of every transitive set.
#[derive(Clone, Debug)]
pub(super) struct Ancestry {
    order: Vec<Id>,
    positions: BTreeMap<Id, usize>,
    rows: Vec<Row>,
    words_left: usize,
    tips: BTreeSet<Id>,
}

impl Ancestry {
    pub(super) fn with_cache_words(genesis: Id, words_left: usize) -> Self {
        Self {
            order: vec![genesis],
            positions: BTreeMap::from([(genesis, 0)]),
            rows: vec![Row::default()],
            words_left,
            tips: BTreeSet::from([genesis]),
        }
    }

    #[cfg(test)]
    pub(super) fn cached_words(&self) -> usize {
        self.rows
            .iter()
            .filter_map(|row| row.cached.as_ref())
            .map(|past| past.words.capacity())
            .sum()
    }

    pub(super) fn relay_order(&self) -> &[Id] {
        &self.order[1..]
    }

    pub(super) fn frontier(&self) -> Vec<Id> {
        self.tips.iter().copied().collect()
    }

    pub(super) fn sorted(&self) -> Vec<Id> {
        self.positions.keys().copied().collect()
    }

    pub(super) fn contains(&self, id: &Id) -> bool {
        self.positions.contains_key(id)
    }

    pub(super) fn ready(&self, change: &Change) -> bool {
        change.parents.iter().all(|p| self.contains(p))
    }

    /// Add in dependency order. The caller authenticates *every* wire,
    /// including duplicates, before using the resulting graph.
    pub(super) fn insert(&mut self, change: &Change) -> Result<bool, Error> {
        if self.contains(&change.id) {
            return Ok(false);
        }
        let parents = &change.parents;
        let row = if self.tips.iter().eq(parents) {
            Row::default()
        } else {
            let edges = self.indices(parents)?;
            let cached = if !matches!(change.action, Action::Invite { .. } | Action::Device { .. })
            {
                Past::cache(&self.expand(&edges)?, &mut self.words_left)
            } else {
                None
            };
            Row { edges, cached }
        };
        for parent in parents {
            self.tips.remove(parent);
        }
        self.tips.insert(change.id);
        self.positions.insert(change.id, self.order.len());
        self.order.push(change.id);
        self.rows.push(row);
        Ok(true)
    }

    // Walk toward genesis without recursion or revisiting shared paths.
    // The seeds need not themselves be tips. A seed is marked only if
    // reached from another seed, so we can detect redundant citations.
    fn ancestors(&self, seeds: &[usize]) -> Vec<bool> {
        let mut ancestors = vec![false; self.order.len()];
        let mut pending = seeds.to_vec();
        let mut prefix = 0;
        while let Some(i) = pending.pop() {
            if i < prefix {
                continue;
            }
            if self.rows[i].edges.is_empty() {
                ancestors[prefix..i].fill(true);
                prefix = i;
            }
            for &parent in &self.rows[i].edges {
                if !ancestors[parent] {
                    ancestors[parent] = true;
                    pending.push(parent);
                }
            }
        }
        ancestors
    }

    // Only invitations and over-budget rows need the original graph walk.
    fn lookup(&self, i: usize) -> impl Fn(usize) -> bool + '_ {
        let row = &self.rows[i];
        let walked = (!row.edges.is_empty() && row.cached.is_none()).then(|| self.ancestors(&[i]));
        move |j| match &row.cached {
            Some(past) => past.contains(j),
            None => walked.as_ref().is_none_or(|seen| seen[j]),
        }
    }

    pub(super) fn includes(&self, decision: &Id, id: &Id) -> bool {
        let i = self.positions[decision];
        let j = self.positions[id];
        j < i && self.lookup(i)(j)
    }

    /// Positions in relay order, excluding the already pinned genesis.
    pub(super) fn observed(&self, id: &Id) -> impl Iterator<Item = usize> {
        let i = self.positions[id];
        let seen = self.lookup(i);
        (1..i).filter_map(move |j| seen(j).then_some(j - 1))
    }

    fn indices(&self, parents: &[Id]) -> Result<Vec<usize>, Error> {
        if parents.len() > MAX_SET_IDS {
            return Err(Error::Record(signed::Error::Limit));
        }
        if !parents.is_sorted_by(|a, b| a < b) {
            return Err(Error::InvalidProof);
        }
        if parents.is_empty() {
            return Err(Error::MissingParent);
        }
        parents
            .iter()
            .map(|id| self.positions.get(id).copied().ok_or(Error::MissingParent))
            .collect()
    }

    // The old encoding includes genesis and must list *every* ancestor.
    // Otherwise require the unique antichain, never a partial mixture.
    fn expand(&self, seeds: &[usize]) -> Result<Vec<bool>, Error> {
        let mut included = self.ancestors(seeds);
        let full = seeds.contains(&0);
        if !full && seeds.iter().any(|&i| included[i]) {
            return Err(Error::InvalidProof);
        }
        for &i in seeds {
            included[i] = true;
        }
        if full && included.iter().filter(|&&b| b).count() != seeds.len() {
            return Err(Error::MissingParent);
        }
        Ok(included)
    }

    pub(super) fn snapshot(&self, parents: &[Id]) -> Result<BTreeSet<Id>, Error> {
        let included = self.expand(&self.indices(parents)?)?;
        Ok(self
            .positions
            .iter()
            .filter_map(|(&id, &i)| included[i].then_some(id))
            .collect())
    }
}
