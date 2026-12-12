use super::*;
use contracts::{Role, Stage};
use secrets::MemorySecretStore;
use std::thread;
use tempfile::tempdir;

fn cipher(k: u64) -> Arc<dyn Cipher> {
    Arc::new(FakeCipher::new(k))
}

fn turns(q: &str, a: &str) -> Vec<Turn> {
    vec![
        Turn { role: Role::User, stage: Stage::One, text: q.into() },
        Turn { role: Role::Assistant, stage: Stage::One, text: a.into() },
    ]
}

fn conv(q: &str, a: &str) -> NewConversation {
    NewConversation::new(ProviderId::Anthropic, "he", Level::HighSchool, turns(q, a))
}

fn all_files(root: &Path) -> Vec<PathBuf> {
    fn walk(p: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(rd) = fs::read_dir(p) {
            for e in rd.flatten() {
                if e.path().is_dir() {
                    walk(&e.path(), out);
                } else {
                    out.push(e.path());
                }
            }
        }
    }
    let mut v = vec![];
    walk(root, &mut v);
    v
}

fn any_file_contains(root: &Path, needle: &[u8]) -> bool {
    all_files(root).iter().any(|f| fs::read(f).unwrap().windows(needle.len()).any(|w| w == needle))
}

fn id_of(s: Saved) -> String {
    match s {
        Saved::Stored(id) => id,
        Saved::NotStored => panic!("expected Stored"),
    }
}

#[test]
fn round_trip_encrypted() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    let mut c = conv("what is entropy", "a measure of disorder");
    c.selected_text = Some("entropy".into());
    let id = id_of(h.save(c).unwrap());
    let got = h.get(&id).unwrap().unwrap();
    assert_eq!(got.id, id);
    assert_eq!(got.turns, turns("what is entropy", "a measure of disorder"));
    assert_eq!(got.provider, ProviderId::Anthropic);
    assert_eq!(got.level, Level::HighSchool);
    assert_eq!(got.language, "he");
    assert_eq!(got.selected_text.as_deref(), Some("entropy"));
    let l = h.list().unwrap();
    assert_eq!(l.items.len(), 1);
    assert_eq!(l.items[0].preview, "what is entropy");
    assert_eq!(l.items[0].turn_count, 2);
    assert!(l.skipped.is_empty());
    // a second store (new process) with the same key reads it
    let h2 = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    assert_eq!(h2.get(&id).unwrap().unwrap().turns.len(), 2);
}

#[test]
fn selected_text_not_stored_by_default() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    let id = id_of(h.save(conv("q", "a")).unwrap());
    assert_eq!(h.get(&id).unwrap().unwrap().selected_text, None);
}

#[test]
fn files_on_disk_hold_no_plaintext() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    h.save(conv("PLAINMARKER-question", "PLAINMARKER-answer")).unwrap();
    assert!(!all_files(d.path()).is_empty());
    assert!(!any_file_contains(d.path(), b"PLAINMARKER"));
}

#[test]
fn off_stores_nothing_and_returns_empty() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Off, d.path(), cipher(7));
    assert_eq!(h.save(conv("q", "a")).unwrap(), Saved::NotStored);
    assert!(h.list().unwrap().items.is_empty());
    assert_eq!(h.get("0123456789abcdef0123456789ab").unwrap(), None);
    assert!(!h.delete("0123456789abcdef0123456789ab").unwrap());
    assert!(all_files(d.path()).is_empty());
    assert!(fs::read_dir(d.path()).unwrap().next().is_none(), "Off must not even create the folder");
}

#[test]
fn off_ignores_files_left_by_an_earlier_mode_but_delete_all_removes_them() {
    let d = tempdir().unwrap();
    let on = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    on.save(conv("q", "a")).unwrap();
    let off = HistoryStore::new(HistoryMode::Off, d.path(), cipher(7));
    assert!(off.list().unwrap().items.is_empty());
    let r = off.delete_all().unwrap();
    assert_eq!(r.removed, 1);
    assert!(all_files(d.path()).is_empty());
}

