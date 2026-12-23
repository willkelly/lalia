//! Count rows in the independent sorted product, including skipped keys. Only
//! committed inputs determine the start of the next interval.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Boundary {
    #[default]
    Start,
    AtReader(DeviceId),
    Passed(Need),
    Inside(Need, DeviceId),
}
impl Boundary {
    pub fn partial(self) -> Option<(Need, DeviceId)> {
        match self {
            Self::Inside(need, signer) => Some((need, signer)),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Prefix {
    pub start: Boundary,
    pub end: Option<Boundary>,
    pub examined: usize,
    pub missing: Vec<Need>,
    pub total: usize,
}
impl Prefix {
    pub fn new(m: &Model, r: Room, start: Boundary, owed: &BTreeMap<Need, (u8, Key)>) -> Self {
        use Boundary::*;
        let mut page = Self {
            start,
            end: None,
            examined: 0,
            missing: Vec::new(),
            total: owed.len(),
        };
        if !m.writes(r, W) {
            assert!(owed.is_empty());
            return page;
        }
        let keys: BTreeMap<_, _> = m
            .keys
            .keys()
            .filter(|(a, _)| *a == r)
            .map(|&(_, k)| ((id(k.0), k.k()), k))
            .collect();
        // Each distinct signer contributes once, up to the first cover.
        let mut sources = BTreeMap::<Need, BTreeMap<DeviceId, bool>>::new();
        for (_, w) in m.wraps(r) {
            sources
                .entry(w.key.need(w.to))
                .or_default()
                .insert(id(w.by), m.role(r, w.by, w.key, w.to));
        }
        let readers = m.readers(r).eligible;
        let from = match start {
            Start => None,
            AtReader(d) | Passed((d, ..)) | Inside((d, ..), _) => Some(d),
        };
        'product: for d in readers.into_iter().filter(|&d| from.is_none_or(|x| d >= x)) {
            let to = DEVICES.into_iter().find(|&x| id(x) == d).unwrap();
            page.examined += 1;
            if page.examined >= 999 {
                page.end = Some(AtReader(d));
                break;
            }
            for (&(s, k), &key) in &keys {
                let need = (d, s, k);
                if matches!(start, Passed(n) if need <= n)
                    || matches!(start, Inside(n, _) if need < n)
                {
                    continue;
                }
                let resume = start.partial().filter(|&(n, _)| n == need).map(|(_, e)| e);
                page.examined += usize::from(resume.is_none());
                if m.head.listed(key.0) && m.role(r, W, key, to) {
                    for (&e, &effective) in sources.get(&need).into_iter().flatten() {
                        if resume.is_some_and(|prev| e <= prev) {
                            continue;
                        }
                        page.examined += 1;
                        if effective {
                            break;
                        }
                        if page.examined == 1000 {
                            page.end = Some(Inside(need, e));
                            break 'product;
                        }
                    }
                }
                if owed.contains_key(&need) {
                    page.missing.push(need);
                }
                // A fresh key and its first probe must both fit.
                if page.examined >= 999 || page.missing.len() == 256 {
                    page.end = Some(Passed(need));
                    break 'product;
                }
            }
        }
        // A saved prefix cannot leave an earlier need behind. Check the
        // entire suffix independently of how many wraps this page emits.
        let finished: Vec<_> = owed
            .keys()
            .copied()
            .take_while(|&n| match page.end {
                Some(Passed(end)) => n <= end,
                Some(Inside(end, _)) => n < end,
                Some(AtReader(d)) => n.0 < d,
                Some(Start) => false,
                None => true,
            })
            .collect();
        assert_eq!(page.missing, finished);
        page
    }
}
