//! One signed device request. The caller handles browser interaction and retries.

use std::{
    ffi::OsStr,
    fs,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use iroh::SecretKey;
use lalia::invitation::valid_origin;
use reqwest::{
    Client, RequestBuilder, Response,
    header::{CONTENT_TYPE, RETRY_AFTER},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

fn profile(dir: &Path, origin: &str, endpoint: &str) -> PathBuf {
    let registry = blake3::hash(origin.as_bytes());
    dir.join(format!("registration-{registry}-{endpoint}.attempt"))
}

fn durable_file(dir: &Path, bytes: &[u8]) -> io::Result<tempfile::NamedTempFile> {
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

fn attempt(dir: &Path, path: &Path) -> io::Result<String> {
    if !path.try_exists()? {
        let file = durable_file(dir, &rand::random::<[u8; 32]>())?;
        match file.persist_noclobber(path) {
            Ok(_) => {}
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.error),
        }
    }
    // A concurrent invocation may have published the winning ID. Sync it
    // before either process can send, including after a previous sync failure.
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    let bytes: [u8; 32] = fs::read(path)?
        .try_into()
        .map_err(|_| io::Error::other("invalid registration attempt file"))?;
    Ok(hex::encode(bytes))
}

fn replace_taken(dir: &Path, path: &Path, stale: &str) -> io::Result<()> {
    // Two processes can receive the same rejection. Serialize replacements
    // of this inode and check the current name before publishing a new ID.
    let old = fs::File::open(path)?;
    old.lock()?;
    if hex::encode(fs::read(path)?) == stale {
        durable_file(dir, &rand::random::<[u8; 32]>())?.persist(path)?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(super) fn cached(dir: &Path, origin: &str, endpoint: &str) -> Option<String> {
    // A missing or damaged hint must not prevent chat or a fresh status check.
    fs::read_to_string(profile(dir, origin, endpoint).with_extension("account"))
        .ok()
        .filter(|id| valid_id(id))
}

fn remember(dir: &Path, path: &Path, outcome: &Outcome) -> io::Result<()> {
    let cache = path.with_extension("account");
    match outcome {
        Ok(Status::Registered { account_id }) => {
            durable_file(dir, account_id.as_bytes())?.persist(cache)?;
        }
        Ok(_)
        | Err(Failure {
            code:
                "account_disabled"
                | "unknown_attempt"
                | "attempt_taken"
                | "invalid_code"
                | "code_exhausted"
                | "code_unavailable"
                | "attempt_in_progress",
            ..
        }) => match fs::remove_file(cache) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        },
        Err(_) => return Ok(()),
    }
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

pub(super) enum Operation {
    Begin,
    Status,
    Finish(String),
}

impl Operation {
    pub(super) fn finish(code: &str) -> Result<Self, &'static str> {
        if code.len() != 8 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Err("invalid_code_format");
        }
        Ok(Self::Finish(code.into()))
    }

    fn read(name: &OsStr, input: impl BufRead) -> Result<Self, &'static str> {
        match name.to_str() {
            Some("begin") => Ok(Self::Begin),
            Some("status") => Ok(Self::Status),
            Some("finish") => {
                let mut line = String::new();
                input
                    .take(11)
                    .read_line(&mut line)
                    .map_err(|_| "cannot read registration code")?;
                let code = line
                    .strip_suffix("\r\n")
                    .or_else(|| line.strip_suffix('\n'))
                    .unwrap_or(&line);
                Self::finish(code).map_err(|_| "expected eight ASCII digits on stdin")
            }
            _ => Err("expected register begin, status or finish"),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::Begin => "begin",
            Self::Status => "status",
            Self::Finish(_) => "finish",
        }
    }

    fn message(&self, origin: &str, attempt: &str, endpoint: &str, issued_at: u64) -> String {
        let operation = self.name();
        let mut text = format!(
            "lalia/registration/{operation}\n{origin}\n{attempt}\n{endpoint}\n{issued_at}\n"
        );
        if let Self::Finish(code) = self {
            text.push_str(code);
            text.push('\n');
        }
        text
    }
}

fn request(
    client: &Client,
    key: &SecretKey,
    operation: &Operation,
    origin: &str,
    attempt: &str,
    issued_at: u64,
) -> reqwest::RequestBuilder {
    let endpoint = key.public().to_string();
    let text = operation.message(origin, attempt, &endpoint, issued_at);
    let signature = hex::encode(key.sign(text.as_bytes()).to_bytes());
    let mut body = json!({
        "attempt": attempt, "endpoint": endpoint, "issued_at": issued_at, "signature": signature
    });
    if let Operation::Finish(code) = operation {
        body["code"] = json!(code);
    }
    client
        .post(format!("{origin}/register/{}", operation.name()))
        .header(CONTENT_TYPE, "application/json")
        .body(body.to_string())
}

// Missing is fine. Explicit null, duplicate fields and wrong types are not.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

#[derive(Deserialize)]
struct Reply {
    #[serde(default, deserialize_with = "present")]
    status: Option<String>,
    #[serde(default, deserialize_with = "present")]
    account_id: Option<String>,
    #[serde(default, deserialize_with = "present")]
    browser_url: Option<String>,
    #[serde(default, deserialize_with = "present")]
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum Status {
    Unregistered,
    Pending {
        #[serde(skip_serializing_if = "Option::is_none")]
        browser_url: Option<String>,
    },
    CodeRequired,
    Retry,
    Registered {
        account_id: String,
    },
}

#[derive(Debug, PartialEq)]
pub(super) struct Failure {
    pub code: &'static str,
    pub retry_after: Option<u32>,
}

impl From<&'static str> for Failure {
    fn from(code: &'static str) -> Self {
        Self {
            code,
            retry_after: None,
        }
    }
}

pub(super) type Outcome = Result<Status, Failure>;

fn valid_browser_url(origin: &str, url: &str) -> bool {
    url.strip_prefix(origin)
        .and_then(|rest| rest.strip_prefix("/register/open"))
        .and_then(|rest| {
            rest.strip_prefix("#ticket=")
                .or_else(|| rest.strip_prefix("?ticket="))
        })
        .is_some_and(|ticket| {
            ticket.len() == 64
                && ticket
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

const INVALID: &str = "invalid_response";
const TRANSPORT: &str = "transport_error";

// Neither reqwest errors nor deserialization errors are safe to print.
async fn json_reply(mut reply: Response) -> Result<Reply, &'static str> {
    let mut types = reply.headers().get_all(CONTENT_TYPE).iter();
    let mime = types.next().and_then(|v| v.to_str().ok()).ok_or(INVALID)?;
    if types.next().is_some()
        || !mime
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case("application/json")
    {
        return Err(INVALID);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = reply.chunk().await.map_err(|_| TRANSPORT)? {
        if bytes.len() + chunk.len() > 4096 {
            return Err(INVALID);
        }
        bytes.extend_from_slice(&chunk);
    }
    // Serde also accepts positional arrays for structs.
    if !bytes.trim_ascii_start().starts_with(b"{") {
        return Err(INVALID);
    }
    serde_json::from_slice(&bytes).map_err(|_| INVALID)
}

async fn response(operation: &str, origin: &str, reply: Response) -> Outcome {
    let code = reply.status().as_u16();
    // An edge rate limit may have an empty or HTML body, even before the
    // registration handler runs. Accept only a single delay in seconds.
    if code == 429 {
        let mut headers = reply.headers().get_all(RETRY_AFTER).iter();
        let retry_after = headers
            .next()
            .filter(|_| headers.next().is_none())
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse().ok());
        return Err(Failure {
            code: "rate_limited",
            retry_after,
        });
    }
    let fallback = if code >= 500 { "server_error" } else { INVALID };
    let Reply {
        status,
        account_id,
        browser_url,
        error,
    } = json_reply(reply)
        .await
        .map_err(|e| if code >= 500 { fallback } else { e })?;
    if code != 200 {
        if status.is_some() || browser_url.is_some() || account_id.is_some() {
            return Err(fallback.into());
        }
        let allowed: &[&'static str] = match (code, operation) {
            (400, _) => &["invalid_request"],
            (401, _) => &["clock_skew", "invalid_proof"],
            (403, _) => &["wrong_origin", "account_disabled"],
            (404, "status" | "finish") => &["unknown_attempt"],
            (409, "finish") => &[
                "attempt_taken",
                "attempt_in_progress",
                "invalid_code",
                "code_exhausted",
                "code_unavailable",
            ],
            (409, _) => &["attempt_taken", "attempt_in_progress"],
            (503, "begin") => &["overloaded"],
            _ => &[],
        };
        return Err(allowed
            .iter()
            .copied()
            .find(|&s| Some(s) == error.as_deref())
            .unwrap_or(fallback)
            .into());
    }
    if error.is_some() {
        return Err(INVALID.into());
    }
    match (operation, status.as_deref(), browser_url, account_id) {
        ("begin", Some("pending"), Some(url), None) if valid_browser_url(origin, &url) => {
            Ok(Status::Pending {
                browser_url: Some(url),
            })
        }
        ("status", Some("pending"), None, None) => Ok(Status::Pending { browser_url: None }),
        ("status", Some("code_required"), None, None) => Ok(Status::CodeRequired),
        ("status", Some("retry"), None, None) => Ok(Status::Retry),
        (_, Some("registered"), None, Some(id)) if valid_id(&id) => {
            Ok(Status::Registered { account_id: id })
        }
        _ => Err(INVALID.into()),
    }
}

fn client() -> Result<Client, &'static str> {
    // Ring is the only enabled provider. Iroh may have installed it already.
    #[expect(
        deprecated,
        reason = "match Iroh's tls-ring provider, which lacks post-quantum key exchange"
    )]
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| "cannot build registration client")
}

