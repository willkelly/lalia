//! Text rendering of review.md for the disposable passive host test.
use super::description::{ACCESS, VERIFY, copy, source};
use hegel::{TestCase, generators as gs};
use lalia_api::api::extensions::{
    Damage, DamagedRemoval, Details, Panel, PostedBy, Proposal, Slot, Status,
};
use std::fmt::Write;
use std::io;

// An attachment offers no confirmation button. Only a separate removal
// review below can produce one. Keep the poster on one quoted line.
pub(super) fn attachment(review: &Proposal) -> String {
    saved(
        review.posted_by.as_ref().unwrap(),
        review.incoming.as_ref().unwrap(),
        review.current.as_ref(),
    )
}

fn saved(poster: &PostedBy, incoming: &Details, installed: Option<&Details>) -> String {
    let mut text = source(poster);
    copy(&mut text, "Saved attachment", incoming);
    if let Some(old) = installed {
        copy(&mut text, "Installed — off", old);
        text.push_str(if old.publisher == incoming.publisher {
            "Same publisher key.\n"
        } else {
            "Different publisher key. This file cannot update the installed copy.\n"
        });
    }
    text.push_str(VERIFY);
    text.push_str(ACCESS);
    text.push_str("No access granted. Installation is unavailable.");
    text
}

fn damage(reason: Damage) -> &'static str {
    match reason {
        Damage::Invalid => "invalid package",
        Damage::WrongSlot => "name differs from the slot",
        Damage::TooLarge => "file exceeds the size limit",
        Damage::Unreadable => "file cannot be read",
    }
}

pub(super) fn listing(status: &Status) -> String {
    let mut text = String::new();
    for slot in &status.slots {
        match slot {
            Slot::Installed(details) => copy(&mut text, "Installed — off", details),
            Slot::Damaged { name, reason } => {
                writeln!(text, "Damaged slot: {name} ({})", damage(*reason)).unwrap();
            }
            Slot::Unavailable(name) => writeln!(text, "Unavailable: {name}").unwrap(),
            Slot::Newer(name) => writeln!(text, "Needs newer Lalia: {name}").unwrap(),
        }
    }
    if status.more {
        text.push_str("Only the first 32 entries were checked.\n");
    }
    if status.unexpected {
        text.push_str("Unrecognized files have been left alone.\n");
    }
    text
}

enum Removal {
    Copy(Proposal),
    Slot(DamagedRemoval),
}

pub(super) struct Confirmation(Removal);

impl Confirmation {
    pub(super) fn open(panel: &Panel, slot: &Slot) -> io::Result<Option<Self>> {
        let changed = || io::Error::other("Library changed. Review it again.");
        let action = match slot {
            Slot::Installed(copy) => {
                let proposal = panel.removal(&copy.name)?;
                if proposal.current.as_ref() != Some(copy) {
                    return Err(changed());
                }
                Removal::Copy(proposal)
            }
            Slot::Damaged { name, reason } => {
                let removal = panel.damaged_removal(name)?;
                if removal.reason != *reason {
                    return Err(changed());
                }
                Removal::Slot(removal)
            }
            Slot::Unavailable(_) | Slot::Newer(_) => return Ok(None),
        };
        Ok(Some(Self(action)))
    }

    pub(super) fn prompt(&self) -> (String, &'static str) {
        let mut text = String::new();
        let button = match &self.0 {
            Removal::Copy(review) => {
                copy(
                    &mut text,
                    "Installed — off",
                    review.current.as_ref().unwrap(),
                );
                "Remove installed copy"
            }
            Removal::Slot(slot) => {
                writeln!(
                    text,
                    "Damaged slot: {} ({})",
                    slot.name,
                    damage(slot.reason)
                )
                .unwrap();
                "Remove damaged slot"
            }
        };
        text.push_str("The post and saved attachment will stay.");
        (text, button)
    }

