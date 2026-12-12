//! Recall / false-positive measurement on a synthetic fixture (fakes only, never real secrets).
use capture::redact::{redact_text, RedactOptions};

fn load() -> (Vec<(String, String)>, Vec<String>) {
    // Secret-shaped prefixes are split with "@@" in the file so that secret scanners do not flag the fakes.
    let raw = include_str!("data/s2_fixture.txt").replace("@@", "");
    let (mut secrets, mut benign) = (vec![], vec![]);
    for line in raw.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let unesc = |s: &str| s.replace("\\n", "\n");
        let p: Vec<&str> = line.split('\t').collect();
        match p[0] {
            "S" => secrets.push((unesc(p[1]), unesc(p[2]))),
            "B" => benign.push(unesc(p[1])),
            other => panic!("bad fixture tag {other}"),
        }
    }
    (secrets, benign)
}

/// Strict: a hit only if no 6-char window of the secret survives in the output
/// (whole secret when it is shorter than 6 chars).
fn leaks(out: &str, secret: &str) -> bool {
    let c: Vec<char> = secret.chars().collect();
    if c.len() < 6 {
        return out.contains(secret);
    }
    c.windows(6).any(|w| out.contains(&w.iter().collect::<String>()))
}

#[test]
fn recall_and_false_positives() {
    let (secrets, benign) = load();
    assert!(secrets.len() >= 40);
    assert!(benign.len() >= 40);
    let opts = RedactOptions::default();

    let mut missed = vec![];
    for (secret, text) in &secrets {
        let r = redact_text(text, &opts);
        if r.spans.is_empty() || leaks(&r.text, secret) {
            missed.push(text.clone());
        }
    }
    let mut fps = vec![];
    for text in &benign {
        let r = redact_text(text, &opts);
        if !r.spans.is_empty() {
            fps.push(text.clone());
        }
    }
    let recall = 100.0 * (secrets.len() - missed.len()) as f64 / secrets.len() as f64;
    let fp_rate = 100.0 * fps.len() as f64 / benign.len() as f64;
    eprintln!("S2 recall = {recall:.1}% ({}/{}), false positives = {fp_rate:.1}% ({}/{})",
        secrets.len() - missed.len(), secrets.len(), fps.len(), benign.len());
    for m in &missed { eprintln!("  MISSED: {m:?}"); }
    for f in &fps { eprintln!("  FALSE POSITIVE: {f:?}"); }
    assert!(recall >= 95.0, "recall {recall}");
    assert!(fp_rate <= 10.0, "false positives {fp_rate}");
}