pub(super) async fn send<F: Future<Output = reqwest::Result<Response>>>(
    dir: PathBuf,
    key: SecretKey,
    origin: String,
    operation: Operation,
    post: impl FnOnce(RequestBuilder) -> F,
) -> Outcome {
    let name = operation.name();
    let path = profile(&dir, &origin, &key.public().to_string());
    // Run blocking work on this registration task, so cancellation never
    // leaves a detached writer. Sign only after durable publication.
    let (request, attempt) = tokio::task::block_in_place(|| {
        let attempt = attempt(&dir, &path).map_err(|_| "attempt_storage_error")?;
        let client = client().map_err(|_| "client_error")?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "clock_error")?
            .as_secs();
        Ok::<_, &'static str>((
            request(&client, &key, &operation, &origin, &attempt, now),
            attempt,
        ))
    })?;
    let reply = post(request).await.map_err(|_| TRANSPORT)?;
    let outcome = response(name, &origin, reply).await;
    tokio::task::block_in_place(|| {
        if matches!(
            &outcome,
            Err(Failure {
                code: "attempt_taken",
                ..
            })
        ) {
            replace_taken(&dir, &path, &attempt).map_err(|_| "attempt_storage_error")?;
        }
        remember(&dir, &path, &outcome).map_err(|_| "account_storage_error")
    })?;
    outcome
}

