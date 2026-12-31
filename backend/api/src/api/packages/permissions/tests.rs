use super::*;
use crate::api::extension_window::ExtensionSourcesDto as Grant;
use lalia_release::package::Request;

#[test]
fn unimplemented_questions_never_share_a_worker_or_a_grant() {
    let save = "read-own save-on-press";
    for declaration in [
        "pane:home format:1:0,1,2,3,4,4294967295 cleanup",
        "pane:home format:1:0,1,3 cleanup",
        "pane:home format:2:0,1,2,3,4,4294967295 cleanup",
    ] {
        assert!(supported(&Request::parse(declaration, save).unwrap()));
    }
    for (places, rights) in [
        ("beside", "shown-text mark"),
        ("pane:home format:3:1,2,3", save),
        ("pane:home format:3:1,2,3 cleanup", save),
        ("pane:home format:3:0,1,2,3,4,5 cleanup", save),
        ("pane:home format:3:1,2,3", "read-own"),
        ("pane:home", "people"),
        ("pane:home", "channels"),
        ("pane:home", "people presence channels unread"),
        ("answer command:units", "argument"),
        ("answer command:mirror", "argument"),
        ("answer command:units", "argument post"),
        ("answer command:roll", "argument random post"),
    ] {
        assert!(supported(&Request::parse(places, rights).unwrap()));
    }
    for (places, rights) in [
        ("card", "read-card share"),
        ("pane:x", "people"),
        ("pane:home beside", "people shown-text mark"),
        ("pane:home answer command:y", "argument channels"),
        ("pane:home format:1:1", "read-own people"),
        ("pane:home format:1:1 format:2:2", "read-own"),
        ("pane:home format:1:0", "read-own random"),
        (
            "pane:home format:2:0,2",
            "read-own local-date save-on-press",
        ),
        ("pane:home", "people local-date"),
        (
            "pane:home format:2:0,1,2",
            "read-own local-date save-on-press",
        ),
    ] {
        assert!(!supported(&Request::parse(places, rights).unwrap()));
    }
}

fn directory(rights: &str) -> Details {
    Details {
        request: Request::parse("pane:home", rights).unwrap().into(),
        name: "directory".into(),
        publisher: "Mina".into(),
        package: [b"publisher".as_slice(), b"directory"].concat(),
        component_bytes: 7,
        pane: Some("home".into()),
        pin: [7; 32],
    }
}

fn choices(grant: Grant) -> Choices {
    Choices {
        chat: None,
        rights: Rights {
            sources: Some(grant),
            ..Rights::default()
        },
        space_bytes: 0,
        on: true,
    }
}

#[test]
fn directory_grants_require_their_own_names_and_signed_request() {
    for (request, masks) in [
        ("people presence", &[1, 3][..]),
        ("channels unread", &[4, 12]),
        ("people channels unread", &[1, 4, 5, 12, 13]),
        ("people presence channels", &[1, 3, 4, 5, 7]),
        (
            "people presence channels unread",
            &[1, 3, 4, 5, 7, 12, 13, 15],
        ),
    ] {
        let copy = directory(request);
        for mask in 0..16 {
            let grant = Grant {
                people: mask & 1 != 0,
                presence: mask & 2 != 0,
                channels: mask & 4 != 0,
                unread: mask & 8 != 0,
            };
            let allowed = masks.contains(&mask);
            let mut selected = choices(grant);
            assert_eq!(selected.check(&copy).is_ok(), allowed, "{request:?} {mask}");
            selected.on = false;
            assert_eq!(selected.check(&copy).is_ok(), allowed || mask == 0);
        }
        let selected = choices(copy.request.rights.into());
        for request in [
            Request::parse("pane:home format:1:1", "read-own").unwrap(),
            Request::parse("beside", "shown-text mark").unwrap(),
        ] {
            assert!(
                selected
                    .check(&Details {
                        request: request.into(),
                        ..copy.clone()
                    })
                    .is_err()
            );
        }
        for rights in [
            Rights {
                read: true,
                ..selected.rights
            },
            Rights {
                mark: true,
                ..selected.rights
            },
            Rights {
                random: true,
                ..selected.rights
            },
        ] {
            assert!(Choices { rights, ..selected }.check(&copy).is_err());
        }
        assert!(
            Choices {
                space_bytes: MB,
                ..selected
            }
            .check(&copy)
            .is_err()
        );
        assert!(
            Choices {
                chat: Some(AudienceId::from_bytes([0; 32])),
                ..selected
            }
            .check(&copy)
            .is_err()
        );
    }
}

