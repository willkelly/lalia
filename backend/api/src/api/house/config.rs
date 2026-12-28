//! Only the names of keys go in errors. A missing bind mount must not turn
//! into an empty share, even if the directory underneath it is still there.
use super::*;
use lalia_node::service::BridgeLine;
use lalia_node::service_client::PATIENCE;
use lalia_node::sync::profile::{Reach, Relays};
use std::collections::BTreeMap;
use std::fs;
use std::num::NonZeroU16;
use std::path::Path;

#[cfg(feature = "test-support")]
mod observe;
#[cfg(not(feature = "test-support"))]
mod observe {
    use super::*;

    pub(super) fn local(
        _: Option<&str>,
        _: NonZeroU16,
    ) -> Result<Option<(ServiceClient, Reach)>, String> {
        Ok(None)
    }

    pub(super) fn stand_in(_: &Reach, _: &Path) -> bool {
        false
    }
}

pub(super) struct Config {
    pub(super) network: NetworkId,
    pub(super) signer: DeviceId,
    pub(super) service: ServiceClient,
    pub(super) reach: Reach,
    pub(super) mounts: Vec<Mount>,
    pub(super) keep: Option<u64>,
}

pub(super) struct Mount {
    pub(super) root: PathBuf,
    pub(super) name: String,
}

fn share_error(index: usize, why: &str) -> String {
    format!("House: share line {}: {why}.", index + 1)
}

fn mounts(paths: &[&str]) -> Result<Vec<Mount>, String> {
    if paths.is_empty() {
        return Err(share_error(0, "missing"));
    }
    if paths.len() > 8 {
        return Err(share_error(8, "at most eight shares are allowed"));
    }
    let mut mounts = Vec::<Mount>::new();
    for (i, path) in paths.iter().enumerate() {
        let root = PathBuf::from(path);
        let name = root
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| share_error(i, "check the folder path"))?;
        if !root.is_absolute()
            || root
                .components()
                .any(|c| c == std::path::Component::ParentDir)
            || clean_name(name) != name
        {
            return Err(share_error(i, "check the folder path"));
        }
        if mounts
            .iter()
            .any(|m| root.starts_with(&m.root) || m.root.starts_with(&root))
        {
            return Err(share_error(i, "share folders must not overlap"));
        }
        if mounts.iter().any(|m| m.name == name) {
            return Err(share_error(i, "two shares with the same name"));
        }
        mounts.push(Mount {
            name: name.to_owned(),
            root,
        });
    }
    Ok(mounts)
}

fn invalid(key: &str) -> String {
    if key == "keep" {
        return "House: use keep=5TB or another whole number followed by GB or TB.".into();
    }
    format!("House: check {key} in the config.")
}

fn keep(value: &str) -> Result<u64, String> {
    let (number, scale) = if let Some(n) = value.strip_suffix("GB") {
        (n, 1_000_000_000)
    } else if let Some(n) = value.strip_suffix("TB") {
        (n, 1_000_000_000_000)
    } else {
        return Err(invalid("keep"));
    };
    if !number.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid("keep"));
    }
    number
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(scale))
        .filter(|&n| i64::try_from(n).is_ok())
        .ok_or_else(|| invalid("keep"))
}

fn mounted(info: &str, path: &str) -> bool {
    // mountinfo escapes whitespace and backslashes in field 5. Field 6
    // describes this mount, even when its underlying filesystem is writable.
    let name = path
        .replace('\\', "\\134")
        .replace(' ', "\\040")
        .replace('\t', "\\011");
    let mut found = false;
    for line in info.lines() {
        let mut fields = line.split_ascii_whitespace();
        if fields.nth(4) == Some(&name) {
            if found
                || !fields
                    .next()
                    .is_some_and(|opts| opts.split(',').any(|o| o == "ro"))
            {
                return false;
            }
            found = true;
        }
    }
    found
}

fn https(value: &str) -> bool {
    value.strip_prefix("https://").is_some_and(|host| {
        !host.is_empty()
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
    })
}

fn connect(
    port: NonZeroU16,
    service: Option<&str>,
    relays: Option<[&str; 2]>,
) -> Result<(ServiceClient, Reach), String> {
    if let Some(local) = observe::local(service, port)? {
        return Ok(local);
    }
    let client = match service {
        Some(url) if https(url) => {
            ServiceClient::new(url, PATIENCE).map_err(|_| invalid("service"))?
        }
        Some(_) => return Err(invalid("service")),
        None => sign_in_service().map_err(|_| invalid("service"))?,
    };
    if let Some([a, b]) = relays
        && (!https(a) || !https(b) || a == b)
    {
        return Err(invalid("relay1 and relay2"));
    }
    let relays = Relays::listening(port, relays).map_err(|_| invalid("relay1 and relay2"))?;
    Ok((client, Reach::Relays(relays)))
}

