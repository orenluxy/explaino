//! Usage: release-verify --pub <file> --manifest <latest.json> --manifest-sig <latest.json.minisig>
//!                       --installer <file> --host <update host in the manifest urls> --now <unix seconds>
//!                       --channel <stable|beta, the channel the pipeline is releasing>
//! Runs the same steps as the update client: manifest signature, parse, trusted comment, decision,
//! installer signature and hash. Exit 0 = the client would accept this release. Exit 1 = it would not.
use netguard::{Channel, Declaration, Guard};
use semver::Version;
use std::collections::HashMap;
use std::path::PathBuf;
use updater::decide::{decide, Decision, State};
use updater::verify::{check_manifest_comment, verify_installer_file, verify_manifest_bytes, PublicKey};

fn args() -> HashMap<String, String> {
    let mut m = HashMap::new();
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let v = it.next().unwrap_or_default();
        m.insert(k.trim_start_matches("--").to_string(), v);
    }
    m
}

fn guard_for(host: &str) -> Guard {
    let json = format!(
        r#"{{
  "version": 1,
  "entries": [{{
    "id": "update-check", "host": "{host}", "placeholder": false, "provider": null, "channel": "direct",
    "host_verified": false,
    "purpose": {{"he": "בדיקה", "en": "release check"}}, "data_sent": {{"he": "בדיקה", "en": "release check"}},
    "when": {{"he": "בדיקה", "en": "release check"}}, "how_to_switch_off": {{"he": "בדיקה", "en": "release check"}}
  }}]
}}"#
    );
    Guard::new(Declaration::parse(&json).expect("declaration"), Channel::Direct)
}

fn run(a: &HashMap<String, String>) -> Result<(), String> {
    let get = |k: &str| a.get(k).cloned().ok_or_else(|| format!("missing --{k}"));
    let key = PublicKey::parse(&std::fs::read_to_string(get("pub")?).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let manifest = std::fs::read(get("manifest")?).map_err(|e| e.to_string())?;
    let sig = std::fs::read_to_string(get("manifest-sig")?).map_err(|e| e.to_string())?;
    let installer = PathBuf::from(get("installer")?);
    let now: u64 = get("now")?.parse().map_err(|_| "bad --now".to_string())?;

    let trusted = verify_manifest_bytes(&key, &manifest, &sig).map_err(|e| format!("manifest signature: {e}"))?;
    let m = updater::manifest::parse(&manifest, &guard_for(&get("host")?)).map_err(|e| format!("manifest parse: {e}"))?;
    check_manifest_comment(&trusted, &m).map_err(|e| format!("manifest trusted comment: {e}"))?;
    // The channel comes from the pipeline, never from the manifest under test.
    let want_channel = get("channel")?;
    if m.channel.as_str() != want_channel {
        return Err(format!("manifest channel {} differs from the channel being released ({want_channel})", m.channel.as_str()));
    }
    // The size in the manifest must be the real file length (the client trusts it for the download).
    let len = std::fs::metadata(&installer).map_err(|e| e.to_string())?.len();
    if len != m.size {
        return Err(format!("manifest size {} differs from the installer file length {len}", m.size));
    }
    // A running install just below this release, with the highest bucket: exercises the rollout path.
    // The lowest possible release (0.0.0) has no real predecessor: fall back to a pre-release, which is `urgent`.
    let (installed, realistic) = if m.version > m.min_safe_version {
        (m.min_safe_version.clone(), true)
    } else {
        (Version::parse("0.0.0-0").unwrap(), false)
    };
    let state = State { installed, channel: m.channel, bucket: 99, blocked_up_to: None, last_signed_at: None };
    let d = decide(&state, &m, now);
    let ok = if !realistic {
        matches!(d, Decision::Download { .. })
    } else if m.pause {
        d == Decision::Paused
    } else if m.rollout_percent == 100 {
        d == Decision::Download { urgent: false }
    } else {
        d == Decision::RolloutNotYet
    };
    if !ok {
        return Err(format!("client decision is {d:?}, not what the manifest asks for (pause {}, rollout {}%)", m.pause, m.rollout_percent));
    }
    let hash = verify_installer_file(&key, &installer, &m).map_err(|e| format!("installer signature: {e}"))?;
    if hash != m.sha256 {
        return Err(format!("installer hash {hash} differs from manifest sha256 {}", m.sha256));
    }
    println!("OK: client verifier accepts {} {} (decision {d:?}, installer sha256 {hash})", m.channel.as_str(), m.version);
    Ok(())
}

fn main() {
    if let Err(e) = run(&args()) {
        eprintln!("REJECTED: {e}");
        std::process::exit(1);
    }
}
