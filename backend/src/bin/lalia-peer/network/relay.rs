//! A local startup choice, never part of a contact or a membership proof.
use super::Result;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayConfig, RelayMode, RelayUrl,
    endpoint::{BindOpts, Builder, NetReportConfig, presets},
    tls::CaTlsConfig,
};
use rustls::pki_types::CertificateDer;
use serde::{Deserialize, Deserializer, Serialize};
use std::{ffi::OsString, fs, net::SocketAddr, sync::LazyLock};

#[path = "lookup.rs"]
mod lookup;
#[cfg(test)]
#[path = "private_relays.rs"]
mod private_relays;

pub(super) fn operators() -> &'static [RelayUrl] {
    #[cfg(test)]
    if let Some(local) = private_relays::LOCAL.get() {
        return &local.operators;
    }
    static URLS: LazyLock<[RelayUrl; 2]> = LazyLock::new(|| {
        ["https://relay1.wilk.dev/", "https://relay2.wilk.dev/"]
            .map(|url| Relay::parse_saved(url).expect("canonical operator URL"))
    });
    &*URLS
}

pub(super) fn public() -> &'static [RelayUrl] {
    #[cfg(test)]
    if let Some(local) = private_relays::LOCAL.get() {
        return &local.public;
    }
    static URLS: LazyLock<Vec<RelayUrl>> = LazyLock::new(|| RelayMode::Default.relay_map().urls());
    &URLS
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", deny_unknown_fields)]
pub(super) enum Relay {
    #[serde(rename = "lalia")]
    Lalia {
        members: bool,
        // A temporary outage is never a preference or a peer-supplied URL.
        #[serde(skip)]
        public: bool,
    },
    #[serde(rename = "direct")]
    Disabled {},
    #[serde(rename = "automatic")]
    Fallback(Server),
    #[serde(rename = "relay-only")]
    Only(Server),
}

