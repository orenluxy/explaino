//! The contract between the web pages and the glue, as plain data. No Tauri here, so it compiles
//! and is tested on Linux.
//!
//! The command names are the ones `appcore::App::invoke` knows (`crates/appcore/src/app.rs`) and the
//! ones the pages invoke (`ui/*/ipc.ts`). The tests below compare four things, so a rename on one
//! side fails here and not on a Windows machine:
//! 1. the name lists: `COMMANDS`, `commands.rs`, `App::invoke`, the pages;
//! 2. per command, the argument NAMES of the page call against the Rust parameters;
//! 3. `rename_all = "snake_case"` on every command, and that each body calls the appcore method of
//!    the same name (and no other);
//! 4. the per-window capability files against what each page invokes.

use std::time::Duration;

pub use appcore::wire::names::{
    EV_MENU_OPEN, EV_POPUP_APPEARANCE, EV_POPUP_CONTEXT, EV_POPUP_SENT, EV_POPUP_STREAM, EV_POPUP_TURN, EV_PREVIEW_SHOW, MENU,
    POPUP, PREVIEW,
};
use appcore::wire::MenuOpenPayload;

include!("command_names.rs");

/// The commands that are NOT in `App::invoke`: the self-test screen calls `crates/selftest`
/// directly (`ui/selftest/ipc.ts`), `ui_ready` is the page telling the shell it mounted, and the two
/// region commands (`ui/region/ipc.ts`) need the window first (hide it before the capture), then reach
/// appcore only through its glue entry point `App::region_selected` (`Host::finish_region`).
pub const GLUE_COMMANDS: [&str; 5] = ["selftest_run", "selftest_copy", "ui_ready", "region_done", "region_cancel"];

/// `App::tick` runs the engine's expiry checks. appcore: "Call from a timer (about every 30 s)".
pub const TICK_INTERVAL: Duration = Duration::from_secs(30);

/// Window labels (they are the keys of `src-tauri/tauri.conf.json` and `capabilities/default.json`).
pub const SETTINGS: &str = "settings";
pub const SELFTEST: &str = "selftest";
pub const REGION: &str = "region";
pub const WIZARD: &str = "wizard";

/// Logical size of the mini menu; the same numbers as the `menu` window in `tauri.conf.json`
/// (a test below reads the config and compares).
pub const MENU_SIZE: (u32, u32) = (240, 176);
/// Logical size of the answer popup (`popup` window in `tauri.conf.json`).
pub const POPUP_SIZE: (u32, u32) = (420, 260);

/// The `menu_open` payload: the cursor in physical pixels, camelCase (`ui/menu/ipc.ts`).
pub fn menu_open_payload(cursor: (i32, i32)) -> serde_json::Value {
    // Serializing two integers cannot fail; `Null` is only the unreachable fallback.
    serde_json::to_value(MenuOpenPayload { cursor_x: cursor.0, cursor_y: cursor.1 }).unwrap_or(serde_json::Value::Null)
}

