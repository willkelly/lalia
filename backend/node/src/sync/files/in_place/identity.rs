//! Evidence that a file with the same size and modification time was
//! replaced or edited. Only the handle that supplies the bytes can say.
use std::fs::{File, Metadata};

#[derive(Clone, Copy, Default)]
pub(super) struct Identity {
    file: Option<(u64, u128)>,
    changed: Option<(i64, i64)>,
}

impl Identity {
    /// An unavailable field tells nothing either way.
    pub(super) fn differs(self, other: Self) -> bool {
        self.file.zip(other.file).is_some_and(|(a, b)| a != b)
            || self.changed.zip(other.changed).is_some_and(|(a, b)| a != b)
    }

    #[cfg(unix)]
    pub(super) fn of(_: &File, meta: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            file: Some((meta.dev(), u128::from(meta.ino()))),
            changed: Some((meta.ctime(), meta.ctime_nsec())),
        }
    }

    #[cfg(windows)]
    pub(super) fn of(file: &File, _: &Metadata) -> Self {
        use std::ffi::c_void;
        use std::os::windows::io::{AsRawHandle, RawHandle};

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetFileInformationByHandleEx(
                file: RawHandle,
                class: i32,
                info: *mut c_void,
                size: u32,
            ) -> i32;
        }

        #[repr(C)]
        struct FileId {
            volume: u64,
            id: [u8; 16],
        }
        const FILE_ID_INFO: i32 = 18;
        const FILE_BASIC_INFO: i32 = 0;
        let mut id = FileId {
            volume: 0,
            id: [0; 16],
        };
        let mut basic = [0_i64; 5];
        // SAFETY: the handle stays open. FileId has the FILE_ID_INFO layout.
        // FILE_BASIC_INFO has four LARGE_INTEGER times followed by attributes
        // and padding. Both buffers are aligned and accept all bit patterns.
        let (has_id, has_times) = unsafe {
            (
                GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    FILE_ID_INFO,
                    (&raw mut id).cast(),
                    u32::try_from(size_of::<FileId>()).expect("FILE_ID_INFO"),
                ),
                GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    FILE_BASIC_INFO,
                    basic.as_mut_ptr().cast(),
                    u32::try_from(size_of::<[i64; 5]>()).expect("FILE_BASIC_INFO"),
                ),
            )
        };
        Self {
            file: (has_id != 0 && id.volume != 0 && id.id != [0; 16])
                .then_some((id.volume, u128::from_ne_bytes(id.id))),
            changed: (has_times != 0 && basic[3] != 0).then_some((basic[3], 0)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn either_sign_of_change_suffices_but_a_failed_lookup_does_not() {
        for file in [None, Some((1, 2))] {
            for changed in [None, Some((3, 4))] {
                let old = Identity { file, changed };
                assert!(!old.differs(old));
                assert!(!old.differs(Identity::default()));
                for new in [(2, 2), (1, 3)] {
                    let next = Identity {
                        file: Some(new),
                        changed: None,
                    };
                    assert_eq!(old.differs(next), file.is_some());
                }
                let next = Identity {
                    file: None,
                    changed: Some((3, 5)),
                };
                assert_eq!(old.differs(next), changed.is_some());
            }
        }
    }
}
