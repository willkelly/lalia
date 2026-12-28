//! Let the recovery history interrupt House before SQLite closes the WAL.
pub(super) fn before_close(out: &mut impl std::io::Write) -> Result<(), String> {
    if std::env::var_os("LALIA_TEST_HOUSE_BEFORE_CLOSE").is_some() {
        super::tell(out, "signed removal before close")?;
        std::io::stdin()
            .read_line(&mut String::new())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
