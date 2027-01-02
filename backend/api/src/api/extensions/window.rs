//! A window holds the session's dialog until explicit dismissal or shutdown.
use super::super::extension_window::{ExtensionAnswerDto, ExtensionSubmissionDto};
use super::super::extension_window::{
    ExtensionChoicesDto, ExtensionCopyDto, ExtensionFailureDto as Failure, ExtensionPhaseDto,
    ExtensionRemovalDto, ExtensionReviewDto, ExtensionRunDto, ExtensionSettingsDto,
};
use super::super::extension_window::{
    ExtensionDamageDto, ExtensionDiscardDto, ExtensionSlotDto, ExtensionSlotStateDto,
};
use super::{
    ChangeError, Damage, Details, FileDto, Panel, Proposal, Review, Slot, get_session, live,
};
use super::{Phase, RunStatus};
use lalia_highlight_desktop::Preparation;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) fn next() -> Result<u64, Failure> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| Failure::Unavailable)
}

impl From<Details> for ExtensionCopyDto {
    fn from(copy: Details) -> Self {
        Self {
            pane: copy.pane,
            requests_post: copy.request.rights.post,
            requests_random: copy.request.rights.random,
            requests_date: copy.request.rights.local_date,
            cleanup: copy.request.cleanup,
            command: copy.request.command.clone(),
            records: copy.request.rights.read_own.then_some(
                super::super::extension_window::ExtensionRecordAccessDto {
                    read: true,
                    save: copy.request.rights.save,
                },
            ),
            sources: (copy.request.rights.people || copy.request.rights.channels)
                .then(|| copy.request.rights.into()),
            name: copy.name,
            publisher: copy.publisher,
            digest: hex::encode(copy.pin),
            bytes: u32::try_from(copy.component_bytes).unwrap(),
        }
    }
}

pub(in crate::api) fn available(session: u64) -> bool {
    get_session(session).is_ok_and(|rt| rt.extensions.is_some() && live(&rt).is_ok())
}

pub(in crate::api) fn open(session: u64) -> Result<u64, Failure> {
    let number = next()?;
    Panel::acquire(session, Some(number)).map_err(|_| Failure::Unavailable)?;
    Ok(number)
}

fn handle(session: u64, number: u64) -> Panel {
    Panel {
        session,
        window: Some(number),
    }
}

pub(in crate::api) fn notice(
    session: u64,
    number: u64,
) -> Result<Option<super::super::extension_window::ExtensionNoticeDto>, Failure> {
    let panel = handle(session, number);
    #[cfg(windows)]
    let found = {
        let home = panel.home().map_err(|_| Failure::Changed)?;
        let (problem, cleanup) = home.notice();
        (problem.is_some() || cleanup).then(|| super::super::extension_window::ExtensionNoticeDto {
            step: problem.map(|p| p.step.to_owned()),
            code: problem.and_then(|p| p.code),
            record: problem.is_some_and(|p| p.record),
            cleanup,
        })
    };
    #[cfg(not(windows))]
    let found = None;
    panel.with(|_, _| Ok(())).map_err(|_| Failure::Changed)?;
    Ok(super::notice::with_refusal(
        found,
        lalia_highlight_desktop::unprotected(),
    ))
}

pub(in crate::api) fn close(session: u64, number: u64) {
    if let Ok(rt) = get_session(session)
        && let Some(controls) = &rt.extensions
    {
        controls
            .dialog
            .lock()
            .unwrap()
            .take_if(|d| d.window == Some(number));
    }
}

fn number(panel: &Panel, proposal: &Proposal) -> Result<u64, Failure> {
    let id = next()?;
    panel
        .with(|d, rt| {
            if rt.extensions.as_ref().unwrap().recovering() {
                return Err(io::Error::other("recovery in progress"));
            }
            d.number(proposal, id)
        })
        .map_err(|_| Failure::Changed)?;
    Ok(id)
}

pub(in crate::api) fn inspect(
    session: u64,
    id: u64,
    index: u32,
    file: &FileDto,
    changed: i64,
) -> Result<ExtensionReviewDto, Failure> {
    let panel = handle(session, id);
    let index = usize::try_from(index).map_err(|_| Failure::Changed)?;
    // Classify only the incoming file. A failure to read an installed
    // slot or revalidate the post says nothing about the attachment.
    let mut failure = Failure::Changed;
    let proposal = panel
        .read_saved(index, file, changed, |path| {
            Review::read(path).inspect_err(|error| {
                use lalia_release::package::Invalid;
                failure = match crate::api::packages::invalid(error) {
                    Some(Invalid::Newer) => Failure::Newer,
                    _ => Failure::Invalid,
                };
            })
        })
        .map_err(|_| failure)?;
    let decision = proposal
        .offered()
        .then(|| number(&panel, &proposal))
        .transpose()?;
    let poster = proposal.posted_by.ok_or(Failure::Changed)?;
    let previous = proposal
        .current
        .as_ref()
        .and_then(|copy| panel.saved(copy))
        .map(|s| s.choices.into());
    Ok(ExtensionReviewDto {
        previous,
        incoming: proposal.incoming.ok_or(Failure::Changed)?.into(),
        installed: proposal.current.map(Into::into),
        author: poster.author,
        device: poster.author_device_hex,
        decision,
    })
}

