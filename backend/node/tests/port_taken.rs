//! Another program takes our port while a change of the network makes iroh
//! bind it again. An error there would end the endpoint for good. This test
//! belongs to our copy of netwatch and stays when the copy goes.
use std::net::{Ipv4Addr, SocketAddr, UdpSocket as Plain};
use std::sync::{Arc, Mutex};

use netwatch::{BindOptions, PreferredPorts, UdpSocket};

#[tokio::test]
async fn a_socket_whose_port_was_taken_gets_another_one() {
    steal(None).await;
}

#[tokio::test]
async fn a_stolen_port_moves_to_the_next_preferred_port() {
    let (low, a, b) = (10000..20000)
        .find_map(|p| {
            let bind = |n| Plain::bind((Ipv4Addr::LOCALHOST, n)).ok();
            Some((p, bind(p)?, bind(p + 1)?))
        })
        .unwrap();
    drop((a, b));
    steal(Some(low)).await;
}

#[tokio::test]
async fn a_network_change_returns_to_a_range_that_was_full() {
    let held = Plain::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = held.local_addr().unwrap();
    let p = addr.port();
    let opts = BindOptions::new().preferred_ports(PreferredPorts::new(p..=p, p).unwrap());
    let ours = UdpSocket::bind_with((Ipv4Addr::LOCALHOST, 0), opts).unwrap();
    assert_ne!(ours.local_addr().unwrap(), addr);
    drop(held);
    ours.rebind().unwrap();
    assert_eq!(ours.local_addr().unwrap(), addr);
}

async fn steal(low: Option<u16>) {
    let taken = Arc::new(Mutex::new(None));
    let take = Arc::new(Mutex::new(None::<SocketAddr>));
    let other = (taken.clone(), take.clone());
    // Runs when the old socket is gone and the new one has no port yet.
    let options = BindOptions::new().configure_socket(move |_, _| {
        if let Some(port) = other.1.lock().unwrap().take() {
            *other.0.lock().unwrap() = Some(Plain::bind(port)?);
        }
        Ok(())
    });
    let options = match low {
        Some(p) => options.preferred_ports(PreferredPorts::new(p..=p + 1, p).unwrap()),
        None => options,
    };
    let ours = UdpSocket::bind_with((Ipv4Addr::LOCALHOST, 0), options).unwrap();
    let before = ours.local_addr().unwrap();

    // With nobody else there it keeps its port, which peers know.
    ours.rebind().unwrap();
    assert_eq!(ours.local_addr().unwrap(), before);

    *take.lock().unwrap() = Some(before);
    ours.rebind().unwrap();
    assert!(taken.lock().unwrap().is_some());
    let after = ours.local_addr().unwrap();
    assert_eq!(after.ip(), before.ip());
    assert_ne!(after.port(), before.port());
    if let Some(p) = low {
        assert_eq!((before.port(), after.port()), (p, p + 1));
    }

    let peer = Plain::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    peer.send_to(b"hello", after).unwrap();
    let mut read = [0; 8];
    let (len, from) = ours.recv_from(&mut read).await.unwrap();
    assert_eq!(
        (&read[..len], from),
        (&b"hello"[..], peer.local_addr().unwrap())
    );

    // The next change keeps the new port, also when the old one is free again.
    drop(taken.lock().unwrap().take());
    ours.rebind().unwrap();
    assert_eq!(ours.local_addr().unwrap(), after);
}
