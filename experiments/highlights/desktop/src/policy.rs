//! Binary access decisions shared by Windows and the portable test doubles.
use std::io;

pub(super) const FULL: u32 = 0x1f01ff;
pub(super) const READ_EXECUTE: u32 = 0x1200a9;
const INHERITED: u8 = 0x10;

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
                let flags = if inherited { INHERITED | 3 } else { 3 };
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

    #[test]
    fn only_the_single_propagating_package_grant_may_change() {
        let sid = [1, 2, 0, 0, 0, 0, 0, 15, 2, 0, 0, 0, 1, 0, 0, 0];
        let mut descriptor = Object::Process.descriptor(b"user");
        descriptor.entries.push(Entry {
            flags: 3,
            mask: FULL,
            sid: sid.to_vec(),
        });
        assert_eq!(descriptor.package(&sid, false).unwrap(), 3);
        assert!(descriptor.package(&sid, true).is_err());
        descriptor.entries[3].flags |= INHERITED;
        descriptor.entries[3].mask = READ_EXECUTE;
        assert_eq!(descriptor.package(&sid, true).unwrap(), 3);
        descriptor.entries.push(descriptor.entries[3].clone());
        assert!(descriptor.package(&sid, true).is_err());
        descriptor.entries[4].sid[12] = 2;
        assert!(descriptor.package(&sid, true).is_ok());
        descriptor.entries[4].mask |= 2;
        assert!(descriptor.package(&sid, true).is_err());
        descriptor.entries.pop();
        descriptor.entries[3].mask |= 2;
        assert!(descriptor.package(&sid, true).is_err());
    }
}
