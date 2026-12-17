use super::*;
use std::sync::mpsc::channel;

#[test]
fn ffi_rejects_null_handles() {
    unsafe {
        assert!(lalia_sim_start(None, 0, 0, ptr::null(), 0).is_null());
        assert!(!lalia_sim_send(ptr::null_mut(), b"{}".as_ptr(), 2));
        assert!(!lalia_sim_ack(ptr::null_mut()));
        assert!(!lalia_sim_close(ptr::null_mut(), false));
        lalia_sim_release(ptr::null_mut());
    }
}

#[test]
fn panic_in_the_ffi_ack_entry_returns_failure() {
    // One extra credit past the semaphore's maximum panics in add_permits.
    // Invoke the actual extern entry: escaping it would abort this test.
    let mut session = Session {
        input: None,
        slots: Arc::new(Semaphore::new(Semaphore::MAX_PERMITS)),
    };
    assert!(!unsafe { lalia_sim_ack(&mut session) });
}

#[test]
fn close_drains_a_full_port_but_cancel_wakes_the_writer() {
    for cancel in [false, true] {
        let (posted, records) = channel();
        let (done, exit) = channel();
        let mut session = Session::start(
            move |mut worker| {
                runtime::Builder::new_current_thread()
                    .build()?
                    .block_on(async {
                        while let Some(input) = worker.input.recv().await {
                            worker
                                .push(String::from_utf8(input).unwrap(), |bytes| {
                                    posted.send(bytes.to_vec()).is_ok()
                                })
                                .await?;
                        }
                        Ok(())
                    })
            },
            move |ok| done.send(ok).unwrap(),
        )
        .unwrap();
        for i in 0..=OUTPUTS {
            assert!(session.send(i.to_string().as_bytes()));
        }
        for i in 0..OUTPUTS {
            assert_eq!(records.recv().unwrap(), i.to_string().as_bytes());
        }
        assert_eq!(session.slots.available_permits(), 0);
        session.close(cancel);
        assert!(!session.send(b"late"));
        if !cancel {
            session.slots.add_permits(1);
            assert_eq!(records.recv().unwrap(), OUTPUTS.to_string().as_bytes());
        }
        assert_eq!(exit.into_iter().collect::<Vec<_>>(), [!cancel]);
        assert!(records.recv().is_err());
    }
}

#[test]
fn panic_after_commit_releases_the_lock_before_reporting_failure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state");
    let file = path.clone();
    let (done, exit) = channel();
    let (posted, records) = channel();
    let session = Session::start(
        move |worker| {
            let sim = JsonLines::new(Simulator::open(&file)?);
            runtime::Builder::new_current_thread()
                .build()?
                .block_on(worker.simulate(
                    sim,
                    |_| true,
                    |bytes| {
                        let view: serde_json::Value = serde_json::from_slice(bytes).unwrap();
                        if view["seq"] == 2 {
                            panic!("injected while writing the second reply");
                        }
                        posted.send(view).is_ok()
                    },
                ))
        },
        move |ok| done.send(ok).unwrap(),
    )
    .unwrap();
    assert!(session.send(br##"{"op":"submit","seq":1,"chat":"#dev","id":"a","text":"saved"}"##));
    let ack = records.recv().unwrap();
    assert_eq!(ack["seq"], 1);
    assert!(ack["error"].is_null());
    assert!(session.send(br##"{"op":"submit","seq":2,"chat":"#dev","id":"b","text":"second"}"##));
    assert_eq!(exit.into_iter().collect::<Vec<_>>(), [false]);
    assert!(records.recv().is_err());
    assert!(!session.send(b"late"));
    let view = Simulator::open(&path)
        .unwrap()
        .line(br#"{"op":"snapshot"}"#);
    assert_eq!(view["rows"][0]["text"], "saved");
}
