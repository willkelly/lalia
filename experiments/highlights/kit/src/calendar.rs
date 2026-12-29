//! Exercise the signed guest with equal names, different instants for
//! one wall time, spanning dates and a full page of unfamiliar handles.
use super::*;
use dated::{Field, Request, Row};
use std::time::{Duration, Instant};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    pub name: String,
    interface: String,
    pane: String,
    format: u32,
    #[serde(default)]
    pub save: bool,
}

impl Manifest {
    pub(super) fn check(&self) -> Result<()> {
        ensure!(package::valid_name(&self.name), "invalid package name");
        ensure!(
            self.interface == "lalia:panes/dated" && self.pane == "home" && self.format == 2,
            "expected a dated format 2 pane called home"
        );
        Ok(())
    }
}

fn exercise(bytes: &[u8], test: bool, salt: u8) -> Result<(Vec<Field>, Vec<Vec<usize>>)> {
    let image = Installed::prepare().map_err(|e| anyhow::anyhow!("{}", e.message()))?;
    let mut guest = image.drawing(bytes).map_err(anyhow::Error::msg)?;
    let result = (|| -> Result<_> {
        let mut send = |bytes| guest.draw(bytes, Instant::now() + Duration::from_millis(50));
        let rules = Request::empty()?.ask(&mut send, None)?.0;
        let mut orders = Vec::new();
        if test {
            let mut fields = vec![""; rules.len()];
            fields[0] = "Lunch";
            for n in [1, 7, 255] {
                let mut rows = Vec::new();
                for i in 0..n {
                    let (all_day, start, end, local_start, local_end) = match i % 3 {
                        0 => (
                            true,
                            20_757,
                            20_790,
                            (2026, 10, 31, 0, 0),
                            (2026, 12, 3, 0, 0),
                        ),
                        1 => (
                            false,
                            1_793_512_800_000,
                            1_793_516_400_000,
                            (2026, 11, 1, 1, 0),
                            (2026, 11, 1, 2, 0),
                        ),
                        _ => (
                            false,
                            1_793_509_200_000,
                            1_793_512_800_000,
                            (2026, 11, 1, 1, 0),
                            (2026, 11, 1, 1, 0),
                        ),
                    };
                    rows.push(Row {
                        reference: [i ^ salt; 16],
                        all_day,
                        start,
                        end,
                        local_start,
                        local_end,
                        fields: &fields,
                    });
                }
                let (_, order) = Request::new((360, 640, 1000, true), (2026, 11), &rows)?
                    .ask(&mut send, Some(&rules))?;
                orders.push(order);
            }
        }
        Ok((rules, orders))
    })();
    guest.shutdown().context("stopping dated worker")?;
    result
}

pub(super) fn check(bytes: &[u8], test: bool) -> Result<Vec<Field>> {
    let original = exercise(bytes, test, 173)?;
    if test {
        ensure!(
            original == exercise(bytes, true, 82)?,
            "dated drawing changed with fresh references"
        );
        println!("Dated fields and order agreed on restart for 0, 1, 7 and 255 events");
    }
    Ok(original.0)
}
