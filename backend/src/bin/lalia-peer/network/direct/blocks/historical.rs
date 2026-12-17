//! Pinned-reader check at the old selection of a pending import. The
//! journal itself is empty so only the sealed witness can cause refusal.
use super::*;
use std::process::{Command, Stdio};

#[test]
#[ignore = "requires LALIA_PRE_IMPORT_PEER, a chained private reader before block imports"]
fn historical_reader_pauses_on_a_pending_import_without_replacing_the_head() -> Result<()> {
    let binary = std::env::var_os("LALIA_PRE_IMPORT_PEER").expect("LALIA_PRE_IMPORT_PEER");
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    configure_fixture(
        dir,
        &["create".into(), socket.local_addr()?.to_string().into()],
    )?;
    drop(socket);
    let (directory, key) = Directory::load(dir, existing_identity(dir)?.public())?;
    let anchor = seal::Key::direct_head(&key);
    let file = dir.join(chain::HEAD);
    let read = |data: &[u8]| -> Result<Value> {
        let sealed = anchor.seal_direct(directory.genesis(), data)?;
        fs::write(&file, &sealed)?;
        let (input, mut writer) = io::pipe()?;
        writeln!(writer, "{}", json!({"op":"snapshot","seq":1}))?;
        drop(writer);
        let result = Command::new(&binary)
            .arg(dir)
            .env("LALIA_RELAY", "direct")
            .stdin(Stdio::from(input))
            .output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read(&file)?, sealed);
        for line in result
            .stdout
            .split(|byte| *byte == b'\n')
            .filter(|l| !l.is_empty())
        {
            let value: Value = serde_json::from_slice(line)?;
            if value["seq"] == 1 {
                return Ok(value);
            }
        }
        Err("missing historical snapshot".into())
    };
    assert_eq!(read(&[0; 32])?["direct_messages"], true);
    for witness in [
        [b"block-import\0".as_slice(), &[0; 32], &[1; 32], &[2; 32]].concat(),
        [b"first-frame\0".as_slice(), &[1; 32]].concat(),
    ] {
        let paused = read(&witness)?;
        assert_eq!(paused["direct_state"], "damaged");
        assert_ne!(paused["direct_messages"], true);
    }
    Ok(())
}
