//! Compare the same newest-first literal search on the complete in-memory
//! projection and on freshly verified pages, outside the Flutter timings.
use super::*;
use std::time::Instant;

struct Scan {
    start: Instant,
    first: Option<u128>,
    literal: &'static str,
    candidates: usize,
    body_bytes: usize,
    hits: usize,
    ids: blake3::Hasher,
}

impl Scan {
    fn visit(&mut self, mirror: &Mirror) {
        for (id, text) in mirror.trial_bodies() {
            self.candidates += 1;
            self.body_bytes += text.len();
            if text.contains(self.literal) {
                self.first
                    .get_or_insert_with(|| self.start.elapsed().as_micros());
                self.hits += 1;
                self.ids.update(&id.to_be_bytes());
            }
        }
    }
}

pub(super) fn replay(dir: &Path, directory: &Directory, history: &History) -> Result<()> {
    require(history.log.failure().is_none())?;
    let general = Chat::review(dir, directory, history)?;
    let mut mirror = Mirror::default();
    for (_, payload) in general
        .discord_carriers(&directory.roster)
        .map_err(invalid)?
    {
        mirror.insert_packed(&directory.roster, &payload)?;
    }
    require(mirror.channels().eq([SOURCE]))?;
    measure(|scan| {
        scan.visit(&mirror);
        Ok(0)
    })
}

pub(super) fn lazy(reader: &mut Reader<'_>) -> Result<()> {
    measure(|scan| {
        let mut decoded = 0;
        let mut visit = |trial: &mut Trial<'_>, leaf: &Leaf| -> Result<()> {
            let mut mirror = Mirror::default();
            decoded += trial.page(leaf, &mut mirror)?;
            scan.visit(&mirror);
            Ok(())
        };
        visit(&mut reader.trial, &reader.tail)?;
        for i in (0..reader.groups.len()).rev() {
            for leaf in reader.group(i)?.iter().rev() {
                visit(&mut reader.trial, leaf)?;
            }
        }
        require(scan.candidates == reader.count)?;
        Ok(decoded)
    })
}

fn measure(mut run: impl FnMut(&mut Scan) -> Result<usize>) -> Result<()> {
    for literal in ["the", "!"] {
        let mut scan = Scan {
            literal,
            first: None,
            candidates: 0,
            body_bytes: 0,
            hits: 0,
            ids: blake3::Hasher::new(),
            start: Instant::now(),
        };
        let decoded = run(&mut scan)?;
        let elapsed = scan.start.elapsed();
        require((scan.hits == 0) == (literal == "!"))?;
        println!(
            "{}",
            json!({
                "first_us": scan.first, "total_us": elapsed.as_micros(),
                "body_bytes": scan.body_bytes, "decoded_bytes": decoded,
                "hits": scan.hits, "candidates": scan.candidates,
                "digest": scan.ids.finalize().to_hex().as_str(),
            })
        );
        let mut ack = String::new();
        io::stdin().read_line(&mut ack)?;
        require(ack == "sampled\n")?;
    }
    Ok(())
}