#[test]
fn start_failure_and_an_explicit_off_in_both_orders() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(&dir.path().join("library")).unwrap();
    let network = NetworkId::from_bytes([1; 32]);
    let device = DeviceId::from_bytes([2; 32]);
    let request = "people presence";
    let copy = directory(request);
    let start = Saved::new(network, device, &copy, choices(copy.request.rights.into())).unwrap();
    let mut off = start.clone();
    off.choices.on = false;
    library.save(&copy, &off).unwrap();
    let path = library.dir.join("filter-directory.permissions");
    let original = dir.path().join("off");
    std::fs::copy(&path, &original).unwrap();
    let restore_off = || std::fs::copy(&original, &path).unwrap();
    let saved = || library.saved(network, device, &copy).unwrap();
    for off_first in [true, false] {
        library.save(&copy, &start).unwrap();
        std::thread::scope(|scope| {
            let (ready, admitted) = std::sync::mpsc::sync_channel(0);
            let (send, wait) = std::sync::mpsc::sync_channel(0);
            let failure = scope.spawn(|| {
                let wait = wait;
                let ready = ready;
                assert!(saved().choices.on);
                ready.send(()).unwrap();
                wait.recv().unwrap();
                start.switch(&library, &copy, false, Some(Reason::DamagedCopy))
            });
            admitted.recv().unwrap();
            if off_first {
                restore_off();
            }
            send.send(()).unwrap();
            let result = failure.join().unwrap().unwrap();
            if !off_first {
                assert_eq!(saved().reason, Some(Reason::DamagedCopy));
                restore_off();
            }
            assert_eq!(saved().reason, None, "failure replaced the explicit Off");
            assert_eq!(
                result,
                if off_first {
                    Switch::AlreadyOff
                } else {
                    Switch::Saved
                }
            );
            assert_eq!(saved().choices, off.choices);
            assert_eq!(
                std::fs::read(&path).unwrap(),
                std::fs::read(&original).unwrap()
            );
        });
    }
    start
        .switch(&library, &copy, false, Some(Reason::AccessLost))
        .unwrap();
    assert_eq!(saved().reason, Some(Reason::AccessLost));
    assert!(!saved().choices.rights.enabled());
}

#[test]
fn directory_permissions_are_local_and_loss_clears_both_sources() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(&dir.path().join("library")).unwrap();
    let network = NetworkId::from_bytes([1; 32]);
    let device = DeviceId::from_bytes([2; 32]);
    let request = "people presence channels unread";
    let copy = directory(request);
    let mut selected = choices(copy.request.rights.into());
    selected.rights.sources.as_mut().unwrap().unread = false;
    let record = Saved::new(network, device, &copy, selected).unwrap();
    library.save(&copy, &record).unwrap();
    let saved = || library.saved(network, device, &copy).unwrap();
    assert_eq!(saved().choices, selected);
    assert!(
        library
            .saved(NetworkId::from_bytes([3; 32]), device, &copy)
            .is_none()
    );
    assert!(
        library
            .saved(network, DeviceId::from_bytes([4; 32]), &copy)
            .is_none()
    );
    let other = Details {
        pin: [9; 32],
        ..copy.clone()
    };
    assert!(library.saved(network, device, &other).is_none());
    record.switch(&library, &copy, false, None).unwrap();
    assert_eq!(
        saved().choices,
        Choices {
            on: false,
            ..selected
        }
    );
    record.switch(&library, &copy, true, None).unwrap();
    record
        .switch(&library, &copy, false, Some(Reason::AccessLost))
        .unwrap();
    let lost = saved();
    assert_eq!(lost.reason, Some(Reason::AccessLost));
    assert!(!lost.choices.on);
    assert_eq!(lost.choices.rights.sources, Some(Grant::default()));
    assert!(record.switch(&library, &copy, true, None).is_err());
}

