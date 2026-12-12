//! Regression tests from the clean review of 9f0e44a (findings F1, F2, F7, F8, F11 and follow-ups).

use crate::client::*;
use crate::download::download;
use crate::endpoint::Endpoint;
use crate::fetch::fake::FakeFetch;
use crate::manifest::{self, Channel};
use crate::pending;
use crate::rng::SeqRng;
use crate::storage::{FileStorage, LocalState, MemStorage, Storage};
use crate::testkit::*;
use crate::verify::PublicKey;

struct Rig {
    key: TestKey,
    pk: PublicKey,
    ep: Endpoint,
    guard: netguard::Guard,
    fetch: FakeFetch,
    store: MemStorage,
    dir: tempfile::TempDir,
}

fn rig() -> Rig {
    let key = TestKey::new(7);
    let pk = PublicKey::parse(&key.public_text()).unwrap();
    Rig {
        key,
        pk,
        ep: Endpoint::with_base(&format!("https://{TEST_HOST}")),
        guard: test_guard(),
        fetch: FakeFetch::new(),
        store: MemStorage::new(),
        dir: tempfile::tempdir().unwrap(),
    }
}

fn publish(r: &Rig, rel: &Release) {
    let m = rel.manifest_json(&r.key);
    r.fetch.put(&r.ep.manifest_url(Channel::Stable), m.as_bytes());
    r.fetch.put(&r.ep.signature_url(Channel::Stable), rel.manifest_sig(&r.key, &m).as_bytes());
    r.fetch.put(&format!("https://{TEST_HOST}/dl/{}/installer.exe", rel.version), &rel.installer);
}

fn up<'a>(r: &'a Rig, installed: &str) -> Updater<'a> {
    Updater {
        installed: installed.parse().unwrap(),
        channel: Channel::Stable,
        data_dir: r.dir.path(),
        key: &r.pk,
        endpoint: &r.ep,
        policy: &r.guard,
        fetch: &r.fetch,
        storage: &r.store,
    }
}

const NOW: u64 = 1_000_100;

// F1: a poisoned first mirror must not block a good second mirror.
#[test]
fn f1_bad_first_mirror_does_not_block_good_second() {
    let r = rig();
    let rel = Release::new("1.2.3");
    let mut v: serde_json::Value = serde_json::from_str(&rel.manifest_json(&r.key)).unwrap();
    v["urls"] = serde_json::json!([format!("https://{TEST_HOST}/a/i.exe"), format!("https://{TEST_HOST}/b/i.exe")]);
    let m = manifest::parse(v.to_string().as_bytes(), &r.guard).unwrap();
    let mut bad = rel.installer.clone();
    bad[0] ^= 1;
    r.fetch.put(&m.downloads[0].url, &bad);
    r.fetch.put(&m.downloads[1].url, &rel.installer);
    let res = download(&r.fetch, &r.pk, &m, r.dir.path());
    assert!(res.is_ok(), "{res:?}");
}

// F1b: every mirror bad: the integrity error is reported, nothing is installed, no .part is left.
#[test]
fn f1b_all_mirrors_bad_reports_integrity_error() {
    let r = rig();
    let rel = Release::new("1.2.3");
    let mut v: serde_json::Value = serde_json::from_str(&rel.manifest_json(&r.key)).unwrap();
    v["urls"] = serde_json::json!([format!("https://{TEST_HOST}/a/i.exe"), format!("https://{TEST_HOST}/b/i.exe")]);
    let m = manifest::parse(v.to_string().as_bytes(), &r.guard).unwrap();
    let mut bad = rel.installer.clone();
    bad[0] ^= 1;
    r.fetch.put(&m.downloads[0].url, &bad);
    r.fetch.put(&m.downloads[1].url, &bad);
    let e = download(&r.fetch, &r.pk, &m, r.dir.path()).unwrap_err();
    assert_eq!(e, crate::download::DownloadError::HashMismatch);
    assert_eq!(r.fetch.requests().len(), 2, "both mirrors were tried");
    let up = r.dir.path().join("updates");
    assert!(std::fs::read_dir(up).unwrap().next().is_none(), "no .part or installer left");
}

