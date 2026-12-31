//! Test the signed component, never a native build of the author's code.
use super::*;
use crate::wire::{Leaf, Reduction, Selection};
use minicbor::Encoder;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

pub(super) mod peers;

const SEED: u32 = 173;
const CHANGES: usize = 8;

struct Guest<'a> {
    running: &'a mut Running,
    request: &'a Request,
    format: u32,
    initial: Selection,
}

impl<'a> Guest<'a> {
    fn new(running: &'a mut Running, request: &'a Request) -> Result<Self> {
        ensure!(request.formats.len() == 1, "expected one record format");
        let (&format, kinds) = request.formats.first_key_value().unwrap();
        let initial = wire::initial(kinds, |bytes| running.draw(bytes, deadline()))?;
        Ok(Self {
            running,
            request,
            format,
            initial,
        })
    }
}

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
#[serde(untagged)]
enum Input {
    Text(String),
    Check(bool),
    Empty,
}

type Change = (u32, Input);
// Role, accessible label, operation kind, target index, checked state.
type Control = (u32, String, u32, Option<usize>, Option<bool>);

#[derive(PartialEq, Eq)]
struct Action {
    key: u32,
    control: Control,
    data: Vec<u8>,
    links: Vec<usize>,
}

#[derive(PartialEq, Eq)]
struct Drawing {
    bytes: Vec<u8>,
    actions: Vec<Action>,
    pages: Vec<Selection>,
}