#[test]
fn keep_nothing_is_memory_only_and_clear_forgets() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::KeepNothing, d.path(), cipher(7));
    let id = id_of(h.save(conv("MEMMARKER", "x")).unwrap());
    assert_eq!(h.get(&id).unwrap().unwrap().turns[0].text, "MEMMARKER");
    assert_eq!(h.list().unwrap().items.len(), 1);
    assert!(fs::read_dir(d.path()).unwrap().next().is_none(), "no files, no folder");
    h.clear();
    assert!(h.list().unwrap().items.is_empty());
    assert_eq!(h.get(&id).unwrap(), None);
    assert!(fs::read_dir(d.path()).unwrap().next().is_none());
}

#[test]
fn keep_nothing_dies_with_the_store() {
    let d = tempdir().unwrap();
    {
        let h = HistoryStore::new(HistoryMode::KeepNothing, d.path(), cipher(7));
        h.save(conv("q", "a")).unwrap();
    }
    let h2 = HistoryStore::new(HistoryMode::KeepNothing, d.path(), cipher(7));
    assert!(h2.list().unwrap().items.is_empty());
}

#[test]
fn attachment_bytes_never_reach_the_disk() {
    // The caller holds a screenshot while the conversation runs. The store has no field for it.
    let screenshot: Vec<u8> = b"\x89PNG\r\n\x1a\nSCREENSHOT-BYTES-0123456789".to_vec();
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    let id = id_of(h.save(conv("what is in this picture", "a cat")).unwrap());
    assert!(screenshot.len() > 8); // held by the caller only; the store API cannot take it
    assert!(!any_file_contains(d.path(), b"SCREENSHOT-BYTES"));
    assert!(!any_file_contains(d.path(), b"PNG"));
    // and the stored JSON has only the known fields
    let c = h.get(&id).unwrap().unwrap();
    let json = serde_json::to_value(&c).unwrap();
    let mut keys: Vec<&str> = json.as_object().unwrap().keys().map(|s| s.as_str()).collect();
    keys.sort();
    assert_eq!(keys, ["created_unix", "id", "language", "level", "provider", "selected_text", "turns"]);
}

#[test]
fn delete_one_and_delete_all() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    let a = id_of(h.save(conv("a", "1")).unwrap());
    let b = id_of(h.save(conv("b", "2")).unwrap());
    assert!(h.delete(&a).unwrap());
    assert!(!h.delete(&a).unwrap());
    assert_eq!(h.get(&a).unwrap(), None);
    assert!(h.get(&b).unwrap().is_some());
    let r = h.delete_all().unwrap();
    assert_eq!(r.removed, 1);
    assert!(h.list().unwrap().items.is_empty());
    // folder stays, empty
    assert!(h.history_dir().is_dir());
    assert!(fs::read_dir(h.history_dir()).unwrap().next().is_none());
    // idempotent, and fine when the folder never existed
    h.delete_all().unwrap();
    let d2 = tempdir().unwrap();
    HistoryStore::new(HistoryMode::Encrypted, d2.path(), cipher(7)).delete_all().unwrap();
}

#[test]
fn delete_all_reports_foreign_files_and_keeps_them() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    h.save(conv("a", "1")).unwrap();
    fs::write(h.history_dir().join("notes.txt"), "mine").unwrap();
    fs::write(h.history_dir().join(format!(".{SOME_ID}.1.2.tmp")), "half").unwrap();
    let r = h.delete_all().unwrap();
    assert_eq!(r.removed, 2); // the entry and the stale temp file
    assert_eq!(r.leftovers.len(), 1);
    assert!(h.history_dir().join("notes.txt").exists());
}

