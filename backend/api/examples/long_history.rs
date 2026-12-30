//! Makes the profile that app/tool/storage_check.dart measures: a member who
//! has received ROWS made-up messages, most of them in one channel.
//! Usage: long_history EMPTY_DIR ROWS
use lalia_api::api::*;

const CHANNELS: usize = 30;
const WORDS: [&str; 12] = [
    "the", "ship", "sails", "at", "noon", "and", "nobody", "knows", "where", "it", "goes", "today",
];

/// Short messages are common, long ones rare. Now and then one is a link.
fn text(n: usize) -> String {
    let mixed = n.wrapping_mul(2_654_435_761) >> 7;
    let words = if mixed.is_multiple_of(50) {
        150
    } else {
        1 + mixed % 23
    };
    let words = (0..words).map(|k| WORDS[(mixed / 31 + k * 5) % WORDS.len()]);
    let link = mixed
        .is_multiple_of(20)
        .then(|| format!("https://example.org/{n}"));
    let words = words.map(str::to_owned).chain(link);
    format!("{n} {}", words.collect::<Vec<_>>().join(" "))
}

fn item(answer: Result<AnswerDto, ApiError>) -> String {
    let answer = answer.unwrap();
    assert!(answer.refusal.is_none(), "{}", answer.reason);
    answer.item.unwrap()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("a directory");
    let rows: usize = args.next().expect("a number of messages").parse().unwrap();
    let [writer, reader] = ["writer", "reader"].map(|name| format!("{dir}/{name}"));
    let from = create_profile(writer, "writer".into(), true).unwrap();
    let id = from.session_id;
    let mut chats = vec![from.default_chat_id_hex];
    chats.extend((0..CHANNELS).map(|n| {
        let made = do_create_channel(id, format!("channel-{n}"), format!("channel {n}"));
        item(made.map(|asked| asked.answer))
    }));
    // Three in ten go to the small channels in turn, the rest to the last one.
    let small = chats.len() - 1;
    for n in 0..rows {
        let chat = &chats[if n % 10 < 3 {
            (n / 10 * 3 + n % 10) % small
        } else {
            small
        }];
        let words = text(n);
        let post = item(do_send_post(
            id,
            chat.clone(),
            format!("post-{n}"),
            words.clone(),
            words,
            None,
            vec![],
        ));
        if n % 10 == 5 {
            let emoji = ["👍", "🎉", "😂"][n / 10 % 3].to_owned();
            item(do_set_reaction(
                id,
                chat.clone(),
                format!("reaction-{n}"),
                post,
                emoji,
                true,
            ));
        } else if n % 50 == 6 {
            let text = format!("{} (edited)", text(n));
            item(do_edit_post(
                id,
                chat.clone(),
                format!("edit-{n}"),
                post,
                text.clone(),
                text,
                None,
            ));
        }
        if n % 100_000 == 0 {
            eprintln!("wrote {n}");
        }
    }
    let join = export_join(id).unwrap();
    let request = prepare_join(reader.clone(), "reader".into(), None, join).unwrap();
    let join = admit_member_device(id, request).unwrap();
    let to = open_joined_session(reader, join, true).unwrap();
    connect_sessions(id, to.session_id).unwrap();
    let mut frames = App::open(id);
    let mut left = u64::MAX;
    while left > 0 {
        let frame = frames.next().unwrap();
        left = frame.channels.channels.iter().map(|c| c.unconfirmed).sum();
        eprintln!("not received yet: {left}");
    }
    // A receipt confirms storage. The reader can still be admitting
    // entries that arrived before their key.
    let node = session_node(to.session_id).unwrap();
    let mut progress = node.watch_progress().unwrap();
    while !node.jobs(0).unwrap().is_empty() {
        wait(progress.changed()).unwrap();
    }
    drop(node);
    close_session(to.session_id).unwrap();
    close_session(id).unwrap();
}