#[test]
fn shorter_source_grants_default_to_denied_and_keep_their_bytes() {
    for (bytes, expected) in [
        (vec![0x80], Grant::default()),
        (
            vec![0x81, 0xf5],
            Grant {
                people: true,
                ..Default::default()
            },
        ),
        (
            vec![0x83, 0xf4, 0xf4, 0xf5],
            Grant {
                channels: true,
                ..Default::default()
            },
        ),
    ] {
        let grant: Grant = decode_cbor(&bytes).unwrap();
        assert_eq!(grant, expected);
        assert_eq!(encode_cbor(&grant).unwrap(), bytes);
    }
}

#[test]
fn old_trial_grants_cannot_enable_new_rights() {
    for flags in [(true, true, false), (false, false, true)] {
        assert!(decode_cbor::<Rights>(&encode_cbor(&flags).unwrap()).is_err());
    }
}

#[test]
fn only_the_reviewed_channel_can_grant_submission_without_other_access() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(&dir.path().join("library")).unwrap();
    let network = NetworkId::from_bytes([1; 32]);
    let device = DeviceId::from_bytes([2; 32]);
    let copy = Details {
        request: Request::parse("answer command:units", "argument")
            .unwrap()
            .into(),
        pane: None,
        ..directory("channels")
    };
    let rights = Rights {
        submit: Some(true),
        ..Rights::default()
    };
    assert!(rights.enabled());
    assert!(!rights.writes());
    let choices = Choices {
        chat: Some(AudienceId::from_bytes([0; 32])),
        rights,
        space_bytes: 0,
        on: true,
    };
    let record = Saved::new(network, device, &copy, choices).unwrap();
    let dice = Details {
        request: Request::parse("answer command:roll", "argument random post")
            .unwrap()
            .into(),
        ..copy.clone()
    };
    for random in [true, false] {
        for post_answer in [true, false] {
            let grant = Choices {
                rights: Rights {
                    random,
                    post_answer,
                    ..rights
                },
                ..choices
            };
            assert!(grant.check(&dice).is_ok());
            assert_eq!(grant.check(&copy).is_ok(), !random && !post_answer);
        }
    }
    let posting = Rights {
        post_answer: true,
        ..rights
    };
    assert!(!posting.writes()); // No App grant or quota.
    assert!(choices.check(&dice).is_ok());
    let mut allowed = Choices {
        rights: posting,
        ..choices
    };
    assert!(allowed.check(&dice).is_ok());
    allowed.on = false;
    allowed.rights.submit = Some(false);
    assert!(allowed.check(&dice).is_err());
    for mixed in [
        posting,
        Rights {
            submit: None,
            ..rights
        },
        Rights {
            submit: Some(false),
            ..rights
        },
        Rights {
            read: true,
            ..rights
        },
        Rights {
            mark: true,
            ..rights
        },
        Rights {
            random: true,
            ..rights
        },
        Rights {
            sources: Some(Grant::default()),
            ..rights
        },
        Rights {
            records: Some(ExtensionRecordAccessDto::default()),
            ..rights
        },
    ] {
        assert!(
            Choices {
                rights: mixed,
                ..choices
            }
            .check(&copy)
            .is_err()
        );
    }
    assert!(
        Choices {
            chat: None,
            ..choices
        }
        .check(&copy)
        .is_err()
    );
    assert!(
        Choices {
            space_bytes: MB,
            ..choices
        }
        .check(&copy)
        .is_err()
    );
    assert!(
        choices
            .check(&Details {
                request: Request::parse("beside", "shown-text mark").unwrap().into(),
                ..copy.clone()
            })
            .is_err()
    );
    library.save(&copy, &record).unwrap();
    assert!(library.saved(network, device, &copy).unwrap() == record);
    record
        .switch(&library, &copy, false, Some(Reason::AccessLost))
        .unwrap();
    let lost = library.saved(network, device, &copy).unwrap();
    assert!(!lost.choices.on);
    assert_eq!(lost.choices.rights.submit, Some(false));
    assert!(record.switch(&library, &copy, true, None).is_err());
}