#[test]
fn layout_is_compatible_with_settings_delete_all() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    h.save(conv("SECRETQ", "SECRETA")).unwrap();
    h.save(conv("q2", "a2")).unwrap();
    let store = MemorySecretStore::new();
    let report = settings::delete_all(d.path(), &store).unwrap();
    assert!(report.leftovers.is_empty());
    assert!(all_files(d.path()).is_empty());
    assert!(fs::read_dir(d.path()).unwrap().next().is_none(), "history folder removed whole");
    // the store keeps working afterwards
    assert!(h.list().unwrap().items.is_empty());
    h.save(conv("again", "ok")).unwrap();
    assert_eq!(h.list().unwrap().items.len(), 1);
}

#[test]
fn corrupt_entries_are_skipped_reported_and_never_deleted() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    let good = id_of(h.save(conv("good", "fine")).unwrap());
    let dir = h.history_dir().to_path_buf();
    let bad_header = "00000000000000000000000000aa";
    let bad_body = "00000000000000000000000000bb";
    let truncated = "00000000000000000000000000cc";
    fs::write(entry_path(&dir, bad_header), b"garbage that is not ours").unwrap();
    // valid header and cipher, but not JSON
    let mut f = MAGIC.to_vec();
    f.extend(FakeCipher::new(7).encrypt(b"not json {{{").unwrap());
    fs::write(entry_path(&dir, bad_body), &f).unwrap();
    // a good file cut in half
    let full = fs::read(entry_path(&dir, &good)).unwrap();
    fs::write(entry_path(&dir, truncated), &full[..full.len() / 2]).unwrap();

    let l = h.list().unwrap();
    assert_eq!(l.items.len(), 1);
    assert_eq!(l.items[0].id, good);
    assert_eq!(l.skipped.len(), 3, "{:?}", l.skipped);
    let reason = |name: &str| l.skipped.iter().find(|s| s.file.starts_with(name)).unwrap().reason.clone();
    assert_eq!(reason(bad_header), SkipReason::BadHeader);
    assert_eq!(reason(bad_body), SkipReason::BadContent);
    // a truncated file fails at the cipher or at the JSON step; either is a valid report
    assert!(matches!(reason(truncated), SkipReason::Undecryptable | SkipReason::BadContent));
    // never deleted
    for id in [bad_header, bad_body, truncated] {
        assert!(entry_path(&dir, id).exists());
    }
    // get on a damaged entry is an error, not a silent None
    assert!(matches!(h.get(bad_header), Err(HistoryError::CorruptEntry { .. })));
    // a damaged id is also removable by the user
    assert!(h.delete(bad_header).unwrap());
}

#[test]
fn wrong_key_fails_cleanly_without_plaintext_in_errors() {
    let d = tempdir().unwrap();
    let writer = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    let id = id_of(writer.save(conv("TOPSECRET-question", "TOPSECRET-answer")).unwrap());
    let reader = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(8));
    let err = reader.get(&id).unwrap_err();
    for text in [format!("{err}"), format!("{err:?}")] {
        assert!(!text.contains("TOPSECRET"), "{text}");
    }
    assert!(matches!(err, HistoryError::CorruptEntry { reason: SkipReason::Undecryptable, .. }));
    let l = reader.list().unwrap();
    assert!(l.items.is_empty());
    assert_eq!(l.skipped.len(), 1);
    assert_eq!(l.skipped[0].reason, SkipReason::Undecryptable);
    assert!(entry_path(reader.history_dir(), &id).exists(), "file untouched");
    // the right key still reads it
    assert!(writer.get(&id).unwrap().is_some());
}

#[test]
fn bad_ids_are_rejected_and_cannot_escape_the_folder() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    fs::write(d.path().join("outside.she"), "x").unwrap();
    for bad in ["", "../outside", "..", "a/b", "0123456789abcdef0123456789aB", "0123456789abcdef0123456789a", "0123456789abcdef0123456789abc"] {
        assert!(matches!(h.get(bad), Err(HistoryError::InvalidId)), "{bad:?}");
        assert!(matches!(h.delete(bad), Err(HistoryError::InvalidId)), "{bad:?}");
    }
    assert!(d.path().join("outside.she").exists());
}