// F2 (1): a pending install is cancelled by a watchdog block.
#[test]
fn f2_pending_is_cancelled_by_watchdog_block() {
    let r = rig();
    publish(&r, &Release::new("1.2.3"));
    up(&r, "1.0.0").check(&mut SeqRng::new(&[1]), NOW).unwrap();
    assert!(pending::pending(r.dir.path()).is_some());
    r.store.0.borrow_mut().blocked_up_to = Some("1.2.3".into());
    let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[]), NOW + 100).unwrap();
    assert!(!matches!(out, CheckOutcome::AlreadyPending(_)), "{out:?}");
    assert_eq!(pending::pending(r.dir.path()), None, "marker cleared");
    assert!(!r.dir.path().join("updates/update-1.2.3.exe").exists(), "installer deleted");
}

// F2 (1b): the watchdog pin cancels a pending install even with no network at all.
#[test]
fn f2_pin_cancels_pending_even_offline() {
    let r = rig();
    publish(&r, &Release::new("1.2.3"));
    up(&r, "1.0.0").check(&mut SeqRng::new(&[1]), NOW).unwrap();
    r.fetch.routes.borrow_mut().clear();
    r.store.0.borrow_mut().blocked_up_to = Some("1.2.3".into());
    assert!(up(&r, "1.0.0").check(&mut SeqRng::new(&[]), NOW + 100).is_err());
    assert_eq!(pending::pending(r.dir.path()), None);
    assert!(!r.dir.path().join("updates/update-1.2.3.exe").exists());
}

// F2 (2): a pending install is cancelled by a later `pause`.
#[test]
fn f2_pending_is_cancelled_by_later_pause() {
    let r = rig();
    publish(&r, &Release::new("1.2.3"));
    up(&r, "1.0.0").check(&mut SeqRng::new(&[1]), NOW).unwrap();
    let mut paused = Release::new("1.2.3");
    paused.pause = true;
    paused.signed_at = 1_000_050;
    publish(&r, &paused);
    let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[]), NOW + 100).unwrap();
    assert_eq!(out, CheckOutcome::Nothing(crate::decide::Decision::Paused));
    assert_eq!(pending::pending(r.dir.path()), None);
    assert!(!r.dir.path().join("updates/update-1.2.3.exe").exists());
}

// F2 (3): same version, still allowed: stays pending, no second download.
#[test]
fn f2_pending_same_version_stays_without_redownload() {
    let r = rig();
    publish(&r, &Release::new("1.2.3"));
    up(&r, "1.0.0").check(&mut SeqRng::new(&[1]), NOW).unwrap();
    let before = r.fetch.requests().iter().filter(|(u, _)| u.ends_with("installer.exe")).count();
    let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[]), NOW + 100).unwrap();
    assert!(matches!(out, CheckOutcome::AlreadyPending(_)), "{out:?}");
    let after = r.fetch.requests().iter().filter(|(u, _)| u.ends_with("installer.exe")).count();
    assert_eq!(before, after);
}

// F2 (4): a newer version replaces the pending one.
#[test]
fn f2_newer_version_replaces_pending() {
    let r = rig();
    publish(&r, &Release::new("1.2.3"));
    up(&r, "1.0.0").check(&mut SeqRng::new(&[1]), NOW).unwrap();
    let mut n = Release::new("1.3.0");
    n.signed_at = 1_000_090;
    publish(&r, &n);
    let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[]), NOW + 100).unwrap();
    let CheckOutcome::Downloaded(p) = out else { panic!("{out:?}") };
    assert_eq!(p.version.to_string(), "1.3.0");
    assert_eq!(pending::pending(r.dir.path()).unwrap().version.to_string(), "1.3.0");
    assert!(!r.dir.path().join("updates/update-1.2.3.exe").exists(), "old installer removed");
}

// F2 (5): offline with a pending marker keeps it (error, marker untouched).
#[test]
fn f2_network_failure_keeps_pending() {
    let r = rig();
    publish(&r, &Release::new("1.2.3"));
    up(&r, "1.0.0").check(&mut SeqRng::new(&[1]), NOW).unwrap();
    r.fetch.routes.borrow_mut().clear();
    assert!(up(&r, "1.0.0").check(&mut SeqRng::new(&[]), NOW + 100).is_err());
    assert!(pending::pending(r.dir.path()).is_some());
}

