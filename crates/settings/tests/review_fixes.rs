//! Review round 1 regression tests. Each one fails on the first T2 commit.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use contracts::{ProviderId, Settings};
use secrets::{MemorySecretStore, SecretKey, SecretStore, SecretString};
use settings::{delete_all, load, save, settings_path, LoadStatus};
use tempfile::tempdir;

fn all_files(p: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(p).unwrap().flatten() {
        if e.path().is_dir() {
            all_files(&e.path(), out);
        } else {
            out.push(e.path());
        }
    }
}

fn dir_text(p: &Path) -> String {
    let mut files = vec![];
    all_files(p, &mut files);
    files.iter().map(|f| String::from_utf8_lossy(&fs::read(f).unwrap()).into_owned()).collect::<Vec<_>>().join("\n")
}

fn count_prefix(p: &Path, prefix: &str) -> usize {
    fs::read_dir(p).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(prefix)).count()
}

#[test]
fn concurrent_saves_never_produce_an_invalid_file() {
    let d = tempdir().unwrap();
    let dir = Arc::new(d.path().to_path_buf());
    save(&dir, &Settings::default()).unwrap();
    let handles: Vec<_> = (0..4)
        .map(|t| {
            let dir = dir.clone();
            std::thread::spawn(move || {
                let mut problems = vec![];
                for i in 0..200 {
                    let s = Settings { about_me: format!("thread {t} round {i} {}", "x".repeat(2000)), ..Settings::default() };
                    if let Err(e) = save(&dir, &s) {
                        problems.push(format!("save failed: {e}"));
                    }
                    match load(&dir) {
                        Ok(l) if matches!(l.status, LoadStatus::Loaded) => {}
                        Ok(l) => problems.push(format!("load status {:?}", l.status)),
                        Err(e) => problems.push(format!("load error {e}")),
                    }
                }
                problems
            })
        })
        .collect();
    let problems: Vec<String> = handles.into_iter().flat_map(|h| h.join().unwrap()).collect();
    assert!(problems.is_empty(), "{} problems, first: {:?}", problems.len(), problems.first());
    assert_eq!(load(&dir).unwrap().status, LoadStatus::Loaded);
    let mut files = vec![];
    all_files(&dir, &mut files);
    assert_eq!(files.len(), 1, "stray files: {files:?}");
}

#[test]
fn corrupt_backup_never_keeps_a_legacy_key() {
    let d = tempdir().unwrap();
    fs::write(
        settings_path(d.path()),
        r#"{"schema_version":1,"level":42,"api_key":"sk-LEGACY-1","nested":{"openai_token":"sk-LEGACY-2"}}"#,
    )
    .unwrap();
    let l = load(d.path()).unwrap();
    assert!(matches!(l.status, LoadStatus::RecoveredFromCorrupt { backup: Some(_) }));
    assert!(!dir_text(d.path()).contains("sk-LEGACY"), "key left on disk");
}

#[test]
fn newer_backup_never_keeps_a_key() {
    let d = tempdir().unwrap();
    fs::write(
        settings_path(d.path()),
        r#"{"schema_version":99,"about_me":"f","creds":{"api_key":"sk-LEGACY-4"}}"#,
    )
    .unwrap();
    let l = load(d.path()).unwrap();
    assert!(matches!(l.status, LoadStatus::FromNewerVersion { backup: Some(_), .. }));
    // The newer file itself stays as the newer app wrote it; only the backup is checked.
    let mut files = vec![];
    all_files(d.path(), &mut files);
    for f in files {
        if f.file_name().unwrap().to_string_lossy().contains("newer-") {
            assert!(!fs::read_to_string(&f).unwrap().contains("sk-LEGACY-4"));
        }
    }
}

