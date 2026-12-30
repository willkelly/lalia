use super::*;
use crate::api::extension_window::ExtensionSourcesDto as Grant;
use lalia_release::package::{Interface, Sources};

fn directory(request: Sources) -> Details {
    Details {
        interface: Interface::Directory(request),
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
    for request in [
        Sources::People { presence: true },
        Sources::Channels { unread: true },
        Sources::Both {
            presence: false,
            unread: true,
        },
        Sources::Both {
            presence: true,
            unread: false,
        },
        Sources::Both {
            presence: true,
            unread: true,
        },
    ] {
        let copy = directory(request);
        for mask in 0..16 {
            let grant = Grant {
                people: mask & 1 != 0,
                presence: mask & 2 != 0,
                channels: mask & 4 != 0,
                unread: mask & 8 != 0,
            };
            let allowed = match request {
                Sources::People { .. } => matches!(mask, 1 | 3),
                Sources::Channels { .. } => matches!(mask, 4 | 12),
                Sources::Both {
                    presence: false, ..
                } => matches!(mask, 1 | 4 | 5 | 12 | 13),
                Sources::Both { unread: false, .. } => matches!(mask, 1 | 3 | 4 | 5 | 7),
                Sources::Both { .. } => matches!(mask, 1 | 3 | 4 | 5 | 7 | 12 | 13 | 15),
            };
            let mut selected = choices(grant);
            assert_eq!(selected.check(&copy).is_ok(), allowed, "{request:?} {mask}");
            selected.on = false;
            assert_eq!(selected.check(&copy).is_ok(), allowed || mask == 0);
        }
        let selected = choices(request.into());
        for interface in [
            Interface::Drawing,
            Interface::Reducing,
            Interface::Named { clean_list: true },
            Interface::Highlight,
        ] {
            assert!(
                selected
                    .check(&Details {
                        interface,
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
                pane: true,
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
    let request = Sources::People { presence: true };
    let copy = directory(request);
    let start = Saved::new(network, device, &copy, choices(request.into())).unwrap();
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
    let request = Sources::Both {
        presence: true,
        unread: true,
    };
    let copy = directory(request);
    let mut selected = choices(request.into());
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
fn existing_channel_grants_keep_their_exact_encoding() {
    #[derive(Encode)]
    struct Original {
        #[n(0)]
        chat: AudienceId,
        #[n(1)]
        rights: (bool, bool, bool),
        #[n(4)]
        on: bool,
        #[n(5)]
        space_bytes: u64,
    }
    let chat = AudienceId::from_bytes([0; 32]);
    for (read, mark, pane) in [(true, true, false), (false, false, true)] {
        let old = encode_cbor(&Original {
            chat,
            rights: (read, mark, pane),
            on: true,
            space_bytes: MB,
        })
        .unwrap();
        let current: Choices = decode_cbor(&old).unwrap();
        assert_eq!(current.chat, Some(chat));
        assert_eq!(
            current.rights,
            Rights {
                read,
                mark,
                pane,
                sources: None,
                dated: None,
                submit: None,
                post_answer: false,
            }
        );
        assert_eq!(encode_cbor(&current).unwrap(), old);
    }
}

#[test]
fn only_the_reviewed_channel_can_grant_submission_without_other_access() {
    use lalia_release::package::CommandWord;
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(&dir.path().join("library")).unwrap();
    let network = NetworkId::from_bytes([1; 32]);
    let device = DeviceId::from_bytes([2; 32]);
    let copy = Details {
        interface: Interface::Command(CommandWord::new("units").unwrap()),
        pane: None,
        ..directory(Sources::Channels { unread: false })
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
    let mut word = CommandWord::new("roll").unwrap();
    word.random_post = true;
    let dice = Details {
        interface: Interface::Command(word),
        ..copy.clone()
    };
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
            pane: true,
            ..rights
        },
        Rights {
            sources: Some(Grant::default()),
            ..rights
        },
        Rights {
            dated: Some(ExtensionDatedAccessDto::default()),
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
                interface: Interface::Highlight,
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
fn dated_grants_bind_channel_format_and_both_reviewed_rights() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(&dir.path().join("library")).unwrap();
    let network = NetworkId::from_bytes([1; 32]);
    let device = DeviceId::from_bytes([2; 32]);
    for requested in [false, true] {
        let copy = Details {
            interface: Interface::Dated { save: requested },
            ..directory(Sources::Channels { unread: false })
        };
        for (read, save) in [(false, false), (true, false), (false, true), (true, true)] {
            let rights = Rights {
                dated: Some(ExtensionDatedAccessDto { read, save }),
                ..Rights::default()
            };
            let selected = Choices {
                chat: Some(AudienceId::from_bytes([0; 32])),
                rights,
                space_bytes: 50 * MB,
                on: true,
            };
            let result = Saved::new(network, device, &copy, selected);
            assert_eq!(result.is_ok(), read && (!save || requested));
            let Ok(mut record) = result else { continue };
            assert_eq!(record.format, 2);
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
                    pane: true,
                    ..rights
                },
                Rights {
                    sources: Some(Grant::default()),
                    ..rights
                },
                Rights {
                    pane: true,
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
            assert_eq!(
                lost.choices.rights.dated,
                Some(ExtensionDatedAccessDto::default())
            );
            assert!(record.switch(&library, &copy, true, None).is_err());
            record.format = FORMAT;
            library.save(&copy, &record).unwrap();
            assert!(saved().is_none());
        }
    }
}
