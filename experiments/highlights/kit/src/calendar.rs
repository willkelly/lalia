//! Exercise the signed guest with equal names, different instants for
//! one wall time, spanning dates and a full page of unfamiliar handles.
use super::*;
use dated::{Field, Request, Row};
use lalia_node::sync::app_reader::dated::{FORMAT, Interval, draft};
use std::time::{Duration, Instant};

fn event(all_day: bool, start: i64, end: i64, fields: &[&str]) -> Result<Vec<u8>> {
    draft(
        Interval {
            all_day,
            start,
            end,
        },
        fields,
        None,
    )
    .context("encoding a calendar event")
}

fn reductions(guest: &mut Running, fields: &[&str], salt: u8) -> Result<()> {
    // January 1970. The original ends just as January begins. An edit moves
    // it into January, another takes it out, and Remove survives a late edit.
    const DAY: i64 = 86_400_000;
    let december = event(false, -DAY, 0, fields)?;
    let january = event(false, 0, DAY, fields)?;
    let february = event(false, 31 * DAY, 32 * DAY, fields)?;
    let mut ask = |batch: Vec<usize>| {
        let mut e = wire::group(FORMAT, batch.len());
        for &i in &batch {
            let (kind, data): (_, &[u8]) = match i {
                0 => (0, &december),
                301 => (2, &[]),
                _ if i % 2 == 1 => (1, &january),
                _ => (1, &february),
            };
            let author = u8::try_from(i % 2)?;
            wire::change(
                &mut e,
                kind,
                data,
                (u32::from(salt ^ author) + 1, author == salt % 2),
            );
        }
        let bytes = guest.reduce(wire::finish(e)?, Instant::now() + Duration::from_millis(50))?;
        exercise::positions(&bytes, &batch, false)
    };
    let kept = exercise::growth(2, &mut ask)?;
    ensure!(
        kept.keep
            == [
                (0, true, None),
                (300, true, Some(wire::Key::Interval(31 * DAY, 32 * DAY)))
            ],
        "lost last edit"
    );
    ensure!(
        ask(vec![0, 300, 301, 302])?.keep == [(0, false, None), (301, false, None)],
        "an edit revived a removed event"
    );
    let history: [(u32, &[u8]); 6] = [
        (0, &december),
        (1, &january),
        (1, b"\x84\xf4\x01\x00\x80"), // invalid interval
        (1, &february),
        (2, &[]),
        (1, &january),
    ];
    for n in 1..=history.len() {
        let mut e = wire::group(FORMAT, n);
        for (i, &(kind, data)) in history[..n].iter().enumerate() {
            let author = u8::try_from(i % 2)?;
            wire::change(
                &mut e,
                kind,
                data,
                (u32::from(salt ^ author) + 1, author == salt % 2),
            );
        }
        let answer = guest.reduce(wire::finish(e)?, Instant::now() + Duration::from_millis(50))?;
        let wire::Reduction { keep, free } = wire::reduction(&answer, n)?;
        ensure!(free.is_empty(), "calendar offered automatic cleanup");
        let expected = match n {
            1 => (0, -DAY, 0),
            2 | 3 => (1, 0, DAY),
            4 => (3, 31 * DAY, 32 * DAY),
            _ => {
                ensure!(
                    keep.iter().all(|&(_, show, _)| !show) && keep.iter().any(|&(i, _, _)| i == 4),
                    "Remove must remain terminal"
                );
                continue;
            }
        };
        let Some((&(winner, true, Some(wire::Key::Interval(from, to))), prefix)) =
            keep.split_last()
        else {
            bail!("missing calendar interval after {n} inputs")
        };
        ensure!(
            (winner, from, to) == expected && (winner == 0 || prefix == [(0, true, None)]),
            "expected the last valid event after {n} inputs"
        );
        ensure!(
            (from < 31 * DAY && 0 < to) == matches!(n, 2 | 3),
            "wrong January overlap after {n} inputs"
        );
    }
    Ok(())
}

fn exercise(bytes: &[u8], test: bool, salt: u8) -> Result<(Vec<Field>, Vec<Vec<usize>>)> {
    worker(bytes, |guest| {
        let mut send = |bytes| guest.draw(bytes, Instant::now() + Duration::from_millis(50));
        let rules = Request::empty()?.ask(&mut send, None)?.0;
        let mut orders = Vec::new();
        if test {
            let mut fields = vec![""; rules.len()];
            fields[0] = "Lunch";
            let spanning = event(true, 20_757, 20_790, &fields)?;
            let later = event(false, 1_793_512_800_000, 1_793_516_400_000, &fields)?;
            let earlier = event(false, 1_793_509_200_000, 1_793_512_800_000, &fields)?;
            let one_am = (2026, 11, 1, 1, 0);
            let events = [
                (&spanning, (2026, 10, 31, 0, 0), (2026, 12, 3, 0, 0)),
                (&later, one_am, (2026, 11, 1, 2, 0)),
                (&earlier, one_am, one_am),
            ];
            for n in [1, 7, 255] {
                let mut rows = Vec::new();
                for (i, &(data, local_start, local_end)) in (0..n).zip(events.iter().cycle()) {
                    rows.push(Row {
                        author: (u32::from(i) + 1, i == 0),
                        id: u32::from(i ^ salt) + 1,
                        data,
                        links: Vec::new(),
                        local_start,
                        local_end,
                    });
                }
                let (_, order) = Request::new((360, 640, 1000, true), (2026, 11), &rows)?
                    .ask(&mut send, Some(&rules))?;
                orders.push(order);
            }
            reductions(guest, &fields, salt)?;
        }
        Ok((rules, orders))
    })
}

pub(super) fn check(bytes: &[u8], test: bool) -> Result<Vec<Field>> {
    let original = exercise(bytes, test, 173)?;
    if test {
        ensure!(
            original == exercise(bytes, true, 82)?,
            "dated drawing changed with fresh references"
        );
        println!("Dated fields and order agreed on restart for 0, 1, 7 and 255 events");
        println!("Calendar edits won before overlap; Remove stayed terminal without cleanup");
        println!("Calendar retained at most two inputs through 300 edits from two writers");
    }
    Ok(original.0)
}