#[test]
fn record_grants_bind_channel_format_and_both_reviewed_rights() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(&dir.path().join("library")).unwrap();
    let network = NetworkId::from_bytes([1; 32]);
    let device = DeviceId::from_bytes([2; 32]);
    for requested in [false, true] {
        let dated = Details {
            request: Request::parse(
                "pane:home format:2:0,1,2",
                if requested {
                    "read-own local-date save-on-press"
                } else {
                    "read-own local-date"
                },
            )
            .unwrap()
            .into(),
            ..directory("channels")
        };
        let copy = Details {
            request: Request::parse(
                "pane:home format:2:0,1,2",
                if requested {
                    "read-own save-on-press"
                } else {
                    "read-own"
                },
            )
            .unwrap()
            .into(),
            ..dated.clone()
        };
        for (read, save) in [(false, false), (true, false), (false, true), (true, true)] {
            let rights = Rights {
                records: Some(ExtensionRecordAccessDto { read, save }),
                ..Rights::default()
            };
            let selected = Choices {
                chat: Some(AudienceId::from_bytes([0; 32])),
                rights,
                space_bytes: 50 * MB,
                on: true,
            };
            let with_date = Choices {
                rights: Rights {
                    local_date: true,
                    ..rights
                },
                ..selected
            };
            assert!(Saved::new(network, device, &dated, with_date).is_err());
            assert!(Saved::new(network, device, &copy, with_date).is_err());
            let result = Saved::new(network, device, &copy, selected);
            assert_eq!(result.is_ok(), read && (!save || requested));
            let Ok(mut record) = result else { continue };
            assert_eq!(record.format, 2);
            let mut older = record.clone();
            older.choices = with_date;
            library.save(&dated, &older).unwrap();
            assert!(library.saved(network, device, &dated).is_none());
            assert!(older.switch(&library, &dated, true, None).is_err());
            assert_eq!(rights.writes(), save);
            for mixed in [
                Rights {
                    read: true,
                    ..rights
                },
                Rights {
                    mark: true,
                    ..rights
                },
                Rights {
                    random: true,
                    ..rights
                },
                Rights {
                    sources: Some(Grant::default()),
                    ..rights
                },
                Rights {
                    random: true,
                    ..Rights::default()
                },
            ] {
                assert!(
                    Choices {
                        rights: mixed,
                        ..selected
                    }
                    .check(&copy)
                    .is_err()
                );
            }
            for chat in [None, Some(AudienceId::from_bytes([1; 32]))] {
                assert!(Choices { chat, ..selected }.check(&copy).is_err());
            }
            library.save(&copy, &record).unwrap();
            let saved = || library.saved(network, device, &copy);
            assert_eq!(saved().unwrap().choices, selected);
            record
                .switch(&library, &copy, false, Some(Reason::AccessLost))
                .unwrap();
            let lost = saved().unwrap();
            assert!(!lost.choices.on);
            assert!(!lost.choices.rights.enabled());
            assert!(!lost.choices.rights.local_date);
            assert_eq!(
                lost.choices.rights.records,
                Some(ExtensionRecordAccessDto::default())
            );
            assert!(record.switch(&library, &copy, true, None).is_err());
            record.format = 1;
            library.save(&copy, &record).unwrap();
            assert!(saved().is_none());
        }
    }
}
