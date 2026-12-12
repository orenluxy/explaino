//! The orchestration: one `check` = fetch manifest, verify, decide, download, leave a pending marker.

use crate::decide::{decide, Decision, State};
use crate::download::download;
use crate::endpoint::Endpoint;
use crate::error::UpdateError;
use crate::fetch::{get_small, Fetch};
use crate::manifest::{self, Channel, MAX_MANIFEST_BYTES};
use crate::pending::{self, Pending};
use crate::policy::UrlPolicy;
use crate::rng::Rng;
use crate::storage::{bucket, Storage};
use crate::verify::{self, PublicKey, MAX_SIGNATURE_TEXT};
use semver::Version;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    /// A verified installer from an earlier check is waiting; no network was used.
    AlreadyPending(Pending),
    /// Nothing to do, for the reason in the decision.
    Nothing(Decision),
    /// Downloaded and verified; the marker is written. Installs on next launch.
    Downloaded(Pending),
}

pub struct Updater<'a> {
    pub installed: Version,
    pub channel: Channel,
    pub data_dir: &'a Path,
    pub key: &'a PublicKey,
    pub endpoint: &'a Endpoint,
    pub policy: &'a dyn UrlPolicy,
    pub fetch: &'a dyn Fetch,
    pub storage: &'a dyn Storage,
}

/// The replay watermark advances only for a manifest signed at most this far ahead of the clock, so a
/// pre-dated manifest cannot make a later legitimate one (a pause) look like a replay.
pub const WATERMARK_MAX_AHEAD_SECS: u64 = 3600;

/// The watchdog pin from storage. A pin that is present but unreadable fails CLOSED: it blocks every
/// version (a corrupt pin must never silently re-enable an update the watchdog meant to stop).
fn parse_pin(raw: Option<&str>) -> Option<Version> {
    raw.map(|v| Version::parse(v).unwrap_or(Version::new(u64::MAX, u64::MAX, u64::MAX)))
}

/// Remove the marker and the installer file of a pending update.
fn discard_pending(data_dir: &Path, p: &Pending) {
    let _ = pending::mark_installed(data_dir);
    let _ = std::fs::remove_file(&p.path);
}

