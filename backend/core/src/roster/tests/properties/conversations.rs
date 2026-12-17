use super::*;
use crate::{
    Envelope, GENERAL_CHAT, SAFE_CHAT,
    history::{
        Error::Unauthorized,
        channel::{Channel, General},
    },
    safe::Wire,
};

// Independent three-post chains at identical positions in both conversations.
struct Runs {
    packets: [(Wire, Vec<u8>); 3],
    safe_tip: Head,
    general_tip: Head,
}

const ALL: [bool; 3] = [true; 3];
const NONE: [bool; 3] = [false; 3];
const TIP_ONLY: [bool; 3] = [false, false, true];

impl Runs {
    fn sign(roster: &Roster, name: &str, authors: [&PostGrant; 3]) -> Self {
        let mut safe = Channel::from_roster(roster).unwrap();
        let mut general = General::open(roster).unwrap();
        let packets = std::array::from_fn(|i| {
            let post = |chat: &str| Envelope {
                chat: chat.into(),
                id: format!("{name}-{i}"),
                text: name.into(),
                ts: Some(1),
                reply: None,
                extensions: Default::default(),
            };
            let wire = safe
                .compose(authors[i], &key(46), &post(SAFE_CHAT))
                .unwrap();
            safe.stage_roster(roster, &wire, 1, false)
                .unwrap()
                .unwrap()
                .install();
            let bytes = general
                .compose(roster, authors[i], &key(46), &post(GENERAL_CHAT))
                .unwrap();
            general.stage(roster, &bytes, 1).unwrap().install();
            (wire, bytes)
        });
        let tip = |channel| {
            let mut heads = roster.heads(authors[2].account, channel).unwrap();
            assert_eq!(heads.len(), 1);
            heads.pop().unwrap()
        };
        Self {
            packets,
            safe_tip: tip(&safe),
            general_tip: tip(general.history()),
        }
    }

    fn check(&self, roster: &Roster, safe_allowed: [bool; 3], general_allowed: [bool; 3]) {
        let mut safe = Channel::from_roster(roster).unwrap();
        let mut general = General::open(roster).unwrap();
        // Even a winning tip cannot prove #1 until #2 has been verified.
        let expected = |allowed: bool| allowed.then_some(()).ok_or(Unauthorized);
        for (step, i) in [0, 2, 1, 0].into_iter().enumerate() {
            let (wire, bytes) = &self.packets[i];
            assert_eq!(
                safe.stage_roster(roster, wire, 1, false)
                    .map(|post| post.unwrap().install()),
                expected(step > 0 && safe_allowed[i]),
                "Safe index {i}"
            );
            assert_eq!(
                general.stage(roster, bytes, 1).map(|post| post.install()),
                expected(step > 0 && general_allowed[i]),
                "General index {i}"
            );
        }
    }
}

#[test]
fn concurrent_founder_cuts_keep_both_exact_histories() {
    let author = live(&BASE, 6);
    let [left, right, other] =
        ["left", "right", "other"].map(|name| Runs::sign(&BASE, name, [&author; 3]));
    let decide = |run: &Runs| {
        let mut tips = [run.safe_tip.clone(), run.general_tip.clone()];
        tips.sort_unstable_by_key(Head::position);
        BASE.remove(&key(1), author.account, &tips).unwrap()
    };
    let merged = converge(&decide(&left), &decide(&right));
    left.check(&merged, ALL, ALL);
    right.check(&merged, ALL, ALL);
    other.check(&merged, NONE, NONE);
}

