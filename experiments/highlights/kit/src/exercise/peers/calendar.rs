//! A saving package also gets a loopback exercise using the real App
//! writer. Only host-created fields and actions enter these histories.
use super::{Grant, Node, Query, ReaderKind, Root, Trial, Update, deadline, join};
use crate::dated::{Field, Request, Row};
use crate::{Context, Result, bail, ensure, package, wire, worker};
use lalia_node::CommandOutcome;
use lalia_node::sync::app_reader::dated::{Change, Entry, Interval, Month, Page, Range};
use lalia_node::sync::app_reader::fold::{Error, Fold};
use std::future::ready;
use std::sync::Arc;

const DATES: Interval = Interval {
    all_day: true,
    start: -1,
    end: 2,
};

async fn january(
    trial: &Trial,
    package: &package::Package<'_>,
    viewer: usize,
    node: &Arc<Node>,
) -> Result<Month> {
    const DAY: i64 = 86_400_000;
    let range = Range {
        days: Interval {
            all_day: true,
            start: 0,
            end: 31,
        },
        instants: Interval {
            all_day: false,
            start: 0,
            end: 31 * DAY,
        },
        years: Interval {
            all_day: false,
            start: -719_162 * DAY,
            end: 2_932_897 * DAY,
        },
    };
    let view = node.app_chunks(trial.chat);
    let at = view.revision()?;
    let mut next = view.records(at, trial.package.clone(), trial.format, Query::All, None);
    let mut fold = Fold::new(
        package.request.formats[&trial.format].clone(),
        package.request.cleanup,
        true,
    );
    let applied = loop {
        let chunk = next.await.context("opening January")??;
        let mut guest_error = None;
        fold.extend(chunk.changes, chunk.targets, |group| {
            let reduced = worker(package.component, |guest| {
                let mut e = wire::group(trial.format, group.len());
                for record in group {
                    wire::change(
                        &mut e,
                        record.kind,
                        &record.data,
                        trial.author(record.author, viewer),
                    );
                }
                let reply = guest.reduce(wire::finish(e)?, deadline())?;
                Ok(wire::reduction(&reply, group.len())?)
            });
            ready(reduced.map_err(|error| {
                guest_error = Some(error);
                Error::Invalid
            }))
        })
        .await
        .map_err(|error| guest_error.unwrap_or_else(|| error.into()))?;
        match chunk.result {
            Err(resume) => next = view.resume(resume),
            Ok(Update::Ready(applied)) => break applied,
            Ok(_) => bail!("incomplete calendar"),
        }
    };
    fold.finish()?;
    let Page::Ready(month) = fold.month(&applied, range)? else {
        bail!("incomplete calendar")
    };
    ensure!(
        at == view.revision()?,
        "dated history changed while opening January"
    );
    Ok(month)
}

async fn save(
    grant: &Arc<Grant>,
    month: &Month,
    id: &str,
    change: Change<'_>,
    replay: bool,
) -> Result<Option<Root>> {
    let (outcome, root) = grant
        .save_dated(
            grant.reading().context("dated grant lost")?,
            id.to_owned(),
            month,
            change,
        )
        .await?;
    ensure!(
        matches!(outcome, CommandOutcome::Done { replayed, .. } if replayed == replay),
        "unexpected dated receipt for {id}: {outcome:?}"
    );
    Ok(root)
}

fn draw(
    trial: &Trial,
    viewer: usize,
    bytes: &[u8],
    rules: &[Field],
    month: &Month,
) -> Result<Vec<usize>> {
    let [event] = month.events() else {
        bail!("expected one January event")
    };
    let entry = Entry::read(&event.body, rules.len()).context("reading dated fields")?;
    ensure!(entry.interval == DATES, "changed event dates");
    ensure!(event.links.is_empty(), "unexpected event links");
    let row = Row {
        author: trial.author(event.revision_author, viewer),
        id: 1,
        data: &event.body,
        links: Vec::new(),
        local_start: (1969, 12, 31, 0, 0),
        local_end: (1970, 1, 3, 0, 0),
    };
    let request = Request::new((360, 640, 1000, true), (1970, 1), &[row])?;
    worker(bytes, |guest| {
        let (_, order) = request.ask(|bytes| guest.draw(bytes, deadline()), Some(rules))?;
        Ok(order)
    })
}