#[test]
fn per_entry_limit_is_an_error_not_silent_loss() {
    let d = tempdir().unwrap();
    for mode in [HistoryMode::Encrypted, HistoryMode::KeepNothing] {
        let h = HistoryStore::new(mode, d.path(), cipher(7));
        let big = "x".repeat(MAX_ENTRY_BYTES);
        let e = h.save(conv(&big, "a")).unwrap_err();
        assert!(matches!(e, HistoryError::EntryTooLarge { .. }), "{e}");
        assert!(!format!("{e}").contains("xxxx"));
        assert!(h.list().unwrap().items.is_empty());
    }
    assert!(all_files(d.path()).is_empty());
}

#[test]
fn entry_count_limit_is_an_error() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::KeepNothing, d.path(), cipher(7));
    for _ in 0..MAX_ENTRIES {
        h.save(conv("q", "a")).unwrap();
    }
    assert!(matches!(h.save(conv("q", "a")), Err(HistoryError::HistoryFull { .. })));
    assert_eq!(h.list().unwrap().items.len(), MAX_ENTRIES);
}

#[test]
fn total_size_limit_is_an_error() {
    // Fill the folder with one oversized-but-ours file by planting entries; real limit is 64 MiB,
    // so plant sparse-sized files cheaply: 64 files of 1 MiB.
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    h.save(conv("seed", "x")).unwrap();
    for i in 0..64u32 {
        let id = format!("{:028x}", 0xAB00_0000u32 + i);
        fs::write(entry_path(h.history_dir(), &id), vec![0u8; 1024 * 1024]).unwrap();
    }
    let e = h.save(conv("q", "a")).unwrap_err();
    assert!(matches!(e, HistoryError::HistoryFull { .. }), "{e}");
    // after the user deletes one, saving works again
    assert!(h.delete(&format!("{:028x}", 0xAB00_0000u32)).unwrap());
    h.save(conv("q", "a")).unwrap();
}

#[test]
fn concurrent_writes_from_four_threads() {
    let d = tempdir().unwrap();
    let h = Arc::new(HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7)));
    let handles: Vec<_> = (0..4)
        .map(|t| {
            let h = Arc::clone(&h);
            thread::spawn(move || {
                (0..25).map(|i| id_of(h.save(conv(&format!("t{t}-q{i}"), "a")).unwrap())).collect::<Vec<_>>()
            })
        })
        .collect();
    let mut ids: Vec<String> = handles.into_iter().flat_map(|j| j.join().unwrap()).collect();
    assert_eq!(ids.len(), 100);
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 100, "ids must be unique");
    let l = h.list().unwrap();
    assert_eq!(l.items.len(), 100);
    assert!(l.skipped.is_empty());
    let names: Vec<String> = fs::read_dir(h.history_dir()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(names.iter().all(|n| n.ends_with(".she")), "temp files left: {names:?}");
    for id in &ids {
        assert!(h.get(id).unwrap().is_some());
    }
}

#[test]
fn list_is_newest_first() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::KeepNothing, d.path(), cipher(7));
    let a = id_of(h.save(conv("a", "1")).unwrap());
    let b = id_of(h.save(conv("b", "2")).unwrap());
    let l = h.list().unwrap().items;
    assert_eq!(l.len(), 2);
    assert!(l[0].created_unix >= l[1].created_unix);
    assert!(l.iter().any(|s| s.id == a) && l.iter().any(|s| s.id == b));
}

#[test]
fn fake_cipher_properties() {
    let c = FakeCipher::new(1);
    let plain = b"hello hello hello";
    let sealed = c.encrypt(plain).unwrap();
    assert!(!sealed.windows(5).any(|w| w == b"hello"));
    assert_eq!(c.decrypt(&sealed).unwrap(), plain);
    assert_eq!(FakeCipher::new(2).decrypt(&sealed), Err(CipherError::Rejected));
    assert_eq!(c.decrypt(b"short"), Err(CipherError::Rejected));
}

