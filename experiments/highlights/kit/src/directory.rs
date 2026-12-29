//! Exercise only signed directory requests. Never open a network or a store.
use super::*;
use lalia_release::package::Sources;
use minicbor::{Decoder, Encoder};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    pub name: String,
    interface: String,
    pane: String,
    sources: Request,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    people: Option<People>,
    channels: Option<Channels>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct People {
    #[serde(default)]
    presence: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Channels {
    #[serde(default)]
    unread: bool,
}

impl Manifest {
    pub(super) fn request(&self) -> Result<Sources> {
        ensure!(package::valid_name(&self.name), "invalid package name");
        ensure!(
            self.interface == "lalia:panes/directory" && self.pane == "home",
            "expected a directory pane called home"
        );
        Ok(match (&self.sources.people, &self.sources.channels) {
            (Some(p), Some(c)) => Sources::Both {
                presence: p.presence,
                unread: c.unread,
            },
            (Some(p), None) => Sources::People {
                presence: p.presence,
            },
            (None, Some(c)) => Sources::Channels { unread: c.unread },
            (None, None) => bail!("request people, channels or both"),
        })
    }
}

fn grants(request: Option<bool>) -> impl Iterator<Item = Option<bool>> {
    [None, Some(false), Some(true)]
        .into_iter()
        .filter(move |grant| *grant <= request)
}

// Names can collide. Only the opaque reference can identify a row. Change
// all references at a restart and compare the selected positions in order.
fn page(guest: &mut Running, grants: [Option<bool>; 2], count: u8, salt: u8) -> Result<Vec<usize>> {
    let mut e = Encoder::new(Vec::new());
    e.array(6)?
        .str("home")?
        .u32(320)?
        .u32(240)?
        .u32(1000)?
        .bool(false)?
        .array(count.into())?;
    let mut rows = Vec::new();
    for i in 0..count {
        let channel = grants[0].is_none() || (grants[1].is_some() && i % 2 == 1);
        let source = u8::from(channel);
        let extra = grants[usize::from(source)].context("source not granted")?;
        let reference = [i ^ salt; 16];
        rows.push((source, reference));
        e.array(3 + u64::from(channel) + u64::from(extra))?
            .u8(source)?
            .bytes(&reference)?;
        e.str(["Zoë", "Jo", "Jo", "月"][usize::from(i % 4)])?;
        if channel {
            e.bool(i.is_multiple_of(5))?;
        }
        if extra {
            if i.is_multiple_of(3) {
                e.null()?;
            } else if channel {
                e.u32(if i % 3 == 1 { 0 } else { u32::MAX })?;
            } else {
                e.bool(i % 3 == 1)?;
            }
        }
    }
    let answer = guest.draw(e.into_writer(), Instant::now() + Duration::from_millis(50))?;
    ensure!(answer.len() <= 65536, "reply too large");
    let mut d = Decoder::new(&answer);
    let n = d.array()?.context("expected definite array")?;
    ensure!(n <= u64::from(count), "too many rows");
    let mut order = Vec::new();
    let mut seen = BTreeSet::new();
    for _ in 0..n {
        ensure!(d.array()? == Some(2), "expected source and reference");
        let source = d.u8()?;
        let reference = d.bytes()?;
        let index = rows
            .iter()
            .position(|(s, r)| *s == source && r == reference)
            .context("unknown reference or wrong source")?;
        ensure!(seen.insert(index), "repeated reference");
        order.push(index);
    }
    ensure!(d.position() == answer.len(), "trailing directory data");
    Ok(order)
}

fn exercise(bytes: &[u8], request: Option<Sources>, salt: u8) -> Result<Vec<Vec<usize>>> {
    let image = Installed::prepare().map_err(|e| anyhow::anyhow!("{}", e.message()))?;
    let mut guest = image.drawing(bytes).map_err(anyhow::Error::msg)?;
    let result = (|| -> Result<_> {
        let mut pages = vec![page(&mut guest, [None, None], 0, salt)?];
        if let Some(sources) = request {
            for people in grants(sources.people()) {
                for channels in grants(sources.channels()) {
                    if people.is_none() && channels.is_none() {
                        continue;
                    }
                    for count in [1, 7, 64] {
                        pages.push(
                            page(&mut guest, [people, channels], count, salt).with_context(
                                || {
                                    format!(
                                        "{count} rows, people {people:?}, channels {channels:?}"
                                    )
                                },
                            )?,
                        );
                    }
                }
            }
        }
        Ok(pages)
    })();
    guest.shutdown().context("stopping worker")?;
    result
}

pub(super) fn check(bytes: &[u8], request: Option<Sources>) -> Result<()> {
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