impl Config {
    pub(super) fn read(path: &str) -> Result<Self, String> {
        let text = fs::read_to_string(path).map_err(|_| "House: cannot read config.")?;
        let mut fields = BTreeMap::new();
        let mut shares = Vec::new();
        for line in text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
        {
            let (key, value) = line.split_once('=').ok_or("House: expected key=value.")?;
            let (key, value) = (key.trim(), value.trim());
            if key == "share" {
                shares.push(value);
                continue;
            }
            if !matches!(
                key,
                "network" | "port" | "service" | "relay1" | "relay2" | "keep"
            ) {
                if key.len() <= 32 && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                    return Err(format!("House: unknown config key {key}."));
                }
                return Err("House: unknown config key.".into());
            }
            if value.is_empty() || fields.insert(key, value).is_some() {
                return Err(invalid(key));
            }
        }
        let field = |key: &str| fields.get(key).copied().ok_or_else(|| invalid(key));
        let Some(BridgeLine::Network(network, signer)) = BridgeLine::read(field("network")?) else {
            return Err(invalid("network"));
        };
        let port = field("port")?.parse().map_err(|_| invalid("port"))?;
        let keep = fields.get("keep").map(|v| keep(v)).transpose()?;
        let relays = match (fields.get("relay1"), fields.get("relay2")) {
            (None, None) => None,
            (Some(&a), Some(&b)) => Some([a, b]),
            _ => return Err(invalid("relay1 and relay2")),
        };
        let (service, reach) = connect(port, fields.get("service").copied(), relays)?;
        let mounts = mounts(&shares)?;
        Ok(Self {
            network,
            signer,
            service,
            reach,
            mounts,
            keep,
        })
    }

    /// Check the live mounts only when running. Recovery needs the
    /// configured paths even when the disks themselves are gone.
    pub(super) fn check_mounts(&self) -> Result<(), String> {
        let info = fs::read_to_string("/proc/self/mountinfo")
            .map_err(|_| "House: cannot check mounts.")?;
        for (i, mount) in self.mounts.iter().enumerate() {
            let path = &mount.root;
            if path.read_dir().is_err() || path.canonicalize().ok().as_ref() != Some(path) {
                return Err(share_error(i, "check the folder path and read access"));
            }
            if !mounted(&info, path.to_str().expect("path from config"))
                && !observe::stand_in(&self.reach, path)
            {
                return Err(share_error(i, "each share needs its own read-only mount"));
            }
        }
        Ok(())
    }
}

#[test]
fn shares_are_ordered_and_separate() {
    let paths = [
        "/media/Calibre Library",
        "/media/Movies",
        "/media/TV",
        "/c",
        "/b",
        "/a",
        "/d",
        "/e",
        "/f",
    ];
    assert!(mounts(&[]).is_err());
    assert_eq!(mounts(&paths[..1]).unwrap()[0].name, "Calibre Library");
    let all = mounts(&paths[..8]).unwrap();
    assert_eq!(
        all.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
        ["Calibre Library", "Movies", "TV", "c", "b", "a", "d", "e"]
    );
    assert!(mounts(&paths).is_err());
    assert_eq!(
        mounts(&["/one/Books", "/two/Books"]).err().as_deref(),
        Some("House: share line 2: two shares with the same name.")
    );
    for pair in [
        ["/a", "/a"],
        ["/a", "/a/b"],
        ["/a/b", "/a"],
        ["", "/a"],
        ["relative", "/a"],
        ["/", "/a"],
    ] {
        assert!(mounts(&pair).is_err(), "{pair:?}");
    }
}

#[test]
fn check_the_mount_not_the_dataset() {
    let info = "1 2 3:4 / /media/My\\040films/Movies ro,nosuid - zfs films rw\n\
                5 6 3:4 / /media/TV rw - zfs films ro";
    assert!(mounted(info, "/media/My films/Movies"));
    assert!(!mounted(info, "/media/TV"));
    assert!(!mounted(info, "/media/My films/Movies/other"));
    assert!(!mounted(
        &format!("{info}\n{info}"),
        "/media/My films/Movies"
    ));
}
