//! The attach crate never touches the disk or the network, and never prints: screenshot and file bytes
//! live in memory only (PLAN 4 item 5).
//! Production code = everything before the LAST `#[cfg(test)]`, which must open `mod tests`.
//! `pdf_render.rs` belongs to task V5 and is not part of this check.

const FILES: &[(&str, &str)] = &[
    ("lib.rs", include_str!("../src/lib.rs")),
    ("sniff.rs", include_str!("../src/sniff.rs")),
    ("caps.rs", include_str!("../src/caps.rs")),
    ("guards.rs", include_str!("../src/guards.rs")),
    ("downscale.rs", include_str!("../src/downscale.rs")),
];

const CARGO_TOML: &str = include_str!("../Cargo.toml");

const FORBIDDEN_CODE: &[&str] = &[
    "std::fs",
    "fs::",
    "File::",
    "OpenOptions",
    "tempfile",
    "temp_dir",
    "create_dir",
    "write_all",
    "std::process",
    "std::net",
    "TcpStream",
    "UdpSocket",
    ".save(",
    "save_with_format",
    "std::io::Write",
    "println!",
    "eprintln!",
    "print!(",
    "eprint!(",
    "dbg!",
    "log::",
    "tracing::",
    "info!(",
    "warn!(",
    "debug!(",
    "trace!(",
    "error!(",
];

const FORBIDDEN_DEPS: &[&str] = &[
    "tempfile", "tokio", "reqwest", "ureq", "hyper", "isahc", "surf", "async-std", "async_std", "walkdir", "fs-err", "fs_err",
    "dirs", "directories", "memmap", "cap-std", "log", "tracing", "env_logger", "curl", "attohttpc", "socket2", "mio",
];

/// Production part of a source file: before the single `#[cfg(test)]`, which must open `mod tests`.
/// A second marker is rejected, so no production code can hide between or after test blocks.
fn production(name: &str, src: &str) -> String {
    let marker = "#[cfg(test)]";
    let count = src.matches(marker).count();
    assert!(count <= 1, "{name}: more than one {marker}; keep one `mod tests` at the end");
    match src.find(marker) {
        None => src.to_string(),
        Some(i) => {
            let rest = src[i + marker.len()..].trim_start();
            assert!(rest.starts_with("mod tests {") || rest.starts_with("mod tests{"), "{name}: {marker} must open `mod tests`");
            src[..i].to_string()
        }
    }
}

#[test]
fn no_disk_network_or_printing_in_production_code() {
    for (name, src) in FILES {
        let prod = production(name, src);
        for bad in FORBIDDEN_CODE {
            assert!(!prod.contains(bad), "{name} uses `{bad}` in production code");
        }
    }
}

#[test]
fn the_split_helper_catches_a_marker_inside_the_file() {
    // a production fn after a first #[cfg(test)] block would be missed by a first-marker split
    let src = "fn a() {}\n#[cfg(test)]\nmod tests { fn t() {} }\n";
    assert_eq!(production("x", src), "fn a() {}\n");
    let src2 = "fn a() {}\n#[cfg(test)]\nmod tests { fn t() {} }\n#[cfg(test)]\nmod tests2 { }\n";
    let r = std::panic::catch_unwind(|| production("y", src2));
    assert!(r.is_err(), "a second cfg(test) block that is not `mod tests` must be rejected");
}

#[test]
fn cargo_toml_has_no_io_or_logging_dependencies() {
    let deps: String = CARGO_TOML
        .lines()
        .skip_while(|l| !l.trim().starts_with("[dependencies"))
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(deps.contains("image"), "sanity: the dependency section was found");
    for line in deps.lines() {
        let name = line.split(['=', ' ']).next().unwrap_or("").trim().trim_matches('"');
        for bad in FORBIDDEN_DEPS {
            assert!(name != *bad, "forbidden dependency `{bad}` in Cargo.toml: {line}");
        }
    }
    // the image crate must stay minimal: no default features
    assert!(deps.contains("default-features = false"));
}