struct Record {
    id: u32,
    kind: u32,
    target: u32,
    data: Vec<u8>,
    author: (u32, bool),
    links: Vec<Option<u32>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Example {
    history: Vec<Change>,
    controls: Vec<Control>,
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_millis(50)
}

fn data(input: &Input) -> Result<Vec<u8>> {
    let mut e = Encoder::new(Vec::new());
    match input {
        Input::Text(text) => e.str(text),
        Input::Check(checked) => e.bool(*checked),
        Input::Empty => e.null(),
    }?;
    let bytes = e.into_writer();
    ensure!(
        bytes.len() <= lalia_node::sync::app_reader::Body::data_limit(0),
        "example data exceeds the record budget"
    );
    Ok(bytes)
}

fn model_author(i: usize) -> (u32, bool) {
    if i.is_multiple_of(2) {
        (7, true)
    } else {
        (3, false)
    }
}

fn reduce(guest: &mut Guest<'_>, history: &[Change], batch: Vec<usize>) -> Result<Reduction> {
    reduce_as(guest, history, batch, model_author)
}

// Work in original signed positions throughout. Only this call sees
// indices local to one reduction. Index 0 is always the original.
fn reduce_as(
    guest: &mut Guest<'_>,
    history: &[Change],
    mut batch: Vec<usize>,
    author: impl Fn(usize) -> (u32, bool),
) -> Result<Reduction> {
    batch.sort_unstable();
    batch.dedup();
    ensure!(
        batch.first() == Some(&0) && batch.len() <= 255,
        "invalid group"
    );
    let mut e = wire::group(guest.format, batch.len());
    for &i in &batch {
        let (kind, input) = &history[i];
        ensure!(
            guest.request.formats[&guest.format].contains(kind),
            "undeclared example kind {kind}"
        );
        wire::change(&mut e, *kind, &data(input)?, author(i));
    }
    let bytes = guest.running.reduce(wire::finish(e)?, deadline())?;
    positions(&bytes, &batch, guest.request.cleanup)
}

pub(super) fn positions(bytes: &[u8], batch: &[usize], cleanup: bool) -> Result<Reduction> {
    let mut reply = wire::reduction(bytes, batch.len())?;
    ensure!(
        cleanup || reply.free.is_empty(),
        "free requires a signed cleanup declaration"
    );
    for (i, _, _) in &mut reply.keep {
        *i = batch[*i];
    }
    for i in &mut reply.free {
        *i = batch[*i];
    }
    Ok(reply)
}

fn draw(
    guest: &mut Guest<'_>,
    pane: &Pane,
    history: &[Change],
    reduction: &Reduction,
) -> Result<Drawing> {
    let visible = reduction
        .keep
        .iter()
        .filter_map(|&(i, show, _)| show.then_some((i, 0)))
        .collect::<Vec<_>>();
    model(guest, pane, history, &visible)
}

// Give the list example's item histories an existing list without moving
// any model positions. Hidden entries leave holes in the handle space.
const PIN: u32 = 65535;

fn model(
    guest: &mut Guest<'_>,
    pane: &Pane,
    history: &[Change],
    visible: &[(usize, usize)],
) -> Result<Drawing> {
    let mut records = Vec::new();
    let selection = if list_example(guest.format, pane) && history.first().is_none_or(|c| c.0 == 1)
    {
        records.push(Record {
            id: PIN,
            kind: 0,
            target: 0,
            data: data(&Input::Text("Picnic".into()))?,
            author: model_author(0),
            links: vec![],
        });
        Selection::Linked(PIN)
    } else {
        guest.initial
    };
    for &(i, original) in visible {
        if matches!(selection, Selection::Kind(k) if history[original].0 != k) {
            continue;
        }
        let (kind, input) = &history[i];
        let mut links = Vec::new();
        if i == original && selection == Selection::Linked(PIN) {
            links.push(Some(PIN));
        }
        records.push(Record {
            id: (i + 1).try_into()?,
            kind: *kind,
            target: if i == original {
                0
            } else {
                (original + 1).try_into()?
            },
            data: data(input)?,
            author: model_author(i),
            links,
        });
    }
    paint(guest, pane, selection, &records)
}

fn paint(
    guest: &mut Guest<'_>,
    pane: &Pane,
    selection: Selection,
    records: &[Record],
) -> Result<Drawing> {
    let mut e = wire::begin("home", (320, 600, 1000, false), wire::PANE);
    e.array(records.len().try_into()?)?;
    for record in records {
        ensure!(
            record.data.len() <= lalia_node::sync::app_reader::Body::data_limit(record.links.len()),
            "record exceeds the budget with its links"
        );
        wire::record(
            &mut e,
            guest.format,
            record.id,
            (record.kind, record.target),
            &record.data,
            record.author,
            &record.links,
        );
    }
    wire::pane_end(&mut e, &[], selection);
    let bytes = guest.running.draw(wire::finish(e)?, deadline())?;
    let tree = wire::tree(&bytes, wire::PANE)?;
    ensure!(tree.effect.is_none(), "unexpected effect on paint");
    let mut actions = Vec::new();
    let mut pages = Vec::new();
    let mut text = Vec::new();
    let original = |id: u32| {
        records
            .iter()
            .find(|r| r.id == id && r.target == 0)
            .with_context(|| format!("not a drawn original: {id}"))
    };
    for leaf in tree.columns.into_iter().flatten().flatten() {
        let (role, key, label, enabled, kind, target, checked, data, links) = match leaf {
            Leaf::Text(value) => {
                text.push(value);
                continue;
            }
            Leaf::Cell(..) => continue,
            Leaf::Page(_, _, enabled, _, page) => {
                ensure!(
                    page.allowed(
                        |kind| guest.request.formats[&guest.format].contains(&kind),
                        |id| original(id).is_ok()
                    ),
                    "page outside the offered selection: {page:?}"
                );
                if enabled {
                    pages.push(page);
                }
                continue;
            }
            Leaf::Author(id) | Leaf::Time(id) => {
                ensure!(
                    records.iter().any(|r| r.id == id),
                    "reference to undrawn record {id}"
                );
                continue;
            }
            Leaf::Control {
                role,
                key,
                label,
                enabled,
                kind,
                target,
                checked,
                data,
                links,
            } => (
                role, key, label, enabled, kind, target, checked, data, links,
            ),
            _ => bail!("unexpected pane leaf"),
        };
        let target = (target != 0).then(|| original(target)).transpose()?;
        let to = target.map(|r| r.kind);
        let target = target.map(|r| usize::try_from(r.id - 1)).transpose()?;
        let links = links
            .into_iter()
            .map(|id| Ok(usize::try_from(original(id)?.id - 1)?))
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            guest.request.formats[&guest.format].contains(&kind),
            "control for undeclared kind {kind}"
        );
        if !enabled {
            continue;
        }
        let value = match role {
            1 => (data == [0xf6]).then_some(Value::Empty),
            2 => Some(Value::Check),
            3 => Some(Value::Text),
            _ => bail!("unknown control {role}"),
        };
        ensure!(
            guest.request.rights.save
                && pane.operations.iter().any(|op| {
                    op.kind == kind && op.target == to && value.is_none_or(|v| v == op.value)
                }),
            "undeclared action for {label:?}: {kind} {value:?} on {to:?}"
        );
        actions.push(Action {
            key,
            control: (
                u32::from(role),
                label.to_owned(),
                kind,
                target,
                (role == 2).then_some(checked),
            ),
            data: data.to_vec(),
            links,
        });
    }
    let list = list_example(guest.format, pane);
    if list {
        for group in records.chunk_by(|_, next| next.target != 0) {
            if group[0].kind == 0 {
                let title: &str = minicbor::decode(&group.last().unwrap().data)?;
                let title = if title.trim().is_empty() {
                    "Untitled list"
                } else {
                    title
                };
                ensure!(text.contains(&title), "missing winning title {title:?}");
            }
        }
    }
    let drawing = Drawing {
        bytes,
        actions,
        pages,
    };
    if list {
        drawing.check_list(selection, records)?;
    }
    Ok(drawing)
}

