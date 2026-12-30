//! Binary access decisions shared by Windows and the portable test doubles.
use std::io;

pub(super) const FULL: u32 = 0x1f01ff;
pub(super) const READ_EXECUTE: u32 = 0x1200a9;
const INHERITED: u8 = 0x10;
const CRITICAL: u8 = 0x20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub flags: u8,
    pub mask: u32,
    pub sid: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Descriptor {
    pub owner: Vec<u8>,
    pub protected: bool,
    pub entries: Vec<Entry>,
}

pub(super) enum Object {
    Process,
    Thread,
}

impl Object {
    pub fn descriptor(&self, user: &[u8]) -> Descriptor {
        // SYNCHRONIZE, READ_CONTROL, query and terminate or resume.
        let mask = match self {
            Self::Process => 0x121401,
            Self::Thread => 0x120842,
        };
        let grant = |sid: &[u8], mask| Entry {
            flags: 0,
            mask,
            sid: sid.to_vec(),
        };
        Descriptor {
            owner: user.to_vec(),
            protected: true,
            entries: vec![
                grant(user, mask),
                grant(&[1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0], 0x1fffff), // Local System
                grant(&[1, 1, 0, 0, 0, 0, 0, 3, 4, 0, 0, 0], 0x20000),   // OWNER RIGHTS
            ],
        }
    }
}

pub(super) fn require(ok: bool) -> io::Result<()> {
    ok.then_some(())
        .ok_or(io::ErrorKind::PermissionDenied.into())
}

impl Descriptor {
    pub fn verify(&self, actual: &Self) -> io::Result<()> {
        require(self == actual)
    }

    // The OS adapter accepts only validated standard allow entries.
    // Return the unique package entry in AC or one of its children.
    pub fn package(&self, package: &[u8], inherited: bool) -> io::Result<usize> {
        let mut index = None;
        for (i, entry) in self.entries.iter().enumerate() {
            if entry.sid == package {
                require(index.replace(i).is_none())?;
                // Windows marks the package ACE critical both at creation
                // and after restriction. Only the children inherit it.
                let flags = CRITICAL | 3 | if inherited { INHERITED } else { 0 };
                require(entry.flags == flags)?;
                require(matches!(entry.mask, FULL | READ_EXECUTE))?;
            } else if entry.sid.get(2..8) == Some(&[0, 0, 0, 0, 0, 15]) {
                // No other application or capability may have write access.
                require(entry.mask & !READ_EXECUTE == 0)?;
            }
        }
        index.ok_or(io::ErrorKind::PermissionDenied.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_and_thread_require_the_exact_creation_descriptor() {
        for object in [Object::Process, Object::Thread] {
            let expected = object.descriptor(b"user");
            let mut actual = expected.clone();
            expected.verify(&actual).unwrap();
            assert_eq!(actual.entries.len(), 3);
            assert!(actual.entries.iter().all(|entry| entry.flags == 0));
            assert_eq!(
                actual.entries[0].mask & 0xc0000,
                0,
                "owner can change rights"
            );
            assert_eq!(actual.entries[2].mask, 0x20000);
            for i in 0..3 {
                let mut bad = expected.clone();
                bad.entries.remove(i);
                assert!(expected.verify(&bad).is_err(), "missing entry");
                for change in 0..3 {
                    let mut bad = expected.clone();
                    let entry = &mut bad.entries[i];
                    match change {
                        0 => entry.mask ^= 0x40000,
                        1 => entry.flags |= INHERITED,
                        _ => entry.sid[0] ^= 1,
                    }
                    assert!(expected.verify(&bad).is_err(), "altered entry");
                }
            }
            actual.entries.swap(0, 1);
            assert!(expected.verify(&actual).is_err());
            actual = expected.clone();
            actual.owner.clear();
            assert!(expected.verify(&actual).is_err());
            actual = expected.clone();
            actual.protected = false;
            assert!(expected.verify(&actual).is_err());
            actual = expected.clone();
            actual.entries.push(expected.entries[0].clone());
            assert!(expected.verify(&actual).is_err());
        }
    }

    // Windows 11, diagnostic run after installation 80. The 24 observed
    // DACLs reduce to these seven distinct allow ACEs. Private user and
    // package subauthorities were replaced with 11 and 22 respectively.
    fn ace(hex: &str) -> Entry {
        let b: Vec<_> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        assert_eq!(b[0], 0);
        assert_eq!(usize::from(u16::from_le_bytes([b[2], b[3]])), b.len());
        assert_eq!(16 + 4 * usize::from(b[9]), b.len());
        Entry {
            flags: b[1],
            mask: u32::from_le_bytes(b[4..8].try_into().unwrap()),
            sid: b[8..].to_vec(),
        }
    }

    #[test]
    fn only_the_single_propagating_package_grant_may_change() {
        let system = ace("00131400ff011f00010100000000000512000000");
        let admins = ace("00131800ff011f0001020000000000052000000020020000");
        let user = ace("00132400ff011f0001050000000000051500000011111111111111111111111111111111");
        let root = Descriptor {
            owner: user.sid.clone(),
            protected: false,
            entries: vec![system, admins, user],
        };
        // Both retained registrations matched the fresh one. All four
        // children were identical at each checkpoint.
        for (ac, child, mask) in [
            (
                "00233000ff011f00010800000000000f0200000022222222222222222222222222222222222222222222222222222222",
                "00333000ff011f00010800000000000f0200000022222222222222222222222222222222222222222222222222222222",
                FULL,
            ),
            (
                "00233000a9001200010800000000000f0200000022222222222222222222222222222222222222222222222222222222",
                "00333000a9001200010800000000000f0200000022222222222222222222222222222222222222222222222222222222",
                READ_EXECUTE,
            ),
        ] {
            let sid = ace(ac).sid;
            assert!(root.package(&sid, false).is_err());
            for (hex, inherited) in [(ac, false), (child, true)] {
                let mut d = root.clone();
                d.entries.insert(0, ace(hex));
                let i = d.package(&sid, inherited).expect("Windows package grant");
                assert_eq!(i, 0);
                assert_eq!(d.entries[i].mask, mask);
                assert!(d.package(&sid, !inherited).is_err());
                for bit in 0..8 {
                    let mut altered = d.clone();
                    altered.entries[i].flags ^= 1 << bit;
                    assert!(altered.package(&sid, inherited).is_err(), "changed flag");
                }
                let mut altered = d.clone();
                altered.entries[i].mask ^= 2;
                assert!(altered.package(&sid, inherited).is_err(), "changed mask");
                d.entries.push(d.entries[i].clone());
                assert!(d.package(&sid, inherited).is_err(), "duplicate grant");
                d.entries[4].sid[12] ^= 1;
                d.entries[4].mask = READ_EXECUTE;
                assert_eq!(d.package(&sid, inherited).unwrap(), i);
                d.entries[4].mask |= 2;
                assert!(d.package(&sid, inherited).is_err(), "foreign write");
            }
        }
    }
}
