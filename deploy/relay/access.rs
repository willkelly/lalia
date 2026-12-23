//! Local policy for the pinned relay's HTTP access control.
use super::{Access, AccessControl, ClientRequest, HttpAccessConfig, X_IROH_ENDPOINT_ID};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

const MAX_AGE: u64 = 7 * 86400;
const AUTHORITY: &str = "https://auth.wilk.dev/relay-auth";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Allow,
    Revoke,
    Unavailable,
}

fn classify(status: u16, matches: bool, body: &[u8]) -> Answer {
    match (status, matches, body) {
        (200, true, b"true") => Answer::Allow,
        (403, true, b"false") => Answer::Revoke,
        _ => Answer::Unavailable,
    }
}

fn fresh(now: u64, confirmed: u64) -> bool {
    now.checked_sub(confirmed).is_some_and(|age| age < MAX_AGE)
}

#[derive(Default)]
struct Cache {
    confirmed: BTreeMap<String, u64>,
}

impl Cache {
    fn open(dir: &Path) -> Self {
        let path = dir.join("confirmed.json");
        let result = File::open(&path).and_then(|f| Ok(serde_json::from_reader(f)?));
        match result {
            Ok(confirmed) => Self { confirmed },
            Err(e) if e.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(_) => {
                tracing::error!("unreadable relay approvals; requiring live confirmations");
                let stamp = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();
                let backup = dir.join(format!("confirmed.json.bad-{stamp}"));
                if fs::hard_link(&path, backup)
                    .and_then(|_| fs::remove_file(path))
                    .and_then(|_| File::open(dir)?.sync_all())
                    .is_err()
                {
                    tracing::error!("could not quarantine unreadable relay approvals");
                }
                Self::default()
            }
        }
    }

    fn decide(&mut self, dir: &Path, id: String, answer: Answer, now: u64) -> io::Result<bool> {
        match answer {
            Answer::Unavailable => {
                return Ok(self.confirmed.get(&id).is_some_and(|&t| fresh(now, t)));
            }
            Answer::Revoke => {
                if self.confirmed.remove(&id).is_none() {
                    return Ok(false);
                }
                // Retire the pre-revocation snapshot first. If the disk
                // fills writing the survivors, a reboot must not readmit
                // the removed endpoint from the previous snapshot.
                match fs::rename(dir.join("confirmed.json"), dir.join("pending")) {
                    Ok(()) => File::open(dir)?.sync_all()?,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e),
                }
            }
            Answer::Allow => {
                self.confirmed.insert(id, now);
            }
        }
        self.confirmed.retain(|_, t| fresh(now, *t));
        let pending = dir.join("pending");
        let file = File::options()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&pending)?;
        let mut writer = io::BufWriter::new(&file);
        serde_json::to_writer(&mut writer, &self.confirmed)?;
        io::Write::flush(&mut writer)?;
        file.sync_all()?;
        fs::rename(pending, dir.join("confirmed.json"))?;
        File::open(dir)?.sync_all()?;
        Ok(answer == Answer::Allow)
    }
}

// Only simultaneous checks of the very same endpoint share a queue.
// Hold the entry through persistence, including on task cancellation.
type Lanes = dashmap::DashMap<String, Arc<tokio::sync::Mutex<()>>>;
struct Lane {
    lanes: Arc<Lanes>,
    id: String,
    lock: Option<Arc<tokio::sync::Mutex<()>>>,
}

impl Lane {
    fn new(lanes: &Arc<Lanes>, id: String) -> Self {
        let lock = lanes.entry(id.clone()).or_default().clone();
        Self {
            lanes: lanes.clone(),
            id,
            lock: Some(lock),
        }
    }

    fn lock(&self) -> &Arc<tokio::sync::Mutex<()>> {
        self.lock.as_ref().expect("live lane")
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        self.lock.take();
        self.lanes
            .remove_if(&self.id, |_, lock| Arc::strong_count(lock) == 1);
    }
}

pub(super) struct HttpAccess {
    client: reqwest::Client,
    token: String,
    dir: PathBuf,
    cache: Arc<Mutex<Cache>>,
    lanes: Arc<Lanes>,
}

impl std::fmt::Debug for HttpAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HttpAccess")
    }
}