impl Drawing {
    fn action(&self, kind: u32, target: Option<usize>) -> Result<&Action> {
        let mut actions = self
            .actions
            .iter()
            .filter(|a| (a.control.2, a.control.3) == (kind, target));
        let action = actions
            .next()
            .with_context(|| format!("missing kind {kind} on {target:?}"))?;
        ensure!(
            actions.next().is_none(),
            "ambiguous kind {kind} on {target:?}"
        );
        Ok(action)
    }

    fn check_list(&self, selection: Selection, records: &[Record]) -> Result<()> {
        match selection {
            Selection::Kind(0) => {
                let create = self.action(0, None)?;
                ensure!(
                    create.control.0 == 3 && create.links.is_empty(),
                    "expected a New list field"
                );
                let mut lists = records.iter().filter(|r| r.target == 0);
                ensure!(
                    self.pages.len() == lists.clone().count()
                        && lists.all(|r| self.pages.contains(&Selection::Linked(r.id))),
                    "expected an Open page for each list"
                );
            }
            Selection::Linked(id) => {
                let pin = usize::try_from(id - 1)?;
                let rename = self.action(5, Some(pin))?;
                let add = self.action(1, None)?;
                ensure!(
                    records
                        .first()
                        .is_some_and(|r| r.id == id && r.kind == 0 && r.target == 0)
                        && rename.control.0 == 3
                        && rename.links.is_empty()
                        && add.control.0 == 3
                        && add.links == [pin]
                        && self.pages.contains(&Selection::Kind(0)),
                    "expected the list first, Rename, a linked Add item field and a page back"
                );
            }
            _ => bail!("expected the list index or an open list"),
        }
        Ok(())
    }
}

// Cleanup is a general opt-in. Only exercise the example's actions when
// the author actually described them in the model.
fn list_example(format: u32, pane: &Pane) -> bool {
    format == 3
        && [
            (0, Value::Text, None),
            (5, Value::Text, Some(0)),
            (1, Value::Text, None),
            (2, Value::Check, Some(1)),
            (3, Value::Empty, Some(1)),
            (4, Value::Text, Some(1)),
        ]
        .iter()
        .all(|&action| {
            pane.operations
                .iter()
                .any(|op| (op.kind, op.value, op.target) == action)
        })
}

fn list_controls(guest: &mut Guest<'_>, pane: &Pane) -> Result<()> {
    let lists = [
        (0, Input::Text(" ".into())),
        (0, Input::Text("Dinner".into())),
        (5, Input::Text("Lunch".into())),
    ];
    model(guest, pane, &lists, &[(0, 0), (1, 1), (2, 1)])?;
    let history = [
        (1, Input::Text("milk".into())),
        (1, Input::Text("bread".into())),
        (4, Input::Text("rye".into())),
    ];
    let alone = model(guest, pane, &history, &[(1, 1)])?;
    let together = model(guest, pane, &history, &[(0, 0), (1, 1)])?;
    let renamed = model(guest, pane, &history, &[(0, 0), (1, 1), (2, 1)])?;
    for kind in [2, 3, 4] {
        ensure!(
            alone.action(kind, Some(1))? == together.action(kind, Some(1))?,
            "moving bread changed control {kind}"
        );
        ensure!(
            together.action(kind, Some(0))? == renamed.action(kind, Some(0))?,
            "editing bread changed milk control {kind}"
        );
    }
    let before = together.action(3, Some(1))?;
    let after = renamed.action(3, Some(1))?;
    ensure!(
        before.key == after.key
            && before.control.1.contains("bread")
            && after.control.1.contains("rye")
            && before.control.1 != after.control.1,
        "the Remove button must keep its key and name the current item"
    );
    Ok(())
}

