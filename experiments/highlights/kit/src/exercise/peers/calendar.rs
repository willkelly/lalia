//! A saving package also gets a loopback exercise using the real App
//! writer. Only host-created fields and actions enter these histories.
use super::{Grant, Node, ReaderKind, Root, Trial, join, os_bytes};
use crate::dated::{Field, Request, Row};
use crate::{Context, Installed, Result, bail, ensure, package};
use lalia_node::CommandOutcome;
use lalia_node::sync::app_reader::dated::{Change, Entry, Interval, Month, Page, Range};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DATES: Interval = Interval {
    all_day: true,
    start: -1,
    end: 2,
};

async fn january(trial: &Trial, node: &Arc<Node>) -> Result<Month> {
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
    let view = node.dated_entries(trial.chat, trial.package.clone());
    let at = view.revision()?;
    let Page::Ready(month) = view.month(at, range).await.context("opening January")?? else {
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
    let row = Row {
        author: trial.author(event.revision_author, viewer),
        reference: os_bytes()?,
        all_day: true,
        start: DATES.start,
        end: DATES.end,
        local_start: (1969, 12, 31, 0, 0),
        local_end: (1970, 1, 3, 0, 0),
        fields: &entry.fields,
    };
    let request = Request::new((360, 640, 1000, true), (1970, 1), &[row])?;
    let image = Installed::prepare().map_err(|e| anyhow::anyhow!("{}", e.message()))?;
    let mut guest = image.drawing(bytes).map_err(anyhow::Error::msg)?;
    let result = request.ask(
        |bytes| guest.draw(bytes, Instant::now() + Duration::from_millis(50)),
        Some(rules),
    );
    guest.shutdown().context("stopping dated worker")?;
    Ok(result?.1)
}

async fn run(trial: &Trial, bytes: &[u8], rules: &[Field]) -> Result<()> {
    let order_for = |viewer, month: &Month| draw(trial, viewer, bytes, rules, month);
    let root = trial
        .session(0, async |a| {
            let grant = trial.grant(a).await?;
            a.acknowledge_readers(trial.chat, ReaderKind::Dated).await?;
            let empty = january(trial, a).await?;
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
                    let initial = january(trial, a).await?;
                    ensure!(
                        initial.events() == january(trial, b).await?.events(),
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
                let before = january(trial, node).await?;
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
                    let edits = trial.signed(a, root, 2).await?;
                    ensure!(
                        edits == trial.signed(b, root, 2).await?,
                        "different signed edits"
                    );
                    let winner = edits
                        .iter()
                        .max_by_key(|op| (op.item.stamp_ms, op.id.device, op.id.event))
                        .context("lost both edits")?;
                    let left = january(trial, a).await?;
                    let right = january(trial, b).await?;
                    let [event] = left.events() else {
                        bail!("lost the event on reunion")
                    };
                    ensure!(
                        left.events() == right.events()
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
            let restarted = january(trial, b).await?;
            ensure!(
                joined.events() == restarted.events() && order == order_for(1, &restarted)?,
                "January changed after restart"
            );
            trial
                .session(2, async |fresh| {
                    join(b, fresh).await?;
                    trial.signed(fresh, root, 2).await?;
                    let cold = january(trial, fresh).await?;
                    ensure!(
                        joined.events() == cold.events() && order == order_for(2, &cold)?,
                        "fresh January reader disagrees"
                    );
                    let current = january(trial, b).await?;
                    ensure!(
                        current.events() == restarted.events(),
                        "event changed before removal"
                    );
                    save(&grant, &current, "remove", Change::Remove(root), false).await?;
                    trial.signed(fresh, root, 3).await?;
                    for node in [b, fresh] {
                        ensure!(
                            january(trial, node).await?.events().is_empty(),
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
        .block_on(run(&trial, package.component, rules))
}
