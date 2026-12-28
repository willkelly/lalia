//! Private pipe for bridge/move.py. One new random key per pack.
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use std::io::{self, Read, Write};

const LIMIT: usize = 1024 * 1024;
const DOMAIN: &[u8] = b"lalia/discord-bridge/pack";

pub(super) fn run(sealing: bool) -> Result<(), ()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut code = [0; 32];
    input.read_exact(&mut code).map_err(|_| ())?;
    let key = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &code).map_err(|_| ())?);
    let tag = CHACHA20_POLY1305.tag_len();
    let overhead = if sealing { 0 } else { tag };
    for number in 0_u64.. {
        let mut size = [0; 4];
        input.read_exact(&mut size).map_err(|_| ())?;
        let size = usize::try_from(u32::from_be_bytes(size)).map_err(|_| ())?;
        if !(overhead..=LIMIT + overhead).contains(&size) {
            return Err(());
        }
        let last = size == overhead;
        let mut nonce = [0; 12];
        nonce[0] = u8::from(last);
        nonce[4..].copy_from_slice(&number.to_be_bytes());
        let nonce = Nonce::assume_unique_for_key(nonce);
        let mut data = vec![0; size];
        input.read_exact(&mut data).map_err(|_| ())?;
        let answer: &[u8] = if sealing {
            key.seal_in_place_append_tag(nonce, Aad::from(DOMAIN), &mut data)
                .map_err(|_| ())?;
            data.as_slice()
        } else {
            key.open_in_place(nonce, Aad::from(DOMAIN), &mut data)
                .map_err(|_| ())?
        };
        output.write_all(answer).map_err(|_| ())?;
        // A separate byte reports success even for the empty end record.
        output.write_all(b".").map_err(|_| ())?;
        output.flush().map_err(|_| ())?;
        if last {
            return Ok(());
        }
    }
    Err(())
}
