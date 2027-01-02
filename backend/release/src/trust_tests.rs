//! One random history of two windows on one folder, with a model that knows only who signed
//! what. It reads no file and no signature.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::LazyLock;

use hegel::TestCase;
use hegel::generators as gs;

use crate::signature_tests::{PLAIN, TOUCHED, signing};
use crate::update::{Offer, Request, Update};
use crate::versions_tests::{Place, archive, file};
use crate::{Address, Answer, Built, Choice, Damaged, Keys, Manifest, Trust, Versions};

const HERE: &str = "linux-x64";
const FILE: &str = "versions/release-choice.txt";
/// Who signs: 1 and 2 came with the first app, 3 and 4 are keys of somebody else.
const SIGNERS: u8 = 4;
const LAST: u64 = 16;

static ARCHIVES: LazyLock<Vec<Vec<u8>>> = LazyLock::new(|| (0..=LAST).map(archive).collect());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Release {
    signer: u8,
    generation: u64,
    number: u64,
}

fn line(signer: u8) -> String {
    let kind = if signer.is_multiple_of(2) {
        TOUCHED
    } else {
        PLAIN
    };
    signing(kind).seed(signer).publisher()
}

impl Release {
    fn object(self) -> Vec<u8> {
        let content = file(&ARCHIVES[usize::try_from(self.number).unwrap()]);
        let release = Manifest {
            keys: self.generation,
            list: [0; 32],
            number: self.number,
            version: format!("0.0.{}", self.number),
            commit: [self.signer; 20],
            files: BTreeMap::from([(HERE.to_owned(), content)]),
        };
        let kind = if self.signer.is_multiple_of(2) {
            TOUCHED
        } else {
            PLAIN
        };
        let signed = signing(kind)
            .seed(self.signer)
            .object(&release.write().unwrap());
        signed.into_bytes()
    }
}

/// What the file says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Said {
    /// A key and an address, each if one is set.
    Set(Option<u8>, Option<u8>),
    Damage,
}

const NOTHING: Said = Said::Set(None, None);

