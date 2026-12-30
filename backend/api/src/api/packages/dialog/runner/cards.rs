//! Keep a private reply channel per window. The shared frame carries
//! availability and phase only. A displacement never owns an answer.
use super::{Arc, Failure, Node, Owner, Page, Question, Runner, State, command, schedule};
use crate::api::commands::answer_command;
use crate::api::extension_window::{ExtensionAnswerDto, ExtensionSubmissionDto};
use lalia_node::{CommandOutcome, CommandRefusal};
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::BTreeMap;
use std::sync::Mutex;
use tokio::sync::oneshot;

type Window = [u8; 16];
type Response = oneshot::Sender<command::Reply>;
// Keep just the sequence number after delivery or withdrawal. Evicting an
// old window would let a delayed call resurrect a withdrawn submission.
const MAX_WINDOWS_PER_GRANT: usize = 1024;
pub(super) type Windows = BTreeMap<Window, Submission>;

#[derive(Default)]
pub(super) struct Submission {
    last: u64,
    consent: Option<Consent>,
    sender: Option<Response>,
    retry: Option<Frozen>,
}

#[derive(Clone)]
struct Consent {
    live: Arc<Mutex<bool>>,
    access: tokio::sync::watch::Receiver<()>,
}

// Replacing, withdrawing or clearing a submission waits only for its
// own commit. Never take a page or node lock while holding live.
impl Drop for Submission {
    fn drop(&mut self) {
        if let Some(consent) = &self.consent {
            *consent.live.lock().unwrap() = false;
        }
    }
}

struct Frozen {
    argument: String,
    // Keep the original block until resolution; resending never reads it.
    _question: command::Request,
    answer: command::Answer,
}

#[derive(Clone, Copy)]
struct Ticket<'a> {
    run: &'a Runner,
    window: Window,
    grant: u64,
    number: u64,
}

impl Ticket<'_> {
    fn current(&self, page: &Page) -> bool {
        !page.revoked
            && page.phase.enabled()
            && page.grant == self.grant
            && self.run.current(page)
            && page
                .commands
                .get(&self.window)
                .is_some_and(|s| s.consent.is_some() && s.last == self.number)
    }

    fn checked(&self, page: &Page) -> bool {
        self.current(page)
            && self.run.saved().enabled(&self.run.library, &self.run.copy)
            && self.run.library.matches(&self.run.copy)
    }

    fn action_id(&self) -> String {
        format!("{}{:016x}", hex::encode(self.window), self.number)
    }

    // Session-wide, including Off and reinstalls. Reserve only once we
    // have validated the grant: a stale call must not spend another ID.
    fn reserve_draw(&self, owner: &Owner) -> Result<(), Failure> {
        let mut grants = owner.0.lock().unwrap();
        if grants.draws.len() >= MAX_WINDOWS_PER_GRANT && !grants.draws.contains_key(&self.window) {
            return Err(Failure::Unavailable);
        }
        let last = grants.draws.entry(self.window).or_default();
        if self.number <= *last {
            return Err(Failure::Changed);
        }
        *last = self.number;
        Ok(())
    }

    fn queue(
        &self,
        page: &mut Page,
        question: command::Request,
    ) -> oneshot::Receiver<command::Reply> {
        let (sender, receiver) = oneshot::channel();
        page.commands.get_mut(&self.window).unwrap().sender = Some(sender);
        page.remove_request(self.window);
        page.questions
            .push((Question::Command(self.window, question), State::Waiting));
        if page.work.show(true) {
            schedule::wake();
        }
        self.run.next.notify_one();
        receiver
    }
}

impl lalia_node::sync::PostingConsent for Consent {
    fn hold(&self) -> Option<impl Sized + '_> {
        // Loss closes the watch under the node lock, even if access was
        // restored before the runner's watcher could retire the grant.
        self.access.has_changed().ok()?;
        let live = self.live.lock().unwrap();
        (*live).then_some(live)
    }
}

struct Pending<'a>(Option<Ticket<'a>>);