// F7: one bad or unknown field must not drop the others (the watchdog pin above all).
#[test]
fn f7_state_parsed_per_field() {
    let d = tempfile::tempdir().unwrap();
    let fs = FileStorage::new(d.path());
    let w = |t: &str| std::fs::write(d.path().join("updater-state.json"), t).unwrap();
    w(r#"{"bucket":3,"blocked_up_to":"1.2.3","last_check":null,"last_updated":null,"future":1}"#);
    assert_eq!(fs.load().unwrap().blocked_up_to.as_deref(), Some("1.2.3"));
    w(r#"{"bucket":300,"blocked_up_to":"1.2.3"}"#);
    let l = fs.load().unwrap();
    assert_eq!(l.blocked_up_to.as_deref(), Some("1.2.3"), "bucket 300 must not wipe the pin");
    assert_eq!(l.bucket, None);
    w(r#"{"bucket":"x","blocked_up_to":"1.2.3","last_check":7}"#);
    let l = fs.load().unwrap();
    assert_eq!((l.blocked_up_to.as_deref(), l.last_check), (Some("1.2.3"), Some(7)));
}

// F7b: a totally unreadable file is kept as evidence, not silently overwritten.
#[test]
fn f7_unreadable_state_is_kept_aside() {
    let d = tempfile::tempdir().unwrap();
    let fs = FileStorage::new(d.path());
    std::fs::write(d.path().join("updater-state.json"), b"{broken").unwrap();
    assert_eq!(fs.load().unwrap(), LocalState::default());
    assert!(d.path().join("updater-state.json.corrupt").exists());
}

// F7c: check() writes only its own fields: a pin written meanwhile (U3) survives.
#[test]
fn f7_check_does_not_overwrite_concurrent_pin() {
    struct Racy<'a>(&'a MemStorage, std::cell::Cell<bool>);
    impl Storage for Racy<'_> {
        fn load(&self) -> Result<LocalState, crate::storage::StorageError> {
            let s = self.0.load();
            // after the first load, "another process" pins a version
            if !self.1.replace(true) {
                self.0.0.borrow_mut().blocked_up_to = Some("9.9.9".into());
            }
            s
        }
        fn save(&self, s: &LocalState) -> Result<(), crate::storage::StorageError> {
            self.0.save(s)
        }
    }
    let r = rig();
    publish(&r, &Release::new("1.2.3"));
    let racy = Racy(&r.store, std::cell::Cell::new(false));
    let mut u = up(&r, "1.0.0");
    u.storage = &racy;
    u.check(&mut SeqRng::new(&[1]), NOW).unwrap();
    assert_eq!(r.store.0.borrow().blocked_up_to.as_deref(), Some("9.9.9"));
}

// F8: an older validly signed manifest replayed after a newer one was seen is refused.
#[test]
fn f8_replay_after_pause_seen() {
    let r = rig();
    let now = 2_000_000;
    let mut paused = Release::new("1.2.3");
    paused.pause = true;
    paused.signed_at = now - 10;
    publish(&r, &paused);
    assert_eq!(up(&r, "1.0.0").check(&mut SeqRng::new(&[0]), now).unwrap(), CheckOutcome::Nothing(crate::decide::Decision::Paused));
    let mut old = Release::new("1.2.3");
    old.signed_at = now - 86_400 * 10;
    publish(&r, &old);
    let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[0]), now + 5).unwrap();
    assert_eq!(out, CheckOutcome::Nothing(crate::decide::Decision::Replayed), "{out:?}");
    assert_eq!(pending::pending(r.dir.path()), None);
}

// F8b: the same version re-signed with a lower timestamp is a replay too; equal or higher is fine.
#[test]
fn f8_same_version_lower_signed_at() {
    let r = rig();
    let mut a = Release::new("1.2.3");
    a.signed_at = 1_000_050;
    a.rollout = 0;
    publish(&r, &a);
    up(&r, "1.0.0").check(&mut SeqRng::new(&[5]), NOW).unwrap();
    let mut b = Release::new("1.2.3");
    b.signed_at = 1_000_040;
    publish(&r, &b);
    let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[]), NOW).unwrap();
    assert_eq!(out, CheckOutcome::Nothing(crate::decide::Decision::Replayed));
    let mut c = Release::new("1.2.3");
    c.signed_at = 1_000_050; // equal: allowed (idempotent re-fetch)
    publish(&r, &c);
    let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[]), NOW).unwrap();
    assert!(matches!(out, CheckOutcome::Downloaded(_)), "{out:?}");
}

// F8c: the replay watermark is per channel.
#[test]
fn f8_watermark_is_per_channel() {
    let r = rig();
    r.store.0.borrow_mut().last_signed_at.insert("beta".into(), 5_000_000);
    publish(&r, &Release::new("1.2.3")); // stable, signed_at 1_000_000
    let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[1]), NOW).unwrap();
    assert!(matches!(out, CheckOutcome::Downloaded(_)), "{out:?}");
}