#[test]
fn error_texts_have_no_conversation_text() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    let big = format!("LEAKCHECK{}", "x".repeat(MAX_ENTRY_BYTES));
    let e = h.save(conv(&big, "a")).unwrap_err();
    assert!(!format!("{e} {e:?}").contains("LEAKCHECK"));
}

// ---------------------------------------------------------------- review round 1

const SOME_ID: &str = "0123456789abcdef0123456789ab";

#[cfg(unix)]
#[test]
fn symlinked_history_folder_is_refused_and_nothing_outside_is_touched() {
    use std::os::unix::fs::symlink;
    let outside = tempdir().unwrap();
    let victim = entry_path(outside.path(), SOME_ID);
    fs::write(&victim, b"not yours").unwrap();
    let d = tempdir().unwrap();
    symlink(outside.path(), d.path().join(settings::HISTORY_DIR)).unwrap();
    for mode in [HistoryMode::Encrypted, HistoryMode::Off, HistoryMode::KeepNothing] {
        let h = HistoryStore::new(mode, d.path(), cipher(7));
        assert!(matches!(h.delete_all(), Err(HistoryError::UnsafeFolder)), "{mode:?}");
    }
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    assert!(matches!(h.save(conv("q", "a")), Err(HistoryError::UnsafeFolder)));
    assert!(matches!(h.list(), Err(HistoryError::UnsafeFolder)));
    assert!(matches!(h.get(SOME_ID), Err(HistoryError::UnsafeFolder)));
    assert!(matches!(h.delete(SOME_ID), Err(HistoryError::UnsafeFolder)));
    assert_eq!(fs::read(&victim).unwrap(), b"not yours");
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1, "nothing written outside");
}

#[cfg(unix)]
#[test]
fn history_path_that_is_a_file_is_refused() {
    let d = tempdir().unwrap();
    fs::write(d.path().join(settings::HISTORY_DIR), b"a file").unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    assert!(matches!(h.delete_all(), Err(HistoryError::UnsafeFolder)));
    assert!(matches!(h.save(conv("q", "a")), Err(HistoryError::UnsafeFolder)));
    assert_eq!(fs::read(d.path().join(settings::HISTORY_DIR)).unwrap(), b"a file");
}

#[cfg(unix)]
#[test]
fn delete_all_never_follows_symlinked_files_or_directories_inside() {
    use std::os::unix::fs::symlink;
    let outside = tempdir().unwrap();
    let target_file = outside.path().join("target.txt");
    fs::write(&target_file, b"keep me").unwrap();
    let target_dir = outside.path().join("dir");
    fs::create_dir(&target_dir).unwrap();
    fs::write(target_dir.join("inner.txt"), b"keep too").unwrap();
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    h.save(conv("q", "a")).unwrap();
    let link_file = entry_path(h.history_dir(), "00000000000000000000000000f1");
    let link_dir = entry_path(h.history_dir(), "00000000000000000000000000d1");
    symlink(&target_file, &link_file).unwrap();
    symlink(&target_dir, &link_dir).unwrap();
    let r = h.delete_all().unwrap();
    assert_eq!(r.removed, 1);
    assert_eq!(r.leftovers.len(), 2);
    assert_eq!(fs::read(&target_file).unwrap(), b"keep me");
    assert_eq!(fs::read(target_dir.join("inner.txt")).unwrap(), b"keep too");
    assert!(fs::symlink_metadata(&link_file).is_ok() && fs::symlink_metadata(&link_dir).is_ok());
    // list reports them, never reads through them
    let l = h.list().unwrap();
    assert_eq!(l.skipped.len(), 2);
    assert!(l.skipped.iter().all(|s| s.reason == SkipReason::NotARegularFile));
}