// A fold can forget a loser that an explicit erase makes relevant again.
// Return the histories for the split, replay and restart checks too.
fn list_cleanup(guest: &mut Guest<'_>, pane: &Pane) -> Result<[Vec<Change>; 2]> {
    let titles = vec![
        (0, Input::Text("Picnic".into())),
        (5, Input::Text("Friday".into())),
        (5, Input::Text("Saturday".into())),
        (5, Input::Text("Sunday".into())),
    ];
    let before = reduce(guest, &titles, vec![0, 2, 3])?;
    let after = reduce(guest, &titles, vec![0, 1, 2, 3])?;
    ensure!(
        matches!(before.keep.as_slice(), [(0, true, _), (3, true, _)])
            && before.free == [2]
            && after.keep == before.keep
            && after.free == [1, 2],
        "a backdated Rename must leave the winning title and offer only losing renames"
    );
    let history = vec![
        (1, Input::Text("milk".into())),
        (2, Input::Check(true)),
        (2, Input::Check(false)),
        (3, Input::Empty),
        (3, Input::Empty),
        (4, Input::Text("oat milk".into())),
    ];
    let both = reduce(guest, &history, vec![0, 1, 2])?;
    ensure!(
        matches!(both.keep.as_slice(), [(0, true, _), (2, true, _)])
            && both.free.is_empty()
            && draw(guest, pane, &history, &both)?
                .action(2, Some(0))?
                .control
                .4
                == Some(false),
        "the earlier Set must be dropped from memory but never offered while the item lives"
    );
    let earlier = reduce(guest, &history, vec![0, 1])?;
    ensure!(
        earlier.free.is_empty()
            && draw(guest, pane, &history, &earlier)?
                .action(2, Some(0))?
                .control
                .4
                == Some(true),
        "erasing the winning Set must reveal the earlier Set"
    );

    let removed = reduce(guest, &history, vec![0, 3, 4])?;
    ensure!(
        matches!(removed.keep.as_slice(), [(0, false, _), (4, false, _)]) && removed.free == [0],
        "offer the Add and neither competing Remove"
    );
    let earlier = reduce(guest, &history, vec![0, 3])?;
    ensure!(
        matches!(earlier.keep.as_slice(), [(0, false, _), (3, false, _)]) && earlier.free == [0],
        "erasing the winning Remove must leave the item hidden"
    );
    let all = reduce(guest, &history, (0..history.len()).collect())?;
    ensure!(
        all.keep == removed.keep && all.free == [0, 1, 2, 5],
        "offer the removed Add, Sets and Edit, preserving both Removes"
    );
    Ok([titles, history])
}

pub(super) fn empty(running: &mut Running, pane: &Pane) -> Result<()> {
    let request = pane.request()?;
    let mut guest = Guest::new(running, &request)?;
    let selection = guest.initial;
    paint(&mut guest, pane, selection, &[])?;
    Ok(())
}

