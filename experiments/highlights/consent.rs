//! Disposable comparison only. The passive host has no such controls.
use super::attachments::{FRIENDS, HEADER};
use super::description::{ACCESS, VERIFY, copy, source};
use hegel::{TestCase, generators as gs};
use lalia_api::api::extensions::{Details, PostedBy, Proposal};
use lalia_api::api::highlight::{ProviderReport, Report};
use lalia_api::api::packages::dialog::Approval;
use ring::digest::{SHA256, digest};
use std::fmt::Write;

fn supplied(copy: &Details) -> bool {
    let example = digest(&SHA256, [HEADER, FRIENDS].concat().as_bytes());
    copy.pin.as_slice() == example.as_ref()
}

pub(super) fn review(proposal: &Proposal) -> (String, Option<&'static str>) {
    offer(
        proposal.posted_by.as_ref(),
        proposal.incoming.as_ref().unwrap(),
        proposal.current.as_ref(),
    )
}

fn offer(
    poster: Option<&PostedBy>,
    incoming: &Details,
    installed: Option<&Details>,
) -> (String, Option<&'static str>) {
    let mut text = poster.map_or_else(|| "Local file, sender unknown.\n".to_owned(), source);
    copy(&mut text, "Incoming", incoming);
    if let Some(old) = installed {
        copy(&mut text, "Installed", old);
    }
    text.push_str(VERIFY);
    text.push_str(ACCESS);
    let button = if installed.is_some_and(|old| old.publisher != incoming.publisher) {
        text.push_str("Different publisher key. This file cannot update the installed copy.");
        None
    } else if !supplied(incoming) {
        text.push_str("Only the supplied example can be installed in this trial.");
        None
    } else {
        let action = if installed.is_some() {
            text.push_str(
                "This extension turns off and loses its permissions, even if the change fails. ",
            );
            "Check and replace off"
        } else {
            text.push_str("Installing does not turn it on. ");
            "Check and install off"
        };
        text.push_str("Your other extensions keep running.");
        Some(action)
    };
    (text, button)
}

#[derive(Clone, Copy)]
pub(super) enum Step {
    Approve,
    Start,
}

impl Step {
    pub(super) fn prompt(self, request: &Approval) -> (String, Option<&'static str>) {
        self.scope(request.chat.as_bytes(), &request.copies)
    }

    fn scope(self, chat: &[u8; 32], copies: &[Details]) -> (String, Option<&'static str>) {
        let mut text = format!("Chat: {}\n", hex::encode(chat));
        for details in copies {
            copy(&mut text, "Filter", details);
        }
        text.push_str(ACCESS);
        text.push_str(
            "Only otherwise silent posts in channels set to Mentions.\n\
             New arrivals only. No history. No marks displayed. Native alerts stay unchanged.\n",
        );
        if !matches!(copies, [only] if supplied(only)) {
            text.push_str("Only the supplied example can run in this trial.");
            return (text, None);
        }
        let button = match self {
            Self::Approve => "Approve for this dialog without starting",
            Self::Start => "Start comparison",
        };
        (text, Some(button))
    }
}

pub(super) fn result(report: &Report) -> String {
    let mut text = format!(
        "Posts compared: {}. Suggested marks: {}. Skipped: {}. Failed: {}. Any filter paused: {}.",
        report.compared, report.highlighted, report.skipped, report.failed, report.paused
    );
    for (i, filter) in report.providers.iter().enumerate() {
        write!(
            text,
            "\nFilter {}: {} failures. Paused: {}.",
            i + 1,
            filter.failed,
            filter.paused
        )
        .unwrap();
    }
    text
}

