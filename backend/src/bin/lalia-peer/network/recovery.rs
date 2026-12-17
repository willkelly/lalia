//! Pin an offline code at sign-up without storing it or its private keys.
use super::*;
use lalia::recovery::Code;
use std::io::{IsTerminal, Write};

pub(super) fn generate() -> Result<()> {
    let code = Code::generate()?.encode();
    let mut out = io::stdout().lock();
    writeln!(out, "{}", code.as_str())?;
    out.flush()?;
    Ok(())
}

pub(super) fn read_code() -> Result<Code> {
    if io::stdin().is_terminal() {
        return Err("pipe the recovery code to stdin to avoid echo".into());
    }
    // 56 symbols, 13 separators, CRLF and one byte to detect excess input.
    let mut line = Zeroizing::new(Vec::with_capacity(72));
    io::stdin().lock().take(72).read_to_end(&mut line)?;
    let text = line
        .strip_suffix(b"\r\n")
        .or_else(|| line.strip_suffix(b"\n"))
        .unwrap_or(&line);
    let text = std::str::from_utf8(text).map_err(|_| "invalid recovery code")?;
    Ok(Code::parse(text)?)
}

pub(super) fn pin(
    account: Account,
    network: Id,
    root: &SigningKey,
    history: &lalia::hpke::Secret,
    code: Code,
) -> Result<Account> {
    // The final revision (and, for the founder, genesis) includes this wrap.
    let (salt, scope) = account.recovery_context(network).map_err(invalid)?;
    let keys = code.derive(salt, scope)?;
    let recipient = keys.recipient.public();
    let ciphertext = keys.wrap_checked(salt, scope, history)?;
    Ok(account
        .pin_recovery(network, root, &keys.signing, recipient, ciphertext)
        .map_err(invalid)?)
}

pub(super) fn context(roster: &Roster, account: Id) -> Result<(Id, Id)> {
    roster
        .recovery_context(&account)
        .ok_or_else(|| "missing recovery context".into())
}

pub(super) fn check(dir: &Path) -> Result<()> {
    let code = read_code()?;
    let local = existing_identity(dir)?.public();
    let (directory, _log, device) = Directory::open(dir, local)?;
    let account = directory.check_identity(local, &device)?.account;
    code.open_history(&directory.roster, account)?;
    Ok(())
}

pub(super) fn unlock(dir: &Path, code: Code) -> Result<()> {
    let local = existing_identity(dir)?.public();
    let (directory, mut log, device) = Directory::open(dir, local)?;
    let grant = directory.check_local(local, &device)?;
    let keys = code.open_history(&directory.roster, grant.account)?;
    log.checkpoint()?;
    rekey::install_history(dir, &keys)?;
    Ok(())
}
