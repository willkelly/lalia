//! A worker that refuses this computer is not the fault of an extension.
use super::super::extension_window::{ExtensionNoticeDto, ExtensionStopDto};
use lalia_highlight_desktop::refusal;
use std::io;

/// The code of the worker explains every failed start, so it goes first.
pub(super) fn with_refusal(
    found: Option<ExtensionNoticeDto>,
    code: Option<u8>,
) -> Option<ExtensionNoticeDto> {
    let Some(code) = code else { return found };
    Some(ExtensionNoticeDto {
        step: Some("Worker protection".into()),
        code: Some(code.into()),
        record: false,
        cleanup: found.is_some_and(|n| n.cleanup),
    })
}

/// Every start of a worker passes here once, so that the log a person can
/// send has one line for each refusal.
pub(in crate::api) fn logged<T>(start: io::Result<T>) -> io::Result<T> {
    if let Some(code) = start.as_ref().err().and_then(refusal) {
        crate::log::line("extensions", &format!("worker code={code}"));
    }
    start
}

/// A crash would blame the extension.
pub(in crate::api) fn failed_start(error: &io::Error) -> ExtensionStopDto {
    if refusal(error).is_some() {
        ExtensionStopDto::Unavailable
    } else {
        ExtensionStopDto::Crashed
    }
}

#[test]
fn each_refusal_keeps_its_code_and_blames_no_extension() {
    let found = |cleanup| ExtensionNoticeDto {
        step: Some("Register".into()),
        code: Some(5),
        record: true,
        cleanup,
    };
    for code in [91, 92, 93] {
        for (before, cleanup) in [(None, false), (Some(found(true)), true)] {
            let shown = with_refusal(before, Some(code)).unwrap();
            assert_eq!(shown.step.as_deref(), Some("Worker protection"));
            assert_eq!(shown.code, Some(code.into()));
            assert_eq!((shown.record, shown.cleanup), (false, cleanup));
        }
    }
    assert!(with_refusal(None, None).is_none());
    assert_eq!(
        with_refusal(Some(found(false)), None).unwrap().code,
        Some(5)
    );
}

/// In a process of its own, because the log takes what the whole process says.
#[cfg(unix)]
#[test]
fn the_log_has_one_line_for_each_refused_start() {
    use std::os::unix::fs::PermissionsExt;
    const CHILD: &str = "LALIA_TEST_REFUSAL_LOG";
    let Some(folder) = std::env::var_os(CHILD) else {
        let folder = tempfile::tempdir().unwrap();
        let thread = std::thread::current();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", thread.name().unwrap()])
            .env(CHILD, folder.path())
            .output()
            .unwrap();
        assert!(child.status.success(), "{child:?}");
        return;
    };
    let folder = std::path::PathBuf::from(folder);
    let log = folder.join("log.txt");
    crate::api::start_log(log.to_str().unwrap().to_owned()).unwrap();
    // In octal: 91, 92 and 93, then a byte that is no refusal.
    for (byte, stop) in [
        ("133", ExtensionStopDto::Unavailable),
        ("134", ExtensionStopDto::Unavailable),
        ("135", ExtensionStopDto::Unavailable),
        ("132", ExtensionStopDto::Crashed),
    ] {
        let path = folder.join(byte);
        std::fs::write(&path, format!("#!/bin/sh\nprintf '\\{byte}'\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let start = lalia_highlight_desktop::Worker::start(&path, b"not sent");
        let error = logged(start).err().expect("unexpected start");
        assert_eq!(failed_start(&error), stop);
        // Looking at it again writes nothing.
        with_refusal(None, refusal(&error));
    }
    let text = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<_> = text
        .lines()
        .filter_map(|line| Some(line.split_once(" extensions ")?.1))
        .collect();
    assert_eq!(
        lines,
        ["worker code=91", "worker code=92", "worker code=93"],
        "{text}"
    );
}
