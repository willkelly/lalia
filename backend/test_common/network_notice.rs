//! For tests with real sockets. A change of this machine's network makes iroh
//! bind all its ports anew, and many computers in one test do so at once. This
//! only says when it happened, for whoever reads a red run.
use std::sync::Once;
use std::time::{SystemTime, UNIX_EPOCH};

use n0_watcher::Watcher;
use netwatch::netmon::Monitor;

pub fn notice_network_changes() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        std::thread::spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let Ok(monitor) = Monitor::new().await else {
                    return eprintln!("network changes cannot be seen here");
                };
                let mut state = monitor.interface_state();
                let mut old = state.get();
                while let Ok(new) = state.updated().await {
                    if new.is_major_change(&old) {
                        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
                        eprintln!("network change seen at {} (Unix time)", now.as_secs());
                    }
                    old = new;
                }
            });
        });
    });
}
