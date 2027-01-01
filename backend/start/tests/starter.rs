use lalia_start::{Run, Start, Version, first};

// The mark before, and the end of the program. The columns are releases
// 4, 5 and 6. Missing, unmarked, failed, chosen and opened are distinct.
const CASES: &[(&str, &str, &str)] = &[
    ("---", "000", ""),
    ("-u-", "000", "5"),
    ("ufu", "000", "6"),
    ("ocf", "010", "5+ 4:5:1"),
    ("oco", "001", "6"),
    ("occ", "011", "6+ 5+:6:1 4:6:1,5:1"),
    ("occ", "0kt", "6+"),
    ("occ", "07k", "6+ 5+:6:137 4:6:137,5:75"),
    ("occ", "01o", "6+"),
    ("occ", "000", "6+"),
    ("uuc", "001", "6"),
    ("cuc", "101", "6+ 4:6:1"),
    ("coc", "011", "6+ 5:6:1"),
];

fn end(c: u8) -> u32 {
    match c {
        b'0' => 0,
        b'1' | b'o' => 1,
        b'7' => 75,
        b'k' => 137,
        b't' => 143,
        _ => unreachable!(),
    }
}

#[test]
fn each_start_and_what_it_hears() {
    #[cfg(target_os = "linux")]
    let linux = linux::Starter::build();
    for &(marks, ends, expected) in CASES {
        let versions: Vec<_> = (4..)
            .zip(marks.bytes())
            .filter(|&(_, m)| m != b'-')
            .map(|(number, m)| Version {
                number,
                chosen: m == b'c',
                opened: m == b'o',
            })
            .collect();
        let mut state = Start::default();
        let mut next = first(versions.iter().copied());
        let mut heard = vec![];
        while let Some(n) = next {
            assert!(heard.len() < versions.len());
            let run = Run::new(n, versions.iter().copied());
            let i = usize::try_from(n - 4).unwrap();
            assert_eq!(run.watch(), marks.as_bytes()[i] != b'o');
            let older = if run.has_older() { "+" } else { "" };
            let after = state
                .failed()
                .map(|f| format!(":{}", f.replace(' ', ",")))
                .unwrap_or_default();
            heard.push(format!("{n}{older}{after}"));
            let how = ends.as_bytes()[i];
            next = state.ended(run, end(how), how == b't', how == b'o');
        }
        assert_eq!(heard.join(" "), expected, "{marks} {ends}");
        #[cfg(target_os = "linux")]
        for windows in [false, true] {
            assert_eq!(
                linux.run(marks, ends, windows),
                expected,
                "{marks} {ends} {windows}"
            );
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{fs, path::PathBuf, process::Command};

    pub struct Starter(PathBuf);

    impl Drop for Starter {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    impl Starter {
        pub fn build() -> Self {
            let home = std::env::temp_dir().join(format!("starter-{}", std::process::id()));
            fs::create_dir(&home).unwrap();
            let starter = Self(home);
            fs::copy(
                env!("CARGO_BIN_EXE_lalia-start"),
                starter.0.join("lalia.exe"),
            )
            .unwrap();
            assert!(
                Command::new("cc")
                    .args(["../../tool/start/linux.c", "-o"])
                    .arg(starter.0.join("lalia"))
                    .status()
                    .unwrap()
                    .success()
            );
            starter
        }

        pub fn run(&self, marks: &str, ends: &str, windows: bool) -> String {
            use std::os::unix::fs::PermissionsExt;
            let versions = self.0.join("versions");
            fs::create_dir(&versions).unwrap();
            fs::create_dir(versions.join("99")).unwrap();
            fs::write(versions.join("99.chosen"), "").unwrap();
            for (n, (m, how)) in (4..).zip(marks.bytes().zip(ends.bytes())) {
                let mark = match m {
                    b'-' => continue,
                    b'u' => None,
                    b'c' => Some("chosen"),
                    b'o' => Some("opened"),
                    b'f' => Some("failed"),
                    _ => unreachable!(),
                };
                let dir = versions.join(n.to_string());
                fs::create_dir(&dir).unwrap();
                if windows {
                    fs::write(dir.join("lalia-release-number"), n.to_string()).unwrap();
                }
                if let Some(mark) = mark {
                    fs::write(versions.join(format!("{n}.{mark}")), "").unwrap();
                }
                let action = match how {
                    b'o' => format!(": >versions/{n}.opened; exit 1"),
                    b'k' => "kill -KILL $$".into(),
                    b't' => "kill -TERM $$".into(),
                    _ => format!("exit {}", super::end(how)),
                };
                let program = dir.join(if windows { "lalia.exe" } else { "start.sh" });
                fs::write(
                    &program,
                    format!(
                        "#!/bin/sh\n[ \"$1\" = 'a b' ] && [ \"$2\" = \"$KEEP\" ] || exit 2\n\
                     echo \"{n}${{LALIA_OLDER:++}}${{LALIA_FAILED:+:$LALIA_FAILED}}\"\n\
                     case \" $LALIA_FAILED\" in *\" {n}:\"*) exit 0;; esac\n{action}\n"
                    ),
                )
                .unwrap();
                fs::set_permissions(program, fs::Permissions::from_mode(0o755)).unwrap();
            }
            let result = Command::new(self.0.join(if windows { "lalia.exe" } else { "lalia" }))
                .current_dir(&self.0)
                .env_clear()
                .args(["a b", "東京"])
                .env("KEEP", "東京")
                .env("PATH", "")
                .env("LALIA_FAILED", "stale")
                .env("LALIA_OLDER", "1")
                .output()
                .unwrap();
            if marks == "---" {
                assert_eq!(result.status.code(), Some(1));
                assert!(String::from_utf8_lossy(&result.stderr).contains("Lalia is not complete"));
            }
            fs::remove_dir_all(versions).unwrap();
            if self.0.join("app").exists() {
                fs::remove_dir_all(self.0.join("app")).unwrap();
            }
            String::from_utf8(result.stdout)
                .unwrap()
                .lines()
                .map(|s| s.replace(' ', ","))
                .collect::<Vec<_>>()
                .join(" ")
        }
    }
}