// The two writers share the original. Bit i assigns change i to the
// first writer. Each receives the other's full history, including repeats.
fn reunion(
    guest: &mut Guest<'_>,
    history: &[Change],
    mask: u32,
    cold: &Reduction,
) -> Result<Option<String>> {
    let (a, b): (Vec<_>, Vec<_>) =
        (0..history.len()).partition(|&i| i == 0 || mask & (1 << i) != 0);
    let first = reduce(guest, history, a.clone())?;
    // Change the numbers and the viewer independently. The all-ones split
    // also checks the complete history.
    for renumber in [true, false] {
        let other = reduce_as(guest, history, a.clone(), |i| {
            let (number, mine) = model_author(i);
            if renumber {
                (20 - number, mine)
            } else {
                (number, !mine)
            }
        })?;
        if first != other {
            return Ok(Some(format!(
                "changing {} changed the reduction: {first:?} vs {other:?}",
                if renumber { "author numbers" } else { "viewer" }
            )));
        }
    }
    let retained = first.keep.iter().map(|&(i, _, _)| i);
    let merged = reduce(
        guest,
        history,
        retained
            .chain([0])
            .chain(b.iter().copied().rev())
            .chain(b.iter().copied())
            .collect(),
    )?;
    if cold.keep != merged.keep {
        return Ok(Some(format!(
            "cold {:?}, merged {:?}",
            cold.keep, merged.keep
        )));
    }

    // Erasing the original rules out the entire group, including late
    // arrivals. With the original present, start from disk, where even
    // dropped changes survive unless they were actually erased.
    if first.free.contains(&0) && cold.keep.first().is_none_or(|item| item.1) {
        return Ok(Some("late arrival revived a group offered as over".into()));
    }
    let offered = first.free.iter().fold(0_u32, |bits, &i| bits | (1 << i)) & !1;
    // A hand-edited replay may have more changes than the generator.
    ensure!(
        usize::try_from(offered.count_ones())? <= CHANGES,
        "too many offers for exhaustive replay"
    );
    let mut erased = offered;
    while erased != 0 {
        if !b.is_empty() {
            let on_disk = a.iter().copied().filter(|&i| erased & (1 << i) == 0);
            if reduce(guest, history, on_disk.collect())?.keep != first.keep {
                return Ok(Some(format!(
                    "erasing subset {erased:#b} of {:?} changed the first writer's result",
                    first.free
                )));
            }
        }
        let remaining = (0..history.len()).filter(|&i| erased & (1 << i) == 0);
        let after = reduce(guest, history, remaining.collect())?;
        if cold.keep != after.keep {
            return Ok(Some(format!(
                "erasing subset {erased:#b} of {:?} before reunion changed {:?} to {:?}",
                first.free, cold.keep, after.keep
            )));
        }
        // Visit every nonempty subset, bounded by the generated group size.
        erased = (erased - 1) & offered;
    }
    Ok(None)
}

fn difference(guest: &mut Guest<'_>, history: &[Change], mask: u32) -> Result<Option<String>> {
    let cold = reduce(guest, history, (0..history.len()).collect())?;
    reunion(guest, history, mask, &cold)
}

// The signed file supplies the format and cleanup policy. Indices in the
// split refer to the minimized signed order.
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Replay {
    sha256: String,
    seed: u32,
    instance: String,
    history: Vec<Change>,
    split: u32,
}

pub(super) fn replay(package: &package::Package<'_>, path: &Path) -> Result<()> {
    let case: Replay = serde_json::from_slice(&read(path, 65536)?)?;
    ensure!(
        case.sha256 == hex::encode(package.pin),
        "this case belongs to another signed file"
    );
    ensure!(
        case.instance == "home" && (1..=31).contains(&case.history.len()),
        "invalid reduction case"
    );
    ensure!(
        case.split & 1 == 0 && case.split >> case.history.len() == 0,
        "invalid reduction split"
    );
    println!(
        "seed {}, split {}, history {:?}",
        case.seed, case.split, case.history
    );
    worker(package.component, |running| {
        let mut guest = Guest::new(running, &package.request)?;
        if let Some(why) = difference(&mut guest, &case.history, case.split)? {
            bail!("reduction law failed: {why}");
        }
        Ok(())
    })
}

fn failure(
    guest: &mut Guest<'_>,
    package: &package::Package<'_>,
    file: &Path,
    history: &[Change],
    mask: u32,
) -> Result<()> {
    let mut cut = mask;
    let mut small = history.to_vec();
    let mut i = 1;
    while i < small.len() {
        let mut candidate = small.clone();
        candidate.remove(i);
        let next = (cut & ((1 << i) - 1)) | ((cut >> (i + 1)) << i);
        if difference(guest, &candidate, next)?.is_some() {
            small = candidate;
            cut = next;
            i = 1;
        } else {
            i += 1;
        }
    }
    let why =
        difference(guest, &small, cut)?.context("reduction failure changed while minimizing")?;
    let case = Replay {
        sha256: hex::encode(package.pin),
        seed: SEED,
        instance: "home".into(),
        split: cut & ((1 << small.len()) - 1) & !1,
        history: small,
    };
    let mut out = tempfile::Builder::new()
        .prefix("reduction-")
        .suffix(".json")
        .tempfile_in(".")?;
    serde_json::to_writer_pretty(&mut out, &case)?;
    out.as_file().sync_all()?;
    let (_, path) = out.keep()?;
    bail!("reduction law failed: {why}\nlalia-kit replay {file:?} {path:?}")
}