pub(in crate::api) fn status(
    session: u64,
    id: u64,
    name: &str,
) -> Result<Option<ExtensionCopyDto>, Failure> {
    let listing = handle(session, id)
        .with(|dialog, _| {
            dialog.begin();
            dialog.status()
        })
        .map_err(|_| Failure::Unavailable)?;
    for slot in listing.slots {
        match slot {
            Slot::Installed(copy) if copy.name == name => return Ok(Some(copy.into())),
            Slot::Newer(slot) if slot == name => return Err(Failure::Newer),
            Slot::Unavailable(slot) | Slot::Damaged { name: slot, .. } if slot == name => {
                return Err(Failure::Unavailable);
            }
            Slot::Installed(_) | Slot::Damaged { .. } | Slot::Unavailable(_) | Slot::Newer(_) => {}
        }
    }
    if listing.more || listing.unexpected || !lalia_release::package::valid_name(name) {
        return Err(Failure::Unavailable);
    }
    Ok(None)
}

pub(in crate::api) fn removal(
    session: u64,
    id: u64,
    name: &str,
    pin: &str,
) -> Result<ExtensionRemovalDto, Failure> {
    let panel = handle(session, id);
    let proposal = panel.removal(name).map_err(|_| Failure::Changed)?;
    let current = proposal.current.as_ref().ok_or(Failure::Changed)?;
    if hex::encode(current.pin) != pin {
        return Err(Failure::Changed);
    }
    Ok(ExtensionRemovalDto {
        installed: current.clone().into(),
        decision: number(&panel, &proposal)?,
    })
}

impl From<Damage> for ExtensionDamageDto {
    fn from(damage: Damage) -> Self {
        match damage {
            Damage::Invalid => Self::Invalid,
            Damage::WrongSlot => Self::WrongName,
            Damage::TooLarge => Self::TooLarge,
            Damage::Unreadable => Self::Unreadable,
        }
    }
}

pub(in crate::api) fn library(session: u64, id: u64) -> Result<Vec<ExtensionSlotDto>, Failure> {
    let slots = handle(session, id)
        .library()
        .map_err(|_| Failure::Unavailable)?;
    Ok(slots
        .into_iter()
        .map(|slot| match slot {
            Slot::Installed(copy) => ExtensionSlotDto {
                name: copy.name.clone(),
                state: ExtensionSlotStateDto::Ready,
                installed: Some(copy.into()),
                damage: None,
            },
            Slot::Damaged { name, reason } => ExtensionSlotDto {
                name,
                state: ExtensionSlotStateDto::Damaged,
                installed: None,
                damage: Some(reason.into()),
            },
            Slot::Unavailable(name) => ExtensionSlotDto {
                name,
                state: ExtensionSlotStateDto::Unavailable,
                installed: None,
                damage: None,
            },
            Slot::Newer(name) => ExtensionSlotDto {
                name,
                state: ExtensionSlotStateDto::Newer,
                installed: None,
                damage: None,
            },
        })
        .collect())
}

pub(in crate::api) fn damaged(
    session: u64,
    id: u64,
    selected: Option<&str>,
) -> Result<ExtensionDiscardDto, Failure> {
    let decision = next()?;
    let removal = handle(session, id)
        .with(|dialog, _| dialog.review_damage(decision, selected))
        .map_err(|_| Failure::Unavailable)?;
    Ok(ExtensionDiscardDto {
        name: removal.name,
        reason: removal.reason.into(),
        decision,
    })
}

pub(in crate::api) fn confirm(
    session: u64,
    id: u64,
    decision: u64,
) -> Result<Option<ExtensionCopyDto>, Failure> {
    let panel = handle(session, id);
    if let Some(removal) = panel
        .with(|d, _| Ok(d.discard_decision(decision)))
        .map_err(|_| Failure::Changed)?
    {
        return panel
            .confirm_damaged(&removal)
            .map(|()| None)
            .map_err(|_| Failure::Uncertain);
    }
    panel
        .check_and_apply(|d| d.selected(decision))
        .map(|copy| copy.map(Into::into))
        .map_err(failure)
}

