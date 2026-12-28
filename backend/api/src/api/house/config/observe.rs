//! A loopback signer and synthetic folders for isolated House trials.
use super::*;

pub(super) fn local(
    service: Option<&str>,
    port: NonZeroU16,
) -> Result<Option<(ServiceClient, Reach)>, String> {
    let Some(address) = service.and_then(|s| s.strip_prefix("http://127.0.0.1:")) else {
        return Ok(None);
    };
    let local = address
        .parse::<NonZeroU16>()
        .map_err(|_| invalid("service"))?;
    let client = ServiceClient::new(&format!("http://127.0.0.1:{local}"), PATIENCE)
        .map_err(|_| invalid("service"))?;
    let mut reach = profile::choose_reach(true, |name| match name {
        "LALIA_V2_PORT" => Some(port.to_string()),
        "LALIA_V2_PEER_PORTS" => std::env::var(name).ok(),
        _ => None,
    })
    .map_err(|_| invalid("port"))?;
    if let Reach::Local { port, peers } = &mut reach
        && std::env::var_os("LALIA_TEST_HOUSE_ANY_PORT").is_some()
    {
        if peers.iter().any(|peer| !peer.ip().is_loopback()) {
            return Err(invalid("port"));
        }
        *port = Some(0);
    }
    Ok(Some((client, reach)))
}

pub(super) fn stand_in(reach: &Reach, path: &Path) -> bool {
    matches!(reach, Reach::Local { .. })
        && path.metadata().is_ok_and(|m| m.permissions().readonly())
}