fn change(op: &Operation, n: usize) -> Change {
    (
        op.kind,
        match op.value {
            Value::Empty => Input::Empty,
            Value::Check => Input::Check(n % 2 == 1),
            Value::Text => Input::Text(format!("café {n}")),
        },
    )
}

// Compare one arrival at a time with two offline writers reuniting.
// A late Remove must not hide unbounded growth in the prefix.
pub(super) fn growth(
    limit: usize,
    mut ask: impl FnMut(Vec<usize>) -> Result<Reduction>,
) -> Result<Reduction> {
    let mut fold = |order: Vec<usize>, chunk| {
        let mut result = Reduction::default();
        let mut offered = BTreeSet::new();
        for incoming in order.chunks(chunk) {
            let mut batch = vec![0];
            batch.extend(result.keep.iter().skip(1).map(|v| v.0));
            batch.extend_from_slice(incoming);
            batch.sort_unstable();
            result = ask(batch)?;
            offered.extend(result.free.drain(..));
            ensure!(
                result.keep.len() <= limit,
                "retained {} inputs (bound {limit}) through change {}",
                result.keep.len(),
                incoming.last().unwrap()
            );
        }
        result.free = offered.into_iter().collect();
        Ok::<_, anyhow::Error>(result)
    };
    let warm = fold((1..=300).collect(), 1)?;
    let mut offline: Vec<_> = (1..=300).collect();
    offline.sort_by_key(|i| i % 2);
    let joined = fold(offline, 150.min(255 - limit))?;
    ensure!(warm == joined, "300 changes disagree on reunion");
    Ok(warm)
}

fn repeated(guest: &mut Guest<'_>, pane: &Pane) -> Result<Vec<(Reduction, Vec<u8>)>> {
    let mut results = Vec::new();
    let list = list_example(guest.format, pane);
    for original in pane.operations.iter().filter(|op| op.target.is_none()) {
        let limit = usize::from(original.retained.unwrap_or(254));
        let edits = pane
            .operations
            .iter()
            .filter(|op| op.target == Some(original.kind));
        let mix = list && original.kind == 1;
        for ops in edits
            .clone()
            .map(|op| vec![op])
            .chain(mix.then(|| edits.filter(|op| matches!(op.kind, 2 | 4)).collect()))
        {
            let mut history = vec![change(original, 0)];
            history.extend((1..=300).map(|n| change(ops[(n - 1) % ops.len()], n)));
            let kept = growth(limit, |batch| reduce(guest, &history, batch))
                .with_context(|| format!("repeating kind {} on {}", ops[0].kind, original.kind))?;
            if list && matches!(ops[0].kind, 2..=5) {
                let shown = ops[0].kind != 3;
                let mut expected = vec![(0, shown, None)];
                expected.extend((301 - ops.len()..=300).map(|i| (i, shown, None)));
                ensure!(kept.keep == expected, "lost the last change of a kind");
                if guest.request.cleanup {
                    match ops[0].kind {
                        5 => ensure!(
                            kept.free.iter().copied().eq(1..300),
                            "expected losing renames"
                        ),
                        3 => ensure!(kept.free == [0], "expected only the hidden original"),
                        _ => ensure!(kept.free.is_empty(), "offered live changes"),
                    }
                }
            }
            let drawing = draw(guest, pane, &history, &kept)?.bytes;
            if mix && matches!(ops[0].kind, 2..=4) {
                history.push((3, Input::Empty));
                let mut batch: Vec<_> = kept.keep.iter().map(|v| v.0).collect();
                batch.push(301);
                let removed = reduce(guest, &history, batch.clone())?;
                ensure!(
                    removed.keep == [(0, false, None), (301, false, None)],
                    "late Remove after 300 changes must hide the item"
                );
                if guest.request.cleanup && ops[0].kind != 3 {
                    ensure!(
                        removed.free == batch[..batch.len() - 1],
                        "wrong late Remove offers"
                    );
                }
            }
            results.push((kept, drawing));
        }
    }
    Ok(results)
}

