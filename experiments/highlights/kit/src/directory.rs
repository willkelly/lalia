//! Exercise only signed directory requests. Never open a network or a store.
use super::*;
use lalia_release::package::Rights;
use std::time::{Duration, Instant};
use wire::DirectoryExtra as Extra;

fn grants(request: Option<bool>) -> impl Iterator<Item = Option<bool>> {
    [None, Some(false), Some(true)]
        .into_iter()
        .filter(move |grant| *grant <= request)
}

// Names can collide. Only the opaque reference can identify a row. Change
// all references at a restart and compare the selected positions in order.
fn page(guest: &mut Running, grants: [Option<bool>; 2], count: u8, salt: u8) -> Result<Vec<usize>> {
    let mut rows = Vec::new();
    let mixed = grants.iter().all(Option::is_some);
    for i in 0..count {
        let channel = grants[0].is_none() || (grants[1].is_some() && i % 2 == 1);
        let granted = grants[usize::from(channel)].context("source not granted")?;
        // On a mixed page a person and a channel can have identical bytes.
        let index = if mixed { i / 2 } else { i };
        let name = ["Zoë", "Jo", "Jo", "月"][usize::from(i % 4)];
        let archived = channel.then_some(i.is_multiple_of(5));
        let known = !i.is_multiple_of(3);
        let extra = if !granted {
            Extra::Withheld
        } else if channel {
            Extra::Unread(known.then_some(if i % 3 == 1 { 0 } else { u32::MAX }))
        } else {
            Extra::Presence(known.then_some(i % 3 == 1))
        };
        rows.push(([index ^ salt; 16], name, archived, extra));
    }
    let (bytes, offered) = wire::directory(wire::CHECK_VIEW, rows.into_iter())?;
    let answer = guest.draw(bytes, Instant::now() + Duration::from_millis(50))?;
    wire::destinations(offered, &answer)
        .context("expected one distinct offered destination per row")
}

fn exercise(bytes: &[u8], request: Option<Rights>, salt: u8) -> Result<Vec<Vec<usize>>> {
    worker(bytes, |guest| {
        let mut pages = vec![page(guest, [None, None], 0, salt)?];
        if let Some(sources) = request {
            for people in grants(sources.people.then_some(sources.presence)) {
                for channels in grants(sources.channels.then_some(sources.unread)) {
                    if people.is_none() && channels.is_none() {
                        continue;
                    }
                    for count in [1, 7, 64] {
                        pages.push(page(guest, [people, channels], count, salt).with_context(
                            || format!("{count} rows, people {people:?}, channels {channels:?}"),
                        )?);
                    }
                }
            }
        }
        Ok(pages)
    })
}

pub(super) fn check(bytes: &[u8], request: Option<Rights>) -> Result<()> {
    let expected = exercise(bytes, request, 173)?;
    if request.is_some() {
        ensure!(
            expected == exercise(bytes, request, 82)?,
            "directory changed with fresh references"
        );
        println!("{} directory pages agreed on restart", expected.len());
    }
    Ok(())
}
