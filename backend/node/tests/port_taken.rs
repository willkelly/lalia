//! Another program takes our port while a change of the network makes iroh
//! bind it again. An error there would end the endpoint for good. This test
//! belongs to our copy of netwatch and stays when the copy goes.
use std::net::{Ipv4Addr, SocketAddr, UdpSocket as Plain};
use std::sync::{Arc, Mutex};

use netwatch::{BindOptions, UdpSocket};

#[tokio::test]
async fn a_socket_whose_port_was_taken_gets_another_one() {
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
