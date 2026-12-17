use super::*;

#[test]
fn experimental_custody_databases_are_refused_without_removing_them() -> io::Result<()> {
    let secret = key(4);
    let scope = member(&secret);
    let tmp = private_dir()?;
    let dir = tmp.path();
    let id = create(dir, &scope)?;
    let candidate = reopen(dir, &scope, id)?;
    candidate
        .db
        .execute_batch(
            "CREATE TABLE spool_group(body BLOB); INSERT INTO spool_group VALUES(x'01');",
        )
        .map_err(sql)?;
    candidate.close()?;
    let before = fs::read(dir.join(DATABASE))?;
    let error = reopen(dir, &scope, id).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert!(error.to_string().contains("retired experimental build"));
    assert_eq!(fs::read(dir.join(DATABASE))?, before);
    Ok(())
}

#[test]
fn an_ordinary_profile_cannot_be_the_source_of_a_bulk_export() -> io::Result<()> {
    let secret = key(4);
    let scope = member(&secret);
    let tmp = private_dir()?;
    let dir = tmp.path();
    let id = create(dir, &scope)?;
    let candidate = reopen(dir, &scope, id)?;
    let db = &candidate.db;
    // The function exists on this provider. Reject even a prepared
    // call, before it could copy an FTS shadow or future table.
    assert!(
        db.prepare("SELECT 1 FROM pragma_function_list WHERE name='sqlcipher_export'")
            .map_err(sql)?
            .exists([])
            .map_err(sql)?
    );
    for statement in [
        "SELECT sqlcipher_export('copy')",
        "SELECT SQLCIPHER_EXPORT('copy', 'main')",
    ] {
        // SQLite reports a denied function as an SQL input error,
        // unlike a denied attachment (SQLITE_AUTH).
        let error = db.prepare(statement).unwrap_err();
        assert!(
            error.to_string().contains("not authorized to use function"),
            "{error}"
        );
    }
    for statement in [
        "ATTACH DATABASE ':memory:' AS copy",
        "ATTACH DATABASE ? AS copy KEY ?",
    ] {
        let error = db.prepare(statement).unwrap_err();
        assert_eq!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::AuthorizationForStatementDenied),
            "{statement}"
        );
    }
    let copy = dir.join("copy.db");
    let error = db
        .execute("VACUUM INTO ?", [copy.to_str().unwrap()])
        .unwrap_err();
    assert_eq!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::AuthorizationForStatementDenied)
    );
    assert!(!copy.try_exists()?);
    candidate.close()
}