fn failure(error: ChangeError) -> Failure {
    match error {
        ChangeError::Worker(Preparation::Missing) => Failure::WorkerMissing,
        ChangeError::Worker(
            Preparation::Refused(_) | Preparation::Late | Preparation::Cancelled,
        )
        | ChangeError::Check(_) => Failure::Unavailable,
        ChangeError::Refused(_) => Failure::Changed,
        ChangeError::Uncertain(_) => Failure::Uncertain,
    }
}

impl From<RunStatus<String>> for ExtensionRunDto {
    fn from(run: RunStatus<String>) -> Self {
        let phase = match run.phase {
            Phase::Starting => ExtensionPhaseDto::Starting,
            Phase::On => ExtensionPhaseDto::On,
            Phase::Stopping => ExtensionPhaseDto::Stopping,
            Phase::Off => ExtensionPhaseDto::Off,
            Phase::WaitingOpen => ExtensionPhaseDto::WaitingOpen,
            Phase::WaitingCapacity => ExtensionPhaseDto::WaitingCapacity,
            Phase::Failed(_) => ExtensionPhaseDto::Failed,
        };
        let reason = match run.phase {
            Phase::Failed(why) => Some(why),
            Phase::Starting
            | Phase::On
            | Phase::Stopping
            | Phase::Off
            | Phase::WaitingOpen
            | Phase::WaitingCapacity => None,
        };
        Self {
            grant: run.grant,
            instance: run.instance,
            copy: run.copy.into(),
            phase,
            reason,
            space: run.space,
            choices: ExtensionChoicesDto {
                channel: run.channel,
                read: run.rights.read,
                mark: run.rights.mark,
                random: run.rights.random,
                local_date: run.rights.local_date,
                records: run.rights.records,
                submit: run.rights.submit,
                post_answer: run.rights.post_answer,
                sources: run.rights.sources,
                space_mb: u32::try_from(run.limits.bytes / lalia_node::sync::app_writer::MB)
                    .unwrap(),
                on: run.phase.enabled(),
            },
            marked: run.marks,
            drawing: run.drawing,
        }
    }
}

pub(in crate::api) async fn submit(
    session: u64,
    request: ExtensionSubmissionDto,
) -> Result<Option<ExtensionAnswerDto>, Failure> {
    let rt = get_session(session).map_err(|_| Failure::Unavailable)?;
    live(&rt).map_err(|_| Failure::Unavailable)?;
    let controls = rt.extensions.as_ref().ok_or(Failure::Unavailable)?;
    let (runs, _) = controls.runner.snapshot();
    let run = runs
        .into_iter()
        .find(|run| {
            run.copy.name == request.copy.name
                && ExtensionCopyDto::from(run.copy.clone()) == request.copy
        })
        .ok_or(Failure::Changed)?;
    let chat = run.chat.ok_or(Failure::Changed)?;
    if request.channel != hex::encode(chat.as_bytes())
        || request.argument.is_some()
            && (controls.recovering() || !rt.show_tx.borrow().looking_at.contains(&chat))
    {
        return Err(Failure::Changed);
    }
    let answer = run.submit(&controls.runner, &rt.node, request).await?;
    live(&rt).map_err(|_| Failure::Unavailable)?;
    Ok(answer)
}

pub(in crate::api) fn pane(
    session: u64,
    key: &str,
) -> Result<std::sync::Arc<super::super::packages::dialog::runner::Runner>, Failure> {
    let rt = get_session(session).map_err(|_| Failure::Unavailable)?;
    live(&rt).map_err(|_| Failure::Unavailable)?;
    rt.extensions
        .as_ref()
        .and_then(|controls| controls.runner.pane(key))
        .ok_or(Failure::Changed)
}

pub(in crate::api) fn install(
    session: u64,
    id: u64,
    decision: u64,
    choices: ExtensionChoicesDto,
) -> Result<ExtensionCopyDto, Failure> {
    handle(session, id)
        .install_with(|d| d.selected(decision), choices)
        .map(|(copy, _)| copy.into())
        .map_err(failure)
}

pub(in crate::api) fn settings(session: u64, id: u64) -> Result<u64, Failure> {
    handle(session, id).settings().map_err(|_| Failure::Changed)
}

pub(in crate::api) fn review_settings(
    session: u64,
    id: u64,
    selected: Option<&ExtensionCopyDto>,
) -> Result<Option<ExtensionSettingsDto>, Failure> {
    handle(session, id)
        .review_settings(selected)
        .map_err(|_| Failure::Unavailable)
}

pub(in crate::api) fn change(
    session: u64,
    id: u64,
    decision: u64,
    choices: ExtensionChoicesDto,
) -> Result<(), Failure> {
    handle(session, id)
        .change(decision, choices)
        .map_err(failure)
}

pub(in crate::api) fn switch(
    session: u64,
    id: u64,
    decision: u64,
    on: bool,
) -> Result<(), Failure> {
    handle(session, id)
        .switch_with(decision, on)
        .map_err(failure)
}