pub(super) async fn run(
    dir: &Path,
    operation: &OsStr,
    origin: &OsStr,
) -> Result<(), Box<dyn std::error::Error>> {
    let origin = origin
        .to_str()
        .filter(|s| valid_origin(s))
        .ok_or("expected a trusted canonical HTTPS origin without a trailing slash")?;
    let operation = Operation::read(operation, io::stdin().lock())?;
    fs::create_dir_all(dir)?;
    let key = super::identity(dir)?;
    let endpoint = key.public().to_string();
    let mut output = match send(
        dir.into(),
        key,
        origin.into(),
        operation,
        RequestBuilder::send,
    )
    .await
    {
        Ok(status) => json!(status),
        Err(error) => {
            let mut output = json!({"error":error.code});
            if let Some(delay) = error.retry_after {
                output["retry_after"] = json!(delay);
            }
            output
        }
    };
    output["endpoint"] = json!(endpoint);
    writeln!(io::stdout().lock(), "{output}")?;
    if output.get("error").is_some() {
        return Err("registration failed".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::{EndpointId, Signature};
    use serde_json::Value;

    const ORIGIN: &str = "https://auth.example.org";

    #[tokio::test]
    async fn reject_invalid_commands_before_creating_a_profile() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("new");
        for (operation, origin) in [("begin", "http://auth.example.org"), ("invalid", ORIGIN)] {
            assert!(
                run(&profile, OsStr::new(operation), OsStr::new(origin))
                    .await
                    .is_err()
            );
        }
        assert!(!profile.exists());
    }

    #[test]
    fn require_exact_https_origin() {
        assert!(valid_origin(ORIGIN));
        assert!(valid_origin("https://auth.example.org:8443"));
        for invalid in [
            "http://auth.example.org",
            "https://auth.example.org:0",
            "https://auth.example.org:443",
            "https://AUTH.example.org",
            "https://auth.example.org/",
            "https://auth.example.org/..",
            "https://auth.example.org?x",
            "https://auth.example.org#",
            "https://auth.example.org@other.example.org",
            "https://auth..example.org",
            "https://auth.example.org\n",
        ] {
            assert!(!valid_origin(invalid));
        }
    }

    #[test]
    fn attempts_survive_restart_and_are_scoped_to_origin_and_key() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let endpoint = super::super::identity(dir).unwrap().public().to_string();
        let path = profile(dir, ORIGIN, &endpoint);
        let first = attempt(dir, &path).unwrap();
        assert_eq!(hex::decode(&first).unwrap().len(), 32);
        assert_eq!(
            super::super::identity(dir).unwrap().public().to_string(),
            endpoint
        );
        assert_eq!(attempt(dir, &path).unwrap(), first);
        fs::write(&path, [0; 31]).unwrap();
        assert!(attempt(dir, &path).is_err());
        assert_ne!(
            attempt(dir, &profile(dir, "https://other.example.org", &endpoint)).unwrap(),
            first
        );
        let other = SecretKey::generate().public().to_string();
        assert_ne!(attempt(dir, &profile(dir, ORIGIN, &other)).unwrap(), first);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_a_taken_attempt_is_replaced_even_with_a_late_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let key = SecretKey::generate();
        let path = profile(dir.path(), ORIGIN, &key.public().to_string());
        let first = attempt(dir.path(), &path).unwrap();
        for error in ["attempt_in_progress", "attempt_taken"] {
            let result = send(
                dir.path().into(),
                key.clone(),
                ORIGIN.into(),
                Operation::Begin,
                |req| async {
                    let req = req.build().unwrap();
                    let body: Value =
                        serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
                    assert_eq!(body["attempt"], first);
                    Ok(mock(409, json!({"error":error})))
                },
            )
            .await;
            assert_eq!(result.err(), Some(error.into()));
        }
        let fresh = attempt(dir.path(), &path).unwrap();
        assert_ne!(first, fresh);
        replace_taken(dir.path(), &path, &first).unwrap();
        assert_eq!(attempt(dir.path(), &path).unwrap(), fresh);
    }

    #[test]
    fn account_hints_are_scoped_validated_and_invalidated_on_removal_or_suspension() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let endpoint = "ab".repeat(32);
        let path = profile(dir, ORIGIN, &endpoint);
        let hint = || cached(dir, ORIGIN, &endpoint);
        fs::write(path.with_extension("account"), "not an id").unwrap();
        assert_eq!(hint(), None);
        for outcome in [
            Err("account_disabled".into()),
            Err("unknown_attempt".into()),
            Err("attempt_taken".into()),
            Ok(Status::Pending { browser_url: None }),
        ] {
            remember(
                dir,
                &path,
                &Ok(Status::Registered {
                    account_id: "A-9_".into(),
                }),
            )
            .unwrap();
            assert_eq!(cached(dir, "https://other.example.org", &endpoint), None);
            assert_eq!(cached(dir, ORIGIN, &"cd".repeat(32)), None);
            remember(dir, &path, &Err(TRANSPORT.into())).unwrap();
            assert_eq!(hint().as_deref(), Some("A-9_"));
            remember(dir, &path, &outcome).unwrap();
            assert_eq!(hint(), None);
        }
    }

    #[test]
    fn verify_cloudflare_readme_example() {
        let endpoint = "445d8349eac884b12b1ecd103f94285f052431602522dd413f87c22306f6c0a9";
        let signature = hex::decode(concat!(
            "13c4fcf8352c5bac59615b92a9af061bf2b5cb8c0bf25647f42929c9bd70a8ac",
            "afb60e3545661f6d926333637ea74cfb9bf3f3d38e7edf6aeab24b1d31647d0d"
        ))
        .unwrap();
        let sig = Signature::try_from(signature.as_slice()).unwrap();
        let key: EndpointId = endpoint.parse().unwrap();
        let text = |op: Operation| op.message(ORIGIN, &"ab".repeat(32), endpoint, 1800000000);
        key.verify(text(Operation::Begin).as_bytes(), &sig).unwrap();
        assert!(
            key.verify(text(Operation::Status).as_bytes(), &sig)
                .is_err()
        );
    }

    #[test]
    fn signed_post_binds_operation_origin_attempt_key_and_time() {
        let client = client().unwrap();
        let key = SecretKey::generate();
        let attempt = "ab".repeat(32);
        let req = request(
            &client,
            &key,
            &Operation::Status,
            ORIGIN,
            &attempt,
            1800000001,
        )
        .build()
        .unwrap();
        assert_eq!(req.method(), "POST");
        assert_eq!(req.url().as_str(), format!("{ORIGIN}/register/status"));
        assert_eq!(req.headers()[CONTENT_TYPE], "application/json");
        let bytes = req.body().unwrap().as_bytes().unwrap();
        assert!(bytes.len() <= 1024);
        let body: Value = serde_json::from_slice(bytes).unwrap();
        let endpoint = key.public().to_string();
        let text =
            format!("lalia/registration/status\n{ORIGIN}\n{attempt}\n{endpoint}\n1800000001\n");
        assert_eq!(
            body,
            json!({
                "attempt":attempt, "endpoint":endpoint, "issued_at":1800000001,
                "signature":hex::encode(key.sign(text.as_bytes()).to_bytes())
            })
        );
    }

    #[test]
    fn finish_signs_the_exact_stdin_code_including_leading_zeroes() {
        let finish = |line: &str| Operation::read(OsStr::new("finish"), line.as_bytes());
        for invalid in [
            "",
            "1234567",
            "123456789\n",
            " 12345678",
            "1234567x",
            "１２３４５６７８",
            "12345678\r",
        ] {
            assert!(finish(invalid).is_err());
        }
        let client = client().unwrap();
        let key = SecretKey::generate();
        let endpoint = key.public().to_string();
        let attempt = "cd".repeat(32);
        for input in ["00123456", "00123456\n", "00123456\r\n"] {
            let operation = finish(input).unwrap();
            let req = request(&client, &key, &operation, ORIGIN, &attempt, 1800000002)
                .build()
                .unwrap();
            assert_eq!(req.url().as_str(), format!("{ORIGIN}/register/finish"));
            let body: Value =
                serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
            let text = format!(
                "lalia/registration/finish\n{ORIGIN}\n{attempt}\n{endpoint}\n1800000002\n00123456\n"
            );
            assert_eq!(
                body,
                json!({
                    "attempt":attempt, "endpoint":endpoint, "issued_at":1800000002,
                    "code":"00123456", "signature":hex::encode(key.sign(text.as_bytes()).to_bytes())
                })
            );
        }
    }

    fn mock(status: u16, body: impl ToString) -> Response {
        http::Response::builder()
            .status(status)
            .header(CONTENT_TYPE, "application/json; charset=utf-8")
            .body(body.to_string())
            .unwrap()
            .into()
    }

    async fn response(op: &str, origin: &str, reply: Response) -> Result<Value, &'static str> {
        super::response(op, origin, reply)
            .await
            .map(|status| json!(status))
            .map_err(|e| e.code)
    }

    #[tokio::test]
    async fn accept_only_the_expected_operation_and_browser_destination() {
        let ticket = "ab".repeat(32);
        let open = format!("{ORIGIN}/register/open#ticket={ticket}");
        let pending = |url: &str| json!({"status":"pending","browser_url":url});
        let begin = pending(&open);
        assert_eq!(
            response("begin", ORIGIN, mock(200, &begin)).await,
            Ok(begin.clone())
        );
        assert_eq!(
            response("status", ORIGIN, mock(200, &begin)).await,
            Err(INVALID)
        );
        let legacy = pending(&open.replace('#', "?"));
        assert_eq!(
            response("begin", ORIGIN, mock(200, &legacy)).await,
            Ok(legacy)
        );
        for url in [
            open.replace(ORIGIN, "https://auth.example.org.bad.example"),
            open.replace("https:", "http:"),
            open.replace("/open", "/callback"),
            open.replace(&ticket, "short"),
            open.replace(&ticket, &"A".repeat(64)),
            open.replace(&ticket, &"a".repeat(63)),
            format!("{open}0"),
            open.replace("#ticket=", "#ticket=%61"),
            open.replace("#ticket=", "?ticket=abc#ticket="),
            open.replace("#ticket=", "?#ticket="),
            open.replace("#ticket=", "?ticket=") + "#fragment",
            format!("{open}&ticket={ticket}"),
            format!("{open}#fragment"),
        ] {
            assert_eq!(
                response("begin", ORIGIN, mock(200, pending(&url))).await,
                Err(INVALID)
            );
        }
        for status in ["pending", "code_required", "retry"] {
            let body = json!({"status":status});
            assert_eq!(
                response("begin", ORIGIN, mock(200, &body)).await,
                Err(INVALID)
            );
            assert_eq!(
                response("finish", ORIGIN, mock(200, &body)).await,
                Err(INVALID)
            );
            assert_eq!(response("status", ORIGIN, mock(200, &body)).await, Ok(body));
        }
        for op in ["begin", "status", "finish"] {
            let body = json!({"status":"registered","account_id":"A_42-x"});
            assert_eq!(response(op, ORIGIN, mock(200, &body)).await, Ok(body));
        }
    }

    #[tokio::test]
    async fn edge_rate_limits_do_not_require_json_or_trust_arbitrary_delays() {
        for (values, delay) in [
            (vec!["300"], Some(300)),
            (vec!["0"], Some(0)),
            (vec![], None),
            (vec!["-1"], None),
            (vec!["+5"], None),
            (vec!["1.5"], None),
            (vec!["5", "6"], None),
            (vec!["4294967296"], None),
        ] {
            let mut reply = http::Response::builder().status(429);
            for value in values {
                reply = reply.header(RETRY_AFTER, value);
            }
            let response = reply.body("<html>secret</html>").unwrap().into();
            let error = super::response("begin", ORIGIN, response)
                .await
                .err()
                .unwrap();
            assert_eq!(error.code, "rate_limited");
            assert_eq!(error.retry_after, delay);
        }
    }

    #[tokio::test]
    async fn ignore_unknown_siblings_without_forwarding_them_or_weakening_known_fields() {
        for id in ["x".to_owned(), "Z".repeat(128)] {
            let body = json!({"status":"registered","account_id":id,"extra":{"secret":42}});
            assert_eq!(
                response("status", ORIGIN, mock(200, body)).await,
                Ok(json!({"status":"registered","account_id":id}))
            );
        }
        for id in ["", "a.b", "é", " ", &"a".repeat(129)] {
            let body = json!({"status":"registered","account_id":id});
            assert_eq!(
                response("status", ORIGIN, mock(200, body)).await,
                Err(INVALID)
            );
        }
        for key in ["error", "account_id", "browser_url"] {
            for value in [Value::Null, json!(12), json!({}), json!("unexpected")] {
                let body = json!({"status":"pending", (key):value});
                assert_eq!(
                    response("status", ORIGIN, mock(200, body)).await,
                    Err(INVALID)
                );
            }
        }
        let body = json!({"status":"pending","extra":"secret"});
        assert_eq!(
            response("status", ORIGIN, mock(200, body)).await,
            Ok(json!({"status":"pending"}))
        );
        let body = json!({"error":"unknown_attempt","extra":"secret"});
        assert_eq!(
            response("status", ORIGIN, mock(404, body)).await,
            Err("unknown_attempt")
        );
    }

    #[tokio::test]
    async fn reject_malformed_replies_and_never_echo_untrusted_errors() {
        for error in ["invalid_code", "code_exhausted", "code_unavailable"] {
            let body = json!({"error":error});
            assert_eq!(
                response("status", ORIGIN, mock(409, &body)).await,
                Err(INVALID)
            );
            assert_eq!(
                response("finish", ORIGIN, mock(409, &body)).await,
                Err(error)
            );
        }
        for op in ["begin", "status", "finish"] {
            assert_eq!(
                response(op, ORIGIN, mock(403, r#"{"error":"account_disabled"}"#)).await,
                Err("account_disabled")
            );
            assert_eq!(
                response(op, ORIGIN, mock(429, r#"{"error":"rate_limited"}"#)).await,
                Err("rate_limited")
            );
        }
        let body = json!({"error":"overloaded"});
        assert_eq!(
            response("begin", ORIGIN, mock(503, &body)).await,
            Err("overloaded")
        );
        assert_eq!(
            response("status", ORIGIN, mock(503, "secret")).await,
            Err("server_error")
        );
        for reply in [
            mock(409, r#"{"error":"secret"}"#),
            mock(200, r#"{"error":"attempt_taken"}"#),
            mock(302, r#"{"status":"pending"}"#),
            mock(200, r#"{"status":"registered","account_id":123}"#),
            mock(200, r#"{"status":"registered","discord_id":"0123"}"#),
            mock(
                200,
                r#"{"status":"registered","account_id":"a","account_id":"b"}"#,
            ),
            mock(200, r#"{"status":"pending","status":"retry"}"#),
            mock(200, r#"["pending"]"#),
            mock(200, "secret"),
            mock(
                200,
                format!(r#"{{"status":"pending"}}{}"#, " ".repeat(4096)),
            ),
            http::Response::new(r#"{"status":"pending"}"#).into(),
        ] {
            assert_eq!(response("status", ORIGIN, reply).await, Err(INVALID));
        }
    }
}
