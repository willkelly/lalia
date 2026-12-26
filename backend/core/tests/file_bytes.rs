//! What has come of an unfinished file is counted for each chat alone
//! (`doc/design/files.md` 3).
use lalia_contract::FileRef;
use lalia_core::{Chosen, CoreConfig, CoreStore, StoreFault};
use lalia_features::builtin_features;
use lalia_proto::ids::{AudienceId, BlobHash, DeviceId, NetworkId};
use lalia_proto::sync_gate::FeatureLabel;

fn open() -> CoreStore {
    let device = DeviceId::from_bytes([2; 32]);
    let config = lalia_core::sync::Config {
        network: NetworkId::from_bytes([3; 32]),
        service: device,
        local: device,
        limits: Default::default(),
    };
    CoreStore::open(CoreConfig::memory(builtin_features()), config).unwrap()
}

#[test]
fn each_chat_counts_its_own_pieces() {
    let mut store = open();
    let [a, b] = [1, 2].map(|n| AudienceId::from_bytes([n; 32]));
    let [f, g] = [4, 5].map(|n| BlobHash::from_bytes([n; 32]));
    store.set_file_reached(a, f, 100).unwrap();
    store.set_file_reached(b, f, 30).unwrap();
    // An attempt that had to begin earlier takes nothing back.
    store.set_file_reached(a, f, 40).unwrap();
    let reached = |store: &CoreStore| {
        [(a, f), (b, f), (a, g)].map(|(chat, hash)| store.file_reached(chat, hash).unwrap())
    };
    assert_eq!(reached(&store), [100, 30, 0]);
    store.set_file_reached(b, f, 60).unwrap();
    assert_eq!(reached(&store), [100, 60, 0]);
    store.file_arrived(b, f, 200).unwrap();
    assert_eq!(reached(&store), [100, 200, 0]);
    // The bytes are gone, but it stays true which chats have shown them.
    store.file_lost(f).unwrap();
    assert_eq!(reached(&store), [100, 200, 0]);
}

/// The app removes a waiting file by its number alone.
#[test]
fn a_number_of_a_waiting_file_is_never_given_out_twice() {
    let mut store = open();
    let chat = AudienceId::from_bytes([1; 32]);
    let feature = FeatureLabel::Chat;
    let file = FileRef {
        hash: BlobHash::from_bytes([4; 32]),
        size: 3,
        name: "a.txt".into(),
        shape: None,
    };
    let read = |store: &mut CoreStore, number| {
        store.add_draft_file(number, chat, feature, &file, Chosen::default())
    };
    let add = |store: &mut CoreStore| {
        let number = store.next_draft_file()?;
        assert!(read(store, number)?);
        anyhow::Ok(number)
    };
    let first = add(&mut store).unwrap();
    store.remove_draft_file(first).unwrap();
    let second = add(&mut store).unwrap();
    // The write is refused, and its number is used up all the same.
    let (fail_at, counter) = (Some(0), Default::default());
    store.set_fault(StoreFault::CommitHook { fail_at, counter });
    add(&mut store).unwrap_err();
    store.set_fault(StoreFault::None);
    // The store lost the file: it waits no more.
    store.file_lost(file.hash).unwrap();
    assert_eq!(store.files().unwrap(), []);
    let last = add(&mut store).unwrap();
    assert!(
        first < second && second + 1 < last,
        "{first} {second} {last}"
    );
    // They wait in the order of the clicks, whichever is read first. One that
    // was left out before it was read does not come back.
    let [slow, out, fast] = [(); 3].map(|()| store.next_draft_file().unwrap());
    assert!(last < slow && slow < out && out < fast);
    assert!(read(&mut store, fast).unwrap());
    store.remove_draft_file(out).unwrap();
    assert!(!read(&mut store, out).unwrap(), "it was left out");
    assert!(read(&mut store, slow).unwrap());
    let waiting: Vec<_> = store.files().unwrap().iter().map(|r| r.key.part).collect();
    assert_eq!(waiting, [last, slow, fast]);
    store.remove_draft_file(slow).unwrap();
    store.remove_draft_file(fast).unwrap();
    // An old click removes nothing else.
    store.remove_draft_file(first).unwrap();
    store.remove_draft_file(second).unwrap();
    assert_eq!(store.files().unwrap().len(), 1);
}
