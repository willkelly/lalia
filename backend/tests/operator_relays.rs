//! Post-installation check. Use only against the operator's own relays.
//! The disposable endpoint must never appear on either allowlist.
use iroh::{
    Endpoint, RelayMode, RelayUrl, Watcher,
    endpoint::{NetReportConfig, presets},
};

#[tokio::test]
#[ignore = "requires Internet access and both operator relays"]
async fn both_operator_relays_offer_qad_and_refuse_an_unlisted_device() {
    for url in ["https://relay1.wilk.dev/", "https://relay2.wilk.dev/"] {
        let url: RelayUrl = url.parse().unwrap();
        let mut report = NetReportConfig::default();
        report.captive_portal_check = false;
        let endpoint = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::custom([url.clone()]))
            .net_report_config(report)
            .bind()
            .await
            .unwrap();
        let mut statuses = endpoint.home_relay_status();
        let mut reports = endpoint.net_report();
        let report = reports.initialized().await;
        assert!(report.has_udp(), "no QUIC address discovery via {url}");
        loop {
            if let Some(home) = statuses.get().iter().find(|home| home.url() == &url) {
                assert!(!home.is_connected(), "open relay at {url}");
                if home.auth_denied_reason().is_some() {
                    break;
                }
                assert!(
                    home.last_error().is_none(),
                    "expected explicit denial from {url}"
                );
            }
            statuses.updated().await.unwrap();
        }
        endpoint.close().await;
    }
}