#[test]
fn only_the_example_from_the_right_publisher_gets_a_button() {
    let bytes = [HEADER, FRIENDS].concat();
    let package = lalia_release::package::open(bytes.as_bytes()).unwrap();
    let example = Details::from(package);
    let mut other = example.clone();
    other.pin[31] ^= 1;
    let (local, install) = offer(None, &example, None);
    assert!(local.starts_with("Local file, sender unknown.\n"));
    assert!(local.contains("Compare the publisher key and package SHA-256 with the author"));
    assert!(local.contains("Requested access (shown-text mark): read new eligible text"));
    assert!(local.contains("Installing does not turn it on."));
    assert!(!local.contains("loses its permissions"));
    assert!(local.contains("Your other extensions keep running."));
    assert_eq!(install, Some("Check and install off"));
    assert_eq!(offer(None, &other, None).1, None, "unreviewed bytes");
    assert_eq!(
        offer(None, &other, Some(&example)).1,
        None,
        "unreviewed replacement"
    );
    let (text, replace) = offer(None, &example, Some(&other));
    assert!(text.contains(&hex::encode(example.pin)));
    assert!(text.contains(&hex::encode(other.pin)), "old package digest");
    assert!(text.contains("turns off and loses its permissions"));
    assert!(text.contains("even if the change fails"));
    assert!(text.contains("Your other extensions keep running."));
    assert_eq!(replace, Some("Check and replace off"));
    for step in [Step::Approve, Step::Start] {
        let chat = &[0; 32];
        let (text, button) = step.scope(chat, std::slice::from_ref(&example));
        assert!(text.contains("Requested access (shown-text mark): read new eligible text"));
        disclosure(&text);
        match step {
            Step::Approve => assert_eq!(
                button,
                Some("Approve for this dialog without starting"),
                "approval action"
            ),
            Step::Start => assert_eq!(button, Some("Start comparison"), "start action"),
        }
        assert_eq!(step.scope(chat, &[]).1, None);
        let changed = std::slice::from_ref(&other);
        assert_eq!(step.scope(chat, changed).1, None, "unreviewed grant");
        let mixed = [example.clone(), other.clone()];
        assert_eq!(step.scope(chat, &mixed).1, None, "mixed grant");
    }
    other.publisher = "other key".into();
    let (text, refused) = offer(None, &example, Some(&other));
    assert_eq!(refused, None, "foreign update");
    assert!(text.contains("Different publisher key."));
}

#[hegel::test(test_cases = 32)]
fn approve_and_start_show_the_same_ordered_scope(tc: TestCase) {
    let bytes = || std::array::from_fn(|_| tc.draw(gs::integers::<u8>()));
    let chat = bytes();
    let mut expected = format!("Chat: {}\n", hex::encode(chat));
    let mut copies = Vec::new();
    for (i, name) in ["z", "a", "m", "b"].into_iter().enumerate() {
        let pin = bytes();
        copies.push(Details {
            name: name.into(),
            publisher: format!("key {i}"),
            component_bytes: i + 1,
            pin,
        });
        expected.push_str(&format!(
            "Filter: {name}\nPublisher key: key {i}\nComponent: {} bytes\nPackage SHA-256: {}\n",
            i + 1,
            hex::encode(pin)
        ));
        let (approve, first) = Step::Approve.scope(&chat, &copies);
        let (start, second) = Step::Start.scope(&chat, &copies);
        assert_eq!((first, second), (None, None));
        assert_eq!(approve, start);
        let scope = start.strip_prefix(&expected).expect("exact ordered scope");
        assert!(scope.starts_with("Requested access (shown-text mark): read new eligible text"));
        disclosure(scope);
    }
}

fn disclosure(scope: &str) {
    assert!(scope.contains("mention and reply facts in one chat, and suggest a local mark."));
    assert!(scope.contains("Only otherwise silent posts in channels set to Mentions."));
    assert!(scope.contains("New arrivals only. No history."));
    assert!(scope.contains("No marks displayed. Native alerts stay unchanged."));
}

#[test]
fn summary_separates_skips_failures_and_pauses() {
    for paused in [false, true] {
        let report = Report {
            compared: 9,
            highlighted: 6,
            skipped: 2,
            failed: 3,
            paused,
            providers: vec![
                ProviderReport {
                    failed: 4,
                    paused,
                    ..ProviderReport::default()
                },
                ProviderReport {
                    failed: 1,
                    ..ProviderReport::default()
                },
            ],
            ..Report::default()
        };
        assert_eq!(
            result(&report),
            format!(
                "Posts compared: 9. Suggested marks: 6. Skipped: 2. Failed: 3. Any filter paused: {paused}.\
                 \nFilter 1: 4 failures. Paused: {paused}.\nFilter 2: 1 failures. Paused: false."
            ),
            "comparison counts"
        );
    }
}
