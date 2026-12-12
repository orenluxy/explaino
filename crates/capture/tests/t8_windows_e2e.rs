//! T8 Windows end-to-end: real Notepad, a real WinForms form with a password box, the real
//! clipboard. Ignored by default; it drives the desktop and the user's clipboard.
//!
//! How CI runs it (windows-latest has an interactive desktop session), after `cargo build`:
//!
//! ```powershell
//! $env:T8_E2E = '1'
//! cargo test --locked -p capture --test t8_windows_e2e -- --ignored --test-threads=1
//! # optional, needs Edge and network: also checks browser_url
//! $env:T8_E2E_BROWSER = '1'
//! cargo test --locked -p capture --test t8_windows_e2e -- --ignored --test-threads=1 browser
//! ```
//!
//! `--test-threads=1` is required: every test uses the one system clipboard and the foreground.
#![cfg(windows)]

use std::process::{Child, Command};
use std::time::{Duration, Instant};

use capture::selection::{capture_target, read_selection, SelectionPolicy, Target};
use capture::selection_core::clipboard::ClipboardReport;
use capture::selection_core::flow::{NoText, Source};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::DataExchange::{
    CloseClipboard, CountClipboardFormats, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardOwner, GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomationTextPattern, SupportedTextSelection_None, UIA_TextPatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY,
    VK_CONTROL, VK_MENU, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, FindWindowW, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId, MSG,
    PeekMessageW, PostMessageW, SetForegroundWindow, ShowWindow, TranslateMessage, HWND_MESSAGE, PM_REMOVE,
    SW_RESTORE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE,
};

const CF_UNICODETEXT: u32 = 13;
const CF_TEXT: u32 = 1;
const CF_OEMTEXT: u32 = 7;
const CF_LOCALE: u32 = 16;

fn enabled(var: &str) -> bool {
    std::env::var(var).is_ok_and(|v| v == "1")
}

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send(inputs: &[INPUT]) {
    unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    std::thread::sleep(Duration::from_millis(150));
}

fn ctrl(c: u8) {
    let k = VIRTUAL_KEY(u16::from(c));
    send(&[key(VK_CONTROL, false), key(k, false), key(k, true), key(VK_CONTROL, true)]);
}