fn generated(pane: &Pane) -> Vec<Vec<Change>> {
    let mut histories = Vec::new();
    for original in pane.operations.iter().filter(|op| op.target.is_none()) {
        let changes: Vec<_> = pane
            .operations
            .iter()
            .filter(|op| op.target == Some(original.kind))
            .collect();
        for offset in 0..changes.len().max(1) {
            let mut history = vec![change(original, 0)];
            histories.push(history.clone());
            if !changes.is_empty() {
                for n in 0..CHANGES {
                    history.push(change(changes[(offset + n) % changes.len()], n + 1));
                    histories.push(history.clone());
                }
            }
        }
    }
    histories
}

pub(super) fn test(package: package::Package<'_>, pane: &Pane, file: &Path) -> Result<()> {
    let bytes = package.component;
    let examples: Vec<Example> = serde_json::from_slice(&read(Path::new("model.json"), 65536)?)?;
    ensure!(
        examples
            .iter()
            .any(|e| !e.history.is_empty() && !e.controls.is_empty()),
        "include a nonempty drawing in the model"
    );
    let mut histories = generated(pane);
    let mut seed = SEED;
    let mut kinds = BTreeSet::new();
    let (expected, initial, list, long) = worker(bytes, |running| {
        let guest = &mut Guest::new(running, &package.request)?;
        let list = list_example(guest.format, pane);
        if list {
            ensure!(
                guest.initial == Selection::Kind(0),
                "expected the list index"
            );
            paint(guest, pane, Selection::Kind(0), &[])?;
            list_controls(guest, pane)?;
            if package.request.cleanup {
                histories.extend(list_cleanup(guest, pane)?);
            }
        }
        for case in &examples {
            let all = &case.history;
            let kept = if all.is_empty() {
                Reduction::default()
            } else {
                reduce(guest, all, (0..all.len()).collect())?
            };
            let item = list && all.first().is_none_or(|c| c.0 == 1);
            let controls: Vec<_> = draw(guest, pane, all, &kept)?
                .actions
                .into_iter()
                .map(|a| a.control)
                .filter(|c| !item || c.2 != 5)
                .collect();
            ensure!(
                controls == case.controls,
                "model mismatch for {all:?}: expected {:?}, got {controls:?}",
                case.controls
            );
        }
        println!("seed {SEED}, {} generated histories", histories.len());
        let mut expected = Vec::new();
        for history in &histories {
            kinds.extend(history.iter().map(|(kind, _)| *kind));
            let cold = reduce(guest, history, (0..history.len()).collect())?;
            let drawing = draw(guest, pane, history, &cold)?.bytes;
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            for mask in [seed, !seed, 0, u32::MAX] {
                if let Some(why) = reunion(guest, history, mask, &cold)? {
                    eprintln!("first difference: {history:?} split {mask}: {why}");
                    failure(guest, &package, file, history, mask)?;
                }
                ensure!(
                    draw(guest, pane, history, &cold)?.bytes == drawing,
                    "drawing changed on reunion: {history:?}"
                );
            }
            expected.push((cold, drawing));
        }
        let long = repeated(guest, pane)?;
        Ok((expected, guest.initial, list, long))
    })?;
    worker(bytes, |running| {
        let guest = &mut Guest::new(running, &package.request)?;
        ensure!(
            guest.initial == initial,
            "restart changed the initial selection"
        );
        ensure!(
            long == repeated(guest, pane)?,
            "restart changed a long history"
        );
        if !long.is_empty() {
            println!("Retained growth checked through 300 changes per kind from two writers");
        }
        for (history, (kept, drawing)) in histories.iter().zip(expected) {
            let fresh = reduce(guest, history, (0..history.len()).collect())?;
            ensure!(
                fresh == kept && draw(guest, pane, history, &fresh)?.bytes == drawing,
                "restart changed {history:?}"
            );
        }
        Ok(())
    })?;
    ensure!(
        pane.operations.iter().all(|op| kinds.contains(&op.kind)),
        "missing operation coverage"
    );
    if package.request.rights.save && list {
        peers::test(&package, pane)?;
    }
    println!(
        "passed {} model cases, reduction, reunion and restart; kinds {kinds:?}",
        examples.len()
    );
    Ok(())
}