impl Pending<'_> {
    fn keep_for_retry(mut self) {
        self.0 = None;
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        // The bridge can also drop a future before admission. Never cancel
        // a newer question, including one under a newly issued grant.
        if let Some(ticket) = &self.0 {
            let mut page = ticket.run.page.lock().unwrap();
            if ticket.current(&page) {
                page.withdraw(ticket.window);
            }
        }
    }
}

impl Page {
    fn withdraw(&mut self, window: Window) {
        if let Some(s) = self.commands.get_mut(&window) {
            *s = Submission {
                last: s.last,
                consent: None,
                sender: None,
                retry: None,
            };
        }
        self.remove_request(window);
    }

    fn remove_request(&mut self, window: Window) {
        self.questions
            .retain(|(q, _)| !matches!(q, Question::Command(owner, _) if *owner == window));
        if self.questions.is_empty() && self.work.show(false) {
            schedule::wake();
        }
    }

    pub(super) fn answered(&mut self, window: Window, answer: command::Reply) {
        self.remove_request(window);
        if let Some(s) = self.commands.get_mut(&window)
            && let Some(sender) = s.sender.take()
        {
            drop(sender.send(answer));
        }
    }
}

impl Runner {
    pub(crate) async fn submit(
        self: &Arc<Self>,
        owner: &Owner,
        node: &Node,
        request: ExtensionSubmissionDto,
    ) -> Result<Option<ExtensionAnswerDto>, Failure> {
        let mut window = [0; 16];
        hex::decode_to_slice(&request.window, &mut window).map_err(|_| Failure::Changed)?;
        let ticket = Ticket {
            run: self,
            window,
            grant: request.grant,
            number: request.submission,
        };
        let chat = self.chat.ok_or(Failure::Changed)?;
        let id = ticket.action_id();
        let random = self.saved.choices.rights.random;
        let post = self.saved.choices.rights.post_answer;
        if post != request.post_answer || request.retry && (!post || request.argument.is_none()) {
            return Err(Failure::Changed);
        }
        let Some(argument) = request.argument else {
            let mut page = self.page.lock().unwrap();
            let s = self.entry(&mut page, &ticket)?;
            s.last = ticket.number;
            page.withdraw(window);
            return Ok(None);
        };
        let pending;
        let frozen = if request.retry {
            let mut page = self.page.lock().unwrap();
            if !ticket.current(&page) {
                return Err(Failure::Changed);
            }
            let s = page.commands.get_mut(&window).unwrap();
            let frozen = s
                .retry
                .take_if(|f| f.argument == argument)
                .ok_or(Failure::Changed)?;
            pending = Pending(Some(ticket));
            frozen
        } else {
            let can_draw = || {
                node.can_draw(chat, &id, post)
                    .map_err(|_| Failure::Unavailable)?
                    .then_some(())
                    .ok_or(Failure::Changed)
            };
            if random || post {
                can_draw()?;
            }
            let sizing = self.copy.request.rights.random;
            let first = command::Request::new(&argument, sizing).map_err(|_| Failure::Invalid)?;
            let reply = {
                let mut page = self.page.lock().unwrap();
                let s = self.entry(&mut page, &ticket)?;
                if ticket.number == s.last {
                    return Err(Failure::Changed);
                }
                if random || post {
                    ticket.reserve_draw(owner)?;
                }
                *s = Submission {
                    last: ticket.number,
                    consent: Some(Consent {
                        live: Arc::new(Mutex::new(true)),
                        access: self.access.clone(),
                    }),
                    sender: None,
                    retry: None,
                };
                pending = Pending(Some(ticket));
                ticket.queue(&mut page, first.clone())
            };
            let (question, answer) = match reply.await.map_err(|_| Failure::Changed)? {
                // A sizing guest can return private help before a draw.
                command::Reply::Card(answer) if sizing => {
                    return self.card(&ticket, answer).map(Some);
                }
                command::Reply::Card(answer) => (first, answer),
                command::Reply::Size(_) if !random => {
                    let notice = command::Answer {
                        title: "This command needs random numbers".into(),
                        lines: vec![
                            "Turn on “Use random numbers” in the extension’s settings.".into(),
                        ],
                    };
                    return self.card(&ticket, notice).map(Some);
                }
                command::Reply::Size(size) => {
                    can_draw()?;
                    let (question, reply) = {
                        let mut page = self.page.lock().unwrap();
                        if !ticket.checked(&page) {
                            return Err(Failure::Changed);
                        }
                        let question = size
                            .draw(&argument, |block| {
                                SystemRandom::new()
                                    .fill(block)
                                    .map_err(|_| std::io::Error::other("no randomness"))
                            })
                            .map_err(|_| Failure::Unavailable)?;
                        let reply = ticket.queue(&mut page, question.clone());
                        (question, reply)
                    };
                    let command::Reply::Card(answer) = reply.await.map_err(|_| Failure::Changed)?
                    else {
                        return Err(Failure::Invalid);
                    };
                    if !size.accepts(&answer) {
                        return Err(Failure::Invalid);
                    }
                    (question, answer)
                }
            };
            if !post {
                return self.card(&ticket, answer).map(Some);
            }
            Frozen {
                argument,
                _question: question,
                answer,
            }
        };
        let make = || {
            let command = answer_command(frozen.answer.lines.join("\n"), &self.copy.package)
                .ok_or(Failure::Invalid)?;
            Ok::<_, Failure>(crate::api::request_of(chat, id.clone(), command))
        };
        // Check files before queueing, including on Send this answer. No
        // installation or permission file is opened by the node writer.
        let consent = {
            let page = self.page.lock().unwrap();
            if !post || !ticket.checked(&page) {
                return Err(Failure::Changed);
            }
            page.commands[&window].consent.clone().unwrap()
        };
        let outcome = match node.post_answer(make()?, Some(consent)).await {
            Ok(outcome) => outcome,
            Err(_) => node
                .post_answer(make()?, None::<Consent>)
                .await
                .map_err(|_| Failure::Unavailable)?,
        };
        match outcome {
            CommandOutcome::Done { .. } => Ok(Some(ExtensionAnswerDto {
                title: String::new(),
                lines: vec![],
                posted: Some(true),
            })),
            CommandOutcome::Refused(CommandRefusal::Conflict(_)) => Err(Failure::Changed),
            CommandOutcome::Refused(_) => {
                let mut page = self.page.lock().unwrap();
                if !ticket.checked(&page) {
                    return Err(Failure::Changed);
                }
                let answer = ExtensionAnswerDto {
                    title: frozen.answer.title.clone(),
                    lines: frozen.answer.lines.clone(),
                    posted: Some(false),
                };
                page.commands.get_mut(&window).unwrap().retry = Some(frozen);
                pending.keep_for_retry();
                Ok(Some(answer))
            }
        }
    }

    fn card(
        &self,
        ticket: &Ticket<'_>,
        answer: command::Answer,
    ) -> Result<ExtensionAnswerDto, Failure> {
        if !ticket.current(&self.page.lock().unwrap()) {
            return Err(Failure::Changed);
        }
        Ok(ExtensionAnswerDto {
            title: answer.title,
            lines: answer.lines,
            posted: None,
        })
    }

    fn entry<'a>(
        &self,
        page: &'a mut Page,
        ticket: &Ticket<'_>,
    ) -> Result<&'a mut Submission, Failure> {
        let window = ticket.window;
        if page.revoked
            || !page.phase.enabled()
            || page.grant != ticket.grant
            || self.saved.choices.rights.submit != Some(true)
            || !self.current(page)
            || ticket.number == 0
        {
            return Err(Failure::Changed);
        }
        // Remember withdrawals too: a delayed Submit cannot revive a card.
        if page.commands.len() >= MAX_WINDOWS_PER_GRANT && !page.commands.contains_key(&window) {
            return Err(Failure::Unavailable);
        }
        let s = page.commands.entry(window).or_default();
        if ticket.number < s.last {
            return Err(Failure::Changed);
        }
        Ok(s)
    }
}
