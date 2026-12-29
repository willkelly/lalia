pub(in crate::api) fn uncertain_notice(cleaned: bool) -> String {
    let check = "Check the list to see whether your change was saved.";
    if cleaned {
        format!("Cleaned up old entries. {check}")
    } else {
        check.into()
    }
}

#[test]
fn an_uncertain_save_reports_only_confirmed_cleanup() {
    assert_eq!(
        uncertain_notice(false),
        "Check the list to see whether your change was saved."
    );
    assert_eq!(
        uncertain_notice(true),
        "Cleaned up old entries. Check the list to see whether your change was saved."
    );
}
