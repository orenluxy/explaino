declare module "*.svg?url" {
  const url: string;
  export default url;
}

interface ImportMetaEnv {
  readonly DEV: boolean;
  readonly VITE_PREVIEW_MOCK?: string;
}
interface ImportMeta {
  readonly env: ImportMetaEnv;
}
