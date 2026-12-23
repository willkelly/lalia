//! The comparison, version and membership histories use a fixed roster.
//! Only channels have installed keys. All three devices read those channels;
//! no input wraps a channel key. Membership changes can queue empty DM jobs.
//! The Personal chat of every member has a job as well, which owes nothing.
use super::*;

pub(crate) struct FixedShares {
    jobs: Shares,
    keys: Vec<PersistedSenderKey>,
}

impl FixedShares {
    /// `members` are those with a device in the roster.
    pub fn new(
        store: &CoreStore,
        rooms: &[AudienceId],
        members: &[u8],
        book: Option<&PersistedKeyBook>,
    ) -> Self {
        let jobs = positions(store, &store.sync().unwrap().jobs(0).unwrap());
        assert_eq!(
            jobs.keys().copied().collect::<BTreeSet<_>>(),
            rooms
                .iter()
                .copied()
                .chain(members.iter().map(|&p| home(p)))
                .collect()
        );
        let keys = book.map(|b| b.keys.clone()).unwrap_or_default();
        let expected = Self { jobs, keys };
        expected.check(store);
        expected
    }

    fn owed(
        &self,
        a: AudienceId,
        covered: impl Iterator<Item = Need>,
    ) -> BTreeMap<Need, (u8, &PersistedSenderKey)> {
        oracle::owed(
            a.is_channel_id(),
            [1, 2, 3],
            self.keys.iter().filter(|k| k.audience_id == a),
            |k| [1, 2, 3].map(id).contains(&k.sender_device),
            |_, _| true,
            |k, d| (id(d), k.sender_device, k.key_id),
            covered,
        )
    }

    pub fn check(&self, store: &CoreStore) {
        assert_eq!(
            positions(store, &store.sync().unwrap().jobs(0).unwrap()),
            self.jobs
        );
        assert_eq!(store.load_key_book().unwrap().keys, self.keys);
        for (&a, p) in &self.jobs {
            let owed = self.owed(a, std::iter::empty());
            check_page(store, p, owed.into_keys().collect());
        }
    }

    pub fn fresh(&mut self, store: &CoreStore, a: AudienceId, generation: i64) {
        let job = store
            .sync()
            .unwrap()
            .job(JobKind::Share, Some(a), None)
            .unwrap()
            .unwrap();
        assert!(job.position.generation > generation);
        self.jobs.insert(a, job.position);
        self.check(store);
    }

    pub fn withdraw(
        &mut self,
        store: &CoreStore,
        a: AudienceId,
        sender: DeviceId,
        generation: i64,
    ) {
        let n = self.keys.len();
        self.keys.retain(|k| k.sender_device != sender);
        assert_eq!(self.keys.len(), n - 1);
        self.fresh(store, a, generation);
    }

    pub fn finish(mut self, store: &mut CoreStore) {
        self.check(store);
        while let Some((a, p)) = self.jobs.pop_first() {
            let high = store.sync().unwrap().high_water(a).unwrap();
            let outputs = commit(
                store,
                p,
                self.owed(a, std::iter::empty()),
                high,
                std::iter::empty(),
            );
            let covered = outputs.iter().map(|c| {
                let ControlFact::Wrap(k, d) = &c.fact else {
                    unreachable!()
                };
                (*d, k.sender_device, k.key_id)
            });
            assert!(self.owed(a, covered).is_empty());
            self.check(store);
        }
    }
}
