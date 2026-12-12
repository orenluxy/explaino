// Only the one build flag this screen reads. (No vite/client reference: ui/env.d.ts is not ours.)
interface ImportMetaEnv {
  readonly VITE_MOCK?: string;
}
interface ImportMeta {
  readonly env: ImportMetaEnv;
}
