//! JSON Lines invitation commands. Acceptance can only act on this
//! process's last successful inspection, never a second input link.

use std::{io, path::Path};

use iroh::EndpointId;
use lalia::{
    driver::Driver,
    invitation::{self, Invitations, Setup},
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

use super::{Confirmation, Pair, Policy, accept, create, decode, endpoint, now, public_view};

fn created(dir: &Path, local: EndpointId, policy: Option<Policy>) -> Result<Value, &'static str> {
    let reply = create(dir, Some(local), policy).map_err(|e| e.error_kind)?;
    Ok(json!(reply))
}

pub(crate) fn paired_create(
    dir: &Path,
    local: EndpointId,
    line: &[u8],
    driver: &mut Driver,
) -> Option<Value> {
    invitation::paired_create(line, driver, |policy| created(dir, local, policy))
}

struct Profile<'a> {
    dir: &'a Path,
    local: EndpointId,
}

impl Invitations for Profile<'_> {
    type Pair = Pair;
    const SIMULATED: bool = false;

    fn endpoint(&self) -> String {
        self.local.to_string()
    }

    fn create(&self, policy: Policy) -> Result<Value, &'static str> {
        created(self.dir, self.local, Some(policy))
    }

    fn inspect(&self, link: &str) -> Result<Value, &'static str> {
        public_view(link).map_err(|e| e.error_kind)
    }

    fn accept(
        &mut self,
        link: &str,
        sender: &str,
        origin: Option<&str>,
        bind: Option<&str>,
    ) -> Result<Pair, &'static str> {
        let sender = endpoint(sender).map_err(|_| "wrong_sender")?;
        let invite = decode(link, Some(sender)).map_err(|e| e.error_kind)?;
        let confirmation = Confirmation::Explicit {
            origin,
            local: Some(self.local),
        };
        accept(self.dir, invite, bind, confirmation, now).map_err(|e| e.error_kind)
    }
}