// F11: Pending::verify needs the signature and the key; a swapped installer with a matching marker hash fails.
#[test]
fn f11_pending_local_swap_is_rejected() {
    let r = rig();
    publish(&r, &Release::new("1.2.3"));
    let CheckOutcome::Downloaded(p) = up(&r, "1.0.0").check(&mut SeqRng::new(&[1]), NOW).unwrap() else { panic!() };
    assert!(pending::pending(r.dir.path()).unwrap().verify(&r.pk));
    // attacker with write access swaps the installer and fixes the marker hash
    std::fs::write(&p.path, b"EVIL").unwrap();
    let mut forged = p.clone();
    forged.sha256 = sha256_hex(b"EVIL");
    pending::write_pending(r.dir.path(), &forged).unwrap();
    assert!(!pending::pending(r.dir.path()).unwrap().verify(&r.pk));
    // wrong key
    let other = PublicKey::parse(&TestKey::new(9).public_text()).unwrap();
    std::fs::write(&p.path, &Release::new("1.2.3").installer).unwrap();
    pending::write_pending(r.dir.path(), &p).unwrap();
    assert!(!pending::pending(r.dir.path()).unwrap().verify(&other));
}

// 10: the stable channel never carries a prerelease.
#[test]
fn stable_channel_rejects_prerelease_version() {
    let r = rig();
    let rel = Release::new("1.2.3-rc.1");
    let e = manifest::parse(rel.manifest_json(&r.key).as_bytes(), &r.guard).unwrap_err();
    assert_eq!(e, manifest::ManifestError::PrereleaseOnStable);
    let mut b = Release::new("1.2.3-rc.1");
    b.channel = "beta";
    assert!(manifest::parse(b.manifest_json(&r.key).as_bytes(), &r.guard).is_ok());
}

// A pending installer that no longer verifies is not reused: it is downloaded again.
#[test]
fn pending_with_a_swapped_installer_is_replaced_not_reused() {
    let r = rig();
    let rel = Release::new("1.2.3");
    publish(&r, &rel);
    let CheckOutcome::Downloaded(p) = up(&r, "1.0.0").check(&mut SeqRng::new(&[1]), NOW).unwrap() else { panic!() };
    std::fs::write(&p.path, b"EVIL").unwrap();
    let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[]), NOW + 1).unwrap();
    let CheckOutcome::Downloaded(p2) = out else { panic!("{out:?}") };
    assert_eq!(std::fs::read(&p2.path).unwrap(), rel.installer);
    assert!(p2.verify(&r.pk));
}

// ---- re-review round 2 -------------------------------------------------------------------------

fn two_mirror_manifest(r: &Rig, rel: &Release) -> manifest::Manifest {
    let mut v: serde_json::Value = serde_json::from_str(&rel.manifest_json(&r.key)).unwrap();
    v["urls"] = serde_json::json!([format!("https://{TEST_HOST}/a/i.exe"), format!("https://{TEST_HOST}/b/i.exe")]);
    manifest::parse(v.to_string().as_bytes(), &r.guard).unwrap()
}

// A: mirror A sends a bad prefix and drops; mirror B must not resume from A's bytes, in this run or the next.
#[test]
fn a_poisoned_prefix_from_one_mirror_is_never_resumed_against_another() {
    let r = rig();
    let rel = Release::new("1.2.3");
    let m = two_mirror_manifest(&r, &rel);
    let bad: Vec<u8> = rel.installer.iter().map(|b| b ^ 0x55).collect();
    r.fetch.put(&m.downloads[0].url, &bad);
    r.fetch.put(&m.downloads[1].url, &rel.installer);
    *r.fetch.cut_next_after.borrow_mut() = Some(1000);
    let mut ok = false;
    for _ in 0..3 {
        if download(&r.fetch, &r.pk, &m, r.dir.path()).is_ok() {
            ok = true;
            break;
        }
        *r.fetch.cut_next_after.borrow_mut() = Some(1000);
    }
    assert!(ok, "locked out by a poisoned prefix");
    // B was asked from byte 0, never from A's 1000 bytes
    assert!(r.fetch.requests().iter().filter(|(u, _)| u == &m.downloads[1].url).all(|(_, s)| *s == 0));
}