#[test]
fn founder_overrides_only_the_conversation_it_witnessed() {
    let author = live(&BASE, 6);
    // The cuts name competing revisions of one stable account.
    let (_, initial) = genesis();
    let fork = initial.invite(&key(41), devices(6, &[6, 7])).unwrap();
    let rival = live(&fork, 6);
    assert_ne!(rival.account, author.account);
    let founder = Runs::sign(&fork, "founder", [&rival; 3]);
    let trustee = Runs::sign(&BASE, "trustee", [&author; 3]);
    let other = Runs::sign(&BASE, "other", [&author; 3]);
    let proposal = request(&BASE, Decision::Remove(author.account));
    let approvals = votes_with(
        &BASE,
        &proposal,
        [
            (
                2,
                vec![trustee.safe_tip.clone(), trustee.general_tip.clone()],
            ),
            (3, vec![other.safe_tip.clone()]),
            (4, vec![other.general_tip.clone()]),
        ],
    );
    let quorum = BASE.combine(&proposal, &approvals).unwrap();
    let both = BASE.merge(fork.directory()).unwrap();
    let votes = quorum.control(&added(&BASE, &quorum)).unwrap();
    for (tip, safe, general) in [
        (&founder.safe_tip, ALL, NONE),
        (&founder.general_tip, NONE, ALL),
    ] {
        let direct = fork
            .remove(&key(1), rival.account, std::slice::from_ref(tip))
            .unwrap();
        let proof = direct.control(&added(&fork, &direct)).unwrap();
        let merged = both.append(&votes).unwrap().append(&proof).unwrap();
        let reverse = both.append_all([proof.as_slice(), &votes]).unwrap();
        let replay = merged
            .directory()
            .verify(&BASE.pin(), merged.tip())
            .unwrap();
        assert_same(&merged, &reverse);
        assert_same(&merged, &replay);
        assert_eq!(replay.active(&endpoint(6)), None);
        founder.check(&replay, safe, general);
        trustee.check(&replay, general, safe);
        other.check(&replay, general, safe);
    }
}

#[test]
fn a_founder_cannot_lend_its_admission_to_a_trustee_chain() {
    let author = live(&BASE, 6);
    let (_, founder) = genesis();
    let other = founder
        .invite(&key(41), account(5))
        .unwrap()
        .invite(&key(45), account(6))
        .unwrap();
    let alternate = live(&other, 6);
    assert_ne!(author.membership, alternate.membership);
    let both = converge(&BASE, &other);
    let trustee = Runs::sign(&both, "gap", [&author, &alternate, &author]);
    let direct = Runs::sign(&other, "alternate", [&alternate; 3]);
    for (founder_tip, trustee_tip, safe, general) in [
        (&direct.safe_tip, &trustee.general_tip, NONE, TIP_ONLY),
        (&direct.general_tip, &trustee.safe_tip, TIP_ONLY, NONE),
    ] {
        let removal = other
            .remove(&key(1), author.account, std::slice::from_ref(founder_tip))
            .unwrap();
        let quorum = BASE
            .remove_together(
                [&key(2), &key(3), &key(4)],
                author.account,
                std::slice::from_ref(trustee_tip),
            )
            .unwrap();
        trustee.check(&converge(&removal, &quorum), safe, general);
    }
}

#[test]
fn an_earlier_effective_removal_blocks_even_a_different_conversation() {
    let [two, five, six] = [2, 5, 6].map(|n| live(&BASE, n));
    let base = BASE.trust(&key(1), five.account).unwrap();
    let runs = Runs::sign(&base, "earlier", [&six; 3]);
    let first = base
        .remove_together(
            [&key(2), &key(3), &key(4)],
            six.account,
            std::slice::from_ref(&runs.general_tip),
        )
        .unwrap();
    let veto = base
        .withdraw_trust_together([&key(3), &key(4), &key(5)], two.account)
        .unwrap();
    let later = converge(&first, &veto)
        .remove(&key(1), six.account, std::slice::from_ref(&runs.safe_tip))
        .unwrap();
    runs.check(&later, ALL, NONE);
    // Revoking the veto restores the first cut, not a union with its descendant.
    let counter = base.withdraw_trust(&key(1), five.account).unwrap();
    runs.check(&converge(&later, &counter), NONE, ALL);
}
