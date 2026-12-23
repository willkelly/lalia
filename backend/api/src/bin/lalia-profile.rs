//! Create a profile or join one to a network while the app is closed on it.
//! Standard output carries only the text for the other machine.
use lalia_api::api::*;
use lalia_node::{decode_cbor, encode_cbor};
use minicbor::{Decode, Encode};
use std::process::ExitCode;

const USAGE: &str = "\
usage: lalia-profile create  DIR NAME
       lalia-profile prepare DIR NAME JOIN [MEMBER_ID]
       lalia-profile admit   DIR REQUEST
       lalia-profile join    DIR JOIN

create prints JOIN, prepare prints REQUEST, admit prints a JOIN that lists
the new device. Pass JOIN and REQUEST as text or as @FILE. MEMBER_ID is for
a new device of an existing member.";

fn text(value: &impl Encode<()>) -> Result<String, String> {
    encode_cbor(value)
        .map(hex::encode)
        .map_err(|e| e.to_string())
}

fn value<T: for<'a> Decode<'a, ()>>(arg: &str) -> Result<T, String> {
    let text = match arg.strip_prefix('@') {
        Some(path) => std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?,
        None => arg.to_owned(),
    };
    let bytes = hex::decode(text.trim()).map_err(|_| "damaged or incomplete text".to_owned())?;
    decode_cbor(&bytes).map_err(|e| format!("not the expected text: {e}"))
}

/// Everything here works offline, so no session needs the network.
fn closed<T, E: Into<String>>(
    session: SessionOpenDto,
    use_it: impl FnOnce(u64) -> Result<T, E>,
) -> Result<T, String> {
    let result = use_it(session.session_id).map_err(Into::into);
    close_session(session.session_id)?;
    result
}

fn run(args: &[&str]) -> Result<Option<String>, String> {
    match *args {
        ["create", dir, name] => {
            let join = closed(
                create_profile(dir.to_owned(), name.to_owned(), true)?,
                export_join,
            )?;
            text(&join).map(Some)
        }
        ["prepare", dir, name, join, ref member @ ..] if member.len() < 2 => {
            let member = member.first().map(|&id| id.to_owned());
            text(&prepare_join(
                dir.to_owned(),
                name.to_owned(),
                member,
                value(join)?,
            )?)
            .map(Some)
        }
        ["admit", dir, request] => {
            let request = value(request)?;
            let join = closed(open_local_session(dir.to_owned(), true)?, |id| {
                admit_member_device(id, request)
            })?;
            text(&join).map(Some)
        }
        ["join", dir, join] => {
            let session = open_joined_session(dir.to_owned(), value(join)?, true)?;
            closed(session, |_| Ok::<_, String>(None))
        }
        _ => Err(USAGE.to_owned()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(output) => {
            if let Some(line) = output {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(reason) => {
            eprintln!("{reason}");
            ExitCode::FAILURE
        }
    }
}