impl HttpAccess {
    pub(super) fn new(client: reqwest::Client, config: HttpAccessConfig) -> io::Result<Self> {
        let token = config.bearer_token.unwrap_or_default();
        if config.url.as_str() != AUTHORITY
            || token.len() != 64
            || !token
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(io::Error::other("invalid relay authority or bearer"));
        }
        let dir = PathBuf::from(
            std::env::var_os("STATE_DIRECTORY")
                .ok_or_else(|| io::Error::other("missing relay state directory"))?,
        );
        if !dir.is_absolute() || !dir.is_dir() {
            return Err(io::Error::other("invalid relay state directory"));
        }
        Ok(Self {
            client,
            token,
            cache: Arc::new(Mutex::new(Cache::open(&dir))),
            dir,
            lanes: Default::default(),
        })
    }

    async fn check(&self, endpoint: &str) -> Answer {
        let result = self
            .client
            .post(AUTHORITY)
            .header(X_IROH_ENDPOINT_ID, endpoint)
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(2))
            .send()
            .await;
        let mut response = match result {
            Ok(response) => response,
            Err(_) => return Answer::Unavailable,
        };
        let status = response.status().as_u16();
        if status != 200 && status != 403 {
            return Answer::Unavailable;
        }
        let matches = response
            .headers()
            .get("X-Lalia-Endpoint")
            .is_some_and(|v| v == endpoint);
        let mut body = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) if body.len() + chunk.len() <= 5 => body.extend_from_slice(&chunk),
                Ok(Some(_)) => return Answer::Unavailable,
                Ok(None) => return classify(status, matches, &body),
                Err(_) => return Answer::Unavailable,
            }
        }
    }
}

impl AccessControl for HttpAccess {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        let lane = Lane::new(&self.lanes, request.endpoint_id().to_string());
        let guard = lane.lock().clone().lock_owned().await;
        let answer = self.check(&lane.id).await;
        if answer == Answer::Unavailable {
            tracing::error!("relay authority unavailable; checking prior approval");
        }
        let cache = self.cache.clone();
        let dir = self.dir.clone();
        let result = tokio::task::spawn_blocking(move || {
            // Hold the lane through persistence even if the connecting
            // client disconnects while its decision is being committed.
            let lane = lane;
            let _guard = guard;
            let now = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_secs();
            let mut state = cache
                .lock()
                .map_err(|_| io::Error::other("cache lock failed"))?;
            state.decide(&dir, lane.id.clone(), answer, now)
        })
        .await;
        match result {
            Ok(Ok(true)) => Access::Allow,
            Ok(Ok(false)) => Access::Deny { reason: None },
            _ => {
                tracing::error!("relay admission cache unavailable");
                Access::Deny { reason: None }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_registry_answers_can_change_admission() {
        assert_eq!(classify(200, true, b"true"), Answer::Allow);
        assert_eq!(classify(403, true, b"false"), Answer::Revoke);
        assert_eq!(classify(503, false, b"error"), Answer::Unavailable);
        for answer in [
            classify(200, true, b"true\n"),
            classify(200, false, b"true"),
            classify(403, false, b"false"),
            classify(403, true, b"challenge"),
            classify(302, true, b"true"),
            classify(429, true, b"false"),
        ] {
            assert_eq!(answer, Answer::Unavailable);
        }
    }

    #[test]
    fn independent_approvals_expire_and_revocations_survive_restart() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("relay-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let check = |id: &str, answer, now| Cache::open(&dir).decide(&dir, id.into(), answer, now);
        assert!(!check("one", Answer::Unavailable, 10)?);
        assert!(check("one", Answer::Allow, 10)?);
        assert!(check("two", Answer::Allow, 11)?);
        assert!(!check("one", Answer::Revoke, 12)?);
        assert!(!check("one", Answer::Unavailable, 13)?);
        assert!(!check("two", Answer::Unavailable, 9)?);
        assert!(check("two", classify(429, false, b""), 14)?);
        assert!(check("two", Answer::Unavailable, 10 + MAX_AGE)?);
        assert!(!check("two", Answer::Unavailable, 11 + MAX_AGE)?);
        fs::write(dir.join("confirmed.json"), b"broken")?;
        assert!(!check("two", Answer::Unavailable, 14)?);
        assert!(check("three", Answer::Allow, 15)?);
        assert!(check("three", Answer::Unavailable, 16)?);
        assert!(fs::read_dir(&dir)?.flatten().any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("confirmed.json.bad-")
                && fs::read(e.path()).unwrap() == b"broken"
        }));
        fs::remove_dir_all(dir)
    }

    #[test]
    fn only_the_same_endpoint_waits_for_a_prior_decision() {
        let lanes = Arc::new(Lanes::new());
        {
            let first = Lane::new(&lanes, "ab01".into());
            let held = first.lock().try_lock().unwrap();
            let next = Lane::new(&lanes, "ab01".into());
            let unrelated = Lane::new(&lanes, "ab02".into());
            assert!(unrelated.lock().try_lock().is_ok());
            assert!(next.lock().try_lock().is_err());
            drop(held);
            assert!(next.lock().try_lock().is_ok());
        }
        assert!(lanes.is_empty());
    }
}
