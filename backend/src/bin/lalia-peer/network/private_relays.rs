//! A single managed peer in its own test process. Only the relay maps,
//! trust root and transports are fixtures; Iroh must report the outage.
use super::{Builder, CaTlsConfig, CertificateDer, RelayUrl, Result};
use iroh::address_lookup::{AddressLookup, EndpointData};
use std::{
    env, fs,
    sync::{Arc, Mutex, OnceLock},
};

pub(super) static LOCAL: OnceLock<Local> = OnceLock::new();

pub(super) struct Local {
    pub(super) operators: [RelayUrl; 2],
    pub(super) public: [RelayUrl; 1],
    ca: CertificateDer<'static>,
    home: Arc<Home>,
}

impl Local {
    pub(super) fn isolate(&self, builder: Builder) -> Builder {
        builder
            .clear_ip_transports()
            .ca_tls_config(CaTlsConfig::custom_roots([self.ca.clone()]))
            .address_lookup(self.home.clone())
    }
}

// Observe the advertised home without publishing or resolving any address.
#[derive(Debug, Default)]
struct Home(Mutex<Option<RelayUrl>>);

impl AddressLookup for Home {
    fn publish(&self, data: &EndpointData) {
        if let Some(url) = data.relay_urls().next() {
            *self.0.lock().unwrap() = Some(url.clone());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "subprocess of pairing::managed_member_relays in tool/test-member-relay.py"]
async fn driver() -> Result<()> {
    let fallback = match env::var("LALIA_TEST_RELAY_ROLE")?.as_str() {
        "operator" => false,
        "fallback" => true,
        _ => return Err("unknown test relay role".into()),
    };
    let url = |port| format!("https://127.0.0.1:{port}/").parse().unwrap();
    // Only 48443 and 48444 have listeners in the private namespace.
    let local = Local {
        operators: [url(if fallback { 48445 } else { 48443 }), url(48446)],
        public: [url(48444)],
        ca: fs::read(env::var("LALIA_TEST_RELAY_CA")?)?.into(),
        home: Arc::default(),
    };
    let home = local.home.clone();
    assert!(LOCAL.set(local).is_ok());
    crate::network::run(&env::current_dir()?).await?;
    let expected = url(if fallback { 48444 } else { 48443 });
    assert_eq!(*home.0.lock().unwrap(), Some(expected));
    Ok(())
}
