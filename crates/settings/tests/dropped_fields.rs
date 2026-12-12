use std::fs;
use settings::{load, settings_path, LoadStatus};
use tempfile::tempdir;

#[test]
fn migration_reports_names_of_dropped_secret_fields_never_values() {
    let d = tempdir().unwrap();
    fs::write(
        settings_path(d.path()),
        r#"{"about_me":"hi","api_key":"sk-VALUE-A","providers":{"openai":{"token":"sk-VALUE-B"}}}"#,
    )
    .unwrap();
    let l = load(d.path()).unwrap();
    assert_eq!(l.status, LoadStatus::Migrated { from: 0 });
    let mut names = l.dropped_secret_fields.clone();
    names.sort();
    assert_eq!(names, vec!["api_key".to_string(), "providers.openai.token".to_string()]);
    let dbg = format!("{l:?}");
    assert!(!dbg.contains("sk-VALUE"));
}