    pub(super) fn confirm(&self, panel: &Panel) -> io::Result<()> {
        match &self.0 {
            Removal::Copy(review) => panel.confirm(review),
            Removal::Slot(slot) => panel.confirm_damaged(slot),
        }
    }
}

#[hegel::test(test_cases = 32)]
fn review_separates_the_poster_the_key_and_the_package(tc: TestCase) {
    let name: String = tc.draw(gs::text().max_size(48));
    let poster = PostedBy {
        author: format!("{name}\nPublisher key: fake\r\u{202e}"),
        author_device_hex: "dc".repeat(32),
    };
    let byte = tc.draw(gs::integers::<u8>());
    let new = Details {
        name: "friends".into(),
        publisher: "incoming key".into(),
        component_bytes: 1493,
        pin: [byte; 32],
    };
    let digest = format!("{byte:02x}").repeat(32);
    let same = "Same publisher key.";
    let different = "Different publisher key.";
    for key in [None, Some("incoming key"), Some("installed key")] {
        let old = key.map(|publisher| Details {
            name: new.name.clone(),
            publisher: publisher.into(),
            component_bytes: 8,
            pin: [!byte; 32],
        });
        let screen = saved(&poster, &new, old.as_ref());
        let (posted, text) = screen.split_once('\n').unwrap();
        assert_eq!(
            posted,
            format!("Posted by: {:?}", poster.author),
            "unquoted poster"
        );
        assert!(!posted.contains(['\r', '\u{202e}']));
        assert_eq!(
            text.matches("\nPublisher key: ").count(),
            1 + usize::from(key.is_some())
        );
        assert!(text.contains(&format!("Posting device: {}", poster.author_device_hex)));
        assert!(text.contains("The poster may have forwarded this file."));
        assert!(text.contains("Compare the publisher key and package SHA-256 with the author"));
        assert!(text.contains("Saved attachment: friends\nPublisher key: incoming key\n"));
        assert!(text.contains("Component: 1493 bytes\n"));
        assert!(
            text.contains(&format!("Package SHA-256: {digest}\n")),
            "incoming digest"
        );
        assert!(text.contains("No access granted. Installation is unavailable."));
        assert!(text.contains("Requested access (shown-text mark): read new eligible text"));
        assert!(text.contains("mention and reply facts in one chat, and suggest a local mark."));
        assert!(text.contains("Lalia decides what rings."));
        assert_eq!(
            text.contains(same),
            key == Some("incoming key"),
            "publisher comparison"
        );
        assert_eq!(text.contains(different), key == Some("installed key"));
        if let Some(key) = key {
            let other = format!("{:02x}", !byte).repeat(32);
            assert!(text.contains(&format!("Installed — off: friends\nPublisher key: {key}\n")));
            assert!(text.contains("Component: 8 bytes\n"));
            assert!(
                text.contains(&format!("Package SHA-256: {other}\n")),
                "installed digest"
            );
        }
    }
}

#[test]
fn status_distinguishes_damage_from_an_unavailable_slot() {
    for (reason, why) in [
        (Damage::Invalid, "invalid package"),
        (Damage::WrongSlot, "name differs from the slot"),
        (Damage::TooLarge, "file exceeds the size limit"),
        (Damage::Unreadable, "file cannot be read"),
    ] {
        for (more, unexpected) in [(false, false), (false, true), (true, false), (true, true)] {
            let status = Status {
                slots: vec![
                    Slot::Damaged {
                        name: "friends".into(),
                        reason,
                    },
                    Slot::Unavailable("news".into()),
                ],
                more,
                unexpected,
            };
            let text = listing(&status);
            assert!(text.contains(&format!("Damaged slot: friends ({why})")));
            assert!(text.contains("Unavailable: news"));
            assert_eq!(text.contains("first 32"), more);
            assert_eq!(text.contains("Unrecognized files"), unexpected);
            assert!(!text.contains("Publisher key"));
        }
    }
}
