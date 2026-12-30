//! Test the signed component, never a native build of the author's code.
use super::*;
use minicbor::{Decoder, Encoder};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

pub(super) mod peers;

const SEED: u32 = 173;

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
#[serde(untagged)]
enum Input {
    Text(String),
    Check(bool),
    Empty,
}

type Change = (u32, Input);
type Kept = Vec<(usize, bool)>;
// Role, accessible label, operation kind, target index, checked state.
type Control = (u32, String, u32, Option<usize>, Option<bool>);

struct Drawing {
    bytes: Vec<u8>,
    controls: Vec<Control>,
    keys: Vec<u32>,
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

fn value(e: &mut Encoder<Vec<u8>>, input: &Input) {
    match input {
        Input::Text(text) => e.str(text),
        Input::Check(checked) => e.bool(*checked),
        Input::Empty => e.null(),
    }
    .unwrap();
}

fn len(d: &mut Decoder<'_>, max: usize) -> Result<usize> {
    let n = usize::try_from(d.array()?.context("indefinite reply")?)?;
    ensure!(n <= max, "array of {n} exceeds limit {max}");
    Ok(n)
}

// Work in original signed positions throughout. Only this call sees
// indices local to one reduction. Index 0 is always the original.
fn model_author(i: usize) -> (u32, bool) {
    if i.is_multiple_of(2) {
        (7, true)
    } else {
        (3, false)
    }
}

fn reduce(guest: &mut Running, history: &[Change], batch: Vec<usize>) -> Result<Kept> {
    reduce_as(guest, history, batch, model_author)
}

fn reduce_as(
    guest: &mut Running,
    history: &[Change],
    mut batch: Vec<usize>,
    author: impl Fn(usize) -> (u32, bool),
) -> Result<Kept> {
    batch.sort_unstable();
    batch.dedup();
    ensure!(
        batch.first() == Some(&0) && batch.len() <= 255,
        "invalid group"
    );
    let mut e = Encoder::new(Vec::new());
    e.array(2)?.str("home")?.array(batch.len().try_into()?)?;
    for &i in &batch {
        e.array(4)?.u32(history[i].0)?;
        value(&mut e, &history[i].1);
        let (number, mine) = author(i);
        e.u32(number)?.bool(mine)?;
    }
    let bytes = guest.reduce(e.into_writer(), deadline())?;
    ensure!(bytes.len() <= 64 << 10, "oversized reduction");
    let mut d = Decoder::new(&bytes);
    let mut kept = Kept::new();
    for _ in 0..len(&mut d, batch.len())? {
        ensure!(len(&mut d, 2)? == 2, "expected [index, draw]");
        let i = usize::from(d.u8()?);
        let draw = d.bool()?;
        let position = *batch.get(i).context("index outside reduction")?;
        ensure!(
            kept.last().map_or(i == 0, |&(last, _)| last < position),
            "missing original or out of order"
        );
        ensure!(
            i == 0 || !draw || kept[0].1,
            "change drawn without its original"
        );
        kept.push((position, draw));
    }
    ensure!(d.position() == bytes.len(), "trailing reduction bytes");
    Ok(kept)
}

fn draw(
    guest: &mut Running,
    pane: &Pane,
    history: &[Change],
    kept: &[(usize, bool)],
) -> Result<Drawing> {
    let visible = kept
        .iter()
        .filter_map(|&(i, show)| show.then_some((i, 0)))
        .collect::<Vec<_>>();
    paint(guest, pane, history, &visible, model_author)
}

// Both positions refer to the full log. Hidden entries leave holes.
fn paint(
    guest: &mut Running,
    pane: &Pane,
    history: &[Change],
    visible: &[(usize, usize)],
    author: impl Fn(usize) -> (u32, bool),
) -> Result<Drawing> {
    let mut e = Encoder::new(Vec::new());
    e.array(7)?
        .str("home")?
        .u32(320)?
        .u32(600)?
        .u32(1000)?
        .bool(false)?
        .encode([0_u8, 1, 2, 3])?;
    e.array(visible.len().try_into()?)?;
    for &(i, original) in visible {
        let (kind, input) = &history[i];
        let target = if i == original { 0 } else { original + 1 };
        e.array(7)?
            .u32((i + 1).try_into()?)?
            .u32(*kind)?
            .u32(target.try_into()?)?;
        value(&mut e, input);
        let (number, mine) = author(i);
        e.u32(number)?.bool(mine)?.array(0)?;
    }
    let bytes = guest.draw(e.into_writer(), deadline())?;
    ensure!(bytes.len() <= 64 << 10, "oversized drawing");
    let mut d = Decoder::new(&bytes);
    let mut keys = BTreeSet::new();
    let mut enabled_keys = Vec::new();
    let mut controls = Vec::new();
    let mut total = 0;
    for _ in 0..len(&mut d, 64)? {
        let n = len(&mut d, 8)?;
        total += n;
        ensure!(n > 0 && total <= 256, "invalid row or too many leaves");
        for _ in 0..n {
            let arity = len(&mut d, 7)?;
            let role = d.u32()?;
            let value = match (role, arity) {
                (0, 2) => {
                    ensure!(d.str()?.len() <= 1024, "text too long");
                    continue;
                }
                (1, 6) => Value::Empty,
                (2, 7) => Value::Check,
                (3, 6) => Value::Text,
                _ => bail!("unknown control {role} or wrong arity {arity}"),
            };
            let key = d.u32()?;
            ensure!(key != 0 && keys.insert(key), "zero or repeated key {key}");
            let label = d.str()?;
            ensure!(
                (1..=1024).contains(&label.len()),
                "empty or long control label"
            );
            let enabled = d.bool()?;
            let kind = d.u32()?;
            let target = d.u32()?.checked_sub(1).map(usize::try_from).transpose()?;
            let checked = (role == 2).then(|| d.bool()).transpose()?;
            if let Some(i) = target {
                ensure!(visible.contains(&(i, i)), "target is not a drawn original");
            }
            if enabled {
                let to = target.map(|i| history[i].0);
                ensure!(
                    pane.operations
                        .iter()
                        .any(|op| (op.kind, op.value, op.target) == (kind, value, to)),
                    "undeclared action for {label:?}: {kind} {value:?} on {to:?}"
                );
                controls.push((role, label.to_owned(), kind, target, checked));
                enabled_keys.push(key);
            }
        }
    }
    ensure!(d.position() == bytes.len(), "trailing drawing bytes");
    Ok(Drawing {
        bytes,
        controls,
        keys: enabled_keys,
    })
}

impl Drawing {
    fn action(&self, kind: u32, target: Option<usize>) -> Result<(u32, &Control)> {
        let mut actions = self
            .keys
            .iter()
            .copied()
            .zip(&self.controls)
            .filter(|(_, c)| (c.2, c.3) == (kind, target));
        let action = actions
            .next()
            .with_context(|| format!("missing kind {kind} on {target:?}"))?;
        ensure!(
            actions.next().is_none(),
            "ambiguous kind {kind} on {target:?}"
        );
        Ok(action)
    }
}

fn list_controls(guest: &mut Running, pane: &Pane) -> Result<()> {
    let history = [
        (1, Input::Text("milk".into())),
        (1, Input::Text("bread".into())),
        (4, Input::Text("rye".into())),
    ];
    let alone = paint(guest, pane, &history, &[(1, 1)], model_author)?;
    let together = paint(guest, pane, &history, &[(0, 0), (1, 1)], model_author)?;
    let renamed = paint(
        guest,
        pane,
        &history,
        &[(0, 0), (1, 1), (2, 1)],
        model_author,
    )?;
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
    let (key, before) = together.action(3, Some(1))?;
    let (next, after) = renamed.action(3, Some(1))?;
    ensure!(
        key == next && before.1.contains("bread") && after.1.contains("rye") && before.1 != after.1,
        "the Remove button must keep its key and name the current item"
    );
    Ok(())
}

pub(super) fn empty(guest: &mut Running, pane: &Pane) -> Result<()> {
    draw(guest, pane, &[], &[])?;
    Ok(())
}

// The two writers share the original. Bit i assigns change i to the
// first writer. Each receives the other's full history, including repeats.
fn reunion(guest: &mut Running, history: &[Change], mask: u32) -> Result<Kept> {
    let (a, b): (Vec<_>, Vec<_>) = (1..history.len()).partition(|&i| mask & (1 << i) != 0);
    let first = reduce(guest, history, std::iter::once(0).chain(a).collect())?;
    let retained = first.into_iter().map(|(i, _)| i);
    reduce(
        guest,
        history,
        retained
            .chain([0])
            .chain(b.iter().copied().rev())
            .chain(b.iter().copied())
            .collect(),
    )
}

fn difference(guest: &mut Running, history: &[Change], mask: u32) -> Result<Option<String>> {
    let cold = reduce(guest, history, (0..history.len()).collect())?;
    let merged = reunion(guest, history, mask)?;
    Ok((cold != merged).then(|| format!("cold {cold:?}, merged {merged:?}")))
}

// The reduction request contains the instance and the group, independent
// of screen size. Indices in the split refer to the minimized signed order.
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
    worker(package.component, |guest| {
        if let Some(why) = difference(guest, &case.history, case.split)? {
            bail!("reduction law failed: {why}");
        }
        Ok(())
    })
}