// A2: same URL, poisoned prefix already on disk, URL now serves good bytes: one retry from byte 0 in the same call.
#[test]
fn a_integrity_failure_after_resumed_prefix_retries_same_url_once_from_zero() {
    let r = rig();
    let rel = Release::new("1.2.3");
    let m = manifest::parse(rel.manifest_json(&r.key).as_bytes(), &r.guard).unwrap();
    let url = m.downloads[0].url.clone();
    let bad: Vec<u8> = rel.installer.iter().map(|b| b ^ 0x55).collect();
    r.fetch.put(&url, &bad);
    *r.fetch.cut_next_after.borrow_mut() = Some(1000);
    assert!(download(&r.fetch, &r.pk, &m, r.dir.path()).is_err()); // prefix of bad bytes stays (same URL may resume)
    r.fetch.put(&url, &rel.installer); // the host fixed the file
    let p = download(&r.fetch, &r.pk, &m, r.dir.path()).expect("one retry from byte 0 in the same call");
    assert_eq!(std::fs::read(&p.path).unwrap(), rel.installer);
    let reqs: Vec<u64> = r.fetch.requests().iter().map(|(_, s)| *s).collect();
    assert_eq!(reqs, vec![0, 1000, 0], "resume, then exactly one restart from zero: {reqs:?}");
}

// A3: a persistent bad mirror is not retried forever: resume + one retry, then the error.
#[test]
fn a_same_url_retry_is_only_once() {
    let r = rig();
    let rel = Release::new("1.2.3");
    let m = manifest::parse(rel.manifest_json(&r.key).as_bytes(), &r.guard).unwrap();
    let url = m.downloads[0].url.clone();
    let bad: Vec<u8> = rel.installer.iter().map(|b| b ^ 0x55).collect();
    r.fetch.put(&url, &bad);
    *r.fetch.cut_next_after.borrow_mut() = Some(1000);
    let _ = download(&r.fetch, &r.pk, &m, r.dir.path());
    let e = download(&r.fetch, &r.pk, &m, r.dir.path()).unwrap_err();
    assert_eq!(e, crate::download::DownloadError::HashMismatch);
    assert_eq!(r.fetch.requests().len(), 3);
}

// B: the replay watermark only advances for a manifest signed at most ~1 h ahead of the clock.
#[test]
fn b_future_dated_manifest_does_not_advance_the_watermark() {
    let r = rig();
    let now = 2_000_000u64;
    for (ahead, advances) in [(25 * 3600u64, false), (2 * 3600, false), (3600, true), (1800, true)] {
        let r2 = rig();
        let mut rel = Release::new("1.2.3");
        rel.signed_at = now + ahead;
        rel.rollout = 0;
        publish(&r2, &rel);
        let _ = up(&r2, "1.0.0").check(&mut SeqRng::new(&[1]), now);
        let wm = r2.store.0.borrow().last_signed_at.get("stable").copied();
        assert_eq!(wm.is_some(), advances, "ahead={ahead}s watermark={wm:?}");
    }
    let _ = r;
}

// B2: a pre-dated (within skew) manifest cannot make a legitimate pause signed now look like a replay.
#[test]
fn b_predated_manifest_does_not_poison_a_later_legit_pause() {
    let r = rig();
    let now = 2_000_000u64;
    let mut a = Release::new("1.2.3");
    a.signed_at = now + 23 * 3600;
    a.rollout = 0;
    publish(&r, &a);
    let _ = up(&r, "1.0.0").check(&mut SeqRng::new(&[1]), now).unwrap();
    let mut b = Release::new("1.2.4");
    b.signed_at = now;
    b.pause = true;
    publish(&r, &b);
    let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[]), now + 10).unwrap();
    assert_eq!(out, CheckOutcome::Nothing(crate::decide::Decision::Paused), "{out:?}");
}

// C: an unparseable watchdog pin fails closed: nothing is offered, a pending install is cancelled.
#[test]
fn c_unparseable_pin_blocks_updates() {
    let r = rig();
    publish(&r, &Release::new("1.2.3"));
    r.store.0.borrow_mut().blocked_up_to = Some("not a version".into());
    let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[1]), NOW).unwrap();
    assert_eq!(out, CheckOutcome::Nothing(crate::decide::Decision::Blocked), "{out:?}");
    assert_eq!(pending::pending(r.dir.path()), None);
}

#[test]
fn c_unparseable_pin_cancels_pending_offline() {
    let r = rig();
    publish(&r, &Release::new("1.2.3"));
    up(&r, "1.0.0").check(&mut SeqRng::new(&[1]), NOW).unwrap();
    assert!(pending::pending(r.dir.path()).is_some());
    r.fetch.routes.borrow_mut().clear();
    r.store.0.borrow_mut().blocked_up_to = Some("".into());
    assert!(up(&r, "1.0.0").check(&mut SeqRng::new(&[]), NOW + 1).is_err());
    assert_eq!(pending::pending(r.dir.path()), None);
}
