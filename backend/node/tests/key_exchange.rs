//! Which key exchange two apps agree on.
//!
//! "New" is whatever the product's own builder offers, so a provider passed
//! by hand or a lost feature flag turns these tests red. "Old" is an app
//! before 0.0.5: the groups of ring alone, of which two such apps take
//! secp384r1. The real old programs run in the `versions` suite; here both
//! sides can be asked what they agreed on.
#[path = "support/partition.rs"]
#[allow(dead_code)]
mod partition;

use std::sync::Arc;

use iroh::endpoint::Connection;
use iroh::{Endpoint, SecretKey};
use lalia_node::link_io::key_exchange;
use lalia_node::sync::profile::endpoint_builder;
use noq_proto::rustls::NamedGroup;
use noq_proto::rustls::crypto::{CryptoProvider, ring};
use partition::Port;

const ALPN: &[u8] = b"lalia/test/key-exchange";
const HYBRID: NamedGroup = NamedGroup::X25519MLKEM768;

async fn app(port: &Arc<Port>, key: &SecretKey, old: bool) -> Endpoint {
    let mut builder = endpoint_builder(None)
        .secret_key(key.clone())
        .alpns(vec![ALPN.to_vec()]);
    if old {
        let kx_groups = ring::ALL_KX_GROUPS.to_vec();
        let new = Arc::unwrap_or_clone(iroh::tls::default_provider());
        builder = builder.crypto_provider(Arc::new(CryptoProvider { kx_groups, ..new }));
    }
    port.configure(builder).bind().await.unwrap()
}

/// The group that both ends name.
async fn agreed(client: &Endpoint, server: &Endpoint, to: &Port) -> NamedGroup {
    let addr = to.addr(server.id());
    let both: (Connection, Connection) =
        tokio::join!(async { client.connect(addr, ALPN).await.unwrap() }, async {
            server.accept().await.unwrap().await.unwrap()
        },);
    let group = key_exchange(&both.0).expect("a finished handshake has a group");
    assert_eq!(Some(group), key_exchange(&both.1));
    both.0.close(0u32.into(), b"done");
    both.1.closed().await;
    group
}

#[tokio::test]
async fn two_new_apps_agree_on_the_hybrid_group() {
    let (_, a, b) = partition::pair();
    let client = app(&a, &SecretKey::generate(), false).await;
    let server = app(&b, &SecretKey::generate(), false).await;
    let group = agreed(&client, &server, &b).await;
    assert_eq!(group, HYBRID, "two new apps fell back");
}

#[tokio::test]
async fn an_old_app_and_a_new_one_connect_both_ways() {
    for old_dials in [true, false] {
        let (_, a, b) = partition::pair();
        let client = app(&a, &SecretKey::generate(), old_dials).await;
        let server = app(&b, &SecretKey::generate(), !old_dials).await;
        // The second time the client remembers what this server chose.
        for _ in 0..2 {
            let group = agreed(&client, &server, &b).await;
            assert_ne!(group, HYBRID, "ring alone has no hybrid group");
        }
    }
}

/// The friend updates while our app goes on running and remembers the old
/// group for that device.
#[tokio::test]
async fn an_updated_app_is_not_held_on_the_old_group() {
    let (_, a, b) = partition::pair();
    let friend = SecretKey::generate();
    let client = app(&a, &SecretKey::generate(), false).await;
    let server = app(&b, &friend, true).await;
    assert_ne!(agreed(&client, &server, &b).await, HYBRID);
    server.close().await;
    let server = app(&b, &friend, false).await;
    let group = agreed(&client, &server, &b).await;
    assert_eq!(group, HYBRID, "the remembered group won");
}
