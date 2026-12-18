# Learnings

- A shared writer (tap, session view) needs an owner key per request: accept only writes from the worker of the open request, and clear only with a generation plus owner check. A late worker must never overwrite or wipe a newer request.
- A reviewer test is ported only if it fails on the old code. Run the mutation script on a copy of the tree: a survivor means a missing test, not a fine mutation.
- Timing-dependent tests (late capture vs new trigger) are replaced by deterministic unit tests on the owner key, never kept flaky.
- Blocklist order: decide first, read the selection only on Allow. Ask-first remembers the window and reads nothing.
- A retry that is stopped keeps the turns it replaces: reset the "recorded" count only when the new request records, never at its start.
- Fail closed when the window list is unreadable (window and region alike); keep that decision a pure function so Linux tests it.
- Event order across threads: queue every update under the state lock, in the same step as the state change it reports, and hand the queue to the sink from one thread at a time. A token check followed by an unlocked emit lets a Stream land after Cancelled. Done is a terminal update too: queue it with the step that ends the request.
- Tauri glue: a sync `#[tauri::command]` runs on the UI thread. Make every command `async` and call appcore on `spawn_blocking`; post window work with `run_on_main_thread` and never wait on it. One exception: the region overlay must be HIDDEN before the capture, so `region_done` waits for the hide (on the blocking pool, with a timeout, never on an appcore worker) and the capture code masks our own visible windows black anyway.
- Windows-only wiring is checked on Linux by tests that read the other side of the contract as text (`ui/*/ipc.ts`, `tauri.conf.json`, `commands.rs`, capability files). Such a test proves nothing until a mutation of the thing it guards fails it: rename an argument, drop `rename_all`, rewire one body, swap the launch order. Name lists alone passed all four.
- Tauri builds the config windows BEFORE `setup`: a watchdog `on_start` inside `setup` misses a crash during window creation. Do it in `run()` before `build()`.
- Updater hook: `Watchdog::track` must run before `pending::mark_installed`; test it with a `track` that cannot write (a directory on the state path) and assert the marker survives. `mark_clean_exit` sits behind one guard (page rendered AND user asked to exit); nothing else may call it.
