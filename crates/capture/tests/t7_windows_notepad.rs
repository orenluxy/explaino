//! Windows-only end-to-end test of T7: capture the Notepad window.
//!
//! CI (windows-latest, an interactive desktop session is required):
//!   set CAPTURE_WIN_E2E=1
//!   cargo test -p capture --test t7_windows_notepad -- --ignored --nocapture
//! It is `#[ignore]` so a plain `cargo test` never opens windows, and it also returns early
//! without the env var. It starts Notepad, brings it to the front, captures it, and checks the
//! PNG is non-empty and has exactly the size of the window's visible rect.
#![cfg(windows)]

use capture::blocklist::{Blocklist, Decision};
use contracts::{BlockAction, BlockRule};
use capture::geometry::{clamp_to, CaptureError, Limits};
use capture::screen::capture_window;
use capture::window::{ensure_per_monitor_v2, foreground_facts};
use std::process::Command;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow};

fn enabled() -> bool {
    std::env::var("CAPTURE_WIN_E2E").map(|v| v == "1").unwrap_or(false)
}

struct Kill(std::process::Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = Command::new("taskkill").args(["/IM", "notepad.exe", "/F"]).output();
    }
}

fn notepad_in_front() -> bool {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        // SAFETY: plain Win32 calls; a null handle is handled by `Ok`.
        unsafe {
            if let Ok(h) = FindWindowW(w!("Notepad"), None) {
                let _ = SetForegroundWindow(h);
            }
        }
        if let Ok(f) = foreground_facts() {
            if f.info.process_name.to_ascii_lowercase().starts_with("notepad") {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    false
}

#[test]
#[ignore = "needs an interactive Windows desktop; run with CAPTURE_WIN_E2E=1 -- --ignored"]
fn captures_notepad_window_matching_its_rect() {
    if !enabled() {
        return;
    }
    ensure_per_monitor_v2();
    let _kill = Kill(Command::new("notepad.exe").spawn().expect("start notepad"));
    assert!(notepad_in_front(), "notepad never became the foreground window");

    let limits = Limits { max_edge: 100_000, max_bytes: usize::MAX };
    let got = capture_window(&|_| true, None, &[], &limits).expect("capture");
    assert!(got.attachment.bytes_len > 0);
    assert_eq!(got.attachment.bytes_len, got.attachment.bytes.len());

    let expect = clamp_to(&got.facts.rect, &got.facts.monitor).expect("window on a monitor");
    assert_eq!(got.original_size, (expect.width, expect.height));

    let dec = png::Decoder::new(std::io::Cursor::new(&got.attachment.bytes[..]));
    let rd = dec.read_info().expect("valid png");
    let info = rd.info();
    assert_eq!((info.width, info.height), (expect.width, expect.height));
    assert!(info.width > 0 && info.height > 0);
    assert!(got.facts.dpi >= 96);
}

#[test]
#[ignore = "needs an interactive Windows desktop; run with CAPTURE_WIN_E2E=1 -- --ignored"]
fn blocked_notepad_yields_no_screenshot() {
    if !enabled() {
        return;
    }
    ensure_per_monitor_v2();
    let _kill = Kill(Command::new("notepad.exe").spawn().expect("start notepad"));
    assert!(notepad_in_front(), "notepad never became the foreground window");
    let bl = Blocklist::from_rules(&[BlockRule { pattern: "notepad".into(), action: BlockAction::Never }]).expect("rules");
    let allow = |w: &capture::blocklist::WindowInfo| matches!(bl.check(w), Decision::Allow);
    let err = capture_window(&allow, None, &[], &Limits::default()).unwrap_err();
    assert_eq!(err, CaptureError::Blocked);
}