/// `YYYY-MM-DD` (UTC) of a unix time, for `AppInfo.updated_date`. Days-to-date is the standard
/// civil-calendar conversion (proleptic Gregorian), so no date crate is needed for one string.
pub fn date_from_unix(secs: u64) -> String {
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Parse the JSON text appcore hands to the emitter. Text that is not JSON is dropped by the caller.
pub fn parse_payload(payload_json: &str) -> Option<serde_json::Value> {
    serde_json::from_str(payload_json).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use appcore::testkit::Rig;
    use std::collections::BTreeSet;

    fn ui_source(name: &str) -> String {
        let path = format!("{}/../ui/{name}/ipc.ts", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"))
    }

    /// Quoted snake_case words that sit on a line which invokes a command: `call("x")`, `invoke("x")`,
    /// `get: "x"` inside the `CMD` table, `export const CMD_X = "x"`.
    fn invoked_names(src: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut in_cmd_table = false;
        for line in src.lines() {
            let t = line.trim();
            if t.starts_with("//") || t.starts_with('*') {
                continue;
            }
            if t.starts_with("export const CMD = {") {
                in_cmd_table = true;
                continue;
            }
            if in_cmd_table && t.starts_with('}') {
                in_cmd_table = false;
            }
            let relevant = in_cmd_table
                || t.contains("call<")
                || t.contains("call(")
                || t.contains("call(\"")
                || t.contains("invoke(\"")
                || t.contains("invoke<")
                || t.starts_with("export const CMD_");
            if !relevant {
                continue;
            }
            for (i, part) in t.split('"').enumerate() {
                let quoted = i % 2 == 1;
                let snake = !part.is_empty()
                    && part.contains('_')
                    && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
                if quoted && snake {
                    out.insert(part.to_string());
                }
            }
        }
        out
    }


    fn commands_src() -> String {
        std::fs::read_to_string(format!("{}/src/commands.rs", env!("CARGO_MANIFEST_DIR"))).expect("commands.rs")
    }

    /// Split at commas that are not inside `<>`, `()`, `[]` or `{}`.
    fn split_top(s: &str) -> Vec<String> {
        let (mut out, mut cur, mut depth) = (Vec::new(), String::new(), 0i32);
        let mut prev = ' ';
        for c in s.chars() {
            match c {
                '<' | '(' | '[' | '{' => depth += 1,
                '>' if prev == '-' => {} // the arrow of a closure type is not a bracket
                '>' | ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    out.push(std::mem::take(&mut cur));
                    prev = c;
                    continue;
                }
                _ => {}
            }
            cur.push(c);
            prev = c;
        }
        if !cur.trim().is_empty() {
            out.push(cur);
        }
        out.into_iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
    }

    /// The arguments of `a.<name>(...)` in a command body as plain tokens: a leading `&` is dropped, and a
    /// struct literal `T { a, b }` is flattened to its fields. `Default::default()` stays as it is.
    fn call_arg_tokens(body: &str, name: &str) -> Vec<String> {
        let start = body.find(&format!("|a| a.{name}(")).expect("call") + format!("|a| a.{name}(").len();
        let mut depth = 1;
        let mut end = start;
        for (k, c) in body[start..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = start + k;
                        break;
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for arg in split_top(&body[start..end]) {
            if let (Some(o), Some(c)) = (arg.find('{'), arg.rfind('}')) {
                for field in split_top(&arg[o + 1..c]) {
                    // `name: value` -> value; shorthand `name` -> name
                    out.push(field.rsplit(':').next().unwrap_or("").trim().to_string());
                }
            } else {
                out.push(arg.trim_start_matches('&').trim().to_string());
            }
        }
        out
    }

    /// One parsed command of `commands.rs`.
    struct RustCommand {
        has_snake_case_attr: bool,
        /// Parameters that come from the page (State injections removed).
        args: Vec<String>,
        body: String,
    }

    fn rust_commands(src: &str) -> std::collections::BTreeMap<String, RustCommand> {
        let mut out = std::collections::BTreeMap::new();
        let lines: Vec<&str> = src.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let Some(rest) = line.strip_prefix("async fn ") else { continue };
            let Some(open) = rest.find('(') else { continue };
            let name = rest[..open].to_string();
            if !COMMANDS.contains(&name.as_str()) {
                continue; // `call` / `call_r` helpers
            }
            // Signature: from here to the line that ends with `{`.
            let mut sig = String::new();
            let mut j = i;
            loop {
                sig.push_str(lines[j]);
                sig.push(' ');
                if lines[j].trim_end().ends_with('{') {
                    break;
                }
                j += 1;
            }
            let params_text = &sig[sig.find('(').expect("open") + 1..sig.rfind(") ->").expect("return type")];
            let args = split_top(params_text)
                .into_iter()
                .filter_map(|p| {
                    let (n, ty) = p.split_once(':')?;
                    let ty = ty.trim();
                    (!(ty.starts_with("Core<") || ty.starts_with("State<") || ty.starts_with("tauri::WebviewWindow"))).then(|| n.trim().to_string())
                })
                .collect();
            let mut body = String::new();
            for l in &lines[j + 1..] {
                if *l == "}" {
                    break;
                }
                body.push_str(l);
                body.push('\n');
            }
            let attr_line = lines[..i].iter().rev().find(|l| !l.trim().is_empty()).copied().unwrap_or("");
            out.insert(
                name,
                RustCommand { has_snake_case_attr: attr_line.trim() == "#[tauri::command(rename_all = \"snake_case\")]", args, body },
            );
        }
        out
    }

    fn strip_comments(src: &str) -> String {
        src.lines()
            .filter(|l| {
                let t = l.trim_start();
                !(t.starts_with("//") || t.starts_with("/*") || t.starts_with('*'))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Keys of the object literal that starts at `{` (index into `s`): `{ a, b: x, ...rest }`.
    fn object_keys(s: &str, open: usize) -> (Vec<String>, bool) {
        let mut depth = 0;
        let mut end = open;
        for (k, c) in s[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + k;
                        break;
                    }
                }
                _ => {}
            }
        }
        let mut keys = Vec::new();
        let mut spread = false;
        for item in split_top(&s[open + 1..end]) {
            if item.starts_with("...") {
                spread = true;
            } else {
                keys.push(item.split(':').next().unwrap_or("").trim().to_string());
            }
        }
        (keys, spread)
    }

    /// Fields of `interface <name> { a: T; b?: U }` in a TypeScript source.
    fn interface_fields(src: &str, name: &str) -> BTreeSet<String> {
        let at = src.find(&format!("interface {name} {{")).unwrap_or_else(|| panic!("no interface {name}"));
        let body = &src[src[at..].find('{').expect("brace") + at + 1..];
        let body = &body[..body.find('}').expect("end")];
        body.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with("//") && !l.starts_with("/*") && !l.starts_with('*'))
            .filter_map(|l| l.split(':').next())
            .map(|k| k.trim().trim_end_matches('?').to_string())
            .collect()
    }

    /// For one page: command name -> the argument names of its invocation(s). An invocation is a command
    /// name (a quoted literal, or a constant that holds one) that directly follows `(`.
    fn page_calls(page: &str) -> std::collections::BTreeMap<String, BTreeSet<String>> {
        let raw = ui_source(page);
        let src = strip_comments(&raw);
        // Aliases: `export const CMD_X = "name"` and `key: "name"` inside `export const CMD = {`.
        let mut tokens: Vec<(String, String)> = COMMANDS.iter().map(|n| (format!("\"{n}\""), n.to_string())).collect();
        let mut in_table = false;
        for line in src.lines() {
            let t = line.trim();
            if t.starts_with("export const CMD = {") {
                in_table = true;
                continue;
            }
            if in_table && t.starts_with('}') {
                in_table = false;
            }
            if let Some(rest) = t.strip_prefix("export const CMD_") {
                if let Some((id, val)) = rest.split_once('=') {
                    let name = val.trim().trim_end_matches(';').trim_matches('"').to_string();
                    tokens.push((format!("CMD_{}", id.trim()), name));
                }
            } else if in_table {
                if let Some((key, val)) = t.split_once(':') {
                    let name = val.trim().trim_end_matches(',').trim_matches('"').to_string();
                    tokens.push((format!("CMD.{}", key.trim()), name));
                }
            }
        }
        let mut out: std::collections::BTreeMap<String, BTreeSet<String>> = std::collections::BTreeMap::new();
        for (tok, name) in tokens.into_iter().filter(|(_, n)| COMMANDS.contains(&n.as_str())) {
            let mut from = 0;
            while let Some(p) = src[from..].find(&tok) {
                let at = from + p;
                from = at + tok.len();
                if !src[..at].trim_end().ends_with('(') {
                    continue; // a definition, not an invocation
                }
                // The identifier must end here (CMD.get must not match CMD.getAll).
                if src[from..].chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                    continue;
                }
                let after = src[from..].trim_start();
                let mut keys = BTreeSet::new();
                if let Some(rest) = after.strip_prefix(',') {
                    let rest_start = src.len() - rest.len();
                    let rest_trim = rest.trim_start();
                    if rest_trim.starts_with('{') {
                        let open = src.len() - rest_trim.len();
                        let (ks, spread) = object_keys(&src, open);
                        keys.extend(ks);
                        if spread {
                            // `{ ...payload }` where payload is a `MenuChoosePayload` (ui/menu/ipc.ts).
                            assert_eq!(page, "menu", "unexpected object spread in {page}");
                            keys.extend(interface_fields(&raw, "MenuChoosePayload"));
                        }
                    }
                    let _ = rest_start;
                }
                out.entry(name.clone()).or_default().extend(keys);
            }
        }
        out
    }

    fn all_page_calls() -> std::collections::BTreeMap<String, BTreeSet<String>> {
        let mut all: std::collections::BTreeMap<String, BTreeSet<String>> = std::collections::BTreeMap::new();
        for page in pages() {
            for (name, keys) in page_calls(&page) {
                let e = all.entry(name.clone()).or_default();
                // The same command from two pages must use the same names.
                if !e.is_empty() && !keys.is_empty() {
                    assert_eq!(*e, keys, "pages disagree on the arguments of {name}");
                }
                e.extend(keys);
            }
        }
        all
    }

    /// Windows with no `ipc.ts` and no app command (static pages). None today: the wizard has its own.
    const STATIC_WINDOWS: [&str; 0] = [];

    fn conf() -> serde_json::Value {
        serde_json::from_str(
            &std::fs::read_to_string(format!("{}/tauri.conf.json", env!("CARGO_MANIFEST_DIR"))).expect("tauri.conf.json"),
        )
        .expect("config is JSON")
    }

    /// Window labels of `tauri.conf.json` minus the static pages. A new window with an ipc page is picked up
    /// here, so its `ui/<label>/ipc.ts` and its capability file are required (a missing file fails a test).
    fn pages() -> Vec<String> {
        let labels: Vec<String> = conf()["app"]["windows"]
            .as_array()
            .expect("windows")
            .iter()
            .map(|w| w["label"].as_str().expect("label").to_string())
            .filter(|l| !STATIC_WINDOWS.contains(&l.as_str()))
            .collect();
        assert!(labels.len() >= 5, "found only {} windows with pages", labels.len());
        labels
    }

    #[test]
    fn the_table_has_no_duplicates() {
        let set: BTreeSet<_> = COMMANDS.iter().collect();
        assert_eq!(set.len(), COMMANDS.len());
    }

    #[test]
    fn every_page_command_is_in_the_table_and_the_other_way_round() {
        let mut from_pages = BTreeSet::new();
        for page in pages() {
            from_pages.extend(invoked_names(&ui_source(&page)));
        }
        let table: BTreeSet<String> = COMMANDS.iter().map(|s| s.to_string()).collect();
        let missing_in_table: Vec<_> = from_pages.difference(&table).collect();
        // The table may be larger than what the pages use (`selftest_*` are checked here too), but a page
        // must never call something the glue lacks.
        assert!(missing_in_table.is_empty(), "pages call commands the glue does not register: {missing_in_table:?}");
        // Guard against a scanner that silently finds nothing.
        assert!(from_pages.len() >= 30, "scanner found only {} command names", from_pages.len());
    }

    #[test]
    fn every_appcore_command_is_in_the_table_and_dispatches() {
        let rig = Rig::new();
        for name in COMMANDS.iter().filter(|c| !GLUE_COMMANDS.contains(c)) {
            // Bad (empty) arguments are fine: the point is that the name is known to appcore.
            let r = rig.app.invoke(name, serde_json::json!({}));
            if let Err(e) = r {
                assert_ne!(e.code, "unknown_command", "appcore does not know {name}");
            }
        }
        // And the reverse: a name that is not in the table is unknown to appcore.
        let e = rig.app.invoke("definitely_not_a_command", serde_json::json!({})).unwrap_err();
        assert_eq!(e.code, "unknown_command");
    }

    #[test]
    fn the_table_matches_the_registered_tauri_commands() {
        // `commands.rs` lists every command once in `generate_handler!`. Reading the source keeps the
        // check on Linux, where Tauri is not compiled.
        let src = commands_src();
        for name in COMMANDS {
            let decl = format!("async fn {name}(");
            assert_eq!(src.matches(&decl).count(), 1, "commands.rs must define `{name}` exactly once");
            let listed = format!("    {name},");
            assert_eq!(src.matches(&listed).count(), 1, "commands.rs must register `{name}` exactly once");
        }
    }


    #[test]
    fn page_argument_names_match_the_rust_parameters_per_command() {
        let rust = rust_commands(&commands_src());
        // A parser that finds nothing must fail loudly, not pass.
        assert_eq!(rust.len(), COMMANDS.len(), "commands.rs parser found {} of {}", rust.len(), COMMANDS.len());
        let pages = all_page_calls();
        assert!(pages.len() >= 30, "page scanner found only {} commands", pages.len());
        let with_args = pages.values().filter(|k| !k.is_empty()).count();
        assert!(with_args >= 15, "page scanner found arguments for only {with_args} commands");
        for (name, cmd) in &rust {
            let Some(page_args) = pages.get(name) else {
                // Only a command no page invokes may be missing, and then it must take no page arguments
                // we cannot compare. Every command of the table is invoked today.
                panic!("no page invokes {name}");
            };
            assert_eq!(&cmd.args.iter().cloned().collect::<BTreeSet<_>>(), page_args, "argument names of {name}: Rust {:?} vs page {:?}", cmd.args, page_args);
        }
    }

    #[test]
    fn every_command_keeps_snake_case_argument_names() {
        let src = commands_src();
        let rust = rust_commands(&src);
        for (name, cmd) in &rust {
            assert!(cmd.has_snake_case_attr, "{name} must be `#[tauri::command(rename_all = \"snake_case\")]`");
        }
        // No other form of the attribute exists anywhere in the file.
        let code = strip_comments(&src);
        assert_eq!(code.matches("#[tauri::command").count(), COMMANDS.len());
        assert_eq!(code.matches("#[tauri::command(rename_all = \"snake_case\")]").count(), COMMANDS.len());
    }

    #[test]
    fn each_command_body_calls_the_appcore_method_of_the_same_name_and_no_other() {
        let rust = rust_commands(&commands_src());
        for (name, cmd) in rust.iter().filter(|(n, _)| !GLUE_COMMANDS.contains(&n.as_str())) {
            let expected = format!("|a| a.{name}(");
            assert!(cmd.body.contains(&expected), "{name} must delegate to `a.{name}(...)`; body:\n{}", cmd.body);
            assert_eq!(cmd.body.matches("|a| a.").count(), 1, "{name} must make exactly one appcore call");
            // The arguments of the call, as tokens, equal the page parameters in order: a constant, a default
            // or a dropped argument changes the list.
            assert_eq!(
                call_arg_tokens(&cmd.body, name),
                cmd.args.clone(),
                "{name}: the appcore call must pass exactly its page arguments, in order"
            );
        }
        // The two glue commands never go through `App`.
        for name in GLUE_COMMANDS {
            assert!(!rust[name].body.contains("|a| a."), "{name} must not call App");
        }
    }

    fn read_json(path: &str) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"))).expect("JSON")
    }

    fn keys_of(v: &serde_json::Value) -> BTreeSet<String> {
        v.as_object().expect("object").keys().cloned().collect()
    }

    #[test]
    fn capability_files_list_exactly_the_commands_each_page_invokes() {
        let kebab = |n: &str| format!("allow-{}", n.replace('_', "-"));
        let dir = format!("{}/capabilities", env!("CARGO_MANIFEST_DIR"));
        let pages = pages();
        let mut covered = BTreeSet::new();
        for page in &pages {
            let path = format!("{dir}/commands-{page}.json");
            let cap = read_json(&path);
            // Allow-list of keys: `webviews`, `remote`, `local` or any other widening fails here.
            let expected_keys: BTreeSet<String> =
                ["identifier", "description", "windows", "permissions"].iter().map(|k| k.to_string()).collect();
            assert_eq!(keys_of(&cap), expected_keys, "{path}: unexpected keys");
            assert_eq!(cap["identifier"], format!("commands-{page}"), "identifier of {path}");
            assert_eq!(cap["windows"], serde_json::json!([page]), "{path} must name only its own window");
            let listed: BTreeSet<String> =
                cap["permissions"].as_array().expect("permissions").iter().filter_map(|p| p.as_str().map(str::to_string)).collect();
            assert_eq!(listed.len(), cap["permissions"].as_array().expect("permissions").len(), "{path}: duplicate or non-string permission");
            let wanted: BTreeSet<String> = page_calls(page).keys().map(|n| kebab(n)).collect();
            assert!(!wanted.is_empty(), "page {page}: scanner found no commands");
            assert_eq!(listed, wanted, "{path} differs from the commands ui/{page}/ipc.ts invokes");
            covered.extend(wanted);
        }
        // Every command is reachable from at least one window, and no capability file is stray.
        let all: BTreeSet<String> = COMMANDS.iter().map(|n| kebab(n)).collect();
        assert_eq!(covered, all);
        let files: BTreeSet<String> = std::fs::read_dir(&dir)
            .expect("capabilities dir")
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        let expected: BTreeSet<String> =
            std::iter::once("default.json".to_string()).chain(pages.iter().map(|p| format!("commands-{p}.json"))).collect();
        assert_eq!(files, expected);
    }

    #[test]
    fn the_shared_capability_grants_exactly_the_two_event_permissions_to_pages_that_listen() {
        let def = read_json(&format!("{}/capabilities/default.json", env!("CARGO_MANIFEST_DIR")));
        let allowed_keys: BTreeSet<String> =
            ["$schema", "identifier", "description", "windows", "permissions"].iter().map(|k| k.to_string()).collect();
        assert_eq!(keys_of(&def), allowed_keys, "default.json: unexpected keys (webviews, remote, local ...)");
        assert_eq!(def["permissions"], serde_json::json!(["core:event:allow-listen", "core:event:allow-unlisten"]));
        // And it covers exactly the windows whose page registers an event listener (`ui/<label>/` calls `listen`):
        // a page with no listener gets no event permission (least privilege).
        let labels: BTreeSet<String> = conf()["app"]["windows"]
            .as_array()
            .expect("windows")
            .iter()
            .map(|w| w["label"].as_str().expect("label").to_string())
            .filter(|label| page_listens(label))
            .collect();
        assert!(!labels.is_empty());
        let windows: BTreeSet<String> = def["windows"].as_array().expect("windows").iter().map(|w| w.as_str().expect("str").to_string()).collect();
        assert_eq!(windows, labels);
    }

    /// True when a non-test source file under `ui/<label>/` calls `.listen`.
    fn page_listens(label: &str) -> bool {
        let dir = format!("{}/../ui/{label}", env!("CARGO_MANIFEST_DIR"));
        let Ok(entries) = std::fs::read_dir(&dir) else { return false };
        entries.filter_map(Result::ok).map(|e| e.path()).any(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            name.ends_with(".ts")
                && !name.contains(".test.")
                && !name.starts_with("mock")
                && std::fs::read_to_string(&p).map(|t| t.contains(".listen")).unwrap_or(false)
        })
    }

    /// Product code of a source file: everything before its test module.
    fn product_src(file: &str) -> String {
        let text = std::fs::read_to_string(format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR"))).expect("read src");
        text.split("#[cfg(test)]").next().unwrap_or("").to_string()
    }

    /// Lines of product code (all files) that CALL `name(` (any path prefix): not comments, not the `fn` itself.
    fn callers_of(name: &str) -> Vec<(String, String)> {
        let dir = format!("{}/src", env!("CARGO_MANIFEST_DIR"));
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&dir).expect("src dir") {
            let path = entry.expect("entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let file = path.file_name().expect("name").to_string_lossy().to_string();
            for line in product_src(&file).lines() {
                let t = line.trim_start();
                if t.starts_with("//") || t.contains(&format!("fn {name}(")) {
                    continue;
                }
                if t.contains(&format!("{name}(")) {
                    out.push((file.clone(), t.to_string()));
                }
            }
        }
        out
    }

    /// The text of `fn <name>` up to the next line that starts at the same indent with `}`.
    fn fn_text(src: &str, header: &str) -> String {
        let at = src.find(header).unwrap_or_else(|| panic!("no `{header}`"));
        let indent = src[..at].rsplit('\n').next().unwrap_or("").len();
        let end = src[at..].find(&format!("\n{}}}\n", " ".repeat(indent))).unwrap_or_else(|| panic!("no end of `{header}`"));
        src[at..at + end].to_string()
    }

    #[test]
    fn mark_user_exit_has_exactly_one_caller_and_it_is_the_quit_action() {
        // Any call form counts: `x.mark_user_exit()`, `Lifecycle::mark_user_exit(&life)`.
        let callers = callers_of("mark_user_exit");
        assert_eq!(callers.len(), 1, "mark_user_exit callers: {callers:?}");
        assert_eq!(callers[0].0, "host.rs");
        let quit = fn_text(&product_src("host.rs"), "    fn quit(&self) {");
        assert!(quit.contains("mark_user_exit("), "mark_user_exit must be called from fn quit only");
    }

    #[test]
    fn the_ui_is_ready_only_when_a_page_says_so() {
        let callers = callers_of("mark_ui_ready");
        assert_eq!(callers.len(), 1, "mark_ui_ready callers: {callers:?}");
        assert_eq!(callers[0].0, "commands.rs");
        let f = fn_text(&product_src("commands.rs"), "async fn ui_ready(");
        assert!(f.contains("mark_ui_ready("));
        // A page load event (wry fires `Finished` on error pages too) must never feed it.
        let run = product_src("run.rs");
        assert!(!run.contains("on_page_load") && !run.contains("PageLoadEvent"), "run.rs must not use page load events");
    }

    #[test]
    fn run_rs_keeps_the_watchdog_before_the_build_and_the_clean_exit_on_exit() {
        let run = product_src("run.rs");
        // `on_start` has one call, inside `watchdog_start`, which `lifecycle::launch` runs before `build_app`.
        assert_eq!(run.matches(".on_start(").count(), 1, "on_start must be called exactly once in run.rs");
        let watchdog = fn_text(&run, "    fn watchdog_start(&mut self) -> StartAction {");
        assert!(watchdog.contains(".on_start("), "on_start must be inside watchdog_start");
        assert!(!fn_text(&run, "fn setup(").contains(".on_start("), "setup runs after the windows exist");
        assert!(!fn_text(&run, "    fn build_app(&mut self) {").contains(".on_start("));
        // The launch function (pure, tested) is what `run()` calls.
        assert!(fn_text(&run, "pub fn run() {").contains("launch(&mut ports)"));
        // The clean-exit mark: once, in the `Exit` arm, and nowhere in the other arms.
        assert_eq!(run.matches("mark_clean_exit(").count(), 1);
        let exit_arm = run.split("RunEvent::Exit =>").nth(1).expect("an Exit arm");
        let exit_arm = exit_arm.split("_ => {}").next().expect("arm end");
        assert!(exit_arm.contains("mark_clean_exit(&life)"), "the clean-exit mark must be in the Exit arm");
        let requested_arm = run.split("RunEvent::ExitRequested").nth(1).expect("ExitRequested arm").split("RunEvent::Exit =>").next().expect("arm");
        assert!(!requested_arm.contains("mark_clean_exit"));
    }

    #[test]
    fn dates_match_known_unix_times() {
        assert_eq!(date_from_unix(0), "1970-01-01");
        assert_eq!(date_from_unix(86_399), "1970-01-01");
        assert_eq!(date_from_unix(86_400), "1970-01-02");
        assert_eq!(date_from_unix(951_782_400), "2000-02-29"); // a leap day
        assert_eq!(date_from_unix(1_798_761_599), "2026-12-31"); // 2026-12-31 23:59:59 UTC
        assert_eq!(date_from_unix(1_798_761_600), "2027-01-01");
        assert_eq!(date_from_unix(4_107_542_400), "2100-03-01"); // 2100 is not a leap year
    }

    #[test]
    fn saving_settings_pushes_the_appearance_event_to_the_popup_window() {
        // `popup://appearance` is emitted by appcore through the emitter the glue plugs in; the glue only
        // has to deliver (window label, event name) as given. This pins both names.
        let rig = Rig::new();
        let s = contracts::Settings { provider: Some(contracts::ProviderId::Anthropic), ..Default::default() };
        rig.app.settings_save(s).expect("settings save");
        rig.settle_emitter();
        let all = rig.emitter.all();
        assert!(all.iter().any(|(w, n, _)| w == POPUP && n == EV_POPUP_APPEARANCE), "events: {all:?}");
        for (_, _, payload) in all.iter().filter(|(_, n, _)| n == EV_POPUP_APPEARANCE) {
            assert!(parse_payload(payload).is_some(), "payload must be JSON the emitter can forward");
        }
    }

    #[test]
    fn errors_from_app_invoke_are_typed_objects_that_do_not_echo_arguments() {
        // Covers `App::invoke` only. A failure to deserialize the page's arguments happens inside Tauri,
        // before any command body runs, and reaches the page as a plain string (docs/TAURI-NOTES.md).
        let rig = Rig::new();
        let e = rig.app.invoke("popup_set_level", serde_json::json!({"level": "SECRET-LOOKING-VALUE"})).unwrap_err();
        let v = serde_json::to_value(&e).expect("error serializes");
        assert_eq!(v["code"], "bad_args");
        assert!(!v.to_string().contains("SECRET-LOOKING-VALUE"));
        let e = rig.app.menu_choose("nope").unwrap_err();
        assert_eq!(serde_json::to_value(&e).expect("error serializes")["code"], "unknown_action");
    }

    #[test]
    fn menu_open_payload_is_camel_case() {
        let v = menu_open_payload((12, -7));
        assert_eq!(v, serde_json::json!({"cursorX": 12, "cursorY": -7}));
    }

    #[test]
    fn event_names_are_the_ones_the_pages_listen_on() {
        let popup = ui_source("popup");
        for ev in [EV_POPUP_CONTEXT, EV_POPUP_TURN, EV_POPUP_STREAM, EV_POPUP_SENT, EV_POPUP_APPEARANCE] {
            assert!(popup.contains(&format!("\"{ev}\"")), "popup page does not listen on {ev}");
        }
        assert!(ui_source("menu").contains(&format!("\"{EV_MENU_OPEN}\"")));
        assert!(ui_source("preview").contains(&format!("\"{EV_PREVIEW_SHOW}\"")));
        // The region page listens to nothing (no event permission): it notices the show by itself.
        assert!(!page_listens(REGION), "the region page must not register an event listener");
    }

    #[test]
    fn the_region_overlay_hides_before_appcore_gets_the_region() {
        // Exactly one caller of `region_selected` in the glue: `Host::finish_region`, and there the hide-and-wait
        // runs first. A capture that starts while the overlay shows would read the overlay (or black it out).
        let callers = callers_of("region_selected");
        assert_eq!(callers.len(), 1, "region_selected callers: {callers:?}");
        assert_eq!(callers[0].0, "host.rs");
        let host = product_src("host.rs");
        let finish = fn_text(&host, "    pub fn finish_region(");
        let hide = finish.find("self.hide_region_and_wait()").expect("finish_region must hide and wait");
        let map = finish.find("to_physical(").expect("finish_region must map to physical pixels");
        let call = finish.find("app.region_selected(").expect("finish_region must call region_selected");
        assert!(hide < map && map < call, "order must be: hide and wait, map, region_selected");
        let wait = fn_text(&host, "    fn hide_region_and_wait(");
        assert!(wait.contains("recv_timeout(REGION_HIDE_WAIT)") && wait.contains(".hide()") && wait.contains("is_visible()"));
        // The overlay opens on the monitor under the cursor, gets the reset event and takes focus (Escape must reach it).
        let start = fn_text(&host, "    fn start_region_marking(&self) {");
        for needle in ["overlay_rect(", "cursor_pos()", "state.region.arm()", ".show()", ".set_focus()"] {
            assert!(start.contains(needle), "start_region_marking lacks {needle}");
        }
        // Both region commands go through the same function, which checks the calling window.
        let cmds = product_src("commands.rs");
        let finish_cmd = fn_text(&cmds, "async fn finish_region(");
        assert!(finish_cmd.contains("window.label() != crate::contract::REGION"));
        // An open overlay is required: the gate is taken before anything is hidden or captured.
        let finish_host = fn_text(&host, "    pub fn finish_region(");
        let gate = finish_host.find("self.state.region.take()").expect("finish_region must take the region gate");
        assert!(gate < finish_host.find("self.hide_region_and_wait()").expect("hide"), "the gate comes before the hide");
        assert!(finish_cmd.contains("host.finish_region(selection, &core)"));
        let rust = rust_commands(&cmds);
        assert!(rust["region_done"].body.contains("finish_region(window, host, core, Some((rect, viewport)))"));
        assert!(rust["region_cancel"].body.contains("finish_region(window, host, core, None)"));
    }

    #[test]
    fn the_region_window_is_a_hidden_frameless_transparent_topmost_tool_window() {
        let conf = conf();
        let w = conf["app"]["windows"].as_array().expect("windows").iter().find(|w| w["label"] == REGION).expect("region window");
        assert_eq!(REGION, shell::region::WINDOW_LABEL);
        for (k, v) in [("visible", false), ("transparent", true), ("decorations", false), ("alwaysOnTop", true), ("skipTaskbar", true), ("shadow", false)] {
            assert_eq!(w[k], serde_json::json!(v), "region window key {k}");
        }
        assert_eq!(w["url"], "region/index.html");
    }

    #[test]
    fn window_sizes_match_the_config() {
        let conf: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(format!("{}/tauri.conf.json", env!("CARGO_MANIFEST_DIR"))).expect("tauri.conf.json"),
        )
        .expect("config is JSON");
        let size = |label: &str| -> (u64, u64) {
            let w = conf["app"]["windows"]
                .as_array()
                .and_then(|a| a.iter().find(|w| w["label"] == label))
                .unwrap_or_else(|| panic!("no window {label}"));
            (w["width"].as_u64().unwrap_or(0), w["height"].as_u64().unwrap_or(0))
        };
        assert_eq!(size(MENU), (MENU_SIZE.0 as u64, MENU_SIZE.1 as u64));
        assert_eq!(size(POPUP), (POPUP_SIZE.0 as u64, POPUP_SIZE.1 as u64));
    }

    #[test]
    fn every_window_has_its_permissions_entry_and_a_page() {
        let conf: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(format!("{}/tauri.conf.json", env!("CARGO_MANIFEST_DIR"))).expect("tauri.conf.json"),
        )
        .expect("config is JSON");
        let cap: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(format!("{}/capabilities/default.json", env!("CARGO_MANIFEST_DIR"))).expect("capability"),
        )
        .expect("capability is JSON");
        let listed: Vec<&str> = cap["windows"].as_array().expect("windows").iter().filter_map(|w| w.as_str()).collect();
        for w in conf["app"]["windows"].as_array().expect("windows") {
            let label = w["label"].as_str().expect("label");
            // Event permissions only for pages that listen (least privilege); the others invoke through their own commands file.
            assert_eq!(listed.contains(&label), page_listens(label), "window {label}: capabilities/default.json must list it exactly when its page listens");
        }
        for label in [SETTINGS, SELFTEST, REGION, WIZARD, MENU, POPUP, PREVIEW] {
            assert!(
                conf["app"]["windows"].as_array().expect("windows").iter().any(|w| w["label"] == label),
                "tauri.conf.json has no window {label}"
            );
        }
    }
}