fn failure(
    guest: &mut Running,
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

fn generated(pane: &Pane) -> Vec<Vec<Change>> {
    let mut histories = Vec::new();
    for original in pane.operations.iter().filter(|op| op.target.is_none()) {
        let changes: Vec<_> = pane
            .operations
            .iter()
            .filter(|op| op.target == Some(original.kind))
            .collect();
        let change = |op: &Operation, n: usize| {
            (
                op.kind,
                match op.value {
                    Value::Empty => Input::Empty,
                    Value::Check => Input::Check(n % 2 == 1),
                    Value::Text => Input::Text(format!("café {n}")),
                },
            )
        };
        for offset in 0..changes.len().max(1) {
            let mut history = vec![change(original, 0)];
            histories.push(history.clone());
            if !changes.is_empty() {
                for n in 0..8 {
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
    let histories = generated(pane);
    let mut seed = SEED;
    println!("seed {SEED}, {} generated histories", histories.len());
    let mut kinds = BTreeSet::new();
    let expected = worker(bytes, |guest| {
        if pane.request()?.cleanup {
            list_controls(guest, pane)?;
        }
        for case in &examples {
            let all = &case.history;
            let kept = if all.is_empty() {
                vec![]
            } else {
                reduce(guest, all, (0..all.len()).collect())?
            };
            let controls = draw(guest, pane, all, &kept)?.controls;
            ensure!(
                controls == case.controls,
                "model mismatch for {all:?}: expected {:?}, got {controls:?}",
                case.controls
            );
        }
        let mut expected = Vec::new();
        for history in &histories {
            kinds.extend(history.iter().map(|(kind, _)| *kind));
            let cold = reduce(guest, history, (0..history.len()).collect())?;
            let other = reduce_as(guest, history, (0..history.len()).collect(), |i| {
                let (number, mine) = model_author(i);
                (20 - number, !mine)
            })?;
            ensure!(
                cold == other,
                "changing viewer changed the reduction: {history:?}"
            );
            let drawing = draw(guest, pane, history, &cold)?.bytes;
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            for mask in [seed, !seed, 0, u32::MAX] {
                let merged = reunion(guest, history, mask)?;
                if merged != cold {
                    eprintln!("first difference: {history:?} split {mask}: {cold:?} vs {merged:?}");
                    failure(guest, &package, file, history, mask)?;
                }
                ensure!(
                    draw(guest, pane, history, &merged)?.bytes == drawing,
                    "drawing changed on reunion: {history:?}"
                );
            }
            expected.push((cold, drawing));
        }
        Ok(expected)
    })?;
    worker(bytes, |guest| {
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
        kinds.len() == pane.operations.len(),
        "missing operation coverage"
    );
    if package.request.rights.save {
        peers::test(&package, pane)?;
    }
    println!(
        "passed {} model cases, reduction, reunion and restart; kinds {kinds:?}",
        examples.len()
    );
    Ok(())
}
