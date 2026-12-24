//! Asks a relay for admission like the app does, with a key that nobody has or
//! with the key of a seed from a test, and says what the relay answers.
//!   relay_probe https://relay1.wilk.dev [--seed HEX] [--root CERTIFICATE.der]
use iroh_relay::client::{ClientBuilder, ConnectError};
use iroh_relay::protos::handshake::Error;
use iroh_relay::tls::{CaTlsConfig, default_provider};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let relay: iroh::RelayUrl = args.next().ok_or("which relay?")?.parse()?;
    let mut key = iroh::SecretKey::generate();
    let mut trust = CaTlsConfig::default();
    while let Some(option) = args.next() {
        let value = args.next().ok_or("a value is missing")?;
        match option.as_str() {
            "--seed" => {
                let mut seed = [0; 32];
                hex::decode_to_slice(value, &mut seed)?;
                key = iroh::SecretKey::from_bytes(&seed);
            }
            "--root" => trust = trust.with_extra_roots([std::fs::read(value)?.into()]),
            _ => return Err(format!("unknown: {option}").into()),
        }
    }
    let device = key.public();
    let dns = iroh::dns::DnsResolver::default();
    let said = ClientBuilder::new(relay, key, dns)
        .tls_client_config(trust.client_config(default_provider())?)
        .connect()
        .await;
    let answer = match said {
        Ok(_) => "allowed",
        Err(ConnectError::Handshake {
            source: Error::ServerDeniedAuth { .. },
            ..
        }) => "denied",
        Err(error) => return Err(error.into()),
    };
    println!("{answer} {device}");
    Ok(())
}
