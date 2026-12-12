// Build-time switch: Vite replaces `import.meta.env.DEV` with a literal. A normal `vite build` has DEV=false, so
// the mock branch in ipc.ts and the whole mock chunk are removed from dist. ui/popup/test/dom-check.mjs builds a
// separate `--mode development` copy (dist/ui-mock) that still has the mock.
interface ImportMetaEnv {
  readonly DEV: boolean;
}
interface ImportMeta {
  readonly env: ImportMetaEnv;
}