impl Said {
    fn choice(self) -> Result<Choice, Damaged> {
        let Self::Set(key, address) = self else {
            return Err(Damaged);
        };
        let address = address.map(|n| format!("https://fork{n}.example/lalia"));
        Ok(Choice {
            key: key.map(|key| Keys::one(&line(key)).unwrap()),
            address: address.map(|text| Address::read(&text).unwrap()),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    None,
    Chosen,
    Failed,
}

/// What one window has to show.
#[derive(Clone, Debug)]
struct Seen {
    said: Said,
    offered: Option<Release>,
    ready: Option<Release>,
    /// The file that it loads, once it knows which.
    click: Option<(Request, Option<Release>)>,
    closing: bool,
}

struct Window {
    trust: Trust,
    update: Update,
    seen: Seen,
}

struct World {
    place: Place,
    running: u64,
    /// The one that the running app came from, if it was loaded.
    installed: Option<Release>,
    opened: bool,
    list: Vec<u8>,
    said: Said,
    folders: BTreeMap<u64, (Release, Mark)>,
    /// Lalia stops when it has deleted the marks, or the disk keeps the folders.
    stops: bool,
    windows: Vec<Window>,
}

impl World {
    fn new() -> Self {
        let place = Place::new();
        place.mark("7.chosen");
        place.mark("7.opened");
        let mut world = Self {
            place,
            running: 7,
            installed: None,
            opened: true,
            list: vec![1, 2],
            said: NOTHING,
            folders: BTreeMap::new(),
            stops: false,
            windows: vec![],
        };
        world.start();
        world
    }

    fn versions(&self) -> Versions {
        let program = format!("versions/{}/lalia-app", self.running);
        Versions::of(&self.place.at(&program)).unwrap()
    }

    fn believed(&self, said: Said) -> Vec<u8> {
        match said {
            Said::Set(None, _) => self.list.clone(),
            Said::Set(Some(key), _) => vec![key],
            Said::Damage => vec![],
        }
    }

    fn held(&self, release: Release) -> bool {
        let folder = self.folders.get(&release.number);
        folder.is_some_and(|(held, _)| *held == release)
    }

    /// The highest loaded one that the keys in force signed.
    fn waiting(&self, said: Said) -> Option<Release> {
        let keys = self.believed(said);
        self.folders
            .values()
            .filter(|(release, mark)| {
                *mark != Mark::Failed
                    && keys.contains(&release.signer)
                    && release.number > self.running
                    // For its own line a lower generation is older, whatever the number.
                    && (matches!(said, Said::Set(Some(_), _)) || release.generation >= 2)
            })
            .map(|(release, _)| *release)
            .next_back()
    }

    /// Without a key in force, all loaded versions wait for the next choice.
    fn drop_unsigned(&mut self, said: Said) {
        if said == Said::Damage {
            for (_, mark) in self.folders.values_mut() {
                if *mark == Mark::Chosen {
                    *mark = Mark::None;
                }
            }
        } else {
            let keys = self.believed(said);
            self.folders.retain(|_, (release, mark)| {
                let signed = keys.contains(&release.signer);
                if !signed {
                    *mark = Mark::None;
                }
                signed || self.stops
            });
        }
    }

    /// Two windows of the running version.
    fn start(&mut self) {
        self.windows.clear();
        for _ in 0..2 {
            if let Said::Set(Some(key), address) = self.said
                && self.opened
                && self.list.contains(&key)
            {
                self.said = Said::Set(None, address);
            }
            self.drop_unsigned(self.said);
            let keys: Vec<_> = self.list.iter().map(|key| line(*key)).collect();
            let built = Built {
                number: self.running,
                version: format!("0.0.{}", self.running),
                commit: self.installed.map_or([0; 20], |i| [i.signer; 20]),
                keys: Keys::read(&format!("keys 2\n{}\n", keys.join("\n"))).unwrap(),
            };
            let (trust, ready) = Trust::start(built, self.versions(), HERE).unwrap();
            self.windows.push(Window {
                trust,
                update: Update::start(ready),
                seen: Seen {
                    said: self.said,
                    offered: None,
                    ready: self.waiting(self.said),
                    click: None,
                    closing: false,
                },
            });
        }
    }

    /// The model of every step that believes a signature.
    fn follow(&mut self, i: usize) {
        if self.windows[i].seen.said != self.said {
            self.forget(i);
        }
    }

    fn forget(&mut self, i: usize) {
        self.drop_unsigned(self.said);
        self.windows[i].seen = Seen {
            said: self.said,
            offered: None,
            ready: self.waiting(self.said),
            click: None,
            closing: false,
        };
    }

    fn choose(&mut self, i: usize, said: Said) {
        let choice = said.choice().unwrap();
        let rights = |mode| {
            for n in self.folders.keys().filter(|_| self.stops) {
                let folder = self.place.at(&format!("versions/{n}"));
                fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
            }
        };
        rights(0o500);
        let window = &mut self.windows[i];
        let (forget, saved) = window.trust.choose(&choice);
        rights(0o700);
        saved.unwrap();
        assert_eq!(window.trust.saved(), Ok(&choice));
        assert_eq!(forget.is_some(), window.seen.said != said);
        if let Some(forget) = forget {
            window.update.forget(forget);
        }
        self.said = said;
        self.follow(i);
    }

    /// What the app has to say about a release, from who signed it and its numbers alone.
    fn answer(&self, release: Release) -> Option<Answer> {
        let Release {
            signer,
            number,
            generation,
        } = release;
        let version = format!("0.0.{number}");
        // What came with the running version counts only if a key known here signed it. Without
        // that, two releases of one number look the same, and both answers are quiet.
        let known = [self.list.clone(), self.believed(self.said)].concat();
        let other = self
            .installed
            .is_some_and(|mine| mine != release && known.contains(&mine.signer));
        let same = if other {
            Answer::OtherContent
        } else {
            Answer::SameOrOlder
        };
        match self.said {
            Said::Damage => unreachable!("no key is in force"),
            said if !self.believed(said).contains(&signer) => Some(Answer::UnknownKey),
            Said::Set(Some(_), _) if number < self.running => {
                Some(Answer::Below { version, number })
            }
            Said::Set(Some(_), _) if number == self.running => Some(same),
            Said::Set(None, _) if (generation, number) == (2, self.running) => Some(same),
            Said::Set(None, _) if generation < 2 || number <= self.running => {
                Some(Answer::SameOrOlder)
            }
            _ => None,
        }
    }

    /// Reads the file and then the release, as the driver does in one step.
    fn check(&mut self, i: usize, release: Release) -> Option<Offer> {
        let window = &mut self.windows[i];
        if let Some(forget) = window.trust.follow() {
            window.update.forget(forget);
        }
        let result = window.trust.check(release.object());
        self.follow(i);
        if self.said == Said::Damage {
            assert!(result.is_none());
            return None;
        }
        let expected = self.answer(release).map(Box::new);
        let result = result.unwrap();
        assert_eq!(result.as_ref().err(), expected.as_ref());
        let offer = result.ok()?;
        // The driver looks for this mark, and offers no such version.
        let failed = self.folders.get(&release.number);
        if matches!(failed, Some((_, Mark::Failed))) {
            return None;
        }
        Some(offer)
    }

    fn offer(&mut self, i: usize, release: Release) {
        let seen = &mut self.windows[i].seen;
        if !seen
            .ready
            .iter()
            .chain(&seen.offered)
            .any(|known| known.number >= release.number)
        {
            seen.offered = Some(release);
        }
    }

    fn heard(&mut self, i: usize, release: Release) {
        if let Some(offer) = self.check(i, release) {
            self.windows[i].update.offer(offer);
            self.offer(i, release);
        }
    }

    fn click_load(&mut self, i: usize) {
        let window = &mut self.windows[i];
        if let Some(forget) = window.trust.follow() {
            window.update.forget(forget);
        }
        let id = window.update.load();
        self.follow(i);
        let seen = &mut self.windows[i].seen;
        let free = seen.offered.is_some() && seen.click.is_none() && !seen.closing;
        assert_eq!(id.is_some(), free);
        if let Some(id) = id {
            seen.click = Some((id, None));
        }
    }

    /// The answer to the click on "Load".
    fn fresh(&mut self, i: usize, release: Release) {
        let Some((id, None)) = self.windows[i].seen.click else {
            return;
        };
        let Some(offer) = self.check(i, release) else {
            return;
        };
        let update = &mut self.windows[i].update;
        let target = update.fresh(id, offer.clone());
        if target.is_none() {
            // The file had changed: an offer, and no download that nobody has seen.
            update.offer(offer);
        }
        let waits = self.windows[i].seen.click.is_some();
        assert_eq!(target.is_some(), waits);
        self.offer(i, release);
        if waits {
            let seen = &mut self.windows[i].seen;
            assert_eq!(target.unwrap().object(), seen.offered.unwrap().object());
            seen.click = Some((id, seen.offered));
        }
    }

    /// All of it arrives. Nothing reads the file here, so a change in another window counts
    /// only at the next step.
    fn arrive(&mut self, i: usize) {
        let Some((id, Some(release))) = self.windows[i].seen.click else {
            return;
        };
        let versions = self.versions();
        let window = &mut self.windows[i];
        let target = window.update.target().unwrap().clone();
        let bytes = &ARCHIVES[usize::try_from(release.number).unwrap()];
        let wanted = || window.update.loading() == Some(id);
        let done = versions.load_offer(&target, &bytes[..], |_| {}, wanted);
        let held = self.folders.get(&release.number).copied();
        // The next start takes what has been chosen, so nothing may replace it.
        let refused = held.is_some_and(|(other, mark)| mark == Mark::Chosen && other != release);
        assert_eq!(done.is_err(), refused, "{done:?}");
        if !refused {
            let mark = held.map_or(Mark::None, |(_, mark)| mark);
            self.folders.insert(release.number, (release, mark));
        }
        let result = done.map_err(|_| crate::update::Problem::Damaged);
        window.update.finish(id, result);
        window.seen.click = None;
        if !refused {
            window.seen.ready = Some(release);
            window.seen.offered = window.seen.offered.filter(|o| *o != release);
        }
    }

    fn click_restart(&mut self, i: usize) {
        let window = &mut self.windows[i];
        let before = window.update.ready().cloned();
        if let Some(ready) = &before
            && let Some(forget) = window.trust.follow_ready(ready)
        {
            window.update.forget(forget);
        }
        let same = before.is_some() && window.update.ready() == before.as_ref();
        let clicked = same && window.update.restart();

        let Some(ready) = window.seen.ready else {
            assert!(!clicked);
            return;
        };
        let held = self.held(ready);
        if self.windows[i].seen.said != self.said || !held {
            self.forget(i);
        }
        let seen = &mut self.windows[i].seen;
        let free = seen.ready == Some(ready) && seen.click.is_none() && !seen.closing;
        assert_eq!(clicked, free);
        seen.closing |= free;
        if clicked {
            let signer = ready.signer;
            assert!(
                self.believed(self.said).contains(&signer),
                "{signer} is not believed"
            );
            assert!(ready.number > self.running);
        }
    }

    /// The window has closed, or it stays because something is unsaved.
    fn close(&mut self, tc: &TestCase, i: usize, accepted: bool) {
        let window = &mut self.windows[i];
        let before = window.update.ready().cloned();
        let number = window.update.closed(accepted);
        let closing = std::mem::take(&mut window.seen.closing);
        assert_eq!(number.is_some(), closing && accepted);
        let (Some(number), Some(ready)) = (number, before) else {
            return;
        };
        // Another window may have come to other keys since the click.
        if let Some(forget) = window.trust.follow_ready(&ready) {
            window.update.forget(forget);
        }
        let same = window.update.ready() == Some(&ready);
        let release = window.seen.ready.unwrap();
        let held = self.held(release);
        if self.windows[i].seen.said != self.said || !held {
            self.forget(i);
        }
        assert_eq!(same, self.windows[i].seen.ready == Some(release));
        if !same {
            return;
        }
        assert!(self.believed(self.said).contains(&release.signer));
        self.versions().choose(number).unwrap();
        self.folders.insert(number, (release, Mark::Chosen));
        // Another window can keep the older version open.
        if tc.draw(gs::booleans()) {
            self.run(tc);
        }
    }

    /// A start by way of the starter: the highest chosen one. If its first run ends badly,
    /// the one before puts it aside. None of them has opened yet, so the keys in force have
    /// signed each, unless the file broke and no window has looked since.
    fn run(&mut self, tc: &TestCase) {
        let keys = self.believed(self.said);
        let unseen = self.windows.iter().all(|w| w.seen.said != self.said);
        let chosen: Vec<_> = self
            .folders
            .values()
            .filter(|(_, mark)| *mark == Mark::Chosen)
            .map(|(release, _)| *release)
            .collect();
        for release in chosen.into_iter().rev() {
            let number = release.number;
            assert!(
                keys.contains(&release.signer) || unseen && self.said == Said::Damage,
                "{} starts {number} and is not believed",
                release.signer
            );
            if tc.draw(gs::booleans()) {
                let mark = |name: &str| self.place.at(&format!("versions/{number}.{name}"));
                fs::rename(mark("chosen"), mark("failed")).unwrap();
                self.folders.insert(number, (release, Mark::Failed));
                continue;
            }
            self.running = number;
            self.installed = Some(release);
            self.list = tc.draw(gs::sampled_from(vec![vec![1, 2], vec![2, 3], vec![4]]));
            self.opened = tc.draw(gs::booleans());
            self.folders.retain(|n, _| *n > number);
            if self.opened {
                self.place.mark(&format!("{number}.opened"));
            }
            break;
        }
        self.start();
    }

    /// Compares what each window shows with the model, and the disk with both.
    fn look(&self) {
        for Window {
            update,
            seen,
            trust,
        } in &self.windows
        {
            let bytes = |release: Option<Release>| release.map(Release::object);
            let shown = |offer: Option<&Offer>| offer.map(|o| o.object().to_vec());
            assert_eq!(shown(update.offered()), bytes(seen.offered));
            assert_eq!(shown(update.ready()), bytes(seen.ready));
            assert_eq!(update.loading(), seen.click.map(|(id, _)| id));
            assert_eq!(update.closing(), seen.closing);
            assert_eq!(trust.saved(), seen.said.choice().as_ref().map_err(|d| *d));
            let keys = self.believed(seen.said);
            for release in seen.offered.iter().chain(&seen.ready) {
                assert!(keys.contains(&release.signer) && release.number > self.running);
            }
        }
        let versions = self.versions();
        for n in self.running + 1..=LAST {
            assert_eq!(versions.is_ready(n), self.folders.contains_key(&n), "{n}");
            // A mark that stays alone would put aside the next version with this number.
            let failed = matches!(self.folders.get(&n), Some((_, Mark::Failed)));
            assert_eq!(versions.failed(n), failed, "{n}");
            let chosen = matches!(self.folders.get(&n), Some((_, Mark::Chosen)));
            let mark = self.place.at(&format!("versions/{n}.chosen"));
            assert_eq!(mark.exists(), chosen, "{n}");
        }
    }
}

#[hegel::test]
fn no_key_that_is_not_in_force_brings_a_version(tc: TestCase) {
    let mut world = World::new();
    for _ in 0..tc.draw(gs::integers::<u8>().min_value(10).max_value(60)) {
        let i = tc.draw(gs::integers::<usize>().max_value(1));
        let keys = world.believed(world.said);
        // Half of the steps go on towards a loaded version. Blind ones rarely come so far.
        let on = tc.draw(gs::booleans());
        let signer = if on && !keys.is_empty() {
            tc.draw(gs::sampled_from(keys))
        } else {
            tc.draw(gs::integers::<u8>().min_value(1).max_value(SIGNERS))
        };
        let above = tc.draw(
            gs::integers::<u64>()
                .min_value(if on { 2 } else { 0 })
                .max_value(3),
        );
        let release = Release {
            signer,
            generation: tc.draw(
                gs::integers::<u64>()
                    .min_value(if on { 2 } else { 1 })
                    .max_value(3),
            ),
            number: (world.running - 1 + above).min(LAST - 1),
        };
        if on {
            let seen = &world.windows[i].seen;
            match (seen.click, seen.offered, seen.ready) {
                (Some((_, Some(_))), ..) => world.arrive(i),
                (Some((_, None)), ..) => world.fresh(i, release),
                (None, _, Some(_)) if !seen.closing && tc.draw(gs::booleans()) => {
                    world.click_restart(i);
                }
                (None, Some(_), _) if !seen.closing => world.click_load(i),
                _ if seen.closing => world.close(&tc, i, true),
                _ => world.heard(i, release),
            }
            world.look();
            continue;
        }
        match tc.draw(gs::integers::<u8>().max_value(19)) {
            0 | 1 => {
                let one_of = |some: [u8; 2]| tc.draw(gs::optional(gs::sampled_from(some.to_vec())));
                let said = Said::Set(one_of([3, 4]), one_of([1, 2]));
                world.stops = tc.draw(gs::booleans());
                world.choose(i, said);
                world.stops = false;
            }
            2 => {
                fs::write(world.place.at(FILE), "lalia release choice\nkey").unwrap();
                world.said = Said::Damage;
            }
            3 => fs::write(world.place.at(&format!("{FILE}.1")), line(signer)).unwrap(),
            4..=6 => world.heard(i, release),
            7 | 8 => world.click_load(i),
            9 | 10 => world.fresh(i, release),
            11..=13 => world.arrive(i),
            14 | 15 => world.click_restart(i),
            16 | 17 => {
                let accepted = tc.draw(gs::booleans());
                world.close(&tc, i, accepted);
            }
            18 => {
                world.windows[i].update.cancel();
                world.windows[i].seen.click = None;
            }
            _ => {
                world.run(&tc);
                assert!(
                    !world
                        .place
                        .names()
                        .contains(&"release-choice.txt.1".to_owned())
                );
            }
        }
        world.look();
    }

    // Whatever has happened, the buttons lead to a version of a key that is chosen now.
    let i = tc.draw(gs::integers::<usize>().max_value(1));
    let (said, signer) = if tc.draw(gs::booleans()) {
        (Said::Set(Some(4), None), 4)
    } else {
        (NOTHING, world.list[0])
    };
    world.choose(i, said);
    world.close(&tc, i, false);
    world.windows[i].update.cancel();
    world.windows[i].seen.click = None;
    let next = Release {
        signer,
        generation: 3,
        number: LAST,
    };
    world.heard(i, next);
    world.click_load(i);
    world.fresh(i, next);
    world.arrive(i);
    world.click_restart(i);
    world.look();
    assert_eq!(world.windows[i].update.closed(true), Some(LAST));
}

/// Version 8 was loaded, and the own key signed it.
fn loaded_with_another_key(place: &Place, mark: &str) -> (Trust, Option<Offer>) {
    place.mark("7.opened");
    place.mark(mark);
    place.version(8);
    let release = Release {
        signer: 3,
        number: 8,
        generation: 1,
    };
    fs::write(place.at("versions/8/.release"), release.object()).unwrap();
    let own = Said::Set(Some(3), None).choice().unwrap();
    place.versions().save_choice(&own).unwrap();
    let built = Built {
        number: 7,
        version: "0.0.7".to_owned(),
        commit: [0; 20],
        keys: Keys::read(&format!("keys 2\n{}\n{}\n", line(1), line(2))).unwrap(),
    };
    Trust::start(built, place.versions(), HERE).unwrap()
}

/// It waits for its first start.
fn chosen_by_another_key(place: &Place) -> Trust {
    let (trust, ready) = loaded_with_another_key(place, "8.chosen");
    assert_eq!(ready.unwrap().number(), 8);
    trust
}

/// The starter takes the highest version with a mark and asks for no signature.
#[test]
fn back_to_our_keys_takes_a_chosen_version_from_the_next_start() {
    for here in [true, false] {
        let place = Place::new();
        let mut trust = chosen_by_another_key(&place);
        let forget = if here {
            let (forget, saved) = trust.choose(&Choice::default());
            saved.unwrap();
            forget
        } else {
            // Somebody else has deleted the file, and left the marks.
            place.versions().save_choice(&Choice::default()).unwrap();
            trust.follow()
        };
        assert!(forget.unwrap().ready.is_none());
        assert_eq!(place.names(), ["7", "7.opened"]);
    }
}

/// There is no way back from a version that has opened, and another copy runs the locked one.
#[test]
fn an_opened_and_a_running_version_keep_their_mark() {
    for opened in [true, false] {
        let place = Place::new();
        let mut trust = chosen_by_another_key(&place);
        let running = fs::File::open(place.at("versions/8")).unwrap();
        if opened {
            place.mark("8.opened");
        } else {
            running.lock_shared().unwrap();
        }
        let (_, saved) = trust.choose(&Choice::default());
        saved.unwrap();
        assert!(place.versions().is_ready(8) && place.at("versions/8.chosen").exists());
    }
}

/// The mark goes before the save, so a stop after the save leaves no such version to the
/// starter. If the disk keeps the mark, the old key stays in force.
#[test]
fn no_other_key_comes_in_force_while_a_version_of_the_old_one_is_chosen() {
    let place = Place::new();
    let mut trust = chosen_by_another_key(&place);
    let own = trust.saved().unwrap().clone();
    let mark = place.at("versions/8.chosen");
    fs::remove_file(&mark).unwrap();
    fs::create_dir(&mark).unwrap();
    let (forget, saved) = trust.choose(&Choice::default());
    assert!(saved.is_err() && forget.is_none());
    assert_eq!(trust.saved(), Ok(&own));
    assert_eq!(place.versions().saved_choice(), Ok(own));
    assert!(place.versions().is_ready(8));
}

/// A mark that stays alone puts aside the next version with this number, whoever signed it.
#[test]
fn a_failed_mark_goes_before_its_folder() {
    let place = Place::new();
    let (mut trust, _) = loaded_with_another_key(&place, "8.failed");
    let mark = place.at("versions/8.failed");
    fs::remove_file(&mark).unwrap();
    fs::create_dir(&mark).unwrap();
    let (_, saved) = trust.choose(&Choice::default());
    saved.unwrap();
    assert!(place.versions().is_ready(8));
    // The disk works again, and the next start makes it good.
    fs::remove_dir(&mark).unwrap();
    place.mark("8.failed");
    let (_, saved) = trust.choose(&Said::Set(None, Some(1)).choice().unwrap());
    saved.unwrap();
    assert!(!place.versions().is_ready(8) && !mark.exists());
}

/// A stop in the middle of a deletion leaves some files. They are no version, even if the
/// key that signed it comes back.
#[test]
fn what_is_left_of_a_deleted_version_is_not_ready() {
    let place = Place::new();
    let mut trust = chosen_by_another_key(&place);
    let own = trust.saved().unwrap().clone();
    let lib = place.at("versions/8/lib");
    fs::create_dir(&lib).unwrap();
    fs::write(lib.join("lib.so"), "library").unwrap();
    let rights = |mode| fs::set_permissions(&lib, fs::Permissions::from_mode(mode)).unwrap();
    rights(0o500);
    let (_, saved) = trust.choose(&Choice::default());
    rights(0o700);
    saved.unwrap();
    assert!(lib.join("lib.so").exists());
    let (forget, saved) = trust.choose(&own);
    saved.unwrap();
    assert!(forget.unwrap().ready.is_none());
}

/// The history seldom comes here: a version that carries the chosen key itself takes the key
/// out of the choice once it has opened, at every start until that is done.
#[test]
fn an_opened_version_that_carries_the_key_ends_the_choice() {
    let chosen = Said::Set(Some(3), Some(1)).choice().unwrap();
    let ended = Said::Set(None, Some(1)).choice().unwrap();
    for (list, opened, after) in [
        ([1, 2], true, &chosen),
        ([2, 3], false, &chosen),
        ([2, 3], true, &ended),
    ] {
        let place = Place::new();
        place.versions().save_choice(&chosen).unwrap();
        if opened {
            place.mark("7.opened");
        }
        let start = || {
            let built = Built {
                number: 7,
                version: "0.0.7".to_owned(),
                commit: [0; 20],
                keys: Keys::read(&format!("keys 2\n{}\n{}\n", line(list[0]), line(list[1])))
                    .unwrap(),
            };
            let (trust, _) = Trust::start(built, place.versions(), HERE).unwrap();
            assert_eq!(
                trust.saved(),
                place.versions().saved_choice().as_ref().map_err(|d| *d)
            );
            trust.saved().unwrap().clone()
        };
        let rights = |mode| {
            fs::set_permissions(place.at("versions"), fs::Permissions::from_mode(mode)).unwrap();
        };
        rights(0o500);
        let refused = start();
        rights(0o700);
        assert_eq!(refused, chosen, "the disk took nothing");
        assert_eq!(&start(), after, "{list:?} {opened}");
    }
}