impl Default for Relay {
    fn default() -> Self {
        Self::Lalia {
            members: true,
            public: false,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Server {
    #[serde(deserialize_with = "saved_url")]
    url: RelayUrl,
    // Upgrade omitted values to on. Always write both choices explicitly:
    // older readers interpret omission as off.
    #[serde(default = "default_members")]
    members: bool,
}

fn default_members() -> bool {
    true
}

fn saved_url<'de, D: Deserializer<'de>>(de: D) -> std::result::Result<RelayUrl, D::Error> {
    Relay::parse_saved(&String::deserialize(de)?).map_err(serde::de::Error::custom)
}

impl Relay {
    pub(super) fn custom(&self) -> bool {
        matches!(self, Self::Fallback(_) | Self::Only(_))
    }

    pub(super) fn members(&self) -> bool {
        match self {
            Self::Lalia { members, .. } => *members,
            Self::Fallback(server) | Self::Only(server) => server.members,
            Self::Disabled {} => false,
        }
    }

    fn urls(&self) -> &[RelayUrl] {
        match self {
            Self::Lalia { public: false, .. } => operators(),
            Self::Lalia { public: true, .. } => public(),
            Self::Fallback(server) | Self::Only(server) => std::slice::from_ref(&server.url),
            Self::Disabled {} => &[],
        }
    }

    pub(super) fn configured(&self) -> Result<(Self, bool)> {
        let url = std::env::var_os("LALIA_RELAY");
        let only = std::env::var_os("LALIA_RELAY_ONLY");
        if url.is_none() && only.as_deref().is_none_or(|v| v == "0") {
            return Ok((self.clone(), false));
        }
        let mut launch = Self::new(url, only)?;
        if let Self::Lalia { members, .. } = self {
            if let Self::Only(server) | Self::Fallback(server) = &mut launch {
                server.members = *members;
            }
            return Ok((launch, true));
        }
        // A matching launcher constrains transport but never grants or
        // revokes permission to contact other members.
        if *self != launch
            && !matches!((self, &launch),
            (Self::Only(a), Self::Only(b)) | (Self::Fallback(a), Self::Fallback(b))
            if a.url == b.url)
        {
            return Err(
                "Launcher and saved relay disagree. Unset LALIA_RELAY and LALIA_RELAY_ONLY.".into(),
            );
        }
        Ok((self.clone(), true))
    }

    pub(super) fn selection(&self, args: &[OsString]) -> Result<Self> {
        let members = |flags: &[OsString]| -> Result<bool> {
            match flags {
                [] => Ok(matches!(self, Self::Disabled {}) || self.members()),
                [arg] if arg == "--members" => Ok(true),
                [arg] if arg == "--no-members" => Ok(false),
                _ => Err("expected --members or --no-members".into()),
            }
        };
        match args {
            [mode] if mode == "direct" => Ok(Self::Disabled {}),
            [mode, flags @ ..] if mode == "lalia" => Ok(Self::Lalia {
                members: members(flags)?,
                public: false,
            }),
            [mode, url, flags @ ..] if mode == "automatic" || mode == "relay-only" => {
                let url = Self::parse_saved(url.to_str().ok_or("expected HTTPS relay URL")?)?;
                let server = Server {
                    url,
                    members: members(flags)?,
                };
                Ok(if mode == "automatic" {
                    Self::Fallback(server)
                } else {
                    Self::Only(server)
                })
            }
            _ => Err("expected lalia, direct, automatic URL or relay-only URL".into()),
        }
    }

    // Do not silently dial a different host or path than the one reviewed.
    pub(super) fn parse_saved(text: &str) -> Result<RelayUrl> {
        let url = Self::parse_url(text)?;
        if url.as_str().len() > 32768
            || text.contains('@')
            || !(url.as_str() == text || url.as_str().strip_suffix('/') == Some(text))
        {
            return Err("use a canonical HTTPS relay URL".into());
        }
        Ok(url)
    }

    pub(super) fn new(value: Option<OsString>, only: Option<OsString>) -> Result<Self> {
        let only = match only {
            None => false,
            Some(flag) if flag == "0" => false,
            Some(flag) if flag == "1" => true,
            _ => return Err("LALIA_RELAY_ONLY must be 0 or 1".into()),
        };
        let Some(value) = value else {
            if only {
                return Err("LALIA_RELAY_ONLY=1 requires LALIA_RELAY".into());
            }
            return Ok(Self::Disabled {});
        };
        if value == "direct" && !only {
            return Ok(Self::Disabled {});
        }
        let url = Self::parse_url(value.to_str().ok_or("expected HTTPS relay URL")?)?;
        let server = Server {
            url,
            members: default_members(),
        };
        Ok(if only {
            Self::Only(server)
        } else {
            Self::Fallback(server)
        })
    }

    fn parse_url(text: &str) -> Result<RelayUrl> {
        const INVALID: &str =
            "expected an HTTPS Iroh relay URL without credentials, query or fragment";
        let host = text
            .strip_prefix("https://")
            .and_then(|rest| rest.split('/').next());
        if text.contains(char::is_whitespace)
            || text.contains(['\\', '?', '#'])
            || host.is_none_or(|host| host.is_empty() || host.contains('@'))
        {
            return Err(INVALID.into());
        }
        let url = text.parse::<RelayUrl>().map_err(|_| INVALID)?;
        lalia::invitation::validate_routes(std::iter::empty(), Some(&url), None)
            .map_err(|_| INVALID)?;
        Ok(url)
    }

    fn mode(&self) -> RelayMode {
        match self {
            Self::Lalia { .. } => RelayMode::custom(self.urls().iter().cloned()),
            Self::Fallback(server) => RelayMode::custom([server.url.clone()]),
            // Disable QUIC address discovery at the relay as well.
            Self::Only(server) => {
                RelayMode::Custom(RelayConfig::new(server.url.clone(), None).into())
            }
            Self::Disabled {} => RelayMode::Disabled,
        }
    }

    pub(super) fn builder(
        &self,
        bind: Option<SocketAddr>,
        ca: Option<OsString>,
    ) -> Result<Builder> {
        let mut builder = Endpoint::builder(presets::Minimal);
        if ca.is_some() && !self.custom() {
            return Err("LALIA_RELAY_CA requires a saved relay or LALIA_RELAY".into());
        }
        let Some(bind) = bind else {
            // A removed or damaged profile opens its archive offline.
            return Ok(builder
                .clear_ip_transports()
                .relay_mode(RelayMode::Disabled)
                .bind_addr("127.0.0.1:0")?);
        };
        if let Some(path) = ca {
            let bytes = fs::read(path).map_err(|e| format!("Cannot read LALIA_RELAY_CA: {e}"))?;
            builder =
                builder.ca_tls_config(CaTlsConfig::custom_roots([CertificateDer::from(bytes)]));
        }
        // Iroh's captive portal check would also probe plain HTTP on port 80.
        let mut report = NetReportConfig::default();
        report.captive_portal_check = false;
        let builder = builder.relay_mode(self.mode()).net_report_config(report);
        #[cfg(test)]
        if let Some(local) = private_relays::LOCAL.get() {
            return Ok(local.isolate(builder));
        }
        let builder = if matches!(self, Self::Lalia { .. }) {
            lookup::enable(builder)
        } else {
            builder
        };
        match self {
            Self::Disabled {} => Ok(builder.clear_ip_transports().bind_addr(bind)?),
            Self::Only(_) => Ok(builder.clear_ip_transports()),
            Self::Fallback(_) | Self::Lalia { .. } => {
                // Keep the advertised socket for direct traffic. A loopback bind
                // must not replace Iroh's default route for NAT traversal.
                let mut opts = BindOpts::default();
                if bind.ip().is_loopback() {
                    opts = opts.set_prefix_len(if bind.is_ipv4() { 8 } else { 128 });
                }
                Ok(builder.bind_addr_with_opts(bind, opts)?)
            }
        }
    }

    pub(super) fn via_relay(&self, id: EndpointId) -> EndpointAddr {
        self.urls()
            .iter()
            .cloned()
            .fold(EndpointAddr::new(id), EndpointAddr::with_relay_url)
    }

    pub(super) fn target(&self, id: EndpointId, addr: SocketAddr) -> EndpointAddr {
        let target = self.via_relay(id);
        if matches!(self, Self::Only(_)) {
            target
        } else {
            target.with_ip_addr(addr)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        existing_identity,
        network::{Directory, Notices, configure_fixture as configure},
    };

    const URL: &str = "https://127.0.0.1:8443/";

    #[tokio::test]
    async fn offline_archive_has_no_discovery_or_relay_service() -> Result<()> {
        let endpoint = Relay::default().builder(None, None)?.bind().await?;
        assert!(endpoint.address_lookup()?.is_empty());
        assert!(
            endpoint
                .bound_sockets()
                .iter()
                .all(|addr| addr.ip().is_loopback())
        );
        endpoint.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn relay_fallback_keeps_loopback_and_a_routable_udp_socket() -> Result<()> {
        let bind = Some("127.0.0.1:0".parse()?);
        let direct = Relay::Disabled {}.builder(bind, None)?.bind().await?;
        assert_eq!(direct.bound_sockets().len(), 1);
        assert!(direct.bound_sockets()[0].ip().is_loopback());
        direct.close().await;

        // Inspect UDP bindings without contacting a relay.
        let mixed = Relay::new(Some(URL.into()), None)?
            .builder(bind, None)?
            .clear_relay_transports()
            .bind()
            .await?;
        let sockets = mixed.bound_sockets();
        assert!(sockets.iter().any(|addr| addr.ip().is_loopback()));
        assert!(
            sockets
                .iter()
                .any(|addr| addr.is_ipv4() && addr.ip().is_unspecified())
        );
        mixed.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn relay_only_skips_udp_and_requires_a_valid_configured_ca() -> Result<()> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let url = format!("https://{}/", listener.local_addr()?);
        let only = Relay::new(Some(url.into()), Some("1".into()))?;
        let bind = Some("127.0.0.1:0".parse()?);
        let endpoint = only.builder(bind, None)?.bind().await?;
        assert!(endpoint.bound_sockets().is_empty());
        endpoint.close().await;

        let dir = tempfile::tempdir()?;
        let ca = dir.path().join("ca.der");
        assert!(only.builder(bind, Some(ca.clone().into())).is_err());
        fs::write(&ca, b"not a certificate")?;
        assert!(
            Relay::default()
                .builder(bind, Some(ca.clone().into()))
                .is_err()
        );
        assert!(matches!(
            only.builder(bind, Some(ca.into()))?.bind().await,
            Err(iroh::endpoint::BindError::InvalidCaRootConfig { .. })
        ));
        Ok(())
    }

    #[test]
    fn only_an_explicit_local_https_relay_can_be_enabled() {
        assert_eq!(Relay::new(None, None).unwrap().mode(), RelayMode::Disabled);
        assert!(Relay::new(None, Some("1".into())).is_err());
        assert!(Relay::new(Some(URL.into()), Some("yes".into())).is_err());
        for only in [None, Some("0".into()), Some("1".into())] {
            let map = Relay::new(Some(URL.into()), only)
                .unwrap()
                .mode()
                .relay_map();
            assert_eq!(map.len(), 1);
            assert!(map.contains(&URL.parse().unwrap()));
        }
        for invalid in [
            "",
            "http://127.0.0.1/",
            "https://",
            "https://127.0.0.1:0/",
            "https://user@127.0.0.1/",
            "https://127.0.0.1/?token",
            "https://127.0.0.1/#fragment",
            "https://127.0.0.1/\nhttps://127.0.0.2/",
        ] {
            assert!(Relay::new(Some(invalid.into()), None).is_err(), "{invalid}");
        }
    }

    #[test]
    fn legacy_relays_enable_members_and_edits_preserve_explicit_choices() -> Result<()> {
        for (extra, enabled) in [
            ("", true),
            (r#","members":false"#, false),
            (r#","members":true"#, true),
        ] {
            let saved: Relay =
                serde_json::from_str(&format!(r#"{{"mode":"automatic","url":"{URL}"{extra}}}"#))?;
            assert_eq!(saved.members(), enabled);
            let edited = saved.selection(&["relay-only".into(), "https://relay.test/".into()])?;
            let encoded = serde_json::to_value(&edited)?;
            assert_eq!(encoded["members"], enabled);
            let reopened: Relay = serde_json::from_value(encoded)?;
            assert_eq!(reopened.members(), enabled);
        }
        Ok(())
    }

    #[test]
    fn managed_maps_keep_the_public_relays_out_of_normal_routes() -> Result<()> {
        let local = Relay::default();
        let backup = Relay::Lalia {
            members: true,
            public: true,
        };
        let id = iroh::SecretKey::from_bytes(&[37; 32]).public();
        let addr = "127.0.0.1:48200".parse()?;
        let operators = ["https://relay1.wilk.dev/", "https://relay2.wilk.dev/"]
            .map(|url| url.parse::<RelayUrl>().unwrap());
        assert_eq!(local.urls(), operators);
        assert_eq!(local.mode().relay_map().urls::<Vec<_>>(), operators);
        assert_eq!(public().len(), 4);
        assert!(public().iter().all(|url| !operators.contains(url)));
        for mode in [&local, &backup] {
            let target = mode.target(id, addr);
            assert_eq!(target.ip_addrs().copied().collect::<Vec<_>>(), [addr]);
            assert_eq!(
                target.relay_urls().cloned().collect::<Vec<_>>(),
                mode.urls()
            );
            assert_eq!(mode.via_relay(id).ip_addrs().count(), 0);
            assert!(mode.members());
            assert_eq!(
                serde_json::to_value(mode)?,
                serde_json::json!({"mode":"lalia","members":true})
            );
        }
        assert!(Relay::new(Some("direct".into()), Some("1".into())).is_err());
        Ok(())
    }

    #[test]
    fn unrecognized_or_invalid_saved_modes_never_default_to_direct_udp() {
        // Iroh adds a final slash. The resulting URL must itself be
        // loadable, including when the original was exactly at the limit.
        let long = format!("{URL}{}", "a".repeat(32768 - URL.len()));
        assert!(Relay::parse_saved(&long).is_err());
        for bad in [
            r#"{"mode":"relay-only"}"#,
            r#"{"mode":"unknown","url":"https://relay.test/"}"#,
            r#"{"mode":"direct","future":"forbid_udp"}"#,
            r#"{"mode":"direct","members":true}"#,
            r#"{"mode":"lalia","members":true,"public":true}"#,
            r#"{"mode":"lalia","members":true,"url":"https://relay.test/"}"#,
            r#"{"mode":"automatic","url":"https://relay.test/","members":"true"}"#,
            r#"{"mode":"relay-only","url":"https://relay.test/","future":"disallow_members"}"#,
            r#"{"mode":"automatic","url":"http://relay.test/"}"#,
            r#"{"mode":"relay-only","url":"https://relay.test/?token"}"#,
        ] {
            assert!(serde_json::from_str::<Relay>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn relay_follows_exchanged_contacts_from_chat_to_removal() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("alice");
        let peer = tmp.path().join("bob");
        let pin = tmp.path().join("pin");
        configure(&dir, &["create".into(), "127.0.0.1:4511".into()])?;
        let local = existing_identity(&dir)?.public();
        let (directory, _) = Directory::load(&dir, local)?;
        fs::write(&pin, serde_json::to_vec(&directory.roster.pin())?)?;
        let addr = "127.0.0.1:4512";
        configure(&peer, &["request".into(), addr.into(), pin.into()])?;
        let remote = existing_identity(&peer)?.public();
        let request = peer.join("network.request");
        let mut forged: serde_json::Value = serde_json::from_slice(&fs::read(&request)?)?;
        forged["contact"]["relay"] = URL.into();
        let bad = tmp.path().join("bad");
        fs::write(&bad, serde_json::to_vec(&forged)?)?;
        assert!(configure(&dir, &["invite".into(), bad.into()]).is_err());
        configure(&dir, &["invite".into(), request.into()])?;

        let direct = Relay::new(None, None)?;
        let relay = Relay::new(Some(URL.into()), None)?;
        let only = Relay::new(Some(URL.into()), Some("1".into()))?;
        let ip = EndpointAddr::new(remote).with_ip_addr(addr.parse()?);
        let both = ip.clone().with_relay_url(URL.parse()?);
        let via = EndpointAddr::new(remote).with_relay_url(URL.parse()?);
        let (directory, _) = Directory::load(&dir, local)?;
        assert_eq!(directory.targets(local, &direct), std::slice::from_ref(&ip));
        assert_eq!(
            directory.targets(local, &relay),
            std::slice::from_ref(&both)
        );
        assert_eq!(directory.targets(local, &only), std::slice::from_ref(&via));
        assert!(directory.removed_targets(&relay).next().is_none());

        configure(&dir, &["remove".into(), remote.to_string().into()])?;
        let (directory, key) = Directory::load(&dir, local)?;
        assert!(directory.targets(local, &relay).is_empty());
        let mut notices = Notices::load(&dir, &directory, local, &key, &relay);
        assert_eq!(notices.targets(), [both]);
        notices.reconcile(&directory, local, &key, &only);
        assert_eq!(notices.targets(), [via]);
        notices.reconcile(&directory, local, &key, &direct);
        assert_eq!(notices.targets(), [ip]);
        for public in [false, true, false] {
            let managed = Relay::Lalia {
                members: true,
                public,
            };
            notices.switch_relays(&managed);
            assert_eq!(notices.targets(), [managed.target(remote, addr.parse()?)]);
        }
        Ok(())
    }
}