fn wait_window(class: Option<PCWSTR>, title: Option<&str>) -> HWND {
    let t = title.map(HSTRING::from);
    let start = Instant::now();
    loop {
        let h = unsafe {
            FindWindowW(class.unwrap_or(PCWSTR::null()), t.as_ref().map(|s| PCWSTR(s.as_ptr())).unwrap_or(PCWSTR::null()))
        };
        if let Ok(h) = h {
            if !h.0.is_null() {
                return h;
            }
        }
        assert!(start.elapsed() < Duration::from_secs(20), "window did not appear");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Test-harness only: the product never does this.
fn bring_to_front(h: HWND) {
    unsafe {
        let _ = ShowWindow(h, SW_RESTORE);
        // An Alt tap lets this process take the foreground (foreground lock rules).
        SendInput(&[key(VK_MENU, false), key(VK_MENU, true)], std::mem::size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(h);
    }
    let start = Instant::now();
    while unsafe { GetForegroundWindow() } != h {
        assert!(start.elapsed() < Duration::from_secs(5), "could not bring the test window to the front");
        std::thread::sleep(Duration::from_millis(100));
        unsafe {
            let _ = SetForegroundWindow(h);
        }
    }
    std::thread::sleep(Duration::from_millis(300));
}

/// Owner window for clipboard writes by the test itself.
struct Owner(HWND);
impl Owner {
    fn new() -> Self {
        let h = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .expect("owner window");
        Owner(h)
    }
    fn open(&self) {
        let start = Instant::now();
        while unsafe { OpenClipboard(Some(self.0)) }.is_err() {
            assert!(start.elapsed() < Duration::from_secs(5), "clipboard busy");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn put(format: u32, bytes: &[u8]) {
    unsafe {
        let g = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).unwrap();
        let p = GlobalLock(g) as *mut u8;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(g);
        if SetClipboardData(format, Some(HANDLE(g.0))).is_err() {
            let _ = GlobalFree(Some(g));
            panic!("SetClipboardData failed");
        }
    }
}

fn private_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("T8-E2E-Private-Format")) }
}

fn set_sentinel(owner: &Owner) {
    owner.open();
    unsafe { EmptyClipboard().unwrap() };
    let mut text: Vec<u8> = Vec::new();
    for u in "SENTINEL ÄÖ שלום".encode_utf16().chain(std::iter::once(0)) {
        text.extend_from_slice(&u.to_le_bytes());
    }
    put(CF_UNICODETEXT, &text);
    put(private_format(), &[1, 2, 3, 4, 0, 5]);
    unsafe { CloseClipboard().unwrap() };
}

fn clear(owner: &Owner) {
    owner.open();
    unsafe {
        EmptyClipboard().unwrap();
        CloseClipboard().unwrap();
    }
}

/// Registered formats our restore adds to keep its write out of Clipboard History.
fn exclusion_formats() -> Vec<u32> {
    [
        w!("ExcludeClipboardContentFromMonitorProcessing"),
        w!("CanIncludeInClipboardHistory"),
        w!("CanUploadToCloudClipboard"),
    ]
    .into_iter()
    .map(|n| unsafe { RegisterClipboardFormatW(n) })
    .collect()
}

/// Every memory-handle format with its bytes, in enumeration order. Synthesized text formats
/// are skipped (Windows re-creates them from CF_UNICODETEXT with locale-dependent bytes), and so
/// are the three history-exclusion markers: a non-empty restore adds them on purpose (privacy
/// trade-off), so it is byte-exact for every ORIGINAL format, not for the whole clipboard.
fn dump(owner: &Owner) -> Vec<(u32, Vec<u8>)> {
    let skip = exclusion_formats();
    owner.open();
    let mut out = Vec::new();
    unsafe {
        let mut f = EnumClipboardFormats(0);
        while f != 0 {
            if ![CF_TEXT, CF_OEMTEXT, CF_LOCALE].contains(&f) && !skip.contains(&f) {
                if let Ok(h) = GetClipboardData(f) {
                    let g = HGLOBAL(h.0);
                    let n = GlobalSize(g);
                    let p = GlobalLock(g) as *const u8;
                    if !p.is_null() {
                        out.push((f, std::slice::from_raw_parts(p, n).to_vec()));
                        let _ = GlobalUnlock(g);
                    }
                }
            }
            f = EnumClipboardFormats(f);
        }
        CloseClipboard().unwrap();
    }
    out
}

fn clipboard_only() -> SelectionPolicy {
    SelectionPolicy { use_uia: false, ..SelectionPolicy::default() }
}

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

/// Answers the messages of this thread's windows. Our clipboard owner window lives on the test
/// thread. When another app copies, Windows sends that window `WM_DESTROYCLIPBOARD` and the
/// copying app waits for the answer; a thread that blocks without pumping stalls the copy (a copy
/// timeout in the product). The test therefore never blocks in `read_selection` on its own.
fn pump_messages() {
    unsafe {
        let mut m = MSG::default();
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

/// `read_selection` on a helper thread while this thread keeps pumping messages.
fn read_pumped(t: &Target, p: &SelectionPolicy) -> capture::selection::SelectionOutcome {
    let start = Instant::now();
    let seq0 = unsafe { GetClipboardSequenceNumber() };
    let mut first_change = false;
    let out = std::thread::scope(|s| {
        let h = s.spawn(|| read_selection(t, p));
        while !h.is_finished() {
            pump_messages();
            if !first_change && unsafe { GetClipboardSequenceNumber() } != seq0 {
                first_change = true;
                let o = unsafe { GetClipboardOwner() }.ok().filter(|h| !h.0.is_null());
                let mut pid = 0u32;
                if let Some(h) = o {
                    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
                }
                eprintln!(
                    "[clip first-change] after {:?}, owner class {:?}, owner pid {pid}, target class {:?}",
                    start.elapsed(),
                    o.map(class_of),
                    class_of(HWND(t.hwnd as *mut _))
                );
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        h.join().expect("read thread")
    });
    eprintln!("[clip read_pumped] took {:?}, clipboard report {:?}", start.elapsed(), out.clipboard);
    out
}

fn class_of(h: HWND) -> String {
    let mut b = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

/// CI diagnostics for a clipboard step that failed. Numbers and window class names only, never
/// content. It repeats the keystroke by hand (with the test thread pumping) so the log shows
/// whether the target copies at all on this machine, and which of the two seen causes applies:
/// no copy at all (input not delivered) or a copy the product did not take (owner or timing).
fn clip_probe(label: &str, t: &Target, owner: &Owner) {
    let fg = unsafe { GetForegroundWindow() };
    eprintln!(
        "[clip {label}] foreground class={:?} is_target={} test_owns_clipboard={}",
        class_of(fg),
        fg.0 as isize == t.hwnd,
        unsafe { GetClipboardOwner() }.map(|h| h == owner.0).unwrap_or(false)
    );
    let size = std::mem::size_of::<INPUT>() as i32;
    let c = VIRTUAL_KEY(u16::from(b'C'));
    let inputs = [key(VK_CONTROL, false), key(c, false), key(c, true), key(VK_CONTROL, true)];
    let seq0 = unsafe { GetClipboardSequenceNumber() };
    let sent = unsafe { SendInput(&inputs, size) };
    let start = Instant::now();
    let mut seen = None;
    while start.elapsed() < Duration::from_secs(3) {
        pump_messages();
        if unsafe { GetClipboardSequenceNumber() } != seq0 {
            seen = Some(start.elapsed());
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let owner_h = unsafe { GetClipboardOwner() }.ok().filter(|h| !h.0.is_null());
    let owner_now = owner_h.map(class_of);
    let owner_pid = owner_h.map(|h| {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        pid
    });
    let counted = owner_pid.is_some_and(|p| p == t.pid || Some(p) == t.app_pid);
    eprintln!(
        "[clip {label}] probe Ctrl+C: SendInput returned {sent}/4, seq {seq0} -> {}, change after {:?} (product copy_timeout {:?}), owner class {:?}",
        unsafe { GetClipboardSequenceNumber() },
        seen,
        SelectionPolicy::default().wait.copy_timeout,
        owner_now
    );
    eprintln!(
        "[clip {label}] owner pid {:?}, target pid {}, app pid {:?}, owner would count as ours: {counted}",
        owner_pid, t.pid, t.app_pid
    );
}

fn target_for(h: HWND) -> Target {
    let t = capture_target().expect("foreground target");
    assert_eq!(t.hwnd, h.0 as isize, "the test window must be foreground");
    t
}

/// CI diagnostics, never content: what UI Automation sees at the focus (class names, ids, which
/// patterns exist, how many selection ranges, text LENGTHS only). Printed so a failed run on a
/// machine we cannot reach tells us what the control looks like.
fn diag(label: &str, t: &Target) {
    eprintln!("[diag {label}] target class={:?} process={:?} uwp_host={}", t.class_name, t.process_name, t.is_uwp_host());
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(a) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) else {
            eprintln!("[diag {label}] no UIA client");
            return;
        };
        let Ok(el) = a.GetFocusedElement() else {
            eprintln!("[diag {label}] no focused UIA element");
            return;
        };
        let class = el.CurrentClassName().map(|b| b.to_string()).unwrap_or_default();
        let id = el.CurrentAutomationId().map(|b| b.to_string()).unwrap_or_default();
        let ctl = el.CurrentControlType().map(|c| c.0).unwrap_or(-1);
        let pw = el.CurrentIsPassword().map(|b| b.as_bool()).ok();
        eprintln!("[diag {label}] focus class={class:?} automationId={id:?} controlType={ctl} isPassword={pw:?}");
        match el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) {
            Err(e) => eprintln!("[diag {label}] no TextPattern: {e}"),
            Ok(tp) => {
                let sel = tp.SupportedTextSelection().map(|s| s.0).unwrap_or(-1);
                eprintln!("[diag {label}] TextPattern yes, selectionSupport={sel} (none={})", SupportedTextSelection_None.0);
                match tp.GetSelection() {
                    Err(e) => eprintln!("[diag {label}] GetSelection failed: {e}"),
                    Ok(r) => {
                        let n = r.Length().unwrap_or(-1);
                        let lens: Vec<usize> = (0..n.max(0))
                            .map(|i| {
                                r.GetElement(i).and_then(|x| x.GetText(1_000_000)).map(|b| b.len()).unwrap_or(usize::MAX)
                            })
                            .collect();
                        eprintln!("[diag {label}] selection ranges={n} text_utf16_lengths={lens:?}");
                    }
                }
                if let Ok(all) = tp.DocumentRange().and_then(|r| r.GetText(1_000_000)) {
                    eprintln!("[diag {label}] document utf16 length={}", all.len());
                }
            }
        }
    }
}

/// Notepad loads its file and takes focus a moment after the window exists (the modern Notepad
/// much later than the old one), so a single Ctrl+A right after the window appears can hit an
/// empty or unfocused editor. Select all again until UI Automation reports a selection (UIA only:
/// the clipboard is not touched), at most 20 s; the real assertions follow.
fn select_all_until_selected(t: &Target) {
    let only_uia = SelectionPolicy { clipboard_fallback: false, ..SelectionPolicy::default() };
    let start = Instant::now();
    loop {
        ctrl(b'A');
        let o = read_selection(t, &only_uia);
        if o.text.is_some() {
            return;
        }
        eprintln!("[diag select-all] after {:?}: no selection yet, reason {:?}", start.elapsed(), o.reason);
        if start.elapsed() > Duration::from_secs(20) {
            diag("select-all gave up", t);
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[test]
#[ignore = "drives the Windows desktop and clipboard: set T8_E2E=1, run with --ignored --test-threads=1"]
fn t8_e2e_notepad_uia_then_clipboard_with_restore() {
    if !enabled("T8_E2E") {
        return;
    }
    let body = "T8 e2e line one\r\nשלום world 123";
    let dir = std::env::temp_dir().join("t8-e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t8-notepad.txt");
    std::fs::write(&file, body.as_bytes()).unwrap();
    let _np = Kill(Command::new("notepad.exe").arg(&file).spawn().expect("notepad"));
    let h = wait_window(Some(w!("Notepad")), None);
    bring_to_front(h);
    let t = target_for(h);
    select_all_until_selected(&t);

    let owner = Owner::new();
    set_sentinel(&owner);
    let before = dump(&owner);
    let seq0 = unsafe { GetClipboardSequenceNumber() };

    // 1. UI Automation path: text, clipboard never touched.
    let o = read_pumped(&t, &SelectionPolicy::default());
    if o.source != Some(Source::Uia) {
        diag("notepad uia step", &t);
    }
    assert_eq!(o.source, Some(Source::Uia), "reason {:?}", o.reason);
    assert_eq!(o.text.as_ref().map(|x| x.as_str().replace("\r\n", "\n")), Some(body.replace("\r\n", "\n")));
    assert_eq!(o.clipboard, ClipboardReport::Untouched);
    assert_eq!(unsafe { GetClipboardSequenceNumber() }, seq0, "UIA path must not touch the clipboard");

    // 2. Forced clipboard path: same text, every original format restored byte for byte.
    let o = read_pumped(&t, &clipboard_only());
    if o.source != Some(Source::Clipboard) {
        diag("notepad clipboard step", &t);
        clip_probe("notepad", &t, &owner);
    }
    assert_eq!(o.source, Some(Source::Clipboard), "reason {:?}", o.reason);
    assert_eq!(o.text.as_ref().map(|x| x.as_str().replace("\r\n", "\n")), Some(body.replace("\r\n", "\n")));
    assert_eq!(o.clipboard, ClipboardReport::Restored);
    assert_eq!(dump(&owner), before, "clipboard restored exactly");

    // 3. Empty clipboard stays empty.
    clear(&owner);
    let o = read_pumped(&t, &clipboard_only());
    assert_eq!(o.clipboard, ClipboardReport::Restored);
    assert_eq!(unsafe { CountClipboardFormats() }, 0, "our copied text must not stay behind");

    unsafe {
        let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// The form is compiled into its own `t8form.exe`. Hosted in `powershell.exe` it would sit in the
/// terminal blocklist by process name (correct product behaviour: a PowerShell console must never
/// get Ctrl+C), and the test would measure that instead of the password logic.
const FORM_CS: &str = r#"
using System;
using System.Windows.Forms;
static class P {
    [STAThread]
    static void Main() {
        Form f = new Form();
        f.Text = "T8 password form";
        TextBox plain = new TextBox();
        plain.Text = "visible text";
        plain.Top = 10; plain.Width = 200;
        TextBox pw = new TextBox();
        pw.Text = "hunter2";
        pw.UseSystemPasswordChar = true;
        pw.Top = 40; pw.Width = 200;
        f.Controls.Add(plain); f.Controls.Add(pw);
        f.Shown += delegate { f.Activate(); plain.Focus(); plain.SelectAll(); };
        Application.Run(f);
    }
}
"#;

/// Builds `t8form.exe` with the .NET Framework C# compiler that ships with Windows.
fn build_form() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("t8-e2e-form");
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("t8form.cs");
    let exe = dir.join("t8form.exe");
    std::fs::write(&src, FORM_CS).unwrap();
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| String::from("C:\\Windows"));
    let csc = std::path::Path::new(&windir).join("Microsoft.NET").join("Framework64").join("v4.0.30319").join("csc.exe");
    let out = Command::new(&csc)
        .args(["/nologo", "/target:winexe", "/reference:System.Windows.Forms.dll"])
        .arg(format!("/out:{}", exe.display()))
        .arg(&src)
        .output()
        .unwrap_or_else(|e| panic!("could not run {}: {e}", csc.display()));
    assert!(
        out.status.success(),
        "csc failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    exe
}

#[test]
#[ignore = "drives the Windows desktop and clipboard: set T8_E2E=1, run with --ignored --test-threads=1"]
fn t8_e2e_password_box_gives_nothing_and_never_touches_clipboard() {
    if !enabled("T8_E2E") {
        return;
    }
    let _form = Kill(Command::new(build_form()).spawn().expect("t8form.exe"));
    let h = wait_window(None, Some("T8 password form"));
    bring_to_front(h);

    let owner = Owner::new();
    let t = target_for(h);
    // Warm-up: the first Ctrl+C in a freshly started managed form can take longer than the
    // product's copy timeout on a cold CI machine. One manual copy (not part of the assertions)
    // makes the form ready, so the product read below measures the product and not .NET start-up.
    clip_probe("warmup", &t, &owner);
    set_sentinel(&owner);
    let before = dump(&owner);

    // Plain box first: proves the form is readable at all.
    let o = read_pumped(&t, &SelectionPolicy::default());
    if o.text.as_ref().map(|x| x.as_str()) != Some("visible text") {
        diag("form plain box", &t);
        clip_probe("form", &t, &owner);
    }
    assert_eq!(o.text.as_ref().map(|x| x.as_str()), Some("visible text"), "reason {:?}", o.reason);

    // Tab into the password box (WinForms selects its text on entry).
    send(&[key(VK_TAB, false), key(VK_TAB, true)]);
    for policy in [SelectionPolicy::default(), clipboard_only()] {
        let seq0 = unsafe { GetClipboardSequenceNumber() };
        let o = read_pumped(&t, &policy);
        if o.reason != Some(NoText::Password) {
            diag("form password box", &t);
        }
        assert_eq!(o.text, None);
        assert_eq!(o.reason, Some(NoText::Password));
        assert_eq!(o.clipboard, ClipboardReport::Untouched);
        assert_eq!(unsafe { GetClipboardSequenceNumber() }, seq0, "password path must not touch the clipboard");
    }
    assert_eq!(dump(&owner), before);
}

#[test]
#[ignore = "needs Edge and network: set T8_E2E=1 and T8_E2E_BROWSER=1, run with --ignored"]
fn t8_e2e_browser_url_from_edge() {
    if !(enabled("T8_E2E") && enabled("T8_E2E_BROWSER")) {
        return;
    }
    let profile = std::env::temp_dir().join("t8-edge-profile");
    let _edge = Kill(
        Command::new(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe")
            .arg(format!("--user-data-dir={}", profile.display()))
            .args(["--no-first-run", "--new-window", "https://example.com/t8"])
            .spawn()
            .expect("msedge"),
    );
    let start = Instant::now();
    loop {
        let t = capture_target();
        if let Some(t) = t.filter(|t| t.process_name == "msedge.exe") {
            if let Some(u) = capture::uia::browser_url(&t) {
                assert_eq!(u, "https://example.com/t8");
                return;
            }
        }
        assert!(start.elapsed() < Duration::from_secs(30), "no URL read from Edge");
        std::thread::sleep(Duration::from_millis(500));
    }
}
