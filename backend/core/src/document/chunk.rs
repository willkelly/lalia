//! Preflight Automerge 0.12's raw change format. Even `Change::try_from`
//! expands runs, allocates predecessor lists and narrows op IDs to u32.
//! Check those bounds without expanding anything first.

// All the integers in a note change fit in at most five LEB128 bytes.
fn leb(input: &mut &[u8], signed: bool) -> Option<i64> {
    let mut value = 0;
    for shift in (0..35).step_by(7) {
        let byte = *input.split_off_first()?;
        value |= i64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            if signed && byte & 0x40 != 0 {
                value -= 1 << (shift + 7);
            }
            return Some(value);
        }
    }
    None
}

fn count(input: &mut &[u8]) -> Option<usize> {
    usize::try_from(leb(input, false)?).ok()
}

fn actor<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let len = count(input)?;
    // As for Position, bound each ID copied into the expanded operations.
    if !(9..=127).contains(&len) {
        return None;
    }
    let id = input.split_off(..len)?;
    (!crate::blank(str::from_utf8(&id[8..]).ok()?)).then_some(id)
}

pub(super) fn check(bytes: &[u8], author: &str, max_ops: usize, max_deps: usize) -> Option<u64> {
    // Only raw changes (type 1), never DEFLATE, bundles or snapshots.
    let [0x85, 0x6f, 0x4a, 0x83, _, _, _, _, 1, rest @ ..] = bytes else {
        return None;
    };
    let mut input = rest;
    if count(&mut input)? != input.len() {
        return None;
    }
    let deps = count(&mut input)?;
    if !(1..=max_deps).contains(&deps) {
        return None;
    }
    input = input.get(deps * 32..)?;
    let (prefix, endpoint) = actor(&mut input)?.split_at_checked(8)?;
    if endpoint != author.as_bytes() {
        return None;
    }
    let branch = u64::from_be_bytes(prefix.try_into().ok()?);
    let seq = count(&mut input)?;
    let start = count(&mut input)?;
    // Each stale draft gets a fresh actor. Notes have no timestamp or message.
    if seq == 0 || seq >= start || (branch != 0 && seq != 1) || input.split_off(..2)? != [0, 0] {
        return None;
    }
    let others = count(&mut input)?;
    // Index zero is the author, followed by other actors in byte order.
    // The root is always present and sorts first.
    if !(1..=max_deps + 1).contains(&others) || input.split_off(..2)? != [1, 0] {
        return None;
    }
    for _ in 1..others {
        actor(&mut input)?;
    }

    // Specifications are (column id << 4 | encoding). This is the whole
    // set for plain text; omit empty columns, never accept deflated ones.
    let n = count(&mut input)?;
    if !(1..=11).contains(&n) {
        return None;
    }
    let mut columns = Vec::with_capacity(n);
    let mut last = 0;
    for _ in 0..n {
        let spec = count(&mut input)?;
        let len = count(&mut input)?;
        if spec <= last || len == 0 {
            return None;
        }
        columns.push((spec, len));
        last = spec;
    }
    for (spec, len) in columns {
        let mut data = input.split_off(..len)?;
        match spec {
            0x34 => {
                // Insert flags alternate false and true runs.
                let mut remaining = max_ops;
                while !data.is_empty() {
                    remaining = remaining.checked_sub(count(&mut data)?)?;
                }
            }
            0x57 if len <= 4 * max_ops => {} // raw UTF-8
            0x01 | 0x02 | 0x11 | 0x13 | 0x42 | 0x56 | 0x70 | 0x71 | 0x73 => {
                runs(data, spec, others, max_ops)?
            }
            _ => return None,
        }
    }
    input.is_empty().then_some(branch)
}

fn runs(mut data: &[u8], spec: usize, others: usize, mut remaining: usize) -> Option<()> {
    let mut counter = 0;
    while !data.is_empty() {
        // Positive = one repeated value, negative = literals, zero =
        // nulls (only the key actor can be absent, for the list head).
        let run = leb(&mut data, true)?;
        if run == 0 {
            if spec != 0x11 {
                return None;
            }
            remaining = remaining.checked_sub(count(&mut data)?)?;
            continue;
        }
        remaining = remaining.checked_sub(usize::try_from(run.abs()).ok()?)?;
        for _ in 0..(-run).max(1) {
            match spec {
                0x01 | 0x11 | 0x71 if count(&mut data)? <= others => {} // actor indices
                0x02 if count(&mut data)? == 1 => {}                    // text object counter
                0x13 | 0x73 => {
                    // Delta-encoded key / predecessor counters. A repeated
                    // delta is monotone, so checking the endpoint suffices.
                    counter += leb(&mut data, true)? * run.max(1);
                    u32::try_from(counter).ok()?;
                }
                0x42 if matches!(count(&mut data)?, 1 | 3) => {} // put or delete
                0x56 if matches!(count(&mut data)?, 0 | 0x16 | 0x26 | 0x36 | 0x46) => {} // null or one scalar
                0x70 if count(&mut data)? <= 1 => {} // predecessors per op
                _ => return None,
            }
        }
    }
    Some(())
}
