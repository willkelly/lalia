//! Files from private chats lie where Lalia saves them. Whoever shares a
//! folder around that place does not share them (`doc/design/folders.md` 3),
//! also if Lalia knows the place only through a link.
#![cfg(unix)]
use lalia_api::api::files::*;
use lalia_api::api::folders::{
    ChosenFolderDto, ChosenStateDto, do_cancel_choice, do_choose_folder, do_start_folders,
};
use lalia_api::api::*;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::time::Duration;
use tokio::runtime::Runtime;

/// Only a broken build takes this long.
const LIMIT: Duration = Duration::from_secs(60);

/// The frames of a session, one after the other.
struct Frames {
    session: u64,
    number: u64,
    run: Runtime,
}

impl Frames {
    fn until<T>(&mut self, what: &str, find: impl Fn(&SessionFrameDto) -> Option<T>) -> T {
        let (session, number) = (self.session, &mut self.number);
        let found = async {
            loop {
                let frame = next_frame(session, *number).await.unwrap().unwrap();
                *number = frame.number;
                if let Some(found) = find(&frame) {
                    return found;
                }
            }
        };
        // The clock must be made inside the runtime.
        let found = async { tokio::time::timeout(LIMIT, found).await };
        let found = self.run.block_on(found);
        found.unwrap_or_else(|_| panic!("waited in vain for {what}"))
    }

    /// What Lalia says of this folder before it is shared.
    fn look(&mut self, chat: &str, folder: &Path) -> ChosenFolderDto {
        let folder = folder.to_str().unwrap().to_owned();
        assert!(do_choose_folder(self.session, chat.to_owned(), folder).unwrap());
        let looked = self.until("the look", |frame| {
            let chosen = frame.folders.as_ref()?.chosen.clone()?;
            (chosen.state != ChosenStateDto::Looking).then_some(chosen)
        });
        do_cancel_choice(self.session).unwrap();
        self.until("the end of the choice", |frame| {
            let folders = frame.folders.as_ref()?;
            folders.chosen.is_none().then_some(())
        });
        looked
    }
}

/// `itself`: the link leads to the folder of Lalia, not to one around it.
fn saved_behind_a_link(itself: bool, mark_is_lost: bool) {
    let what = format!("itself: {itself}, mark is lost: {mark_is_lost}");
    // A name with a dot in front would be hidden.
    let dir = tempfile::Builder::new().prefix("lalia").tempdir().unwrap();
    let base = dir.path();
    let text = |path: &Path| path.to_str().unwrap().to_owned();
    fs::create_dir_all(base.join("Films/Lalia")).unwrap();
    fs::write(base.join("Films/film.txt"), "film").unwrap();
    let way = base.join("way");
    let downloads = if itself {
        symlink(base.join("Films/Lalia"), &way).unwrap();
        way
    } else {
        symlink(base.join("Films"), &way).unwrap();
        way.join("Lalia")
    };

    let founder = create_profile(text(&base.join("profile")), "one".into(), true).unwrap();
    let (session, chat) = (founder.session_id, founder.default_chat_id_hex);
    let mut frames = Frames {
        session,
        number: 0,
        run: Runtime::new().unwrap(),
    };
    let private = base.join("private.txt");
    fs::write(&private, "private").unwrap();
    let draft = choose_file(session, chat.clone(), text(&private), false);
    let files = looked(session, vec![draft.unwrap().unwrap()]).unwrap();
    let post = ("x".to_owned(), String::new());
    let sent = do_send_post(
        session,
        chat.clone(),
        post.0,
        post.1.clone(),
        post.1,
        None,
        files,
    );
    let window = WindowRequestDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: None,
        limit: 10,
        at: None,
    };
    show_windows(session, 1, vec![window], vec![]).unwrap();
    let key = FileKeyDto {
        chat_id_hex: chat.clone(),
        feature: FeatureDto::Chat,
        item: sent.unwrap().item.unwrap(),
        part: 0,
    };
    // Nobody has opened the folders yet, so only the save tells of the place.
    let to = SaveToDto {
        folder: text(&downloads),
        is_own: true,
    };
    assert!(wait(do_want_file(session, key.clone(), Some(to))).unwrap());
    frames.until("the saved file", |frame| {
        let mut files = frame.files.iter().flatten();
        files
            .any(|f| f.key == key && f.state == FileStateDto::Saved)
            .then_some(())
    });
    let own = base.join("Films/Lalia");
    assert_eq!(fs::read(own.join("private.txt")).unwrap(), b"private");
    let mark = own.join(".lalia-own");
    assert!(mark.exists(), "{what}");
    if mark_is_lost {
        fs::remove_file(mark).unwrap();
    }

    do_start_folders(session, text(&downloads)).unwrap();
    let around = frames.look(&chat, &base.join("Films"));
    assert_eq!(around.state, ChosenStateDto::Reviewed, "{what}: {around:?}");
    assert_eq!((around.files, around.left_out.own), (1, 1), "{what}");
    let itself = frames.look(&chat, &own);
    assert_eq!(itself.state, ChosenStateDto::Refused, "{what}: {itself:?}");
    let reason = itself.reason.unwrap();
    assert!(reason.contains("private chats"), "{what}: {reason}");
    close_session(session).unwrap();
}

#[test]
fn what_was_saved_behind_a_link_is_not_shared() {
    for itself in [false, true] {
        for mark_is_lost in [false, true] {
            saved_behind_a_link(itself, mark_is_lost);
        }
    }
}