#[test]
fn debug_output_never_contains_conversation_text() {
    let mut n = conv("SECRETQ", "SECRETA");
    n.selected_text = Some("SECRETSEL".into());
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::KeepNothing, d.path(), cipher(7));
    let id = id_of(h.save(n.clone()).unwrap());
    let c = h.get(&id).unwrap().unwrap();
    let s = h.list().unwrap();
    for text in [format!("{n:?}"), format!("{n:#?}"), format!("{c:?}"), format!("{c:#?}"), format!("{s:?}"), format!("{:?}", s.items[0])] {
        assert!(!text.contains("SECRET"), "{text}");
    }
    assert!(format!("{c:?}").contains(&id));
    assert!(format!("{c:?}").contains("turns: 2"));
}

#[test]
fn delete_all_also_empties_memory() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::KeepNothing, d.path(), cipher(7));
    h.save(conv("q", "a")).unwrap();
    assert_eq!(h.memory_len(), 1);
    h.delete_all().unwrap();
    assert_eq!(h.memory_len(), 0);
    assert!(h.list().unwrap().items.is_empty());
}

#[test]
fn clear_really_empties_the_memory_map() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::KeepNothing, d.path(), cipher(7));
    for _ in 0..3 {
        h.save(conv("q", "a")).unwrap();
    }
    assert_eq!(h.memory_len(), 3);
    h.clear();
    assert_eq!(h.memory_len(), 0);
}

#[test]
fn clear_does_not_touch_encrypted_files() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    h.save(conv("q", "a")).unwrap();
    h.clear();
    assert_eq!(h.list().unwrap().items.len(), 1);
}

#[test]
fn atomic_write_leaves_only_the_final_file() {
    let d = tempdir().unwrap();
    fs::create_dir_all(d.path().join("h")).unwrap();
    let dir = d.path().join("h");
    write_atomic(&dir, SOME_ID, b"payload").unwrap();
    let names: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, vec![format!("{SOME_ID}.she")]);
    assert_eq!(fs::read(entry_path(&dir, SOME_ID)).unwrap(), b"payload");
    // overwrite works and is whole
    write_atomic(&dir, SOME_ID, b"second").unwrap();
    assert_eq!(fs::read(entry_path(&dir, SOME_ID)).unwrap(), b"second");
}

#[test]
fn failed_rename_leaves_no_temp_and_no_half_entry() {
    let d = tempdir().unwrap();
    let dir = d.path().to_path_buf();
    // The final name is a non-empty directory: rename must fail.
    fs::create_dir(entry_path(&dir, SOME_ID)).unwrap();
    fs::write(entry_path(&dir, SOME_ID).join("x"), b"x").unwrap();
    assert!(write_atomic(&dir, SOME_ID, b"payload").is_err());
    let names: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, vec![format!("{SOME_ID}.she")], "temp file cleaned up");
}

#[test]
fn a_leftover_temp_from_a_crash_is_never_listed_or_counted_and_is_swept_by_delete_all() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    h.save(conv("q", "a")).unwrap();
    // a crash between "temp written" and "rename": half a file under the temp name
    let tmp = h.history_dir().join(format!(".{SOME_ID}.4242.7.tmp"));
    fs::write(&tmp, b"SEH1half").unwrap();
    let l = h.list().unwrap();
    assert_eq!(l.items.len(), 1);
    assert!(l.skipped.is_empty());
    assert_eq!(h.get(SOME_ID).unwrap(), None);
    assert_eq!(h.usage().unwrap().0, 1);
    let r = h.delete_all().unwrap();
    assert_eq!(r.removed, 2);
    assert!(!tmp.exists());
}