impl Updater<'_> {
    /// One full check. Every failure is a typed error; the caller logs it and tries again later.
    ///
    /// A pending installer does not skip the network: the manifest is fetched, verified and decided
    /// again every time, so a later `pause`, a stale or replayed manifest, a channel change or the
    /// watchdog pin (`blocked_up_to`) cancels a pending install: the marker and the installer file are
    /// deleted. The pending install survives only when the manifest still says "download this very
    /// version". With no network the marker stays and the call returns an error; the caller decides
    /// (recommended: run the verified installer anyway, `Pending::verify` first).
    ///
    /// Right before running an installer the caller must call `check` once more and run it only if
    /// `pending(data_dir)` is still `Some`.
    pub fn check(&self, rng: &mut dyn Rng, now: u64) -> Result<CheckOutcome, UpdateError> {
        let mut existing = pending::pending(self.data_dir);
        if let Some(p) = &existing {
            let pin = parse_pin(self.storage.load()?.blocked_up_to.as_deref());
            if p.version <= self.installed || pin.is_some_and(|b| p.version <= b) {
                discard_pending(self.data_dir, p);
                existing = None;
            }
        }
        let bucket = bucket(self.storage, rng).map_err(|e| match e {
            crate::storage::BucketError::Storage(s) => UpdateError::Storage(s),
            crate::storage::BucketError::Rng(r) => UpdateError::Rng(r),
        })?;

        let m_url = self.policy.check(&self.endpoint.manifest_url(self.channel))?;
        let s_url = self.policy.check(&self.endpoint.signature_url(self.channel))?;
        let m_bytes = get_small(self.fetch, &m_url, MAX_MANIFEST_BYTES as u64)?;
        let s_bytes = get_small(self.fetch, &s_url, MAX_SIGNATURE_TEXT as u64)?;
        let sig_text = String::from_utf8(s_bytes).map_err(|_| verify::SignatureError::Malformed)?;

        // Signature first: nothing in the manifest is trusted before it passes.
        let trusted = verify::verify_manifest_bytes(self.key, &m_bytes, &sig_text)?;
        let m = manifest::parse(&m_bytes, self.policy)?;
        verify::check_manifest_comment(&trusted, &m)?;

        let local = self.storage.load()?;
        let ch = self.channel.as_str();
        let state = State {
            installed: self.installed.clone(),
            channel: self.channel,
            bucket,
            blocked_up_to: parse_pin(local.blocked_up_to.as_deref()),
            last_signed_at: local.last_signed_at.get(ch).copied(),
        };
        let d = decide(&state, &m, now);
        // Write only our own fields, from a fresh read (the watchdog may have written meanwhile).
        let advance = m.channel == self.channel && m.signed_at <= now.saturating_add(WATERMARK_MAX_AHEAD_SECS);
        self.storage.update(&mut |s| {
            s.last_check = Some(now);
            if advance {
                let e = s.last_signed_at.entry(ch.to_string()).or_insert(0);
                *e = (*e).max(m.signed_at);
            }
        })?;
        match (d, existing) {
            (Decision::Download { .. }, Some(p)) if p.version == m.version && p.verify(self.key) => {
                Ok(CheckOutcome::AlreadyPending(p))
            }
            (Decision::Download { .. }, old) => {
                let p = download(self.fetch, self.key, &m, self.data_dir)?;
                pending::write_pending(self.data_dir, &p)?;
                if let Some(o) = old.filter(|o| o.path != p.path) {
                    let _ = std::fs::remove_file(&o.path);
                }
                Ok(CheckOutcome::Downloaded(p))
            }
            (other, old) => {
                if let Some(o) = old {
                    discard_pending(self.data_dir, &o);
                }
                Ok(CheckOutcome::Nothing(other))
            }
        }
    }

    /// Call when the new version has started: removes the marker and records the update time.
    pub fn mark_installed(&self, now: u64) -> Result<Option<Pending>, UpdateError> {
        let p = pending::mark_installed(self.data_dir)?;
        if p.is_some() {
            self.storage.update(&mut |s| s.last_updated = Some(now))?;
        }
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::fake::FakeFetch;
    use crate::rng::SeqRng;
    use crate::storage::MemStorage;
    use crate::testkit::*;
    use crate::verify::SignatureError;
    use netguard::Guard;

    const NOW: u64 = 1_000_100;

    struct Rig {
        key: TestKey,
        pk: PublicKey,
        guard: Guard,
        ep: Endpoint,
        fetch: FakeFetch,
        store: MemStorage,
        dir: tempfile::TempDir,
    }

    fn rig() -> Rig {
        let key = TestKey::new(7);
        let pk = PublicKey::parse(&key.public_text()).unwrap();
        let ep = Endpoint::with_base(&format!("https://{TEST_HOST}"));
        Rig { key, pk, guard: test_guard(), ep, fetch: FakeFetch::new(), store: MemStorage::new(), dir: tempfile::tempdir().unwrap() }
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

    #[test]
    fn happy_path_downloads_and_leaves_marker() {
        let r = rig();
        publish(&r, &Release::new("1.2.3"));
        let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[10]), NOW).unwrap();
        let CheckOutcome::Downloaded(p) = out else { panic!("{out:?}") };
        assert_eq!(pending::pending(r.dir.path()), Some(p));
        assert_eq!(r.store.0.borrow().last_check, Some(NOW));
        assert_eq!(r.store.0.borrow().bucket, Some(10));
    }

    #[test]
    fn second_check_rechecks_manifest_but_does_not_redownload_while_pending() {
        let r = rig();
        publish(&r, &Release::new("1.2.3"));
        up(&r, "1.0.0").check(&mut SeqRng::new(&[10]), NOW).unwrap();
        let n = r.fetch.requests().len();
        let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[]), NOW).unwrap();
        assert!(matches!(out, CheckOutcome::AlreadyPending(_)));
        let new: Vec<_> = r.fetch.requests().into_iter().skip(n).collect();
        assert_eq!(new.len(), 2, "manifest + signature only: {new:?}");
    }

    #[test]
    fn mark_installed_clears_marker_and_records_time() {
        let r = rig();
        publish(&r, &Release::new("1.2.3"));
        up(&r, "1.0.0").check(&mut SeqRng::new(&[10]), NOW).unwrap();
        let p = up(&r, "1.2.3").mark_installed(777).unwrap();
        assert!(p.is_some());
        assert_eq!(pending::pending(r.dir.path()), None);
        assert_eq!(r.store.0.borrow().last_updated, Some(777));
        assert_eq!(up(&r, "1.2.3").mark_installed(888).unwrap(), None);
        assert_eq!(r.store.0.borrow().last_updated, Some(777));
    }

    #[test]
    fn stale_marker_for_installed_version_is_dropped() {
        let r = rig();
        publish(&r, &Release::new("1.2.3"));
        up(&r, "1.0.0").check(&mut SeqRng::new(&[10]), NOW).unwrap();
        // now running 1.2.3: marker is stale, manifest is up to date
        let out = up(&r, "1.2.3").check(&mut SeqRng::new(&[]), NOW).unwrap();
        assert_eq!(out, CheckOutcome::Nothing(Decision::UpToDate));
        assert_eq!(pending::pending(r.dir.path()), None);
    }

    #[test]
    fn rollout_not_yet_downloads_nothing() {
        let r = rig();
        let mut rel = Release::new("1.2.3");
        rel.rollout = 5;
        publish(&r, &rel);
        let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[5]), NOW).unwrap();
        assert_eq!(out, CheckOutcome::Nothing(Decision::RolloutNotYet));
        assert_eq!(r.fetch.requests().len(), 2, "manifest + signature only, no installer");
        let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[]), NOW).unwrap(); // bucket persisted (5)
        assert_eq!(out, CheckOutcome::Nothing(Decision::RolloutNotYet));
    }

    #[test]
    fn paused_and_up_to_date() {
        let r = rig();
        let mut rel = Release::new("1.2.3");
        rel.pause = true;
        publish(&r, &rel);
        assert_eq!(up(&r, "1.0.0").check(&mut SeqRng::new(&[0]), NOW).unwrap(), CheckOutcome::Nothing(Decision::Paused));
        assert_eq!(up(&r, "1.2.3").check(&mut SeqRng::new(&[0]), NOW).unwrap(), CheckOutcome::Nothing(Decision::UpToDate));
    }

    #[test]
    fn watchdog_pin_from_storage_is_honoured() {
        let r = rig();
        publish(&r, &Release::new("1.2.3"));
        r.store.0.borrow_mut().blocked_up_to = Some("1.2.3".into());
        assert_eq!(up(&r, "1.0.0").check(&mut SeqRng::new(&[0]), NOW).unwrap(), CheckOutcome::Nothing(Decision::Blocked));
    }

    #[test]
    fn tampered_manifest_is_rejected_before_parsing() {
        let r = rig();
        let rel = Release::new("1.2.3");
        let m = rel.manifest_json(&r.key);
        let sig = rel.manifest_sig(&r.key, &m);
        let tampered = m.replace("\"rollout_percent\":100", "\"rollout_percent\":0  ");
        assert_ne!(m, tampered);
        r.fetch.put(&r.ep.manifest_url(Channel::Stable), tampered.as_bytes());
        r.fetch.put(&r.ep.signature_url(Channel::Stable), sig.as_bytes());
        let e = up(&r, "1.0.0").check(&mut SeqRng::new(&[0]), NOW).unwrap_err();
        assert!(matches!(e, UpdateError::Signature(SignatureError::Invalid)), "{e:?}");
        assert_eq!(pending::pending(r.dir.path()), None);
    }

    #[test]
    fn manifest_signed_by_another_key_is_rejected() {
        let r = rig();
        let rel = Release::new("1.2.3");
        let evil = TestKey::new(9);
        let m = rel.manifest_json(&evil);
        r.fetch.put(&r.ep.manifest_url(Channel::Stable), m.as_bytes());
        r.fetch.put(&r.ep.signature_url(Channel::Stable), rel.manifest_sig(&evil, &m).as_bytes());
        let e = up(&r, "1.0.0").check(&mut SeqRng::new(&[0]), NOW).unwrap_err();
        assert!(matches!(e, UpdateError::Signature(SignatureError::WrongKey)), "{e:?}");
    }

    #[test]
    fn beta_manifest_served_on_stable_url_is_rejected_by_trusted_comment() {
        let r = rig();
        let mut rel = Release::new("1.2.3");
        rel.channel = "beta";
        let m = rel.manifest_json(&r.key);
        r.fetch.put(&r.ep.manifest_url(Channel::Stable), m.as_bytes());
        // signature carries the stable comment: JSON says beta -> mismatch
        let stable_comment = "kind=manifest channel=stable version=1.2.3 signed_at=1000000";
        r.fetch.put(&r.ep.signature_url(Channel::Stable), r.key.sign(m.as_bytes(), stable_comment).as_bytes());
        let e = up(&r, "1.0.0").check(&mut SeqRng::new(&[0]), NOW).unwrap_err();
        assert!(matches!(e, UpdateError::Signature(SignatureError::CommentMismatch)), "{e:?}");
    }

    #[test]
    fn netguard_refused_host_makes_no_request() {
        let r = rig();
        publish(&r, &Release::new("1.2.3"));
        let ep = Endpoint::with_base("https://evil.example");
        let mut u = up(&r, "1.0.0");
        u.endpoint = &ep;
        let e = u.check(&mut SeqRng::new(&[0]), NOW).unwrap_err();
        assert!(matches!(e, UpdateError::Netguard(_)), "{e:?}");
        assert!(r.fetch.requests().is_empty());
    }

    #[test]
    fn production_placeholder_host_is_inert() {
        let r = rig();
        let ep = Endpoint::production();
        let mut u = up(&r, "1.0.0");
        u.endpoint = &ep;
        u.policy = &crate::policy::NetguardPolicy;
        let e = u.check(&mut SeqRng::new(&[0]), NOW).unwrap_err();
        assert!(matches!(e, UpdateError::Netguard(_)), "{e:?}");
        assert!(r.fetch.requests().is_empty());
    }

    #[test]
    fn manifest_with_refused_download_host_is_rejected() {
        let r = rig();
        let rel = Release::new("1.2.3");
        let mut v: serde_json::Value = serde_json::from_str(&rel.manifest_json(&r.key)).unwrap();
        v["urls"] = serde_json::json!(["https://evil.example/i.exe"]);
        let m = v.to_string();
        r.fetch.put(&r.ep.manifest_url(Channel::Stable), m.as_bytes());
        r.fetch.put(&r.ep.signature_url(Channel::Stable), rel.manifest_sig(&r.key, &m).as_bytes());
        let e = up(&r, "1.0.0").check(&mut SeqRng::new(&[0]), NOW).unwrap_err();
        assert!(matches!(e, UpdateError::Manifest(manifest::ManifestError::Netguard(_))), "{e:?}");
    }

    #[test]
    fn replayed_stale_manifest_downloads_nothing() {
        let r = rig();
        publish(&r, &Release::new("1.2.3")); // signed_at 1_000_000
        let late = 1_000_000 + crate::decide::MAX_MANIFEST_AGE_SECS + 1;
        let out = up(&r, "1.0.0").check(&mut SeqRng::new(&[0]), late).unwrap();
        assert_eq!(out, CheckOutcome::Nothing(Decision::Stale));
    }

    #[test]
    fn oversize_manifest_response_is_refused() {
        let r = rig();
        r.fetch.put(&r.ep.manifest_url(Channel::Stable), &vec![b' '; MAX_MANIFEST_BYTES + 1]);
        r.fetch.put(&r.ep.signature_url(Channel::Stable), b"x");
        let e = up(&r, "1.0.0").check(&mut SeqRng::new(&[0]), NOW).unwrap_err();
        assert!(matches!(e, UpdateError::Fetch(crate::fetch::FetchError::TooLarge(_))), "{e:?}");
    }

    #[test]
    fn the_bucket_never_appears_in_any_request() {
        let r = rig();
        publish(&r, &Release::new("1.2.3"));
        up(&r, "1.0.0").check(&mut SeqRng::new(&[42]), NOW).unwrap();
        for (url, _) in r.fetch.requests() {
            assert!(!url.contains('?') && !url.contains("42"), "{url}");
        }
    }
}
