use std::env;
use std::fs::OpenOptions;
use std::io::Write;

fn main() {
    #[cfg(windows)]
    {
        const SEM_NOOPENFILEERRORBOX: u32 = 0x8000;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetErrorMode() -> u32;
        }
        // SAFETY: reads this process's mode. Neither version should inherit
        // the starter's suppression of dialogs for an incomplete exe.
        assert_eq!(unsafe { GetErrorMode() } & SEM_NOOPENFILEERRORBOX, 0);
    }
    assert!(env::args().skip(1).eq(["a b", "東京"]));
    assert!(env::var_os("LALIA_RESTART").is_none());
    let path = env::current_exe().unwrap();
    let folder = path.parent().unwrap();
    let text = std::fs::read_to_string(folder.join("lalia-release-number")).unwrap();
    let number = text.trim();
    let place = folder.file_name().unwrap().to_str().unwrap();
    let root = if place == "app" {
        folder.parent().unwrap()
    } else {
        assert_eq!(place, number);
        let versions = folder.parent().unwrap();
        assert_eq!(versions.file_name().unwrap(), "versions");
        versions.parent().unwrap()
    };
    let mut heard = OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("heard"))
        .unwrap();
    let word = |name| env::var(name).unwrap_or_else(|_| "-".into());
    writeln!(
        heard,
        "{place}/{number} {} {}",
        word("LALIA_OLDER"),
        word("LALIA_FAILED")
    )
    .unwrap();
    if number == "5" {
        std::process::exit(word("TRIAL").parse().unwrap());
    }
}
