//! Run fixed command questions in the confined worker. No Chat or posting.
use super::*;
use command_wire::{Reply, Request as Question};
use lalia_release::package::Rights;
use std::time::{Duration, Instant};

pub(super) fn validate(request: &Request) -> Result<()> {
    let expected = Request {
        answer: true,
        command: request.command.clone(),
        rights: Rights {
            argument: true,
            random: request.rights.random,
            post: request.rights.post,
            ..Rights::default()
        },
        ..Request::default()
    };
    ensure!(
        request == &expected,
        "expected only a command with argument and optional random and post"
    );
    Ok(())
}

fn ask(guest: &mut Running, question: Question) -> Result<Reply> {
    let deadline = Instant::now() + Duration::from_millis(50);
    Ok(question.ask(|bytes| guest.draw(bytes, deadline))?)
}

pub(super) fn probe(guest: &mut Running) -> Result<()> {
    ask(guest, Question::new("", false)?)?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    argument: String,
    random: Option<String>,
    title: String,
    answer: String,
}

impl Case {
    fn run(&self, guest: &mut Running, random: bool) -> Result<()> {
        let first = Question::new(&self.argument, random)?;
        let card = match (ask(guest, first)?, &self.random) {
            (Reply::Card(card), None) => card,
            (Reply::Size(size), Some(prefix)) => {
                let bytes = hex::decode(prefix)?;
                let next = size.draw(&self.argument, |block| {
                    block
                        .get_mut(..bytes.len())
                        .ok_or(std::io::ErrorKind::InvalidInput)?
                        .copy_from_slice(&bytes);
                    Ok(())
                })?;
                let Reply::Card(card) = ask(guest, next)? else {
                    bail!("expected an answer after the draw")
                };
                ensure!(size.accepts(&card), "blank or longer than promised");
                card
            }
            (Reply::Size(_), None) => bail!("unexpected draw"),
            (Reply::Card(_), Some(_)) => bail!("expected a draw"),
        };
        ensure!(
            card.title == self.title && card.lines.join("\n") == self.answer,
            "unexpected title or answer: {:?} {:?}",
            card.title,
            card.lines
        );
        Ok(())
    }
}

pub(super) fn test(package: &package::Package<'_>) -> Result<()> {
    let cases: Vec<Case> = serde_json::from_slice(&read(Path::new("cases.json"), 65536)?)?;
    ensure!(!cases.is_empty(), "supply command cases");
    worker(package.component, |guest| {
        probe(guest)?;
        for (i, case) in cases.iter().enumerate() {
            let start = Instant::now();
            case.run(guest, package.request.rights.random)
                .with_context(|| format!("command case {}", i + 1))?;
            println!("command case {} passed in {:?}", i + 1, start.elapsed());
        }
        Ok(())
    })
}