#[test]
fn temp_sweep_only_matches_our_own_pattern() {
    for ok in [format!(".{SOME_ID}.1.2.tmp"), format!(".{SOME_ID}.4294967295.18446744073709551615.tmp")] {
        assert!(is_temp_name(&ok), "{ok}");
    }
    for bad in [".stale.1.2.tmp", "x.tmp", ".tmp", &format!("{SOME_ID}.1.2.tmp"), &format!(".{SOME_ID}.a.2.tmp"), &format!(".{SOME_ID}.1.2.tmp.bak"), &format!(".{SOME_ID}..2.tmp"), &format!(".{SOME_ID}.1.2.3.tmp"), ".0123.1.2.tmp"] {
        assert!(!is_temp_name(bad), "{bad}");
    }
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    h.save(conv("q", "a")).unwrap();
    fs::write(h.history_dir().join(".mine.tmp"), "x").unwrap();
    fs::write(h.history_dir().join(format!(".{SOME_ID}.1.2.tmp")), "x").unwrap();
    let r = h.delete_all().unwrap();
    assert_eq!(r.removed, 2);
    assert_eq!(r.leftovers.len(), 1);
    assert!(h.history_dir().join(".mine.tmp").exists());
}

/// Size of the JSON `save` writes for a conversation whose question has `n` ASCII bytes.
fn json_len_for(n: usize) -> usize {
    let c = Conversation {
        id: "0".repeat(ID_LEN),
        created_unix: SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs(),
        provider: ProviderId::Anthropic,
        language: "he".into(),
        level: Level::HighSchool,
        turns: turns(&"x".repeat(n), "a"),
        selected_text: None,
    };
    serde_json::to_vec(&c).unwrap().len()
}

#[test]
fn entry_size_boundary_is_exact_in_both_modes() {
    let base = json_len_for(0);
    let n = MAX_ENTRY_BYTES - base;
    assert_eq!(json_len_for(n), MAX_ENTRY_BYTES);
    for mode in [HistoryMode::Encrypted, HistoryMode::KeepNothing] {
        let d = tempdir().unwrap();
        let h = HistoryStore::new(mode, d.path(), cipher(7));
        let id = id_of(h.save(conv(&"x".repeat(n), "a")).unwrap());
        assert!(h.get(&id).unwrap().is_some(), "{mode:?}: exactly at the limit is accepted");
        let e = h.save(conv(&"x".repeat(n + 1), "a")).unwrap_err();
        assert!(matches!(e, HistoryError::EntryTooLarge { len, max } if len == MAX_ENTRY_BYTES + 1 && max == MAX_ENTRY_BYTES), "{mode:?}: {e}");
    }
}

#[test]
fn entry_count_boundary_is_exact_in_encrypted_mode() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    h.save(conv("seed", "x")).unwrap();
    fs::create_dir_all(h.history_dir()).unwrap();
    for i in 0..(MAX_ENTRIES - 2) as u32 {
        fs::write(entry_path(h.history_dir(), &format!("{:028x}", 0xCD00_0000u32 + i)), b"x").unwrap();
    }
    assert_eq!(h.usage().unwrap().0, MAX_ENTRIES - 1);
    h.save(conv("last one fits", "x")).unwrap();
    assert_eq!(h.usage().unwrap().0, MAX_ENTRIES);
    let e = h.save(conv("one too many", "x")).unwrap_err();
    assert!(matches!(e, HistoryError::HistoryFull { entries, .. } if entries == MAX_ENTRIES), "{e}");
}

#[test]
fn total_bytes_boundary_is_exact() {
    let d = tempdir().unwrap();
    let h = HistoryStore::new(HistoryMode::Encrypted, d.path(), cipher(7));
    fs::create_dir_all(h.history_dir()).unwrap();
    // Size of one saved file with this cipher:
    let probe = id_of(h.save(conv("q", "a")).unwrap());
    let one = fs::metadata(entry_path(h.history_dir(), &probe)).unwrap().len();
    h.delete(&probe).unwrap();
    // Plant one file so that total + `one` == MAX exactly.
    fs::write(entry_path(h.history_dir(), "00000000000000000000000000e1"), vec![0u8; (MAX_TOTAL_BYTES - one) as usize]).unwrap();
    h.save(conv("q", "a")).unwrap(); // lands exactly on the limit: accepted
    assert_eq!(h.usage().unwrap().1, MAX_TOTAL_BYTES);
    assert!(matches!(h.save(conv("q", "a")), Err(HistoryError::HistoryFull { .. })));
}
