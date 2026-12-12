// Fake replies for ?mock=1. Registers the self-test commands on the shared mock table (ui/mock/backend.ts).
// The sample mirrors the text format of crates/selftest (one line per check, then a summary).
import { mockReplies } from "../mock/backend";
import { CMD_COPY, CMD_RUN, type ReportDto } from "./ipc";

export const SAMPLE: ReportDto = {
  text: [
    "self-test report v1",
    "app_version: ok - 0.1.0",
    "hotkey: ok - registered",
    "uia: unknown - the app has not connected this check yet",
    "capture: ok - one frame, 2560x1440",
    "credential_store: ok - write, read and delete round trip works",
    "webview2: ok - runtime 131.0.2903.112 (per-machine install)",
    "smart_app_control: ok - off",
    "monitors_dpi: ok - 2 monitor(s): #1 2560x1440 at 144 dpi (150%); #2 1920x1080 at 96 dpi (100%)",
    "os_build: ok - Windows build 26100.2314 (24H2)",
    "locale: ok - he-IL",
    "time_zone: ok - Israel Standard Time (UTC+2:00)",
    "summary: 10 ok, 0 fail, 1 unknown",
    "",
  ].join("\n"),
  results: [
    { name: "app_version", status: "ok", detail: "0.1.0" },
    { name: "hotkey", status: "ok", detail: "registered" },
    { name: "uia", status: "unknown", detail: "the app has not connected this check yet" },
    { name: "capture", status: "ok", detail: "one frame, 2560x1440" },
    { name: "credential_store", status: "ok", detail: "write, read and delete round trip works" },
    { name: "webview2", status: "ok", detail: "runtime 131.0.2903.112 (per-machine install)" },
    { name: "smart_app_control", status: "ok", detail: "off" },
    { name: "monitors_dpi", status: "ok", detail: "2 monitor(s): #1 2560x1440 at 144 dpi (150%); #2 1920x1080 at 96 dpi (100%)" },
    { name: "os_build", status: "ok", detail: "Windows build 26100.2314 (24H2)" },
    { name: "locale", status: "ok", detail: "he-IL" },
    { name: "time_zone", status: "ok", detail: "Israel Standard Time (UTC+2:00)" },
  ],
  summary: { ok: 10, fail: 0, unknown: 1 },
};

export function registerSelfTestMock(): void {
  mockReplies[CMD_RUN] = SAMPLE;
  mockReplies[CMD_COPY] = null;
}