pub(crate) async fn setup(
    dir: &Path,
    local: EndpointId,
    input: &mut (impl AsyncBufRead + Unpin),
    mut output: impl FnMut(Value) -> io::Result<()>,
) -> io::Result<Option<Pair>> {
    let mut state = Setup::new(Profile { dir, local });
    let mut lines = input.split(b'\n');
    while let Some(line) = lines.next_segment().await? {
        let (snapshot, pair) = state.line(&line);
        // Flush the commit acknowledgement before starting the paired driver.
        output(snapshot)?;
        if pair.is_some() {
            return Ok(pair);
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::super::tests::signed;
    use super::*;
    use hegel::{TestCase, generators as gs};
    use iroh::SecretKey;
    use lalia::invitation::link_hash;

    fn fresh(dir: &Path) -> Setup<Profile<'_>> {
        let local = SecretKey::from_bytes(&[7; 32]);
        fs::write(dir.join("identity"), local.to_bytes()).unwrap();
        Setup::new(Profile {
            dir,
            local: local.public(),
        })
    }

    fn inspect(link: &str) -> Value {
        json!({"op":"invite_inspect","seq":1,"link":link})
    }

    fn approval(link: &str) -> Value {
        json!({"op":"invite_accept","seq":2,"link_hash":link_hash(link),
            "expected_sender":SecretKey::from_bytes(&[3;32]).public(),
            "trusted_origin":null,"bind":null})
    }

    #[hegel::test]
    fn only_the_last_reviewed_link_can_be_committed(tc: TestCase) {
        let dir = tempfile::tempdir().unwrap();
        let mut setup = fresh(dir.path());
        let local = SecretKey::from_bytes(&[7; 32]).public();
        let links = ["https://one.example.org/", "https://two.example.org/"]
            .map(|relay| signed(&json!({"relay":relay,"expires":now().unwrap()+86400})));
        let mut reviewed = None;
        for action in tc.draw(
            gs::vecs(gs::sampled_from(&[
                "inspect",
                "invalid",
                "malformed",
                "snapshot",
                "other",
                "create",
                "bad_policy",
                "accept",
                "sender",
                "origin",
            ]))
            .min_size(1)
            .max_size(12),
        ) {
            let i = usize::from(tc.draw(gs::booleans()));
            let mut commit = false;
            let (cmd, error) = match action {
                "inspect" => {
                    reviewed = Some(i);
                    (inspect(&links[i]), None)
                }
                "invalid" => {
                    reviewed = None;
                    (inspect("bad"), Some("invalid_link"))
                }
                "malformed" => {
                    reviewed = None;
                    (
                        json!({"op":"invite_inspect","seq":10}),
                        Some("invalid_command"),
                    )
                }
                "snapshot" => (json!({"op":"snapshot","seq":9}), None),
                "other" => (json!({"op":"submit","seq":4}), Some("invalid_command")),
                "create" => (
                    json!({"op":"invite_create","seq":5,
                    "policy":{"relay":"https://local.example.org/"}}),
                    None,
                ),
                "bad_policy" => (
                    json!({"op":"invite_create","seq":6,
                    "policy":{"relay":"http://local.example.org/"}}),
                    Some("invalid_policy"),
                ),
                _ => {
                    let mut cmd = approval(&links[i]);
                    if action == "sender" {
                        cmd["expected_sender"] = json!(local);
                    }
                    if action == "origin" {
                        cmd["trusted_origin"] = json!("none");
                    }
                    let error = if reviewed != Some(i) {
                        Some("link_changed")
                    } else if action == "sender" {
                        Some("wrong_sender")
                    } else if action == "origin" {
                        Some("origin_mismatch")
                    } else {
                        commit = true;
                        reviewed = None;
                        None
                    };
                    (cmd, error)
                }
            };
            let (view, pair) = setup.line(cmd.to_string().as_bytes());
            assert_eq!(view["seq"], cmd["seq"]);
            assert_eq!(view["error_kind"], json!(error), "{view}");
            assert_eq!(view["setup"]["invite"].is_object(), action == "inspect");
            assert_eq!(
                view["setup"]["reviewed"],
                json!(reviewed.map(|n| link_hash(&links[n])))
            );
            assert_eq!(view.get("invite_created").is_some(), action == "create");
            if action == "create" {
                let receipt = &view["invite_created"];
                let invite = decode(receipt["link"].as_str().unwrap(), Some(local)).unwrap();
                assert_eq!(receipt["expires"], invite.expires);
                assert_eq!(json!(invite.pair.relay), cmd["policy"]["relay"]);
            } else {
                assert!(!view.to_string().contains("lalia:invite/"));
            }
            assert_eq!(pair.is_some(), commit);
            assert_eq!(dir.path().join("peer.json").exists(), commit);
            if commit {
                assert_eq!(view["setup"]["state"], "accepted");
                let saved: Value =
                    serde_json::from_slice(&fs::read(dir.path().join("peer.json")).unwrap())
                        .unwrap();
                assert_eq!(saved["relay"], public_view(&links[i]).unwrap()["relay"]);
                break;
            }
        }
    }

    #[test]
    fn malformed_commands_and_injected_links_cannot_grant_consent() {
        let dir = tempfile::tempdir().unwrap();
        let mut setup = fresh(dir.path());
        let link =
            signed(&json!({"relay":"https://r.example.org/","expires":now().unwrap()+86400}));
        for field in ["trusted_origin", "bind", "seq", "link"] {
            setup.line(inspect(&link).to_string().as_bytes());
            let mut cmd = approval(&link);
            if field == "link" {
                cmd[field] = json!(link);
            } else {
                cmd.as_object_mut().unwrap().remove(field);
            }
            let (view, pair) = setup.line(cmd.to_string().as_bytes());
            assert!(pair.is_none());
            assert_eq!(view["error_kind"], "invalid_command", "{field}");
            assert_eq!(view["seq"], cmd["seq"]);
            assert_eq!(view["setup"]["reviewed"], link_hash(&link));
        }
        let (view, _) = setup.line(br#"{"op":"invite_inspect","link":"\ud800","seq":22}"#);
        assert_eq!(view["seq"], 22);
        assert_eq!(view["error_kind"], "invalid_command");
        assert!(view["setup"]["reviewed"].is_null());
        assert!(!dir.path().join("peer.json").exists());
    }

    #[test]
    fn creation_requires_an_explicit_policy_decision_and_the_original_identity() {
        let dir = tempfile::tempdir().unwrap();
        let mut setup = fresh(dir.path());
        for line in [
            r#"{"op":"invite_create","seq":1}"#,
            r#"{"op":"invite_create","policy":{"relay":"https://relay.example.org/"}}"#,
            r#"{"op":"invite_create","seq":1,"policy":[null,[],"https://relay.example.org/",null,null]}"#,
            r#"{"op":"invite_create","seq":1,"policy":{"relay":"https://relay.example.org/","relay":"https://other.example.org/"}}"#,
            r#"{"op":"invite_create","seq":1,"policy":{"relay":"https://relay.example.org/","recorder":true}}"#,
        ] {
            let (view, pair) = setup.line(line.as_bytes());
            assert!(pair.is_none());
            assert_eq!(view["error_kind"], "invalid_command", "{line}");
            assert!(view.get("invite_created").is_none());
        }
        fs::write(dir.path().join("identity"), [5; 32]).unwrap();
        let (view, _) = setup.line(
            br#"{"op":"invite_create","seq":2,"policy":{"relay":"https://relay.example.org/"}}"#,
        );
        assert_eq!(view["error_kind"], "no_identity");
        assert!(view.get("invite_created").is_none());
        assert!(!dir.path().join("peer.json").exists());
    }

    #[test]
    fn bind_expiry_identity_and_conflict_errors_are_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let mut setup = fresh(dir.path());
        let live = now().unwrap() + 86400;
        let direct = signed(&json!({"addresses":["127.0.0.1:48101"],"expires":live}));
        let relay = signed(&json!({"relay":"https://r.example.org/","expires":live}));
        let expired = signed(&json!({"relay":"https://r.example.org/","expires":1}));
        let distant = signed(&json!({"relay":"https://r.example.org/","expires":u64::MAX}));
        assert_eq!(
            setup.line(inspect(&distant).to_string().as_bytes()).0["error_kind"],
            "expiry_too_far"
        );
        let mut reject = |link: &str, bind: Option<&str>, kind| {
            let (view, _) = setup.line(inspect(link).to_string().as_bytes());
            assert!(view["error"].is_null(), "{view}");
            let mut cmd = approval(link);
            cmd["bind"] = json!(bind);
            let (view, pair) = setup.line(cmd.to_string().as_bytes());
            assert!(pair.is_none());
            assert_eq!(view["error_kind"], json!(kind), "{view}");
        };
        reject(&direct, None, "bind_required");
        reject(&direct, Some("bad"), "bind_invalid");
        reject(&direct, Some("0.0.0.0:0"), "bind_invalid");
        reject(&relay, Some("127.0.0.1:5"), "bind_not_allowed");
        reject(&expired, None, "expired");
        assert!(!dir.path().join("peer.json").exists());
        #[cfg(unix)]
        {
            let path = dir.path().join("peer.json");
            std::os::unix::fs::symlink(&path, &path).unwrap();
            reject(&relay, None, "storage");
            fs::remove_file(path).unwrap();
        }
        fs::write(dir.path().join("peer.json"), "occupied").unwrap();
        reject(&relay, None, "already_paired");
        assert_eq!(
            fs::read_to_string(dir.path().join("peer.json")).unwrap(),
            "occupied"
        );
        fs::remove_file(dir.path().join("peer.json")).unwrap();
        fs::remove_file(dir.path().join("identity")).unwrap();
        reject(&relay, None, "no_identity");
        fs::write(dir.path().join("identity"), [5; 32]).unwrap();
        reject(&relay, None, "no_identity");
        assert!(!dir.path().join("peer.json").exists());
    }
}