#[test]
fn unparseable_backup_with_key_shape_is_withheld() {
    let d = tempdir().unwrap();
    fs::write(settings_path(d.path()), r#"{broken "x":"sk-LEGACY-3" AIzaSyABCDEFG"#).unwrap();
    let l = load(d.path()).unwrap();
    assert!(matches!(l.status, LoadStatus::RecoveredFromCorrupt { .. }));
    let text = dir_text(d.path());
    assert!(!text.contains("sk-LEGACY-3") && !text.contains("AIzaSy"));
}

#[test]
fn unparseable_backup_without_key_shape_keeps_bytes() {
    let d = tempdir().unwrap();
    fs::write(settings_path(d.path()), "{not json at all").unwrap();
    let LoadStatus::RecoveredFromCorrupt { backup: Some(b) } = load(d.path()).unwrap().status else { panic!() };
    assert_eq!(fs::read_to_string(b).unwrap(), "{not json at all");
}

#[cfg(unix)]
#[test]
fn backup_does_not_follow_a_dangling_symlink() {
    let d = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let target = outside.path().join("victim");
    std::os::unix::fs::symlink(&target, d.path().join("settings.json.corrupt-1")).unwrap();
    fs::write(settings_path(d.path()), "{broken").unwrap();
    let l = load(d.path()).unwrap();
    assert!(!target.exists(), "backup was written through the symlink");
    let LoadStatus::RecoveredFromCorrupt { backup: Some(b) } = l.status else { panic!("no backup") };
    assert_eq!(b.file_name().unwrap(), "settings.json.corrupt-2");
}

#[test]
fn repeated_loads_of_same_content_make_one_backup() {
    let d = tempdir().unwrap();
    for _ in 0..5 {
        fs::write(settings_path(d.path()), "{same garbage").unwrap();
        load(d.path()).unwrap();
    }
    assert_eq!(count_prefix(d.path(), "settings.json.corrupt-"), 1);

    let n = tempdir().unwrap();
    fs::write(settings_path(n.path()), r#"{"schema_version":99}"#).unwrap();
    for _ in 0..5 {
        load(n.path()).unwrap();
    }
    assert_eq!(count_prefix(n.path(), "settings.json.newer-"), 1);
}

#[test]
fn valid_file_over_one_mib_loads_intact() {
    // A file save() wrote, 1.1 MB: must not be treated as corrupt. Written by hand because
    // save() will refuse such an about_me after the limits exist; the file shape is the same.
    let d = tempdir().unwrap();
    let text = "A".repeat(1_100_000);
    fs::write(settings_path(d.path()), format!(r#"{{"schema_version":1,"about_me":"{text}"}}"#)).unwrap();
    let l = load(d.path()).unwrap();
    assert_eq!(l.status, LoadStatus::Loaded, "{:?}", l.status);
    assert_eq!(l.settings.about_me.len(), 1_100_000);
}

#[test]
fn file_over_the_cap_is_an_error_and_left_untouched() {
    let d = tempdir().unwrap();
    let path = settings_path(d.path());
    let f = fs::File::create(&path).unwrap();
    f.set_len(17 * 1024 * 1024).unwrap(); // sparse, cheap
    drop(f);
    assert!(load(d.path()).is_err());
    let mut files = vec![];
    all_files(d.path(), &mut files);
    assert_eq!(files, vec![path.clone()], "no backup, no replacement");
    assert_eq!(fs::metadata(&path).unwrap().len(), 17 * 1024 * 1024);
}

#[test]
fn save_refuses_values_that_could_exceed_the_cap() {
    use contracts::{BlockAction, BlockRule, LanguageMode};
    let d = tempdir().unwrap();
    let too_long = Settings { about_me: "x".repeat(20_001), ..Settings::default() };
    assert!(save(d.path(), &too_long).is_err());
    let at_limit = Settings { about_me: "x".repeat(20_000), ..Settings::default() };
    save(d.path(), &at_limit).unwrap();
    let rule = BlockRule { pattern: "p".into(), action: BlockAction::Never };
    let many = Settings { block_rules: vec![rule; 1001], ..Settings::default() };
    assert!(save(d.path(), &many).is_err());
    let long_rule = BlockRule { pattern: "p".repeat(501), action: BlockAction::Never };
    assert!(save(d.path(), &Settings { block_rules: vec![long_rule], ..Settings::default() }).is_err());
    assert!(save(d.path(), &Settings { hotkey: "k".repeat(101), ..Settings::default() }).is_err());
    assert!(save(d.path(), &Settings { language_mode: LanguageMode::Always("l".repeat(65)), ..Settings::default() }).is_err());
    // The refused saves left the last good file in place.
    assert_eq!(load(d.path()).unwrap().settings, at_limit);
}

#[test]
fn worst_case_allowed_settings_stay_far_below_the_cap() {
    use contracts::{BlockAction, BlockRule};
    let d = tempdir().unwrap();
    // A control character escapes to 6 bytes in JSON: the worst case per character.
    let rules = vec![BlockRule { pattern: "\u{1}".repeat(500), action: BlockAction::Never }; 1000];
    let s = Settings { about_me: "\u{1}".repeat(20_000), block_rules: rules, ..Settings::default() };
    save(d.path(), &s).unwrap();
    let len = fs::metadata(settings_path(d.path())).unwrap().len();
    assert!(len < 8 * 1024 * 1024, "worst case file is {len} bytes");
    assert_eq!(load(d.path()).unwrap().status, LoadStatus::Loaded);
}

#[test]
fn withheld_note_has_length_only() {
    let d = tempdir().unwrap();
    fs::write(settings_path(d.path()), r#"{broken "x":"sk-LEGACY-3" AIzaSyABCDEFG"#).unwrap();
    load(d.path()).unwrap();
    let text = dir_text(d.path());
    assert!(text.contains("length="));
    assert!(!text.contains("hash"), "{text}");
}

#[test]
fn unknown_field_with_key_shape_never_reaches_the_written_file() {
    let d = tempdir().unwrap();
    fs::write(
        settings_path(d.path()),
        r#"{"schema_version":1,"telemetry":{"note":"sk-LEAK-UNKNOWN"},"about_me":"x"}"#,
    )
    .unwrap();
    let l = load(d.path()).unwrap();
    save(d.path(), &l.settings).unwrap();
    assert!(!dir_text(d.path()).contains("sk-LEAK-UNKNOWN"));
}

#[test]
fn about_me_text_is_not_policed() {
    // Documented: free text is the user's. A key typed here is kept.
    let d = tempdir().unwrap();
    let s = Settings { about_me: "my key is sk-user-typed".into(), ..Settings::default() };
    save(d.path(), &s).unwrap();
    assert_eq!(load(d.path()).unwrap().settings.about_me, "my key is sk-user-typed");
}

#[test]
fn delete_all_removes_real_leftovers_and_only_ours() {
    let d = tempdir().unwrap();
    let store = MemorySecretStore::new();
    store.set(&SecretKey::new(ProviderId::OpenAI, "api_key").unwrap(), &SecretString::new("SEEDED-SECRET")).unwrap();
    save(d.path(), &Settings::default()).unwrap();
    fs::write(d.path().join("settings.json.corrupt-1"), "SEEDED-SECRET").unwrap();
    fs::write(d.path().join("settings.json.newer-7"), "SEEDED-SECRET").unwrap();
    fs::write(d.path().join("settings.json.4242-3.tmp"), "SEEDED-SECRET").unwrap();
    fs::create_dir_all(d.path().join("history").join("sub")).unwrap();
    fs::write(d.path().join("history").join("sub").join("c.bin"), "SEEDED-SECRET").unwrap();
    // Not ours: must survive.
    fs::write(d.path().join("notes.tmp"), "mine").unwrap();
    fs::write(d.path().join("settings.json.corrupt-1.bak"), "mine").unwrap();
    fs::write(d.path().join("settings.json.corrupt-abc"), "mine").unwrap();

    let mut before = vec![];
    all_files(d.path(), &mut before);
    assert!(before.len() >= 8, "seed failed: {before:?}");

    let report = delete_all(d.path(), &store).unwrap();

    let mut after = vec![];
    all_files(d.path(), &mut after);
    let mut left: Vec<String> = after.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, vec!["notes.tmp", "settings.json.corrupt-1.bak", "settings.json.corrupt-abc"]);
    assert_eq!(report.leftovers.len(), 3);
    assert!(!dir_text(d.path()).contains("SEEDED-SECRET"));
    assert!(store.is_empty());
}