async fn run(trial: &Trial, package: &package::Package<'_>, rules: &[Field]) -> Result<()> {
    let bytes = package.component;
    let open = async |viewer, node: &Arc<Node>| january(trial, package, viewer, node).await;
    let order_for = |viewer, month: &Month| draw(trial, viewer, bytes, rules, month);
    let root = trial
        .session(0, async |a| {
            let grant = trial.grant(a).await?;
            a.acknowledge_readers(trial.chat, ReaderKind::Dated).await?;
            let empty = open(0, a).await?;
            ensure!(empty.events().is_empty(), "non-empty new calendar");
            let fields = vec!["Picnic"; rules.len()];
            let create = || Change::Save {
                create: None,
                interval: DATES,
                fields: &fields,
            };
            let root = save(&grant, &empty, "create", create(), false)
                .await?
                .context("missing Create")?;
            let used = grant.used_bytes();
            let replay = save(&grant, &empty, "create", create(), true).await?;
            ensure!(
                replay == Some(root) && used > 0 && grant.used_bytes() == used,
                "Create replay changed usage or identity"
            );
            trial
                .session(1, async |b| {
                    join(a, b).await?;
                    trial.signed(b, root, 0).await?;
                    let dates = b.reader_warning(trial.chat, ReaderKind::Dated)?;
                    let groups = b.reader_warning(trial.chat, ReaderKind::Groups)?;
                    ensure!(
                        dates.unknown.len() == 1
                            && dates.old.is_empty()
                            && dates.inline.is_empty()
                            && groups.old.len() == 1
                            && groups.inline == groups.old,
                        "the first Hello did not distinguish dated panes from groups"
                    );
                    let initial = open(0, a).await?;
                    ensure!(
                        initial.events() == open(1, b).await?.events(),
                        "Create did not replicate"
                    );
                    order_for(0, &initial)?;
                    Ok(())
                })
                .await?;
            Ok(root)
        })
        .await?;
    for (index, name) in ["Lunch", "Dinner"].into_iter().enumerate() {
        trial
            .session(index, async |node| {
                let grant = trial.grant(node).await?;
                trial.signed(node, root, 0).await?;
                let before = open(index, node).await?;
                let fields = vec![name; rules.len()];
                let edit = Change::Save {
                    create: Some(root),
                    interval: DATES,
                    fields: &fields,
                };
                save(&grant, &before, "edit", edit, false).await?;
                Ok(())
            })
            .await?;
    }
    let (joined, order) = trial
        .session(0, async |a| {
            trial
                .session(1, async |b| {
                    join(a, b).await?;
                    let group = trial.signed(a, root, 2).await?;
                    ensure!(
                        group == trial.signed(b, root, 2).await?,
                        "different signed edits"
                    );
                    let winner = &group[2];
                    let left = open(0, a).await?;
                    let right = open(1, b).await?;
                    let [event] = left.events() else {
                        bail!("lost the event on reunion")
                    };
                    let reduced = worker(bytes, |guest| trial.fold_signed(&group, 0, guest))?;
                    let interval = wire::Key::Interval(DATES.start, DATES.end);
                    ensure!(
                        left.events() == right.events()
                            && reduced.free.is_empty()
                            && reduced.keep == [(0, true, None), (2, true, Some(interval))]
                            && event.create == root
                            && event.revision == winner.id
                            && event.revision_author == winner.item.author
                            && winner
                                .item
                                .body
                                .as_ref()
                                .and_then(|body| lalia_node::sync::app_reader::Body::read(body))
                                .is_some_and(|body| body.data == event.body),
                        "January disagrees with the winning signed edit"
                    );
                    let order = order_for(0, &left)?;
                    ensure!(order == order_for(1, &right)?, "January drawings differ");
                    Ok((left, order))
                })
                .await
        })
        .await?;
    trial
        .session(1, async |b| {
            let grant = trial.grant(b).await?;
            let restarted = open(1, b).await?;
            ensure!(
                joined.events() == restarted.events() && order == order_for(1, &restarted)?,
                "January changed after restart"
            );
            trial
                .session(2, async |fresh| {
                    join(b, fresh).await?;
                    trial.signed(fresh, root, 2).await?;
                    let cold = open(2, fresh).await?;
                    ensure!(
                        joined.events() == cold.events() && order == order_for(2, &cold)?,
                        "fresh January reader disagrees"
                    );
                    let current = open(1, b).await?;
                    ensure!(
                        current.events() == restarted.events(),
                        "event changed before removal"
                    );
                    save(&grant, &current, "remove", Change::Remove(root), false).await?;
                    let group = trial.signed(fresh, root, 3).await?;
                    let removed = worker(bytes, |guest| trial.fold_signed(&group, 2, guest))?;
                    ensure!(
                        removed.free.is_empty() && removed.keep.iter().all(|&(_, show, _)| !show),
                        "the guest showed or freed a removed event"
                    );
                    for (viewer, node) in [(1, b), (2, fresh)] {
                        ensure!(
                            open(viewer, node).await?.events().is_empty(),
                            "Remove left an event visible"
                        );
                    }
                    Ok(())
                })
                .await
        })
        .await?;
    println!(
        "dated loopback: Create replay, two offline edits, restart, fresh reader and shared Remove"
    );
    Ok(())
}

pub(crate) fn test(package: &package::Package<'_>, rules: &[Field]) -> Result<()> {
    let trial = Trial::new(package)?;
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(run(&trial, package, rules))
}
